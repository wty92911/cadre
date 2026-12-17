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
    _dir: tempfile::TempDir,
}

fn setup() -> Setup {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("executed.log");
    std::fs::write(&log, "").unwrap();
    let kernel = Kernel::in_memory(Default::default(), Arc::new(SystemClock)).unwrap();
    let goal = kernel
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
        .id;
    let env = vec![
        ("FAKE_PLUGIN_LOG".to_string(), log.display().to_string()),
        ("FAKE_TOKEN".to_string(), "t".to_string()),
    ];
    let host = PluginHost::start("python3", &[fixture()], &env, vec!["owner".into()])
        .expect("python3 必须可用：假插件用它跑");
    Setup {
        kernel,
        host,
        goal,
        log,
        _dir: dir,
    }
}

fn executed(s: &Setup) -> String {
    std::fs::read_to_string(&s.log).unwrap()
}

fn req(kind: EffectKind, target: Option<&str>) -> EffectRequest {
    EffectRequest {
        kind,
        plugin: "fake".into(),
        target: target.map(String::from),
        params: json!({}),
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
            actor: ExternalActor {
                account: "impostor".into(),
            },
            body: None,
            data: Value::Null,
            occurred_at: None,
        }],
    };
    let err = k
        .record_observations("fake", &g.id, &["owner".into()], poll)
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
