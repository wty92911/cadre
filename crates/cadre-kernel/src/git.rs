//! 内部 git 调用的唯一入口（审计 002 N3、N6）。
//!
//! 内核、调度器和 CLI 自己调 git（查 HEAD、核对祖先、建树、抢救、释放分支）时都从 [`command`] 起进程：
//!
//! - 清掉继承来的全部 `GIT_*` 环境变量：`GIT_DIR`、`GIT_WORK_TREE`、`GIT_CONFIG_*` 等会把命令
//!   引到别的仓库或注入配置；
//! - 固定 `-C <仓库>`，不依赖进程的当前目录；
//! - 禁用全部钩子（`core.hooksPath=/dev/null`），包括 `update-ref`、`checkout --detach` 触发的
//!   `reference-transaction`；同时关掉 `core.fsmonitor`，它同样能让 git 执行仓库配置里的命令；
//! - 不读标准输入，不弹凭据提示。
//!
//! 会话自己在沙箱里跑的 git 不受影响：这里只管 Cadre 代表自己执行的调用。

use std::ffi::OsStr;
use std::path::Path;
use std::process::{Command, Stdio};

/// 在 `repo` 里执行 git 的 [`Command`]，已经净化好环境和配置；调用方只追加子命令和参数。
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

/// 执行 `git <args>`，成功时返回去掉首尾空白的 stdout，失败时返回 stderr。
pub fn output<S: AsRef<OsStr>>(repo: &Path, args: &[S]) -> Result<String, String> {
    let out = command(repo)
        .args(args)
        .output()
        .map_err(|e| format!("无法执行 git：{e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}
