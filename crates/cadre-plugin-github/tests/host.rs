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
                params: json!({ "base": "main" }),
            },
        )
        .unwrap();
    assert_eq!(st.status, EffectStatus::AwaitingPrincipal);
}

// ------------------------------------------------- 审计 003 H2、H4：接线直接驱动真实插件

/// 真实插件进程的配置：回放 `fixture`，收到的请求记到 `log`。
fn wired_config(fixture: &str, log: &std::path::Path, extra: &[&str]) -> PluginConfig {
    let path = format!("{}/tests/fixtures/{fixture}", env!("CARGO_MANIFEST_DIR"));
    wired_config_at(std::path::Path::new(&path), log, extra)
}

/// 同 [`wired_config`]，回放给定路径的文件。
fn wired_config_at(path: &std::path::Path, log: &std::path::Path, extra: &[&str]) -> PluginConfig {
    let mut args: Vec<String> = ["--repo", "acme/widgets", "--principal", "owner"]
        .map(String::from)
        .to_vec();
    args.extend(extra.iter().map(|a| a.to_string()));
    PluginConfig {
        program: env!("CARGO_BIN_EXE_cadre-plugin-github").into(),
        args,
        env: vec![
            ("GITHUB_TOKEN".to_string(), "tok".to_string()),
            (
                "CADRE_GITHUB_REPLAY".to_string(),
                path.display().to_string(),
            ),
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
    gate_head(k, c, repo);
    sha
}

/// 开一班、对仓库当前的 HEAD 跑验收并过闸门、交班。
fn gate_head(k: &Kernel, c: &str, repo: &std::path::Path) {
    let sha = git(repo, &["rev-parse", "HEAD"]);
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
    // 评审带所指提交（审计 005 E6：缺提交的 approve 不产生合并申请）。
    let review = |id: &str, verdict: &str, change: &str, sha: &str| {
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
                    head_sha: Some(sha.into()),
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
    review("gh-event:review-1", "approve", &change, &sha);
    let logs = wiring.round(&k);
    assert!(logs.iter().any(|l| l.starts_with("! ")), "{logs:?}");
    let pending = k.awaiting_effects().unwrap();
    assert_eq!(pending.len(), 1);
    let merge = pending[0].record.clone();
    assert_eq!(merge.request.kind, EffectKind::GitMerge);
    assert_eq!(merge.request.params["sha"], sha.as_str());

    // 3. 评审要求返工：承诺回到进行中，未执行的合并申请作废。
    let routed = review("gh-event:review-2", "request_changes", &change, &sha);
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
    // 审计 005 E3：没挂到承诺上的事件落账可查，带来源和原因。
    assert_eq!(polled.unrouted_records.len(), 3);
    assert!(
        polled
            .unrouted_records
            .iter()
            .all(|u| u.source == "github" && !u.reason.is_empty() && !u.event_id.is_empty())
    );
    assert_eq!(k.unrouted(None).unwrap().len(), 3);
    assert_eq!(polled.recorded.len(), 5);
    // 夹具里 PR 的 head（aaa111）不是验收的提交：PR 已开这条就按 head 漂移重开承诺（C-32）；
    // 同 head 的失败检查照常落账，承诺已在进行中，不再重开，仍发 actionable 消息要求返工。
    let reopened: Vec<ExternalKind> = polled
        .wakes
        .iter()
        .filter(|w| w.reopened)
        .map(|w| w.kind)
        .collect();
    assert_eq!(reopened, [ExternalKind::ChangeOpened], "{:?}", polled.wakes);
    assert_eq!(k.commitment(&c).unwrap().status, CommitmentStatus::Active);
    let actionable = k
        .events(Some(&c), None, 10_000)
        .unwrap()
        .iter()
        .filter(|e| e.kind == kinds::MESSAGE_SENT && e.payload["kind"] == "actionable")
        .count();
    assert_eq!(actionable, 2);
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
    // 承诺因为 head 离开验收提交而重开（C-32），不是因为旧 head 上的失败检查。
    assert_eq!(polled.wakes.len(), 1);
    assert_eq!(polled.wakes[0].kind, ExternalKind::ChangeUpdated);
    assert!(polled.wakes[0].reopened);
    assert_eq!(k.commitment(&c).unwrap().status, CommitmentStatus::Active);
    let reason = k
        .events(Some(&c), None, 10_000)
        .unwrap()
        .into_iter()
        .rev()
        .find(|e| e.kind == kinds::COMMITMENT_UPDATED && e.payload.get("status").is_some())
        .map(|e| e.payload)
        .unwrap();
    assert_eq!(reason["drift_head"], "new222");
    assert_eq!(k.watch_cursor("github").unwrap().as_deref(), Some("c1"));
}

#[test]
fn e2_checks_keep_platform_pr_link_and_do_not_rework_by_sha() {
    // 审计 005 E2：同一 SHA 上，别的分支的 job（没有 PR 关联、没有分支）、关联 PR 99 的 job 和运行、
    // 推到别的分支的运行都不重开 PR 7 的承诺；只有平台关联到 PR 7 的那条失败运行重开。
    let dir = tempfile::tempdir().unwrap();
    let (k, g) = kernel();
    let c = verified_commitment(&k, &g, dir.path());
    let sha = git(dir.path(), &["rev-parse", "HEAD"]);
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
            detail: json!({ "number": 7, "base": "main" }),
        },
    )
    .unwrap();
    let fixtures = tempfile::tempdir().unwrap();
    let path = render_fixture("poll_attribution.json", fixtures.path(), &[&sha]);
    let mut h = host_at(&path);
    let polled = h.poll_routed(&k).unwrap();
    let ids = observed_ids(&k, &c);
    assert_eq!(
        ids,
        ["gh-event:4001", "gh-workflow-run:603:1"],
        "{polled:?}"
    );
    assert_eq!(polled.unrouted, 4, "9101、9102、601、602 都不落到承诺上");
    let reopened: Vec<&str> = polled
        .wakes
        .iter()
        .filter(|w| w.reopened)
        .map(|w| w.kind.as_str())
        .collect();
    assert_eq!(reopened, ["check.completed"]);
    // 落账的那条带平台给的关联、来源分支和外部时间。
    let run = k
        .events(Some(&c), None, 10_000)
        .unwrap()
        .into_iter()
        .find(|e| e.kind == kinds::EXTERNAL_OBSERVED && e.payload["id"] == "gh-workflow-run:603:1")
        .unwrap()
        .payload;
    assert_eq!(run["change"], "acme/widgets#7");
    assert_eq!(run["data"]["branch"], "feature");
    assert!(run["occurred_at"].as_i64().is_some(), "{run}");
}

fn host_at(path: &std::path::Path) -> PluginHost {
    let env = vec![
        ("GITHUB_TOKEN".to_string(), "tok".to_string()),
        (
            "CADRE_GITHUB_REPLAY".to_string(),
            path.display().to_string(),
        ),
    ];
    let args = ["--repo", "acme/widgets", "--principal", "owner"].map(String::from);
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

// ------------------------------------------------- 闭环演练（C-31）

/// 渲染回放夹具：夹具里的提交写成 `@SHA1@` 这样的占位符（临时仓库每次生成的提交不同），
/// 换成真实提交后写到 `dir` 下，返回路径。
fn render_fixture(fixture: &str, dir: &std::path::Path, shas: &[&str]) -> std::path::PathBuf {
    let src = format!("{}/tests/fixtures/{fixture}", env!("CARGO_MANIFEST_DIR"));
    let mut text = std::fs::read_to_string(src).unwrap();
    for (i, sha) in shas.iter().enumerate() {
        text = text.replace(&format!("@SHA{}@", i + 1), sha);
    }
    assert!(!text.contains("@SHA"), "夹具里有没换掉的占位符");
    let out = dir.join(fixture);
    std::fs::write(&out, text).unwrap();
    out
}

/// 承诺上落账的外部事件 ID，按落账顺序。
fn observed_ids(k: &Kernel, c: &str) -> Vec<String> {
    k.events(Some(c), None, 10_000)
        .unwrap()
        .into_iter()
        .filter(|e| e.kind == kinds::EXTERNAL_OBSERVED)
        .map(|e| e.payload["id"].as_str().unwrap().to_string())
        .collect()
}

fn merges(k: &Kernel) -> Vec<EffectState> {
    k.effects()
        .unwrap()
        .into_iter()
        .filter(|e| e.record.request.kind == EffectKind::GitMerge)
        .collect()
}

fn merge_requests(log: &std::path::Path) -> Vec<serde_json::Value> {
    sent(log)
        .into_iter()
        .filter(|r| r["method"] == "PUT" && r["path"] == "/repos/acme/widgets/pulls/8/merge")
        .collect()
}

#[test]
fn closed_loop_drill_open_rework_regate_approve_merge_by_sha() {
    // 闭环演练：真内核 + Wiring + 真实插件进程，回放 tests/fixtures/wired_loop.json（不联网）。
    // 每次 wiring.round 是 serve 的一轮：轮询落账并唤醒 → 申请下一步副作用 → 执行已批准的 → 观察。
    let (k, c, dir) = wired_setup();
    let repo = dir.path().join("repo");
    let log = dir.path().join("requests.jsonl");
    // 三个提交：第一版、按评审返工、批准前别人又推的一个。先建好，夹具里要用到它们的 SHA。
    let sha1 = commit(&repo, "第一版");
    let sha2 = commit(&repo, "按评审返工");
    let sha3 = commit(&repo, "批准前又推了一个提交");
    let checkout = |sha: &str| git(&repo, &["checkout", "-q", "--detach", sha]);
    let fixture = render_fixture("wired_loop.json", dir.path(), &[&sha1, &sha2, &sha3]);
    let mut wiring =
        Wiring::start(vec![wired_config_at(&fixture, &log, &["--base", "main"])]).unwrap();
    let no_error = |logs: &[String]| {
        assert!(
            !logs
                .iter()
                .any(|l| l.contains("出错") || l.contains("失败")),
            "{logs:?}"
        );
    };

    // 1. 过闸门 → 自动开 PR，观察到 PR 存在。
    checkout(&sha1);
    gate_head(&k, &c, &repo);
    no_error(&wiring.round(&k));
    let reqs = sent(&log);
    let open = reqs
        .iter()
        .find(|r| r["method"] == "POST" && r["path"] == "/repos/acme/widgets/pulls")
        .unwrap_or_else(|| panic!("没有发出开 PR 请求：{reqs:?}"));
    assert_eq!(open["body"]["head"], "cadre/G-1/C-1");
    assert_eq!(open["body"]["base"], "main");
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
    assert_eq!(opened.status, EffectStatus::Observed);

    // 2. 回流：PR 已开、第一位评审 approve、同 head 的检查通过 → 合并进待拍板，绑定 sha1。
    let logs = wiring.round(&k);
    no_error(&logs);
    assert!(logs.iter().any(|l| l.starts_with("! ")), "{logs:?}");
    assert_eq!(
        observed_ids(&k, &c),
        ["gh-event:3001", "gh-event:3002", "gh-check-run:9001"]
    );
    let m1 = merges(&k);
    assert_eq!(m1.len(), 1);
    let m1 = m1[0].record.clone();
    assert_eq!(
        k.effect(&m1.id).unwrap().status,
        EffectStatus::AwaitingPrincipal
    );
    assert_eq!(m1.request.params["sha"], sha1.as_str());

    // 3. 第二位评审 request_changes 回流：承诺重开，未执行的合并申请作废，批准被拒。
    let logs = wiring.round(&k);
    no_error(&logs);
    assert!(logs.iter().any(|l| l.contains("已重开")), "{logs:?}");
    assert_eq!(k.commitment(&c).unwrap().status, CommitmentStatus::Active);
    assert_eq!(k.effect(&m1.id).unwrap().status, EffectStatus::Rejected);
    assert!(k.awaiting_effects().unwrap().is_empty());
    let e = k.approve_effect(&m1.id, Some("可以合")).unwrap_err();
    assert!(e.to_string().contains("已作废"), "{e}");
    assert!(
        k.events(Some(&c), None, 10_000)
            .unwrap()
            .iter()
            .any(|e| e.kind == kinds::MESSAGE_SENT && e.payload["kind"] == "actionable")
    );

    // 4. 返工提交 sha2 重新过闸门。回流：PR 同步到 sha2、同 head 的检查通过、评审 approve；
    //    旧 head sha1 上迟到的失败检查不路由、不重开承诺。合并进待拍板，绑定 sha2。
    checkout(&sha2);
    gate_head(&k, &c, &repo);
    let logs = wiring.round(&k);
    no_error(&logs);
    assert_eq!(k.commitment(&c).unwrap().status, CommitmentStatus::Verified);
    let ids = observed_ids(&k, &c);
    assert!(ids.contains(&"gh-check-run:9003".to_string()), "{ids:?}");
    assert!(ids.contains(&"gh-event:3005".to_string()), "{ids:?}");
    assert!(
        !ids.contains(&"gh-check-run:9002".to_string()),
        "旧 head 上的检查不该落到承诺上：{ids:?}"
    );
    let pending = k.awaiting_effects().unwrap();
    assert_eq!(pending.len(), 1);
    let m2 = pending[0].record.clone();
    assert_eq!(m2.request.kind, EffectKind::GitMerge);
    assert_eq!(m2.request.params["sha"], sha2.as_str());
    assert_eq!(
        m2.request.target.as_deref(),
        Some("https://github.com/acme/widgets/pull/8")
    );

    // 5. 反例：负责人批准前，别人往分支又推了 sha3（没有过闸门）。平台的事件接口有延迟，
    //    这一轮还没看到推送事件；申请仍绑定 sha2，批准成功。
    no_error(&wiring.round(&k));
    assert!(!observed_ids(&k, &c).contains(&"gh-event:3006".to_string()));
    assert_eq!(
        k.effect(&m2.id).unwrap().status,
        EffectStatus::AwaitingPrincipal
    );
    k.approve_effect(&m2.id, Some("可以合")).unwrap();

    // 6. 下一轮执行：插件按 sha2 请求合并，平台以 head 不符拒绝（409，插件归为 head_mismatch），
    //    副作用落 failed。
    let logs = wiring.round(&k);
    assert!(
        logs.iter()
            .any(|l| l.contains(&m2.id) && l.contains("执行失败")),
        "{logs:?}"
    );
    let st = k.effect(&m2.id).unwrap();
    assert_eq!(st.status, EffectStatus::Failed);
    let put = merge_requests(&log);
    assert_eq!(put.len(), 1);
    assert_eq!(put[0]["body"]["sha"], sha2.as_str());

    // 7. 合并被拒即自动重开（C-32）：承诺回到 active、带原因，发 actionable 消息，可以重新派工；
    //    不靠评审 request_changes，也不按旧验收重新申请合并。
    assert!(
        logs.iter().any(|l| l.contains("被平台拒绝，已重开")),
        "{logs:?}"
    );
    assert_eq!(k.commitment(&c).unwrap().status, CommitmentStatus::Active);
    let reopens = |k: &Kernel| -> Vec<serde_json::Value> {
        k.events(Some(&c), None, 10_000)
            .unwrap()
            .into_iter()
            .filter(|e| e.kind == kinds::COMMITMENT_UPDATED && e.payload["status"] == "active")
            .map(|e| e.payload)
            .collect()
    };
    let r = reopens(&k);
    assert_eq!(r.len(), 2, "第 3 步评审返工一次、这里合并被拒一次：{r:?}");
    assert!(
        r[1]["reason"].as_str().unwrap().contains("被平台拒绝"),
        "{r:?}"
    );
    assert!(r[1]["drift_head"].is_string(), "{r:?}");
    let actionable = |k: &Kernel| {
        k.events(Some(&c), None, 10_000)
            .unwrap()
            .iter()
            .filter(|e| e.kind == kinds::MESSAGE_SENT && e.payload["kind"] == "actionable")
            .count()
    };
    let before = actionable(&k);
    // 再跑一轮：迟到的推送事件（head 是 sha3）这时才到，照常落账；承诺已在进行中，不再重开。
    no_error(&wiring.round(&k));
    assert!(observed_ids(&k, &c).contains(&"gh-event:3006".to_string()));
    assert_eq!(k.effect(&m2.id).unwrap().status, EffectStatus::Failed);
    assert_eq!(merge_requests(&log).len(), 1);
    assert_eq!(merges(&k).len(), 2);
    assert!(k.awaiting_effects().unwrap().is_empty());
    assert_eq!(reopens(&k).len(), 2);
    assert_eq!(k.commitment(&c).unwrap().status, CommitmentStatus::Active);

    // 7′. 评审在 sha3 上 request_changes：只是一条返工消息，承诺已经重开过，不再重开。
    let logs = wiring.round(&k);
    no_error(&logs);
    assert!(!logs.iter().any(|l| l.contains("已重开")), "{logs:?}");
    assert_eq!(k.commitment(&c).unwrap().status, CommitmentStatus::Active);
    assert_eq!(reopens(&k).len(), 2);
    assert!(actionable(&k) > before);
    assert_eq!(k.effect(&m2.id).unwrap().status, EffectStatus::Failed);
    assert_eq!(merge_requests(&log).len(), 1);

    // 8. sha3 重新过闸门。回流：同 head 的检查通过、评审 approve。合并进待拍板，绑定 sha3。
    checkout(&sha3);
    gate_head(&k, &c, &repo);
    no_error(&wiring.round(&k));
    let ids = observed_ids(&k, &c);
    assert!(ids.contains(&"gh-check-run:9004".to_string()), "{ids:?}");
    assert!(ids.contains(&"gh-event:3008".to_string()), "{ids:?}");
    let pending = k.awaiting_effects().unwrap();
    assert_eq!(pending.len(), 1);
    let m3 = pending[0].record.clone();
    assert_eq!(m3.request.params["sha"], sha3.as_str());

    // 9. 负责人批准 → 下一轮执行，插件发出的合并请求带 sha3 → 观察到已合并。
    k.approve_effect(&m3.id, None).unwrap();
    assert_eq!(merge_requests(&log).len(), 1, "批准当下不执行，等下一轮");
    let logs = wiring.round(&k);
    no_error(&logs);
    let put = merge_requests(&log);
    assert_eq!(put.len(), 2);
    assert_eq!(put[1]["body"]["sha"], sha3.as_str());
    assert_eq!(k.effect(&m3.id).unwrap().status, EffectStatus::Observed);
    assert_eq!(k.effect(&m2.id).unwrap().status, EffectStatus::Failed);

    // 回放刚好用完：插件没有多发、也没有少发请求。
    assert_eq!(sent(&log).len(), 47, "合并前各读一次变更（审计 004 A3）");
}

// ------------------------------------------------- 审计 006 G2：歧义检查先暂停合并

#[test]
fn g2_ambiguous_check_on_bound_sha_sends_no_merge_first_round_or_after_restart() {
    // 真内核 + Wiring + 真实插件进程（回放，不联网），按试运行的开关跑：--halt-on-effect-error
    // 关掉自动重试、失败即停；--no-dispatch 只影响派工，接线这一层没有区别。
    // 已批准的合并，下一轮同 SHA 上来一条没有 PR 关联、没有分支的失败检查：本轮零合并请求，
    // 不当成执行失败停机；换一个进程重启后，没澄清之前仍然零合并请求。
    let (k, c, dir) = wired_setup();
    let repo = dir.path().join("repo");
    let log = dir.path().join("requests.jsonl");
    let sha1 = commit(&repo, "第一版");
    let first = render_fixture("g2_ambiguous_check.json", dir.path(), &[&sha1]);
    let mut wiring = Wiring::start(vec![wired_config_at(&first, &log, &["--base", "main"])])
        .unwrap()
        .halt_on_effect_error();
    gate_head(&k, &c, &repo);
    wiring.round(&k);
    let logs = wiring.round(&k);
    let pending = k.awaiting_effects().unwrap();
    assert_eq!(pending.len(), 1, "{logs:?}");
    let m = pending[0].record.id.clone();
    assert_eq!(pending[0].record.request.params["sha"], sha1.as_str());
    k.approve_effect(&m, None).unwrap();

    // 首轮：歧义检查到达，同一轮执行阶段之前冻结。
    let logs = wiring.round(&k);
    assert!(wiring.halted().is_none(), "冻结不是执行失败：{logs:?}");
    assert!(
        logs.iter()
            .any(|l| l.starts_with("! 未路由：") && l.contains("gh-check-run:9101")),
        "{logs:?}"
    );
    assert!(
        logs.iter()
            .any(|l| l.starts_with(&format!("! {m} git.merge 冻结待核对"))),
        "{logs:?}"
    );
    assert!(merge_requests(&log).is_empty(), "首轮不能发合并请求");
    assert_eq!(k.effect(&m).unwrap().status, EffectStatus::Approved);
    assert_eq!(k.commitment(&c).unwrap().status, CommitmentStatus::Verified);
    drop(wiring);

    // 重启：新进程、同一账本，没有澄清。
    let again = render_fixture("g2_ambiguous_restart.json", dir.path(), &[&sha1]);
    let mut wiring = Wiring::start(vec![wired_config_at(&again, &log, &["--base", "main"])])
        .unwrap()
        .halt_on_effect_error();
    let logs = wiring.round(&k);
    assert!(wiring.halted().is_none(), "{logs:?}");
    assert!(merge_requests(&log).is_empty(), "重启轮也不能发合并请求");
    assert!(
        !sent(&log).iter().any(|r| r["method"] == "PUT"),
        "{:?}",
        sent(&log)
    );
    assert_eq!(k.effect(&m).unwrap().status, EffectStatus::Approved);
    // 冻结只等负责人解除：approve 承诺之后才恢复。
    assert!(k.effect_frozen(&m).unwrap().is_some());
    k.clear_ownership_hold(&c, Some("9101 是 main 上的 push 运行"))
        .unwrap();
    assert!(k.effect_frozen(&m).unwrap().is_none());

    // 审计 007 G2：解除后的下一轮，插件重读到同一条、内容未变的 9101，不再冻结：
    // 只发一次绑定 sha1 的合并，并观察到已合并。
    let holds = holds_on(&k, &c);
    let runs = vec![passing_run(&sha1), unlinked_failure(9101, &sha1, "failure")];
    let logs = g2_round(&k, &dir, "g2_after_clear.json", &sha1, runs, true);
    assert_eq!(holds_on(&k, &c), holds, "同一份证据不新增冻结：{logs:?}");
    let put = merge_requests(&log);
    assert_eq!(put.len(), 1, "{logs:?}");
    assert_eq!(put[0]["body"]["sha"], sha1.as_str());
    assert_eq!(k.effect(&m).unwrap().status, EffectStatus::Observed);
}

/// 承诺上 `wiring.hold` 的条数。
fn holds_on(k: &Kernel, c: &str) -> usize {
    k.events(Some(c), None, 10_000)
        .unwrap()
        .iter()
        .filter(|e| e.kind == "wiring.hold")
        .count()
}

/// 关联到 PR #8 的通过检查（已落账过，重读时去重）。
fn passing_run(sha: &str) -> serde_json::Value {
    json!({
        "id": 9001, "name": "test", "status": "completed", "conclusion": "success",
        "head_sha": sha, "html_url": "https://github.com/acme/widgets/runs/9001",
        "pull_requests": [{ "number": 8, "url": "https://api.github.com/repos/acme/widgets/pulls/8" }],
        "app": { "slug": "github-actions" }, "completed_at": "2026-12-01T10:03:00Z"
    })
}

/// 没有 PR 关联、没有分支的检查：归属不明。
fn unlinked_failure(id: u64, sha: &str, conclusion: &str) -> serde_json::Value {
    json!({
        "id": id, "name": "push-job", "status": "completed", "conclusion": conclusion,
        "head_sha": sha, "html_url": format!("https://github.com/acme/widgets/runs/{id}"),
        "pull_requests": [], "app": { "slug": "github-actions" },
        "completed_at": "2026-12-01T10:06:00Z"
    })
}

/// 一轮的回放：轮询（事件、`sha` 上的检查、工作流运行）；`merge` 时接着合并前读 PR、合并、观察。
fn round_fixture(sha: &str, runs: Vec<serde_json::Value>, merge: bool) -> serde_json::Value {
    let get = |path: &str, body: serde_json::Value| {
        json!({
            "request": { "method": "GET", "path": path },
            "response": { "status": 200, "headers": {}, "body": body }
        })
    };
    let mut steps = vec![
        get("/repos/acme/widgets/events?per_page=100", json!([])),
        get(
            &format!("/repos/acme/widgets/commits/{sha}/check-runs?per_page=100"),
            json!({ "total_count": runs.len(), "check_runs": runs }),
        ),
        get(
            "/repos/acme/widgets/actions/runs?status=completed&per_page=100",
            json!({ "total_count": 0, "workflow_runs": [] }),
        ),
    ];
    if merge {
        steps.push(get(
            "/repos/acme/widgets/pulls/8",
            json!({ "number": 8, "state": "open", "merged": false,
                    "head": { "sha": sha }, "base": { "ref": "main" } }),
        ));
        steps.push(json!({
            "request": { "method": "PUT", "path": "/repos/acme/widgets/pulls/8/merge" },
            "response": { "status": 200, "headers": {}, "body": {
                "sha": "fedcba9876543210fedcba9876543210fedcba98", "merged": true,
                "message": "Pull Request successfully merged" } }
        }));
        steps.push(get(
            "/repos/acme/widgets/pulls/8",
            json!({ "number": 8, "state": "closed", "merged": true, "head": { "sha": sha },
                    "base": { "ref": "main", "repo": { "full_name": "acme/widgets" } } }),
        ));
    }
    json!(steps)
}

/// 按试运行的方式跑一轮（`--no-dispatch --halt-on-effect-error --once`）：新进程、同一账本，
/// 回放 [`round_fixture`]。断言没有停机、没有执行失败，返回本轮日志。
fn g2_round(
    k: &Kernel,
    dir: &tempfile::TempDir,
    name: &str,
    sha: &str,
    runs: Vec<serde_json::Value>,
    merge: bool,
) -> Vec<String> {
    let path = dir.path().join(name);
    std::fs::write(&path, round_fixture(sha, runs, merge).to_string()).unwrap();
    let log = dir.path().join("requests.jsonl");
    let mut wiring = Wiring::start(vec![wired_config_at(&path, &log, &["--base", "main"])])
        .unwrap()
        .halt_on_effect_error();
    let logs = wiring.round(k);
    assert!(wiring.halted().is_none(), "{logs:?}");
    logs
}

/// G2 的起点：PR #8 已开、评审 approve、合并绑定 sha1 并已批准。返回 (内核, 承诺, 目录, sha1, 合并)。
fn g2_approved() -> (Kernel, Id, tempfile::TempDir, String, Id) {
    let (k, c, dir) = wired_setup();
    let repo = dir.path().join("repo");
    let log = dir.path().join("requests.jsonl");
    let sha1 = commit(&repo, "第一版");
    let first = render_fixture("g2_ambiguous_check.json", dir.path(), &[&sha1]);
    let mut wiring = Wiring::start(vec![wired_config_at(&first, &log, &["--base", "main"])])
        .unwrap()
        .halt_on_effect_error();
    gate_head(&k, &c, &repo);
    wiring.round(&k);
    let logs = wiring.round(&k);
    let pending = k.awaiting_effects().unwrap();
    assert_eq!(pending.len(), 1, "{logs:?}");
    let m = pending[0].record.id.clone();
    assert_eq!(pending[0].record.request.params["sha"], sha1.as_str());
    k.approve_effect(&m, None).unwrap();
    (k, c, dir, sha1, m)
}

/// 本轮被冻结、没有发任何写请求。
fn assert_frozen_round(k: &Kernel, dir: &tempfile::TempDir, m: &str, logs: &[String]) {
    assert!(
        logs.iter()
            .any(|l| l.starts_with(&format!("! {m} git.merge 冻结待核对"))),
        "{logs:?}"
    );
    let log = dir.path().join("requests.jsonl");
    assert!(
        !sent(&log).iter().any(|r| r["method"] == "PUT"),
        "{:?}",
        sent(&log)
    );
    assert_eq!(k.effect(m).unwrap().status, EffectStatus::Approved);
}

#[test]
fn g2_cleared_check_round_after_sends_one_merge_and_changed_check_refreezes() {
    // 审计 007 G2：每轮独立启动。同 SHA 无关联的失败检查持续返回 → 冻结两轮零合并 →
    // 负责人解除 → 同一检查结论变了再冻结 → 解除 → 换成新检查再冻结 → 解除 → 下一轮只发一次合并。
    let (k, c, dir, sha1, m) = g2_approved();
    let log = dir.path().join("requests.jsonl");
    let failing = || vec![passing_run(&sha1), unlinked_failure(9101, &sha1, "failure")];
    for i in 0..2 {
        let logs = g2_round(
            &k,
            &dir,
            &format!("g2_hold_{i}.json"),
            &sha1,
            failing(),
            false,
        );
        assert_frozen_round(&k, &dir, &m, &logs);
    }
    k.clear_ownership_hold(&c, Some("9101 是 main 上的 push 运行"))
        .unwrap();

    // 同一条检查重跑后结论变了（取消）：内容摘要不同，重新冻结。
    let cancelled = || {
        vec![
            passing_run(&sha1),
            unlinked_failure(9101, &sha1, "cancelled"),
        ]
    };
    let logs = g2_round(&k, &dir, "g2_changed.json", &sha1, cancelled(), false);
    assert_frozen_round(&k, &dir, &m, &logs);
    k.clear_ownership_hold(&c, None).unwrap();

    // 换成一条新检查：重新冻结；9101 已核对过的内容不再单独冻结。
    let with_new = || {
        let mut runs = cancelled();
        runs.push(unlinked_failure(9102, &sha1, "failure"));
        runs
    };
    let before = holds_on(&k, &c);
    let logs = g2_round(&k, &dir, "g2_new_check.json", &sha1, with_new(), false);
    assert_frozen_round(&k, &dir, &m, &logs);
    assert_eq!(holds_on(&k, &c), before + 1, "只有新检查冻结");
    k.clear_ownership_hold(&c, None).unwrap();

    // 都核对过了：下一轮同一份回放只发一次绑定 sha1 的合并，并确认生效。
    let logs = g2_round(&k, &dir, "g2_merge.json", &sha1, with_new(), true);
    let put = merge_requests(&log);
    assert_eq!(put.len(), 1, "{logs:?}");
    assert_eq!(put[0]["body"]["sha"], sha1.as_str());
    assert_eq!(k.effect(&m).unwrap().status, EffectStatus::Observed);
}

#[test]
fn g2_candidates_check_recovers_after_clear() {
    // 审计 007 G2：平台把同 SHA 的检查关联到 #8 和 #99 两个 PR（候选不唯一，不路由）：
    // 冻结两轮零合并；负责人解除后下一轮同一份回放只发一次合并并确认生效。
    let (k, c, dir, sha1, m) = g2_approved();
    let log = dir.path().join("requests.jsonl");
    let runs = || {
        vec![
            passing_run(&sha1),
            json!({
                "id": 9201, "name": "matrix", "status": "completed", "conclusion": "failure",
                "head_sha": sha1, "html_url": "https://github.com/acme/widgets/runs/9201",
                "pull_requests": [
                    { "number": 8, "url": "https://api.github.com/repos/acme/widgets/pulls/8" },
                    { "number": 99, "url": "https://api.github.com/repos/acme/widgets/pulls/99" }
                ],
                "app": { "slug": "github-actions" }, "completed_at": "2026-12-01T10:07:00Z"
            }),
        ]
    };
    for i in 0..2 {
        let logs = g2_round(&k, &dir, &format!("g2_cand_{i}.json"), &sha1, runs(), false);
        // 未路由记录同一事件只记一次，只在首轮打印。
        if i == 0 {
            assert!(
                logs.iter()
                    .any(|l| l.starts_with("! 未路由：") && l.contains("gh-check-run:9201")),
                "{logs:?}"
            );
        }
        assert_frozen_round(&k, &dir, &m, &logs);
    }
    let hold = k
        .events(Some(&c), None, 10_000)
        .unwrap()
        .into_iter()
        .find(|e| e.kind == "wiring.hold")
        .unwrap()
        .payload;
    assert_eq!(
        hold["candidates"],
        json!([c.as_str(), "acme/widgets#8", "acme/widgets#99"])
    );
    k.clear_ownership_hold(&c, Some("9201 是 #99 的矩阵任务"))
        .unwrap();
    let logs = g2_round(&k, &dir, "g2_cand_merge.json", &sha1, runs(), true);
    let put = merge_requests(&log);
    assert_eq!(put.len(), 1, "{logs:?}");
    assert_eq!(put[0]["body"]["sha"], sha1.as_str());
    assert_eq!(k.effect(&m).unwrap().status, EffectStatus::Observed);
}
