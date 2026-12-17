//! `cadre serve` 的调度循环。

use std::collections::BTreeMap;
use std::env;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
use cadre_kernel::{Kernel, KernelConfig, SessionToken, TickFinding};
use cadre_packet::PacketRequest;
use cadre_types::{
    Actor, Clock, Commitment, CommitmentStatus, EndReason, ErrorCode, Id, MessageKind, NewMessage,
    ReadModel, Seat, Session, SessionStatus, StartSession, SystemClock, Taint, Timestamp,
};

use crate::sandbox::{self, Sandbox};
use crate::{Runner, RunningSession, SessionExit, SessionSpec, builtin};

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
pub fn run_once(state: &mut DispatchState) -> Result<Vec<String>> {
    let mut logs = Vec::new();
    state.tick(&mut logs)?;
    state.reap(&mut logs)?;
    state.limit_shifts(&mut logs)?;
    state.dispatch(&mut logs)?;
    Ok(logs)
}

struct Shift {
    repo: PathBuf,
    sandbox: Sandbox,
    process: Box<dyn RunningSession>,
    started: Instant,
}

/// 调度器的进程内状态（正在跑的会话句柄等）。账本之外的状态丢了也没关系：重启后由租约过期兜底。
pub struct DispatchState {
    pub config: DispatchConfig,
    kernel: Kernel,
    runner: Box<dyn Runner>,
    env: BTreeMap<String, String>,
    shifts: BTreeMap<Id, Shift>,
}

impl DispatchState {
    pub fn new(mut config: DispatchConfig) -> Result<Self> {
        let runner =
            builtin(&config.runner).with_context(|| format!("未知运行器 {}", config.runner))?;
        ensure!(runner.available(), "找不到运行器 {}", config.runner);
        config.work_root = std::path::absolute(&config.work_root)?;
        std::fs::create_dir_all(&config.work_root)?;
        config.db = std::path::absolute(&config.db)?;
        if let Some(parent) = config.db.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let kernel = Kernel::open(&config.db, KernelConfig::default(), Arc::new(SystemClock))?;
        let bin = std::path::absolute(&config.cadre_bin)?;
        let dir = bin.parent().context("cadre 二进制路径无效")?;
        let path = env::var_os("PATH").unwrap_or_default();
        let path = env::join_paths(std::iter::once(dir.to_owned()).chain(env::split_paths(&path)))?;
        let mut env = BTreeMap::from([
            (
                "CADRE_DB".into(),
                config.db.to_str().context("账本路径不是 UTF-8")?.into(),
            ),
            (
                "PATH".into(),
                path.into_string()
                    .map_err(|_| anyhow::anyhow!("PATH 不是 UTF-8"))?,
            ),
        ]);
        if config.runner == "script"
            && let Ok(script) = env::var("CADRE_SCRIPT")
        {
            env.insert("CADRE_SCRIPT".into(), script);
        }
        Ok(Self {
            config,
            kernel,
            runner,
            env,
            shifts: BTreeMap::new(),
        })
    }

    fn tick(&mut self, logs: &mut Vec<String>) -> Result<()> {
        for finding in self.kernel.tick()? {
            match finding {
                TickFinding::LeaseExpired { session, .. } => {
                    if let Some(shift) = self.shifts.get_mut(&session) {
                        shift.process.kill()?;
                        logs.push(format!("{session} 租约过期，已停止进程"));
                    }
                }
                TickFinding::LoopDetected {
                    scope,
                    session,
                    next_action,
                } => {
                    if let Some(shift) = self.shifts.get_mut(&session) {
                        shift.process.kill()?;
                    }
                    self.end_if_running(&session, EndReason::Killed)?;
                    let count = self.kernel.config().loop_threshold;
                    self.kernel.send_message(
                        &Actor::Kernel {
                            component: "dispatch".into(),
                        },
                        NewMessage {
                            to: scope.clone(),
                            kind: MessageKind::Actionable,
                            body: format!(
                                "上一班在『{next_action}』上重复了 {count} 次，换个思路，先确认根因"
                            ),
                            taint: Taint::Trusted,
                        },
                        Default::default(),
                    )?;
                    logs.push(format!("{session} 打转，已向 {scope} 发送换思路的提醒"));
                }
            }
        }
        Ok(())
    }

    fn end_if_running(&self, id: &str, reason: EndReason) -> Result<()> {
        if self.kernel.session(id)?.status == SessionStatus::Running {
            // 与另一个进程中的 release 竞争时保留先写入的结束原因。
            match self.kernel.end_session(id, reason) {
                Err(e) if e.code == ErrorCode::SessionEnded => (),
                result => {
                    result?;
                }
            }
        }
        Ok(())
    }

    fn reap(&mut self, logs: &mut Vec<String>) -> Result<()> {
        let mut exited = Vec::new();
        for (id, shift) in &mut self.shifts {
            if let Some(exit) = shift.process.try_wait()? {
                exited.push((id.clone(), exit));
            }
        }
        for (id, exit) in exited {
            let session = self.kernel.session(&id)?;
            if session.status == SessionStatus::Running {
                let status = self.kernel.commitment(&session.scope)?.status;
                self.end_if_running(&id, exit_reason(status, &exit))?;
            }
            let detail = match exit {
                SessionExit::Killed => "进程已终止".to_owned(),
                SessionExit::Exited { code, usage } => {
                    let mut detail = format!("退出码 {code}");
                    if let Some(usage) = usage {
                        detail.push_str(&format!(
                            "，输入 {}、输出 {}、缓存读 {}、缓存写 {} 个 token",
                            usage.input_tokens,
                            usage.output_tokens,
                            usage.cache_read_tokens,
                            usage.cache_write_tokens
                        ));
                    }
                    detail
                }
            };
            logs.push(format!("{id} {detail}"));
            self.cleanup(&id, logs);
        }
        Ok(())
    }

    fn limit_shifts(&mut self, logs: &mut Vec<String>) -> Result<()> {
        let expired: Vec<_> = self
            .shifts
            .iter()
            .filter(|(_, shift)| {
                overdue(
                    shift.started.elapsed(),
                    self.config.shift_max,
                    self.config.shift_grace,
                )
            })
            .map(|(id, _)| id.clone())
            .collect();
        for id in expired {
            if let Some(shift) = self.shifts.get_mut(&id) {
                shift.process.kill()?;
            }
            self.end_if_running(&id, EndReason::ShiftCap)?;
            logs.push(format!("{id} 超过班次上限，已停止进程"));
            self.cleanup(&id, logs);
        }
        Ok(())
    }

    fn cleanup(&mut self, id: &str, logs: &mut Vec<String>) {
        let Some(shift) = self.shifts.remove(id) else {
            return;
        };
        let session = match self.kernel.session(id) {
            Ok(session) => session,
            Err(e) => {
                logs.push(format!("读取 {id} 失败，{e}"));
                cleanup(&shift.repo, &shift.sandbox, logs);
                return;
            }
        };
        match session.end_reason.as_ref().and_then(reason_label) {
            Some(reason) => self.salvage(&session, reason, &shift, logs),
            None => cleanup(&shift.repo, &shift.sandbox, logs),
        }
    }

    /// 现场抢救（CON-8）：把现场在本地提交成抢救提交（不推送），拆掉 worktree，通知下一班。
    /// 任何一步失败都保留目录、记日志，并释放分支。
    fn salvage(&self, session: &Session, reason: &str, shift: &Shift, logs: &mut Vec<String>) {
        let id = &session.id;
        let sandbox = &shift.sandbox;
        let message = format!("WIP（抢救）：{id} {reason}，未经验证");
        let rescued = match sandbox::rescue(sandbox, &message) {
            Ok(None) => return cleanup(&shift.repo, sandbox, logs),
            Ok(Some(rescued)) => rescued,
            Err(e) => {
                logs.push(format!("{id} 现场抢救失败，{e:#}"));
                keep(sandbox, logs);
                self.notify(
                    &session.scope,
                    format!(
                        "上一班 {id} {reason}，现场抢救失败（{e:#}）。改动留在 {}，分支已释放；先看清旧目录再决定怎么接",
                        sandbox.workdir.display()
                    ),
                    logs,
                );
                return;
            }
        };
        let what = if rescued.committed {
            format!("未提交的改动已提交为抢救提交 {}", rescued.sha)
        } else {
            format!("未推送的提交已保全，分支头 {}", rescued.sha)
        };
        let pushed = match &rescued.push {
            Some(Ok(())) => {
                logs.push(format!("{id} 已抢救并推送 {}", rescued.sha));
                "，已推送".to_owned()
            }
            None => {
                logs.push(format!("{id} 已抢救 {}，没有远端", rescued.sha));
                "，没有远端，只在本地分支上".to_owned()
            }
            Some(Err(e)) => {
                logs.push(format!("{id} 已抢救 {}，推送失败，{e}", rescued.sha));
                format!(
                    "，推送失败（{e}），提交只在本地分支上，旧目录保留在 {}",
                    sandbox.workdir.display()
                )
            }
        };
        if matches!(rescued.push, Some(Err(_))) {
            keep(sandbox, logs);
        } else if let Err(e) = sandbox::remove_rescued(&shift.repo, sandbox) {
            logs.push(format!("保留沙箱 {}，{e:#}", sandbox.workdir.display()));
            keep(sandbox, logs);
        }
        self.notify(
            &session.scope,
            format!(
                "上一班 {id} {reason}，{what}{pushed}。这些改动未经验证，先看清再决定沿用还是推倒"
            ),
            logs,
        );
    }

    fn notify(&self, scope: &str, body: String, logs: &mut Vec<String>) {
        let sent = self.kernel.send_message(
            &Actor::Kernel {
                component: "dispatch".into(),
            },
            NewMessage {
                to: scope.into(),
                kind: MessageKind::Actionable,
                body,
                taint: Taint::Trusted,
            },
            Default::default(),
        );
        if let Err(e) = sent {
            logs.push(format!("给 {scope} 发消息失败，{e}"));
        }
    }

    fn dispatch(&mut self, logs: &mut Vec<String>) -> Result<()> {
        if self.shifts.len() >= self.config.max_concurrency {
            return Ok(());
        }
        for commitment in self.kernel.staffable_commitments()? {
            if self.shifts.len() >= self.config.max_concurrency {
                break;
            }
            let goal = self.kernel.goal(&commitment.goal)?;
            let Some(project) = goal.project.filter(|p| !p.trim().is_empty()) else {
                logs.push(format!(
                    "跳过 {}，目标 {} 未指定项目仓库",
                    commitment.id, goal.id
                ));
                continue;
            };
            if let Err(e) = self.assign(&commitment, project.into(), logs) {
                logs.push(format!("{} 派工失败，{e:#}", commitment.id));
            }
        }
        Ok(())
    }

    fn assign(
        &mut self,
        commitment: &Commitment,
        repo: PathBuf,
        logs: &mut Vec<String>,
    ) -> Result<()> {
        if self.config.runner == "script" {
            ensure!(self.env.contains_key("CADRE_SCRIPT"), "未指定 CADRE_SCRIPT");
        }
        let branch = commitment.branch.as_deref().context("承诺未指定分支")?;
        let base = sandbox::default_base(&repo)?;
        let mut sandbox = sandbox::provision_worktree(&repo, &self.config.work_root, branch, base)?;
        let (session, token) = match self.kernel.start_session(StartSession {
            seat: Seat::Operator,
            scope: commitment.id.clone(),
            runner: self.config.runner.clone(),
            model: self.config.model.clone().unwrap_or_default(),
        }) {
            Ok(pair) => pair,
            Err(e) => {
                cleanup(&repo, &sandbox, logs);
                return Err(e.into());
            }
        };
        let process = match self.launch(&repo, &mut sandbox, &session, token) {
            Ok(process) => process,
            Err(e) => {
                cleanup(&repo, &sandbox, logs);
                self.end_if_running(&session.id, EndReason::Crashed)?;
                return Err(e);
            }
        };
        logs.push(format!(
            "{} 已派给 {}，进程 {}",
            commitment.id,
            session.id,
            process.pid()
        ));
        self.shifts.insert(
            session.id,
            Shift {
                repo,
                sandbox,
                process,
                started: Instant::now(),
            },
        );
        Ok(())
    }

    fn launch(
        &self,
        repo: &Path,
        sandbox: &mut Sandbox,
        session: &Session,
        token: SessionToken,
    ) -> Result<Box<dyn RunningSession>> {
        sandbox::name_for_session(repo, sandbox, &session.id)?;
        let packet = cadre_packet::compile(
            &self.kernel,
            &PacketRequest {
                seat: session.seat,
                scope: session.scope.clone(),
                budget_tokens: 8000,
                session: Some(session.id.clone()),
            },
        )?;
        // 白名单从负责人的仓库读，不从会话分支读：会话改不了自己的白名单。
        // 先读白名单、成功启动，再确认消息：配置错误或启动失败都不能把待处理消息消费掉。
        let allow = crate::Allowlist::load(repo)?;
        let mut env = self.env.clone();
        env.insert(
            "CADRE_SHIFT_DEADLINE".into(),
            shift_deadline(SystemClock.now(), self.config.shift_max).to_string(),
        );
        let consume_token = SessionToken(token.0.clone());
        env.insert("CADRE_SESSION_TOKEN".into(), token.0);
        let mut process = self.runner.start(&SessionSpec {
            workdir: sandbox.workdir.clone(),
            model: self.config.model.clone(),
            prompt: prompt(&packet.markdown, self.config.shift_max),
            env,
            allow,
            log_path: self.config.work_root.join(format!("{}.log", session.id)),
        })?;
        if let Err(e) = self
            .kernel
            .consume_messages(&consume_token, &packet.message_ids)
        {
            let _ = process.kill();
            return Err(e.into());
        }
        Ok(process)
    }
}

fn cleanup(repo: &Path, sandbox: &Sandbox, logs: &mut Vec<String>) {
    if let Err(e) = sandbox::teardown(repo, sandbox, false) {
        logs.push(format!("保留沙箱 {}，{e:#}", sandbox.workdir.display()));
        keep(sandbox, logs);
    }
}

/// 目录要保留时，至少让它不再占着分支，承诺才能再派工。
fn keep(sandbox: &Sandbox, logs: &mut Vec<String>) {
    match sandbox::release_branch(sandbox) {
        Ok(()) => logs.push(format!(
            "{} 已切到 detached，分支 {} 已释放",
            sandbox.workdir.display(),
            sandbox.branch
        )),
        Err(e) => logs.push(format!("释放分支 {} 失败，{e:#}", sandbox.branch)),
    }
}

/// 需要现场抢救的结束原因及其说法；正常交班返回 None。
fn reason_label(reason: &EndReason) -> Option<&'static str> {
    match reason {
        EndReason::Crashed => Some("崩溃"),
        EndReason::Killed => Some("被杀"),
        EndReason::LeaseLost => Some("失租"),
        EndReason::ShiftCap => Some("超过班次上限"),
        EndReason::Released | EndReason::Completed => None,
    }
}

/// 班次截止时间（毫秒 Unix 时间戳）：派班时刻加班次上限，不含宽限。
fn shift_deadline(now: Timestamp, shift_max: Duration) -> Timestamp {
    now.saturating_add(i64::try_from(shift_max.as_millis()).unwrap_or(i64::MAX))
}

fn overdue(elapsed: Duration, max: Duration, grace: Duration) -> bool {
    elapsed > max.saturating_add(grace)
}

fn exit_reason(status: CommitmentStatus, exit: &SessionExit) -> EndReason {
    if status == CommitmentStatus::Verified {
        return EndReason::Completed;
    }
    match exit {
        SessionExit::Exited { code: 0, .. } => EndReason::Released,
        SessionExit::Exited { .. } => EndReason::Crashed,
        SessionExit::Killed => EndReason::Killed,
    }
}

fn prompt(markdown: &str, shift: Duration) -> String {
    let minutes = shift.as_secs() / 60;
    format!(
        r#"{markdown}

## 使用说明

你有 {minutes} 分钟，到时前写检查点并 `cadre release`。定期写检查点续租。
CADRE_SESSION_TOKEN 是会话令牌，切勿打印或分享。CADRE_DB 指向账本，PATH 已包含 cadre 所在目录。

- `cadre brief` 查看交接包。
- `cadre checkpoint --situation "现状" --next "下一步"` 写检查点。
- 在干净提交上用 `cadre run -- <验收命令>` 逐项验证并保存凭证 ID。
- `cadre claim --commitment <承诺ID> --receipt <凭证ID>` 提交声明，多张凭证重复指定 --receipt。
- `cadre release --situation "现状" --next "下一步"` 交班。
- `cadre commit new --goal <目标ID> --title "标题" --check "验收命令"` 新开承诺。
- `cadre decide --question "问题" --choice "选择" --rationale "理由" --cost "选错的代价"` 记录决定。
- `cadre message <范围ID> "正文"` 发送消息。

做完后先推送分支，再 `cadre claim`，再 `cadre release`。
"#
    )
}

#[cfg(test)]
mod tests;
