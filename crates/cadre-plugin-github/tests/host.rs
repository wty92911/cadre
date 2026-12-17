//! 端到端：真内核 + PluginHost 启动插件可执行文件，回放录制的响应（不访问网络）。

use std::sync::Arc;

use cadre_kernel::Kernel;
use cadre_plugin::{PluginConfig, PluginHost};
use cadre_types::*;
use serde_json::json;

fn host(fixture: &str) -> PluginHost {
    let path = format!("{}/tests/fixtures/{fixture}", env!("CARGO_MANIFEST_DIR"));
    let env = vec![
        ("GITHUB_TOKEN".to_string(), "tok".to_string()),
        ("CADRE_GITHUB_REPLAY".to_string(), path),
    ];
    let args = ["--repo", "acme/widgets", "--principal", "owner"].map(String::from);
    // GitHub 的作者账号来自平台 API 认证，配置为可证明账号的插件（协议 §8）。
    PluginHost::start(PluginConfig {
        program: env!("CARGO_BIN_EXE_cadre-plugin-github").into(),
        args: args.to_vec(),
        env,
        trust: PluginTrust {
            plugin: "github".into(),
            principals: vec!["owner".into()],
            attests_principal: true,
        },
    })
    .unwrap()
}

fn kernel() -> (Kernel, Id) {
    let k = Kernel::in_memory(Default::default(), Arc::new(SystemClock)).unwrap();
    let g = k
        .create_goal(
            &Actor::Principal,
            NewGoal {
                title: "插件".into(),
                intent: "接 GitHub".into(),
                charter: String::new(),
                mode: GoalMode::Deliver,
                parent: None,
                project: None,
            },
            WriteOpts::default(),
        )
        .unwrap()
        .id;
    (k, g)
}

#[test]
fn poll_lands_events_with_taint_from_kernel() {
    let (k, g) = kernel();
    let mut h = host("poll_first.json");
    assert_eq!(h.description().id, "github");
    let evs = h.poll(&k, &g).unwrap();
    assert_eq!(evs.len(), 8);
    let untrusted = evs
        .iter()
        .filter(|e| matches!(e.taint, Taint::Untrusted { .. }))
        .count();
    // 只有负责人账号的 4 条可信：评审、两条 principal.acted、负责人触发的工作流运行。
    let trusted_accounts: Vec<String> = evs
        .iter()
        .filter(|e| matches!(e.taint, Taint::Trusted))
        .map(|e| e.payload["actor"]["account"].as_str().unwrap().to_string())
        .collect();
    assert!(trusted_accounts.iter().all(|a| a == "owner"));
    assert_eq!(trusted_accounts.len(), 4);
    assert_eq!(untrusted + trusted_accounts.len(), 8);
    assert!(k.watch_cursor("github").unwrap().unwrap().contains("1005"));
}

#[test]
fn poll_error_keeps_cursor() {
    let (k, g) = kernel();
    let mut h = host("poll_rate_limited.json");
    let e = h.poll(&k, &g).unwrap_err();
    assert!(e.to_string().contains("403"), "{e}");
    assert_eq!(k.watch_cursor("github").unwrap(), None);
}

#[test]
fn gated_effect_executes_only_after_gate() {
    let (k, g) = kernel();
    let mut h = host("effects.json");
    let st = h
        .effect(
            &k,
            &Actor::Principal,
            &g,
            EffectRequest {
                kind: EffectKind::ChangeOpen,
                plugin: "github".into(),
                target: None,
                params: json!({"branch": "cadre/G-6/C-14", "base": "main", "title": "C-14"}),
            },
        )
        .unwrap();
    assert_eq!(st.status, EffectStatus::Executed);
    // git.merge 默认 ask：只进待拍板，不调用插件（回放下一条是评论，若被调用会对不上）。
    let st = h
        .effect(
            &k,
            &Actor::Principal,
            &g,
            EffectRequest {
                kind: EffectKind::GitMerge,
                plugin: "github".into(),
                target: Some("8".into()),
                params: json!({}),
            },
        )
        .unwrap();
    assert_eq!(st.status, EffectStatus::AwaitingPrincipal);
}
