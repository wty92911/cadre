use super::*;
use crate::tests::Project;
use cadre_types::{GoalMode, NewCheckpoint, NewCommitment, NewGoal, Risk};

#[test]
fn grace_is_inclusive() {
    let max = Duration::from_secs(60);
    let grace = Duration::from_secs(10);
    assert!(!overdue(max, max, grace));
    assert!(!overdue(max + grace, max, grace));
    assert!(overdue(max + grace + Duration::from_nanos(1), max, grace));
}

#[test]
fn operator_prompt_includes_packet_and_handoff_order() {
    let text = prompt("# 交接包\n内容", Duration::from_secs(45 * 60));
    assert!(text.starts_with("# 交接包\n内容\n\n## 使用说明"));
    for fragment in [
        "CADRE_SESSION_TOKEN",
        "CADRE_DB",
        "PATH",
        "cadre brief",
        "cadre checkpoint",
        "cadre run --",
        "cadre claim",
        "cadre release",
        "cadre commit new",
        "cadre decide",
        "cadre message",
        "你有 45 分钟",
        "先推送分支，再 `cadre claim`，再 `cadre release`",
    ] {
        assert!(text.contains(fragment), "缺少 {fragment}");
    }
}

#[test]
fn shift_deadline_is_start_plus_shift_max() {
    let max = Duration::from_secs(30 * 60);
    assert_eq!(shift_deadline(1_000, max), 1_000 + 1_800_000);
    assert_eq!(shift_deadline(Timestamp::MAX, max), Timestamp::MAX);
}

#[test]
fn dispatch_passes_shift_deadline_to_session() -> Result<()> {
    let project = Project::new();
    let (mut state, _commitment) = fixture(&project, r#"echo "$CADRE_SHIFT_DEADLINE""#)?;
    let before = SystemClock.now();
    run_once(&mut state)?;
    let after = SystemClock.now();
    let id = state.shifts.keys().next().unwrap().clone();
    state.config.max_concurrency = 0;
    let wait = Instant::now() + Duration::from_secs(5);
    while !state.shifts.is_empty() {
        assert!(Instant::now() < wait);
        std::thread::sleep(state.config.poll_interval);
        run_once(&mut state)?;
    }
    let log = std::fs::read_to_string(project.root.join(format!("{id}.log")))?;
    let deadline: Timestamp = log.trim().parse()?;
    let max = state.config.shift_max.as_millis() as Timestamp;
    assert!(
        (before + max..=after + max).contains(&deadline),
        "{deadline}"
    );
    Ok(())
}

#[test]
fn verified_takes_precedence_over_process_exit_code() {
    let exit = |code| SessionExit::Exited { code, usage: None };
    assert_eq!(
        exit_reason(CommitmentStatus::Verified, &exit(1)),
        EndReason::Completed
    );
    assert_eq!(
        exit_reason(CommitmentStatus::Active, &exit(1)),
        EndReason::Crashed
    );
    assert_eq!(
        exit_reason(CommitmentStatus::Active, &exit(0)),
        EndReason::Released
    );
    assert_eq!(
        exit_reason(CommitmentStatus::Active, &SessionExit::Killed),
        EndReason::Killed
    );
}

fn fixture(project: &Project, script: &str) -> Result<(DispatchState, Commitment)> {
    let mut state = DispatchState::new(DispatchConfig {
        db: project.root.join("ledger.db"),
        work_root: project.root.clone(),
        runner: "script".into(),
        model: None,
        max_concurrency: 1,
        shift_max: Duration::from_secs(60),
        shift_grace: Duration::from_secs(5),
        poll_interval: Duration::from_millis(10),
        cadre_bin: project.root.join("bin/cadre"),
    })?;
    state.env.insert("CADRE_SCRIPT".into(), script.into());
    let goal = state.kernel.create_goal(
        &Actor::Principal,
        NewGoal {
            title: "测试".into(),
            intent: "验证派工".into(),
            charter: "完成任务".into(),
            mode: GoalMode::Deliver,
            parent: None,
            project: Some(project.repo.to_str().unwrap().into()),
        },
        Default::default(),
    )?;
    let commitment = state.kernel.open_commitment_by(
        &Actor::Principal,
        NewCommitment {
            goal: goal.id,
            title: "执行脚本".into(),
            traces_to: vec![],
            acceptance: Default::default(),
            risk: Risk::Low,
            branch: None,
        },
        Default::default(),
    )?;
    Ok((state, commitment))
}

#[test]
fn dispatch_consumes_messages_and_reaps_crash() -> Result<()> {
    let project = Project::new();
    let (mut state, commitment) = fixture(
        &project,
        r#"
        test -n "$CADRE_SESSION_TOKEN" && test -f "$CADRE_DB" && echo "${PATH%%:*}"
        exit 7
    "#,
    )?;
    state.kernel.send_message(
        &Actor::Principal,
        NewMessage {
            to: commitment.id.clone(),
            kind: MessageKind::Actionable,
            body: "查看交接包".into(),
            taint: Taint::Trusted,
        },
        Default::default(),
    )?;
    let logs = run_once(&mut state)?;
    assert_eq!(state.shifts.len(), 1, "{logs:?}");
    assert!(state.kernel.pending_messages(&commitment.id)?.is_empty());
    let (id, shift) = state.shifts.first_key_value().unwrap();
    let id = id.clone();
    let dir = shift.sandbox.workdir.clone();
    assert!(dir.ends_with(format!(
        "{}-{id}",
        commitment.branch.unwrap().replace('/', "-")
    )));
    state.config.max_concurrency = 0;
    let deadline = Instant::now() + Duration::from_secs(5);
    while !state.shifts.is_empty() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(state.config.poll_interval);
        run_once(&mut state)?;
    }
    assert_eq!(
        state.kernel.session(&id)?.end_reason,
        Some(EndReason::Crashed)
    );
    assert!(state.kernel.lease(&commitment.id)?.is_none());
    assert!(!dir.exists());
    let output = std::fs::read_to_string(project.root.join(format!("{id}.log")))?;
    assert_eq!(Path::new(output.trim()), project.root.join("bin"));
    Ok(())
}

#[test]
fn cap_terminates_running_shift_and_releases_lease() -> Result<()> {
    let project = Project::new();
    let (mut state, commitment) = fixture(&project, "sleep 30")?;
    run_once(&mut state)?;
    let (id, shift) = state.shifts.first_key_value().unwrap();
    let id = id.clone();
    let dir = shift.sandbox.workdir.clone();
    state.config.max_concurrency = 0;
    state.config.shift_max = Duration::ZERO;
    state.config.shift_grace = Duration::ZERO;
    run_once(&mut state)?;
    assert!(state.shifts.is_empty());
    assert!(!dir.exists());
    assert_eq!(
        state.kernel.session(&id)?.end_reason,
        Some(EndReason::ShiftCap)
    );
    assert!(state.kernel.lease(&commitment.id)?.is_none());
    Ok(())
}

#[test]
fn loop_ends_session_and_leaves_actionable_message() -> Result<()> {
    let project = Project::new();
    let (mut state, commitment) = fixture(&project, "true")?;
    state.config.max_concurrency = 0;
    let (session, token) = state.kernel.start_session(StartSession {
        seat: Seat::Operator,
        scope: commitment.id.clone(),
        runner: "manual".into(),
        model: "test".into(),
    })?;
    for _ in 0..3 {
        state.kernel.checkpoint(
            &token,
            NewCheckpoint {
                situation: "失败".into(),
                next_action: "重试".into(),
                ..Default::default()
            },
            Default::default(),
        )?;
    }
    run_once(&mut state)?;
    assert_eq!(
        state.kernel.session(&session.id)?.end_reason,
        Some(EndReason::Killed)
    );
    let messages = state.kernel.pending_messages(&commitment.id)?;
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].kind, MessageKind::Actionable);
    assert!(messages[0].body.contains("『重试』上重复了 3 次"));
    Ok(())
}

#[test]
fn lease_expiry_keeps_kernel_end_reason_and_cleans_tree() -> Result<()> {
    use std::sync::atomic::{AtomicI64, Ordering};
    struct TestClock(AtomicI64);
    impl cadre_types::Clock for TestClock {
        fn now(&self) -> i64 {
            self.0.load(Ordering::Relaxed)
        }
    }

    let project = Project::new();
    let (mut state, _) = fixture(&project, "sleep 30")?;
    let clock = Arc::new(TestClock(AtomicI64::new(cadre_types::Clock::now(
        &SystemClock,
    ))));
    state.kernel = Kernel::open(&state.config.db, KernelConfig::default(), clock.clone())?;
    run_once(&mut state)?;
    let (id, shift) = state.shifts.first_key_value().unwrap();
    let id = id.clone();
    let dir = shift.sandbox.workdir.clone();
    state.config.max_concurrency = 0;
    clock
        .0
        .fetch_add(state.kernel.config().lease_ttl_ms + 1, Ordering::Relaxed);
    run_once(&mut state)?;
    assert!(state.shifts.is_empty());
    assert!(!dir.exists());
    assert_eq!(
        state.kernel.session(&id)?.end_reason,
        Some(EndReason::LeaseLost)
    );
    Ok(())
}
