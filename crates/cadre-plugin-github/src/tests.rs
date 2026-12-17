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
    let merge = eff(
        EffectKind::GitMerge,
        Some("8"),
        json!({"sha": "abc123", "base": "main"}),
    );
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
    assert_eq!(o.detail["readback"]["merged"], true);
    assert_eq!(
        p.execute(&merge).unwrap_err().data["kind"],
        FAIL_NOT_APPLIED
    );
    assert_eq!(p.execute(&merge).unwrap_err().data["kind"], FAIL_UNKNOWN);
}

#[test]
fn merge_readback_must_match_bound_pr_head_and_base() {
    // 审计 005 E4：读回只有编号、读到别的 head 或基线、编号不对、merged 缺失：一律 unknown，保留实际字段。
    let merge = eff(
        EffectKind::GitMerge,
        Some("8"),
        json!({"sha": "abc123", "base": "main"}),
    );
    let ok = pr("abc123", "main", false);
    let mut no_merged = pr("abc123", "main", false);
    no_merged.as_object_mut().unwrap().remove("merged");
    let mut other_pr = pr("abc123", "main", true);
    other_pr["number"] = json!(9);
    let cases = [
        // 502 后读回只有编号：不能当成"确认没合并"。
        (json!({"number": 8}), "head"),
        // 503 后读到不同 head 和基线、已合并：不是本申请的成功。
        (pr("def456", "release", true), "head"),
        // head 对、基线不对。
        (pr("abc123", "release", true), "基线"),
        (other_pr, "编号"),
        (no_merged, "merged"),
    ];
    for (read, why) in cases {
        let mut p = inline(&[
            ("GET", PR8, 200, ok.clone()),
            ("PUT", MERGE8, 502, json!({"message": "Bad Gateway"})),
            ("GET", PR8, 200, read.clone()),
        ]);
        let e = p.execute(&merge).unwrap_err();
        assert_eq!(e.data["kind"], FAIL_UNKNOWN, "{read}");
        assert!(e.message.contains(why), "{why}: {}", e.message);
        assert_eq!(e.data["observed"]["number"], read["number"], "{read}");
        assert_eq!(
            e.data["observed"]["head_sha"],
            read.pointer("/head/sha").cloned().unwrap_or(Value::Null)
        );
    }
    // 申请没绑基线时读回无从核对，也不当成功。
    let unbound = eff(EffectKind::GitMerge, Some("8"), json!({"sha": "abc123"}));
    let mut p = inline(&[
        ("GET", PR8, 200, ok.clone()),
        ("PUT", MERGE8, 502, json!({})),
        ("GET", PR8, 200, pr("abc123", "main", true)),
    ]);
    assert_eq!(p.execute(&unbound).unwrap_err().data["kind"], FAIL_UNKNOWN);
}

#[test]
fn merge_put_success_requires_merged_true() {
    // 审计 005 E4：PUT 返回 200 但没写 merged=true，不当作已合并。
    let merge = eff(
        EffectKind::GitMerge,
        Some("8"),
        json!({"sha": "abc123", "base": "main"}),
    );
    for body in [
        json!({"sha": "fff000", "merged": false, "message": "?"}),
        json!({"sha": "fff000"}),
    ] {
        let mut p = inline(&[
            ("GET", PR8, 200, pr("abc123", "main", false)),
            ("PUT", MERGE8, 200, body.clone()),
        ]);
        let e = p.execute(&merge).unwrap_err();
        assert_eq!(e.data["kind"], FAIL_UNKNOWN, "{body}");
        assert_eq!(e.data["response"]["merged"], body["merged"]);
    }
}

#[test]
fn label_then_reviewer_failure_reports_done_step() {
    // 审计 005 E5：多步动作后一步失败，写明前一步已完成；插件不声明它可以重复。
    assert!(
        !Plugin::<ReplayTransport>::describe()
            .retry_safe
            .contains(&EffectKind::ChangeLabel)
    );
    assert_eq!(
        Plugin::<ReplayTransport>::describe().retry_safe,
        [EffectKind::GitMerge]
    );
    let mut p = inline(&[
        ("GET", PR8, 200, pr("abc123", "main", false)),
        (
            "POST",
            "/repos/acme/widgets/issues/8/labels",
            200,
            json!([]),
        ),
        (
            "POST",
            "/repos/acme/widgets/pulls/8/requested_reviewers",
            429,
            json!({"message": "slow down"}),
        ),
    ]);
    let e = p
        .execute(&eff(
            EffectKind::ChangeLabel,
            Some("8"),
            json!({"labels": ["cadre"], "reviewers": ["owner"]}),
        ))
        .unwrap_err();
    assert_eq!(e.data["kind"], "rate_limited");
    assert_eq!(e.data["done_steps"], json!(["labels"]));
}

fn run_with(prs: Value, branch: Option<&str>) -> Value {
    json!({"id": 77, "name": "ci", "head_sha": "abc123", "status": "completed", "conclusion": "failure",
           "head_branch": branch, "event": "push", "run_attempt": 1,
           "updated_at": "2026-12-01T10:00:05Z", "html_url": "https://github.com/acme/widgets/actions/runs/77",
           "check_suite": {"head_branch": branch},
           "completed_at": "2026-12-01T10:00:05Z", "app": {"slug": "github-actions"},
           "pull_requests": prs})
}

fn pr_ref(n: u64, repo: &str) -> Value {
    json!({"number": n, "url": format!("https://api.github.com/repos/{repo}/pulls/{n}"),
           "head": {"ref": "x", "sha": "abc123"},
           "base": {"ref": "main", "repo": {"url": format!("https://api.github.com/repos/{repo}")}}})
}

#[test]
fn check_events_keep_platform_pr_link_and_branch() {
    // 审计 005 E2：工作流运行和 check run 保留平台给的 PR 关联与来源分支。
    let principals = ["owner".to_string()];
    for map in [map_workflow_run, map_check_run] {
        // 唯一关联：填 change；关联的是 PR 99，就不会落到 PR 8 上。
        let ev = map(
            &run_with(json!([pr_ref(99, "acme/widgets")]), Some("feature")),
            "acme/widgets",
            &principals,
        );
        assert_eq!(ev.change.as_deref(), Some("acme/widgets#99"));
        assert_eq!(ev.data["branch"], "feature");
        assert_eq!(ev.data["attribution"], "change");
        assert_eq!(ev.occurred_at, Some(1_796_119_205_000));

        // 多个关联：不填 change，候选放进 data。
        let ev = map(
            &run_with(
                json!([pr_ref(8, "acme/widgets"), pr_ref(9, "acme/widgets")]),
                Some("feature"),
            ),
            "acme/widgets",
            &principals,
        );
        assert_eq!(ev.change, None);
        assert_eq!(
            ev.data["change_candidates"],
            json!(["acme/widgets#8", "acme/widgets#9"])
        );
        assert_eq!(ev.data["attribution"], "ambiguous");

        // 别的仓库（fork）的同 SHA PR 不认；没有关联但有分支，交给内核按分支核对。
        let ev = map(
            &run_with(json!([pr_ref(8, "evil/widgets")]), Some("main")),
            "acme/widgets",
            &principals,
        );
        assert_eq!(ev.change, None);
        assert_eq!(ev.data["attribution"], "branch");
        assert_eq!(ev.data["branch"], "main");

        // 没有关联也没有分支：标明无法区分。
        let ev = map(&run_with(json!([]), None), "acme/widgets", &principals);
        assert_eq!(ev.change, None);
        assert_eq!(ev.data["attribution"], "ambiguous");
    }
}

#[test]
fn rfc3339_is_parsed_to_kernel_millis() {
    assert_eq!(rfc3339_ms("1970-01-01T00:00:00Z"), Some(0));
    assert_eq!(rfc3339_ms("2026-12-01T10:00:05Z"), Some(1_796_119_205_000));
    assert_eq!(
        rfc3339_ms("2026-12-01T18:00:05.25+08:00"),
        Some(1_796_119_205_250)
    );
    assert_eq!(
        rfc3339_ms("2000-02-29T00:00:00-01:30"),
        Some(951_787_800_000)
    );
    for bad in [
        "",
        "2026-12-01",
        "2026-13-01T00:00:00Z",
        "2026-12-01T10:00:05",
        "x026-12-01T10:00:05Z",
    ] {
        assert_eq!(rfc3339_ms(bad), None, "{bad}");
    }
}

#[test]
fn repo_events_carry_created_at_as_occurred_at() {
    let e = json!({"id": "5", "type": "PullRequestReviewEvent", "actor": {"login": "owner"},
                   "created_at": "2026-12-01T10:00:05Z",
                   "payload": {"action": "created", "review": {"state": "approved", "commit_id": "abc123"},
                               "pull_request": {"number": 8, "html_url": "https://github.com/acme/widgets/pull/8"}}});
    let evs = map_repo_event(&e, "acme/widgets", &["owner".to_string()]);
    assert_eq!(evs.len(), 2, "评审 + principal.acted");
    assert!(
        evs.iter()
            .all(|ev| ev.occurred_at == Some(1_796_119_205_000))
    );
    let mut e = e;
    e["created_at"] = json!("昨天");
    let evs = map_repo_event(&e, "acme/widgets", &["owner".to_string()]);
    assert!(
        evs.iter().all(|ev| ev.occurred_at.is_none()),
        "格式不对宁可不填"
    );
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
