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

    /// 事件说明了 `external_ref` 是哪种对象。检查结果和 `principal.acted` 说明不了，返回 None。
    pub fn target_kind(&self) -> Option<TargetKind> {
        match self {
            Self::ChangeOpened
            | Self::ChangeUpdated
            | Self::ChangeClosed
            | Self::ChangeMerged
            | Self::ReviewSubmitted
            | Self::ReviewComment => Some(TargetKind::Change),
            Self::IssueOpened | Self::IssueComment | Self::IssueClosed => Some(TargetKind::Issue),
            Self::CheckCompleted | Self::PrincipalActed => None,
        }
    }
}

/// 副作用作用对象的种类（审计 002 N1）：`change.*` 和 `git.merge` 只能作用于变更请求，
/// `issue.*` 只能作用于议题。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TargetKind {
    Change,
    Issue,
}

impl TargetKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Change => "change",
            Self::Issue => "issue",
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
    /// 事件自身的链接或 ID（例如一条评审、一次检查运行），只供人看和去重之外的追溯，不用于路由。
    pub external_ref: String,
    /// 所属变更请求的稳定引用（例如"仓库#编号"），与 change.open 执行结果的 `change` 同一写法。
    /// 内核按它把事件路由到承诺；没有时退回用 `external_ref`（旧插件的 change.* 事件）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub change: Option<String>,
    /// 事件对应的提交 SHA：`check.completed` 是被检查的提交，`change.*` 是变更请求当时的 head。
    /// 检查结果只有与变更当前 head 一致才落到承诺上。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head_sha: Option<String>,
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
    /// 账号是否映射到 Principal（落账时按当时的配置判定）。
    pub by_principal: bool,
    /// 落账时这个插件是否被配置为可证明账号（`attests_principal`）。
    /// 审计 002 N2 之前的事件没有这个字段，按 false 读：来源不可证明。
    #[serde(default)]
    pub attested: bool,
    /// 内核落账时间。
    pub observed_at: Timestamp,
}

/// 没能处理的外部事件（`external.unrouted` 的 payload，审计 005 E3）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UnroutedRecord {
    /// 来源插件 ID。
    pub source: String,
    /// 插件给的事件 ID；观察阶段出错时是副作用 ID。
    pub event_id: String,
    /// 中性事件类型；观察阶段出错时是 `effect.observe`。
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub change: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head_sha: Option<String>,
    /// 出在哪一步：[`UNROUTED_STAGE_ROUTE`] 或 [`UNROUTED_STAGE_OBSERVE`]。
    pub stage: String,
    /// 为什么没处理（内核写的中文原因，插件给的错误文本只作附带）。
    pub reason: String,
    /// 可能的归属承诺；空表示一个都对不上。
    #[serde(default)]
    pub candidates: Vec<Id>,
    /// 外部发生时间（插件给的，仅供参考）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub occurred_at: Option<Timestamp>,
}

/// 路由时对不上。
pub const UNROUTED_STAGE_ROUTE: &str = "route";
/// 观察（`effect.observe`）出错。
pub const UNROUTED_STAGE_OBSERVE: &str = "observe";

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

    /// 目标必须是哪种对象。`change.open`、`notify.send` 不作用于已有对象，返回 None。
    pub fn target_kind(&self) -> Option<TargetKind> {
        match self {
            Self::ChangeComment | Self::ChangeLabel | Self::GitMerge => Some(TargetKind::Change),
            Self::IssueComment => Some(TargetKind::Issue),
            Self::ChangeOpen | Self::NotifySend => None,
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
    /// 能执行的依据：守门自动放行，还是负责人批准（审计 003 H1）。
    /// 只有 `Approved` 及其之后的状态才有；待拍板、被拒时为 None。
    #[serde(default)]
    pub authority: Option<EffectAuthority>,
}

/// 副作用能执行的依据（审计 003 H1）。两者在账本里来源不同：
/// 自动放行来自 `effect.requested` 的门级（act / act_and_log），执行前要按当前配置重新核验；
/// 负责人批准来自 `effect.approved`，只对这一个副作用有效。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EffectAuthority {
    /// 守门结果为 act / act_and_log，自动放行。
    Auto,
    /// 负责人明确批准。
    Principal,
}

impl EffectAuthority {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Principal => "principal",
        }
    }

    /// 给人看的说法。
    pub fn label(&self) -> &'static str {
        match self {
            Self::Auto => "自动放行",
            Self::Principal => "负责人批准",
        }
    }
}

/// 插件 `effect.execute` 的结果。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EffectOutcome {
    /// 平台上的引用（URL 或 ID），之后 `effect.observe` 用它查。
    #[serde(default)]
    pub external_ref: Option<String>,
    /// change.open 开出的变更请求的稳定引用（与事件的 `change` 同一写法），内核按它路由事件。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub change: Option<String>,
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
    /// 可以安全重复执行的副作用（审计 005 E5）：宿主只对这些副作用在限流后自动退避重试。
    /// 没声明的一律不自动重试，失败直接落账交值守人。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub retry_safe: Vec<EffectKind>,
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
