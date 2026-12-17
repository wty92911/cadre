//! 观察者与效果插件宿主（协议 §8，ADR-011）。
//!
//! - [`PluginProcess`]：一个插件进程。独立进程，stdio 上跑 JSON-RPC 2.0，一行一条消息；
//!   方法 `plugin.describe`、`watch.poll`、`effect.execute`、`effect.observe`。插件可以用任何语言写。
//! - [`PluginHost`]：把插件接到内核上。插件不能直接写账本：`poll` 拿到的事件交给内核加上
//!   来源、可信度和时间落账；`effect` 先由内核守门，过了门才调用 `effect.execute`。
//!
//! 插件主动推送的 `watch.event` 通知（没有 `id` 的消息）在等待响应时会被收下，
//! 下次 [`PluginHost::poll`] 时一并落账；落账事务成功后才从缓冲里移除。
//!
//! 插件进程清空继承的环境变量，只拿到内核按 realm 发放的那些；插件 ID 由配置固定，
//! `plugin.describe` 报的 ID 对不上就拒绝启动（协议 §8）。

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::Duration;

use cadre_kernel::{FAILURE_RATE_LIMITED, FAILURE_UNKNOWN, Kernel};
use cadre_types::*;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

pub mod config;
mod wiring;

pub use config::{PluginsFile, load_plugins};
pub use wiring::{Wiring, unrouted_line};

#[cfg(test)]
mod e2e;
#[cfg(test)]
mod tests;

/// 插件调用出错：进程起不来、协议不对、插件返回 JSON-RPC 错误。
#[derive(Debug, Clone, PartialEq)]
pub struct PluginError {
    pub message: String,
    /// 插件返回 JSON-RPC 错误时 `error.data.kind` 里的中性类别（例如 `rejected`）；别的出错没有。
    pub kind: Option<String>,
    /// 限流时插件给的建议等待秒数（`error.data.retry_after`）。
    pub retry_after: Option<u64>,
}

impl std::fmt::Display for PluginError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "插件错误：{}", self.message)
    }
}
impl std::error::Error for PluginError {}

impl From<PluginError> for CadreError {
    fn from(e: PluginError) -> Self {
        CadreError::new(
            ErrorCode::InvalidState,
            e.message,
            "检查插件进程的 stderr 和它的 JSON-RPC 实现（协议 §8）",
        )
    }
}

type PResult<T> = std::result::Result<T, PluginError>;

fn perr(msg: impl Into<String>) -> PluginError {
    PluginError {
        message: msg.into(),
        kind: None,
        retry_after: None,
    }
}

/// 一个运行中的插件进程。
pub struct PluginProcess {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next_id: u64,
    /// 等响应时收到的 `watch.event` 通知。
    pushed: Vec<WatchEvent>,
}

impl PluginProcess {
    /// 启动插件。`env` 是内核按 realm 发给它的凭据等环境变量；宿主的其他环境变量一概不继承。
    pub fn spawn(program: &str, args: &[String], env: &[(String, String)]) -> PResult<Self> {
        let mut cmd = Command::new(program);
        cmd.env_clear()
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
        for (k, v) in env {
            cmd.env(k, v);
        }
        let mut child = cmd
            .spawn()
            .map_err(|e| perr(format!("启动插件 {program} 失败：{e}")))?;
        let stdin = child.stdin.take().ok_or_else(|| perr("拿不到插件 stdin"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| perr("拿不到插件 stdout"))?;
        Ok(Self {
            child,
            stdin,
            stdout: BufReader::new(stdout),
            next_id: 1,
            pushed: Vec::new(),
        })
    }

    /// 发一个请求，等对应 `id` 的响应。
    pub fn call<P: Serialize, R: DeserializeOwned>(
        &mut self,
        method: &str,
        params: P,
    ) -> PResult<R> {
        let id = self.next_id;
        self.next_id += 1;
        let req = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        let line = serde_json::to_string(&req).map_err(|e| perr(e.to_string()))?;
        writeln!(self.stdin, "{line}")
            .and_then(|_| self.stdin.flush())
            .map_err(|e| perr(format!("写插件 stdin 失败：{e}")))?;
        loop {
            let mut buf = String::new();
            let n = self
                .stdout
                .read_line(&mut buf)
                .map_err(|e| perr(format!("读插件 stdout 失败：{e}")))?;
            if n == 0 {
                return Err(perr(format!("插件在响应 {method} 之前退出了")));
            }
            if buf.trim().is_empty() {
                continue;
            }
            let msg: Value = serde_json::from_str(&buf)
                .map_err(|e| perr(format!("插件输出不是 JSON：{e}：{}", buf.trim())))?;
            if msg.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
                return Err(perr(format!("不是 JSON-RPC 2.0 消息：{}", buf.trim())));
            }
            match msg.get("id") {
                None | Some(Value::Null) => self.on_notification(&msg)?,
                Some(v) if v.as_u64() == Some(id) => {
                    if let Some(e) = msg.get("error") {
                        let kind = e
                            .pointer("/data/kind")
                            .and_then(Value::as_str)
                            .map(str::to_string);
                        return Err(PluginError {
                            message: format!("{method} 返回错误：{e}"),
                            kind,
                            retry_after: e.pointer("/data/retry_after").and_then(Value::as_u64),
                        });
                    }
                    let result = msg.get("result").cloned().unwrap_or(Value::Null);
                    return serde_json::from_value(result)
                        .map_err(|e| perr(format!("{method} 的结果格式不对：{e}")));
                }
                Some(other) => {
                    return Err(perr(format!("等 id {id} 的响应，收到了 id {other}")));
                }
            }
        }
    }

    fn on_notification(&mut self, msg: &Value) -> PResult<()> {
        match msg.get("method").and_then(Value::as_str) {
            Some("watch.event") => {
                let params = msg.get("params").cloned().unwrap_or(Value::Null);
                let ev: WatchEvent = serde_json::from_value(params)
                    .map_err(|e| perr(format!("watch.event 格式不对：{e}")))?;
                self.pushed.push(ev);
                Ok(())
            }
            // 不认识的通知忽略：插件可以比内核新。
            _ => Ok(()),
        }
    }

    pub fn describe(&mut self) -> PResult<PluginDescription> {
        self.call("plugin.describe", json!({}))
    }

    /// `watch.poll` 的响应本身。主动推来的事件在 [`Self::pushed`] 里，不在返回值中。
    pub fn poll(&mut self, cursor: Option<&str>) -> PResult<PollResult> {
        self.call("watch.poll", json!({ "cursor": cursor }))
    }

    /// 收下但还没确认（落账）的 `watch.event`。
    pub fn pushed(&self) -> &[WatchEvent] {
        &self.pushed
    }

    /// 确认前 `n` 条推送事件已经落账，从缓冲里移除。
    pub fn ack_pushed(&mut self, n: usize) {
        let n = n.min(self.pushed.len());
        self.pushed.drain(..n);
    }

    pub fn execute(&mut self, id: &str, request: &EffectRequest) -> PResult<EffectOutcome> {
        self.call("effect.execute", json!({ "id": id, "request": request }))
    }

    pub fn observe(&mut self, external_ref: &str) -> PResult<EffectObservation> {
        self.call("effect.observe", json!({ "ref": external_ref }))
    }
}

impl Drop for PluginProcess {
    fn drop(&mut self) {
        // 插件是无状态的请求-响应进程，宿主不用了就直接结束它。
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// realm 里登记的一个插件：怎么启动、发给它哪些环境变量、身份与信任。
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PluginConfig {
    pub program: String,
    pub args: Vec<String>,
    /// 内核按 realm 发放的环境变量。插件只拿到这些。
    pub env: Vec<(String, String)>,
    /// 插件 ID、负责人账号、是否可证明账号。
    pub trust: PluginTrust,
}

/// 插件宿主：一个插件进程 + 它在本 realm 的配置。
pub struct PluginHost {
    proc: PluginProcess,
    desc: PluginDescription,
    trust: PluginTrust,
    retry: RetryPolicy,
}

/// 执行副作用遇到限流时的退避重试（审计 004 B5）。
#[derive(Debug, Clone, PartialEq)]
pub struct RetryPolicy {
    /// 限流后最多再试几次。
    pub attempts: u32,
    /// 插件没给 `retry_after` 时的等待；给了也不超过 `max_wait`。
    pub wait: Duration,
    pub max_wait: Duration,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            attempts: 2,
            wait: Duration::from_secs(5),
            max_wait: Duration::from_secs(60),
        }
    }
}

impl PluginHost {
    /// 启动插件并 `plugin.describe`。插件报的 ID 必须和配置的一致。
    pub fn start(config: PluginConfig) -> Result<Self> {
        let PluginConfig {
            program,
            args,
            env,
            trust,
        } = config;
        if trust.plugin.trim().is_empty() {
            return Err(CadreError::new(
                ErrorCode::InvalidInput,
                "插件配置没有 ID",
                "在 realm 配置里给插件登记 ID",
            ));
        }
        let mut proc = PluginProcess::spawn(&program, &args, &env)?;
        let desc = proc.describe()?;
        if desc.id != trust.plugin {
            return Err(perr(format!(
                "plugin.describe 报的 ID 是 {:?}，配置里登记的是 {}；插件身份以配置为准",
                desc.id, trust.plugin
            ))
            .into());
        }
        Ok(Self {
            proc,
            desc,
            trust,
            retry: RetryPolicy::default(),
        })
    }

    /// 换一套限流重试策略（测试用零等待）。
    pub fn with_retry(mut self, retry: RetryPolicy) -> Self {
        self.retry = retry;
        self
    }

    /// 内核固定的插件 ID。
    pub fn id(&self) -> &str {
        &self.trust.plugin
    }

    pub fn description(&self) -> &PluginDescription {
        &self.desc
    }

    /// 从上次的游标拉一次事件，连同收下的推送事件落账到 `stream`。返回新落账的事件。
    /// 推送事件在落账成功后才确认；落账失败就留着，下次重试。
    pub fn poll(&mut self, kernel: &Kernel, stream: &str) -> Result<Vec<Event>> {
        let trust = self.trust.clone();
        self.poll_with(kernel, |cursor, batch| {
            kernel.record_observations(&trust, stream, cursor, batch)
        })
    }

    /// 同 [`Self::poll`]，但按变更请求把事件路由到承诺上，并唤醒相关承诺（serve 用这个）。
    pub fn poll_routed(&mut self, kernel: &Kernel) -> Result<cadre_kernel::RoutedPoll> {
        let trust = self.trust.clone();
        self.poll_with(kernel, |cursor, batch| {
            kernel.record_routed_observations(&trust, cursor, batch)
        })
    }

    fn poll_with<T>(
        &mut self,
        kernel: &Kernel,
        record: impl FnOnce(Option<&str>, PollResult) -> Result<T>,
    ) -> Result<T> {
        let cursor = kernel.watch_cursor(&self.trust.plugin)?;
        let r = self.proc.poll(cursor.as_deref())?;
        let declared = &self.desc.events;
        if let Some(bad) = self
            .proc
            .pushed()
            .iter()
            .chain(&r.events)
            .find(|e| !declared.contains(&e.kind))
        {
            let msg = format!(
                "插件 {} 返回了没声明过的事件类型 {}",
                self.trust.plugin,
                bad.kind.as_str()
            );
            // 不合协议的推送事件永远落不了账，丢掉它，免得卡住之后的轮询。
            self.proc.pushed.retain(|e| declared.contains(&e.kind));
            return Err(perr(msg).into());
        }
        let pushed = self.proc.pushed().len();
        let mut events = self.proc.pushed().to_vec();
        events.extend(r.events);
        let batch = PollResult {
            events,
            cursor: r.cursor,
        };
        let out = record(cursor.as_deref(), batch)?;
        self.proc.ack_pushed(pushed);
        Ok(out)
    }

    /// 执行一个已过守门或已获批准、还没执行的副作用。
    pub fn execute_approved(&mut self, kernel: &Kernel, effect: &str) -> Result<EffectState> {
        let st = kernel.effect(effect)?;
        if st.record.request.plugin != self.trust.plugin {
            return Err(CadreError::new(
                ErrorCode::InvalidInput,
                format!(
                    "副作用 {effect} 由插件 {} 执行，这里是 {}",
                    st.record.request.plugin, self.trust.plugin
                ),
                "交给对应插件的宿主执行",
            ));
        }
        self.check_request(&st.record.request)?;
        kernel.set_plugin_trust(self.trust.clone());
        self.execute_gated(kernel, st)
    }

    /// 走一遍副作用：内核守门 → 过了才 `effect.execute` → 记账。
    /// ask 返回待拍板状态，deny 返回被拒状态，都不执行。
    pub fn effect(
        &mut self,
        kernel: &Kernel,
        actor: &Actor,
        scope: &str,
        request: EffectRequest,
    ) -> Result<EffectState> {
        self.check_request(&request)?;
        kernel.set_plugin_trust(self.trust.clone());
        let st = kernel.request_effect(actor, scope, request)?;
        self.execute_gated(kernel, st)
    }

    /// 会话发起的副作用：身份和范围由令牌决定。
    pub fn effect_as_session(
        &mut self,
        kernel: &Kernel,
        token: &cadre_kernel::SessionToken,
        request: EffectRequest,
    ) -> Result<EffectState> {
        self.check_request(&request)?;
        kernel.set_plugin_trust(self.trust.clone());
        let st = kernel.request_effect_as_session(token, request)?;
        self.execute_gated(kernel, st)
    }

    fn check_request(&self, request: &EffectRequest) -> Result<()> {
        if request.plugin != self.trust.plugin {
            return Err(CadreError::new(
                ErrorCode::InvalidInput,
                format!(
                    "副作用指定插件 {}，这里是 {}",
                    request.plugin, self.trust.plugin
                ),
                "交给对应插件的宿主执行",
            ));
        }
        if !self.desc.effects.contains(&request.kind) {
            return Err(CadreError::new(
                ErrorCode::InvalidInput,
                format!(
                    "插件 {} 不支持副作用 {}",
                    self.trust.plugin,
                    request.kind.as_str()
                ),
                "看 plugin.describe 返回的 effects",
            ));
        }
        Ok(())
    }

    /// 执行前先让内核按当前配置核验一次（审计 003 H1）：自动放行的依据失效就转待拍板或拒绝，
    /// 不调用插件。调用前要已经用本插件的信任配置 `set_plugin_trust`。
    fn execute_gated(&mut self, kernel: &Kernel, st: EffectState) -> Result<EffectState> {
        if st.status != EffectStatus::Approved {
            return Ok(st);
        }
        // 执行前内核核两次：先按当前配置重新核验授权依据（审计 003 H1），
        // 再核对合并绑定的验收提交仍然有效（审计 003 H4）。任一不过就不执行。
        let st = kernel.authorize_effect(&st.record.id)?;
        if st.status != EffectStatus::Approved {
            return Ok(st);
        }
        let mut st = kernel.preflight_effect(&st.record.id)?;
        let mut left = self.retry.attempts;
        loop {
            if st.status != EffectStatus::Approved {
                return Ok(st);
            }
            match self.proc.execute(&st.record.id, &st.record.request) {
                Ok(outcome) => return kernel.record_effect_executed(&st.record.id, outcome),
                // 限流：退避后重试同一申请；重试前把授权依据、验收提交和基线再核一遍（审计 004 B5）。
                Err(e) if e.kind.as_deref() == Some(FAILURE_RATE_LIMITED) && left > 0 => {
                    left -= 1;
                    let wait = e
                        .retry_after
                        .map(Duration::from_secs)
                        .unwrap_or(self.retry.wait)
                        .min(self.retry.max_wait);
                    std::thread::sleep(wait);
                    st = kernel.authorize_effect(&st.record.id)?;
                    if st.status == EffectStatus::Approved {
                        st = kernel.preflight_effect(&st.record.id)?;
                    }
                }
                Err(e) => {
                    // 插件没给类别（进程退出、协议出错）：结果不明，内核按 unknown 处理。
                    let kind = e.kind.as_deref().unwrap_or(FAILURE_UNKNOWN);
                    kernel.record_effect_failed_as(&st.record.id, &e.message, Some(kind))?;
                    return Err(e.into());
                }
            }
        }
    }

    /// 查一个已执行的副作用是否生效；生效了就记 `effect.observed`。
    /// 只能观察本插件执行过、状态为 executed 的副作用；否则不调用插件。
    pub fn observe(&mut self, kernel: &Kernel, effect: &str) -> Result<EffectState> {
        let st = kernel.effect(effect)?;
        if st.record.request.plugin != self.trust.plugin {
            return Err(CadreError::new(
                ErrorCode::InvalidInput,
                format!(
                    "副作用 {effect} 由插件 {} 执行，这里是 {}",
                    st.record.request.plugin, self.trust.plugin
                ),
                "交给执行它的插件的宿主观察",
            ));
        }
        if st.status != EffectStatus::Executed {
            return Err(CadreError::new(
                ErrorCode::InvalidState,
                format!("副作用 {effect} 处于 {:?}，不能观察", st.status),
                "只有已执行、还没确认生效的副作用需要观察",
            ));
        }
        let Some(r) = st.outcome.as_ref().and_then(|o| o.external_ref.clone()) else {
            return Err(CadreError::new(
                ErrorCode::InvalidState,
                format!("副作用 {effect} 没有外部引用，无从观察"),
                "只有执行后返回了 external_ref 的副作用能观察",
            ));
        };
        let obs = self.proc.observe(&r)?;
        kernel.record_effect_observed(effect, &self.trust.plugin, obs)
    }
}
