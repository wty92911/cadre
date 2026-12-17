//! 一次性沙箱（M0：git worktree，受信模式）。

use std::path::{Path, PathBuf};

/// 为一次班次准备的工作目录。
#[derive(Debug, Clone, PartialEq)]
pub struct Sandbox {
    pub workdir: PathBuf,
    pub branch: String,
}

/// 在 `repo` 上为 `branch` 建一个新 worktree，放在 `root` 下。
/// 分支已存在（本地或 origin）就从它继续；否则从 `base` 创建。
pub fn provision_worktree(
    repo: &Path,
    root: &Path,
    branch: &str,
    base: &str,
) -> anyhow::Result<Sandbox> {
    let _ = (repo, root, branch, base);
    todo!()
}

/// 删除 worktree。删除前若有未提交或未推送的改动，返回 Err 并保留目录。
pub fn teardown(repo: &Path, sandbox: &Sandbox, force: bool) -> anyhow::Result<()> {
    let _ = (repo, sandbox, force);
    todo!()
}
