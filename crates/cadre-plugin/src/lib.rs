//! 观察者与效果插件宿主（协议 §8，ADR-011）。
//!
//! - [`PluginProcess`]：一个插件进程。独立进程，stdio 上跑 JSON-RPC 2.0，一行一条消息；
//!   方法 `plugin.describe`、`watch.poll`、`effect.execute`、`effect.observe`。插件可以用任何语言写。
//! - [`PluginHost`]：把插件接到内核上。插件不能直接写账本：`poll` 拿到的事件交给内核加上
//!   来源、可信度和时间落账；`effect` 先由内核守门，过了门才调用 `effect.execute`。
//!
//! 插件主动推送的 `watch.event` 通知（没有 `id` 的消息）在等待响应时会被收下，
//! 下次 [`PluginHost::poll`] 时一并落账。

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use cadre_kernel::Kernel;
use cadre_types::*;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

#[cfg(test)]
mod tests;

/// 插件调用出错：进程起不来、协议不对、插件返回 JSON-RPC 错误。
#[derive(Debug, Clone, PartialEq)]
pub struct PluginError(pub String);

impl std::fmt::Display for PluginError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "插件错误：{}", self.0)
    }
}
impl std::error::Error for PluginError {}

impl From<PluginError> for CadreError {
    fn from(e: PluginError) -> Self {
        CadreError::new(
            ErrorCode::InvalidState,
            e.0,
            "检查插件进程的 stderr 和它的 JSON-RPC 实现（协议 §8）",
        )
    }
}

type PResult<T> = std::result::Result<T, PluginError>;

fn perr(msg: impl Into<String>) -> PluginError {
    PluginError(msg.into())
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
    /// 启动插件。`env` 是内核按 realm 发给它的凭据等环境变量；其余环境变量照常继承。
    pub fn spawn(program: &str, args: &[String], env: &[(String, String)]) -> PResult<Self> {
        let mut cmd = Command::new(program);
        cmd.args(args)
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
                        return Err(perr(format!("{method} 返回错误：{e}")));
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

    pub fn poll(&mut self, cursor: Option<&str>) -> PResult<PollResult> {
        let mut r: PollResult = self.call("watch.poll", json!({ "cursor": cursor }))?;
        if !self.pushed.is_empty() {
            let mut all = std::mem::take(&mut self.pushed);
            all.append(&mut r.events);
            r.events = all;
        }
        Ok(r)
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

/// 插件宿主：一个插件进程 + 它在本 realm 的配置。
pub struct PluginHost {
    proc: PluginProcess,
    desc: PluginDescription,
    /// 负责人在这个平台上的账号。
    principals: Vec<String>,
}

impl PluginHost {
    /// 启动插件并 `plugin.describe`。
    pub fn start(
        program: &str,
        args: &[String],
        env: &[(String, String)],
        principals: Vec<String>,
    ) -> Result<Self> {
        let mut proc = PluginProcess::spawn(program, args, env)?;
        let desc = proc.describe()?;
        if desc.id.trim().is_empty() {
            return Err(PluginError("plugin.describe 没有返回 id".into()).into());
        }
        Ok(Self {
            proc,
            desc,
            principals,
        })
    }

    pub fn description(&self) -> &PluginDescription {
        &self.desc
    }

    /// 从上次的游标拉一次事件，落账到 `stream`。返回新落账的事件。
    pub fn poll(&mut self, kernel: &Kernel, stream: &str) -> Result<Vec<Event>> {
        let cursor = kernel.watch_cursor(&self.desc.id)?;
        let r = self.proc.poll(cursor.as_deref())?;
        if let Some(bad) = r
            .events
            .iter()
            .find(|e| !self.desc.events.contains(&e.kind))
        {
            return Err(PluginError(format!(
                "插件 {} 返回了没声明过的事件类型 {}",
                self.desc.id,
                bad.kind.as_str()
            ))
            .into());
        }
        kernel.record_observations(&self.desc.id, stream, &self.principals, r)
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
        let st = kernel.request_effect_as_session(token, request)?;
        self.execute_gated(kernel, st)
    }

    fn check_request(&self, request: &EffectRequest) -> Result<()> {
        if request.plugin != self.desc.id {
            return Err(CadreError::new(
                ErrorCode::InvalidInput,
                format!("副作用指定插件 {}，这里是 {}", request.plugin, self.desc.id),
                "交给对应插件的宿主执行",
            ));
        }
        if !self.desc.effects.contains(&request.kind) {
            return Err(CadreError::new(
                ErrorCode::InvalidInput,
                format!(
                    "插件 {} 不支持副作用 {}",
                    self.desc.id,
                    request.kind.as_str()
                ),
                "看 plugin.describe 返回的 effects",
            ));
        }
        Ok(())
    }

    fn execute_gated(&mut self, kernel: &Kernel, st: EffectState) -> Result<EffectState> {
        if st.status != EffectStatus::Approved {
            return Ok(st);
        }
        match self.proc.execute(&st.record.id, &st.record.request) {
            Ok(outcome) => kernel.record_effect_executed(&st.record.id, outcome),
            Err(e) => {
                kernel.record_effect_failed(&st.record.id, &e.0)?;
                Err(e.into())
            }
        }
    }

    /// 查一个已执行的副作用是否生效；生效了就记 `effect.observed`。
    pub fn observe(&mut self, kernel: &Kernel, effect: &str) -> Result<EffectState> {
        let st = kernel.effect(effect)?;
        let Some(r) = st.outcome.as_ref().and_then(|o| o.external_ref.clone()) else {
            return Err(CadreError::new(
                ErrorCode::InvalidState,
                format!("副作用 {effect} 没有外部引用，无从观察"),
                "只有执行后返回了 external_ref 的副作用能观察",
            ));
        };
        let obs = self.proc.observe(&r)?;
        kernel.record_effect_observed(effect, obs)
    }
}
