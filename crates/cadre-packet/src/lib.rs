//! 交接包编译器（CON-4）：确定性，不调用大模型。
//! 行为规格见 docs/design/m0-spec.md §交接包。

use cadre_types::*;
use serde::{Deserialize, Serialize};

/// 组织协议 v1 全文（docs/design/04-protocol.md §2）。`{seat}`、`{scope}` 由编译器替换。
pub const PROTOCOL_V1: &str = include_str!("protocol_v1.md");

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PacketRequest {
    pub seat: Seat,
    pub scope: Id,
    /// 估算 token 上限（按 字符数 / 3 估算），默认 8000。
    pub budget_tokens: usize,
    /// 写进"你是谁"段落的会话信息，可为空。
    pub session: Option<Id>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Section {
    pub name: String,
    pub content: String,
    pub est_tokens: usize,
    pub truncated: bool,
    /// 被截断时，展开命令，例如 `cadre show C-3 --checkpoints`。
    pub expand: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Packet {
    pub scope: Id,
    pub seat: Seat,
    pub sections: Vec<Section>,
    pub markdown: String,
    /// blake3(markdown) 的 hex。
    pub hash: String,
    /// 编译时附带的待处理消息 ID，调用方取走后可以标为已消费。
    pub message_ids: Vec<Id>,
}

pub fn compile(model: &dyn ReadModel, req: &PacketRequest) -> Result<Packet> {
    let _ = (model, req);
    todo!()
}
