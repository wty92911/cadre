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
    ReadModel, Seat, Session, SessionStatus, SessionUsage, StartSession, SystemClock, Taint,
    Timestamp,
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
                        if let Some(cost) = usage.cost_usd {
                            detail.push_str(&format!("，${cost:.2}"));
                        }
                        // 用量进账本，简报按它算花费。记不上只少一条用量，不影响收尾。
                        if let Err(e) = self.kernel.record_usage(SessionUsage {
                            session: id.clone(),
                            input_tokens: usage.input_tokens,
                            output_tokens: usage.output_tokens,
                            cache_read_tokens: usage.cache_read_tokens,
                            cache_write_tokens: usage.cache_write_tokens,
                            cost_usd: usage.cost_usd,
                        }) {
                            detail.push_str(&format!("，用量没记进账本：{e}"));
                        }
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
        let Some(mut shift) = self.shifts.remove(id) else {
            return;
        };
        let session = match self.kernel.session(id) {
            Ok(session) => session,
            Err(e) => {
                logs.push(format!("读取 {id} 失败，{e}"));
                keep(&shift.sandbox, logs);
                return;
            }
        };
        // 抢救前确认整个进程组都已退出，否则抢救提交里可能混进之后的写入（审计 001 第 9 项）。
        if let Err(e) = shift.process.ensure_group_stopped() {
            logs.push(format!("{id} 无法确认进程组已退出，{e:#}，不抢救"));
            let released = keep(&shift.sandbox, logs);
            self.notify(
                &session.scope,
                format!(
                    "上一班 {id} 结束后无法确认它的进程都已退出，没有抢救现场。改动留在 {}，{}；先确认没有进程在写再接手",
                    shift.sandbox.workdir.display(),
                    released_phrase(released)
                ),
                logs,
            );
            return;
        }
        let _ = std::fs::remove_file(pid_path(&self.config.work_root, id));
        self.finish(&session, &shift.repo, &shift.sandbox, logs);
    }

    /// 会话已停：异常结束就抢救，正常结束就拆掉 worktree。
    fn finish(&self, session: &Session, repo: &Path, sandbox: &Sandbox, logs: &mut Vec<String>) {
        match session.end_reason.as_ref().and_then(reason_label) {
            Some(reason) => self.salvage(session, reason, repo, sandbox, logs),
            None => cleanup(repo, sandbox, logs),
        }
    }

    /// 现场抢救（CON-8）：把现场在本地提交成抢救提交（不推送），拆掉 worktree，通知下一班。
    /// 任何一步失败都保留目录、记日志，并尝试释放分支；只有核验通过才说已释放。
    /// git 的错误输出和现场里的文件名来自会话，只进不可信消息。
    fn salvage(
        &self,
        session: &Session,
        reason: &str,
        repo: &Path,
        sandbox: &Sandbox,
        logs: &mut Vec<String>,
    ) {
        let id = &session.id;
        let message = format!("WIP（抢救）：{id} {reason}，未经验证");
        let rescued = match sandbox::rescue(sandbox, &message) {
            Ok(None) => return cleanup(repo, sandbox, logs),
            Ok(Some(rescued)) => rescued,
            Err(e) => {
                logs.push(format!("{id} 现场抢救失败，{e:#}"));
                let released = keep(sandbox, logs);
                self.notify(
                    &session.scope,
                    format!(
                        "上一班 {id} {reason}，现场抢救失败。改动留在 {}，{}；先看清旧目录再决定怎么接。git 的诊断输出见随附的不可信消息",
                        sandbox.workdir.display(),
                        released_phrase(released)
                    ),
                    logs,
                );
                self.notify_untrusted(
                    &session.scope,
                    format!("抢救 {id} 时 git 的输出：{e:#}"),
                    logs,
                );
                return;
            }
        };
        let what = if rescued.committed {
            format!("未提交的改动已提交为抢救提交 {}", rescued.sha)
        } else {
            format!("现场已保全，分支头 {}", rescued.sha)
        };
        logs.push(format!("{id} 已抢救 {}，只在本地分支上", rescued.sha));
        let mut tail = String::new();
        if rescued.skipped.is_empty() {
            if let Err(e) = sandbox::remove_rescued(repo, sandbox) {
                logs.push(format!("保留沙箱 {}，{e:#}", sandbox.workdir.display()));
                let released = keep(sandbox, logs);
                tail = format!(
                    "。旧目录保留在 {}，{}",
                    sandbox.workdir.display(),
                    released_phrase(released)
                );
            }
        } else {
            let released = keep(sandbox, logs);
            tail = format!(
                "。有 {} 个文件疑似凭据、拿不准或超过 {} MiB，没有提交，留在旧目录 {}，{}；清单见随附的不可信消息",
                rescued.skipped.len(),
                sandbox::RESCUE_MAX_FILE_BYTES / (1024 * 1024),
                sandbox.workdir.display(),
                released_phrase(released)
            );
            let list: Vec<_> = rescued
                .skipped
                .iter()
                .map(|s| format!("{}（{}）", s.path, s.why))
                .collect();
            self.notify_untrusted(
                &session.scope,
                format!("抢救 {id} 时未提交的文件：{}", list.join("、")),
                logs,
            );
        }
        self.notify(
            &session.scope,
            format!(
                "上一班 {id} {reason}，{what}，没有推送，只在本地分支上{tail}。这些改动未经验证，先看清再决定沿用还是推倒"
            ),
            logs,
        );
    }

    fn notify_untrusted(&self, scope: &str, body: String, logs: &mut Vec<String>) {
        self.send(
            scope,
            MessageKind::Fyi,
            body,
            Taint::Untrusted {
                source: "git".into(),
            },
            logs,
        );
    }

    fn notify(&self, scope: &str, body: String, logs: &mut Vec<String>) {
        self.send(scope, MessageKind::Actionable, body, Taint::Trusted, logs);
    }

    fn send(
        &self,
        scope: &str,
        kind: MessageKind,
        body: String,
        taint: Taint,
        logs: &mut Vec<String>,
    ) {
        let sent = self.kernel.send_message(
            &Actor::Kernel {
                component: "dispatch".into(),
            },
            NewMessage {
                to: scope.into(),
                kind,
                body,
                taint,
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
        self.recover(commitment, &repo, branch, logs)?;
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
        if let Err(e) = std::fs::write(
            pid_path(&self.config.work_root, &session.id),
            process.pid().to_string(),
        ) {
            logs.push(format!("记录 {} 的进程号失败，{e}", session.id));
        }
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

    /// 调度器重启后回收自己遗留的 worktree（审计 001 第 8 项）。只碰同时满足下列条件的目录：
    /// 在本调度器的 work_root 下、目录名对应本承诺的某个会话、该会话在账本里已结束、
    /// 记录的进程组已不存在、且不在本进程正在跑的班次里。然后按正常收尾走抢救或拆除。
    /// 锁文件等导致失败时保留目录，不删锁。
    fn recover(
        &self,
        commitment: &Commitment,
        repo: &Path,
        branch: &str,
        logs: &mut Vec<String>,
    ) -> Result<()> {
        let prefix = format!("{}-", branch.replace('/', "-"));
        for dir in sandbox::worktrees_on(repo, branch)? {
            let id = dir
                .file_name()
                .and_then(|n| n.to_str())
                .and_then(|n| n.strip_prefix(&prefix))
                .map(str::to_owned);
            // git 给的是解析过符号链接的路径，两边都规范化后再比。
            let owned = match (
                dir.parent().map(std::fs::canonicalize),
                std::fs::canonicalize(&self.config.work_root),
            ) {
                (Some(Ok(parent)), Ok(root)) => parent == root,
                _ => false,
            };
            let Some(id) = id.filter(|_| owned) else {
                logs.push(format!(
                    "分支 {branch} 被 {} 占用，不是本调度器的 worktree，不动它",
                    dir.display()
                ));
                continue;
            };
            if self.shifts.contains_key(id.as_str()) {
                continue;
            }
            let Ok(session) = self.kernel.session(&id) else {
                logs.push(format!("{} 对不上账本里的会话，不动它", dir.display()));
                continue;
            };
            if session.scope != commitment.id || session.status == SessionStatus::Running {
                logs.push(format!(
                    "{} 属于 {}（{:?}），不回收",
                    dir.display(),
                    session.id,
                    session.status
                ));
                continue;
            }
            let pid_file = pid_path(&self.config.work_root, &id);
            let pid = std::fs::read_to_string(&pid_file)
                .ok()
                .and_then(|p| p.trim().parse::<u32>().ok());
            let Some(pid) = pid else {
                logs.push(format!(
                    "{} 没有进程号记录，无法确认进程已停，不回收 {}",
                    session.id,
                    dir.display()
                ));
                continue;
            };
            #[cfg(unix)]
            if !matches!(crate::group_alive(pid), Ok(false)) {
                logs.push(format!(
                    "{} 的进程组 {pid} 可能仍在运行，不回收 {}",
                    session.id,
                    dir.display()
                ));
                continue;
            }
            logs.push(format!("回收遗留的 {}（{}）", dir.display(), session.id));
            let sandbox = sandbox::adopt(repo, dir, branch)?;
            self.finish(&session, repo, &sandbox, logs);
            let _ = std::fs::remove_file(pid_file);
        }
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
/// 返回是否核验到分支已释放。
fn keep(sandbox: &Sandbox, logs: &mut Vec<String>) -> bool {
    match sandbox::release_branch(sandbox) {
        Ok(()) => {
            logs.push(format!(
                "{} 已切到 detached，分支 {} 已释放",
                sandbox.workdir.display(),
                sandbox.branch
            ));
            true
        }
        Err(e) => {
            logs.push(format!("释放分支 {} 失败，{e:#}", sandbox.branch));
            false
        }
    }
}

fn released_phrase(released: bool) -> &'static str {
    if released {
        "分支已释放"
    } else {
        "分支释放失败，仍被旧目录占用，需要人工处理"
    }
}

fn pid_path(root: &Path, session: &str) -> PathBuf {
    root.join(format!("{session}.pid"))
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
