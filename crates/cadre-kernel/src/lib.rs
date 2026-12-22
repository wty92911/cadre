//! Cadre 内核：唯一的账本写入口（书记官）、租约与 fencing、检查点、凭证、完成闸门。
//!
//! 确定性：不调用大模型，不读系统时钟以外的环境（时钟可注入）。
//! 行为规格见 docs/design/m0-spec.md。
//!
//! 实现要点：
//! - 每个写操作是一个 `IMMEDIATE` 事务；事件追加和投影更新（[`projection::apply`]）在同一事务里。
//! - 投影只由事件决定，[`Kernel::rebuild_projections`] 重放全部事件可得到同样的投影。
//! - 内核不在内存里缓存状态，多个进程打开同一个库时读写一致。

pub mod exec;
mod external;
mod gate;
pub mod git;
mod projection;
mod query;
mod store;
#[cfg(test)]
mod tests;
mod wiring;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use cadre_types::*;
use rusqlite::{Connection, TransactionBehavior};
use serde_json::json;

pub use exec::{ExecIo, ExecOutcome, Executor, ProcessExecutor};
use projection::{ClaimSubmitted, GateEvaluated, Ref, SessionEnded, SessionStarted};
use query::{self as q, LeaseState, Scope};
use store::{Draft, Keyed, SqlExt, storage, to_value};
pub use wiring::{
    FAILURE_HEAD_MISMATCH, FAILURE_NOT_APPLIED, FAILURE_RATE_LIMITED, FAILURE_REJECTED,
    FAILURE_UNKNOWN, RoutedPoll, Wake,
};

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
    conn: Mutex<Connection>,
    config: KernelConfig,
    clock: Arc<dyn Clock>,
    /// 受信执行路径（见 [`exec`]）。默认 [`ProcessExecutor`]，由构造内核的一方替换。
    executor: Arc<dyn Executor>,
    /// 当前的插件信任配置，按插件 ID。由组合根或插件宿主登记（[`Kernel::set_plugin_trust`]）；
    /// 没登记的插件，它报过的负责人动作一律不可信。
    trust: Mutex<std::collections::BTreeMap<String, PluginTrust>>,
}

/// [`Kernel::execute`] 的请求：在 `cwd` 里执行 `cmd`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecRequest {
    pub cmd: String,
    pub cwd: PathBuf,
    /// 外部证据凭证（`cadre evidence`）才有；`reported` 会被置为 false。
    pub evidence: Option<Evidence>,
}

/// 一个写事务里的上下文：同一操作的所有事件共用一个时间。
struct Ctx<'a> {
    conn: &'a Connection,
    now: Timestamp,
    config: &'a KernelConfig,
    /// 当前登记的插件信任配置（快照）。授权时按它重新核验负责人动作（审计 002 N2）。
    trust: Vec<PluginTrust>,
}

impl Ctx<'_> {
    fn emit(&self, d: Draft) -> Result<Event> {
        store::append(self.conn, self.now, d)
    }
    fn next_id(&self, prefix: &str) -> Result<Id> {
        store::next_id(self.conn, prefix)
    }
}

/// meta 表里 tick 游标的键：上次 tick 时的最大事件位置。
const TICK_CURSOR: &str = "tick_cursor";

fn invalid(message: impl Into<String>, fix: impl Into<String>) -> CadreError {
    CadreError::new(ErrorCode::InvalidInput, message, fix)
}

fn invalid_state(message: impl Into<String>, fix: impl Into<String>) -> CadreError {
    CadreError::new(ErrorCode::InvalidState, message, fix)
}

fn blank(s: &str) -> bool {
    s.trim().is_empty()
}

fn token_hash(token: &str) -> String {
    blake3::hash(token.as_bytes()).to_hex().to_string()
}

fn session_actor(s: &Session) -> Actor {
    Actor::Session {
        id: s.id.clone(),
        seat: s.seat,
        runner: s.runner.clone(),
        model: s.model.clone(),
    }
}

fn kernel_actor(component: &str) -> Actor {
    Actor::Kernel {
        component: component.into(),
    }
}

/// 打转检测用的规范化：去首尾空白、合并空白、小写。
fn normalize_action(s: &str) -> String {
    s.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn lease_fix(l: &Lease, now: Timestamp) -> String {
    let secs = ((l.expires_at - now).max(0) + 999) / 1000;
    format!(
        "范围 {} 正由会话 {} 持有（epoch {}），租约到 {}（约 {secs} 秒后）到期；等它 release 或过期后再接手",
        l.scope, l.session, l.epoch, l.expires_at
    )
}

impl Kernel {
    /// 打开（或创建）一个 realm 账本。
    pub fn open(path: &Path, config: KernelConfig, clock: Arc<dyn Clock>) -> Result<Self> {
        if let Some(dir) = path.parent()
            && !dir.as_os_str().is_empty()
        {
            std::fs::create_dir_all(dir).map_err(storage)?;
        }
        let conn = Connection::open(path).st()?;
        conn.busy_timeout(Duration::from_secs(5)).st()?;
        let _mode: String = conn
            .query_row("PRAGMA journal_mode = WAL", [], |r| r.get(0))
            .st()?;
        conn.pragma_update(None, "synchronous", "NORMAL").st()?;
        Self::init(conn, config, clock)
    }

    /// 内存账本，测试和仿真用。
    pub fn in_memory(config: KernelConfig, clock: Arc<dyn Clock>) -> Result<Self> {
        let conn = Connection::open_in_memory().st()?;
        Self::init(conn, config, clock)
    }

    fn init(mut conn: Connection, config: KernelConfig, clock: Arc<dyn Clock>) -> Result<Self> {
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .st()?;
        store::init_schema(&tx)?;
        tx.commit().st()?;
        Ok(Self {
            conn: Mutex::new(conn),
            config,
            clock,
            executor: Arc::new(ProcessExecutor),
            trust: Mutex::new(Default::default()),
        })
    }

    /// 换掉受信执行器。只该由组合根调用（仿真注入脚本化的执行器）；
    /// 谁能构造内核、谁能写账本文件，谁就在信任边界之内（治理 §4）。
    pub fn with_executor(mut self, executor: Arc<dyn Executor>) -> Self {
        self.executor = executor;
        self
    }

    pub fn config(&self) -> &KernelConfig {
        &self.config
    }

    /// 登记（或替换）一个插件当前的信任配置。授权和投影用到负责人动作时，
    /// 按这里的配置重新核验：插件现在仍是可证明账号、账号现在仍是负责人（审计 002 N2）。
    /// 只该由组合根或插件宿主按 realm 配置调用。
    pub fn set_plugin_trust(&self, trust: PluginTrust) {
        let mut m = self.trust.lock().unwrap_or_else(|e| e.into_inner());
        m.insert(trust.plugin.clone(), trust);
    }

    fn trust_snapshot(&self) -> Vec<PluginTrust> {
        let m = self.trust.lock().unwrap_or_else(|e| e.into_inner());
        m.values().cloned().collect()
    }

    fn write<T>(&self, f: impl FnOnce(&Ctx<'_>) -> Result<T>) -> Result<T> {
        let mut conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .st()?;
        let ctx = Ctx {
            conn: &tx,
            now: self.clock.now(),
            config: &self.config,
            trust: self.trust_snapshot(),
        };
        let out = f(&ctx)?; // 出错时事务随 drop 回滚
        tx.commit().st()?;
        Ok(out)
    }

    fn read<T>(&self, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        f(&conn)
    }

    // ---------------------------------------------------------- 内部：令牌、fencing、幂等

    /// 令牌 → 会话。不认识的令牌返回 BAD_TOKEN。
    fn lookup_token(conn: &Connection, token: &SessionToken) -> Result<Session> {
        q::session_by_token_hash(conn, &token_hash(&token.0))?.ok_or_else(|| {
            CadreError::new(
                ErrorCode::BadToken,
                "会话令牌无效",
                "检查 CADRE_SESSION_TOKEN；没有令牌就先 `cadre join --seat <席位> --scope <范围>`",
            )
        })
    }

    fn ensure_running(s: &Session) -> Result<()> {
        if s.status != SessionStatus::Running {
            return Err(CadreError::new(
                ErrorCode::SessionEnded,
                format!(
                    "会话 {} 已结束（{}），不能再写入",
                    s.id,
                    s.end_reason
                        .as_ref()
                        .map(store::enum_str)
                        .unwrap_or_default()
                ),
                format!(
                    "停止在 {} 上的工作；需要继续就重新 `cadre join --scope {}`，先读交接包",
                    s.scope, s.scope
                ),
            ));
        }
        Ok(())
    }

    /// 会话写入的 fencing：会话 running，且范围租约的持有者是它、epoch 一致。
    fn fence(conn: &Connection, s: &Session) -> Result<()> {
        Self::ensure_running(s)?;
        match q::lease_row(conn, &s.scope)? {
            Some((l, LeaseState::Held)) if l.session == s.id && l.epoch == s.epoch => Ok(()),
            other => {
                let now_holder = match other {
                    Some((l, LeaseState::Held)) => {
                        format!("现在由会话 {} 持有（epoch {}）", l.session, l.epoch)
                    }
                    _ => "现在没有人持有".to_string(),
                };
                Err(CadreError::new(
                    ErrorCode::StaleEpoch,
                    format!(
                        "会话 {} 的租约（epoch {}）已失效：范围 {} {now_holder}",
                        s.id, s.epoch, s.scope
                    ),
                    "停止写入，你的改动不会被接受；重新 `cadre join` 拿新令牌，先读交接包",
                ))
            }
        }
    }

    /// 令牌有效、会话 running、租约归它。
    fn session_for_write(conn: &Connection, token: &SessionToken) -> Result<Session> {
        let s = Self::lookup_token(conn, token)?;
        Self::fence(conn, &s)?;
        Ok(s)
    }

    /// 幂等键已用过 → 返回第一次写入的对象 ID；键被别的写入、别的请求内容用过 → INVALID_INPUT。
    /// 没有 `request_hash` 的旧事件（指纹机制之前写入）只比较种类。
    fn replayed_id(conn: &Connection, idem: &Keyed, kind: &str) -> Result<Option<Id>> {
        let Some(key) = idem.key.as_deref() else {
            return Ok(None);
        };
        let Some((k, payload)) = q::idempotent_event(conn, key)? else {
            return Ok(None);
        };
        if k != kind {
            return Err(invalid(
                format!("幂等键 {key} 已经用于另一种写入（{k}）"),
                "每个写操作用自己的幂等键，例如加上操作名前缀",
            ));
        }
        if let Some(prev) = payload.get(store::REQUEST_HASH).and_then(|v| v.as_str())
            && prev != idem.fp
        {
            return Err(invalid(
                format!("幂等键 {key} 已经用于内容不同的请求"),
                "同一个幂等键只能重试同一份请求；内容变了就换一个新键",
            ));
        }
        payload
            .get("id")
            .and_then(|v| v.as_str())
            .map(|s| Some(s.to_string()))
            .ok_or_else(|| storage(format!("幂等事件 {k} 的 payload 缺少 id")))
    }

    // ---------------------------------------------------------- Principal / 内核自身的写入

    pub fn create_goal(&self, actor: &Actor, input: NewGoal, opts: WriteOpts) -> Result<Goal> {
        self.write(|cx| {
            let idem = Keyed::new(&opts, kinds::GOAL_CREATED, "", &input)?;
            if let Some(id) = Self::replayed_id(cx.conn, &idem, kinds::GOAL_CREATED)? {
                return q::goal(cx.conn, &id);
            }
            if blank(&input.title) {
                return Err(invalid("目标标题为空", "用 `--title` 写一句话说明目标"));
            }
            if let Some(p) = &input.parent {
                q::goal(cx.conn, p)?;
            }
            let goal = Goal {
                id: cx.next_id("G")?,
                parent: input.parent,
                title: input.title,
                intent: input.intent,
                charter: input.charter,
                mode: input.mode,
                status: GoalStatus::Open,
                project: input.project,
                created_at: cx.now,
            };
            cx.emit(
                Draft::new(&goal.id, kinds::GOAL_CREATED, actor, to_value(&goal)?).keyed(idem),
            )?;
            Ok(goal)
        })
    }

    pub fn close_goal(&self, actor: &Actor, goal: &str) -> Result<Goal> {
        self.write(|cx| {
            let g = q::goal(cx.conn, goal)?;
            if g.status == GoalStatus::Closed {
                return Err(invalid_state(
                    format!("目标 {goal} 已经关闭"),
                    "不需要再关；用 `cadre show` 查看它的状态",
                ));
            }
            cx.emit(Draft::new(
                goal,
                kinds::GOAL_CLOSED,
                actor,
                to_value(&Ref { id: goal.into() })?,
            ))?;
            q::goal(cx.conn, goal)
        })
    }

    /// Principal 或内核直接开承诺（不需要会话）。
    pub fn open_commitment_by(
        &self,
        actor: &Actor,
        input: NewCommitment,
        opts: WriteOpts,
    ) -> Result<Commitment> {
        if matches!(actor, Actor::Session { .. }) {
            return Err(invalid(
                "会话不能用 open_commitment_by 开承诺",
                "会话请带令牌调用 open_commitment（CLI 会自动读取 CADRE_SESSION_TOKEN）",
            ));
        }
        self.write(|cx| {
            let idem = Keyed::new(&opts, kinds::COMMITMENT_OPENED, "", &input)?;
            if let Some(id) = Self::replayed_id(cx.conn, &idem, kinds::COMMITMENT_OPENED)? {
                return q::commitment(cx.conn, &id);
            }
            Self::create_commitment(cx, actor, None, input, idem)
        })
    }

    fn create_commitment(
        cx: &Ctx<'_>,
        actor: &Actor,
        epoch: Option<u64>,
        input: NewCommitment,
        idem: Keyed,
    ) -> Result<Commitment> {
        let g = q::goal(cx.conn, &input.goal)?;
        if g.status != GoalStatus::Open {
            return Err(invalid_state(
                format!("目标 {} 已关闭，不能再开承诺", g.id),
                "在仍然 open 的目标下开承诺",
            ));
        }
        if blank(&input.title) {
            return Err(invalid("承诺标题为空", "用 `--title` 写清这块工作做什么"));
        }
        let id = cx.next_id("C")?;
        let default = format!("cadre/{}/{id}", g.id);
        let branch = match input.branch {
            // 显式写出自己的默认名等于省略
            Some(b) if !blank(&b) && b.trim() != default => {
                let b = b.trim().to_string();
                check_reserved_branch(&b)?;
                b
            }
            _ => default,
        };
        // 审计 003 M1：显式给的和默认生成的分支一样，在同一事务里对最终分支核对重名和路径前缀。
        check_branch_unique(cx.conn, &branch)?;
        let c = Commitment {
            id,
            goal: g.id,
            title: input.title,
            traces_to: input.traces_to,
            acceptance: input.acceptance,
            risk: input.risk,
            status: CommitmentStatus::Open,
            branch: Some(branch),
            created_at: cx.now,
        };
        cx.emit(
            Draft::new(&c.id, kinds::COMMITMENT_OPENED, actor, to_value(&c)?)
                .epoch(epoch)
                .keyed(idem),
        )?;
        Ok(c)
    }

    /// 开会话并取得范围的租约（epoch + 1）。范围已被未过期租约持有时返回 LEASE_HELD。
    pub fn start_session(&self, input: StartSession) -> Result<(Session, SessionToken)> {
        self.write(|cx| {
            match q::scope(cx.conn, &input.scope)? {
                Scope::Goal(g) if g.status != GoalStatus::Open => {
                    return Err(invalid_state(
                        format!("目标 {} 已关闭，不能开会话", g.id),
                        "选一个 open 的目标或承诺",
                    ));
                }
                Scope::Commitment(c) if input.seat == Seat::Chief => {
                    return Err(invalid(
                        format!("chief 席位不能直接认领单个承诺 {}", c.id),
                        format!(
                            "chief 负责在目标范围（{}）统筹拆解、并发派工与进度；实现承诺请用 `--seat operator --scope {}` 派给独立执行者",
                            c.goal, c.id
                        ),
                    ));
                }
                Scope::Commitment(c)
                    if !matches!(c.status, CommitmentStatus::Open | CommitmentStatus::Active) =>
                {
                    return Err(invalid_state(
                        format!(
                            "承诺 {} 的状态是 {}，不能开会话",
                            c.id,
                            store::enum_str(&c.status)
                        ),
                        "只有 open 或 active 的承诺可以接手；用 `cadre status` 找可派工的承诺",
                    ));
                }
                _ => {}
            }
            let prev = q::lease_row(cx.conn, &input.scope)?;
            if let Some((l, LeaseState::Held)) = &prev {
                if l.expires_at >= cx.now {
                    return Err(CadreError::new(
                        ErrorCode::LeaseHeld,
                        format!("范围 {} 已被会话 {} 持有", l.scope, l.session),
                        lease_fix(l, cx.now),
                    ));
                }
                // 已过期但还没被 tick 收回：就地收回，再发新租约。
                Self::expire_lease(cx, l, "lease")?;
            }
            let epoch = prev.map(|(l, _)| l.epoch).unwrap_or(0) + 1;
            let token = SessionToken(
                store::random_bytes::<32>()?
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect(),
            );
            let session = Session {
                id: cx.next_id("S")?,
                seat: input.seat,
                scope: input.scope.clone(),
                runner: input.runner,
                model: input.model,
                epoch,
                status: SessionStatus::Running,
                started_at: cx.now,
                ended_at: None,
                end_reason: None,
            };
            let actor = session_actor(&session);
            let started = cx.emit(
                Draft::new(
                    &session.id,
                    kinds::SESSION_STARTED,
                    &actor,
                    to_value(&SessionStarted {
                        session: session.clone(),
                        token_hash: token_hash(&token.0),
                    })?,
                )
                .epoch(Some(epoch)),
            )?;
            let lease = Lease {
                scope: input.scope.clone(),
                session: session.id.clone(),
                epoch,
                expires_at: cx.now + cx.config.lease_ttl_ms,
            };
            cx.emit(
                Draft::new(
                    &input.scope,
                    kinds::LEASE_ACQUIRED,
                    &actor,
                    to_value(&lease)?,
                )
                .epoch(Some(epoch))
                .caused_by(&started),
            )?;
            Ok((session, token))
        })
    }

    /// 写 lease.expired，并以 LeaseLost 结束持有它的会话。
    fn expire_lease(cx: &Ctx<'_>, l: &Lease, component: &str) -> Result<()> {
        let actor = kernel_actor(component);
        let ev = cx.emit(
            Draft::new(&l.scope, kinds::LEASE_EXPIRED, &actor, to_value(l)?).epoch(Some(l.epoch)),
        )?;
        if let Some(s) = q::find_session(cx.conn, &l.session)?
            && s.status == SessionStatus::Running
        {
            Self::emit_session_end(cx, &s, EndReason::LeaseLost, &actor, Some(&ev))?;
        }
        Ok(())
    }

    fn emit_session_end(
        cx: &Ctx<'_>,
        s: &Session,
        reason: EndReason,
        actor: &Actor,
        cause: Option<&Event>,
    ) -> Result<()> {
        let mut d = Draft::new(
            &s.id,
            kinds::SESSION_ENDED,
            actor,
            to_value(&SessionEnded {
                id: s.id.clone(),
                reason,
                at: cx.now,
            })?,
        )
        .epoch(Some(s.epoch));
        if let Some(e) = cause {
            d = d.caused_by(e);
        }
        cx.emit(d)?;
        Ok(())
    }

    /// 本会话持有范围租约时，写 lease.released。
    fn release_lease_of(cx: &Ctx<'_>, s: &Session, actor: &Actor) -> Result<()> {
        if let Some(l) = q::held_lease(cx.conn, &s.scope)?
            && l.session == s.id
            && l.epoch == s.epoch
        {
            cx.emit(
                Draft::new(&l.scope, kinds::LEASE_RELEASED, actor, to_value(&l)?)
                    .epoch(Some(l.epoch)),
            )?;
        }
        Ok(())
    }

    /// 结束会话；如果它还持有租约，一并释放。会话已经结束时原样返回，不写事件。
    pub fn end_session(&self, session: &str, reason: EndReason) -> Result<Session> {
        self.write(|cx| {
            let s = q::session(cx.conn, session)?;
            if s.status == SessionStatus::Ended {
                return Ok(s);
            }
            let actor = kernel_actor("session");
            Self::release_lease_of(cx, &s, &actor)?;
            Self::emit_session_end(cx, &s, reason, &actor, None)?;
            q::session(cx.conn, session)
        })
    }

    /// 记下运行器报告的会话用量（`session.usage`）。会话通常已经结束（release 在进程退出之前），
    /// 所以不看会话状态，只要求会话存在；不改投影，简报按事件汇总。
    pub fn record_usage(&self, usage: SessionUsage) -> Result<Event> {
        self.write(|cx| {
            let s = q::session(cx.conn, &usage.session)?;
            if usage.cost_usd.is_some_and(|c| !c.is_finite() || c < 0.0) {
                return Err(invalid(
                    "美元成本必须是非负有限数",
                    "运行器给不出成本时 cost_usd 留空，不要填估算值",
                ));
            }
            cx.emit(
                Draft::new(
                    &s.id,
                    kinds::SESSION_USAGE,
                    &kernel_actor("runner"),
                    to_value(&usage)?,
                )
                .epoch(Some(s.epoch)),
            )
        })
    }

    pub fn send_message(
        &self,
        from: &Actor,
        input: NewMessage,
        opts: WriteOpts,
    ) -> Result<Message> {
        // 会话身份只能由令牌换来（`message_from_session`），不接受调用方自报，
        // 否则失租的旧会话可以绕过令牌校验和 fencing 写入可信消息。
        if matches!(from, Actor::Session { .. }) {
            return Err(invalid(
                "send_message 不接受会话身份",
                "会话发消息要带令牌（`cadre message`，内核走 message_from_session）",
            ));
        }
        self.write(|cx| {
            let idem = Keyed::new(&opts, kinds::MESSAGE_SENT, "", &input)?;
            if let Some(id) = Self::replayed_id(cx.conn, &idem, kinds::MESSAGE_SENT)? {
                return Self::message_by_id(cx.conn, &id);
            }
            Self::create_message(cx, from, None, input, idem)
        })
    }

    fn message_by_id(conn: &Connection, id: &str) -> Result<Message> {
        q::find_message(conn, id)?.ok_or_else(|| q::not_found("消息", id))
    }

    fn create_message(
        cx: &Ctx<'_>,
        from: &Actor,
        epoch: Option<u64>,
        input: NewMessage,
        idem: Keyed,
    ) -> Result<Message> {
        q::scope(cx.conn, &input.to)?;
        if blank(&input.body) {
            return Err(invalid("消息正文为空", "写清楚要对方知道或做什么"));
        }
        let m = Message {
            id: cx.next_id("M")?,
            to: input.to,
            from: from.clone(),
            kind: input.kind,
            body: input.body,
            taint: input.taint,
            consumed: false,
            at: cx.now,
        };
        cx.emit(
            Draft::new(&m.to, kinds::MESSAGE_SENT, from, to_value(&m)?)
                .epoch(epoch)
                .keyed(idem)
                .taint(m.taint.clone()),
        )?;
        Ok(m)
    }

    /// 过期租约、检测打转。调度器周期性调用。
    pub fn tick(&self) -> Result<Vec<TickFinding>> {
        self.write(|cx| {
            let mut findings = Vec::new();
            for l in q::overdue_leases(cx.conn, cx.now)? {
                Self::expire_lease(cx, &l, "tick")?;
                findings.push(TickFinding::LeaseExpired {
                    scope: l.scope,
                    session: l.session,
                });
            }
            let cursor: i64 = store::meta_get(cx.conn, TICK_CURSOR)?
                .and_then(|v| v.parse().ok())
                .unwrap_or(0);
            for (_, p) in q::loop_events_after(cx.conn, cursor)? {
                let field = |k: &str| {
                    p.get(k)
                        .and_then(|v| v.as_str())
                        .unwrap_or_default()
                        .to_string()
                };
                findings.push(TickFinding::LoopDetected {
                    scope: field("scope"),
                    session: field("session"),
                    next_action: field("next_action"),
                });
            }
            store::meta_set(
                cx.conn,
                TICK_CURSOR,
                &q::max_event_pos(cx.conn)?.to_string(),
            )?;
            Ok(findings)
        })
    }

    // ---------------------------------------------------------- 会话的写入（都做 fencing）

    /// 解析令牌，返回会话。会话已结束返回 SESSION_ENDED。
    pub fn authenticate(&self, token: &SessionToken) -> Result<Session> {
        self.read(|conn| {
            let s = Self::lookup_token(conn, token)?;
            Self::ensure_running(&s)?;
            Ok(s)
        })
    }

    pub fn open_commitment(
        &self,
        token: &SessionToken,
        input: NewCommitment,
        opts: WriteOpts,
    ) -> Result<Commitment> {
        self.write(|cx| {
            let s = Self::lookup_token(cx.conn, token)?;
            let idem = Keyed::new(&opts, kinds::COMMITMENT_OPENED, &s.scope, &input)?;
            if let Some(id) = Self::replayed_id(cx.conn, &idem, kinds::COMMITMENT_OPENED)? {
                return q::commitment(cx.conn, &id);
            }
            Self::fence(cx.conn, &s)?;
            if let Some(b) = input.branch.as_deref().filter(|b| !blank(b)) {
                check_session_branch(&input.goal, b.trim())?;
            }
            let allowed = s.scope == input.goal
                || matches!(q::find_commitment(cx.conn, &s.scope)?, Some(c) if c.goal == input.goal);
            if !allowed {
                return Err(invalid(
                    format!(
                        "会话 {} 的范围是 {}，不能在目标 {} 下开承诺",
                        s.id, s.scope, input.goal
                    ),
                    "只能在自己范围所在的目标下开承诺；别的目标请发消息给它的负责人",
                ));
            }
            Self::create_commitment(
                cx,
                &session_actor(&s),
                Some(s.epoch),
                input,
                idem,
            )
        })
    }

    /// 写检查点并续租。next_action 为空返回 INVALID_INPUT。
    pub fn checkpoint(
        &self,
        token: &SessionToken,
        input: NewCheckpoint,
        opts: WriteOpts,
    ) -> Result<Checkpoint> {
        self.write(|cx| {
            let s = Self::lookup_token(cx.conn, token)?;
            let idem = Keyed::new(&opts, kinds::CHECKPOINT_WRITTEN, &s.scope, &input)?;
            if let Some(id) = Self::replayed_id(cx.conn, &idem, kinds::CHECKPOINT_WRITTEN)? {
                return q::find_checkpoint(cx.conn, &id)?
                    .ok_or_else(|| q::not_found("检查点", &id));
            }
            Self::fence(cx.conn, &s)?;
            Self::write_checkpoint(cx, &s, input, idem, true)
        })
    }

    fn write_checkpoint(
        cx: &Ctx<'_>,
        s: &Session,
        input: NewCheckpoint,
        idem: Keyed,
        renew: bool,
    ) -> Result<Checkpoint> {
        if blank(&input.situation) {
            return Err(invalid(
                "检查点的 situation 为空",
                "用一两句话写现在处于什么状态（`--situation`）",
            ));
        }
        if blank(&input.next_action) {
            return Err(invalid(
                "检查点的 next_action 为空",
                "写下一步具体做什么，粒度要能让接手的人直接执行（`--next`）",
            ));
        }
        let cp = Checkpoint {
            id: cx.next_id("K")?,
            scope: s.scope.clone(),
            session: s.id.clone(),
            situation: input.situation,
            background: input.background,
            known: input.known,
            ruled_out: input.ruled_out,
            risks: input.risks,
            next_action: input.next_action,
            open_questions: input.open_questions,
            artifacts: input.artifacts,
            confidence: input.confidence.unwrap_or(Confidence::Medium),
            cites: input.cites,
            at: cx.now,
        };
        let actor = session_actor(s);
        let ev = cx.emit(
            Draft::new(&s.scope, kinds::CHECKPOINT_WRITTEN, &actor, to_value(&cp)?)
                .epoch(Some(s.epoch))
                .keyed(idem),
        )?;
        if renew {
            let lease = Lease {
                scope: s.scope.clone(),
                session: s.id.clone(),
                epoch: s.epoch,
                expires_at: cx.now + cx.config.lease_ttl_ms,
            };
            cx.emit(
                Draft::new(&s.scope, kinds::LEASE_RENEWED, &actor, to_value(&lease)?)
                    .epoch(Some(s.epoch))
                    .caused_by(&ev),
            )?;
        }
        Self::detect_loop(cx, s, &cp, &ev)?;
        Ok(cp)
    }

    /// 最近 loop_threshold 个检查点（含本次）的 next_action 规范化后相同 → loop.detected。
    /// 连续相同的个数恰好等于阈值时才报，所以同一连串只报一次。
    fn detect_loop(cx: &Ctx<'_>, s: &Session, cp: &Checkpoint, ev: &Event) -> Result<()> {
        let threshold = cx.config.loop_threshold;
        if threshold == 0 {
            return Ok(());
        }
        let target = normalize_action(&cp.next_action);
        let streak = q::checkpoints(cx.conn, &s.scope, threshold + 1)?
            .iter()
            .take_while(|c| normalize_action(&c.next_action) == target)
            .count();
        if streak == threshold {
            cx.emit(
                Draft::new(
                    &s.scope,
                    kinds::LOOP_DETECTED,
                    &kernel_actor("loop"),
                    json!({
                        "scope": s.scope,
                        "session": s.id,
                        "next_action": cp.next_action,
                        "count": streak,
                        "checkpoint": cp.id,
                    }),
                )
                .epoch(Some(s.epoch))
                .caused_by(ev),
            )?;
        }
        Ok(())
    }

    /// 记录调用方**上报**的凭证（例如 MCP 的 `evidence` 工具）。内核没看到它被执行，
    /// 所以凭证一律 `executed = false`，外部证据标 `reported = true`；可以作为证据引用，
    /// 不能满足验收检查。要可验收的执行凭证用 [`Kernel::execute`]。
    pub fn record_receipt(
        &self,
        token: &SessionToken,
        mut input: NewReceipt,
        opts: WriteOpts,
    ) -> Result<Receipt> {
        if let Some(ev) = &mut input.evidence {
            ev.reported = true;
        }
        self.store_receipt(token, input, false, opts)
    }

    /// 受信执行路径：内核用自己的 [`Executor`] 执行命令，按执行结果记录凭证（`executed = true`）。
    /// `cadre run` 和 `cadre evidence` 走这里。
    pub fn execute(
        &self,
        token: &SessionToken,
        req: ExecRequest,
        io: ExecIo,
        opts: WriteOpts,
    ) -> Result<Receipt> {
        if blank(&req.cmd) {
            return Err(invalid(
                "没有要执行的命令",
                "用法：cadre run -- <命令…>，例如 cadre run -- cargo test",
            ));
        }
        // 先确认能写，免得跑完一个十分钟的测试才发现会话已经结束。
        self.read(|conn| {
            let s = Self::lookup_token(conn, token)?;
            Self::fence(conn, &s)
        })?;
        let started_at = self.clock.now();
        let out = self.executor.run(&req.cmd, &req.cwd, io)?;
        let ended_at = self.clock.now();
        let evidence = req.evidence.map(|e| Evidence {
            reported: false,
            ..e
        });
        self.store_receipt(
            token,
            NewReceipt {
                cmd: req.cmd,
                cwd: req.cwd.display().to_string(),
                sha: out.sha,
                dirty: out.dirty,
                exit_code: out.exit_code,
                output_hash: out.output_hash,
                output_tail: out.output_tail,
                started_at,
                ended_at,
                stdout_json: out.stdout_json,
                evidence,
            },
            true,
            opts,
        )
    }

    /// 测试用：跳过执行器直接记一张 `executed = true` 的凭证。
    #[cfg(test)]
    pub(crate) fn record_executed(
        &self,
        token: &SessionToken,
        input: NewReceipt,
        opts: WriteOpts,
    ) -> Result<Receipt> {
        self.store_receipt(token, input, true, opts)
    }

    fn store_receipt(
        &self,
        token: &SessionToken,
        input: NewReceipt,
        executed: bool,
        opts: WriteOpts,
    ) -> Result<Receipt> {
        self.write(|cx| {
            let s = Self::lookup_token(cx.conn, token)?;
            let idem = Keyed::new(&opts, kinds::RECEIPT_RECORDED, &s.scope, &input)?;
            if let Some(id) = Self::replayed_id(cx.conn, &idem, kinds::RECEIPT_RECORDED)? {
                return q::find_receipt(cx.conn, &id)?.ok_or_else(|| q::not_found("凭证", &id));
            }
            Self::fence(cx.conn, &s)?;
            if blank(&input.cmd) {
                return Err(invalid(
                    "凭证的命令为空",
                    "用 `cadre run -- <命令>` 产生凭证",
                ));
            }
            if let Some(ev) = &input.evidence
                && blank(&ev.source)
            {
                return Err(invalid(
                    "外部证据凭证缺数据源标识",
                    "用 `cadre evidence --source <数据源> -- <只读查询命令>` 记录证据",
                ));
            }
            let r = Receipt {
                id: cx.next_id("R")?,
                session: s.id.clone(),
                scope: s.scope.clone(),
                cmd: input.cmd,
                cwd: input.cwd,
                sha: input.sha,
                dirty: input.dirty,
                exit_code: input.exit_code,
                output_hash: input.output_hash,
                output_tail: input.output_tail,
                started_at: input.started_at,
                ended_at: input.ended_at,
                stdout_json: input.stdout_json,
                evidence: input.evidence,
                executed,
            };
            cx.emit(
                Draft::new(
                    &s.scope,
                    kinds::RECEIPT_RECORDED,
                    &session_actor(&s),
                    to_value(&r)?,
                )
                .epoch(Some(s.epoch))
                .keyed(idem),
            )?;
            Ok(r)
        })
    }

    /// 提交完成声明并过闸门（VER-1/VER-2 的 M0 版本）。闸门不过时仍记录声明，返回的 Claim.gate.passed = false。
    pub fn claim(&self, token: &SessionToken, input: NewClaim, opts: WriteOpts) -> Result<Claim> {
        self.write(|cx| {
            let s = Self::lookup_token(cx.conn, token)?;
            let idem = Keyed::new(&opts, kinds::CLAIM_SUBMITTED, &s.scope, &input)?;
            if let Some(id) = Self::replayed_id(cx.conn, &idem, kinds::CLAIM_SUBMITTED)? {
                return q::claim(cx.conn, &id);
            }
            Self::fence(cx.conn, &s)?;
            let c = q::commitment(cx.conn, &input.commitment)?;
            if s.seat == Seat::Chief {
                return Err(invalid(
                    format!("chief 席位不能直接提交承诺 {} 的完成声明", c.id),
                    format!(
                        "由负责 {} 的 operator 在独立工作区运行 `cadre run` 拿凭证并提交 claim；chief 负责全局统筹、协调与验收",
                        c.id
                    ),
                ));
            }
            if s.scope != c.id && s.scope != c.goal {
                return Err(invalid(
                    format!("会话 {} 的范围是 {}，不能声明承诺 {}", s.id, s.scope, c.id),
                    "只能声明自己持有的承诺，或（Steward）自己目标下无人持有的承诺",
                ));
            }
            if s.scope == c.goal
                && let Some(l) = q::held_lease(cx.conn, &c.id)?
            {
                return Err(CadreError::new(
                    ErrorCode::LeaseHeld,
                    format!("承诺 {} 正由会话 {} 持有，不能替它声明", c.id, l.session),
                    lease_fix(&l, cx.now),
                ));
            }
            if !matches!(c.status, CommitmentStatus::Open | CommitmentStatus::Active) {
                return Err(invalid_state(
                    format!(
                        "承诺 {} 的状态是 {}，不能再声明",
                        c.id,
                        store::enum_str(&c.status)
                    ),
                    "已验收或已放弃的承诺不需要再声明；用 `cadre show` 查看",
                ));
            }
            let gate = gate::evaluate(cx.conn, &c, &input, self.executor.as_ref())?;
            let id = cx.next_id("L")?;
            let actor = session_actor(&s);
            let submitted = cx.emit(
                Draft::new(
                    &c.id,
                    kinds::CLAIM_SUBMITTED,
                    &actor,
                    to_value(&ClaimSubmitted {
                        id: id.clone(),
                        commitment: c.id.clone(),
                        session: s.id.clone(),
                        sha: input.sha.trim().to_string(),
                        base: input
                            .base
                            .as_deref()
                            .map(str::trim)
                            .filter(|b| !b.is_empty())
                            .map(str::to_string),
                        receipts: input.receipts,
                        notes: input.notes,
                        at: cx.now,
                    })?,
                )
                .epoch(Some(s.epoch))
                .keyed(idem),
            )?;
            let passed = gate.passed;
            cx.emit(
                Draft::new(
                    &c.id,
                    kinds::GATE_EVALUATED,
                    &kernel_actor("gate"),
                    to_value(&GateEvaluated {
                        claim: id.clone(),
                        commitment: c.id.clone(),
                        gate,
                    })?,
                )
                .epoch(Some(s.epoch))
                .caused_by(&submitted),
            )?;
            if passed {
                cx.emit(
                    Draft::new(
                        &c.id,
                        kinds::COMMITMENT_VERIFIED,
                        &kernel_actor("gate"),
                        json!({ "id": c.id, "claim": id }),
                    )
                    .epoch(Some(s.epoch))
                    .caused_by(&submitted),
                )?;
            }
            q::claim(cx.conn, &id)
        })
    }

    pub fn decide(
        &self,
        token: &SessionToken,
        input: NewDecision,
        opts: WriteOpts,
    ) -> Result<Decision> {
        self.write(|cx| {
            let s = Self::lookup_token(cx.conn, token)?;
            let idem = Keyed::new(&opts, kinds::DECISION_RECORDED, &s.scope, &input)?;
            if let Some(id) = Self::replayed_id(cx.conn, &idem, kinds::DECISION_RECORDED)? {
                return q::find_decision(cx.conn, &id)?.ok_or_else(|| q::not_found("决定", &id));
            }
            Self::fence(cx.conn, &s)?;
            let scope = if blank(&input.scope) {
                s.scope.clone()
            } else {
                input.scope.trim().to_string()
            };
            // 决定只能写在会话自己的范围或其下属范围：目标链里必须有会话的范围。
            if !q::scope_chain(cx.conn, &scope)?.contains(&s.scope) {
                return Err(invalid(
                    format!(
                        "会话 {} 的范围是 {}，无权在 {scope} 上写决定",
                        s.id, s.scope
                    ),
                    "只能在自己的范围或其下属范围记决定；别的范围的事用 `cadre message` 告诉对方",
                ));
            }
            if blank(&input.question) || blank(&input.choice) {
                return Err(invalid(
                    "决定缺少问题或选择",
                    "用 `--question` 写要决定什么，`--choice` 写选了什么",
                ));
            }
            let d = Decision {
                id: cx.next_id("D")?,
                scope,
                question: input.question,
                choice: input.choice,
                rationale: input.rationale,
                cost_if_wrong: input.cost_if_wrong,
                door: input.door,
                by: session_actor(&s),
                at: cx.now,
            };
            cx.emit(
                Draft::new(&d.scope, kinds::DECISION_RECORDED, &d.by, to_value(&d)?)
                    .epoch(Some(s.epoch))
                    .keyed(idem),
            )?;
            Ok(d)
        })
    }

    pub fn message_from_session(
        &self,
        token: &SessionToken,
        input: NewMessage,
        opts: WriteOpts,
    ) -> Result<Message> {
        self.write(|cx| {
            let s = Self::lookup_token(cx.conn, token)?;
            let idem = Keyed::new(&opts, kinds::MESSAGE_SENT, "", &input)?;
            if let Some(id) = Self::replayed_id(cx.conn, &idem, kinds::MESSAGE_SENT)? {
                return Self::message_by_id(cx.conn, &id);
            }
            Self::fence(cx.conn, &s)?;
            Self::create_message(cx, &session_actor(&s), Some(s.epoch), input, idem)
        })
    }

    /// 把范围内未消费的消息标为已消费（交接包取走之后调用）。已消费的跳过。
    pub fn consume_messages(&self, token: &SessionToken, ids: &[Id]) -> Result<()> {
        self.write(|cx| {
            let s = Self::session_for_write(cx.conn, token)?;
            let actor = session_actor(&s);
            for id in ids {
                let m = Self::message_by_id(cx.conn, id)?;
                if m.to != s.scope {
                    return Err(invalid(
                        format!("消息 {id} 发给 {}，不在会话范围 {} 内", m.to, s.scope),
                        "只能消费发给自己范围的消息",
                    ));
                }
                if m.consumed {
                    continue;
                }
                cx.emit(
                    Draft::new(
                        &m.to,
                        kinds::MESSAGE_CONSUMED,
                        &actor,
                        to_value(&Ref { id: m.id.clone() })?,
                    )
                    .epoch(Some(s.epoch)),
                )?;
            }
            Ok(())
        })
    }

    /// 写最后一个检查点、释放租约、结束会话。
    pub fn release(
        &self,
        token: &SessionToken,
        final_checkpoint: NewCheckpoint,
    ) -> Result<Session> {
        self.write(|cx| {
            let s = Self::session_for_write(cx.conn, token)?;
            Self::write_checkpoint(cx, &s, final_checkpoint, Keyed::none(), false)?;
            let actor = session_actor(&s);
            Self::release_lease_of(cx, &s, &actor)?;
            Self::emit_session_end(cx, &s, EndReason::Released, &actor, None)?;
            q::session(cx.conn, &s.id)
        })
    }

    // ---------------------------------------------------------- 查询（ReadModel 之外的）

    pub fn goals(&self) -> Result<Vec<Goal>> {
        self.read(q::goals)
    }

    /// 可以派工的承诺：状态为 open/active、没有未过期租约、所属目标 open。
    pub fn staffable_commitments(&self) -> Result<Vec<Commitment>> {
        self.read(q::staffable_commitments)
    }

    pub fn running_sessions(&self) -> Result<Vec<Session>> {
        self.read(q::running_sessions)
    }

    /// 校验整条哈希链，返回事件数。
    pub fn verify_chain(&self) -> Result<u64> {
        self.read(store::verify_chain)
    }

    /// 只给测试用（feature `legacy-ledger`）：绕过所有规则直接追加一条事件，
    /// 用来复现旧版本写下的账本。哈希链照常接上。
    #[cfg(feature = "legacy-ledger")]
    #[doc(hidden)]
    pub fn append_legacy_event(
        &self,
        stream: &str,
        kind: &'static str,
        actor: &Actor,
        taint: Taint,
        payload: serde_json::Value,
    ) -> Result<Event> {
        self.write(|cx| cx.emit(store::Draft::new(stream, kind, actor, payload).taint(taint)))
    }

    /// 清空投影表，从 events 重放重建。结果与增量维护的投影一致。
    pub fn rebuild_projections(&self) -> Result<()> {
        self.write(|cx| projection::rebuild(cx.conn))
    }
}

impl ReadModel for Kernel {
    fn goal(&self, id: &str) -> Result<Goal> {
        self.read(|c| q::goal(c, id))
    }
    fn commitment(&self, id: &str) -> Result<Commitment> {
        self.read(|c| q::commitment(c, id))
    }
    fn commitments_of(&self, goal: &str) -> Result<Vec<Commitment>> {
        self.read(|c| q::commitments_of(c, goal))
    }
    fn session(&self, id: &str) -> Result<Session> {
        self.read(|c| q::session(c, id))
    }
    fn lease(&self, scope: &str) -> Result<Option<Lease>> {
        self.read(|c| q::held_lease(c, scope))
    }
    fn checkpoints(&self, scope: &str, limit: usize) -> Result<Vec<Checkpoint>> {
        self.read(|c| q::checkpoints(c, scope, limit))
    }
    fn pending_messages(&self, scope: &str) -> Result<Vec<Message>> {
        self.read(|c| q::pending_messages(c, scope))
    }
    fn decisions(&self, scope: &str) -> Result<Vec<Decision>> {
        self.read(|c| q::decisions(c, scope))
    }
    fn receipts_of(&self, scope: &str) -> Result<Vec<Receipt>> {
        self.read(|c| q::receipts_of(c, scope))
    }
    fn claims_of(&self, commitment: &str) -> Result<Vec<Claim>> {
        self.read(|c| q::claims_of(c, commitment))
    }
    fn events(
        &self,
        stream: Option<&str>,
        after: Option<&str>,
        limit: usize,
    ) -> Result<Vec<Event>> {
        self.read(|c| q::events(c, stream, after, limit))
    }
}

/// 会话自己开承诺时的分支规则（审计 001 第 1 项、审计 002 N4）：抢救和派工都会在承诺分支上写，
/// 会话不能借此指向 `main`、`release/*`，也不能指向同项目别的目标或别的承诺的分支。
/// 分支必须在 `cadre/<本目标>/` 下；紧跟目标的一段不能是 `C-<数字>`（留给默认分支）；
/// 是合法的 git 分支名。唯一性和路径前缀在 `create_commitment` 里对最终分支统一核对。
fn check_session_branch(goal: &str, branch: &str) -> Result<()> {
    let reject = |why: &str| {
        Err(invalid(
            format!("会话不能把承诺分支设为 {branch}：{why}"),
            format!("省略 --branch 用默认的 cadre/{goal}/<承诺>，或用 cadre/{goal}/ 下另起的名字"),
        ))
    };
    if !valid_branch_name(branch) {
        return reject("不是合法的 git 分支名");
    }
    let Some(rest) = branch
        .strip_prefix("cadre/")
        .and_then(|r| r.strip_prefix(goal))
        .and_then(|r| r.strip_prefix('/'))
    else {
        return reject("不在本目标的命名空间里");
    };
    let first = rest.split('/').next().unwrap_or_default();
    if first
        .strip_prefix("C-")
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    {
        return reject("cadre/<目标>/C-<数字> 留给承诺的默认分支");
    }
    Ok(())
}

/// 显式指定的分支（负责人和会话都算）不能占默认名的地盘（审计 003 M1）：`cadre`、`cadre/<目标>`、
/// `cadre/<目标>/C-<数字>` 及其下的路径都留给内核生成的默认分支。否则负责人给别的目标指定的
/// `cadre/G-1/C-2` 会撞上 G-1 以后生成的默认名，而且因为编号在失败时回滚，那个目标就再也开不出承诺。
/// 这个地盘以外，负责人照旧自由命名。
fn check_reserved_branch(branch: &str) -> Result<()> {
    let mut segs = branch.split('/');
    if segs.next() != Some("cadre") {
        return Ok(());
    }
    let reserved = match (segs.next(), segs.next()) {
        (None, _) | (Some(_), None) => true,
        (Some(_), Some(third)) => third
            .strip_prefix("C-")
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())),
    };
    if reserved {
        return Err(invalid(
            format!("不能把承诺分支设为 {branch}：cadre/<目标>/C-<数字> 及其上级路径留给默认分支"),
            "省略 --branch 用默认名，或换一个不在 cadre/<目标>/C-<数字> 下的名字",
        ));
    }
    Ok(())
}

/// 最终分支在账本里唯一，且不和已有承诺的分支互为路径前缀（git 里 `a/b` 和 `a/b/c` 不能并存）。
fn check_branch_unique(conn: &rusqlite::Connection, branch: &str) -> Result<()> {
    for c in q::all_commitments(conn)? {
        let Some(other) = c.branch.as_deref() else {
            continue;
        };
        let clash = other == branch
            || other
                .strip_prefix(branch)
                .is_some_and(|r| r.starts_with('/'))
            || branch
                .strip_prefix(other)
                .is_some_and(|r| r.starts_with('/'));
        if clash {
            return Err(invalid(
                format!("承诺分支 {branch} 和承诺 {} 的分支 {other} 冲突", c.id),
                "换一个分支名；默认名冲突说明账本里已有人占了它，请联系负责人改名",
            ));
        }
    }
    Ok(())
}

/// 合法的 git 分支名，规则同 `git check-ref-format --branch`，只会更严（比如一律不收 `@` 和空白）。
/// 内核自己判，不调 git。
fn valid_branch_name(branch: &str) -> bool {
    !branch.is_empty()
        && !branch.starts_with('-')
        && !branch.contains("..")
        && !branch
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || "~^:?*[\\@".contains(c))
        && branch.split('/').all(|seg| {
            !seg.is_empty()
                && !seg.starts_with('.')
                && !seg.ends_with('.')
                && !seg.ends_with(".lock")
        })
}
