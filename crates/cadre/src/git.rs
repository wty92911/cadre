//! 对 `git` 命令行的薄封装：在当前目录执行，环境和钩子由 [`cadre_kernel::git`] 统一净化。

use std::path::Path;

/// 在当前目录执行 git，成功返回 stdout（去掉末尾空白）。
pub fn git(args: &[&str]) -> Result<String, String> {
    cadre_kernel::git::output(Path::new("."), args)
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
