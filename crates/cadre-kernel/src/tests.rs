//! 内核单元测试：逐条覆盖 m0-spec 第 1 节的规则。

use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};

use super::*;

// ------------------------------------------------------------------ 夹具

const TTL: i64 = 60_000;
const SHA: &str = "abc123";

struct FakeClock(AtomicI64);

impl FakeClock {
    fn new() -> Arc<Self> {
        Arc::new(Self(AtomicI64::new(1_000_000)))
    }
    fn advance(&self, ms: i64) {
        self.0.fetch_add(ms, Ordering::SeqCst);
    }
}

impl Clock for FakeClock {
    fn now(&self) -> Timestamp {
        self.0.load(Ordering::SeqCst)
    }
}

fn config() -> KernelConfig {
    KernelConfig {
        lease_ttl_ms: TTL,
        loop_threshold: 3,
        realm: "test".into(),
    }
}

fn setup() -> (Kernel, Arc<FakeClock>) {
    let clock = FakeClock::new();
    let k = Kernel::in_memory(config(), clock.clone()).unwrap();
    (k, clock)
}

fn new_goal(title: &str) -> NewGoal {
    NewGoal {
        title: title.into(),
        intent: format!("{title} 的意图"),
        charter: String::new(),
        mode: GoalMode::Deliver,
        parent: None,
        project: None,
    }
}

fn goal(k: &Kernel) -> Goal {
    k.create_goal(&Actor::Principal, new_goal("目标"), WriteOpts::default())
        .unwrap()
}

fn new_commit(goal: &str, checks: &[&str]) -> NewCommitment {
    NewCommitment {
        goal: goal.into(),
        title: "承诺".into(),
        traces_to: vec![],
        acceptance: Acceptance {
            checks: checks
                .iter()
                .map(|c| Check {
                    run: (*c).into(),
                    expect: Expect::Exit0,
                    fails_on_base: false,
                })
                .collect(),
            criteria: vec![],
        },
        risk: Risk::Low,
        branch: None,
    }
}

fn commit(k: &Kernel, goal: &str, checks: &[&str]) -> Commitment {
    k.open_commitment_by(
        &Actor::Principal,
        new_commit(goal, checks),
        WriteOpts::default(),
    )
    .unwrap()
}

fn join_as(k: &Kernel, seat: Seat, scope: &str) -> Result<(Session, SessionToken)> {
    k.start_session(StartSession {
        seat,
        scope: scope.into(),
        runner: "manual".into(),
        model: "test".into(),
    })
}

fn join(k: &Kernel, scope: &str) -> (Session, SessionToken) {
    join_as(k, Seat::Operator, scope).unwrap()
}

fn cp(next: &str) -> NewCheckpoint {
    NewCheckpoint {
        situation: "进行中".into(),
        next_action: next.into(),
        ..Default::default()
    }
}

fn receipt(cmd: &str, sha: Option<&str>, exit_code: i32, dirty: bool) -> NewReceipt {
    NewReceipt {
        cmd: cmd.into(),
        cwd: "/tmp".into(),
        sha: sha.map(Into::into),
        dirty,
        exit_code,
        output_hash: "h".into(),
        output_tail: String::new(),
        started_at: 0,
        ended_at: 1,
        stdout_json: None,
        evidence: None,
    }
}

fn rec(k: &Kernel, t: &SessionToken, cmd: &str, exit_code: i32) -> Id {
    k.record_executed(
        t,
        receipt(cmd, Some(SHA), exit_code, false),
        WriteOpts::default(),
    )
    .unwrap()
    .id
}

fn claim_with(k: &Kernel, t: &SessionToken, c: &str, sha: &str, receipts: &[&Id]) -> Claim {
    k.claim(
        t,
        NewClaim {
            commitment: c.into(),
            sha: sha.into(),
            receipts: receipts.iter().map(|r| (*r).clone()).collect(),
            notes: String::new(),
            base: None,
        },
        WriteOpts::default(),
    )
    .unwrap()
}

fn key(k: &str) -> WriteOpts {
    WriteOpts {
        idempotency_key: Some(k.into()),
    }
}

fn all_events(k: &Kernel) -> Vec<Event> {
    k.events(None, None, usize::MAX).unwrap()
}

fn count_kind(k: &Kernel, kind: &str) -> usize {
    all_events(k).iter().filter(|e| e.kind == kind).count()
}

fn code<T: std::fmt::Debug>(r: Result<T>) -> ErrorCode {
    r.unwrap_err().code
}

impl Kernel {
    fn exec_sql(&self, sql: &str) {
        self.read(|c| c.execute_batch(sql).st()).unwrap();
    }

    /// 所有投影表的内容，用于比较重放前后。
    fn projection_snapshot(&self) -> Vec<String> {
        self.read(|c| {
            let mut out = Vec::new();
            for t in store::PROJECTION_TABLES {
                let mut stmt = c.prepare(&format!("SELECT * FROM {t} ORDER BY 1")).st()?;
                let n = stmt.column_count();
                let rows = stmt
                    .query_map([], |r| {
                        let mut cols = Vec::new();
                        for i in 0..n {
                            cols.push(format!("{:?}", r.get::<_, rusqlite::types::Value>(i)?));
                        }
                        Ok(cols.join("|"))
                    })
                    .st()?;
                for row in rows {
                    out.push(format!("{t}: {}", row.st()?));
                }
            }
            Ok(out)
        })
        .unwrap()
    }
}

// ------------------------------------------------------------------ 基础

#[test]
fn kernel_is_send_and_sync() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<Kernel>();
}

#[test]
fn ids_are_prefixed_and_sequential() {
    let (k, _) = setup();
    let g1 = goal(&k);
    let g2 = goal(&k);
    let c1 = commit(&k, &g1.id, &[]);
    assert_eq!(
        (g1.id.as_str(), g2.id.as_str(), c1.id.as_str()),
        ("G-1", "G-2", "C-1")
    );
    assert_eq!(c1.branch.as_deref(), Some("cadre/G-1/C-1"));
    assert_eq!(c1.status, CommitmentStatus::Open);
    let (s, _) = join(&k, &c1.id);
    assert_eq!(s.id, "S-1");
}

#[test]
fn stream_seq_starts_at_one_and_chain_links() {
    let (k, _) = setup();
    let g = goal(&k);
    let c = commit(&k, &g.id, &[]);
    let (_, t) = join(&k, &c.id);
    k.checkpoint(&t, cp("下一步"), WriteOpts::default())
        .unwrap();
    let evs = k.events(Some(&c.id), None, 100).unwrap();
    let seqs: Vec<u64> = evs.iter().map(|e| e.seq).collect();
    assert_eq!(seqs, (1..=evs.len() as u64).collect::<Vec<_>>());
    let all = all_events(&k);
    assert_eq!(all[0].prev_hash, store::GENESIS);
    for w in all.windows(2) {
        assert_eq!(w[1].prev_hash, w[0].hash);
    }
    assert_eq!(k.verify_chain().unwrap(), all.len() as u64);
    // after 过滤
    let tail = k.events(None, Some(&all[1].id), 100).unwrap();
    assert_eq!(tail.len(), all.len() - 2);
    assert_eq!(code(k.events(None, Some("nope"), 1)), ErrorCode::NotFound);
}

// ------------------------------------------------------------------ 租约与 fencing

#[test]
fn lease_held_when_scope_taken() {
    let (k, clock) = setup();
    let g = goal(&k);
    let c = commit(&k, &g.id, &[]);
    let (s1, _) = join(&k, &c.id);
    assert_eq!(
        k.commitment(&c.id).unwrap().status,
        CommitmentStatus::Active
    );
    clock.advance(1_000);
    let err = join_as(&k, Seat::Operator, &c.id).unwrap_err();
    assert_eq!(err.code, ErrorCode::LeaseHeld);
    assert!(err.fix.contains(&s1.id), "fix 要写明持有者：{}", err.fix);
    assert!(err.fix.contains("59 秒"), "fix 要写明到期时间：{}", err.fix);
}

#[test]
fn epoch_increments_per_acquisition() {
    let (k, clock) = setup();
    let g = goal(&k);
    let c = commit(&k, &g.id, &[]);
    let (s1, t1) = join(&k, &c.id);
    assert_eq!(s1.epoch, 1);
    k.release(&t1, cp("交给下一班")).unwrap();
    let (s2, _) = join(&k, &c.id);
    assert_eq!(s2.epoch, 2);
    clock.advance(TTL + 1);
    k.tick().unwrap();
    let (s3, _) = join(&k, &c.id);
    assert_eq!(s3.epoch, 3);
    assert_eq!(k.lease(&c.id).unwrap().unwrap().epoch, 3);
}

#[test]
fn ended_session_writes_rejected_without_events() {
    let (k, clock) = setup();
    let g = goal(&k);
    let c = commit(&k, &g.id, &[]);
    let (s1, t1) = join(&k, &c.id);
    clock.advance(TTL + 1);
    k.tick().unwrap();
    let (_s2, _t2) = join(&k, &c.id);
    let before = all_events(&k).len();

    assert_eq!(
        code(k.checkpoint(&t1, cp("x"), WriteOpts::default())),
        ErrorCode::SessionEnded
    );
    assert_eq!(
        code(k.record_executed(&t1, receipt("t", Some(SHA), 0, false), WriteOpts::default())),
        ErrorCode::SessionEnded
    );
    assert_eq!(
        code(k.claim(
            &t1,
            NewClaim {
                commitment: c.id.clone(),
                sha: SHA.into(),
                receipts: vec![],
                notes: String::new(),
                base: None,
            },
            WriteOpts::default()
        )),
        ErrorCode::SessionEnded
    );
    assert_eq!(code(k.release(&t1, cp("x"))), ErrorCode::SessionEnded);
    assert_eq!(code(k.consume_messages(&t1, &[])), ErrorCode::SessionEnded);
    assert_eq!(code(k.authenticate(&t1)), ErrorCode::SessionEnded);
    assert_eq!(
        code(k.message_from_session(
            &t1,
            NewMessage {
                to: c.id.clone(),
                kind: MessageKind::Fyi,
                body: "hi".into(),
                taint: Taint::Trusted
            },
            WriteOpts::default()
        )),
        ErrorCode::SessionEnded
    );
    assert_eq!(all_events(&k).len(), before, "被拒的写入不能产生事件");
    assert_eq!(
        k.session(&s1.id).unwrap().end_reason,
        Some(EndReason::LeaseLost)
    );
}

#[test]
fn stale_epoch_rejected_without_events() {
    let (k, _) = setup();
    let g = goal(&k);
    let c = commit(&k, &g.id, &[]);
    let (_, t1) = join(&k, &c.id);
    // 模拟租约被另一个持有者以更高 epoch 拿走，而旧会话的进程还在跑。
    k.exec_sql(&format!(
        "UPDATE leases SET session = 'S-99', epoch = 2 WHERE scope = '{}'",
        c.id
    ));
    let before = all_events(&k).len();
    let err = k
        .checkpoint(&t1, cp("x"), WriteOpts::default())
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::StaleEpoch);
    assert!(err.message.contains("S-99"));
    assert_eq!(
        code(k.record_executed(&t1, receipt("t", Some(SHA), 0, false), WriteOpts::default())),
        ErrorCode::StaleEpoch
    );
    assert_eq!(all_events(&k).len(), before);
}

#[test]
fn bad_token_rejected() {
    let (k, _) = setup();
    let t = SessionToken("deadbeef".into());
    assert_eq!(code(k.authenticate(&t)), ErrorCode::BadToken);
    assert_eq!(
        code(k.checkpoint(&t, cp("x"), WriteOpts::default())),
        ErrorCode::BadToken
    );
}

#[test]
fn token_stored_only_as_hash() {
    let (k, _) = setup();
    let g = goal(&k);
    let (s, t) = join(&k, &g.id);
    assert_eq!(t.0.len(), 64);
    assert_eq!(k.authenticate(&t).unwrap().id, s.id);
    let raw = k.projection_snapshot().join("\n")
        + &all_events(&k)
            .iter()
            .map(|e| e.payload.to_string())
            .collect::<String>();
    assert!(!raw.contains(&t.0), "令牌明文不能入库");
    assert!(raw.contains(&token_hash(&t.0)));
}

#[test]
fn checkpoint_renews_lease() {
    let (k, clock) = setup();
    let g = goal(&k);
    let c = commit(&k, &g.id, &[]);
    let (_, t) = join(&k, &c.id);
    clock.advance(TTL / 2);
    k.checkpoint(&t, cp("继续"), WriteOpts::default()).unwrap();
    let l = k.lease(&c.id).unwrap().unwrap();
    assert_eq!(l.expires_at, clock.now() + TTL);
    assert_eq!(count_kind(&k, kinds::LEASE_RENEWED), 1);
    // 续租后原到期时间过了也不会被收回
    clock.advance(TTL - 1);
    assert!(k.tick().unwrap().is_empty());
}

#[test]
fn writes_valid_after_expiry_until_tick() {
    let (k, clock) = setup();
    let g = goal(&k);
    let c = commit(&k, &g.id, &[]);
    let (_, t) = join(&k, &c.id);
    clock.advance(TTL + 10);
    // 过了 expires_at、还没 tick：写入仍然有效，也不在可派工列表里
    k.checkpoint(&t, cp("抢在 tick 前"), WriteOpts::default())
        .unwrap();
    assert!(k.staffable_commitments().unwrap().is_empty());
}

#[test]
fn tick_expires_lease_and_ends_session() {
    let (k, clock) = setup();
    let g = goal(&k);
    let c = commit(&k, &g.id, &[]);
    let (s, t) = join(&k, &c.id);
    assert!(k.staffable_commitments().unwrap().is_empty());
    clock.advance(TTL); // expires_at == now：还没过期
    assert!(k.tick().unwrap().is_empty());
    clock.advance(1);
    let f = k.tick().unwrap();
    assert_eq!(
        f,
        vec![TickFinding::LeaseExpired {
            scope: c.id.clone(),
            session: s.id.clone()
        }]
    );
    let s = k.session(&s.id).unwrap();
    assert_eq!(s.status, SessionStatus::Ended);
    assert_eq!(s.end_reason, Some(EndReason::LeaseLost));
    assert!(k.lease(&c.id).unwrap().is_none());
    assert!(k.running_sessions().unwrap().is_empty());
    assert_eq!(
        code(k.checkpoint(&t, cp("x"), WriteOpts::default())),
        ErrorCode::SessionEnded
    );
    let staffable: Vec<Id> = k
        .staffable_commitments()
        .unwrap()
        .into_iter()
        .map(|c| c.id)
        .collect();
    assert_eq!(staffable, vec![c.id.clone()]);
    assert!(k.tick().unwrap().is_empty(), "已收回的租约不再报告");
}

#[test]
fn start_session_reclaims_overdue_lease_inline() {
    let (k, clock) = setup();
    let g = goal(&k);
    let c = commit(&k, &g.id, &[]);
    let (s1, _) = join(&k, &c.id);
    clock.advance(TTL + 1);
    let (s2, _) = join(&k, &c.id);
    assert_eq!(s2.epoch, 2);
    assert_eq!(
        k.session(&s1.id).unwrap().end_reason,
        Some(EndReason::LeaseLost)
    );
    assert_eq!(count_kind(&k, kinds::LEASE_EXPIRED), 1);
}

#[test]
fn release_writes_checkpoint_releases_lease_and_ends() {
    let (k, _) = setup();
    let g = goal(&k);
    let c = commit(&k, &g.id, &[]);
    let (s, t) = join(&k, &c.id);
    assert_eq!(code(k.release(&t, cp("  "))), ErrorCode::InvalidInput);
    let ended = k.release(&t, cp("接着跑测试")).unwrap();
    assert_eq!(ended.status, SessionStatus::Ended);
    assert_eq!(ended.end_reason, Some(EndReason::Released));
    assert!(k.lease(&c.id).unwrap().is_none());
    assert_eq!(
        k.checkpoints(&c.id, 10).unwrap()[0].next_action,
        "接着跑测试"
    );
    let tail: Vec<String> = k
        .events(None, None, usize::MAX)
        .unwrap()
        .iter()
        .rev()
        .take(3)
        .map(|e| e.kind.clone())
        .collect();
    assert_eq!(
        tail,
        vec![
            kinds::SESSION_ENDED,
            kinds::LEASE_RELEASED,
            kinds::CHECKPOINT_WRITTEN
        ]
    );
    assert_eq!(k.staffable_commitments().unwrap().len(), 1);
    assert_eq!(k.session(&s.id).unwrap().status, SessionStatus::Ended);
}

#[test]
fn usage_is_recorded_after_release_and_verifies_in_chain() {
    let (k, _) = setup();
    let g = goal(&k);
    let c = commit(&k, &g.id, &[]);
    let (s, t) = join(&k, &c.id);
    // 正常交班：会话先 release，进程退出后调度器才拿到用量。
    k.release(&t, cp("交班")).unwrap();
    let usage = SessionUsage {
        session: s.id.clone(),
        input_tokens: 3,
        output_tokens: 4,
        cache_read_tokens: 17_988,
        cache_write_tokens: 24_835,
        cost_usd: Some(0.42),
    };
    let e = k.record_usage(usage.clone()).unwrap();
    assert_eq!(e.kind, kinds::SESSION_USAGE);
    assert_eq!(e.stream, s.id);
    let back: SessionUsage = serde_json::from_value(e.payload).unwrap();
    assert_eq!(back, usage);
    k.verify_chain().unwrap();
    k.rebuild_projections().unwrap();

    // 拿不到成本时不写字段，读回是 None，不是 0。
    let e = k
        .record_usage(SessionUsage {
            session: s.id.clone(),
            input_tokens: 1,
            ..Default::default()
        })
        .unwrap();
    assert!(e.payload.get("cost_usd").is_none(), "{}", e.payload);

    assert_eq!(
        code(k.record_usage(SessionUsage {
            session: "S-404".into(),
            ..Default::default()
        })),
        ErrorCode::NotFound
    );
    assert_eq!(
        code(k.record_usage(SessionUsage {
            session: s.id.clone(),
            cost_usd: Some(-1.0),
            ..Default::default()
        })),
        ErrorCode::InvalidInput
    );
}

#[test]
fn end_session_releases_lease_and_is_idempotent() {
    let (k, _) = setup();
    let g = goal(&k);
    let c = commit(&k, &g.id, &[]);
    let (s, t) = join(&k, &c.id);
    let ended = k.end_session(&s.id, EndReason::Killed).unwrap();
    assert_eq!(ended.end_reason, Some(EndReason::Killed));
    assert!(k.lease(&c.id).unwrap().is_none());
    let n = all_events(&k).len();
    let again = k.end_session(&s.id, EndReason::Crashed).unwrap();
    assert_eq!(again.end_reason, Some(EndReason::Killed));
    assert_eq!(all_events(&k).len(), n);
    assert_eq!(
        code(k.checkpoint(&t, cp("x"), WriteOpts::default())),
        ErrorCode::SessionEnded
    );
    assert_eq!(
        code(k.end_session("S-404", EndReason::Killed)),
        ErrorCode::NotFound
    );
}

#[test]
fn start_session_scope_must_be_open() {
    let (k, _) = setup();
    assert_eq!(code(join_as(&k, Seat::Steward, "G-9")), ErrorCode::NotFound);
    let g = goal(&k);
    k.close_goal(&Actor::Principal, &g.id).unwrap();
    assert_eq!(
        code(join_as(&k, Seat::Steward, &g.id)),
        ErrorCode::InvalidState
    );
}

// ------------------------------------------------------------------ 检查点与打转

#[test]
fn checkpoint_requires_next_action_and_situation() {
    let (k, _) = setup();
    let g = goal(&k);
    let c = commit(&k, &g.id, &[]);
    let (_, t) = join(&k, &c.id);
    let before = all_events(&k).len();
    let err = k
        .checkpoint(&t, cp(" \n\t"), WriteOpts::default())
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert!(err.fix.contains("下一步"));
    let mut no_situation = cp("做点事");
    no_situation.situation = "   ".into();
    assert_eq!(
        code(k.checkpoint(&t, no_situation, WriteOpts::default())),
        ErrorCode::InvalidInput
    );
    assert_eq!(all_events(&k).len(), before);

    let ok = k
        .checkpoint(&t, cp("做点事"), WriteOpts::default())
        .unwrap();
    assert_eq!(ok.confidence, Confidence::Medium);
    assert_eq!(ok.id, "K-1");
}

#[test]
fn loop_detected_once_per_streak() {
    let (k, _) = setup();
    let g = goal(&k);
    let c = commit(&k, &g.id, &[]);
    let (s, t) = join(&k, &c.id);
    for next in ["Run tests", "  run   TESTS ", "run tests"] {
        k.checkpoint(&t, cp(next), WriteOpts::default()).unwrap();
    }
    assert_eq!(count_kind(&k, kinds::LOOP_DETECTED), 1);
    let f = k.tick().unwrap();
    assert_eq!(
        f,
        vec![TickFinding::LoopDetected {
            scope: c.id.clone(),
            session: s.id.clone(),
            next_action: "run tests".into()
        }]
    );
    assert!(k.tick().unwrap().is_empty(), "tick 只报告一次");

    // 连串继续，不再报
    k.checkpoint(&t, cp("run tests"), WriteOpts::default())
        .unwrap();
    k.checkpoint(&t, cp("run tests"), WriteOpts::default())
        .unwrap();
    assert_eq!(count_kind(&k, kinds::LOOP_DETECTED), 1);
    // next_action 变了，再出现新的连串才报
    k.checkpoint(&t, cp("读日志"), WriteOpts::default())
        .unwrap();
    k.checkpoint(&t, cp("run tests"), WriteOpts::default())
        .unwrap();
    k.checkpoint(&t, cp("run tests"), WriteOpts::default())
        .unwrap();
    assert_eq!(count_kind(&k, kinds::LOOP_DETECTED), 1);
    k.checkpoint(&t, cp("run tests"), WriteOpts::default())
        .unwrap();
    assert_eq!(count_kind(&k, kinds::LOOP_DETECTED), 2);
    assert_eq!(k.tick().unwrap().len(), 1);
}

#[test]
fn loop_detection_spans_shifts() {
    let (k, _) = setup();
    let g = goal(&k);
    let c = commit(&k, &g.id, &[]);
    let (_, t1) = join(&k, &c.id);
    k.checkpoint(&t1, cp("修 bug"), WriteOpts::default())
        .unwrap();
    k.release(&t1, cp("修 bug")).unwrap();
    let (_, t2) = join(&k, &c.id);
    k.checkpoint(&t2, cp("修 bug"), WriteOpts::default())
        .unwrap();
    assert_eq!(count_kind(&k, kinds::LOOP_DETECTED), 1);
}

// ------------------------------------------------------------------ 闸门

/// 有检查 `cargo test` 的承诺，会话已取得租约。
fn gated() -> (Kernel, Commitment, SessionToken) {
    let (k, _) = setup();
    let g = goal(&k);
    let c = commit(&k, &g.id, &["cargo test"]);
    let (_, t) = join(&k, &c.id);
    (k, c, t)
}

#[test]
fn gate_passes_and_verifies() {
    let (k, c, t) = gated();
    let r = k
        .record_executed(
            &t,
            receipt("  cargo test ", Some(SHA), 0, false),
            WriteOpts::default(),
        )
        .unwrap();
    assert_eq!(r.scope, c.id);
    let claim = claim_with(&k, &t, &c.id, SHA, &[&r.id]);
    assert!(claim.gate.passed, "{:?}", claim.gate.failures);
    assert!(claim.gate.failures.is_empty());
    assert_eq!(
        k.commitment(&c.id).unwrap().status,
        CommitmentStatus::Verified
    );
    let kinds: Vec<String> = k
        .events(Some(&c.id), None, 100)
        .unwrap()
        .iter()
        .rev()
        .take(3)
        .map(|e| e.kind.clone())
        .collect();
    assert_eq!(
        kinds,
        vec![
            kinds::COMMITMENT_VERIFIED,
            kinds::GATE_EVALUATED,
            kinds::CLAIM_SUBMITTED
        ]
    );
    assert_eq!(k.claims_of(&c.id).unwrap(), vec![claim]);
    assert!(k.staffable_commitments().unwrap().is_empty());
}

fn assert_fails(k: &Kernel, c: &Commitment, claim: &Claim, rule: &str) {
    assert!(!claim.gate.passed);
    assert!(
        claim
            .gate
            .failures
            .iter()
            .any(|f| f.starts_with(rule) && f.contains("复现")),
        "应有 {rule} 失败并带复现方式：{:?}",
        claim.gate.failures
    );
    assert_eq!(
        k.commitment(&c.id).unwrap().status,
        CommitmentStatus::Active
    );
    assert_eq!(count_kind(k, kinds::COMMITMENT_VERIFIED), 0);
}

#[test]
fn gate_rule1_sha_required() {
    let (k, c, t) = gated();
    let r = rec(&k, &t, "cargo test", 0);
    let claim = claim_with(&k, &t, &c.id, "  ", &[&r]);
    assert_fails(&k, &c, &claim, "规则1");
    assert_eq!(count_kind(&k, kinds::CLAIM_SUBMITTED), 1);
    assert_eq!(count_kind(&k, kinds::GATE_EVALUATED), 1);
}

#[test]
fn gate_rule2_receipt_must_exist_and_belong() {
    let (k, c, t) = gated();
    let ok = rec(&k, &t, "cargo test", 0);
    let missing = "R-404".to_string();
    let claim = claim_with(&k, &t, &c.id, SHA, &[&ok, &missing]);
    assert_fails(&k, &c, &claim, "规则2");

    // 别的承诺的凭证
    let other = commit(&k, &c.goal, &[]);
    let (_, t2) = join(&k, &other.id);
    let foreign = rec(&k, &t2, "cargo test", 0);
    let claim = claim_with(&k, &t, &c.id, SHA, &[&foreign]);
    assert_fails(&k, &c, &claim, "规则2");
    assert!(claim.gate.failures.iter().any(|f| f.contains(&other.id)));
}

#[test]
fn gate_rule2_receipt_from_earlier_shift_counts() {
    let (k, c, t1) = gated();
    let r = rec(&k, &t1, "cargo test", 0);
    k.release(&t1, cp("声明")).unwrap();
    let (_, t2) = join(&k, &c.id);
    let claim = claim_with(&k, &t2, &c.id, SHA, &[&r]);
    assert!(claim.gate.passed, "{:?}", claim.gate.failures);
}

#[test]
fn gate_rule3_sha_must_match_and_be_clean() {
    let (k, c, t) = gated();
    let other_sha = k
        .record_executed(
            &t,
            receipt("cargo test", Some("fff"), 0, false),
            WriteOpts::default(),
        )
        .unwrap()
        .id;
    let claim = claim_with(&k, &t, &c.id, SHA, &[&other_sha]);
    assert_fails(&k, &c, &claim, "规则3");

    let no_sha = k
        .record_executed(
            &t,
            receipt("cargo test", None, 0, false),
            WriteOpts::default(),
        )
        .unwrap()
        .id;
    let claim = claim_with(&k, &t, &c.id, SHA, &[&no_sha]);
    assert_fails(&k, &c, &claim, "规则3");

    let dirty = k
        .record_executed(
            &t,
            receipt("cargo test", Some(SHA), 0, true),
            WriteOpts::default(),
        )
        .unwrap()
        .id;
    let claim = claim_with(&k, &t, &c.id, SHA, &[&dirty]);
    assert_fails(&k, &c, &claim, "规则3");
    assert!(claim.gate.failures.iter().any(|f| f.contains("未提交")));
}

#[test]
fn gate_rule4_each_check_needs_passing_receipt() {
    let (k, _) = setup();
    let g = goal(&k);
    let c = commit(&k, &g.id, &["cargo test", "cargo clippy"]);
    let (_, t) = join(&k, &c.id);
    let test_ok = rec(&k, &t, "cargo test", 0);
    let clippy_bad = rec(&k, &t, "cargo clippy", 1);
    let claim = claim_with(&k, &t, &c.id, SHA, &[&test_ok, &clippy_bad]);
    assert_fails(&k, &c, &claim, "规则4");
    assert_eq!(claim.gate.failures.len(), 1);
    assert!(
        claim.gate.failures[0].contains("`cadre run -- 'cargo clippy'`"),
        "{:?}",
        claim.gate.failures
    );

    // 没跑的检查
    let claim = claim_with(&k, &t, &c.id, SHA, &[&test_ok]);
    assert_fails(&k, &c, &claim, "规则4");

    let clippy_ok = rec(&k, &t, "cargo clippy", 0);
    let claim = claim_with(&k, &t, &c.id, SHA, &[&test_ok, &clippy_ok]);
    assert!(claim.gate.passed, "{:?}", claim.gate.failures);
}

#[test]
fn gate_rule5_no_checks_needs_one_passing_receipt() {
    let (k, _) = setup();
    let g = goal(&k);
    let c = commit(&k, &g.id, &[]);
    let (_, t) = join(&k, &c.id);
    let claim = claim_with(&k, &t, &c.id, SHA, &[]);
    assert_fails(&k, &c, &claim, "规则5");
    let bad = rec(&k, &t, "make demo", 2);
    let claim = claim_with(&k, &t, &c.id, SHA, &[&bad]);
    assert_fails(&k, &c, &claim, "规则5");
    let good = rec(&k, &t, "make demo", 0);
    let claim = claim_with(&k, &t, &c.id, SHA, &[&bad, &good]);
    assert!(claim.gate.passed, "{:?}", claim.gate.failures);
}

#[test]
fn claim_scope_rules() {
    let (k, _) = setup();
    let g = goal(&k);
    let c1 = commit(&k, &g.id, &[]);
    let c2 = commit(&k, &g.id, &[]);
    let (_, t1) = join(&k, &c1.id);
    let r = rec(&k, &t1, "true", 0);
    // 会话不能声明别的承诺
    let other = k.claim(
        &t1,
        NewClaim {
            commitment: c2.id.clone(),
            sha: SHA.into(),
            receipts: vec![r.clone()],
            notes: String::new(),
            base: None,
        },
        WriteOpts::default(),
    );
    assert_eq!(code(other), ErrorCode::InvalidInput);

    // Steward 在目标范围上：c1 有人持有 → LEASE_HELD
    let (_, steward) = join_as(&k, Seat::Steward, &g.id).unwrap();
    let held = k.claim(
        &steward,
        NewClaim {
            commitment: c1.id.clone(),
            sha: SHA.into(),
            receipts: vec![r.clone()],
            notes: String::new(),
            base: None,
        },
        WriteOpts::default(),
    );
    assert_eq!(code(held), ErrorCode::LeaseHeld);
    // 释放后 Steward 可以替它声明
    k.release(&t1, cp("交给 steward")).unwrap();
    let claim = claim_with(&k, &steward, &c1.id, SHA, &[&r]);
    assert!(claim.gate.passed, "{:?}", claim.gate.failures);
    // 已 verified 不能再声明
    let again = k.claim(
        &steward,
        NewClaim {
            commitment: c1.id.clone(),
            sha: SHA.into(),
            receipts: vec![r],
            notes: String::new(),
            base: None,
        },
        WriteOpts::default(),
    );
    assert_eq!(code(again), ErrorCode::InvalidState);
}

// ------------------------------------------------------------------ 承诺

/// 审计 002 N4：会话把承诺分支设成同项目别的目标下承诺的分支，抢救就会写到别人的分支上。
/// 会话新开承诺的分支必须在 `cadre/<本目标>/` 下、账本里唯一、且是合法的 git 分支名。
#[test]
fn session_branch_is_owned_by_its_goal_unique_and_well_formed() {
    let (k, _) = setup();
    let g1 = goal(&k);
    let g2 = goal(&k);
    let other = k
        .open_commitment_by(
            &Actor::Principal,
            new_commit(&g2.id, &[]),
            WriteOpts::default(),
        )
        .unwrap();
    let other_branch = other.branch.clone().unwrap();
    let (_, steward) = join_as(&k, Seat::Steward, &g1.id).unwrap();
    let open = |branch: &str| {
        let mut input = new_commit(&g1.id, &[]);
        input.branch = Some(branch.into());
        k.open_commitment(&steward, input, WriteOpts::default())
    };
    let g1p = format!("cadre/{}", g1.id);
    let g2p = format!("cadre/{}", g2.id);
    for bad in [
        // 别的目标的承诺分支，及其命名空间
        other_branch.clone(),
        format!("{g2p}/mine"),
        "cadre/feat/x".to_string(),
        // 只给到目标本身，或占用默认名 cadre/<目标>/C-<n>
        g1p.clone(),
        format!("{g1p}/"),
        format!("{g1p}/C-99"),
        format!("{g1p}/C-99/x"),
        // 不合法的引用名
        format!("{g1p}/x."),
        format!("{g1p}/x.lock"),
        format!("{g1p}/.x"),
        format!("{g1p}/a..b"),
        format!("{g1p}/a@{{b"),
        format!("{g1p}/a b"),
        format!("{g1p}/a\\b"),
        format!("{g1p}/a\u{7f}"),
        format!("{g1p}//x"),
    ] {
        assert_eq!(code(open(&bad)), ErrorCode::InvalidInput, "{bad:?}");
    }
    let mine = open(&format!("{g1p}/feat/x")).unwrap();
    assert_eq!(mine.branch, Some(format!("{g1p}/feat/x")));
    // 账本里唯一：同名、互为路径前缀都不行
    for dup in [
        format!("{g1p}/feat/x"),
        format!("{g1p}/feat"),
        format!("{g1p}/feat/x/y"),
    ] {
        assert_eq!(code(open(&dup)), ErrorCode::InvalidInput, "{dup}");
    }
    open(&format!("{g1p}/feat/y")).unwrap();
    open(&format!("{g1p}/C-x")).unwrap();
    // 负责人显式指定的分支照旧
    let mut input = new_commit(&g1.id, &[]);
    input.branch = Some("release/x".into());
    k.open_commitment_by(&Actor::Principal, input, WriteOpts::default())
        .unwrap();
}

/// 审计 003 M1：负责人给 G-2 的承诺指定 `cadre/G-1/C-<n>`，G-1 的会话省略分支后，
/// 默认生成的分支和它同名。显式给的和默认生成的分支在同一事务里统一核对；
/// 默认名的地盘谁都不能显式占用，地盘以外负责人照旧自由命名。
#[test]
fn default_branch_never_collides_across_goals() {
    let (k, _) = setup();
    let g1 = goal(&k);
    let g2 = goal(&k);
    let (_, steward) = join_as(&k, Seat::Steward, &g1.id).unwrap();
    let by_principal = |g: &str, branch: Option<String>| {
        let mut input = new_commit(g, &[]);
        input.branch = branch;
        k.open_commitment_by(&Actor::Principal, input, WriteOpts::default())
    };
    // 先看下一个默认名是什么：开一条承诺，下一条的编号是它加 1
    let first = by_principal(&g2.id, None).unwrap();
    let n: u64 = first.id.trim_start_matches("C-").parse().unwrap();
    let g1p = format!("cadre/{}", g1.id);
    let next_default = format!("{g1p}/C-{}", n + 1);
    for bad in [
        next_default.clone(),
        format!("{next_default}/x"),
        format!("{g1p}/C-999"),
        g1p.clone(),
        "cadre".to_string(),
        // 已有承诺的分支，及与之互为路径前缀的名字：负责人也不行
        first.branch.clone().unwrap(),
        format!("{}/x", first.branch.as_deref().unwrap()),
    ] {
        assert_eq!(
            code(by_principal(&g2.id, Some(bad.clone()))),
            ErrorCode::InvalidInput,
            "{bad}"
        );
    }
    // 负责人在默认名地盘以外自由命名，跨目标也行
    let free = by_principal(&g2.id, Some(format!("{g1p}/shared"))).unwrap();
    assert_eq!(free.branch, Some(format!("{g1p}/shared")));
    by_principal(&g2.id, Some("feat/x".into())).unwrap();
    by_principal(&g2.id, Some(format!("cadre/{}/C-x", g1.id))).unwrap();
    // 会话省略分支拿默认名；之后谁都不能再用它或它的上下级路径
    let mine = k
        .open_commitment(&steward, new_commit(&g1.id, &[]), WriteOpts::default())
        .unwrap();
    let default = format!("{g1p}/{}", mine.id);
    assert_eq!(mine.branch.as_deref(), Some(default.as_str()));
    // 会话也不能抢负责人给别的目标的分支
    let mut input = new_commit(&g1.id, &[]);
    input.branch = Some(format!("{g1p}/shared/y"));
    assert_eq!(
        code(k.open_commitment(&steward, input, WriteOpts::default())),
        ErrorCode::InvalidInput
    );
    // 全账本的分支两两不同、互不为路径前缀
    let all: Vec<String> = [&g1.id, &g2.id]
        .iter()
        .flat_map(|g| k.commitments_of(g).unwrap())
        .filter_map(|c| c.branch)
        .collect();
    for (i, a) in all.iter().enumerate() {
        for b in &all[i + 1..] {
            assert_ne!(a, b);
            assert!(!a.starts_with(&format!("{b}/")) && !b.starts_with(&format!("{a}/")));
        }
    }
}

/// 内核的分支名判定不比 git 宽：凡是内核接受的，`git check-ref-format --branch` 也接受。
#[test]
fn session_branch_rules_are_no_looser_than_git() {
    let cases = [
        "cadre/G-1/ok",
        "cadre/G-1/a.b/c",
        "cadre/G-1/x.",
        "cadre/G-1/x./y",
        "cadre/G-1/.x",
        "cadre/G-1/x.lock",
        "cadre/G-1/x.lock/y",
        "cadre/G-1/a..b",
        "cadre/G-1/a@{b",
        "cadre/G-1/@",
        "cadre/G-1/a@b",
        "cadre/G-1/a b",
        "cadre/G-1/a\\b",
        "cadre/G-1/a~b",
        "cadre/G-1/a^b",
        "cadre/G-1/a:b",
        "cadre/G-1/a?b",
        "cadre/G-1/a*b",
        "cadre/G-1/a[b",
        "cadre/G-1/a\tb",
        "cadre/G-1/中文",
        "cadre/G-1/x/",
        "cadre/G-1//x",
        "cadre/G-1/-x",
    ];
    for case in cases {
        let ours = super::valid_branch_name(case);
        let git = std::process::Command::new("git")
            .args(["check-ref-format", "--branch", case])
            .output()
            .expect("需要 git 来对照分支名规则");
        if ours {
            assert!(git.status.success(), "内核接受了 git 不接受的 {case:?}");
        }
    }
    assert!(super::valid_branch_name("cadre/G-1/ok"));
    assert!(!super::valid_branch_name("cadre/G-1/x."));
}

#[test]
fn open_commitment_by_session_scope_rules() {
    let (k, _) = setup();
    let g1 = goal(&k);
    let g2 = goal(&k);
    let (_, steward) = join_as(&k, Seat::Steward, &g1.id).unwrap();
    let mut input = new_commit(&g1.id, &[]);
    input.branch = Some("feat/x".into());
    assert_eq!(
        code(k.open_commitment(&steward, input.clone(), WriteOpts::default())),
        ErrorCode::InvalidInput
    );
    // 审计 001 第 1 项：会话只能用 cadre/ 命名空间里的分支
    for bad in [
        "main",
        "release/audit",
        "cadre/",
        "cadre//x",
        "cadre/../main",
        "cadre/x.lock",
    ] {
        input.branch = Some(bad.into());
        assert_eq!(
            code(k.open_commitment(&steward, input.clone(), WriteOpts::default())),
            ErrorCode::InvalidInput,
            "{bad}"
        );
    }
    input.branch = Some(format!("cadre/{}/feat/x", g1.id));
    let c = k
        .open_commitment(&steward, input, WriteOpts::default())
        .unwrap();
    assert_eq!(c.branch, Some(format!("cadre/{}/feat/x", g1.id)));
    assert_eq!(
        code(k.open_commitment(&steward, new_commit(&g2.id, &[]), WriteOpts::default())),
        ErrorCode::InvalidInput
    );
    // 承诺范围的会话可以在同一目标下开兄弟承诺
    let (_, op) = join(&k, &c.id);
    let sib = k
        .open_commitment(&op, new_commit(&g1.id, &[]), WriteOpts::default())
        .unwrap();
    assert_eq!(sib.goal, g1.id);
    let ev = k.events(Some(&sib.id), None, 1).unwrap();
    assert!(matches!(ev[0].actor, Actor::Session { .. }));
    assert!(ev[0].epoch.is_some());

    // Principal 开承诺：目标必须 open
    k.close_goal(&Actor::Principal, &g2.id).unwrap();
    assert_eq!(
        code(k.open_commitment_by(
            &Actor::Principal,
            new_commit(&g2.id, &[]),
            WriteOpts::default()
        )),
        ErrorCode::InvalidState
    );
    assert_eq!(
        code(k.open_commitment_by(
            &Actor::Principal,
            new_commit("G-404", &[]),
            WriteOpts::default()
        )),
        ErrorCode::NotFound
    );
}

#[test]
fn staffable_and_queries() {
    let (k, _) = setup();
    let g1 = goal(&k);
    let g2 = goal(&k);
    let a = commit(&k, &g1.id, &[]);
    let b = commit(&k, &g1.id, &[]);
    let c = commit(&k, &g2.id, &[]);
    let (_, tb) = join(&k, &b.id);
    k.close_goal(&Actor::Principal, &g2.id).unwrap();
    let ids: Vec<Id> = k
        .staffable_commitments()
        .unwrap()
        .into_iter()
        .map(|c| c.id)
        .collect();
    assert_eq!(ids, vec![a.id.clone()]);
    k.release(&tb, cp("下一班继续")).unwrap();
    let ids: Vec<Id> = k
        .staffable_commitments()
        .unwrap()
        .into_iter()
        .map(|c| c.id)
        .collect();
    assert_eq!(ids, vec![a.id.clone(), b.id.clone()]);
    assert_eq!(k.commitments_of(&g1.id).unwrap().len(), 2);
    assert_eq!(code(k.commitments_of("G-404")), ErrorCode::NotFound);
    assert_eq!(k.goals().unwrap().len(), 2);
    assert_eq!(k.goal(&g2.id).unwrap().status, GoalStatus::Closed);
    assert_eq!(
        code(k.close_goal(&Actor::Principal, &g2.id)),
        ErrorCode::InvalidState
    );
    assert_eq!(k.commitment(&c.id).unwrap().status, CommitmentStatus::Open);
    let (s, _) = join(&k, &a.id);
    assert_eq!(k.running_sessions().unwrap(), vec![s]);
}

// ------------------------------------------------------------------ 消息与决定

#[test]
fn messages_pending_and_consume() {
    let (k, _) = setup();
    let g = goal(&k);
    let c = commit(&k, &g.id, &[]);
    let send = |body: &str, taint: Taint| {
        k.send_message(
            &Actor::Principal,
            NewMessage {
                to: c.id.clone(),
                kind: MessageKind::Actionable,
                body: body.into(),
                taint,
            },
            WriteOpts::default(),
        )
        .unwrap()
    };
    let m1 = send("先看日志", Taint::Trusted);
    let m2 = send(
        "外部评论",
        Taint::Untrusted {
            source: "github".into(),
        },
    );
    let pending = k.pending_messages(&c.id).unwrap();
    assert_eq!(pending, vec![m1.clone(), m2.clone()]);
    let ev = k.events(Some(&c.id), None, 10).unwrap();
    assert!(matches!(ev[2].taint, Taint::Untrusted { .. }));
    assert_eq!(ev[1].taint, Taint::Trusted);

    let (_, t) = join(&k, &c.id);
    k.consume_messages(&t, std::slice::from_ref(&m1.id))
        .unwrap();
    assert_eq!(k.pending_messages(&c.id).unwrap(), vec![m2.clone()]);
    // 已消费的跳过，不重复写事件
    k.consume_messages(&t, std::slice::from_ref(&m1.id))
        .unwrap();
    assert_eq!(count_kind(&k, kinds::MESSAGE_CONSUMED), 1);
    assert_eq!(
        code(k.consume_messages(&t, &["M-404".into()])),
        ErrorCode::NotFound
    );

    // 发给别的范围的消息不能消费
    let elsewhere = k
        .send_message(
            &Actor::Principal,
            NewMessage {
                to: g.id.clone(),
                kind: MessageKind::Fyi,
                body: "fyi".into(),
                taint: Taint::Trusted,
            },
            WriteOpts::default(),
        )
        .unwrap();
    assert_eq!(
        code(k.consume_messages(&t, &[elsewhere.id])),
        ErrorCode::InvalidInput
    );
    assert_eq!(
        code(k.send_message(
            &Actor::Principal,
            NewMessage {
                to: "C-404".into(),
                kind: MessageKind::Fyi,
                body: "x".into(),
                taint: Taint::Trusted
            },
            WriteOpts::default()
        )),
        ErrorCode::NotFound
    );
}

#[test]
fn decisions_include_goal_chain() {
    let (k, _) = setup();
    let root = goal(&k);
    let mut child_input = new_goal("子目标");
    child_input.parent = Some(root.id.clone());
    let child = k
        .create_goal(&Actor::Principal, child_input, WriteOpts::default())
        .unwrap();
    let c = commit(&k, &child.id, &[]);
    let other = commit(&k, &child.id, &[]);
    let decide = |scope: &str, q: &str| {
        let (_, t) = join_as(&k, Seat::Steward, scope).unwrap();
        let d = k
            .decide(
                &t,
                NewDecision {
                    scope: String::new(),
                    question: q.into(),
                    choice: "A".into(),
                    rationale: "因为".into(),
                    cost_if_wrong: "小".into(),
                    door: Door::TwoWay,
                },
                WriteOpts::default(),
            )
            .unwrap();
        k.release(&t, cp("完")).unwrap();
        d
    };
    let d_root = decide(&root.id, "根");
    let d_child = decide(&child.id, "子");
    let d_c = decide(&c.id, "承诺");
    let _d_other = decide(&other.id, "兄弟");
    assert_eq!(d_c.scope, c.id);
    let got: Vec<Id> = k
        .decisions(&c.id)
        .unwrap()
        .into_iter()
        .map(|d| d.id)
        .collect();
    assert_eq!(got, vec![d_c.id, d_child.id.clone(), d_root.id.clone()]);
    let got: Vec<Id> = k
        .decisions(&child.id)
        .unwrap()
        .into_iter()
        .map(|d| d.id)
        .collect();
    assert_eq!(got, vec![d_child.id, d_root.id]);
}

// ------------------------------------------------------------------ 幂等

#[test]
fn idempotency_key_returns_first_result() {
    let (k, _) = setup();
    let g1 = k
        .create_goal(&Actor::Principal, new_goal("一"), key("goal-1"))
        .unwrap();
    let n = all_events(&k).len();
    let g2 = k
        .create_goal(&Actor::Principal, new_goal("一"), key("goal-1"))
        .unwrap();
    assert_eq!(g1, g2);
    // 同一个 key 换了请求内容：拒绝，不写事件
    assert_eq!(
        code(k.create_goal(&Actor::Principal, new_goal("不同的标题"), key("goal-1"))),
        ErrorCode::InvalidInput
    );
    assert_eq!(all_events(&k).len(), n);
    assert_eq!(k.goals().unwrap().len(), 1);

    let c = k
        .open_commitment_by(&Actor::Principal, new_commit(&g1.id, &[]), key("c-1"))
        .unwrap();
    let c_again = k
        .open_commitment_by(&Actor::Principal, new_commit(&g1.id, &[]), key("c-1"))
        .unwrap();
    assert_eq!(c, c_again);

    let (_, t) = join(&k, &c.id);
    let k1 = k.checkpoint(&t, cp("一"), key("cp-1")).unwrap();
    let k2 = k.checkpoint(&t, cp("一"), key("cp-1")).unwrap();
    assert_eq!(k1, k2);
    assert_eq!(
        code(k.checkpoint(&t, cp("二"), key("cp-1"))),
        ErrorCode::InvalidInput
    );
    let r1 = k
        .record_executed(&t, receipt("true", Some(SHA), 0, false), key("r-1"))
        .unwrap();
    let r2 = k
        .record_executed(&t, receipt("true", Some(SHA), 0, false), key("r-1"))
        .unwrap();
    assert_eq!(r1, r2);
    assert_eq!(
        code(k.record_executed(&t, receipt("false", Some(SHA), 1, false), key("r-1"))),
        ErrorCode::InvalidInput
    );
    let input = NewClaim {
        commitment: c.id.clone(),
        sha: SHA.into(),
        receipts: vec![r1.id.clone()],
        notes: String::new(),
        base: None,
    };
    let l1 = k.claim(&t, input.clone(), key("l-1")).unwrap();
    let n = all_events(&k).len();
    let l2 = k.claim(&t, input, key("l-1")).unwrap();
    assert_eq!(l1, l2);
    assert!(l1.gate.passed);
    assert_eq!(all_events(&k).len(), n);
    assert_eq!(k.claims_of(&c.id).unwrap().len(), 1);

    let msg = NewMessage {
        to: c.id.clone(),
        kind: MessageKind::Fyi,
        body: "x".into(),
        taint: Taint::Trusted,
    };
    let m1 = k
        .send_message(&Actor::Principal, msg.clone(), key("m-1"))
        .unwrap();
    let m2 = k.message_from_session(&t, msg, key("m-1")).unwrap();
    assert_eq!(m1, m2);

    // 同一个 key 用在另一种写入上
    assert_eq!(
        code(k.create_goal(&Actor::Principal, new_goal("x"), key("cp-1"))),
        ErrorCode::InvalidInput
    );
}

// ------------------------------------------------------------------ 哈希链与重放

#[test]
fn verify_chain_detects_tampered_payload() {
    let (k, _) = setup();
    let g = goal(&k);
    let c = commit(&k, &g.id, &[]);
    let (_, t) = join(&k, &c.id);
    k.checkpoint(&t, cp("下一步"), WriteOpts::default())
        .unwrap();
    let n = k.verify_chain().unwrap();
    assert_eq!(n, all_events(&k).len() as u64);

    let target = all_events(&k)
        .into_iter()
        .find(|e| e.kind == kinds::CHECKPOINT_WRITTEN)
        .unwrap();
    k.exec_sql(&format!(
        "UPDATE events SET payload = replace(payload, '下一步', '别的') WHERE id = '{}'",
        target.id
    ));
    let err = k.verify_chain().unwrap_err();
    assert_eq!(err.code, ErrorCode::Storage);
    assert!(
        err.message.contains(&target.id),
        "要指出第一个坏事件：{}",
        err.message
    );

    // 不可解析的 payload 也能发现
    let (k, _) = setup();
    goal(&k);
    k.exec_sql("UPDATE events SET payload = '{oops'");
    assert_eq!(code(k.verify_chain()), ErrorCode::Storage);
}

#[test]
fn rebuild_projections_matches_incremental() {
    let (k, clock) = setup();
    let g = goal(&k);
    let c1 = commit(&k, &g.id, &["cargo test"]);
    let c2 = commit(&k, &g.id, &[]);
    let (_, t1) = join(&k, &c1.id);
    for _ in 0..3 {
        k.checkpoint(&t1, cp("跑测试"), WriteOpts::default())
            .unwrap();
    }
    let r = rec(&k, &t1, "cargo test", 0);
    claim_with(&k, &t1, &c1.id, "wrong", &[&r]);
    claim_with(&k, &t1, &c1.id, SHA, &[&r]);
    k.decide(
        &t1,
        NewDecision {
            scope: c1.id.clone(),
            question: "q".into(),
            choice: "c".into(),
            rationale: "r".into(),
            cost_if_wrong: "x".into(),
            door: Door::OneWay,
        },
        WriteOpts::default(),
    )
    .unwrap();
    let m = k
        .message_from_session(
            &t1,
            NewMessage {
                to: c1.id.clone(),
                kind: MessageKind::Fyi,
                body: "自言自语".into(),
                taint: Taint::Trusted,
            },
            WriteOpts::default(),
        )
        .unwrap();
    k.consume_messages(&t1, &[m.id]).unwrap();
    k.release(&t1, cp("完成")).unwrap();
    let (_, _t2) = join(&k, &c2.id);
    clock.advance(TTL + 1);
    k.tick().unwrap();
    let (_, _t3) = join(&k, &c2.id);
    k.close_goal(&Actor::Principal, &g.id).unwrap();

    let before = k.projection_snapshot();
    assert!(before.len() > 15);
    k.rebuild_projections().unwrap();
    assert_eq!(k.projection_snapshot(), before);
    // 重放后继续发号不冲突
    let g2 = goal(&k);
    assert_eq!(g2.id, "G-2");
}

// ------------------------------------------------------------------ 多进程

#[test]
fn two_kernels_share_one_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("realm").join("ledger.db");
    let clock = FakeClock::new();
    let k1 = Kernel::open(&path, config(), clock.clone()).unwrap();
    let k2 = Kernel::open(&path, config(), clock.clone()).unwrap();

    let g = goal(&k1);
    assert_eq!(k2.goal(&g.id).unwrap(), g);
    let c = commit(&k2, &g.id, &[]);
    let (s, t) = join(&k1, &c.id);
    assert_eq!(
        code(join_as(&k2, Seat::Operator, &c.id)),
        ErrorCode::LeaseHeld
    );
    // 一个进程签的令牌，另一个进程认
    assert_eq!(k2.authenticate(&t).unwrap().id, s.id);
    k2.checkpoint(&t, cp("从另一个进程写"), WriteOpts::default())
        .unwrap();
    assert_eq!(
        k1.checkpoints(&c.id, 1).unwrap()[0].next_action,
        "从另一个进程写"
    );

    // 并发写：ID 不冲突，哈希链完整
    let k1 = Arc::new(k1);
    let k2 = Arc::new(k2);
    let handles: Vec<_> = [k1.clone(), k2.clone()]
        .into_iter()
        .map(|k| {
            std::thread::spawn(move || {
                (0..20)
                    .map(|i| {
                        k.create_goal(
                            &Actor::Principal,
                            new_goal(&format!("并发{i}")),
                            WriteOpts::default(),
                        )
                        .unwrap()
                        .id
                    })
                    .collect::<Vec<_>>()
            })
        })
        .collect();
    let mut ids: Vec<Id> = handles
        .into_iter()
        .flat_map(|h| h.join().unwrap())
        .collect();
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), 40);
    assert_eq!(k1.goals().unwrap().len(), 41);
    assert_eq!(k1.verify_chain().unwrap(), k2.verify_chain().unwrap());
    assert_eq!(k1.projection_snapshot(), k2.projection_snapshot());

    // 重新打开仍然一致
    drop(k1);
    let k3 = Kernel::open(&path, config(), clock).unwrap();
    assert_eq!(k3.goals().unwrap().len(), 41);
    assert!(k3.verify_chain().unwrap() > 40);
}

#[test]
fn send_message_rejects_session_actor() {
    let (k, _) = setup();
    let c = commit(&k, &goal(&k).id, &[]);
    let (s, t) = join(&k, &c.id);
    let actor = Actor::Session {
        id: s.id,
        seat: s.seat,
        runner: s.runner,
        model: s.model,
    };
    let msg = |body: &str| NewMessage {
        to: c.id.clone(),
        kind: MessageKind::Fyi,
        body: body.into(),
        taint: Taint::Trusted,
    };
    assert_eq!(
        code(k.send_message(&actor, msg("冒充"), WriteOpts::default())),
        ErrorCode::InvalidInput
    );
    assert!(k.pending_messages(&c.id).unwrap().is_empty());
    k.message_from_session(&t, msg("带令牌"), WriteOpts::default())
        .unwrap();
}

#[test]
fn decide_only_in_own_scope_or_below() {
    let (k, _) = setup();
    let root = goal(&k);
    let mut child_input = new_goal("子目标");
    child_input.parent = Some(root.id.clone());
    let child = k
        .create_goal(&Actor::Principal, child_input, WriteOpts::default())
        .unwrap();
    let a = commit(&k, &child.id, &[]);
    let b = commit(&k, &child.id, &[]);
    let decide = |t: &SessionToken, scope: &str| {
        k.decide(
            t,
            NewDecision {
                scope: scope.into(),
                question: "问".into(),
                choice: "答".into(),
                rationale: "因".into(),
                cost_if_wrong: "小".into(),
                door: Door::TwoWay,
            },
            WriteOpts::default(),
        )
    };
    let (_, ta) = join(&k, &a.id);
    // 自己的范围（显式或默认）可以；兄弟承诺、上级目标不行
    decide(&ta, &a.id).unwrap();
    decide(&ta, "").unwrap();
    assert_eq!(code(decide(&ta, &b.id)), ErrorCode::InvalidInput);
    assert_eq!(code(decide(&ta, &child.id)), ErrorCode::InvalidInput);
    assert_eq!(code(decide(&ta, "C-404")), ErrorCode::NotFound);
    // 目标范围的会话可以在其下属承诺上写决定
    let (_, tg) = join_as(&k, Seat::Steward, &child.id).unwrap();
    decide(&tg, &b.id).unwrap();
    assert_eq!(code(decide(&tg, &root.id)), ErrorCode::InvalidInput);
}

#[test]
fn gate_rule4_hint_quotes_compound_check_verbatim() {
    let (k, _) = setup();
    let g = goal(&k);
    let check = "cargo fmt --all --check && echo 'ok' | cat";
    let c = commit(&k, &g.id, &[check]);
    let (_, t) = join(&k, &c.id);
    let claim = claim_with(&k, &t, &c.id, SHA, &[]);
    assert_fails(&k, &c, &claim, "规则4");
    assert!(
        claim.gate.failures[0]
            .contains(r"`cadre run -- 'cargo fmt --all --check && echo '\''ok'\'' | cat'`"),
        "{:?}",
        claim.gate.failures
    );
    // 判定不放松：加引号的命令（凭证里多一层引号）不算满足检查。
    let quoted = rec(&k, &t, &format!("'{check}'"), 0);
    let claim = claim_with(&k, &t, &c.id, SHA, &[&quoted]);
    assert_fails(&k, &c, &claim, "规则4");
    let exact = rec(&k, &t, check, 0);
    let claim = claim_with(&k, &t, &c.id, SHA, &[&exact]);
    assert!(claim.gate.passed, "{:?}", claim.gate.failures);
}

// ------------------------------------------------------------------ VER-7 / VER-8 / 数值判定

const BASE: &str = "base000";

fn commit_specs(k: &Kernel, goal: &str, specs: &[&str]) -> Commitment {
    let mut nc = new_commit(goal, &[]);
    nc.acceptance.checks = specs.iter().map(|s| Check::parse(s).unwrap()).collect();
    k.open_commitment_by(&Actor::Principal, nc, WriteOpts::default())
        .unwrap()
}

fn rec_with(k: &Kernel, t: &SessionToken, r: NewReceipt) -> Id {
    k.record_executed(t, r, WriteOpts::default()).unwrap().id
}

fn claim_base(k: &Kernel, t: &SessionToken, c: &str, base: Option<&str>, rs: &[&Id]) -> Claim {
    k.claim(
        t,
        NewClaim {
            commitment: c.into(),
            sha: SHA.into(),
            base: base.map(Into::into),
            receipts: rs.iter().map(|r| (*r).clone()).collect(),
            notes: String::new(),
        },
        WriteOpts::default(),
    )
    .unwrap()
}

#[test]
fn json_verdict_passes_only_when_comparison_holds() {
    let (k, _) = setup();
    let g = goal(&k);
    let c = commit_specs(&k, &g.id, &["[json $.coverage >= 80] ./cov.sh"]);
    let (_, t) = join(&k, &c.id);

    let mut low = receipt("./cov.sh", Some(SHA), 0, false);
    low.stdout_json = Some(serde_json::json!({"coverage": 72.5}));
    let r_low = rec_with(&k, &t, low);
    let cl = claim_base(&k, &t, &c.id, None, &[&r_low]);
    assert!(!cl.gate.passed);
    assert!(
        cl.gate.failures[0].contains("72.5"),
        "{:?}",
        cl.gate.failures
    );

    let r_text = rec(&k, &t, "./cov.sh", 0); // 退出码 0 但没有 JSON
    let cl = claim_base(&k, &t, &c.id, None, &[&r_text]);
    assert!(!cl.gate.passed);
    assert!(cl.gate.failures[0].contains("不是 JSON"));

    let mut hi = receipt("./cov.sh", Some(SHA), 0, false);
    hi.stdout_json = Some(serde_json::json!({"coverage": 85}));
    let r_hi = rec_with(&k, &t, hi);
    let cl = claim_base(&k, &t, &c.id, None, &[&r_low, &r_hi]);
    assert!(cl.gate.passed, "{:?}", cl.gate.failures);
}

/// 脚本化的受信执行器：`run` 返回预设结果；项目 `/proj` 里只有 BASE → SHA 这条祖先关系。
#[derive(Default)]
struct FakeExec {
    next: std::sync::Mutex<Option<ExecOutcome>>,
}

impl Executor for FakeExec {
    fn run(&self, _cmd: &str, _cwd: &Path, _io: ExecIo) -> Result<ExecOutcome> {
        Ok(self.next.lock().unwrap().take().expect("没有预设执行结果"))
    }
    fn is_ancestor(
        &self,
        repo: &Path,
        base: &str,
        head: &str,
    ) -> std::result::Result<bool, String> {
        if repo != Path::new(PROJ) {
            return Err(format!("{} 不是项目仓库", repo.display()));
        }
        let known = [BASE, SHA, OTHER_REPO_SHA_IN_PROJ];
        for c in [base, head] {
            if !known.contains(&c) {
                return Err(format!("提交 {c} 不在项目仓库里"));
            }
        }
        Ok((base, head) == (BASE, SHA) || base == head)
    }
}

const PROJ: &str = "/proj";
/// 项目仓库里存在、但不是 SHA 祖先的提交（例如另一条分支）。
const OTHER_REPO_SHA_IN_PROJ: &str = "side999";

fn setup_exec() -> (Kernel, Arc<FakeExec>) {
    let exec = Arc::new(FakeExec::default());
    let k = Kernel::in_memory(config(), FakeClock::new())
        .unwrap()
        .with_executor(exec.clone());
    (k, exec)
}

fn goal_in_proj(k: &Kernel) -> Goal {
    let mut ng = new_goal("目标");
    ng.project = Some(PROJ.into());
    k.create_goal(&Actor::Principal, ng, WriteOpts::default())
        .unwrap()
}

#[test]
fn fails_on_base_requires_red_on_base_and_green_on_head() {
    let (k, _) = setup_exec();
    let g = goal_in_proj(&k);
    let c = commit_specs(&k, &g.id, &["[fails_on_base] cargo test -p x"]);
    let (_, t) = join(&k, &c.id);
    let green = rec(&k, &t, "cargo test -p x", 0);

    // 没给基线
    let cl = claim_base(&k, &t, &c.id, None, &[&green]);
    assert!(!cl.gate.passed);
    assert!(cl.gate.failures.iter().any(|f| f.contains("规则6")));

    // 基线上也通过：测试恒真
    let mut base_green = receipt("cargo test -p x", Some(BASE), 0, true);
    base_green.dirty = true; // 基线上叠加了新测试，允许 dirty
    let bg = rec_with(&k, &t, base_green);
    let cl = claim_base(&k, &t, &c.id, Some(BASE), &[&green, &bg]);
    assert!(!cl.gate.passed);
    assert!(
        cl.gate.failures.iter().any(|f| f.contains("恒真")),
        "{:?}",
        cl.gate.failures
    );

    // 基线与声明相同
    let cl = claim_base(&k, &t, &c.id, Some(SHA), &[&green]);
    assert!(!cl.gate.passed);

    // 先红后绿
    let br = rec_with(&k, &t, receipt("cargo test -p x", Some(BASE), 101, true));
    let cl = claim_base(&k, &t, &c.id, Some(BASE), &[&green, &br]);
    assert!(cl.gate.passed, "{:?}", cl.gate.failures);
    assert_eq!(cl.base.as_deref(), Some(BASE));
    assert_eq!(
        k.claims_of(&c.id).unwrap().last().unwrap().base.as_deref(),
        Some(BASE)
    );
}

#[test]
fn reported_evidence_is_kept_but_cannot_satisfy_checks() {
    let (k, _) = setup();
    let g = goal(&k);
    let c = commit_specs(&k, &g.id, &["./query.sh"]);
    let (_, t) = join(&k, &c.id);
    let mut ev = receipt("./query.sh", Some(SHA), 0, false);
    ev.evidence = Some(Evidence {
        source: "metrics".into(),
        window: Some("2026-12-01..2026-12-17".into()),
        reported: true,
    });
    let e = k
        .record_receipt(&t, ev.clone(), WriteOpts::default())
        .unwrap()
        .id;
    let got = k.receipts_of(&c.id).unwrap();
    assert_eq!(got[0].evidence.as_ref().unwrap().source, "metrics");
    let cl = claim_base(&k, &t, &c.id, None, &[&e]);
    assert!(!cl.gate.passed);

    // cadre 亲自执行的证据凭证可以满足检查
    let e2 = k
        .record_executed(&t, ev.clone(), WriteOpts::default())
        .unwrap()
        .id;
    assert!(claim_base(&k, &t, &c.id, None, &[&e2]).gate.passed);

    // 缺数据源被拒
    ev.evidence.as_mut().unwrap().source = " ".into();
    assert_eq!(
        code(k.record_receipt(&t, ev, WriteOpts::default())),
        ErrorCode::InvalidInput
    );
}

#[test]
fn old_ledger_payloads_without_new_fields_still_parse() {
    let r: Receipt = serde_json::from_value(serde_json::json!({
        "id": "R-1", "session": "S-1", "scope": "C-1", "cmd": "t", "cwd": "/",
        "sha": "a", "dirty": false, "exit_code": 0, "output_hash": "h",
        "output_tail": "", "started_at": 0, "ended_at": 1
    }))
    .unwrap();
    assert!(r.evidence.is_none() && r.stdout_json.is_none());
    let ck: Check =
        serde_json::from_value(serde_json::json!({"run": "t", "expect": "exit0"})).unwrap();
    assert!(!ck.fails_on_base);
    let cl: NewClaim = serde_json::from_value(serde_json::json!({
        "commitment": "C-1", "sha": "a", "receipts": [], "notes": ""
    }))
    .unwrap();
    assert!(cl.base.is_none());
    // 新字段为空时不写出，旧读者看到的 JSON 不变
    let v = serde_json::to_value(&ck).unwrap();
    assert!(v.get("fails_on_base").is_none());
}

// ------------------------------------------------------------------ 审计 001 回归

// 第 10 项：反证基线必须是同一项目里声明 sha 的祖先。修复前这几种都能过闸。
#[test]
fn audit10_base_must_be_ancestor_in_project() {
    let (k, _) = setup_exec();
    let g = goal_in_proj(&k);
    let c = commit_specs(&k, &g.id, &["[fails_on_base] test -f ok.txt"]);
    let (_, t) = join(&k, &c.id);
    let green = rec(&k, &t, "test -f ok.txt", 0);
    // 另一个仓库里跑失败，拿那边的 HEAD 当基线
    for bogus in ["elsewhere1", OTHER_REPO_SHA_IN_PROJ] {
        let red = rec_with(&k, &t, receipt("test -f ok.txt", Some(bogus), 1, false));
        let cl = claim_base(&k, &t, &c.id, Some(bogus), &[&green, &red]);
        assert!(!cl.gate.passed, "基线 {bogus} 不该被接受");
        assert!(
            cl.gate.failures.iter().any(|f| f.contains("规则6")),
            "{:?}",
            cl.gate.failures
        );
    }
    // 目标没有登记项目：无法核对，拒绝
    let g2 = goal(&k);
    let c2 = commit_specs(&k, &g2.id, &["[fails_on_base] test -f ok.txt"]);
    let (_, t2) = join(&k, &c2.id);
    let green2 = rec(&k, &t2, "test -f ok.txt", 0);
    let red2 = rec_with(&k, &t2, receipt("test -f ok.txt", Some(BASE), 1, true));
    let cl = claim_base(&k, &t2, &c2.id, Some(BASE), &[&green2, &red2]);
    assert!(!cl.gate.passed);
    assert!(cl.gate.failures.iter().any(|f| f.contains("没有登记项目")));
}

// 第 10 项：--base 只豁免匹配反证检查的凭证；普通检查不能借 --base 跳过脏凭证校验。
#[test]
fn audit10_base_does_not_exempt_unrelated_receipts() {
    let (k, _) = setup_exec();
    let g = goal_in_proj(&k);
    let c = commit_specs(&k, &g.id, &["cargo test"]);
    let (_, t) = join(&k, &c.id);
    let green = rec(&k, &t, "cargo test", 0);
    let stale = rec_with(&k, &t, receipt("rm -rf x", Some(BASE), 0, true));
    let cl = claim_base(&k, &t, &c.id, None, &[&green, &stale]);
    assert!(!cl.gate.passed);
    let cl = claim_base(&k, &t, &c.id, Some(BASE), &[&green, &stale]);
    assert!(!cl.gate.passed, "补 --base 不该让脏的无关凭证过闸");
    assert!(cl.gate.failures.iter().any(|f| f.contains("规则3")));

    // 有反证检查时，命令不一致的基线凭证也不豁免
    let c = commit_specs(&k, &g.id, &["[fails_on_base] cargo test -p x"]);
    let (_, t) = join(&k, &c.id);
    let green = rec(&k, &t, "cargo test -p x", 0);
    let red = rec_with(&k, &t, receipt("cargo test -p x", Some(BASE), 1, true));
    let other = rec_with(&k, &t, receipt("echo hi", Some(BASE), 0, true));
    let cl = claim_base(&k, &t, &c.id, Some(BASE), &[&green, &red, &other]);
    assert!(!cl.gate.passed);
    let cl = claim_base(&k, &t, &c.id, Some(BASE), &[&green, &red]);
    assert!(cl.gate.passed, "{:?}", cl.gate.failures);
}

// 第 11 项：Rust API 直接构造的凭证不能冒充执行证明。修复前这张凭证能过闸。
#[test]
fn audit11_reported_receipts_cannot_satisfy_checks() {
    let (k, exec) = setup_exec();
    let g = goal(&k);
    let c = commit_specs(&k, &g.id, &["false"]);
    let (_, t) = join(&k, &c.id);
    // 冒充：命令 false，自填退出码 0；也试着把证据标成"亲自执行"
    let forged = k
        .record_receipt(
            &t,
            receipt("false", Some(SHA), 0, false),
            WriteOpts::default(),
        )
        .unwrap();
    assert!(!forged.executed);
    let mut ev = receipt("false", Some(SHA), 0, false);
    ev.evidence = Some(Evidence {
        source: "src".into(),
        window: None,
        reported: false,
    });
    let forged_ev = k.record_receipt(&t, ev, WriteOpts::default()).unwrap();
    assert!(forged_ev.evidence.as_ref().unwrap().reported);
    for r in [&forged.id, &forged_ev.id] {
        let cl = claim_base(&k, &t, &c.id, None, &[r]);
        assert!(!cl.gate.passed, "上报凭证 {r} 不该过闸");
    }
    let cl = claim_base(&k, &t, &c.id, None, &[&forged.id]);
    assert!(
        cl.gate.failures.iter().any(|f| f.contains("执行来源")),
        "{:?}",
        cl.gate.failures
    );

    // 没有检查的承诺（规则 5）也不收上报凭证
    let c5 = commit_specs(&k, &g.id, &[]);
    let (_, t5) = join(&k, &c5.id);
    let f5 = k
        .record_receipt(&t5, receipt("x", Some(SHA), 0, false), WriteOpts::default())
        .unwrap();
    assert!(!claim_base(&k, &t5, &c5.id, None, &[&f5.id]).gate.passed);

    // 受信执行路径：执行器给出的结果才算执行证明
    *exec.next.lock().unwrap() = Some(ExecOutcome {
        sha: Some(SHA.into()),
        dirty: false,
        exit_code: 0,
        output_hash: "h".into(),
        output_tail: String::new(),
        stdout_json: None,
    });
    let r = k
        .execute(
            &t,
            ExecRequest {
                cmd: "false".into(),
                cwd: "/tmp".into(),
                evidence: None,
            },
            ExecIo::discard(),
            WriteOpts::default(),
        )
        .unwrap();
    assert!(r.executed);
    assert!(claim_base(&k, &t, &c.id, None, &[&r.id]).gate.passed);
}

// 第 11 项：真实执行器记下的是命令真实的退出码和输出。
#[test]
fn audit11_process_executor_records_real_result() {
    let (k, _) = setup();
    let g = goal(&k);
    let c = commit_specs(&k, &g.id, &["false"]);
    let (_, t) = join(&k, &c.id);
    let dir = tempfile::tempdir().unwrap();
    let req = |cmd: &str| ExecRequest {
        cmd: cmd.into(),
        cwd: dir.path().into(),
        evidence: None,
    };
    let r = k
        .execute(&t, req("false"), ExecIo::discard(), WriteOpts::default())
        .unwrap();
    assert!(r.executed);
    assert_ne!(r.exit_code, 0);
    let r = k
        .execute(&t, req("echo 90"), ExecIo::discard(), WriteOpts::default())
        .unwrap();
    // 低项：根标量也是 JSON
    assert_eq!(r.stdout_json, Some(serde_json::json!(90)));
    let r = k
        .execute(
            &t,
            req("echo null"),
            ExecIo::discard(),
            WriteOpts::default(),
        )
        .unwrap();
    assert_eq!(r.stdout_json, Some(serde_json::Value::Null));
    // 不在 git 仓库里：没有 sha
    assert!(r.sha.is_none());
}

// 低项：JSON null 与"没有采集"在账本里可区分，重读后不变。
#[test]
fn audit_low_null_stdout_survives_roundtrip() {
    let (k, _) = setup();
    let g = goal(&k);
    let c = commit_specs(&k, &g.id, &["[json $ == null] t"]);
    let (_, t) = join(&k, &c.id);
    let mut r = receipt("t", Some(SHA), 0, false);
    r.stdout_json = Some(serde_json::Value::Null);
    let id = rec_with(&k, &t, r);
    let got = k.receipts_of(&c.id).unwrap();
    assert_eq!(got[0].stdout_json, Some(serde_json::Value::Null));
    assert!(claim_base(&k, &t, &c.id, None, &[&id]).gate.passed);
    k.rebuild_projections().unwrap();
    assert_eq!(
        k.receipts_of(&c.id).unwrap()[0].stdout_json,
        Some(serde_json::Value::Null)
    );
    k.verify_chain().unwrap();
}

// 第 10 项：真实 git 仓库里的祖先核对。
#[test]
fn audit10_process_executor_checks_ancestry() {
    let dir = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    let git = |d: &Path, args: &[&str]| -> String {
        let o = std::process::Command::new("git")
            .arg("-C")
            .arg(d)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
            .args(args)
            .output()
            .unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        String::from_utf8_lossy(&o.stdout).trim().to_string()
    };
    for (d, m) in [(dir.path(), "a"), (other.path(), "foreign")] {
        git(d, &["init", "-q"]);
        git(d, &["commit", "-q", "--allow-empty", "-m", m]);
    }
    let a = git(dir.path(), &["rev-parse", "HEAD"]);
    git(dir.path(), &["commit", "-q", "--allow-empty", "-m", "b"]);
    let b = git(dir.path(), &["rev-parse", "HEAD"]);
    let foreign = git(other.path(), &["rev-parse", "HEAD"]);
    let ex = ProcessExecutor;
    assert_eq!(ex.is_ancestor(dir.path(), &a, &b), Ok(true));
    assert_eq!(ex.is_ancestor(dir.path(), &b, &a), Ok(false));
    assert!(ex.is_ancestor(dir.path(), &foreign, &b).is_err());
    assert!(ex.is_ancestor(dir.path(), "--help", &b).is_err());
}

// 审计 002 N3：调用方环境里的 GIT_DIR 指向别的仓库时，祖先核对仍以项目仓库为准。
// 改环境变量会影响同进程里并行的测试，所以在子进程里重跑本测试来做核对。
#[test]
fn audit_n3_git_env_does_not_redirect_ancestry() {
    const CHILD: &str = "CADRE_TEST_N3_CHILD";
    if let Ok(args) = std::env::var(CHILD) {
        let [dir, a, b, foreign, foreign_child]: [&str; 5] =
            args.split('\n').collect::<Vec<_>>().try_into().unwrap();
        let ex = ProcessExecutor;
        let dir = Path::new(dir);
        assert_eq!(ex.is_ancestor(dir, a, b), Ok(true));
        assert!(
            ex.is_ancestor(dir, foreign, foreign_child).is_err(),
            "反证基线按 GIT_DIR 指向的仓库核对了"
        );
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    let git = |d: &Path, args: &[&str]| -> String {
        let o = std::process::Command::new("git")
            .arg("-C")
            .arg(d)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
            .args(args)
            .output()
            .unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        String::from_utf8_lossy(&o.stdout).trim().to_string()
    };
    let mut shas = vec![];
    for (d, m) in [(dir.path(), "project"), (other.path(), "foreign")] {
        git(d, &["init", "-q"]);
        git(d, &["commit", "-q", "--allow-empty", "-m", m]);
        shas.push(git(d, &["rev-parse", "HEAD"]));
        git(d, &["commit", "-q", "--allow-empty", "-m", "2"]);
        shas.push(git(d, &["rev-parse", "HEAD"]));
    }
    let payload = format!("{}\n{}", dir.path().display(), shas.join("\n"));
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "tests::audit_n3_git_env_does_not_redirect_ancestry",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(CHILD, payload)
        .env("GIT_DIR", other.path().join(".git"))
        .env("GIT_WORK_TREE", other.path())
        .output()
        .unwrap();
    let text =
        String::from_utf8_lossy(&out.stdout).to_string() + &String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{text}");
    assert!(text.contains("1 passed"), "子进程没有跑到本测试：{text}");
}

// ------------------------------------------------- 审计 002 N1、N2：副作用目标的类型与负责人重新核验

const PLUGIN: &str = "plat";

fn plat_trust(attests: bool, principals: &[&str]) -> PluginTrust {
    PluginTrust {
        plugin: PLUGIN.into(),
        principals: principals.iter().map(|p| p.to_string()).collect(),
        attests_principal: attests,
    }
}

fn watch(id: &str, kind: ExternalKind, r: &str, account: &str) -> WatchEvent {
    WatchEvent {
        id: id.into(),
        kind,
        external_ref: r.into(),
        change: None,
        head_sha: None,
        actor: ExternalActor {
            account: account.into(),
        },
        body: None,
        data: serde_json::Value::Null,
        occurred_at: None,
    }
}

fn observe(k: &Kernel, trust: &PluginTrust, stream: &str, evs: Vec<WatchEvent>) {
    let cursor = k.watch_cursor(&trust.plugin).unwrap();
    k.record_observations(
        trust,
        stream,
        cursor.as_deref(),
        PollResult {
            events: evs,
            cursor: None,
        },
    )
    .unwrap();
}

fn ask_effect(k: &Kernel, scope: &str, kind: EffectKind, target: &str) -> EffectState {
    k.request_effect(
        &Actor::Kernel {
            component: "test".into(),
        },
        scope,
        EffectRequest {
            kind,
            plugin: PLUGIN.into(),
            target: Some(target.into()),
            params: serde_json::json!({}),
        },
    )
    .unwrap()
}

/// 修复前的版本落账的"自报负责人"事件：可信、by_principal = true，没有 attested 字段。
fn legacy_principal_event(k: &Kernel, stream: &str, kind: ExternalKind, r: &str) {
    let ev = watch("legacy-1", kind, r, "owner");
    let mut payload = serde_json::to_value(ObservedEvent {
        source: PLUGIN.into(),
        event: ev,
        by_principal: true,
        attested: false,
        observed_at: 1,
    })
    .unwrap();
    payload.as_object_mut().unwrap().remove("attested");
    k.write(|cx| {
        cx.emit(
            store::Draft::new(
                stream,
                kinds::EXTERNAL_OBSERVED,
                &Actor::Watcher {
                    plugin: PLUGIN.into(),
                },
                payload,
            )
            .taint(Taint::Trusted),
        )
    })
    .unwrap();
}

#[test]
fn n1_change_effect_on_issue_target_is_denied() {
    // 审计 002 N1：负责人在范围内开的议题，用 change.comment 去评论就绕过了 issue.comment 的审批。
    let (k, _) = setup();
    let g = goal(&k);
    let trust = plat_trust(true, &["owner"]);
    let issue = "plat://issues/3";
    observe(
        &k,
        &trust,
        &g.id,
        vec![watch("i1", ExternalKind::IssueOpened, issue, "owner")],
    );
    let st = ask_effect(&k, &g.id, EffectKind::ChangeComment, issue);
    assert_ne!(st.status, EffectStatus::Approved, "{st:?}");
    assert_eq!(st.status, EffectStatus::Denied);
    assert_eq!(st.record.gate_source, "target-kind-mismatch");
    let st = ask_effect(&k, &g.id, EffectKind::ChangeLabel, issue);
    assert_eq!(st.status, EffectStatus::Denied);
    // 同一个议题用 issue.comment：照常进待拍板。
    let st = ask_effect(&k, &g.id, EffectKind::IssueComment, issue);
    assert_eq!(st.status, EffectStatus::AwaitingPrincipal);
    assert_eq!(st.record.gate_source, "default-table");
}

#[test]
fn n1_issue_effect_on_change_target_is_denied() {
    // 反方向：cadre 开出的变更请求，不能当议题评论。
    let (k, _) = setup();
    let g = goal(&k);
    let open = k
        .request_effect(
            &Actor::Principal,
            &g.id,
            EffectRequest {
                kind: EffectKind::ChangeOpen,
                plugin: PLUGIN.into(),
                target: None,
                params: serde_json::json!({}),
            },
        )
        .unwrap();
    k.record_effect_executed(
        &open.record.id,
        EffectOutcome {
            external_ref: Some("plat://changes/8".into()),
            change: None,
            detail: serde_json::Value::Null,
        },
    )
    .unwrap();
    let st = ask_effect(&k, &g.id, EffectKind::IssueComment, "plat://changes/8");
    assert_eq!(st.status, EffectStatus::Denied);
    assert_eq!(st.record.gate_source, "target-kind-mismatch");
    let st = ask_effect(&k, &g.id, EffectKind::ChangeComment, "plat://changes/8");
    assert_eq!(st.status, EffectStatus::Approved);
    assert_eq!(st.record.gate_source, "default-table");
}

#[test]
fn n2_legacy_self_reported_principal_event_grants_nothing() {
    // 审计 002 N2：修复前落账的自报负责人事件，新版本重放后照样让目标"登记过"。
    let (k, _) = setup();
    let g = goal(&k);
    k.set_plugin_trust(plat_trust(true, &["owner"]));
    legacy_principal_event(&k, &g.id, ExternalKind::ChangeOpened, "plat://changes/7");
    let st = ask_effect(&k, &g.id, EffectKind::ChangeComment, "plat://changes/7");
    assert_eq!(st.status, EffectStatus::AwaitingPrincipal, "{st:?}");
    assert_eq!(st.record.gate_source, "ownership-unknown");
}

#[test]
fn n2_principal_event_is_rechecked_against_current_config() {
    let (k, _) = setup();
    let g = goal(&k);
    let r = "plat://changes/7";
    observe(
        &k,
        &plat_trust(true, &["owner"]),
        &g.id,
        vec![watch("c1", ExternalKind::ChangeOpened, r, "owner")],
    );
    // 落账时的配置下：登记过，按默认门级。
    let st = ask_effect(&k, &g.id, EffectKind::ChangeLabel, r);
    assert_eq!(st.status, EffectStatus::Approved);
    // 插件不再是可证明账号：不算。
    k.set_plugin_trust(plat_trust(false, &["owner"]));
    let st = ask_effect(&k, &g.id, EffectKind::ChangeLabel, r);
    assert_eq!(st.record.gate_source, "ownership-unknown");
    // 账号不再是负责人：不算。
    k.set_plugin_trust(plat_trust(true, &["someone-else"]));
    let st = ask_effect(&k, &g.id, EffectKind::ChangeLabel, r);
    assert_eq!(st.record.gate_source, "ownership-unknown");
    // 恢复配置：重新成立。
    k.set_plugin_trust(plat_trust(true, &["owner"]));
    let st = ask_effect(&k, &g.id, EffectKind::ChangeLabel, r);
    assert_eq!(st.status, EffectStatus::Approved);
}

#[test]
fn n2_unregistered_plugin_principal_events_are_untrusted() {
    // 新内核没登记任何插件配置时（例如别的进程打开账本），历史负责人事件一律不可信。
    let (k, _) = setup();
    let g = goal(&k);
    let r = "plat://changes/7";
    observe(
        &k,
        &plat_trust(true, &["owner"]),
        &g.id,
        vec![watch("c1", ExternalKind::ChangeOpened, r, "owner")],
    );
    // 内存账本没法换一个内核重开，直接清空登记模拟。
    k.trust.lock().unwrap().clear();
    let st = ask_effect(&k, &g.id, EffectKind::ChangeLabel, r);
    assert_eq!(st.record.gate_source, "ownership-unknown");
}

#[test]
fn h1_auto_approval_is_rechecked_against_current_config() {
    // 审计 003 H1：自动放行的依据在执行前按当前配置重新核验。
    let (k, _) = setup();
    let g = goal(&k);
    let r = "plat://changes/7";
    observe(
        &k,
        &plat_trust(true, &["owner"]),
        &g.id,
        vec![watch("c1", ExternalKind::ChangeOpened, r, "owner")],
    );
    let st = ask_effect(&k, &g.id, EffectKind::ChangeLabel, r);
    assert_eq!(st.status, EffectStatus::Approved);
    assert_eq!(st.authority, Some(EffectAuthority::Auto));
    // 依据仍成立：原样放行，不落新事件。
    let before = k.events(Some(&g.id), None, 10_000).unwrap().len();
    let ok = k.authorize_effect(&st.record.id).unwrap();
    assert_eq!(ok.status, EffectStatus::Approved);
    assert_eq!(k.events(Some(&g.id), None, 10_000).unwrap().len(), before);
    // 插件不再是可证明账号：转待拍板，原申请不改写。
    k.set_plugin_trust(plat_trust(false, &["owner"]));
    let re = k.authorize_effect(&st.record.id).unwrap();
    assert_eq!(re.status, EffectStatus::AwaitingPrincipal);
    assert_eq!(re.record.gate_source, "recheck:ownership-unknown");
    assert_eq!(k.effect(&st.record.id).unwrap(), re);
    assert!(
        k.record_effect_executed(
            &st.record.id,
            EffectOutcome {
                external_ref: None,
                change: None,
                detail: serde_json::Value::Null,
            },
        )
        .is_err()
    );
    // 负责人批准后：只看批准，不再因归属不明拦下。
    k.approve_effect(&st.record.id, None).unwrap();
    let ok = k.authorize_effect(&st.record.id).unwrap();
    assert_eq!(ok.status, EffectStatus::Approved);
    assert_eq!(ok.authority, Some(EffectAuthority::Principal));
    k.verify_chain().unwrap();
    k.rebuild_projections().unwrap();
}

#[test]
fn h1_recheck_denies_when_target_kind_now_mismatches() {
    // 申请之后账本里才知道目标是议题：自动放行的 change.comment 执行前被拒。
    let (k, _) = setup();
    let g = goal(&k);
    let trust = plat_trust(true, &["owner"]);
    let r = "plat://things/9";
    observe(
        &k,
        &trust,
        &g.id,
        vec![watch("c1", ExternalKind::ChangeOpened, r, "owner")],
    );
    let st = ask_effect(&k, &g.id, EffectKind::ChangeComment, r);
    assert_eq!(st.status, EffectStatus::Approved);
    observe(
        &k,
        &trust,
        &g.id,
        vec![watch("i1", ExternalKind::IssueOpened, r, "owner")],
    );
    let re = k.authorize_effect(&st.record.id).unwrap();
    assert_eq!(re.status, EffectStatus::Denied);
    assert_eq!(re.record.gate_source, "recheck:target-kind-mismatch");
    assert!(k.awaiting_effects().unwrap().is_empty());
}

#[test]
fn chief_cannot_join_commitment_or_claim_directly() {
    let (k, _) = setup();
    let g = goal(&k);
    // Chief 可以在目标层加入、拆承诺、发消息、写决定，用于全局统筹与派工。
    let (_, chief) = join_as(&k, Seat::Chief, &g.id).unwrap();
    let c = k
        .open_commitment(
            &chief,
            new_commit(&g.id, &["cargo test"]),
            WriteOpts::default(),
        )
        .unwrap();

    // Chief 不能直接认领单个承诺，也不能替承诺直接提交完成声明（ADR-016）。
    assert_eq!(
        code(join_as(&k, Seat::Chief, &c.id)),
        ErrorCode::InvalidInput
    );
    assert_eq!(
        code(k.claim(
            &chief,
            NewClaim {
                commitment: c.id.clone(),
                sha: SHA.into(),
                base: None,
                receipts: vec![],
                notes: "chief 代交".into(),
            },
            WriteOpts::default(),
        )),
        ErrorCode::InvalidInput
    );

    // 单个承诺交给独立 Operator 正常跑凭证并过闸门。
    let (_, op) = join_as(&k, Seat::Operator, &c.id).unwrap();
    let r = rec(&k, &op, "cargo test", 0);
    let claimed = claim_with(&k, &op, &c.id, SHA, &[&r]);
    assert!(claimed.gate.passed, "{:?}", claimed.gate.failures);
}
