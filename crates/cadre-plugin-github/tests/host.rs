//! 端到端：真内核 + PluginHost 启动插件可执行文件，回放录制的响应（不访问网络）。

use std::sync::Arc;

use cadre_kernel::Kernel;
use cadre_plugin::{PluginConfig, PluginHost, Wiring};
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

// ------------------------------------------------- 审计 003 H2、H4：接线直接驱动真实插件

/// 真实插件进程的配置：回放 `fixture`，收到的请求记到 `log`。
fn wired_config(fixture: &str, log: &std::path::Path, extra: &[&str]) -> PluginConfig {
    let path = format!("{}/tests/fixtures/{fixture}", env!("CARGO_MANIFEST_DIR"));
    let mut args: Vec<String> = ["--repo", "acme/widgets", "--principal", "owner"]
        .map(String::from)
        .to_vec();
    args.extend(extra.iter().map(|a| a.to_string()));
    PluginConfig {
        program: env!("CARGO_BIN_EXE_cadre-plugin-github").into(),
        args,
        env: vec![
            ("GITHUB_TOKEN".to_string(), "tok".to_string()),
            ("CADRE_GITHUB_REPLAY".to_string(), path),
            (
                "CADRE_GITHUB_REPLAY_LOG".to_string(),
                log.display().to_string(),
            ),
        ],
        trust: PluginTrust {
            plugin: "github".into(),
            principals: vec!["owner".into()],
            attests_principal: true,
        },
    }
}

/// 插件实际发出的请求（方法、路径、正文）。
fn sent(log: &std::path::Path) -> Vec<serde_json::Value> {
    std::fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

fn git(repo: &std::path::Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.invalid",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .current_dir(repo)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn commit(repo: &std::path::Path, msg: &str) -> String {
    git(repo, &["commit", "-q", "--allow-empty", "-m", msg]);
    git(repo, &["rev-parse", "HEAD"])
}

/// 开一班、在仓库里提交、过闸门、交班。返回验收的提交。
fn pass_gate(k: &Kernel, c: &str, repo: &std::path::Path, msg: &str) -> String {
    let sha = commit(repo, msg);
    let (_, token) = k
        .start_session(StartSession {
            seat: Seat::Operator,
            scope: c.into(),
            runner: "test".into(),
            model: "test".into(),
        })
        .unwrap();
    let receipt = k
        .execute(
            &token,
            cadre_kernel::ExecRequest {
                cmd: "true".into(),
                cwd: repo.to_path_buf(),
                evidence: None,
            },
            cadre_kernel::ExecIo::discard(),
            WriteOpts::default(),
        )
        .unwrap();
    let claim = k
        .claim(
            &token,
            NewClaim {
                commitment: c.into(),
                sha: sha.clone(),
                base: None,
                receipts: vec![receipt.id],
                notes: String::new(),
            },
            WriteOpts::default(),
        )
        .unwrap();
    assert!(claim.gate.passed, "{:?}", claim.gate.failures);
    k.release(
        &token,
        NewCheckpoint {
            situation: "过闸门".into(),
            next_action: "等评审".into(),
            ..Default::default()
        },
    )
    .unwrap();
    sha
}

/// 有分支的承诺，和它所在的临时 git 仓库。
fn wired_setup() -> (Kernel, Id, tempfile::TempDir) {
    let (k, g) = kernel();
    let c = k
        .open_commitment_by(
            &Actor::Principal,
            NewCommitment {
                goal: g,
                title: "加功能".into(),
                traces_to: vec![],
                acceptance: Acceptance {
                    checks: vec![],
                    criteria: vec![],
                },
                risk: Risk::Low,
                branch: Some("cadre/G-1/C-1".into()),
            },
            WriteOpts::default(),
        )
        .unwrap()
        .id;
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("repo")).unwrap();
    git(&dir.path().join("repo"), &["init", "-q"]);
    (k, c, dir)
}

#[test]
fn wired_change_open_drives_real_plugin() {
    // 审计 003 H2：内核按协议传 branch，插件要 head/base，自动开 PR 必然失败。
    // 这里不用假插件：过闸门后跑一轮接线，真实插件进程发出开 PR 请求。
    let (k, c, dir) = wired_setup();
    let repo = dir.path().join("repo");
    let log = dir.path().join("requests.jsonl");
    // 没配 --base：基线取仓库默认分支。
    let mut wiring = Wiring::start(vec![wired_config("wired_open.json", &log, &[])]).unwrap();
    pass_gate(&k, &c, &repo, "第一版");
    let logs = wiring.round(&k);
    assert!(
        !logs
            .iter()
            .any(|l| l.contains("出错") || l.contains("失败")),
        "{logs:?}"
    );

    let reqs = sent(&log);
    let open = reqs
        .iter()
        .find(|r| r["method"] == "POST" && r["path"] == "/repos/acme/widgets/pulls")
        .unwrap_or_else(|| panic!("没有发出开 PR 请求：{reqs:?}"));
    assert_eq!(open["body"]["head"], "cadre/G-1/C-1");
    assert_eq!(open["body"]["base"], "main");
    assert!(
        open["body"]["title"].as_str().unwrap().starts_with(&c),
        "{open}"
    );
    assert_eq!(
        k.change_ref(&c).unwrap().as_deref(),
        Some("https://github.com/acme/widgets/pull/8")
    );
    let opened = k
        .effects()
        .unwrap()
        .into_iter()
        .find(|e| e.record.request.kind == EffectKind::ChangeOpen)
        .unwrap();
    assert!(matches!(
        opened.status,
        EffectStatus::Executed | EffectStatus::Observed
    ));
}

#[test]
fn rework_voids_pending_merge_and_no_merge_request_is_sent() {
    // 审计 003 H4：合并待拍板 → 评审要求返工 → 负责人批准旧申请 → 分支新增提交，
    // 修复前回放合并仍返回已执行。现在旧申请在返工时作废，批准被拒，插件不发合并请求。
    let (k, c, dir) = wired_setup();
    let repo = dir.path().join("repo");
    let log = dir.path().join("requests.jsonl");
    let mut wiring = Wiring::start(vec![wired_config(
        "wired_rework.json",
        &log,
        &["--base", "main"],
    )])
    .unwrap();

    let trust = PluginTrust {
        plugin: "github".into(),
        principals: vec!["owner".into()],
        attests_principal: true,
    };
    let review = |id: &str, verdict: &str, change: &str| {
        let cursor = k.watch_cursor("github").unwrap();
        k.record_routed_observations(
            &trust,
            cursor.as_deref(),
            PollResult {
                events: vec![WatchEvent {
                    id: id.into(),
                    kind: ExternalKind::ReviewSubmitted,
                    external_ref: change.into(),
                    // 评审按所属变更路由（审计 003 H3）：PR 链接末段是编号。
                    change: Some(cadre_plugin_github::change_key(
                        "acme/widgets",
                        change.rsplit('/').next().unwrap().parse().unwrap(),
                    )),
                    head_sha: None,
                    actor: ExternalActor {
                        account: "reviewer".into(),
                    },
                    body: Some("评审意见".into()),
                    data: json!({ "verdict": verdict }),
                    occurred_at: None,
                }],
                cursor: cursor.clone(),
            },
        )
        .unwrap()
    };

    // 1. 过闸门 → 开 PR。
    let sha = pass_gate(&k, &c, &repo, "第一版");
    wiring.round(&k);
    let change = k.change_ref(&c).unwrap().expect("应开出 PR");

    // 2. 评审通过 → 合并进待拍板，绑定这次验收的提交。
    review("gh-event:review-1", "approve", &change);
    let logs = wiring.round(&k);
    assert!(logs.iter().any(|l| l.starts_with("! ")), "{logs:?}");
    let pending = k.awaiting_effects().unwrap();
    assert_eq!(pending.len(), 1);
    let merge = pending[0].record.clone();
    assert_eq!(merge.request.kind, EffectKind::GitMerge);
    assert_eq!(merge.request.params["sha"], sha.as_str());

    // 3. 评审要求返工：承诺回到进行中，未执行的合并申请作废。
    let routed = review("gh-event:review-2", "request_changes", &change);
    assert!(routed.wakes[0].reopened);
    assert_eq!(k.commitment(&c).unwrap().status, CommitmentStatus::Active);
    assert_eq!(k.effect(&merge.id).unwrap().status, EffectStatus::Rejected);
    assert!(k.awaiting_effects().unwrap().is_empty());

    // 4. 负责人批准旧申请：拒绝并说明。
    let e = k.approve_effect(&merge.id, Some("可以合")).unwrap_err();
    assert!(e.to_string().contains("已作废"), "{e}");
    assert!(
        e.to_string().contains("返工") || e.to_string().contains("进行中"),
        "{e}"
    );

    // 5. 分支新增提交（没有重新过闸门），再跑一轮：不发合并请求。
    commit(&repo, "返工中");
    wiring.round(&k);
    assert_eq!(k.effect(&merge.id).unwrap().status, EffectStatus::Rejected);
    let reqs = sent(&log);
    assert!(
        !reqs
            .iter()
            .any(|r| r["path"].as_str().unwrap().ends_with("/merge")),
        "不应发出合并请求：{reqs:?}"
    );
    // 回放刚好用完：三轮轮询 + 开 PR + 观察，没有多余请求。
    assert_eq!(reqs.len(), 8, "{reqs:?}");
}

/// 开一个承诺并让它过闸门（已验收），返回承诺 ID。
fn verified_commitment(k: &Kernel, g: &str, repo: &std::path::Path) -> Id {
    let c = k
        .open_commitment_by(
            &Actor::Principal,
            NewCommitment {
                goal: g.into(),
                title: "加一个功能".into(),
                traces_to: vec![],
                acceptance: Acceptance {
                    checks: vec![],
                    criteria: vec![],
                },
                risk: Risk::Low,
                branch: Some("feature".into()),
            },
            WriteOpts::default(),
        )
        .unwrap()
        .id;
    git(repo, &["init", "-q"]);
    git(repo, &["commit", "-q", "--allow-empty", "-m", "第一版"]);
    let sha = git(repo, &["rev-parse", "HEAD"]);
    let (_, token) = k
        .start_session(StartSession {
            seat: Seat::Operator,
            scope: c.clone(),
            runner: "test".into(),
            model: "test".into(),
        })
        .unwrap();
    let receipt = k
        .execute(
            &token,
            cadre_kernel::ExecRequest {
                cmd: "true".into(),
                cwd: repo.to_path_buf(),
                evidence: None,
            },
            cadre_kernel::ExecIo::discard(),
            WriteOpts::default(),
        )
        .unwrap();
    let claim = k
        .claim(
            &token,
            NewClaim {
                commitment: c.clone(),
                sha,
                base: None,
                receipts: vec![receipt.id],
                notes: String::new(),
            },
            WriteOpts::default(),
        )
        .unwrap();
    assert!(claim.gate.passed, "{:?}", claim.gate.failures);
    k.release(
        &token,
        NewCheckpoint {
            situation: "过闸门".into(),
            next_action: "等评审".into(),
            ..Default::default()
        },
    )
    .unwrap();
    c
}

#[test]
fn h3_review_and_check_route_by_change_and_head() {
    // 审计 003 H3：预登记 PR #7，首轮夹具里 PR 的评审、行评、同一 head 的失败检查都要送到承诺。
    let dir = tempfile::tempdir().unwrap();
    let (k, g) = kernel();
    let c = verified_commitment(&k, &g, dir.path());
    let open = k
        .request_effect(
            &Actor::Principal,
            &c,
            EffectRequest {
                kind: EffectKind::ChangeOpen,
                plugin: "github".into(),
                target: None,
                params: json!({ "head": "feature", "base": "main", "title": "加一个功能" }),
            },
        )
        .unwrap();
    k.record_effect_executed(
        &open.record.id,
        EffectOutcome {
            external_ref: Some("https://github.com/acme/widgets/pull/7".into()),
            change: Some("acme/widgets#7".into()),
            detail: json!({ "number": 7 }),
        },
    )
    .unwrap();
    assert_eq!(k.commitment(&c).unwrap().status, CommitmentStatus::Verified);
    assert_eq!(k.watch_cursor("github").unwrap(), None);

    let mut h = host("poll_first.json");
    let polled = h.poll_routed(&k).unwrap();

    let observed: Vec<serde_json::Value> = k
        .events(Some(&c), None, 10_000)
        .unwrap()
        .into_iter()
        .filter(|e| e.kind == kinds::EXTERNAL_OBSERVED)
        .map(|e| e.payload)
        .collect();
    let ids: Vec<&str> = observed.iter().map(|p| p["id"].as_str().unwrap()).collect();
    // PR 已开、行评、评审（及负责人动作）、同 head 的失败检查。
    assert_eq!(
        ids,
        [
            "gh-event:1001",
            "gh-event:1002",
            "gh-event:1003",
            "gh-event:1003:principal",
            "gh-check-run:9001",
        ]
    );
    // 无关的：议题评论、推到 main 的负责人推送、main 上的工作流运行（head 不同）。
    assert_eq!(polled.unrouted, 3);
    assert_eq!(polled.recorded.len(), 5);
    // 失败检查按机制重开承诺并发 actionable 消息。
    assert!(
        polled
            .wakes
            .iter()
            .any(|w| w.kind == ExternalKind::CheckCompleted && w.reopened),
        "{:?}",
        polled.wakes
    );
    assert_eq!(k.commitment(&c).unwrap().status, CommitmentStatus::Active);
    assert!(
        k.events(Some(&c), None, 10_000)
            .unwrap()
            .iter()
            .any(|e| e.kind == kinds::MESSAGE_SENT && e.payload["kind"] == "actionable")
    );
    // 处理完才推进游标。
    assert!(k.watch_cursor("github").unwrap().unwrap().contains("1005"));
}

#[test]
fn h3_check_on_stale_head_is_not_routed() {
    // 承诺的 head 已推进（PR 有新提交），旧 head 上的失败检查不再影响承诺。
    let dir = tempfile::tempdir().unwrap();
    let (k, g) = kernel();
    let c = verified_commitment(&k, &g, dir.path());
    let open = k
        .request_effect(
            &Actor::Principal,
            &c,
            EffectRequest {
                kind: EffectKind::ChangeOpen,
                plugin: "github".into(),
                target: None,
                params: json!({}),
            },
        )
        .unwrap();
    k.record_effect_executed(
        &open.record.id,
        EffectOutcome {
            external_ref: Some("https://github.com/acme/widgets/pull/7".into()),
            change: Some("acme/widgets#7".into()),
            detail: json!({ "number": 7 }),
        },
    )
    .unwrap();
    let trust = PluginTrust {
        plugin: "github".into(),
        principals: vec!["owner".into()],
        attests_principal: true,
    };
    let ev = |id: &str, kind: ExternalKind, sha: &str, data: serde_json::Value| WatchEvent {
        id: id.into(),
        kind,
        external_ref: format!("https://github.com/acme/widgets/x/{id}"),
        change: (kind != ExternalKind::CheckCompleted).then(|| "acme/widgets#7".into()),
        head_sha: Some(sha.into()),
        actor: ExternalActor {
            account: "bot".into(),
        },
        body: None,
        data,
        occurred_at: None,
    };
    let polled = k
        .record_routed_observations(
            &trust,
            None,
            PollResult {
                events: vec![
                    ev("u1", ExternalKind::ChangeUpdated, "new222", json!({})),
                    ev(
                        "k1",
                        ExternalKind::CheckCompleted,
                        "old111",
                        json!({ "conclusion": "failure" }),
                    ),
                ],
                cursor: Some("c1".into()),
            },
        )
        .unwrap();
    assert_eq!(polled.recorded.len(), 1);
    assert_eq!(polled.unrouted, 1);
    assert_eq!(k.commitment(&c).unwrap().status, CommitmentStatus::Verified);
    assert_eq!(k.watch_cursor("github").unwrap().as_deref(), Some("c1"));
}
