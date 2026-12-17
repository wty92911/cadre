//! 观察者与效果插件的中性类型（协议 §8，ADR-011）。
//!
//! 内核只认这里的类型；每个平台的插件把自己的概念映射过来。
//! 这里不出现任何具体平台的字段名。

use serde::{Deserialize, Serialize};

use crate::{Id, Timestamp};

/// 中性事件类型。线上格式就是协议里的名字，例如 `change.opened`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ExternalKind {
    #[serde(rename = "change.opened")]
    ChangeOpened,
    #[serde(rename = "change.updated")]
    ChangeUpdated,
    #[serde(rename = "change.closed")]
    ChangeClosed,
    #[serde(rename = "change.merged")]
    ChangeMerged,
    #[serde(rename = "review.submitted")]
    ReviewSubmitted,
    #[serde(rename = "review.comment")]
    ReviewComment,
    #[serde(rename = "check.completed")]
    CheckCompleted,
    #[serde(rename = "issue.opened")]
    IssueOpened,
    #[serde(rename = "issue.comment")]
    IssueComment,
    #[serde(rename = "issue.closed")]
    IssueClosed,
    #[serde(rename = "principal.acted")]
    PrincipalActed,
}

impl ExternalKind {
    pub const ALL: [ExternalKind; 11] = [
        Self::ChangeOpened,
        Self::ChangeUpdated,
        Self::ChangeClosed,
        Self::ChangeMerged,
        Self::ReviewSubmitted,
        Self::ReviewComment,
        Self::CheckCompleted,
        Self::IssueOpened,
        Self::IssueComment,
        Self::IssueClosed,
        Self::PrincipalActed,
    ];

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::ChangeOpened => "change.opened",
            Self::ChangeUpdated => "change.updated",
            Self::ChangeClosed => "change.closed",
            Self::ChangeMerged => "change.merged",
            Self::ReviewSubmitted => "review.submitted",
            Self::ReviewComment => "review.comment",
            Self::CheckCompleted => "check.completed",
            Self::IssueOpened => "issue.opened",
            Self::IssueComment => "issue.comment",
            Self::IssueClosed => "issue.closed",
            Self::PrincipalActed => "principal.acted",
        }
    }
}

/// 外部平台上的账号。是不是 Principal 由内核按配置判定，不信插件自报。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExternalActor {
    /// 平台账号（插件自己的命名空间里唯一）。
    pub account: String,
}

/// 插件在 `watch.poll` 里返回的一条事件。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WatchEvent {
    /// 插件内唯一的事件 ID，用于去重（同一事件重复返回只落账一次）。
    pub id: String,
    #[serde(rename = "type")]
    pub kind: ExternalKind,
    /// 平台上的 URL 或 ID。
    pub external_ref: String,
    pub actor: ExternalActor,
    /// 正文。非 Principal 写的一律不可信（AUT-4）。
    #[serde(default)]
    pub body: Option<String>,
    /// 其余结构化字段（例如评审结论、检查结果），内核不解释。
    #[serde(default)]
    pub data: serde_json::Value,
    /// 外部发生时间（插件给的，仅供参考）。
    #[serde(default)]
    pub occurred_at: Option<Timestamp>,
}

/// `watch.poll` 的结果。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PollResult {
    pub events: Vec<WatchEvent>,
    /// 下次从这里继续；None 表示游标不变。
    #[serde(default)]
    pub cursor: Option<String>,
}

/// 落账后的外部事件（`external.observed` 的 payload）：插件事件加上来源、可信度和内核时间。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ObservedEvent {
    /// 来源插件 ID。
    pub source: String,
    #[serde(flatten)]
    pub event: WatchEvent,
    /// 账号是否映射到 Principal。
    pub by_principal: bool,
    /// 内核落账时间。
    pub observed_at: Timestamp,
}

/// 中性副作用类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum EffectKind {
    #[serde(rename = "change.open")]
    ChangeOpen,
    #[serde(rename = "change.comment")]
    ChangeComment,
    #[serde(rename = "change.label")]
    ChangeLabel,
    #[serde(rename = "git.merge")]
    GitMerge,
    #[serde(rename = "issue.comment")]
    IssueComment,
    #[serde(rename = "notify.send")]
    NotifySend,
}

impl EffectKind {
    pub const ALL: [EffectKind; 6] = [
        Self::ChangeOpen,
        Self::ChangeComment,
        Self::ChangeLabel,
        Self::GitMerge,
        Self::IssueComment,
        Self::NotifySend,
    ];

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::ChangeOpen => "change.open",
            Self::ChangeComment => "change.comment",
            Self::ChangeLabel => "change.label",
            Self::GitMerge => "git.merge",
            Self::IssueComment => "issue.comment",
            Self::NotifySend => "notify.send",
        }
    }

    /// 静态默认门级表（协议 §8）。Cedar 落地后由策略替换。
    pub fn default_gate(&self) -> GateLevel {
        match self {
            Self::ChangeOpen | Self::ChangeComment => GateLevel::ActAndLog,
            Self::ChangeLabel | Self::NotifySend => GateLevel::Act,
            Self::GitMerge | Self::IssueComment => GateLevel::Ask,
        }
    }
}

/// 守门结果（治理 §2）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GateLevel {
    Act,
    ActAndLog,
    Ask,
    Deny,
}

impl GateLevel {
    /// 守门之后能否直接执行。
    pub fn executes(&self) -> bool {
        matches!(self, Self::Act | Self::ActAndLog)
    }
}

/// 一次副作用请求：执行哪个插件的哪种副作用、参数是什么。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EffectRequest {
    pub kind: EffectKind,
    /// 由哪个插件执行。
    pub plugin: String,
    /// 作用对象（变更请求、议题等的外部引用），可以为空（例如 change.open、notify.send）。
    #[serde(default)]
    pub target: Option<String>,
    #[serde(default)]
    pub params: serde_json::Value,
}

/// `effect.requested` 的 payload。`id` 即副作用 ID（该事件的 ULID）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EffectRecord {
    pub id: String,
    pub scope: Id,
    pub request: EffectRequest,
    pub gate: GateLevel,
    /// 门级怎么来的，例如 `default-table`。
    pub gate_source: String,
}

/// 副作用当前走到哪一步：`requested → executed → observed`，或停在待拍板、被拒、失败。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EffectStatus {
    /// 已过守门（或负责人已批准），等待执行。
    Approved,
    /// 门级为 ask：进了待拍板队列，没有执行。
    AwaitingPrincipal,
    /// 门级为 deny。
    Denied,
    /// 负责人拒绝了（ask 之后）。
    Rejected,
    Executed,
    Failed,
    /// 观察到已经生效。
    Observed,
}

/// 一个副作用的当前状态（由账本事件推出）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EffectState {
    pub record: EffectRecord,
    pub status: EffectStatus,
    #[serde(default)]
    pub outcome: Option<EffectOutcome>,
}

/// 插件 `effect.execute` 的结果。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EffectOutcome {
    /// 平台上的引用（URL 或 ID），之后 `effect.observe` 用它查。
    #[serde(default)]
    pub external_ref: Option<String>,
    #[serde(default)]
    pub detail: serde_json::Value,
}

/// 插件 `effect.observe` 的结果。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EffectObservation {
    /// 外部是否已经生效（执行完成不等于生效，AUT-8）。
    pub effective: bool,
    #[serde(default)]
    pub detail: serde_json::Value,
}

/// realm 给一个插件登记的身份与信任。由内核配置固定，不来自插件自报（协议 §8）。
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PluginTrust {
    /// 插件 ID。`plugin.describe` 返回的 ID 必须和它一致。
    pub plugin: String,
    /// 负责人在这个平台上的账号。
    #[serde(default)]
    pub principals: Vec<String>,
    /// 这个插件报的账号来自平台认证、能证明是谁做的（可证明账号）。
    /// 只有为 true 时，负责人账号的事件才可信；默认 false：账号名只是插件自报。
    #[serde(default)]
    pub attests_principal: bool,
}

/// `plugin.describe` 的结果。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PluginDescription {
    pub id: String,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub events: Vec<ExternalKind>,
    #[serde(default)]
    pub effects: Vec<EffectKind>,
    /// 需要的凭据名，由内核按 realm 发放。
    #[serde(default)]
    pub credentials: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_round_trip_by_protocol_name() {
        for k in ExternalKind::ALL {
            let v = serde_json::to_value(k).unwrap();
            assert_eq!(v, serde_json::json!(k.as_str()));
            assert_eq!(serde_json::from_value::<ExternalKind>(v).unwrap(), k);
        }
        for k in EffectKind::ALL {
            let v = serde_json::to_value(k).unwrap();
            assert_eq!(v, serde_json::json!(k.as_str()));
            assert_eq!(serde_json::from_value::<EffectKind>(v).unwrap(), k);
        }
    }

    #[test]
    fn default_gate_table_matches_protocol() {
        use EffectKind::*;
        use GateLevel::*;
        let table = [
            (ChangeOpen, ActAndLog),
            (ChangeComment, ActAndLog),
            (ChangeLabel, Act),
            (GitMerge, Ask),
            (IssueComment, Ask),
            (NotifySend, Act),
        ];
        for (k, g) in table {
            assert_eq!(k.default_gate(), g, "{}", k.as_str());
        }
    }
}
