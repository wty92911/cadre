//! 一次性沙箱（M0：git worktree，受信模式）。

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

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

/// 现场抢救（CON-8）的结果。
#[derive(Debug, Clone, PartialEq)]
pub struct Rescued {
    /// 抢救后分支头的 sha。
    pub sha: String,
    /// 是否新建了一条 `WIP（抢救）` 提交（否则只是推送已有的提交）。
    pub committed: bool,
    /// 推送结果；没有 `origin` 时为 None。
    pub push: Option<Result<(), String>>,
}

/// 把 worktree 里未提交的改动提交为一条抢救提交，有 `origin` 就推送分支。
/// 现场没有改动也没有未推送的提交时返回 None。不拆 worktree。
pub fn rescue(sandbox: &Sandbox, message: &str) -> Result<Option<Rescued>> {
    let dir = &sandbox.workdir;
    ensure_on_branch(sandbox)?;
    let committed = dirty(dir)?;
    if committed {
        git(dir, &["add", "-A"])?;
        // 保全现场不是交付：跳过钩子和签名，缺身份时用调度器的身份。
        let mut args = vec!["-c", "commit.gpgsign=false"];
        if git(dir, &["config", "user.email"]).is_err() {
            args.extend(["-c", "user.email=cadre@localhost"]);
        }
        if git(dir, &["config", "user.name"]).is_err() {
            args.extend(["-c", "user.name=cadre"]);
        }
        args.extend(["commit", "--no-verify", "-q", "-m", message]);
        git(dir, &args)?;
    }
    if !committed && unpushed(sandbox)?.0 == 0 {
        return Ok(None);
    }
    let sha = git(dir, &["rev-parse", "HEAD"])?;
    let push = if run_git(dir, &["remote", "get-url", "origin"])?
        .status
        .success()
    {
        let refspec = format!("HEAD:refs/heads/{}", sandbox.branch);
        Some(
            git(dir, &["push", "-q", "-u", "origin", &refspec])
                .map(|_| ())
                .map_err(|e| format!("{e:#}")),
        )
    } else {
        None
    };
    Ok(Some(Rescued {
        sha,
        committed,
        push,
    }))
}

/// 拆掉已抢救的 worktree：改动已提交到分支上，不再检查是否推送；工作区不干净时 git 会拒绝。
pub fn remove_rescued(repo: &Path, sandbox: &Sandbox) -> Result<()> {
    ensure!(!dirty(&sandbox.workdir)?, "存在未提交的改动");
    git(repo, &["worktree", "remove", path_arg(&sandbox.workdir)?])?;
    Ok(())
}

/// 让旧 worktree 不再占用分支：切到 detached HEAD，改动原样留在目录里。
pub fn release_branch(sandbox: &Sandbox) -> Result<()> {
    git(&sandbox.workdir, &["checkout", "-q", "--detach"])?;
    Ok(())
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
