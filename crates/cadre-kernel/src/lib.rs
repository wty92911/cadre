//! Cadre 内核：唯一的账本写入口（书记官）、租约与 fencing、检查点、凭证、完成闸门。
//!
//! 确定性：不调用大模型，不读系统时钟以外的环境（时钟可注入）。
//! 行为规格见 docs/design/m0-spec.md。

use std::path::Path;
use std::sync::Arc;

use cadre_types::*;

/// 内核参数。默认值见 m0-spec。
#[derive(Debug, Clone)]
pub struct KernelConfig {
    /// 租约时长（毫秒），默认 20 分钟。
    pub lease_ttl_ms: i64,
    /// 同一 next_action 连续出现多少次判为打转（AUT-5），默认 3。
    pub loop_threshold: usize,
    /// realm 名，写进 describe 输出。
    pub realm: String,
}

impl Default for KernelConfig {
    fn default() -> Self {
        Self {
            lease_ttl_ms: 20 * 60 * 1000,
            loop_threshold: 3,
            realm: "personal".into(),
        }
    }
}

/// 会话凭据：内核签发，会话每次写入都带上。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionToken(pub String);

/// `tick` 发现的、需要调度器处理的事。
#[derive(Debug, Clone, PartialEq)]
pub enum TickFinding {
    /// 租约过期，范围空出来了。
    LeaseExpired { scope: Id, session: Id },
    /// 同一 next_action 重复出现（AUT-5）。
    LoopDetected {
        scope: Id,
        session: Id,
        next_action: String,
    },
}

pub struct Kernel {
    // 实现自定：连接、时钟、配置……
    _private: (),
}

impl Kernel {
    /// 打开（或创建）一个 realm 账本。
    pub fn open(path: &Path, config: KernelConfig, clock: Arc<dyn Clock>) -> Result<Self> {
        let _ = (path, config, clock);
        todo!()
    }

    /// 内存账本，测试和仿真用。
    pub fn in_memory(config: KernelConfig, clock: Arc<dyn Clock>) -> Result<Self> {
        let _ = (config, clock);
        todo!()
    }

    pub fn config(&self) -> &KernelConfig {
        todo!()
    }

    // ---------------------------------------------------------- Principal / 内核自身的写入

    pub fn create_goal(&self, actor: &Actor, input: NewGoal, opts: WriteOpts) -> Result<Goal> {
        let _ = (actor, input, opts);
        todo!()
    }

    pub fn close_goal(&self, actor: &Actor, goal: &str) -> Result<Goal> {
        let _ = (actor, goal);
        todo!()
    }

    /// Principal 或内核直接开承诺（不需要会话）。
    pub fn open_commitment_by(
        &self,
        actor: &Actor,
        input: NewCommitment,
        opts: WriteOpts,
    ) -> Result<Commitment> {
        let _ = (actor, input, opts);
        todo!()
    }

    /// 开会话并取得范围的租约（epoch + 1）。范围已被未过期租约持有时返回 LEASE_HELD。
    pub fn start_session(&self, input: StartSession) -> Result<(Session, SessionToken)> {
        let _ = input;
        todo!()
    }

    /// 结束会话；如果它还持有租约，一并释放。
    pub fn end_session(&self, session: &str, reason: EndReason) -> Result<Session> {
        let _ = (session, reason);
        todo!()
    }

    pub fn send_message(
        &self,
        from: &Actor,
        input: NewMessage,
        opts: WriteOpts,
    ) -> Result<Message> {
        let _ = (from, input, opts);
        todo!()
    }

    /// 过期租约、检测打转。调度器周期性调用。
    pub fn tick(&self) -> Result<Vec<TickFinding>> {
        todo!()
    }

    // ---------------------------------------------------------- 会话的写入（都做 fencing）

    /// 解析令牌，返回会话。会话已结束返回 SESSION_ENDED。
    pub fn authenticate(&self, token: &SessionToken) -> Result<Session> {
        let _ = token;
        todo!()
    }

    pub fn open_commitment(
        &self,
        token: &SessionToken,
        input: NewCommitment,
        opts: WriteOpts,
    ) -> Result<Commitment> {
        let _ = (token, input, opts);
        todo!()
    }

    /// 写检查点并续租。next_action 为空返回 INVALID_INPUT。
    pub fn checkpoint(
        &self,
        token: &SessionToken,
        input: NewCheckpoint,
        opts: WriteOpts,
    ) -> Result<Checkpoint> {
        let _ = (token, input, opts);
        todo!()
    }

    pub fn record_receipt(
        &self,
        token: &SessionToken,
        input: NewReceipt,
        opts: WriteOpts,
    ) -> Result<Receipt> {
        let _ = (token, input, opts);
        todo!()
    }

    /// 提交完成声明并过闸门（VER-1/VER-2 的 M0 版本）。闸门不过时仍记录声明，返回的 Claim.gate.passed = false。
    pub fn claim(&self, token: &SessionToken, input: NewClaim, opts: WriteOpts) -> Result<Claim> {
        let _ = (token, input, opts);
        todo!()
    }

    pub fn decide(
        &self,
        token: &SessionToken,
        input: NewDecision,
        opts: WriteOpts,
    ) -> Result<Decision> {
        let _ = (token, input, opts);
        todo!()
    }

    pub fn message_from_session(
        &self,
        token: &SessionToken,
        input: NewMessage,
        opts: WriteOpts,
    ) -> Result<Message> {
        let _ = (token, input, opts);
        todo!()
    }

    /// 把范围内未消费的消息标为已消费（交接包取走之后调用）。
    pub fn consume_messages(&self, token: &SessionToken, ids: &[Id]) -> Result<()> {
        let _ = (token, ids);
        todo!()
    }

    /// 写最后一个检查点、释放租约、结束会话。
    pub fn release(
        &self,
        token: &SessionToken,
        final_checkpoint: NewCheckpoint,
    ) -> Result<Session> {
        let _ = (token, final_checkpoint);
        todo!()
    }

    // ---------------------------------------------------------- 查询（ReadModel 之外的）

    pub fn goals(&self) -> Result<Vec<Goal>> {
        todo!()
    }

    /// 可以派工的承诺：状态为 open/active、没有未过期租约、所属目标 open。
    pub fn staffable_commitments(&self) -> Result<Vec<Commitment>> {
        todo!()
    }

    pub fn running_sessions(&self) -> Result<Vec<Session>> {
        todo!()
    }

    /// 校验整条哈希链，返回事件数。
    pub fn verify_chain(&self) -> Result<u64> {
        todo!()
    }
}

impl ReadModel for Kernel {
    fn goal(&self, id: &str) -> Result<Goal> {
        let _ = id;
        todo!()
    }
    fn commitment(&self, id: &str) -> Result<Commitment> {
        let _ = id;
        todo!()
    }
    fn commitments_of(&self, goal: &str) -> Result<Vec<Commitment>> {
        let _ = goal;
        todo!()
    }
    fn session(&self, id: &str) -> Result<Session> {
        let _ = id;
        todo!()
    }
    fn lease(&self, scope: &str) -> Result<Option<Lease>> {
        let _ = scope;
        todo!()
    }
    fn checkpoints(&self, scope: &str, limit: usize) -> Result<Vec<Checkpoint>> {
        let _ = (scope, limit);
        todo!()
    }
    fn pending_messages(&self, scope: &str) -> Result<Vec<Message>> {
        let _ = scope;
        todo!()
    }
    fn decisions(&self, scope: &str) -> Result<Vec<Decision>> {
        let _ = scope;
        todo!()
    }
    fn receipts_of(&self, scope: &str) -> Result<Vec<Receipt>> {
        let _ = scope;
        todo!()
    }
    fn claims_of(&self, commitment: &str) -> Result<Vec<Claim>> {
        let _ = commitment;
        todo!()
    }
    fn events(
        &self,
        stream: Option<&str>,
        after: Option<&str>,
        limit: usize,
    ) -> Result<Vec<Event>> {
        let _ = (stream, after, limit);
        todo!()
    }
}
