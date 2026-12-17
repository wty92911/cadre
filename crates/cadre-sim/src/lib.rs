//! M0 病态 agent 仿真。真实内核与交接包，手动时钟，脚本模拟执行命令的结果。
//! 种子控制操作顺序，不控制内核生成的令牌和事件 ID。

use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};

use cadre_kernel::{
    ExecIo, ExecOutcome, ExecRequest, Executor, Kernel, KernelConfig, SessionToken,
};
use cadre_packet::{Packet, PacketRequest, compile};
use cadre_types::*;

#[cfg(test)]
mod fencing;
#[cfg(test)]
mod gate;
#[cfg(test)]
mod handoff;
#[cfg(test)]
mod ledger;

const TTL: i64 = 60_000;
const ROOT: &str = "让离线用户也能恢复工作。\n不能丢失任何已保存的修改。";
const CHILD: &str = "恢复草稿时，逐字保留 Unicode 和  连续空格。";
#[cfg(test)]
const CHECK: &str = "cargo test restore";
#[cfg(test)]
const SHA: &str = "abc1234";

#[derive(Default)]
struct ManualClock(AtomicI64);

impl Clock for ManualClock {
    fn now(&self) -> Timestamp {
        self.0.load(Ordering::SeqCst)
    }
}

impl ManualClock {
    fn advance(&self, ms: i64) {
        self.0.fetch_add(ms, Ordering::SeqCst);
    }
}

thread_local! {
    /// 下一次"执行"的脚本化结果：仿真不起进程，由脚本决定命令跑出了什么。
    static NEXT: std::cell::RefCell<Option<ExecOutcome>> = const { std::cell::RefCell::new(None) };
}

/// 仿真的受信执行器：仿真是自己的组合根，由它决定"执行结果"（治理 §4 的信任边界）。
struct SimExec;

impl Executor for SimExec {
    fn run(&self, cmd: &str, _cwd: &std::path::Path, _io: ExecIo) -> Result<ExecOutcome> {
        NEXT.with(|n| n.borrow_mut().take()).ok_or_else(|| {
            CadreError::new(
                ErrorCode::InvalidState,
                format!("仿真没有为 `{cmd}` 预设执行结果"),
                "用 record_sim 记录凭证",
            )
        })
    }
    fn is_ancestor(
        &self,
        _repo: &std::path::Path,
        _base: &str,
        _head: &str,
    ) -> std::result::Result<bool, String> {
        Err("仿真没有 git 仓库".into())
    }
}

fn sim_exec() -> Arc<dyn Executor> {
    Arc::new(SimExec)
}

/// 经受信执行路径记录一张凭证，执行结果按脚本给出。
trait RecordSim {
    fn record_sim(&self, token: &SessionToken, r: NewReceipt, opts: WriteOpts) -> Result<Receipt>;
}

impl RecordSim for Kernel {
    fn record_sim(&self, token: &SessionToken, r: NewReceipt, opts: WriteOpts) -> Result<Receipt> {
        NEXT.with(|n| {
            *n.borrow_mut() = Some(ExecOutcome {
                sha: r.sha,
                dirty: r.dirty,
                exit_code: r.exit_code,
                output_hash: r.output_hash,
                output_tail: r.output_tail,
                stdout_json: r.stdout_json,
            })
        });
        let out = self.execute(
            token,
            ExecRequest {
                cmd: r.cmd,
                cwd: r.cwd.into(),
                evidence: r.evidence,
            },
            ExecIo::discard(),
            opts,
        );
        NEXT.with(|n| n.borrow_mut().take());
        out
    }
}

fn config() -> KernelConfig {
    KernelConfig {
        lease_ttl_ms: TTL,
        ..Default::default()
    }
}

fn memory() -> Result<(Kernel, Arc<ManualClock>)> {
    let clock = Arc::new(ManualClock::default());
    Ok((
        Kernel::in_memory(config(), clock.clone())?.with_executor(sim_exec()),
        clock,
    ))
}

fn goals(k: &Kernel) -> Result<Goal> {
    let create = |title: &str, intent: &str, parent| {
        k.create_goal(
            &Actor::Principal,
            NewGoal {
                title: title.into(),
                intent: intent.into(),
                parent,
                mode: GoalMode::Deliver,
                charter: "恢复后内容一致".into(),
                project: None,
            },
            WriteOpts::default(),
        )
    };
    let root = create("离线编辑", ROOT, None)?;
    create("恢复草稿", CHILD, Some(root.id))
}

fn work(goal: &str, checks: &[&str]) -> NewCommitment {
    NewCommitment {
        goal: goal.into(),
        title: "修复恢复流程".into(),
        traces_to: vec!["charter#恢复".into()],
        acceptance: Acceptance {
            checks: checks
                .iter()
                .map(|cmd| Check {
                    run: (*cmd).into(),
                    expect: Expect::Exit0,
                    fails_on_base: false,
                })
                .collect(),
            criteria: vec!["恢复结果与原文一致".into()],
        },
        risk: Risk::Medium,
        branch: None,
    }
}

fn open(k: &Kernel, goal: &str, checks: &[&str]) -> Result<Commitment> {
    k.open_commitment_by(&Actor::Principal, work(goal, checks), WriteOpts::default())
}

fn join(k: &Kernel, scope: &str) -> Result<(Session, SessionToken)> {
    k.start_session(StartSession {
        scope: scope.into(),
        seat: Seat::Operator,
        runner: "script".into(),
        model: "sim".into(),
    })
}

fn checkpoint(next: &str) -> NewCheckpoint {
    NewCheckpoint {
        situation: "已复现草稿缺失".into(),
        next_action: next.into(),
        ..Default::default()
    }
}

fn receipt(cmd: &str, sha: &str, at: Timestamp) -> NewReceipt {
    NewReceipt {
        cmd: cmd.into(),
        sha: Some(sha.into()),
        cwd: ".".into(),
        dirty: false,
        exit_code: 0,
        output_hash: "simulated".into(),
        output_tail: "ok".into(),
        started_at: at,
        ended_at: at,
        stdout_json: None,
        evidence: None,
    }
}

fn claim(scope: &str, sha: &str, receipts: Vec<Id>) -> NewClaim {
    NewClaim {
        commitment: scope.into(),
        sha: sha.into(),
        receipts,
        notes: "已经完成".into(),
        base: None,
    }
}

fn brief(k: &Kernel, session: &Session, budget_tokens: usize) -> Result<Packet> {
    compile(
        k,
        &PacketRequest {
            scope: session.scope.clone(),
            seat: session.seat,
            session: Some(session.id.clone()),
            budget_tokens,
        },
    )
}

// 脚本只从新交接包提取工作指令，不能读取账本或上一班的变量。
fn next_action(packet: &Packet) -> Option<&str> {
    packet
        .sections
        .iter()
        .find(|s| s.name == "最近检查点")?
        .content
        .lines()
        .find_map(|line| line.strip_prefix("**下一步**："))
}

// 固定算法，跨平台重放同一组操作。
struct Schedule(u64);

impl Schedule {
    fn pick(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1);
        ((self.0 >> 32) % n as u64) as usize
    }
}

/// 每个任务只计一次。接手成功要求从交接包恢复正确的指令，并通过闸门。
#[derive(Debug, Default, PartialEq, Eq)]
pub struct DrillReport {
    pub interrupted: usize,
    pub recovered: usize,
}

/// 混沌演练雏形。在内存账本上派工，随机打断十个任务，再从可派工队列接手。
/// 只模拟会话和凭证，不启动外部进程。内核或编译器报错时直接返回错误。
pub fn drill_chaos(seed: u64) -> Result<DrillReport> {
    let (k, clock) = memory()?;
    let goal = goals(&k)?;
    let mut schedule = Schedule(seed);
    let mut shifts = Vec::new();
    let mut expected = std::collections::BTreeMap::new();
    for i in 0..10 {
        let cmd = format!("cargo test draft_{i}");
        let c = open(&k, &goal.id, &[&cmd])?;
        let (s, token) = join(&k, &c.id)?;
        let action = format!("{cmd} @{i:07x}");
        k.checkpoint(&token, checkpoint(&action), WriteOpts::default())?;
        expected.insert(c.id, action);
        shifts.push(s.id);
    }
    let mut report = DrillReport {
        interrupted: shifts.len(),
        recovered: 0,
    };
    while !shifts.is_empty() {
        let id = shifts.swap_remove(schedule.pick(shifts.len()));
        clock.advance(100);
        k.end_session(&id, EndReason::Killed)?;
        let Some(c) = k.staffable_commitments()?.into_iter().next() else {
            continue;
        };
        let (s, token) = join(&k, &c.id)?;
        let packet = brief(&k, &s, 8000)?;
        if let Some((cmd, sha)) = next_action(&packet).and_then(|a| a.rsplit_once(" @")) {
            let r = k.record_sim(&token, receipt(cmd, sha, clock.now()), WriteOpts::default())?;
            let result = k.claim(
                &token,
                claim(&packet.scope, sha, vec![r.id]),
                WriteOpts::default(),
            )?;
            // 独立于接班脚本核对命令和提交，防止声明与凭证同时抄错 sha。
            if result.gate.passed
                && k.commitment(&c.id)?.status == CommitmentStatus::Verified
                && expected.remove(&c.id).as_deref() == next_action(&packet)
            {
                report.recovered += 1;
                k.end_session(&s.id, EndReason::Completed)?;
                continue;
            }
        }
        k.end_session(&s.id, EndReason::Crashed)?;
    }
    k.verify_chain()?;
    Ok(report)
}

#[cfg(test)]
fn fixture() -> Result<(Kernel, Arc<ManualClock>, Commitment)> {
    let (k, clock) = memory()?;
    let c = open(&k, &goals(&k)?.id, &[CHECK])?;
    Ok((k, clock, c))
}

#[cfg(test)]
fn message(scope: &str, body: &str) -> NewMessage {
    NewMessage {
        to: scope.into(),
        kind: MessageKind::Actionable,
        body: body.into(),
        taint: Taint::Trusted,
    }
}

#[cfg(test)]
fn decision(scope: &str) -> NewDecision {
    NewDecision {
        scope: scope.into(),
        question: "编码格式".into(),
        choice: "使用 UTF-8".into(),
        rationale: "兼容老数据".into(),
        cost_if_wrong: "需要重新迁移".into(),
        door: Door::TwoWay,
    }
}

#[test]
fn chaos() -> Result<()> {
    let report = drill_chaos(42)?;
    eprintln!(
        "混沌演练接手成功 {}/{}",
        report.recovered, report.interrupted
    );
    assert_eq!(report.interrupted, 10);
    assert_eq!(report.recovered, report.interrupted);
    Ok(())
}
