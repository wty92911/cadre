//! 净化后的 Git 读取层：绝不切分支，绝不继承外部 `GIT_*` 环境变量，禁用仓库钩子。

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail};

use crate::model::{CADRE_DIR, norm_path};

/// 构造净化后的 `git -C <repo>` 命令。
pub fn command(repo: &Path) -> Command {
    let mut cmd = Command::new("git");
    for (key, _) in std::env::vars_os() {
        if key.as_encoded_bytes().starts_with(b"GIT_") {
            cmd.env_remove(&key);
        }
    }
    cmd.env("GIT_TERMINAL_PROMPT", "0")
        .arg("-C")
        .arg(repo)
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.fsmonitor=false",
        ])
        .stdin(Stdio::null());
    cmd
}

pub fn output<S: AsRef<OsStr>>(repo: &Path, args: &[S]) -> Result<String> {
    let out = command(repo)
        .args(args)
        .output()
        .with_context(|| format!("执行 git 失败（目录 {}）", repo.display()))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    } else {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        bail!("{err}")
    }
}

pub fn output_ok<S: AsRef<OsStr>>(repo: &Path, args: &[S]) -> Option<String> {
    output(repo, args).ok()
}

/// 定位当前目录所属的 Git 仓库工作树根路径。
pub fn repo_root(cwd: &Path) -> Result<PathBuf> {
    let top = output(cwd, &["rev-parse", "--show-toplevel"])
        .context("当前目录不在 Git 仓库中；请在仓库目录内运行或用 --repo 指定")?;
    let p = PathBuf::from(top);
    Ok(std::fs::canonicalize(&p).unwrap_or(p))
}

/// 当前 HEAD 所在分支名（detached HEAD 时返回 None）。
pub fn current_branch(repo: &Path) -> Option<String> {
    let b = output_ok(repo, &["symbolic-ref", "--quiet", "--short", "HEAD"])?;
    (!b.is_empty()).then_some(b)
}

/// 当前 HEAD 提交号。
pub fn head_sha(repo: &Path) -> Result<String> {
    output(repo, &["rev-parse", "HEAD"]).context("仓库还没有任何提交")
}

/// 解析某个 ref（本地分支或远端追踪分支）到提交号。
pub fn resolve_ref(repo: &Path, rev: &str) -> Option<String> {
    let spec = format!("{rev}^{{commit}}");
    output_ok(repo, &["rev-parse", "--verify", "--quiet", &spec])
}

/// 检查 `<rev>:<rel_path>` 在 Git 对象库里是否存在。
pub fn blob_exists(repo: &Path, rev: &str, rel_path: &str) -> bool {
    let spec = format!("{rev}:{}", norm_path(rel_path));
    command(repo)
        .args(["cat-file", "-e", &spec])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// 直接从 Git 对象库读取 `<rev>:<rel_path>`，不切分支。
pub fn show_file(repo: &Path, rev: &str, rel_path: &str) -> Option<String> {
    let spec = format!("{rev}:{}", norm_path(rel_path));
    let out = command(repo).args(["show", &spec]).output().ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// 计算“去掉 `.cadre/` 后的代码树内容指纹”（BLAKE3 hex）。
/// 只改 `.cadre/` 里的交接或证据文件不会改变此指纹；修改任意业务代码会立刻改变指纹。
pub fn code_tree_hash(repo: &Path, rev: &str) -> Result<String> {
    let raw = output(repo, &["ls-tree", "-r", "--full-tree", rev])
        .with_context(|| format!("读取 {rev} 的代码树失败"))?;
    let mut entries: Vec<(&str, &str)> = Vec::new();
    for line in raw.lines() {
        let Some((meta, path)) = line.split_once('\t') else {
            continue;
        };
        let norm = norm_path(path);
        if norm == CADRE_DIR || norm.starts_with(&format!("{CADRE_DIR}/")) {
            continue;
        }
        entries.push((path, meta));
    }
    entries.sort_unstable_by_key(|(path, _)| *path);
    let mut hasher = blake3::Hasher::new();
    for (path, meta) in entries {
        hasher.update(meta.as_bytes());
        hasher.update(b"\t");
        hasher.update(path.as_bytes());
        hasher.update(b"\n");
    }
    Ok(hasher.finalize().to_hex().to_string())
}

/// 返回某 worktree 里未提交的改动文件路径（按状态解析，含新增未跟踪文件）。
pub fn dirty_files(worktree: &Path) -> Result<Vec<String>> {
    let out = command(worktree)
        .args(["status", "--porcelain=v1", "-uall"])
        .output()
        .with_context(|| format!("读取 {} 的工作区状态失败", worktree.display()))?;
    if !out.status.success() {
        bail!("{}", String::from_utf8_lossy(&out.stderr).trim());
    }
    let raw = String::from_utf8_lossy(&out.stdout);
    let mut files = BTreeSet::new();
    for line in raw.lines() {
        if line.len() < 4 {
            continue;
        }
        let body = &line[3..];
        // 重命名格式：`old -> new`，两边都纳入变更检测
        if let Some((old, new)) = body.split_once(" -> ") {
            files.insert(norm_path(unquote(old)));
            files.insert(norm_path(unquote(new)));
        } else {
            files.insert(norm_path(unquote(body)));
        }
    }
    Ok(files.into_iter().collect())
}

fn unquote(s: &str) -> &str {
    let s = s.trim();
    if s.starts_with('"') && s.ends_with('"') && s.len() >= 2 {
        &s[1..s.len() - 1]
    } else {
        s
    }
}

/// 返回 `<rev>` 相对 `merge-base(base, rev)` 改动过的全部文件路径。
pub fn changed_files_since_base(repo: &Path, base: &str, rev: &str) -> Result<Vec<String>> {
    let spec = format!("{base}...{rev}");
    let raw = output(repo, &["diff", "--name-only", &spec])
        .with_context(|| format!("计算 {spec} 改动文件失败"))?;
    let mut files = BTreeSet::new();
    for line in raw.lines() {
        let f = norm_path(line);
        if !f.is_empty() {
            files.insert(f);
        }
    }
    Ok(files.into_iter().collect())
}

/// 计算 `base..rev` 领先的提交数。
pub fn commits_ahead(repo: &Path, base: &str, rev: &str) -> usize {
    let spec = format!("{base}..{rev}");
    output_ok(repo, &["rev-list", "--count", &spec])
        .and_then(|s| s.parse().ok())
        .unwrap_or(0)
}

/// 返回 `<rev>` 的最近提交时间（Unix 秒）。
pub fn commit_timestamp(repo: &Path, rev: &str) -> Option<u64> {
    output_ok(repo, &["show", "-s", "--format=%ct", rev])?
        .parse()
        .ok()
}

/// 列出本地所有匹配前缀的分支名。
pub fn list_branches(repo: &Path, prefix: &str) -> Vec<String> {
    let pattern = format!("{prefix}/*");
    let Some(raw) = output_ok(
        repo,
        &[
            "for-each-ref",
            "--format=%(refname:short)",
            &format!("refs/heads/{pattern}"),
        ],
    ) else {
        return Vec::new();
    };
    raw.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_string)
        .collect()
}

/// 扫描本机全部活跃 worktree，返回 `分支名 -> worktree 路径`。
pub fn worktree_branches(repo: &Path) -> BTreeMap<String, PathBuf> {
    let mut map = BTreeMap::new();
    let Some(raw) = output_ok(repo, &["worktree", "list", "--porcelain"]) else {
        return map;
    };
    let mut cur_path: Option<PathBuf> = None;
    for line in raw.lines() {
        if let Some(p) = line.strip_prefix("worktree ") {
            cur_path = Some(PathBuf::from(p.trim()));
        } else if let Some(b) = line.strip_prefix("branch refs/heads/")
            && let Some(p) = cur_path.clone()
        {
            map.insert(b.trim().to_string(), p);
        } else if line.trim().is_empty() {
            cur_path = None;
        }
    }
    map
}

/// 扫描近 `limit` 次提交的热点文件和高频共变文件对，辅助 Lead 按真实冲突面拆切片。
#[derive(Debug, Clone, serde::Serialize)]
pub struct ScanReport {
    pub commits_scanned: usize,
    pub hotspots: Vec<(String, usize)>,
    pub cochanges: Vec<(String, String, usize)>,
}

pub fn scan_history(repo: &Path, limit: usize) -> Result<ScanReport> {
    let n = limit.max(1).to_string();
    let raw = output(
        repo,
        &[
            "log",
            "-n",
            &n,
            "--name-only",
            "--pretty=format:---COMMIT---",
        ],
    )
    .unwrap_or_default();

    let mut file_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut pair_counts: BTreeMap<(String, String), usize> = BTreeMap::new();
    let mut commits_scanned = 0usize;

    for block in raw.split("---COMMIT---") {
        let files: Vec<String> = block
            .lines()
            .map(norm_path)
            .filter(|f| {
                !f.is_empty()
                    && f != CADRE_DIR
                    && !f.starts_with(&format!("{CADRE_DIR}/"))
                    && repo.join(f).exists()
            })
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        if files.is_empty() {
            continue;
        }
        commits_scanned += 1;
        for f in &files {
            *file_counts.entry(f.clone()).or_insert(0) += 1;
        }
        // 超过 25 个文件的批量重构提交不计入共变对，免得噪声淹没真正的热点耦合
        if files.len() <= 25 {
            for i in 0..files.len() {
                for j in (i + 1)..files.len() {
                    *pair_counts
                        .entry((files[i].clone(), files[j].clone()))
                        .or_insert(0) += 1;
                }
            }
        }
    }

    let mut hotspots: Vec<(String, usize)> = file_counts.into_iter().collect();
    hotspots.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    hotspots.truncate(12);

    let mut cochanges: Vec<(String, String, usize)> = pair_counts
        .into_iter()
        .filter(|(_, c)| *c >= 2)
        .map(|((a, b), c)| (a, b, c))
        .collect();
    cochanges.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| a.0.cmp(&b.0)));
    cochanges.truncate(10);

    Ok(ScanReport {
        commits_scanned,
        hotspots,
        cochanges,
    })
}
