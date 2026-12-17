//! 全部用录制的响应回放（tests/fixtures/*.json），不访问网络。

use super::transport::{Interaction, ReplayTransport};
use super::*;

fn fixture(name: &str) -> Vec<Interaction> {
    let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn config() -> Config {
    Config::from_args(
        &["--repo", "acme/widgets", "--principal", "owner"].map(String::from),
        Some("tok".into()),
    )
    .unwrap()
}

fn plugin(
    name: &str,
) -> (
    Plugin<ReplayTransport>,
    std::sync::Arc<std::sync::Mutex<Vec<Request>>>,
) {
    let t = ReplayTransport::new(fixture(name));
    let seen = t.seen.clone();
    (Plugin::new(config(), t), seen)
}

fn kinds(evs: &[WatchEvent]) -> Vec<(&str, &str)> {
    evs.iter()
        .map(|e| (e.kind.as_str(), e.actor.account.as_str()))
        .collect()
}

#[test]
fn config_requires_repo_and_reads_principals() {
    assert!(Config::from_args(&[], None).is_err());
    assert!(Config::from_args(&["--repo".into(), "bad".into()], None).is_err());
    let c = config();
    assert_eq!(c.principals, vec!["owner".to_string()]);
    assert_eq!(c.api, DEFAULT_API);
}

#[test]
fn describe_lists_neutral_types_and_token() {
    let d = Plugin::<ReplayTransport>::describe();
    assert_eq!(d.id, "github");
    assert_eq!(d.events.len(), ExternalKind::ALL.len());
    assert!(!d.effects.contains(&EffectKind::NotifySend));
    assert_eq!(d.credentials, vec!["GITHUB_TOKEN".to_string()]);
}

#[test]
fn first_poll_pages_maps_and_marks_trust() {
    let (mut p, seen) = plugin("poll_first.json");
    let r = p.poll(None).unwrap();
    assert_eq!(
        kinds(&r.events),
        vec![
            ("change.opened", "bot-dev"),
            ("review.comment", "reviewer"),
            ("review.submitted", "owner"),
            ("principal.acted", "owner"),
            ("issue.comment", "stranger"),
            ("principal.acted", "owner"),
            ("check.completed", "app/github-actions"),
            ("check.completed", "owner"),
        ]
    );
    let by_id = |id: &str| r.events.iter().find(|e| e.id == id).unwrap();
    // 非负责人正文不可信，负责人的可信。
    let inj = by_id("gh-event:1004");
    assert_eq!(inj.data["body_trusted"], false);
    assert_eq!(
        inj.external_ref,
        "https://github.com/acme/widgets/issues/3#issuecomment-77"
    );
    let review = by_id("gh-event:1003");
    assert_eq!(review.data["verdict"], "approve");
    assert_eq!(review.data["body_trusted"], true);
    assert_eq!(by_id("gh-event:1003:principal").data["action"], "reviewed");
    assert_eq!(by_id("gh-event:1005:principal").data["action"], "pushed");
    let rc = by_id("gh-event:1002");
    assert_eq!(rc.data["path"], "src/lib.rs");
    assert_eq!(rc.data["line"], 12);
    let run = by_id("gh-check-run:9001");
    assert_eq!(run.data["conclusion"], "failure");
    assert_eq!(by_id("gh-workflow-run:501:1").data["conclusion"], "success");
    // 令牌放在请求头里；没有正文的 GET 不带 body。
    let seen = seen.lock().unwrap();
    assert_eq!(seen[0].headers["Authorization"], "Bearer tok");
    assert!(!seen[0].headers.contains_key("If-None-Match"));
    let cur: Cursor = serde_json::from_str(r.cursor.as_deref().unwrap()).unwrap();
    assert_eq!(cur.event_id.as_deref(), Some("1005"));
    assert_eq!(cur.etag.as_deref(), Some("W/\"e1\""));
    assert_eq!(cur.runs_since.as_deref(), Some("2026-12-01T10:07:00Z"));
    assert_eq!(cur.heads, vec!["aaa111".to_string()]);
}

#[test]
fn second_poll_uses_etag_and_runs_since() {
    let cur = Cursor {
        event_id: Some("1005".into()),
        etag: Some("W/\"e1\"".into()),
        runs_since: Some("2026-12-01T10:07:00Z".into()),
        heads: vec!["aaa111".into()],
    };
    let (mut p, seen) = plugin("poll_second.json");
    let r = p.poll(Some(&serde_json::to_string(&cur).unwrap())).unwrap();
    let ids: Vec<&str> = r.events.iter().map(|e| e.id.as_str()).collect();
    // 9001 重复上报，由内核按事件 ID 去重；501 早于 runs_since，不再上报。
    assert_eq!(
        ids,
        vec![
            "gh-check-run:9001",
            "gh-check-run:9002",
            "gh-workflow-run:502:1",
            "gh-workflow-run:503:2"
        ]
    );
    assert_eq!(seen.lock().unwrap()[0].headers["If-None-Match"], "W/\"e1\"");
    let next: Cursor = serde_json::from_str(r.cursor.as_deref().unwrap()).unwrap();
    assert_eq!(next.event_id.as_deref(), Some("1005"));
    assert_eq!(next.etag.as_deref(), Some("W/\"e1\""));
    assert_eq!(next.runs_since.as_deref(), Some("2026-12-01T11:00:00Z"));
}

#[test]
fn rate_limit_and_not_found_are_typed_errors() {
    let (mut p, _) = plugin("poll_rate_limited.json");
    let e = p.poll(None).unwrap_err();
    assert_eq!(e.code, codes::RATE_LIMITED);
    assert_eq!(e.data["reset"], 1765000000);
    let (mut p, _) = plugin("poll_secondary_limit.json");
    let e = p.poll(None).unwrap_err();
    assert_eq!(e.code, codes::RATE_LIMITED);
    assert_eq!(e.data["retry_after"], 60);
    let (mut p, _) = plugin("poll_not_found.json");
    assert_eq!(p.poll(None).unwrap_err().code, codes::NOT_FOUND);
    let (mut p, _) = plugin("poll_not_found.json");
    assert_eq!(
        p.poll(Some("not json")).unwrap_err().code,
        codes::INVALID_PARAMS
    );
}

fn eff(kind: EffectKind, target: Option<&str>, params: Value) -> EffectRequest {
    EffectRequest {
        kind,
        plugin: "github".into(),
        target: target.map(String::from),
        params,
    }
}

#[test]
fn effects_call_rest_and_observe() {
    let (mut p, seen) = plugin("effects.json");
    let o = p
        .execute(&eff(
            EffectKind::ChangeOpen,
            None,
            json!({"branch": "cadre/G-6/C-14", "base": "main", "title": "C-14", "body": "说明"}),
        ))
        .unwrap();
    assert_eq!(
        o.external_ref.as_deref(),
        Some("https://github.com/acme/widgets/pull/8")
    );
    let pr = o.external_ref.unwrap();
    let o = p
        .execute(&eff(
            EffectKind::ChangeComment,
            Some(&pr),
            json!({"body": "已修"}),
        ))
        .unwrap();
    assert_eq!(o.detail["comment_id"], 123);
    let o = p
        .execute(&eff(
            EffectKind::ChangeLabel,
            Some("#8"),
            json!({"labels": ["cadre", "needs-review"], "reviewers": ["owner"]}),
        ))
        .unwrap();
    let labels_ref = o.external_ref.unwrap();
    assert_eq!(
        labels_ref,
        "https://github.com/acme/widgets/pull/8#labels=cadre,needs-review"
    );
    let o = p
        .execute(&eff(
            EffectKind::GitMerge,
            Some("8"),
            json!({"method": "squash", "sha": "abc123"}),
        ))
        .unwrap();
    let merge_ref = o.external_ref.unwrap();
    assert_eq!(o.detail["sha"], "fff000");
    let o = p
        .execute(&eff(
            EffectKind::IssueComment,
            Some("https://github.com/acme/widgets/issues/3"),
            json!({"body": "收到"}),
        ))
        .unwrap();
    let comment_ref = o.external_ref.unwrap();

    assert!(p.observe(&merge_ref).unwrap().effective);
    let lab = p.observe(&labels_ref).unwrap();
    assert!(!lab.effective);
    assert_eq!(lab.detail["missing"], json!(["needs-review"]));
    assert!(!p.observe(&comment_ref).unwrap().effective);

    let seen = seen.lock().unwrap();
    assert_eq!(seen[0].body.as_ref().unwrap()["head"], "cadre/G-6/C-14");
    assert_eq!(
        seen[5].body.as_ref().unwrap()["reviewers"],
        json!(["owner"])
    );
    assert_eq!(seen[0].body.as_ref().unwrap()["base"], "main");
    // 合并前先读当前变更（审计 004 A3），再发合并请求。
    assert_eq!(seen[6].method, "GET");
    assert_eq!(seen[7].body.as_ref().unwrap()["merge_method"], "squash");
    // 合并绑定验收时的提交（审计 003 H4）。
    assert_eq!(seen[7].body.as_ref().unwrap()["sha"], "abc123");
}

#[test]
fn change_open_base_defaults_to_config_then_repo_default_branch() {
    // 审计 003 H2：中性参数只有 branch，基线没给时取 --base，再取仓库默认分支。
    let (mut p, seen) = plugin("change_open_default_base.json");
    let o = p
        .execute(&eff(
            EffectKind::ChangeOpen,
            None,
            json!({"commitment": "C-1", "goal": "G-1", "branch": "cadre/G-1/C-1", "title": "C-1：x"}),
        ))
        .unwrap();
    assert_eq!(o.detail["number"], 8);
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 2);
    let body = seen[1].body.as_ref().unwrap();
    assert_eq!(body["head"], "cadre/G-1/C-1");
    assert_eq!(body["base"], "trunk");

    let mut cfg = config();
    cfg.base = Some("release".into());
    let t = ReplayTransport::new(fixture("change_open_default_base.json")[1..].to_vec());
    let seen = t.seen.clone();
    let mut p = Plugin::new(cfg, t);
    p.execute(&eff(
        EffectKind::ChangeOpen,
        None,
        json!({"branch": "cadre/G-1/C-1", "title": "t"}),
    ))
    .unwrap();
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 1, "配了 --base 就不查默认分支");
    assert_eq!(seen[0].body.as_ref().unwrap()["base"], "release");
}

#[test]
fn write_fails_after_preflight_succeeds() {
    // 审计 003：预检成功、实际写入失败的 404 和 401 仍要翻成对应类别的错误。
    let (mut p, seen) = plugin("effect_write_errors.json");
    let e = p
        .execute(&eff(
            EffectKind::IssueComment,
            Some("404"),
            json!({"body": "x"}),
        ))
        .unwrap_err();
    assert_eq!(e.code, codes::NOT_FOUND);
    assert_eq!(e.data["status"], 404);
    let e = p
        .execute(&eff(
            EffectKind::ChangeComment,
            Some("9"),
            json!({"body": "x"}),
        ))
        .unwrap_err();
    assert_eq!(e.code, codes::UNAUTHORIZED);
    assert_eq!(e.data["status"], 401);
    let seen = seen.lock().unwrap();
    let methods: Vec<&str> = seen.iter().map(|r| r.method.as_str()).collect();
    assert_eq!(methods, ["GET", "POST", "GET", "POST"]);
}

#[test]
fn effect_errors_forbidden_not_found_rejected_unauthorized() {
    let (mut p, _) = plugin("effect_errors.json");
    let merge = eff(EffectKind::GitMerge, Some("9"), json!({"sha": "abc123"}));
    let e = p.execute(&merge).unwrap_err();
    assert_eq!(e.code, codes::FORBIDDEN);
    assert_eq!(e.data["status"], 403);
    let e = p
        .execute(&eff(
            EffectKind::IssueComment,
            Some("404"),
            json!({"body": "x"}),
        ))
        .unwrap_err();
    assert_eq!(e.code, codes::NOT_FOUND);
    assert_eq!(p.execute(&merge).unwrap_err().code, codes::REJECTED);
    let e = p
        .execute(&eff(
            EffectKind::ChangeComment,
            Some("9"),
            json!({"body": "x"}),
        ))
        .unwrap_err();
    assert_eq!(e.code, codes::UNAUTHORIZED);
}

#[test]
fn effect_input_is_validated_before_any_request() {
    let (mut p, seen) = plugin("effect_errors.json");
    let bad = [
        eff(EffectKind::ChangeOpen, None, json!({"branch": "x"})),
        // 旧参数名 head 不再认（审计 003 H2：协议只有 branch）。
        eff(
            EffectKind::ChangeOpen,
            None,
            json!({"head": "x", "base": "main", "title": "t"}),
        ),
        // 合并必须绑定提交（审计 003 H4）。
        eff(EffectKind::GitMerge, Some("1"), json!({})),
        eff(EffectKind::ChangeComment, None, json!({"body": "x"})),
        eff(
            EffectKind::ChangeComment,
            Some("https://github.com/other/repo/pull/1"),
            json!({"body": "x"}),
        ),
        eff(EffectKind::ChangeLabel, Some("1"), json!({})),
        eff(
            EffectKind::GitMerge,
            Some("1"),
            json!({"method": "octopus"}),
        ),
        eff(EffectKind::NotifySend, None, json!({})),
        EffectRequest {
            plugin: "other".into(),
            ..eff(EffectKind::GitMerge, Some("1"), json!({}))
        },
    ];
    for r in bad {
        assert_eq!(
            p.execute(&r).unwrap_err().code,
            codes::INVALID_PARAMS,
            "{r:?}"
        );
    }
    assert!(seen.lock().unwrap().is_empty());
}

#[test]
fn effect_target_kind_must_match_effect_type() {
    // 审计 002 N1：change.comment 的目标填成议题地址，插件照常评论，绕过了 issue.comment 的审批。
    let (mut p, seen) = plugin("target_kind.json");
    let issue_url = "https://github.com/acme/widgets/issues/3";
    let pull_url = "https://github.com/acme/widgets/pull/8";
    // 链接写明了种类：当场拒绝，不发任何请求。
    for r in [
        eff(
            EffectKind::ChangeComment,
            Some(issue_url),
            json!({"body": "x"}),
        ),
        eff(
            EffectKind::ChangeLabel,
            Some(issue_url),
            json!({"labels": ["a"]}),
        ),
        eff(EffectKind::GitMerge, Some(issue_url), json!({})),
        eff(
            EffectKind::IssueComment,
            Some(pull_url),
            json!({"body": "x"}),
        ),
    ] {
        let e = p.execute(&r).unwrap_err();
        assert_eq!(e.code, codes::INVALID_PARAMS, "{r:?}");
    }
    assert!(seen.lock().unwrap().is_empty());
    // 只给编号：向平台确认种类，不对就不执行（回放里没有任何写请求）。
    let e = p
        .execute(&eff(
            EffectKind::ChangeComment,
            Some("3"),
            json!({"body": "x"}),
        ))
        .unwrap_err();
    assert_eq!(e.code, codes::NOT_FOUND);
    let e = p
        .execute(&eff(
            EffectKind::IssueComment,
            Some("#8"),
            json!({"body": "x"}),
        ))
        .unwrap_err();
    assert_eq!(e.code, codes::INVALID_PARAMS);
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 2);
    assert!(seen.iter().all(|r| r.method == "GET"), "{seen:?}");
}

#[test]
fn missing_token_is_unauthorized_without_request() {
    let t = ReplayTransport::new(fixture("poll_first.json"));
    let seen = t.seen.clone();
    let mut c = config();
    c.token = None;
    let mut p = Plugin::new(c, t);
    assert_eq!(p.poll(None).unwrap_err().code, codes::UNAUTHORIZED);
    assert!(seen.lock().unwrap().is_empty());
}

#[test]
fn closed_and_merged_changes_map_and_untrack_heads() {
    let pr_event = |id: &str, action: &str, merged: bool| {
        json!({"id": id, "type": "PullRequestEvent", "actor": {"login": "owner"},
               "payload": {"action": action, "number": 7, "pull_request": {
                 "html_url": "https://github.com/acme/widgets/pull/7", "merged": merged,
                 "head": {"sha": "aaa111"}}}})
    };
    let p = vec!["owner".to_string()];
    let m = map_repo_event(&pr_event("1", "closed", true), "acme/widgets", &p);
    assert_eq!(m[0].kind, ExternalKind::ChangeMerged);
    assert_eq!(m[1].data["action"], "merged");
    assert_eq!(
        map_repo_event(&pr_event("2", "closed", false), "acme/widgets", &p)[0].kind,
        ExternalKind::ChangeClosed
    );
    assert_eq!(
        map_repo_event(&pr_event("3", "synchronize", false), "acme/widgets", &[])[0].kind,
        ExternalKind::ChangeUpdated
    );
    assert_eq!(
        map_repo_event(&pr_event("3", "synchronize", false), "acme/widgets", &[]).len(),
        1
    );
    let mut heads = vec!["aaa111".to_string()];
    track_heads(&mut heads, &pr_event("4", "closed", true));
    assert!(heads.is_empty());
    let issue = json!({"id": "5", "type": "IssuesEvent", "actor": {"login": "x"},
        "payload": {"action": "closed", "issue": {"number": 3, "html_url": "u"}}});
    assert_eq!(
        map_repo_event(&issue, "acme/widgets", &p)[0].kind,
        ExternalKind::IssueClosed
    );
    let labeled = json!({"id": "6", "type": "IssuesEvent", "actor": {"login": "x"},
        "payload": {"action": "labeled", "issue": {}}});
    assert!(map_repo_event(&labeled, "acme/widgets", &p).is_empty());
}

#[test]
fn change_link_only_when_repo_and_number_agree() {
    // 审计 005 F1：旧开单别名只在仓库和编号都核对得上时给出。
    let review = |repo: &str, number: Value, url: &str| {
        json!({"id": "r1", "type": "PullRequestReviewEvent", "actor": {"login": "x"},
            "repo": {"name": repo},
            "payload": {"action": "created",
                "review": {"state": "approved", "commit_id": "aaa111", "html_url": "r"},
                "pull_request": {"number": number, "html_url": url}}})
    };
    let link = |e: &Value| map_repo_event(e, "acme/widgets", &[])[0].data["change_link"].clone();
    let good = "https://github.com/acme/widgets/pull/7";
    assert_eq!(link(&review("acme/widgets", json!(7), good)), json!(good));
    // 编号和链接冲突、仓库不符、链接不是这个仓库的、缺编号：都不给。
    assert!(link(&review("acme/widgets", json!(8), good)).is_null());
    assert!(link(&review("evil/widgets", json!(7), good)).is_null());
    assert!(
        link(&review(
            "acme/widgets",
            json!(7),
            "https://github.com/evil/widgets/pull/7"
        ))
        .is_null()
    );
    assert!(link(&review("acme/widgets", Value::Null, good)).is_null());
    assert!(link(&review("acme/widgets", json!(7), &format!(" {good}"))).is_null());
}

#[test]
fn link_header_parsing() {
    assert_eq!(
        next_link(Some(
            "<https://a/x?page=2>; rel=\"next\", <https://a/x?page=5>; rel=\"last\""
        )),
        Some("https://a/x?page=2".into())
    );
    assert_eq!(next_link(Some("<https://a/x?page=1>; rel=\"prev\"")), None);
    assert_eq!(next_link(None), None);
}

/// 内联回放：每项是 (方法, 路径, 状态, 响应体)。
fn inline(items: &[(&str, &str, u16, Value)]) -> Plugin<ReplayTransport> {
    let script: Vec<Interaction> = items
        .iter()
        .map(|(m, p, st, b)| {
            serde_json::from_value(json!({
                "request": {"method": m, "path": p},
                "response": {"status": st, "headers": {}, "body": b},
            }))
            .unwrap()
        })
        .collect();
    Plugin::new(config(), ReplayTransport::new(script))
}

fn pr(head: &str, base: &str, merged: bool) -> Value {
    json!({"number": 8, "state": "open", "merged": merged, "merge_commit_sha": "fff000",
           "head": {"sha": head}, "base": {"ref": base}})
}

const PR8: &str = "/repos/acme/widgets/pulls/8";
const MERGE8: &str = "/repos/acme/widgets/pulls/8/merge";

#[test]
fn merge_reads_change_first_and_refuses_mismatch_without_merging() {
    // 审计 004 A3：执行前读当前变更，基线或 head 与申请不一致就拒绝，不发合并请求。
    let merge = eff(
        EffectKind::GitMerge,
        Some("8"),
        json!({"sha": "abc123", "base": "main"}),
    );
    let mut p = inline(&[("GET", PR8, 200, pr("abc123", "release", false))]);
    let e = p.execute(&merge).unwrap_err();
    assert_eq!(e.data["kind"], FAIL_BASE_MISMATCH);
    let mut p = inline(&[("GET", PR8, 200, pr("def456", "main", false))]);
    let e = p.execute(&merge).unwrap_err();
    assert_eq!(e.data["kind"], FAIL_HEAD_MISMATCH);
    // 一致才合并；409 归为 head 不符，405/422 仍是 rejected。
    let mut p = inline(&[
        ("GET", PR8, 200, pr("abc123", "main", false)),
        (
            "PUT",
            MERGE8,
            409,
            json!({"message": "Head branch was modified"}),
        ),
        ("GET", PR8, 200, pr("abc123", "main", false)),
        ("PUT", MERGE8, 422, json!({"message": "Validation Failed"})),
    ]);
    assert_eq!(
        p.execute(&merge).unwrap_err().data["kind"],
        FAIL_HEAD_MISMATCH
    );
    assert_eq!(p.execute(&merge).unwrap_err().data["kind"], "rejected");
}

#[test]
fn merge_with_unclear_outcome_reads_platform_state_first() {
    // 审计 004 B5：5xx/超时结果不明，先读平台：已合并当成功，没合并是 not_applied，读不到是 unknown。
    let merge = eff(EffectKind::GitMerge, Some("8"), json!({"sha": "abc123"}));
    let ok = pr("abc123", "main", false);
    let mut p = inline(&[
        ("GET", PR8, 200, ok.clone()),
        ("PUT", MERGE8, 502, json!({"message": "Bad Gateway"})),
        ("GET", PR8, 200, pr("abc123", "main", true)),
        ("GET", PR8, 200, ok.clone()),
        ("PUT", MERGE8, 504, json!({"message": "timeout"})),
        ("GET", PR8, 200, ok.clone()),
        ("GET", PR8, 200, ok),
        ("PUT", MERGE8, 503, json!({})),
        ("GET", PR8, 503, json!({})),
    ]);
    let o = p.execute(&merge).unwrap();
    assert_eq!(o.detail["sha"], "fff000");
    assert_eq!(
        p.execute(&merge).unwrap_err().data["kind"],
        FAIL_NOT_APPLIED
    );
    assert_eq!(p.execute(&merge).unwrap_err().data["kind"], FAIL_UNKNOWN);
}

#[test]
fn change_open_records_repo_number_branch_base() {
    let mut p = inline(&[(
        "POST",
        "/repos/acme/widgets/pulls",
        201,
        json!({"number": 8, "html_url": "https://github.com/acme/widgets/pull/8",
               "base": {"ref": "main"}, "head": {"sha": "abc123"}}),
    )]);
    let o = p
        .execute(&eff(
            EffectKind::ChangeOpen,
            None,
            json!({"branch": "cadre/G-1/C-1", "base": "main", "title": "t"}),
        ))
        .unwrap();
    assert_eq!(o.change.as_deref(), Some("acme/widgets#8"));
    assert_eq!(
        o.detail,
        json!({"repo": "acme/widgets", "number": 8, "branch": "cadre/G-1/C-1",
               "base": "main", "head_sha": "abc123"})
    );
}
