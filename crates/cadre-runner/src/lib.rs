//! 运行器、沙箱与调度循环。
//!
//! - [`Runner`]：把任意 agent CLI 接进来（M0：claude-code、codex 的 headless 模式）。
//! - [`sandbox`]：一次性沙箱（M0：git worktree）。
//! - [`dispatch`]：`cadre serve` 的调度循环：过期租约、给可派工的承诺开班次、执行班次上限。
//! 行为规格见 docs/design/m0-spec.md §运行器与调度。

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

pub mod dispatch;
pub mod sandbox;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunnerInfo {
    pub id: String,
    pub families: Vec<String>,
    pub resume: bool,
    pub usage_reports: bool,
}

/// 启动一个席位会话所需的一切。
#[derive(Debug, Clone, PartialEq)]
pub struct SessionSpec {
    pub workdir: PathBuf,
    pub model: Option<String>,
    /// 组织协议 + 交接包 + 使用说明。
    pub prompt: String,
    /// 至少包含 CADRE_SESSION_TOKEN、CADRE_DB、PATH（含 cadre 二进制所在目录）。
    pub env: BTreeMap<String, String>,
    /// 运行器把原始输出写到这里，便于事后排查。
    pub log_path: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub enum SessionExit {
    Exited { code: i32, usage: Option<Usage> },
    Killed,
}

pub trait RunningSession: Send {
    fn pid(&self) -> u32;
    /// 非阻塞：还在跑返回 None。
    fn try_wait(&mut self) -> anyhow::Result<Option<SessionExit>>;
    fn kill(&mut self) -> anyhow::Result<()>;
}

pub trait Runner: Send + Sync {
    fn info(&self) -> RunnerInfo;
    /// 本机是否可用（命令存在等）。
    fn available(&self) -> bool;
    fn start(&self, spec: &SessionSpec) -> anyhow::Result<Box<dyn RunningSession>>;
}

/// 按 id 取内置运行器：`claude-code`、`codex`、`script`（测试用：执行 CADRE_SCRIPT 指定的 shell 脚本）。
pub fn builtin(id: &str) -> Option<Box<dyn Runner>> {
    let _ = id;
    todo!()
}
