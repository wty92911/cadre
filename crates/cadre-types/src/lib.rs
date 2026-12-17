//! Cadre 领域类型：事件、对象、错误、读模型接口。
//!
//! 这是所有 crate 共享的契约。字段和语义的说明见 docs/design/m0-spec.md。

use serde::{Deserialize, Serialize};

mod verdict;
pub use verdict::{CmpOp, JsonExpect, select as json_select};

/// 毫秒级 Unix 时间戳。内核通过 [`Clock`] 取时间，仿真里可以替换成假时钟。
pub type Timestamp = i64;

/// 对象 ID：人类可读的"前缀-序号"，例如 `G-1`、`C-3`、`S-12`、`R-40`。
/// 前缀：G 目标，C 承诺，S 会话，K 检查点，R 凭证，L 声明，M 消息，D 决定，E 副作用。
pub type Id = String;

pub trait Clock: Send + Sync {
    fn now(&self) -> Timestamp;
}

/// 系统时钟。
pub struct SystemClock;
impl Clock for SystemClock {
    fn now(&self) -> Timestamp {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0)
    }
}

// ------------------------------------------------------------------ 身份

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Seat {
    Steward,
    Operator,
    Auditor,
    Challenger,
    Curator,
    Chief,
}

impl Seat {
    pub fn as_str(&self) -> &'static str {
        match self {
            Seat::Steward => "steward",
            Seat::Operator => "operator",
            Seat::Auditor => "auditor",
            Seat::Challenger => "challenger",
            Seat::Curator => "curator",
            Seat::Chief => "chief",
        }
    }
}

/// 谁写的这条事件。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Actor {
    Principal,
    Kernel {
        component: String,
    },
    Session {
        id: Id,
        seat: Seat,
        runner: String,
        model: String,
    },
    Watcher {
        plugin: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Taint {
    #[default]
    Trusted,
    Untrusted {
        source: String,
    },
}

// ------------------------------------------------------------------ 事件

/// 账本事件。只追加；`prev_hash`/`hash` 组成每个 realm 库内的哈希链。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Event {
    pub id: String,   // ULID
    pub stream: Id,   // 目标 / 承诺 / 会话 ID
    pub seq: u64,     // 流内序号，从 1 开始
    pub kind: String, // 见 [`kinds`]
    pub schema: u16,  // payload 版本
    pub actor: Actor,
    pub epoch: Option<u64>, // 写入者持有的租约 epoch
    pub causation: Option<String>,
    pub idempotency_key: Option<String>,
    pub taint: Taint,
    pub payload: serde_json::Value,
    pub at: Timestamp,
    pub prev_hash: String, // hex；创世为 64 个 0
    pub hash: String,      // hex(blake3(prev_hash || canonical_json(其余字段)))
}

/// 事件类型常量（M0 用到的子集；完整列表见 docs/design/02-ledger-and-continuity.md）。
pub mod kinds {
    pub const GOAL_CREATED: &str = "goal.created";
    pub const GOAL_CLOSED: &str = "goal.closed";
    pub const COMMITMENT_OPENED: &str = "commitment.opened";
    pub const COMMITMENT_UPDATED: &str = "commitment.updated";
    pub const COMMITMENT_CLAIMED: &str = "commitment.claimed";
    pub const COMMITMENT_VERIFIED: &str = "commitment.verified";
    pub const COMMITMENT_ABANDONED: &str = "commitment.abandoned";
    pub const SESSION_STARTED: &str = "session.started";
    pub const SESSION_ENDED: &str = "session.ended";
    /// 运行器报告的会话用量（[`SessionUsage`]）；会话结束后由调度器写入，一个会话可以有多条。
    pub const SESSION_USAGE: &str = "session.usage";
    pub const LEASE_ACQUIRED: &str = "lease.acquired";
    pub const LEASE_RENEWED: &str = "lease.renewed";
    pub const LEASE_EXPIRED: &str = "lease.expired";
    pub const LEASE_RELEASED: &str = "lease.released";
    pub const CHECKPOINT_WRITTEN: &str = "checkpoint.written";
    pub const RECEIPT_RECORDED: &str = "receipt.recorded";
    pub const CLAIM_SUBMITTED: &str = "claim.submitted";
    pub const GATE_EVALUATED: &str = "gate.evaluated";
    pub const DECISION_RECORDED: &str = "decision.recorded";
    pub const MESSAGE_SENT: &str = "message.sent";
    pub const MESSAGE_CONSUMED: &str = "message.consumed";
    pub const LOOP_DETECTED: &str = "loop.detected";
    /// 插件观察到的外部事件（协议 §8）；中性类型在 payload 的 `type` 里。
    pub const EXTERNAL_OBSERVED: &str = "external.observed";
    /// 对不上承诺（无主、有歧义）或观察阶段出错的外部事件（[`UnroutedRecord`]），落在
    /// `plugin:<插件ID>` 流上，只供值守人复核，不唤醒、不重开任何承诺（审计 005 E3）。
    pub const EXTERNAL_UNROUTED: &str = "external.unrouted";
    pub const EFFECT_REQUESTED: &str = "effect.requested";
    pub const EFFECT_EXECUTED: &str = "effect.executed";
    pub const EFFECT_FAILED: &str = "effect.failed";
    /// 宿主执行一次失败、随后退避重试同一申请（审计 005 E5）。不改副作用状态，只为逐次留痕。
    pub const EFFECT_ATTEMPT_FAILED: &str = "effect.attempt_failed";
    pub const EFFECT_OBSERVED: &str = "effect.observed";
    /// 负责人批准了待拍板的副作用（ask → 可执行）。
    pub const EFFECT_APPROVED: &str = "effect.approved";
    /// 负责人拒绝了待拍板的副作用。
    pub const EFFECT_REJECTED: &str = "effect.rejected";
    /// 执行前按当前配置重新守门，自动放行的依据失效（审计 003 H1）：转待拍板或拒绝。
    /// 原 `effect.requested` 不改写；结果没变时不落这条。
    pub const EFFECT_RECHECKED: &str = "effect.rechecked";
    /// 需要负责人拍板的事项（待拍板队列）。
    pub const DECISION_ESCALATED: &str = "decision.escalated";
}

pub mod plugin;
pub use plugin::*;

// ------------------------------------------------------------------ 对象（投影）

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GoalMode {
    Deliver,
    Improve,
    Explore,
    Maintain,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GoalStatus {
    Open,
    Closed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Goal {
    pub id: Id,
    pub parent: Option<Id>,
    pub title: String,
    /// 意图原文。交接包里逐字引用（ALN-2）。
    pub intent: String,
    /// 契约全文（markdown）。
    pub charter: String,
    pub mode: GoalMode,
    pub status: GoalStatus,
    /// 承诺默认继承的项目路径（git 仓库根目录），可以为空。
    pub project: Option<String>,
    pub created_at: Timestamp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Risk {
    Low,
    Medium,
    High,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Expect {
    /// 退出码为 0。
    Exit0,
    /// 退出码为 0，且标准输出是 JSON、按路径取到的值满足比较（数值判定）。
    Json(JsonExpect),
}

/// 一条机器检查：在提交的 sha 上跑 `run`，结果满足 `expect`。
/// 文本写法见 [`Check::parse`]。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Check {
    pub run: String,
    pub expect: Expect,
    /// 反证检查（VER-8）：命令还要在基线 sha 上失败，声明须给出基线并附上基线上的失败凭证。
    #[serde(default, skip_serializing_if = "is_false")]
    pub fails_on_base: bool,
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// 外部证据（VER-7）：关于外部系统状态的只读查询。查询文本记在凭证的 `cmd`，
/// 执行时间是 `started_at`，结果摘要哈希是 `output_hash`，保留的片段是 `output_tail`。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Evidence {
    /// 数据源标识，例如 `prod-metrics`、`issue-tracker`。
    pub source: String,
    /// 查询覆盖的时间窗，例如 `2026-12-01..2026-12-17`；`None` 表示执行时刻的快照。
    #[serde(default)]
    pub window: Option<String>,
    /// 结果由调用方提交（例如经 MCP 跑的查询），不是 cadre 亲自执行的。
    /// 这种凭证只能作为证据引用，不能满足验收检查。闸门实际只认 [`Receipt::executed`]，
    /// 这里是给人看的说明；内核在 `record_receipt` 时把它置为 true。
    #[serde(default)]
    pub reported: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Acceptance {
    pub checks: Vec<Check>,
    /// 需要判断的标准（M0 不审计，只展示）。
    pub criteria: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommitmentStatus {
    Open,
    Active,
    Claimed,
    Verified,
    Abandoned,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Commitment {
    pub id: Id,
    pub goal: Id,
    pub title: String,
    /// 追溯到契约的哪些条款（ALN-4），例如 `charter#终态-2`。
    pub traces_to: Vec<String>,
    pub acceptance: Acceptance,
    pub risk: Risk,
    pub status: CommitmentStatus,
    /// 改代码时使用的分支，例如 `cadre/G-1/C-3`。
    pub branch: Option<String>,
    pub created_at: Timestamp,
}

/// 同一范围（目标或承诺）同一时刻最多一个持有者（CON-2）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lease {
    pub scope: Id,
    pub session: Id,
    pub epoch: u64,
    pub expires_at: Timestamp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionStatus {
    Running,
    Ended,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EndReason {
    Released,
    Completed,
    ShiftCap,
    LeaseLost,
    Killed,
    Crashed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Session {
    pub id: Id,
    pub seat: Seat,
    pub scope: Id,
    pub runner: String,
    pub model: String,
    /// 本会话取得租约时的 epoch；之后所有写入都按它做 fencing。
    pub epoch: u64,
    pub status: SessionStatus,
    pub started_at: Timestamp,
    pub ended_at: Option<Timestamp>,
    pub end_reason: Option<EndReason>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Confidence {
    Low,
    Medium,
    High,
}

/// 交班检查点（CON-3），参照 SBAR。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Checkpoint {
    pub id: Id,
    pub scope: Id,
    pub session: Id,
    pub situation: String,
    pub background: Vec<String>,
    pub known: Vec<String>,
    pub ruled_out: Vec<String>,
    pub risks: Vec<String>,
    /// 必填，能直接执行的下一步。
    pub next_action: String,
    pub open_questions: Vec<String>,
    /// `branch@sha` 或 blob 哈希。
    pub artifacts: Vec<String>,
    pub confidence: Confidence,
    pub cites: Vec<Id>,
    pub at: Timestamp,
}

/// 执行凭证（VER-1）：`cadre run -- <cmd>` 产生。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Receipt {
    pub id: Id,
    pub session: Id,
    pub scope: Id,
    pub cmd: String,
    pub cwd: String,
    pub sha: Option<String>,
    pub dirty: bool,
    pub exit_code: i32,
    pub output_hash: String,
    pub output_tail: String,
    pub started_at: Timestamp,
    pub ended_at: Timestamp,
    /// 标准输出整体是 JSON（且不超过上限）时保存下来，供数值判定使用。
    /// 字段缺失表示没有采集；标准输出就是 `null` 时是 `Some(Value::Null)`。
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present_json"
    )]
    pub stdout_json: Option<serde_json::Value>,
    /// 外部证据凭证（VER-7）才有。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence: Option<Evidence>,
    /// 执行来源：只有内核经受信执行器（`Kernel::execute`，`cadre run` / `cadre evidence` 走这条路）
    /// 亲自执行的命令才为 true。经 `record_receipt` 上报的凭证一律为 false，不能满足验收检查。
    /// 旧账本里没有这个字段的凭证按 false 读（治理 §4.4）。
    #[serde(default, skip_serializing_if = "is_false")]
    pub executed: bool,
}

/// 字段出现就是 `Some`，哪怕值是 JSON `null`。
fn present_json<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> std::result::Result<Option<serde_json::Value>, D::Error> {
    serde_json::Value::deserialize(d).map(Some)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GateResult {
    pub passed: bool,
    /// 每项没过的原因，带复现方式。
    pub failures: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Claim {
    pub id: Id,
    pub commitment: Id,
    pub session: Id,
    pub sha: String,
    /// 反证检查的基线 sha（VER-8）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    pub receipts: Vec<Id>,
    pub notes: String,
    pub gate: GateResult,
    pub at: Timestamp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageKind {
    Actionable,
    Fyi,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Message {
    pub id: Id,
    pub to: Id,
    pub from: Actor,
    pub kind: MessageKind,
    pub body: String,
    pub taint: Taint,
    pub consumed: bool,
    pub at: Timestamp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Door {
    TwoWay,
    OneWay,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Decision {
    pub id: Id,
    pub scope: Id,
    pub question: String,
    pub choice: String,
    pub rationale: String,
    pub cost_if_wrong: String,
    pub door: Door,
    pub by: Actor,
    pub at: Timestamp,
}

// ------------------------------------------------------------------ 输入

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NewGoal {
    pub title: String,
    pub intent: String,
    pub charter: String,
    pub mode: GoalMode,
    pub parent: Option<Id>,
    pub project: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NewCommitment {
    pub goal: Id,
    pub title: String,
    pub traces_to: Vec<String>,
    pub acceptance: Acceptance,
    pub risk: Risk,
    pub branch: Option<String>,
}

/// `session.usage` 的 payload：运行器报告的一次会话用量。
/// 运行器给不出的字段：token 缺省为 0（没有这项），美元成本为 `None`（拿不到，不估算）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct SessionUsage {
    pub session: Id,
    #[serde(default)]
    pub input_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
    #[serde(default)]
    pub cache_read_tokens: u64,
    #[serde(default)]
    pub cache_write_tokens: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StartSession {
    pub seat: Seat,
    pub scope: Id,
    pub runner: String,
    pub model: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct NewCheckpoint {
    pub situation: String,
    pub background: Vec<String>,
    pub known: Vec<String>,
    pub ruled_out: Vec<String>,
    pub risks: Vec<String>,
    pub next_action: String,
    pub open_questions: Vec<String>,
    pub artifacts: Vec<String>,
    pub confidence: Option<Confidence>,
    pub cites: Vec<Id>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewReceipt {
    pub cmd: String,
    pub cwd: String,
    pub sha: Option<String>,
    pub dirty: bool,
    pub exit_code: i32,
    pub output_hash: String,
    pub output_tail: String,
    pub started_at: Timestamp,
    pub ended_at: Timestamp,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present_json"
    )]
    pub stdout_json: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence: Option<Evidence>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewClaim {
    pub commitment: Id,
    pub sha: String,
    /// 反证检查的基线 sha；验收里有 `fails_on_base` 的检查时必填。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    pub receipts: Vec<Id>,
    pub notes: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NewMessage {
    pub to: Id,
    pub kind: MessageKind,
    pub body: String,
    pub taint: Taint,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NewDecision {
    pub scope: Id,
    pub question: String,
    pub choice: String,
    pub rationale: String,
    pub cost_if_wrong: String,
    pub door: Door,
}

/// 写操作的公共上下文。
#[derive(Debug, Clone, PartialEq, Default)]
pub struct WriteOpts {
    /// 同一个 key 重复提交时返回第一次的结果，不重复写入。
    pub idempotency_key: Option<String>,
}

// ------------------------------------------------------------------ 错误

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ErrorCode {
    NotFound,
    InvalidInput,
    StaleEpoch,
    LeaseHeld,
    NoLease,
    SessionEnded,
    BadToken,
    GateFailed,
    InvalidState,
    Storage,
}

/// 所有错误都带 `fix`：agent 读错误就知道怎么改（见 docs/design/04-protocol.md）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[error("{code:?}: {message}（{fix}）")]
pub struct CadreError {
    pub code: ErrorCode,
    pub message: String,
    pub fix: String,
}

impl CadreError {
    pub fn new(code: ErrorCode, message: impl Into<String>, fix: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            fix: fix.into(),
        }
    }
}

pub type Result<T> = std::result::Result<T, CadreError>;

// ------------------------------------------------------------------ 读模型

/// 交接包编译器和 CLI 用的只读接口。内核实现它；测试可以用内存假实现。
pub trait ReadModel {
    fn goal(&self, id: &str) -> Result<Goal>;
    fn commitment(&self, id: &str) -> Result<Commitment>;
    fn commitments_of(&self, goal: &str) -> Result<Vec<Commitment>>;
    fn session(&self, id: &str) -> Result<Session>;
    fn lease(&self, scope: &str) -> Result<Option<Lease>>;
    /// 范围内最新的 n 个检查点，新的在前。
    fn checkpoints(&self, scope: &str, limit: usize) -> Result<Vec<Checkpoint>>;
    /// 未消费的消息，旧的在前。
    fn pending_messages(&self, scope: &str) -> Result<Vec<Message>>;
    /// 与范围相关的决定（范围本身和它所属的目标链），新的在前。
    fn decisions(&self, scope: &str) -> Result<Vec<Decision>>;
    fn receipts_of(&self, scope: &str) -> Result<Vec<Receipt>>;
    fn claims_of(&self, commitment: &str) -> Result<Vec<Claim>>;
    /// 原始事件，按全局顺序。`after` 为某个事件 ID 时只返回其后的。
    fn events(&self, stream: Option<&str>, after: Option<&str>, limit: usize)
    -> Result<Vec<Event>>;
}

/// 整串用单引号包起来，内部的单引号写成 `'\''`；空串得到 `''`。
pub fn shell_single_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// 给人复制粘贴用的验收命令：`cadre run -- '<检查文本>'`。
/// 检查文本整体当作一个参数，`cadre run` 只收到一个参数时原样交给 `sh -c`，
/// 记录的命令与检查文本逐字一致，闸门判定无需放松。
pub fn run_command_line(check: &str) -> String {
    format!("cadre run -- {}", shell_single_quote(check.trim()))
}

#[cfg(test)]
mod quote_tests {
    use super::*;

    #[test]
    fn single_quote_escapes_embedded_quotes() {
        assert_eq!(shell_single_quote("a b"), "'a b'");
        assert_eq!(shell_single_quote("echo 'hi'"), r"'echo '\''hi'\'''");
        assert_eq!(shell_single_quote(""), "''");
    }

    #[test]
    fn run_command_line_wraps_whole_check() {
        assert_eq!(
            run_command_line(" cargo fmt --all --check && cargo test "),
            "cadre run -- 'cargo fmt --all --check && cargo test'"
        );
    }
}
