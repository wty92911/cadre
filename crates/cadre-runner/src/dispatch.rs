//! `cadre serve` 的调度循环。

use std::path::PathBuf;
use std::time::Duration;

#[derive(Debug, Clone)]
pub struct DispatchConfig {
    pub db: PathBuf,
    /// 存放 worktree 和会话日志的目录。
    pub work_root: PathBuf,
    /// 默认运行器 id，例如 `claude-code`。
    pub runner: String,
    pub model: Option<String>,
    pub max_concurrency: usize,
    /// 班次上限（CON-5）。
    pub shift_max: Duration,
    /// 到上限后给的宽限时间。
    pub shift_grace: Duration,
    pub poll_interval: Duration,
    /// cadre 二进制路径，会话的 PATH 里要能找到它。
    pub cadre_bin: PathBuf,
}

/// 跑一轮：tick、回收结束的会话、执行班次上限、给可派工的承诺开新班次。返回本轮做了什么（人看的日志行）。
pub fn run_once(state: &mut DispatchState) -> anyhow::Result<Vec<String>> {
    let _ = state;
    todo!()
}

/// 调度器的进程内状态（正在跑的会话句柄等）。账本之外的状态丢了也没关系：重启后由租约过期兜底。
pub struct DispatchState {
    pub config: DispatchConfig,
    _private: (),
}

impl DispatchState {
    pub fn new(config: DispatchConfig) -> anyhow::Result<Self> {
        let _ = config;
        todo!()
    }
}
