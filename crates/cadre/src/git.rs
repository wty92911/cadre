//! 对 `git` 命令行的薄封装。

use std::process::Command;

/// 在当前目录执行 git，成功返回 stdout（去掉末尾空白）。
pub fn git(args: &[&str]) -> Result<String, String> {
    let out = Command::new("git")
        .args(args)
        .output()
        .map_err(|e| format!("无法执行 git：{e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

pub fn head_sha() -> Option<String> {
    git(&["rev-parse", "HEAD"]).ok().filter(|s| !s.is_empty())
}

/// 工作区有未提交的改动（含未跟踪文件）。
pub fn is_dirty() -> bool {
    git(&["status", "--porcelain"])
        .map(|s| !s.is_empty())
        .unwrap_or(false)
}
