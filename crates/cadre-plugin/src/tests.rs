//! 用假插件（tests/fixtures/fake_plugin.py）跑通 describe → poll → 落账 → 守门 → execute → observe。

use std::sync::Arc;

use super::*;

fn fixture() -> String {
    format!(
        "{}/tests/fixtures/fake_plugin.py",
        env!("CARGO_MANIFEST_DIR")
    )
}

struct Setup {
    kernel: Kernel,
    host: PluginHost,
    goal: Id,
    log: std::path::PathBuf,
    dir: tempfile::TempDir,
}

fn new_goal(kernel: &Kernel) -> Id {
    kernel
        .create_goal(
            &Actor::Principal,
            NewGoal {
                title: "插件测试".into(),
                intent: "跑通插件链路".into(),
                charter: String::new(),
                mode: GoalMode::Deliver,
                parent: None,
                project: None,
            },
            WriteOpts::default(),
        )
        .unwrap()
        .id
}

/// 假插件的配置。`attests` 决定它是不是可证明账号的插件；`reported_id` 是插件自报的 ID。
fn config(log: &std::path::Path, id: &str, reported_id: &str, attests: bool) -> PluginConfig {
    PluginConfig {
        program: "python3".into(),
        args: vec![fixture()],
        env: vec![
            // PATH 也是内核按 realm 发的：清空环境后插件自己找解释器要用。
            (
                "PATH".to_string(),
                std::env::var("PATH").unwrap_or_default(),
            ),
            ("FAKE_PLUGIN_LOG".to_string(), log.display().to_string()),
            ("FAKE_TOKEN".to_string(), "t".to_string()),
            ("FAKE_PLUGIN_ID".to_string(), reported_id.to_string()),
        ],
        trust: PluginTrust {
            plugin: id.into(),
            principals: vec!["owner".into()],
            attests_principal: attests,
        },
    }
}

fn setup_with(attests: bool) -> Setup {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("executed.log");
    std::fs::write(&log, "").unwrap();
    let kernel = Kernel::in_memory(Default::default(), Arc::new(SystemClock)).unwrap();
    let goal = new_goal(&kernel);
    let host = PluginHost::start(config(&log, "fake", "fake", attests))
        .expect("python3 必须可用：假插件用它跑");
    Setup {
        kernel,
        host,
        goal,
        log,
        dir,
    }
}

fn setup() -> Setup {
    setup_with(true)
}

/// 插件真正执行过的副作用（不含观察调用）。
fn executed(s: &Setup) -> String {
    log_lines(s)
        .into_iter()
        .filter(|l| !l.starts_with("observe "))
        .collect::<Vec<_>>()
        .join("\n")
}

fn log_lines(s: &Setup) -> Vec<String> {
    std::fs::read_to_string(&s.log)
        .unwrap()
        .lines()
        .map(String::from)
        .collect()
}

fn trust(attests: bool) -> PluginTrust {
    PluginTrust {
        plugin: "fake".into(),
        principals: vec!["owner".into()],
        attests_principal: attests,
    }
}

fn req(kind: EffectKind, target: Option<&str>) -> EffectRequest {
    EffectRequest {
        kind,
        plugin: "fake".into(),
        target: target.map(String::from),
        // 合并必须绑定目标基线（审计 005 D1）。
        params: if kind == EffectKind::GitMerge {
            json!({ "base": "main" })
        } else {
            json!({})
        },
    }
}

#[test]
fn describe_returns_neutral_types() {
    let s = setup();
    let d = s.host.description();
    assert_eq!(d.id, "fake");
    assert_eq!(d.events.len(), ExternalKind::ALL.len());
    assert_eq!(d.effects.len(), EffectKind::ALL.len());
    assert_eq!(d.credentials, vec!["FAKE_TOKEN".to_string()]);
}

#[test]
fn poll_records_events_with_source_taint_and_time() {
    let mut s = setup();
    let evs = s.host.poll(&s.kernel, &s.goal).unwrap();
    // 推送的 e0 + 响应里的 e1..e3
    assert_eq!(evs.len(), 4);
    for e in &evs {
        assert_eq!(e.kind, kinds::EXTERNAL_OBSERVED);
        assert_eq!(e.stream, s.goal);
        assert_eq!(
            e.actor,
            Actor::Watcher {
                plugin: "fake".into()
            }
        );
        let o: ObservedEvent = serde_json::from_value(e.payload.clone()).unwrap();
        assert_eq!(o.source, "fake");
        assert_eq!(o.observed_at, e.at);
        let untrusted = Taint::Untrusted {
            source: "plugin:fake".into(),
        };
        if o.event.actor.account == "owner" {
            assert!(o.by_principal);
            assert_eq!(e.taint, Taint::Trusted, "{}", o.event.id);
        } else {
            assert!(!o.by_principal);
            assert_eq!(e.taint, untrusted, "{}", o.event.id);
        }
    }
    let injected = evs
        .iter()
        .find(|e| e.payload["type"] == "review.comment")
        .unwrap();
    assert!(matches!(injected.taint, Taint::Untrusted { .. }));
    assert_eq!(
        s.kernel.watch_cursor("fake").unwrap().as_deref(),
        Some("c1")
    );

    // 第二次：插件重复返回 e1，不重复落账；游标前进。
    let again = s.host.poll(&s.kernel, &s.goal).unwrap();
    assert!(again.is_empty());
    assert_eq!(
        s.kernel.watch_cursor("fake").unwrap().as_deref(),
        Some("c2")
    );
    s.kernel.verify_chain().unwrap();
}

#[test]
fn principal_acted_from_non_principal_is_rejected() {
    let k = Kernel::in_memory(Default::default(), Arc::new(SystemClock)).unwrap();
    let g = k
        .create_goal(
            &Actor::Principal,
            NewGoal {
                title: "t".into(),
                intent: "i".into(),
                charter: String::new(),
                mode: GoalMode::Deliver,
                parent: None,
                project: None,
            },
            WriteOpts::default(),
        )
        .unwrap();
    let poll = PollResult {
        cursor: Some("x".into()),
        events: vec![WatchEvent {
            id: "p1".into(),
            kind: ExternalKind::PrincipalActed,
            external_ref: "fake://1".into(),
            change: None,
            head_sha: None,
            actor: ExternalActor {
                account: "impostor".into(),
            },
            body: None,
            data: Value::Null,
            occurred_at: None,
        }],
    };
    let err = k
        .record_observations(&trust(true), &g.id, None, poll)
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    // 整批拒收，游标也不动。
    assert_eq!(k.watch_cursor("fake").unwrap(), None);
}

#[test]
fn effects_are_gated_before_execution() {
    let mut s = setup();
    let actor = Actor::Kernel {
        component: "test".into(),
    };

    // act_and_log：执行，记账，可观察。
    let open = s
        .host
        .effect(
            &s.kernel,
            &actor,
            &s.goal,
            req(EffectKind::ChangeOpen, None),
        )
        .unwrap();
    assert_eq!(open.record.gate, GateLevel::ActAndLog);
    assert_eq!(open.status, EffectStatus::Executed);
    assert_eq!(open.record.id, "E-1");
    let r = open.outcome.as_ref().unwrap().external_ref.clone().unwrap();
    assert_eq!(r, "fake://effects/E-1");
    assert!(executed(&s).contains("change.open E-1"));
    let seen = s.host.observe(&s.kernel, "E-1").unwrap();
    assert_eq!(seen.status, EffectStatus::Observed);

    // act
    let label = s
        .host
        .effect(
            &s.kernel,
            &actor,
            &s.goal,
            req(EffectKind::ChangeLabel, Some(&r)),
        )
        .unwrap();
    assert_eq!(label.record.gate, GateLevel::Act);
    assert_eq!(label.status, EffectStatus::Executed);

    // ask：落账为待拍板，不执行。
    let merge = s
        .host
        .effect(
            &s.kernel,
            &actor,
            &s.goal,
            req(EffectKind::GitMerge, Some(&r)),
        )
        .unwrap();
    assert_eq!(merge.record.gate, GateLevel::Ask);
    assert_eq!(merge.status, EffectStatus::AwaitingPrincipal);
    assert!(!executed(&s).contains("git.merge"));
    let events = s.kernel.events(Some(&s.goal), None, 100).unwrap();
    let esc = events
        .iter()
        .find(|e| e.kind == kinds::DECISION_ESCALATED)
        .expect("ask 应该进待拍板队列");
    assert_eq!(esc.payload["effect"], json!(merge.record.id));
    // 绕过守门直接记执行，内核拒绝。
    let err = s
        .kernel
        .record_effect_executed(
            &merge.record.id,
            EffectOutcome {
                external_ref: None,
                change: None,
                detail: Value::Null,
            },
        )
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidState);
    // 已执行的不能再执行第二次。
    assert!(
        s.kernel
            .record_effect_executed(
                "E-1",
                EffectOutcome {
                    external_ref: None,
                    change: None,
                    detail: Value::Null,
                }
            )
            .is_err()
    );
    assert_eq!(
        s.kernel.effect(&merge.record.id).unwrap().status,
        EffectStatus::AwaitingPrincipal
    );

    // issue.comment 也是 ask。
    let c = s
        .host
        .effect(
            &s.kernel,
            &actor,
            &s.goal,
            req(EffectKind::IssueComment, Some("fake://issues/1")),
        )
        .unwrap();
    assert_eq!(c.status, EffectStatus::AwaitingPrincipal);
    assert_eq!(executed(&s).lines().count(), 2);

    // 投影重建后副作用编号不回退。
    s.kernel.rebuild_projections().unwrap();
    let n = s
        .host
        .effect(
            &s.kernel,
            &actor,
            &s.goal,
            req(EffectKind::NotifySend, None),
        )
        .unwrap();
    assert_eq!(n.record.id, "E-5");
    s.kernel.verify_chain().unwrap();
}

#[test]
fn sessions_cannot_self_report_identity() {
    let s = setup();
    let fake = Actor::Session {
        id: "S-1".into(),
        seat: Seat::Operator,
        runner: "x".into(),
        model: "y".into(),
    };
    let err = s
        .kernel
        .request_effect(&fake, &s.goal, req(EffectKind::NotifySend, None))
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
}

#[test]
fn undeclared_effect_or_wrong_plugin_is_rejected() {
    let mut s = setup();
    let mut r = req(EffectKind::NotifySend, None);
    r.plugin = "other".into();
    let err = s
        .host
        .effect(&s.kernel, &Actor::Principal, &s.goal, r)
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert!(executed(&s).is_empty());
}

// ------------------------------------------------------------ 审计 001 第 5、6、7、13 项的回归测试

#[test]
fn plugin_env_is_cleared_except_realm_vars() {
    // 审计第 5 项：插件读到了父进程的环境变量。cargo 跑测试时父进程一定有 CARGO_* 和 HOME。
    assert!(std::env::var_os("CARGO_PKG_NAME").is_some() || std::env::var_os("HOME").is_some());
    let mut s = setup();
    let keys: Vec<String> = s.host.proc.call("debug.env", json!({})).unwrap();
    for k in ["PATH", "FAKE_PLUGIN_LOG", "FAKE_TOKEN", "FAKE_PLUGIN_ID"] {
        assert!(keys.contains(&k.to_string()), "缺 {k}：{keys:?}");
    }
    let leaked: Vec<&String> = keys
        .iter()
        .filter(|k| {
            k.starts_with("CARGO") || *k == "HOME" || *k == "USER" || *k == "RUST_TEST_THREADS"
        })
        .collect();
    assert!(leaked.is_empty(), "插件拿到了宿主的环境变量：{leaked:?}");
}

#[test]
fn plugin_identity_is_fixed_by_config() {
    let s = setup();
    // 插件自报 github，配置登记的是 fake：拒绝启动。
    let err = PluginHost::start(config(&s.log, "fake", "github", true))
        .err()
        .expect("自报 ID 和配置不一致必须拒绝");
    assert!(err.message.contains("github"), "{err:?}");
    assert_eq!(s.host.id(), "fake");
}

#[test]
fn principal_account_from_non_attesting_plugin_is_untrusted() {
    // 审计第 5 项：普通插件报 actor.account=owner 的 principal.acted，被记成可信。
    let mut s = setup_with(false);
    let evs = s.host.poll(&s.kernel, &s.goal).unwrap();
    assert_eq!(evs.len(), 4);
    for e in &evs {
        let o: ObservedEvent = serde_json::from_value(e.payload.clone()).unwrap();
        assert!(!o.by_principal, "{}", o.event.id);
        assert_eq!(
            e.taint,
            Taint::Untrusted {
                source: "plugin:fake".into()
            },
            "{}",
            o.event.id
        );
    }
    let acted = evs
        .iter()
        .find(|e| e.payload["type"] == "principal.acted")
        .expect("principal.acted 照样落账，只是不可信");
    assert!(matches!(acted.taint, Taint::Untrusted { .. }));
}

#[test]
fn effect_on_unowned_target_needs_principal() {
    // 审计第 6 项：对从未由 cadre 创建的对象发 change.comment，插件真的执行了。
    let mut s = setup_with(false);
    s.host.poll(&s.kernel, &s.goal).unwrap();
    let actor = Actor::Kernel {
        component: "test".into(),
    };
    let st = s
        .host
        .effect(
            &s.kernel,
            &actor,
            &s.goal,
            req(EffectKind::ChangeComment, Some("fake://changes/not-ours")),
        )
        .unwrap();
    assert_eq!(st.status, EffectStatus::AwaitingPrincipal);
    assert_eq!(st.record.gate, GateLevel::Ask);
    assert_eq!(st.record.gate_source, "ownership-unknown");
    // 不可信插件报来的对象（fake://changes/7，账号名是 owner 但插件不可证明）也不算登记过。
    let st = s
        .host
        .effect(
            &s.kernel,
            &actor,
            &s.goal,
            req(EffectKind::ChangeLabel, Some("fake://changes/7")),
        )
        .unwrap();
    assert_eq!(st.status, EffectStatus::AwaitingPrincipal);
    assert!(executed(&s).is_empty(), "{}", executed(&s));

    // 别的范围里 cadre 创建的对象，本范围也不能直接动。
    let open = s
        .host
        .effect(
            &s.kernel,
            &actor,
            &s.goal,
            req(EffectKind::ChangeOpen, None),
        )
        .unwrap();
    let r = open.outcome.unwrap().external_ref.unwrap();
    let other = new_goal(&s.kernel);
    let st = s
        .host
        .effect(
            &s.kernel,
            &actor,
            &other,
            req(EffectKind::ChangeComment, Some(&r)),
        )
        .unwrap();
    assert_eq!(st.status, EffectStatus::AwaitingPrincipal);
    // 本范围自己创建的可以。
    let st = s
        .host
        .effect(
            &s.kernel,
            &actor,
            &s.goal,
            req(EffectKind::ChangeComment, Some(&r)),
        )
        .unwrap();
    assert_eq!(st.status, EffectStatus::Executed);
}

#[test]
fn target_registered_by_attested_principal_keeps_default_gate() {
    let mut s = setup();
    s.host.poll(&s.kernel, &s.goal).unwrap();
    // fake://changes/7 由可证明账号的插件报为负责人开的变更请求：范围内登记过。
    let st = s
        .host
        .effect(
            &s.kernel,
            &Actor::Principal,
            &s.goal,
            req(EffectKind::ChangeLabel, Some("fake://changes/7")),
        )
        .unwrap();
    assert_eq!(st.record.gate_source, "default-table");
    assert_eq!(st.status, EffectStatus::Executed);
}

#[test]
fn only_executing_plugin_can_observe_after_execution() {
    // 审计第 6 项：B 没执行过也能 observe A 的副作用，账本记成 A 的可信观察。
    let mut s = setup();
    let open = s
        .host
        .effect(
            &s.kernel,
            &Actor::Principal,
            &s.goal,
            req(EffectKind::ChangeOpen, None),
        )
        .unwrap();
    let id = open.record.id.clone();
    let blog = s.dir.path().join("other.log");
    std::fs::write(&blog, "").unwrap();
    let mut b = PluginHost::start(config(&blog, "other", "other", true)).unwrap();
    let err = b.observe(&s.kernel, &id).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert!(
        std::fs::read_to_string(&blog).unwrap().is_empty(),
        "B 不该收到 A 的外部引用"
    );
    // 直接调内核替 A 记观察也不行。
    let err = s
        .kernel
        .record_effect_observed(
            &id,
            "other",
            EffectObservation {
                effective: true,
                detail: Value::Null,
            },
        )
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert_eq!(s.kernel.effect(&id).unwrap().status, EffectStatus::Executed);

    // 没执行的副作用不调用插件观察。
    let merge = s
        .host
        .effect(
            &s.kernel,
            &Actor::Principal,
            &s.goal,
            req(EffectKind::GitMerge, Some("fake://effects/E-1")),
        )
        .unwrap();
    let err = s.host.observe(&s.kernel, &merge.record.id).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidState);
    assert!(!log_lines(&s).iter().any(|l| l.starts_with("observe ")));

    // 原插件、执行之后可以；插件返回的内容标为不可信。
    let st = s.host.observe(&s.kernel, &id).unwrap();
    assert_eq!(st.status, EffectStatus::Observed);
    let evs = s.kernel.events(Some(&s.goal), None, 100).unwrap();
    for kind in [kinds::EFFECT_EXECUTED, kinds::EFFECT_OBSERVED] {
        let e = evs.iter().find(|e| e.kind == kind).unwrap();
        assert_eq!(
            e.taint,
            Taint::Untrusted {
                source: "plugin:fake".into()
            },
            "{kind}"
        );
    }
}

#[test]
fn sessions_cannot_occupy_external_event_keys() {
    // 审计第 7 项：会话先占用 external:fake:e3，之后轮询 e3 不落账，游标照样前进。
    let mut s = setup();
    let (_, token) = s
        .kernel
        .start_session(StartSession {
            seat: Seat::Operator,
            scope: s.goal.clone(),
            runner: "manual".into(),
            model: "test".into(),
        })
        .unwrap();
    let err = s
        .kernel
        .checkpoint(
            &token,
            NewCheckpoint {
                situation: "占键".into(),
                next_action: "看看".into(),
                ..Default::default()
            },
            WriteOpts {
                idempotency_key: Some("external:fake:e3".into()),
            },
        )
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    let evs = s.host.poll(&s.kernel, &s.goal).unwrap();
    assert!(evs.iter().any(|e| e.payload["id"] == "e3"));
}

#[test]
fn conflicting_external_event_rolls_back_batch() {
    let s = setup();
    let ev = |id: &str, kind: ExternalKind| WatchEvent {
        id: id.into(),
        kind,
        external_ref: "fake://x".into(),
        change: None,
        head_sha: None,
        actor: ExternalActor {
            account: "robot".into(),
        },
        body: None,
        data: Value::Null,
        occurred_at: None,
    };
    let t = trust(true);
    s.kernel
        .record_observations(
            &t,
            &s.goal,
            None,
            PollResult {
                events: vec![ev("x1", ExternalKind::CheckCompleted)],
                cursor: Some("k1".into()),
            },
        )
        .unwrap();
    // 同一个事件 ID 换了类型：冲突，整批回滚（x2 也不落账），游标不动。
    let err = s
        .kernel
        .record_observations(
            &t,
            &s.goal,
            Some("k1"),
            PollResult {
                events: vec![
                    ev("x2", ExternalKind::IssueOpened),
                    ev("x1", ExternalKind::ChangeMerged),
                ],
                cursor: Some("k2".into()),
            },
        )
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert_eq!(
        s.kernel.watch_cursor("fake").unwrap().as_deref(),
        Some("k1")
    );
    let n = s
        .kernel
        .events(Some(&s.goal), None, 100)
        .unwrap()
        .iter()
        .filter(|e| e.kind == kinds::EXTERNAL_OBSERVED)
        .count();
    assert_eq!(n, 1);
}

#[test]
fn pushed_events_survive_failed_recording() {
    // 审计第 13 项：推送事件首次落账失败，重试时消失。
    let mut s = setup();
    assert!(s.host.poll(&s.kernel, "G-999").is_err());
    assert_eq!(s.kernel.watch_cursor("fake").unwrap(), None);
    let evs = s.host.poll(&s.kernel, &s.goal).unwrap();
    assert!(
        evs.iter().any(|e| e.payload["id"] == "e0"),
        "推送的 e0 丢了"
    );
    assert!(s.host.proc.pushed().is_empty(), "落账后应确认推送事件");
}

#[test]
fn stale_poll_cannot_move_cursor_back() {
    // 审计第 13 项：两次轮询从同一游标出发，旧的后提交，把游标改回旧值。
    let s = setup();
    let t = trust(true);
    let batch = |c: &str| PollResult {
        events: vec![],
        cursor: Some(c.into()),
    };
    s.kernel
        .record_observations(&t, &s.goal, None, batch("new"))
        .unwrap();
    let err = s
        .kernel
        .record_observations(&t, &s.goal, None, batch("old"))
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidState);
    assert_eq!(
        s.kernel.watch_cursor("fake").unwrap().as_deref(),
        Some("new")
    );
}

#[test]
fn rate_limited_effect_is_retried_after_backoff_then_recorded() {
    // 审计 004 B5：限流退避后重试同一申请（重试前内核再核一遍），用完次数才记失败。
    let mut s = setup();
    s.host = s.host.with_retry(zero_wait(2));
    let actor = Actor::Kernel {
        component: "test".into(),
    };
    let mut r = req(EffectKind::ChangeOpen, None);
    r.params = json!({ "rate_limit_times": 2 });
    let st = s.host.effect(&s.kernel, &actor, &s.goal, r).unwrap();
    assert_eq!(st.status, EffectStatus::Executed);
    let lines = log_lines(&s);
    assert_eq!(
        lines,
        ["limited E-1", "limited E-1", "change.open E-1"],
        "同一申请重试，不新开"
    );

    let mut r = req(EffectKind::ChangeOpen, None);
    r.params = json!({ "rate_limit_times": 5 });
    assert!(s.host.effect(&s.kernel, &actor, &s.goal, r).is_err());
    let st = s.kernel.effect("E-2").unwrap();
    assert_eq!(st.status, EffectStatus::Failed);
    let failed = s
        .kernel
        .events(Some(&s.goal), None, 10_000)
        .unwrap()
        .into_iter()
        .find(|e| e.kind == kinds::EFFECT_FAILED)
        .unwrap();
    assert_eq!(failed.payload["kind"], "rate_limited");
    assert_eq!(
        log_lines(&s).iter().filter(|l| *l == "limited E-2").count(),
        3
    );
    // 审计 005 E5：每次失败都落账；重试过的两次是 attempt_failed，最后一次是 failed，写明为什么停。
    assert_eq!(s.kernel.effect_attempts_failed("E-1").unwrap(), 2);
    assert_eq!(s.kernel.effect_attempts_failed("E-2").unwrap(), 2);
    assert_eq!(failed.payload["detail"]["stopped"], "自动重试次数已用完");
    assert_eq!(failed.payload["detail"]["attempt"], 3);
}

fn zero_wait(attempts: u32) -> RetryPolicy {
    RetryPolicy {
        attempts,
        wait: Duration::ZERO,
        max_wait: Duration::from_secs(5),
        max_total: Duration::from_secs(5),
    }
}

fn failed_payload(s: &Setup, id: &str) -> serde_json::Value {
    s.kernel
        .events(Some(&s.goal), None, 10_000)
        .unwrap()
        .into_iter()
        .find(|e| e.kind == kinds::EFFECT_FAILED && e.payload["id"] == id)
        .map(|e| e.payload)
        .unwrap()
}

fn kernel_actor() -> Actor {
    Actor::Kernel {
        component: "test".into(),
    }
}

#[test]
fn effects_not_declared_retry_safe_are_not_retried() {
    // 审计 005 E5：change.comment 没在 retry_safe 里，限流一次就落失败，不再发第二次。
    let mut s = setup();
    s.host = s.host.with_retry(zero_wait(2));
    let mut r = req(EffectKind::ChangeComment, Some("fake://changes/7"));
    r.params = json!({ "rate_limit_times": 1 });
    let st = s
        .host
        .effect(&s.kernel, &kernel_actor(), &s.goal, r)
        .unwrap();
    assert_eq!(st.status, EffectStatus::AwaitingPrincipal);
    let id = "E-1";
    s.kernel.approve_effect(id, None).unwrap();
    assert!(s.host.execute_approved(&s.kernel, id).is_err());
    assert_eq!(log_lines(&s), ["limited E-1"], "只发了一次");
    assert_eq!(s.kernel.effect(id).unwrap().status, EffectStatus::Failed);
    let f = failed_payload(&s, id);
    assert_eq!(f["kind"], "rate_limited");
    assert!(
        f["detail"]["stopped"]
            .as_str()
            .unwrap()
            .contains("没有声明")
    );
    assert_eq!(s.kernel.effect_attempts_failed(id).unwrap(), 0);
}

#[test]
fn long_retry_after_is_not_waited_and_blocks_until_reset() {
    // 审计 005 E5：Retry-After 超过单次上限就不等，落失败并写明下次允许执行的时间；
    // 那之前不再调用插件执行别的申请。
    let mut s = setup();
    s.host = s.host.with_retry(zero_wait(2));
    let mut r = req(EffectKind::ChangeOpen, None);
    r.params = json!({ "rate_limit_times": 1, "rate_limit_retry_after": 3600 });
    let before = SystemClock.now();
    assert!(
        s.host
            .effect(&s.kernel, &kernel_actor(), &s.goal, r)
            .is_err()
    );
    let f = failed_payload(&s, "E-1");
    assert_eq!(f["detail"]["stopped"], "需要的等待超过单次上限");
    assert_eq!(f["detail"]["wait_ms"], 3_600_000);
    assert!(f["detail"]["retry_at"].as_i64().unwrap() >= before + 3_600_000);

    let st = s.host.effect(
        &s.kernel,
        &kernel_actor(),
        &s.goal,
        req(EffectKind::ChangeOpen, None),
    );
    assert!(st.unwrap_err().message.contains("限流中"));
    assert_eq!(log_lines(&s), ["limited E-1"], "限流恢复前不调用插件");
    assert_eq!(
        s.kernel.effect("E-2").unwrap().status,
        EffectStatus::Approved
    );
}

#[test]
fn reset_time_is_used_when_no_retry_after() {
    // 没有 Retry-After、有额度恢复时间（Unix 秒）：按恢复时间算等待，超过上限同样不等。
    let mut s = setup();
    s.host = s.host.with_retry(zero_wait(2));
    let reset = SystemClock.now() / 1000 + 7200;
    let mut r = req(EffectKind::ChangeOpen, None);
    r.params =
        json!({ "rate_limit_times": 1, "rate_limit_retry_after": null, "rate_limit_reset": reset });
    assert!(
        s.host
            .effect(&s.kernel, &kernel_actor(), &s.goal, r)
            .is_err()
    );
    let f = failed_payload(&s, "E-1");
    assert!(f["detail"]["wait_ms"].as_u64().unwrap() > 7_000_000);
    assert_eq!(f["detail"]["stopped"], "需要的等待超过单次上限");
}

#[test]
fn backoff_wait_can_be_cancelled() {
    // 审计 005 E5：等待可被 Ctrl-C 取消：取消后不再发请求，落失败写明取消。
    let mut s = setup();
    let cancel = Arc::new(std::sync::atomic::AtomicBool::new(true));
    s.host = s
        .host
        .with_retry(RetryPolicy {
            attempts: 2,
            wait: Duration::from_secs(30),
            max_wait: Duration::from_secs(60),
            max_total: Duration::from_secs(60),
        })
        .with_cancel(cancel);
    let mut r = req(EffectKind::ChangeOpen, None);
    r.params = json!({ "rate_limit_times": 5, "rate_limit_retry_after": 30 });
    let t = std::time::Instant::now();
    assert!(
        s.host
            .effect(&s.kernel, &kernel_actor(), &s.goal, r)
            .is_err()
    );
    assert!(t.elapsed() < Duration::from_secs(5), "没有傻等");
    assert_eq!(log_lines(&s), ["limited E-1"]);
    let f = failed_payload(&s, "E-1");
    assert_eq!(f["detail"]["stopped"], "等待被取消");
    assert_eq!(s.kernel.effect_attempts_failed("E-1").unwrap(), 1);
}

#[test]
fn total_wait_cap_stops_retries() {
    // 累计等待会超过总上限就停（单次 1 秒、总上限 1 秒：等一次后第二次不再等）。
    let mut s = setup();
    s.host = s.host.with_retry(RetryPolicy {
        attempts: 5,
        wait: Duration::from_secs(1),
        max_wait: Duration::from_secs(1),
        max_total: Duration::from_secs(1),
    });
    let mut r = req(EffectKind::ChangeOpen, None);
    r.params = json!({ "rate_limit_times": 5, "rate_limit_retry_after": 1 });
    assert!(
        s.host
            .effect(&s.kernel, &kernel_actor(), &s.goal, r)
            .is_err()
    );
    assert_eq!(log_lines(&s), ["limited E-1", "limited E-1"]);
    assert_eq!(
        failed_payload(&s, "E-1")["detail"]["stopped"],
        "累计等待会超过总上限"
    );
}

#[test]
fn retry_count_survives_restart_via_ledger() {
    // 审计 005 E5：重试次数按账本里的逐次失败记录计，换一个宿主（重启）不清零。
    let mut s = setup();
    s.host = s.host.with_retry(zero_wait(2));
    let mut r = req(EffectKind::ChangeOpen, None);
    r.params = json!({ "rate_limit_times": 9 });
    let st = s
        .kernel
        .request_effect(&kernel_actor(), &s.goal, r)
        .unwrap();
    assert_eq!(st.status, EffectStatus::Approved);
    for _ in 0..2 {
        s.kernel
            .record_effect_attempt_failed(&st.record.id, "限流（上一个进程）", json!({}))
            .unwrap();
    }
    assert!(s.host.execute_approved(&s.kernel, &st.record.id).is_err());
    assert_eq!(log_lines(&s), [format!("limited {}", st.record.id)]);
    assert_eq!(
        failed_payload(&s, &st.record.id)["detail"]["stopped"],
        "自动重试次数已用完"
    );
}

#[test]
fn rate_limit_wait_survives_restart_via_ledger() {
    // 审计 006 H2：上一个进程记下的限流等待还没到期，换一个宿主（重启）也不立即重试。
    let mut s = setup();
    s.host = s.host.with_retry(zero_wait(2));
    let mut r = req(EffectKind::ChangeOpen, None);
    r.params = json!({ "rate_limit_times": 1, "rate_limit_retry_after": 3600 });
    assert!(
        s.host
            .effect(&s.kernel, &kernel_actor(), &s.goal, r)
            .is_err()
    );
    assert!(s.kernel.plugin_retry_at("fake").unwrap().is_some());
    let mut restarted = PluginHost::start(config(&s.log, "fake", "fake", true))
        .unwrap()
        .with_retry(zero_wait(2));
    let st = restarted.effect(
        &s.kernel,
        &kernel_actor(),
        &s.goal,
        req(EffectKind::ChangeOpen, None),
    );
    assert!(st.unwrap_err().message.contains("限流中"));
    assert_eq!(
        log_lines(&s),
        ["limited E-1"],
        "重启后限流恢复前也不调用插件"
    );
    assert_eq!(
        s.kernel.effect("E-2").unwrap().status,
        EffectStatus::Approved
    );
}

#[test]
fn expired_wait_does_not_block_and_total_wait_spans_restarts() {
    // 审计 006 H2：账本里的等待已到期就不挡；累计等待把上一个进程等过的算进去。
    let mut s = setup();
    let mut r = req(EffectKind::ChangeOpen, None);
    r.params = json!({ "rate_limit_times": 9, "rate_limit_retry_after": 1 });
    let st = s
        .kernel
        .request_effect(&kernel_actor(), &s.goal, r)
        .unwrap();
    let past = SystemClock.now() - 1_000;
    s.kernel
        .record_effect_attempt_failed(
            &st.record.id,
            "限流（上一个进程）",
            json!({ "kind": "rate_limited", "wait_ms": 1000, "retry_at": past }),
        )
        .unwrap();
    assert_eq!(s.kernel.effect_waited_ms(&st.record.id).unwrap(), 1000);
    s.host = s.host.with_retry(RetryPolicy {
        attempts: 5,
        wait: Duration::from_secs(1),
        max_wait: Duration::from_secs(1),
        max_total: Duration::from_millis(1500),
    });
    let t = std::time::Instant::now();
    assert!(s.host.execute_approved(&s.kernel, &st.record.id).is_err());
    assert!(t.elapsed() < Duration::from_millis(900), "不该再等");
    assert_eq!(log_lines(&s), [format!("limited {}", st.record.id)]);
    assert_eq!(
        failed_payload(&s, &st.record.id)["detail"]["stopped"],
        "累计等待会超过总上限"
    );
}

#[test]
fn halt_on_effect_error_stops_further_writes() {
    // 审计 005 E5：--halt-on-effect-error：不自动重试，第一条失败后本轮后面的不执行，之后的轮次也不做事。
    let s = setup();
    let configs = vec![config(&s.log, "fake", "fake", true)];
    let mut w = Wiring::start(configs).unwrap().halt_on_effect_error();
    let mut ids = Vec::new();
    for _ in 0..2 {
        let mut r = req(EffectKind::ChangeOpen, None);
        r.params = json!({ "rate_limit_times": 9 });
        let st = s
            .kernel
            .request_effect(&kernel_actor(), &s.goal, r)
            .unwrap();
        assert_eq!(st.status, EffectStatus::Approved);
        ids.push(st.record.id);
    }
    let lines = w.round(&s.kernel);
    assert!(w.halted().is_some(), "{lines:?}");
    assert!(lines.iter().any(|l| l.contains("--halt-on-effect-error")));
    let limited: Vec<String> = log_lines(&s)
        .into_iter()
        .filter(|l| l.starts_with("limited"))
        .collect();
    assert_eq!(
        limited,
        [format!("limited {}", ids[0])],
        "只发了一次，第二条没执行"
    );
    assert_eq!(
        s.kernel.effect(&ids[1]).unwrap().status,
        EffectStatus::Approved
    );
    assert!(w.round(&s.kernel).is_empty(), "停下后不再做事");
    assert_eq!(
        s.kernel.effect(&ids[1]).unwrap().status,
        EffectStatus::Approved
    );
}
