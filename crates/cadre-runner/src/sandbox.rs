//! 一次性沙箱（M0：git worktree，受信模式）。

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use crate::secrets;

use anyhow::{Context, Result, ensure};

/// 为一次班次准备的工作目录。
#[derive(Debug, Clone, PartialEq)]
pub struct Sandbox {
    pub workdir: PathBuf,
    pub branch: String,
    /// 固定建树时的基线，避免在 worktree 里把 HEAD 解析成承诺分支自身。
    base_sha: String,
}

fn run_git(repo: &Path, args: &[&str]) -> Result<Output> {
    Command::new("git")
        .args(args)
        .current_dir(repo)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .output()
        .with_context(|| format!("无法在 {} 执行 git {}", repo.display(), args[0]))
}

fn git(repo: &Path, args: &[&str]) -> Result<String> {
    let output = run_git(repo, args)?;
    ensure!(
        output.status.success(),
        "git {} 失败：{}",
        args[0],
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(String::from_utf8(output.stdout)?.trim_end().to_owned())
}

fn exists(repo: &Path, reference: &str) -> Result<bool> {
    let result = run_git(repo, &["show-ref", "--verify", "--quiet", reference])?;
    ensure!(
        matches!(result.status.code(), Some(0 | 1)),
        "无法检查引用 {reference}"
    );
    Ok(result.status.success())
}

pub(crate) fn default_base(repo: &Path) -> Result<&'static str> {
    Ok(if exists(repo, "refs/remotes/origin/HEAD")? {
        "refs/remotes/origin/HEAD"
    } else {
        "HEAD"
    })
}

fn path_arg(path: &Path) -> Result<&str> {
    path.to_str().context("worktree 路径不是 UTF-8")
}

/// 在 `repo` 上为 `branch` 建一个新 worktree，放在 `root` 下。
/// 分支已存在（本地或 origin）就从它继续；否则从 `base` 创建。
pub fn provision_worktree(repo: &Path, root: &Path, branch: &str, base: &str) -> Result<Sandbox> {
    ensure!(
        !branch.starts_with('-') && branch != "HEAD",
        "无效分支名 {branch}"
    );
    let local = format!("refs/heads/{branch}");
    git(repo, &["check-ref-format", &local])?;
    let base_sha = git(
        repo,
        &[
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("{base}^{{commit}}"),
        ],
    )?;
    std::fs::create_dir_all(root)?;
    let workdir = std::path::absolute(root)?.join(format!(
        "{}-{}",
        branch.replace('/', "-"),
        ulid::Ulid::new()
    ));
    let dir = path_arg(&workdir)?;
    if exists(repo, &local)? {
        git(repo, &["worktree", "add", dir, branch])?;
    } else {
        let _ = run_git(repo, &["fetch", "origin", branch]);
        let remote = format!("refs/remotes/origin/{branch}");
        if exists(repo, &remote)? {
            git(
                repo,
                &["worktree", "add", "--track", "-b", branch, dir, &remote],
            )?;
        } else {
            git(repo, &["worktree", "add", "-b", branch, dir, &base_sha])?;
        }
    }
    Ok(Sandbox {
        workdir,
        branch: branch.into(),
        base_sha,
    })
}

// 派工先开沙箱，再取租约。拿到内核生成的会话 ID 后让 Git 同步更新路径。
pub(crate) fn name_for_session(repo: &Path, sandbox: &mut Sandbox, session: &str) -> Result<()> {
    let dest = sandbox
        .workdir
        .with_file_name(format!("{}-{session}", sandbox.branch.replace('/', "-")));
    ensure!(!dest.try_exists()?, "目录已存在 {}", dest.display());
    git(
        repo,
        &[
            "worktree",
            "move",
            path_arg(&sandbox.workdir)?,
            path_arg(&dest)?,
        ],
    )?;
    sandbox.workdir = dest;
    Ok(())
}

/// 相对上游（或 `origin/<branch>`，都没有时相对建树基线）未推送的提交数，以及比较的引用。
fn unpushed(sandbox: &Sandbox) -> Result<(u64, String)> {
    let dir = &sandbox.workdir;
    let remote = format!("refs/remotes/origin/{}", sandbox.branch);
    let upstream = git(
        dir,
        &[
            "for-each-ref",
            "--format=%(upstream)",
            &format!("refs/heads/{}", sandbox.branch),
        ],
    )?;
    let reference = if !upstream.is_empty() && exists(dir, &upstream)? {
        upstream
    } else if exists(dir, &remote)? {
        remote
    } else {
        sandbox.base_sha.clone()
    };
    let ahead = git(dir, &["rev-list", "--count", "HEAD", "--not", &reference])?;
    Ok((ahead.parse()?, reference))
}

fn dirty(dir: &Path) -> Result<bool> {
    Ok(!git(
        dir,
        &[
            "status",
            "--porcelain",
            "--untracked-files=normal",
            "--ignore-submodules=none",
        ],
    )?
    .is_empty())
}

fn ensure_on_branch(sandbox: &Sandbox) -> Result<()> {
    let head = run_git(&sandbox.workdir, &["symbolic-ref", "-q", "HEAD"])?;
    ensure!(
        head.status.success()
            && String::from_utf8_lossy(&head.stdout).trim()
                == format!("refs/heads/{}", sandbox.branch),
        "工作分支已改变"
    );
    Ok(())
}

/// 抢救时不提交的文件：疑似凭据、拿不准，或超过大小上限。文件留在目录里。
#[derive(Debug, Clone, PartialEq)]
pub struct Skipped {
    pub path: String,
    pub why: &'static str,
}

/// 抢救单个文件的大小上限。
pub const RESCUE_MAX_FILE_BYTES: u64 = 5 * 1024 * 1024;

/// 现场抢救（CON-8）的结果。
#[derive(Debug, Clone, PartialEq)]
pub struct Rescued {
    /// 抢救后分支头的 sha。
    pub sha: String,
    /// 是否新建了一条 `WIP（抢救）` 提交（否则只是保全已有的提交）。
    pub committed: bool,
    /// 推送结果。抢救不再推送，恒为 None；字段保留给以后带检查的发布路径。
    pub push: Option<Result<(), String>>,
    /// 没提交、留在目录里的文件。路径来自会话现场，是不可信内容。
    pub skipped: Vec<Skipped>,
}

/// 判定一个待提交文件该不该留下（审计 002 N5）。`entry` 来自 `git diff --cached --raw`。
/// 依次看：路径、磁盘大小、硬链接、暂存区里将要提交的内容；拿不准的一律留下。
fn withhold(dir: &Path, entry: &Staged) -> Option<&'static str> {
    if let Some(why) = secrets::by_path(&entry.path) {
        return Some(why);
    }
    if entry.mode == "160000" {
        return None;
    }
    if let Ok(meta) = std::fs::symlink_metadata(dir.join(&entry.path)) {
        if meta.len() > RESCUE_MAX_FILE_BYTES {
            return Some("超过大小上限");
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if meta.is_file() && meta.nlink() > 1 {
                return Some("拿不准（有硬链接，可能是别处文件的别名）");
            }
        }
    }
    let blob = match run_git(dir, &["cat-file", "blob", &entry.blob]) {
        Ok(out) if out.status.success() => out.stdout,
        _ => return Some("拿不准（读不出暂存内容）"),
    };
    if blob.len() as u64 > RESCUE_MAX_FILE_BYTES {
        return Some("超过大小上限");
    }
    secrets::by_content(&blob)
}

/// 暂存区里一条将要提交的改动（删除不算）。
struct Staged {
    mode: String,
    blob: String,
    path: String,
}

/// 解析 `git diff --cached --raw -z --no-renames --no-abbrev`，跳过删除。
fn staged_entries(raw: &str) -> Result<Vec<Staged>> {
    let mut fields = raw.split('\0').filter(|f| !f.is_empty());
    let mut out = Vec::new();
    while let Some(meta) = fields.next() {
        let path = fields.next().context("git diff --raw 输出缺路径")?;
        let parts: Vec<&str> = meta.trim_start_matches(':').split(' ').collect();
        ensure!(parts.len() == 5, "无法解析 git diff --raw 输出");
        if parts[4] == "D" {
            continue;
        }
        out.push(Staged {
            mode: parts[1].to_owned(),
            blob: parts[3].to_owned(),
            path: path.to_owned(),
        });
    }
    Ok(out)
}

/// 抢救用的 git：禁用全部钩子和签名，路径按字面解释。
fn rescue_git(dir: &Path, args: &[&str]) -> Result<String> {
    let mut full = vec![
        "--literal-pathspecs",
        "-c",
        "core.hooksPath=/dev/null",
        "-c",
        "commit.gpgsign=false",
    ];
    full.extend_from_slice(args);
    git(dir, &full)
}

/// 把 worktree 里未提交的改动提交为一条抢救提交，只在本地保全，不推送。
/// 疑似凭据、拿不准或超过大小上限的文件不提交，留在目录里，列在 `skipped`（见 [`withhold`]）。
/// 调用前必须确认会话进程组已全部退出。现场没有可提交的改动也没有未推送的提交时返回 None。不拆 worktree。
pub fn rescue(sandbox: &Sandbox, message: &str) -> Result<Option<Rescued>> {
    let dir = &sandbox.workdir;
    ensure_on_branch(sandbox)?;
    let mut skipped = Vec::new();
    let mut committed = false;
    if dirty(dir)? {
        rescue_git(dir, &["add", "-A"])?;
        let raw = rescue_git(
            dir,
            &[
                "diff",
                "--cached",
                "--raw",
                "-z",
                "--no-renames",
                "--no-abbrev",
            ],
        )?;
        for entry in staged_entries(&raw)? {
            if let Some(why) = withhold(dir, &entry) {
                skipped.push(Skipped {
                    path: entry.path,
                    why,
                });
            }
        }
        if !skipped.is_empty() {
            let mut args = vec!["reset", "-q", "--"];
            args.extend(skipped.iter().map(|s| s.path.as_str()));
            rescue_git(dir, &args)?;
        }
        committed = !rescue_git(dir, &["diff", "--cached", "--name-only"])?.is_empty();
        if committed {
            // 保全现场不是交付：跳过全部钩子和签名，缺身份时用调度器的身份。
            let mut args = vec![];
            if git(dir, &["config", "user.email"]).is_err() {
                args.extend(["-c", "user.email=cadre@localhost"]);
            }
            if git(dir, &["config", "user.name"]).is_err() {
                args.extend(["-c", "user.name=cadre"]);
            }
            args.extend(["commit", "--no-verify", "-q", "-m", message]);
            rescue_git(dir, &args)?;
        }
    }
    // 提交后再确认一次：抢救只落在承诺自己的分支上。
    ensure_on_branch(sandbox)?;
    if !committed && skipped.is_empty() && unpushed(sandbox)?.0 == 0 {
        return Ok(None);
    }
    let sha = git(dir, &["rev-parse", "HEAD"])?;
    // 抢救只在本地保全，不推送：见独立审计 001 第 1 项。
    Ok(Some(Rescued {
        sha,
        committed,
        push: None,
        skipped,
    }))
}

/// 拆掉已抢救的 worktree：改动已提交到分支上，不再检查是否推送；工作区不干净时 git 会拒绝。
pub fn remove_rescued(repo: &Path, sandbox: &Sandbox) -> Result<()> {
    ensure!(!dirty(&sandbox.workdir)?, "存在未提交的改动");
    git(repo, &["worktree", "remove", path_arg(&sandbox.workdir)?])?;
    Ok(())
}

/// 让旧 worktree 不再占用分支：只把 HEAD 改成 detached，不碰索引和工作区，改动原样留在目录里。
/// 返回前核对 HEAD 确实已脱离分支；核对不过就返回 Err，调用方不得声称已释放。
/// 遗留的锁文件（HEAD.lock 等）不删，失败交给人看。
pub fn release_branch(sandbox: &Sandbox) -> Result<()> {
    let dir = &sandbox.workdir;
    let head = run_git(dir, &["symbolic-ref", "-q", "HEAD"])?;
    if head.status.success() {
        let sha = git(dir, &["rev-parse", "--verify", "HEAD^{commit}"])?;
        git(
            dir,
            &[
                "update-ref",
                "--no-deref",
                "-m",
                "cadre: release branch",
                "HEAD",
                &sha,
            ],
        )?;
    }
    ensure!(
        !branch_checked_out_at(dir, &sandbox.branch)?,
        "分支 {} 仍被占用",
        sandbox.branch
    );
    Ok(())
}

/// `dir` 这个 worktree 当前是否检出了 `branch`。
fn branch_checked_out_at(dir: &Path, branch: &str) -> Result<bool> {
    let head = run_git(dir, &["symbolic-ref", "-q", "HEAD"])?;
    ensure!(
        matches!(head.status.code(), Some(0 | 1)),
        "无法读取 {} 的 HEAD",
        dir.display()
    );
    Ok(head.status.success()
        && String::from_utf8_lossy(&head.stdout).trim() == format!("refs/heads/{branch}"))
}

/// 仓库里检出了 `branch` 的 worktree 路径。
pub(crate) fn worktrees_on(repo: &Path, branch: &str) -> Result<Vec<PathBuf>> {
    let list = git(repo, &["worktree", "list", "--porcelain", "-z"])?;
    let want = format!("branch refs/heads/{branch}");
    let mut found = Vec::new();
    let mut path = None;
    for field in list.split('\0') {
        if let Some(p) = field.strip_prefix("worktree ") {
            path = Some(PathBuf::from(p));
        } else if field == want
            && let Some(p) = path.take()
        {
            found.push(p);
        }
    }
    Ok(found)
}

/// 重启后接管遗留 worktree：按已知的分支和目录重建 Sandbox。
pub(crate) fn adopt(repo: &Path, workdir: PathBuf, branch: &str) -> Result<Sandbox> {
    let base = default_base(repo)?;
    let base_sha = git(
        repo,
        &[
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("{base}^{{commit}}"),
        ],
    )?;
    Ok(Sandbox {
        workdir,
        branch: branch.into(),
        base_sha,
    })
}

/// 删除 worktree。删除前若有未提交或未推送的改动，返回 Err 并保留目录。
pub fn teardown(repo: &Path, sandbox: &Sandbox, force: bool) -> Result<()> {
    let dir = &sandbox.workdir;
    if !force {
        ensure!(!dirty(dir)?, "存在未提交的改动");
        ensure_on_branch(sandbox)?;
        let (ahead, reference) = unpushed(sandbox)?;
        ensure!(ahead == 0, "相对 {reference} 有 {ahead} 个未推送的提交");
    }
    let mut args = vec!["worktree", "remove"];
    if force {
        args.push("--force");
    }
    args.push(path_arg(dir)?);
    git(repo, &args)?;
    Ok(())
}
