use super::*;
use crate::tests::{Project, git};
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

/// 把真实进程的退出结果换成带用量的，模拟 claude 这类会报用量的运行器。
struct ReportsUsage(Box<dyn RunningSession>, crate::Usage);

impl RunningSession for ReportsUsage {
    fn pid(&self) -> u32 {
        self.0.pid()
    }
    fn try_wait(&mut self) -> anyhow::Result<Option<SessionExit>> {
        Ok(self.0.try_wait()?.map(|exit| match exit {
            SessionExit::Exited { code, .. } => SessionExit::Exited {
                code,
                usage: Some(self.1.clone()),
            },
            killed => killed,
        }))
    }
    fn kill(&mut self) -> anyhow::Result<()> {
        self.0.kill()
    }
}

struct Placeholder;

impl RunningSession for Placeholder {
    fn pid(&self) -> u32 {
        0
    }
    fn try_wait(&mut self) -> anyhow::Result<Option<SessionExit>> {
        Ok(None)
    }
    fn kill(&mut self) -> anyhow::Result<()> {
        Ok(())
    }
}

/// C-25：会话已经 release（通常如此），进程退出后运行器报告的用量仍要进账本。
#[test]
fn usage_reported_by_runner_lands_in_ledger_after_release() -> Result<()> {
    let project = Project::new();
    let (mut state, _commitment) = fixture(&project, "exit 0")?;
    run_once(&mut state)?;
    let id = state.shifts.keys().next().unwrap().clone();
    let shift = state.shifts.get_mut(&id).unwrap();
    let real = std::mem::replace(&mut shift.process, Box::new(Placeholder));
    shift.process = Box::new(ReportsUsage(
        real,
        crate::Usage {
            input_tokens: 3,
            output_tokens: 4,
            cache_read_tokens: 17_988,
            cache_write_tokens: 24_835,
            cost_usd: Some(0.18),
        },
    ));
    state.kernel.end_session(&id, EndReason::Released)?;
    let logs = drain(&mut state)?;
    assert!(logs.iter().any(|l| l.contains("$0.18")), "{logs:?}");
    let events = state.kernel.events(Some(&id), None, 100)?;
    let usage: Vec<SessionUsage> = events
        .iter()
        .filter(|e| e.kind == cadre_types::kinds::SESSION_USAGE)
        .map(|e| serde_json::from_value(e.payload.clone()))
        .collect::<Result<_, _>>()?;
    assert_eq!(
        usage,
        vec![SessionUsage {
            session: id.clone(),
            input_tokens: 3,
            output_tokens: 4,
            cache_read_tokens: 17_988,
            cache_write_tokens: 24_835,
            cost_usd: Some(0.18),
        }]
    );
    assert_eq!(
        state.kernel.session(&id)?.end_reason,
        Some(EndReason::Released),
        "记用量不改结束原因"
    );
    Ok(())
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

// ---- 现场抢救（CON-8）：复现自用记录 001，会话在改了文件、没提交时崩溃。

fn drain(state: &mut DispatchState) -> Result<Vec<String>> {
    let max = state.config.max_concurrency;
    state.config.max_concurrency = 0;
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut logs = Vec::new();
    while !state.shifts.is_empty() {
        assert!(Instant::now() < deadline, "{logs:?}");
        std::thread::sleep(state.config.poll_interval);
        logs.extend(run_once(state)?);
    }
    state.config.max_concurrency = max;
    Ok(logs)
}

fn only_shift(state: &DispatchState) -> (Id, PathBuf) {
    let (id, shift) = state.shifts.first_key_value().expect("没有派出班次");
    (id.clone(), shift.sandbox.workdir.clone())
}

fn rescue_message(state: &DispatchState, commitment: &Id) -> Result<String> {
    let messages = state.kernel.pending_messages(commitment)?;
    assert_eq!(messages.len(), 1, "{messages:?}");
    assert_eq!(messages[0].kind, MessageKind::Actionable);
    let body = messages[0].body.clone();
    assert!(body.contains("未经验证"), "{body}");
    assert!(body.contains("先看清再决定沿用还是推倒"), "{body}");
    Ok(body)
}

/// 再派一班，确认分支没被旧 worktree 占着，且新班次看得到抢救下来的文件。
fn redispatch_sees_work(state: &mut DispatchState, project: &Project) -> Result<()> {
    state
        .env
        .insert("CADRE_SCRIPT".into(), "cat work.txt".into());
    let logs = run_once(state)?;
    assert_eq!(state.shifts.len(), 1, "再派工失败：{logs:?}");
    let (id, _) = only_shift(state);
    drain(state)?;
    assert_eq!(
        state.kernel.session(&id)?.end_reason,
        Some(EndReason::Released)
    );
    let log = std::fs::read_to_string(project.root.join(format!("{id}.log")))?;
    assert_eq!(log.trim(), "wip");
    Ok(())
}

#[test]
fn crash_with_dirty_tree_is_rescued_locally_never_pushed_and_redispatched() -> Result<()> {
    let project = Project::new();
    let (mut state, commitment) = fixture(&project, "echo wip > work.txt; exit 1")?;
    let branch = commitment.branch.clone().unwrap();
    run_once(&mut state)?;
    let (id, dir) = only_shift(&state);
    let logs = drain(&mut state)?;
    assert!(!dir.exists(), "{logs:?}");
    assert_eq!(
        state.kernel.session(&id)?.end_reason,
        Some(EndReason::Crashed)
    );
    // 抢救提交落在本地分支上
    let sha = git(
        &project.repo,
        &["rev-parse", &format!("refs/heads/{branch}")],
    );
    let subject = git(&project.repo, &["log", "-1", "--format=%s", &sha]);
    assert!(subject.starts_with("WIP（抢救）"), "{subject}");
    assert!(
        subject.contains(id.as_str()) && subject.contains("崩溃"),
        "{subject}"
    );
    let files = git(&project.repo, &["show", "--name-only", "--format=", &sha]);
    assert_eq!(files, "work.txt");
    // 有远端也绝不推送：现场里可能有敏感文件
    let origin = project.repo.parent().unwrap().join("origin.git");
    let remote = std::process::Command::new("git")
        .args([
            "rev-parse",
            "--verify",
            "-q",
            &format!("refs/heads/{branch}"),
        ])
        .current_dir(&origin)
        .output()?;
    assert!(!remote.status.success(), "抢救提交不应出现在远端");
    let body = rescue_message(&state, &commitment.id)?;
    assert!(body.contains(&sha) && !body.contains("已推送"), "{body}");
    redispatch_sees_work(&mut state, &project)
}

#[test]
fn unreachable_remote_does_not_affect_local_rescue() -> Result<()> {
    let project = Project::new();
    let (mut state, _commitment) = fixture(&project, "echo wip > work.txt; exit 1")?;
    run_once(&mut state)?;
    let (_, dir) = only_shift(&state);
    let missing = project.root.join("没有这个远端.git");
    git(
        &project.repo,
        &["remote", "set-url", "origin", missing.to_str().unwrap()],
    );
    let logs = drain(&mut state)?;
    assert!(!dir.exists(), "{logs:?}");
    assert!(!logs.iter().any(|l| l.contains("推送失败")), "{logs:?}");
    redispatch_sees_work(&mut state, &project)
}

#[test]
fn shift_cap_kill_without_remote_rescues_locally() -> Result<()> {
    let project = Project::new();
    git(&project.repo, &["remote", "remove", "origin"]);
    let (mut state, commitment) = fixture(&project, "echo wip > work.txt; sleep 30")?;
    let branch = commitment.branch.clone().unwrap();
    run_once(&mut state)?;
    let (id, dir) = only_shift(&state);
    let deadline = Instant::now() + Duration::from_secs(5);
    while !dir.join("work.txt").exists() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(state.config.poll_interval);
    }
    state.config.max_concurrency = 0;
    state.config.shift_max = Duration::ZERO;
    state.config.shift_grace = Duration::ZERO;
    let logs = run_once(&mut state)?;
    assert!(state.shifts.is_empty());
    assert!(!dir.exists(), "{logs:?}");
    let subject = git(&project.repo, &["log", "-1", "--format=%s", &branch]);
    assert!(
        subject.contains(id.as_str()) && subject.contains("超过班次上限"),
        "{subject}"
    );
    let body = rescue_message(&state, &commitment.id)?;
    assert!(body.contains("没有推送"), "{body}");
    state.config.max_concurrency = 1;
    state.config.shift_max = Duration::from_secs(60);
    redispatch_sees_work(&mut state, &project)
}

#[test]
fn clean_crash_sends_no_rescue_message() -> Result<()> {
    let project = Project::new();
    let (mut state, commitment) = fixture(&project, "exit 1")?;
    run_once(&mut state)?;
    let (_, dir) = only_shift(&state);
    drain(&mut state)?;
    assert!(!dir.exists());
    assert!(state.kernel.pending_messages(&commitment.id)?.is_empty());
    Ok(())
}

#[test]
fn only_abnormal_endings_are_rescued() {
    for reason in [
        EndReason::Crashed,
        EndReason::Killed,
        EndReason::LeaseLost,
        EndReason::ShiftCap,
    ] {
        assert!(reason_label(&reason).is_some(), "{reason:?}");
    }
    assert!(reason_label(&EndReason::Released).is_none());
    assert!(reason_label(&EndReason::Completed).is_none());
}

// ------------------------------------------------------------------ 审计 001 第 1、8、9 项

fn messages(state: &DispatchState, commitment: &Id) -> Result<(Vec<String>, Vec<String>)> {
    let (mut trusted, mut untrusted) = (Vec::new(), Vec::new());
    for m in state.kernel.pending_messages(commitment)? {
        match m.taint {
            Taint::Trusted => trusted.push(m.body),
            Taint::Untrusted { .. } => untrusted.push(m.body),
        }
    }
    Ok((trusted, untrusted))
}

#[test]
fn rescue_skips_secrets_and_big_files_and_runs_no_hooks() -> Result<()> {
    let project = Project::new();
    let hooks = project.root.join("hooks");
    std::fs::create_dir_all(&hooks)?;
    let marker = project.root.join("hook-ran");
    for name in [
        "pre-commit",
        "prepare-commit-msg",
        "commit-msg",
        "post-commit",
    ] {
        let path = hooks.join(name);
        std::fs::write(
            &path,
            format!(
                "#!/bin/sh\necho {name} >> '{}'\necho 钩子输出 >&2\n",
                marker.display()
            ),
        )?;
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))?;
    }
    git(
        &project.repo,
        &["config", "core.hooksPath", hooks.to_str().unwrap()],
    );
    let (mut state, commitment) = fixture(
        &project,
        "echo wip > work.txt; echo SECRET=1 > .env; mkdir -p k; echo k > k/id_ed25519; \
         head -c 6000000 /dev/zero > big.bin; exit 1",
    )?;
    let branch = commitment.branch.clone().unwrap();
    run_once(&mut state)?;
    let (_, dir) = only_shift(&state);
    let logs = drain(&mut state)?;
    assert!(!marker.exists(), "抢救时不应执行任何钩子");
    let files = git(
        &project.repo,
        &[
            "show",
            "--name-only",
            "--format=",
            &format!("refs/heads/{branch}"),
        ],
    );
    assert_eq!(files, "work.txt");
    // 没提交的文件原样留在目录里
    for f in [".env", "k/id_ed25519", "big.bin"] {
        assert!(dir.join(f).exists(), "{f} {logs:?}");
    }
    let (trusted, untrusted) = messages(&state, &commitment.id)?;
    assert_eq!(trusted.len(), 1, "{trusted:?}");
    assert!(
        trusted[0].contains("3 个文件") && trusted[0].contains("分支已释放"),
        "{trusted:?}"
    );
    assert!(!trusted[0].contains(".env"), "文件名来自现场，不进可信正文");
    assert_eq!(untrusted.len(), 1, "{untrusted:?}");
    for f in [".env", "k/id_ed25519", "big.bin"] {
        assert!(untrusted[0].contains(f), "{untrusted:?}");
    }
    redispatch_sees_work(&mut state, &project)
}

/// 审计 002 N5：只看文件名的过滤会被改名、硬链接的副本和 `.ssh/config` 绕过。
/// 抢救按内容特征加路径规则判定，拿不准的不提交，路径和原因列在不可信消息里。
#[test]
fn rescue_withholds_renamed_hardlinked_and_dir_credentials() -> Result<()> {
    let project = Project::new();
    // 运行时拼出来，免得测试源码本身被当成泄露的凭据。
    let header = format!("-----BEGIN {}-----", "OPENSSH PRIVATE KEY");
    let token = ["gh", "p_0123456789abcdefghij", "ABCDEFGHIJklmnop"].concat();
    let seed = ["q8Zr2LxW0vNc7TbKe4", "YmHs1PjGa9DfUo"].concat();
    let aws = ["AK", "IAABCDEFGHIJKLMNOP"].concat();
    let integrity = [
        "sha512-",
        "Gd7Xn+0p1Zr5Lq2Wm8Kc3Vt9Yb4Hs6",
        "Ja0Fe1Ug7Io2Pk3Nl5Mq8Rs9Tu0Vw1",
        "Xy2Za3Bc4De5Fg6Hi7Jk8Lm9No==",
    ]
    .concat();
    let script = format!(
        "echo wip > work.txt; \
         echo e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855 > hashes.txt; \
         echo '{{\"integrity\": \"{integrity}\"}}' > package-lock.json; \
         echo 'AWS_ACCESS_KEY_ID=example' > .env.example; \
         printf '%s\\nb3BlbnNzaC1rZXktdjEAAAAA\\n' '{header}' > backup.txt; \
         echo hunter2 > ../outside-secret; ln ../outside-secret linked.txt; \
         mkdir -p .ssh deploy; echo 'Host prod' > .ssh/config; \
         echo 'token: {token}' > deploy/vars.yml; \
         echo 'AWS_ACCESS_KEY_ID={aws}' > deploy/app.env; \
         echo 'seed {seed}' > data.txt; \
         exit 1"
    );
    // 每个被留下的文件都要在不可信消息里写出是哪条特征（审计 003 L3）。
    let withheld = [
        ("backup.txt", "私钥块"),
        ("linked.txt", "拿不准"),
        (".ssh/config", "凭据目录"),
        ("deploy/vars.yml", "GitHub 令牌"),
        ("deploy/app.env", "AWS 访问密钥 ID"),
        ("data.txt", "高熵长串"),
    ];
    let (mut state, commitment) = fixture(&project, &script)?;
    let branch = commitment.branch.clone().unwrap();
    run_once(&mut state)?;
    let (_, dir) = only_shift(&state);
    let logs = drain(&mut state)?;
    let files = git(
        &project.repo,
        &[
            "show",
            "--name-only",
            "--format=",
            &format!("refs/heads/{branch}"),
        ],
    );
    // 校验和字段、环境模板不算凭据，照常提交
    assert_eq!(
        files, ".env.example\nhashes.txt\npackage-lock.json\nwork.txt",
        "{logs:?}"
    );
    for (f, _) in withheld {
        assert!(dir.join(f).exists(), "{f} {logs:?}");
    }
    let (trusted, untrusted) = messages(&state, &commitment.id)?;
    assert_eq!(trusted.len(), 1, "{trusted:?}");
    assert!(trusted[0].contains("6 个文件"), "{trusted:?}");
    for (f, why) in withheld {
        assert!(!trusted[0].contains(f), "文件名来自现场，不进可信正文");
        let item = untrusted[0]
            .split(['：', '、'])
            .find(|item| item.starts_with(&format!("{f}（")));
        assert!(
            item.is_some_and(|item| item.contains(why)),
            "{f} {why} {untrusted:?}"
        );
    }
    assert!(untrusted[0].contains("linked.txt（拿不准"), "{untrusted:?}");
    Ok(())
}

#[test]
fn rescue_waits_for_whole_process_group() -> Result<()> {
    let project = Project::new();
    let (mut state, commitment) = fixture(
        &project,
        r#"(sleep 30; echo late > child.txt) & echo $! > ../bg.pid; echo wip > work.txt; exit 1"#,
    )?;
    let branch = commitment.branch.clone().unwrap();
    run_once(&mut state)?;
    let (_, dir) = only_shift(&state);
    drain(&mut state)?;
    // 主进程退出后，同组的后台子进程也必须已停，才轮到抢救。
    let pid = std::fs::read_to_string(project.root.join("bg.pid"))?;
    let alive = std::process::Command::new("kill")
        .args(["-0", pid.trim()])
        .status()?
        .success();
    assert!(!alive, "后台子进程 {pid} 仍在运行");
    assert!(!dir.exists());
    let files = git(
        &project.repo,
        &[
            "show",
            "--name-only",
            "--format=",
            &format!("refs/heads/{branch}"),
        ],
    );
    assert_eq!(files, "work.txt");
    Ok(())
}

#[test]
fn leftover_lock_fails_rescue_but_release_is_verified_and_git_output_untrusted() -> Result<()> {
    let project = Project::new();
    let (mut state, commitment) = fixture(
        &project,
        r#"echo wip > work.txt; touch "$(git rev-parse --git-dir)/index.lock"; exit 1"#,
    )?;
    let branch = commitment.branch.clone().unwrap();
    run_once(&mut state)?;
    let (_, dir) = only_shift(&state);
    drain(&mut state)?;
    assert!(dir.join("work.txt").exists());
    let lock = git(&dir, &["rev-parse", "--git-path", "index.lock"]);
    assert!(dir.join(lock).exists(), "不应删锁");
    assert!(sandbox::worktrees_on(&project.repo, &branch)?.is_empty());
    let (trusted, untrusted) = messages(&state, &commitment.id)?;
    assert_eq!(trusted.len(), 1, "{trusted:?}");
    assert!(trusted[0].contains("抢救失败") && trusted[0].contains("分支已释放"));
    assert!(
        !trusted[0].contains("index.lock"),
        "git 的输出不进可信正文：{trusted:?}"
    );
    assert!(
        untrusted.iter().any(|b| b.contains("index.lock")),
        "{untrusted:?}"
    );
    state.env.insert("CADRE_SCRIPT".into(), "true".into());
    let logs = run_once(&mut state)?;
    assert_eq!(state.shifts.len(), 1, "再派工失败：{logs:?}");
    drain(&mut state)?;
    Ok(())
}

#[test]
fn failed_release_is_not_reported_as_released() -> Result<()> {
    let project = Project::new();
    let (mut state, commitment) = fixture(
        &project,
        r#"echo wip > work.txt; g="$(git rev-parse --git-dir)"; touch "$g/index.lock" "$g/HEAD.lock"; exit 1"#,
    )?;
    run_once(&mut state)?;
    drain(&mut state)?;
    let (trusted, _) = messages(&state, &commitment.id)?;
    assert_eq!(trusted.len(), 1, "{trusted:?}");
    assert!(!trusted[0].contains("分支已释放"), "{trusted:?}");
    assert!(trusted[0].contains("分支释放失败"), "{trusted:?}");
    Ok(())
}

#[test]
fn restarted_dispatcher_recovers_its_leftover_worktree() -> Result<()> {
    let project = Project::new();
    let (mut state, commitment) = fixture(&project, "echo wip > work.txt; exit 1")?;
    run_once(&mut state)?;
    let (id, dir) = only_shift(&state);
    let deadline = Instant::now() + Duration::from_secs(5);
    while !dir.join("work.txt").exists() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(state.config.poll_interval);
    }
    // 进程退出后、收尾前，调度器丢了进程内状态（真实重启时僵尸进程由 init 收走，这里手动等）；
    // 账本随后记失租。
    let mut shift = state.shifts.remove(&id).unwrap();
    while shift.process.try_wait()?.is_none() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(state.config.poll_interval);
    }
    drop(shift);
    let config = state.config.clone();
    let env = state.env.clone();
    state.kernel.end_session(&id, EndReason::LeaseLost)?;
    drop(state);
    let mut state = DispatchState::new(config)?;
    state.env = env;
    state
        .env
        .insert("CADRE_SCRIPT".into(), "cat work.txt".into());
    let logs = run_once(&mut state)?;
    assert!(logs.iter().any(|l| l.contains("回收遗留")), "{logs:?}");
    assert!(!dir.exists(), "{logs:?}");
    let branch = commitment.branch.clone().unwrap();
    let subject = git(&project.repo, &["log", "-1", "--format=%s", &branch]);
    assert!(
        subject.contains(id.as_str()) && subject.contains("失租"),
        "{subject}"
    );
    assert_eq!(state.shifts.len(), 1, "再派工失败：{logs:?}");
    let (next, _) = only_shift(&state);
    drain(&mut state)?;
    let log = std::fs::read_to_string(project.root.join(format!("{next}.log")))?;
    assert_eq!(log.trim(), "wip");
    Ok(())
}

#[test]
fn recovery_leaves_foreign_worktrees_alone() -> Result<()> {
    let project = Project::new();
    let (mut state, commitment) = fixture(&project, "true")?;
    let branch = commitment.branch.clone().unwrap();
    let foreign = project.root.parent().unwrap().join("别人的目录");
    git(
        &project.repo,
        &["worktree", "add", "-b", &branch, foreign.to_str().unwrap()],
    );
    let logs = run_once(&mut state)?;
    assert!(state.shifts.is_empty(), "{logs:?}");
    assert!(foreign.exists());
    assert!(logs.iter().any(|l| l.contains("不动它")), "{logs:?}");
    Ok(())
}

/// 审计 001 第 12 项：白名单写错时不能派工，也不能把待处理消息消费掉。
#[test]
fn bad_allowlist_keeps_pending_messages() -> Result<()> {
    let project = Project::new();
    let (mut state, commitment) = fixture(&project, "exit 0")?;
    std::fs::create_dir_all(project.repo.join(".cadre"))?;
    std::fs::write(
        project.repo.join(crate::allow::CONFIG_PATH),
        "[env]\nalow = []\n",
    )?;
    state.kernel.send_message(
        &Actor::Principal,
        NewMessage {
            to: commitment.id.clone(),
            kind: MessageKind::Actionable,
            body: "别丢".into(),
            taint: Taint::Trusted,
        },
        Default::default(),
    )?;
    let logs = run_once(&mut state)?;
    assert!(state.shifts.is_empty(), "{logs:?}");
    assert!(logs.iter().any(|l| l.contains("格式不对")), "{logs:?}");
    assert_eq!(state.kernel.pending_messages(&commitment.id)?.len(), 1);
    Ok(())
}
