//! GitHub 第一方插件（协议 §8，ADR-011）。
//!
//! GitHub 的概念只存在于这个 crate：这里把仓库事件映射成中性事件（`change.*`、`review.*`、
//! `check.completed`、`issue.*`、`principal.acted`），把中性副作用（`change.open` 等）
//! 翻译成 REST 调用。说明和映射表见 `docs/plugins/github.md`。
//!
//! - [`Plugin::handle`]：处理一条 JSON-RPC 请求（方法名 + 参数），返回结果或 [`RpcError`]。
//! - [`transport`]：生产用 curl，测试用录制回放。

pub mod transport;

use std::collections::BTreeSet;

use cadre_types::{
    EffectKind, EffectObservation, EffectOutcome, EffectRequest, ExternalActor, ExternalKind,
    PluginDescription, PollResult, TargetKind, Timestamp, WatchEvent,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use transport::{Request, Response, Transport};

pub const PLUGIN_ID: &str = "github";
pub const TOKEN_ENV: &str = "GITHUB_TOKEN";
pub const DEFAULT_API: &str = "https://api.github.com";
/// 每次轮询最多翻几页，防止一次拉爆额度。
const MAX_PAGES: usize = 10;
/// 游标里最多跟踪几个变更请求的 head 提交（用来查检查结果）。
const MAX_HEADS: usize = 30;

/// JSON-RPC 错误。`code` 区分错误类别，`data` 带机器可读的细节。
#[derive(Debug, Clone, PartialEq)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
    pub data: Value,
}

pub mod codes {
    pub const INVALID_PARAMS: i64 = -32602;
    pub const METHOD_NOT_FOUND: i64 = -32601;
    pub const INTERNAL: i64 = -32000;
    pub const NOT_FOUND: i64 = -32001;
    pub const FORBIDDEN: i64 = -32002;
    pub const RATE_LIMITED: i64 = -32003;
    pub const UNAUTHORIZED: i64 = -32004;
    pub const REJECTED: i64 = -32005;
    pub const TRANSPORT: i64 = -32006;
}

impl RpcError {
    fn new(code: i64, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            data: Value::Null,
        }
    }
    fn invalid(message: impl Into<String>) -> Self {
        Self::new(codes::INVALID_PARAMS, message)
    }
    pub fn to_json(&self) -> Value {
        let mut e = json!({ "code": self.code, "message": self.message });
        if !self.data.is_null() {
            e["data"] = self.data.clone();
        }
        e
    }
}

type R<T> = Result<T, RpcError>;

/// 插件配置：仓库、负责人账号、API 根。由命令行参数给出（见 `main.rs`）。
#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    /// `owner/name`。
    pub repo: String,
    /// 负责人的平台账号。只用于标注 `principal.acted` 和正文可信度；最终判定在内核。
    pub principals: Vec<String>,
    pub api: String,
    /// `change.open` 的目标基线（`--base`）。申请参数没给 `base` 时用它；
    /// 这里也没配就取仓库的默认分支（协议 §8「中性副作用」）。
    pub base: Option<String>,
    /// 内核传入的令牌（环境变量 `GITHUB_TOKEN`）。
    pub token: Option<String>,
}

impl Config {
    /// 解析参数：`--repo owner/name`、`--principal <账号>`（可重复）、`--api <URL>`、
    /// `--base <分支>`。
    pub fn from_args(args: &[String], token: Option<String>) -> Result<Self, String> {
        let mut repo = None;
        let mut principals = Vec::new();
        let mut api = DEFAULT_API.to_string();
        let mut base = None;
        let mut it = args.iter();
        while let Some(a) = it.next() {
            let mut val = || it.next().cloned().ok_or(format!("{a} 缺少取值"));
            match a.as_str() {
                "--repo" => repo = Some(val()?),
                "--principal" => principals.push(val()?),
                "--api" => api = val()?.trim_end_matches('/').to_string(),
                "--base" => base = Some(val()?).filter(|b| !b.trim().is_empty()),
                other => return Err(format!("不认识的参数 {other}")),
            }
        }
        let repo = repo.ok_or("缺少 --repo owner/name")?;
        if repo.split('/').filter(|s| !s.is_empty()).count() != 2 {
            return Err(format!("--repo 应为 owner/name，收到 {repo}"));
        }
        Ok(Self {
            repo,
            principals,
            api,
            base,
            token: token.filter(|t| !t.is_empty()),
        })
    }
}

/// 游标：序列化成 JSON 字符串交给内核保存，插件不留状态。
///
/// - `event_id`：已处理到的仓库事件 ID（事件 ID 单调递增，新的在前）。
/// - `etag`：上次事件列表第一页的 ETag；带 `If-None-Match`，没有新事件时得 304，不耗额度。
/// - `runs_since`：已处理到的 Actions 运行的 `updated_at`。
/// - `heads`：仍开着的变更请求的 head 提交，每次查它们的 check run。
///
/// 游标只是为了少拉；重复上报的事件由内核按事件 ID 去重。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Cursor {
    #[serde(default)]
    pub event_id: Option<String>,
    #[serde(default)]
    pub etag: Option<String>,
    #[serde(default)]
    pub runs_since: Option<String>,
    #[serde(default)]
    pub heads: Vec<String>,
}

impl Cursor {
    pub fn parse(s: Option<&str>) -> R<Self> {
        match s {
            None => Ok(Self::default()),
            Some(s) => {
                serde_json::from_str(s).map_err(|e| RpcError::invalid(format!("游标格式不对：{e}")))
            }
        }
    }
}

pub struct Plugin<T: Transport> {
    pub config: Config,
    transport: T,
}

fn s<'a>(v: &'a Value, ptr: &str) -> Option<&'a str> {
    v.pointer(ptr).and_then(Value::as_str)
}

/// 事件 ID 比较：数字串按数值，退化成按长度再字典序。
fn id_newer(a: &str, b: &str) -> bool {
    (a.len(), a) > (b.len(), b)
}

/// 从 `Link` 头里取 `rel="next"` 的 URL。
pub fn next_link(link: Option<&str>) -> Option<String> {
    link?.split(',').find_map(|part| {
        let (url, rest) = part.split_once(';')?;
        rest.contains("rel=\"next\"").then(|| {
            url.trim()
                .trim_start_matches('<')
                .trim_end_matches('>')
                .to_string()
        })
    })
}

impl<T: Transport> Plugin<T> {
    pub fn new(config: Config, transport: T) -> Self {
        Self { config, transport }
    }

    pub fn describe() -> PluginDescription {
        PluginDescription {
            id: PLUGIN_ID.into(),
            version: Some(env!("CARGO_PKG_VERSION").into()),
            events: ExternalKind::ALL.to_vec(),
            effects: vec![
                EffectKind::ChangeOpen,
                EffectKind::ChangeComment,
                EffectKind::ChangeLabel,
                EffectKind::GitMerge,
                EffectKind::IssueComment,
            ],
            credentials: vec![TOKEN_ENV.into()],
            // 只有合并可以安全重复（审计 005 E5）：执行前会重新读取变更、核对 head 和基线，
            // 已合并的会被拒绝。开单、评论、标签和请评审人重复发会留下重复的结果，不让宿主自动重试。
            retry_safe: vec![EffectKind::GitMerge],
        }
    }

    /// 处理一条 JSON-RPC 请求。
    pub fn handle(&mut self, method: &str, params: &Value) -> R<Value> {
        let to = |v: Result<Value, serde_json::Error>| {
            v.map_err(|e| RpcError::new(codes::INTERNAL, e.to_string()))
        };
        match method {
            "plugin.describe" => to(serde_json::to_value(Self::describe())),
            "watch.poll" => {
                let r = self.poll(params.get("cursor").and_then(Value::as_str))?;
                to(serde_json::to_value(r))
            }
            "effect.execute" => {
                let req: EffectRequest =
                    serde_json::from_value(params.get("request").cloned().unwrap_or(Value::Null))
                        .map_err(|e| RpcError::invalid(format!("request 格式不对：{e}")))?;
                let r = self.execute(&req)?;
                to(serde_json::to_value(r))
            }
            "effect.observe" => {
                let r = params
                    .get("ref")
                    .and_then(Value::as_str)
                    .ok_or_else(|| RpcError::invalid("缺少 ref"))?;
                let o = self.observe(r)?;
                to(serde_json::to_value(o))
            }
            other => Err(RpcError::new(
                codes::METHOD_NOT_FOUND,
                format!("不支持的方法 {other}"),
            )),
        }
    }

    // ---------- HTTP ----------

    fn send(
        &mut self,
        method: &str,
        path: &str,
        body: Option<Value>,
        etag: Option<&str>,
    ) -> R<Response> {
        let token = self.config.token.clone().ok_or_else(|| {
            RpcError::new(
                codes::UNAUTHORIZED,
                format!("没有凭据：内核应通过环境变量 {TOKEN_ENV} 传入令牌"),
            )
        })?;
        let mut req = Request {
            method: method.into(),
            path: path.into(),
            headers: Default::default(),
            body,
        };
        req.headers
            .insert("Accept".into(), "application/vnd.github+json".into());
        req.headers
            .insert("Authorization".into(), format!("Bearer {token}"));
        req.headers
            .insert("X-GitHub-Api-Version".into(), "2022-11-28".into());
        req.headers
            .insert("User-Agent".into(), "cadre-plugin-github".into());
        if let Some(e) = etag {
            req.headers.insert("If-None-Match".into(), e.into());
        }
        let resp = self
            .transport
            .send(&self.config.api, &req)
            .map_err(|e| RpcError::new(codes::TRANSPORT, e))?;
        if resp.status == 304 || (200..300).contains(&resp.status) {
            return Ok(resp);
        }
        Err(api_error(method, path, &resp))
    }

    /// 翻页 GET。`keep_going` 看一页的内容决定还要不要翻下一页。
    fn get_pages(
        &mut self,
        path: &str,
        mut keep_going: impl FnMut(&[Value]) -> bool,
    ) -> R<Vec<Value>> {
        let mut out = Vec::new();
        let mut next = Some(path.to_string());
        let mut pages = 0;
        while let Some(p) = next.take() {
            let resp = self.send("GET", &p, None, None)?;
            let items = page_items(&resp.body);
            let more = keep_going(&items);
            out.extend(items);
            pages += 1;
            if more && pages < MAX_PAGES {
                next = next_link(resp.header("link")).map(|u| self.strip_base(&u));
            }
        }
        Ok(out)
    }

    fn strip_base(&self, url: &str) -> String {
        url.strip_prefix(&self.config.api)
            .unwrap_or(url)
            .to_string()
    }

    /// 仓库的默认分支：`change.open` 没给基线、也没配 `--base` 时用。
    fn default_branch(&mut self) -> R<String> {
        let r = self.send("GET", &self.repo_path(""), None, None)?;
        s(&r.body, "/default_branch")
            .filter(|b| !b.is_empty())
            .map(str::to_string)
            .ok_or_else(|| RpcError::new(codes::INTERNAL, "仓库信息里没有 default_branch"))
    }

    fn repo_path(&self, rest: &str) -> String {
        format!("/repos/{}{rest}", self.config.repo)
    }

    // ---------- watch.poll ----------

    pub fn poll(&mut self, cursor: Option<&str>) -> R<PollResult> {
        let mut cur = Cursor::parse(cursor)?;
        let mut events = Vec::new();

        // 1. 仓库事件：变更请求、评审、议题、评论、推送。
        let first = self.repo_path("/events?per_page=100");
        let resp = self.send("GET", &first, None, cur.etag.as_deref())?;
        if resp.status != 304 {
            let new_etag = resp.header("etag").map(str::to_string);
            let last = cur.event_id.clone();
            let older = |items: &[Value]| {
                items.iter().any(|e| match (s(e, "/id"), &last) {
                    (Some(id), Some(l)) => !id_newer(id, l),
                    _ => false,
                })
            };
            let mut raw = page_items(&resp.body);
            let mut next = if older(&raw) {
                None
            } else {
                next_link(resp.header("link")).map(|u| self.strip_base(&u))
            };
            if let Some(n) = next.take() {
                raw.extend(self.get_pages(&n, |items| !older(items))?);
            }
            let mut fresh: Vec<&Value> = raw
                .iter()
                .filter(|e| match (s(e, "/id"), &last) {
                    (Some(id), Some(l)) => id_newer(id, l),
                    (Some(_), None) => true,
                    _ => false,
                })
                .collect();
            fresh.sort_by(|a, b| {
                let (a, b) = (s(a, "/id").unwrap_or(""), s(b, "/id").unwrap_or(""));
                (a.len(), a).cmp(&(b.len(), b))
            });
            for e in &fresh {
                track_heads(&mut cur.heads, e);
                events.extend(map_repo_event(
                    e,
                    &self.config.repo,
                    &self.config.principals,
                ));
            }
            if let Some(max) = fresh.last().and_then(|e| s(e, "/id")) {
                cur.event_id = Some(max.to_string());
            }
            cur.etag = new_etag;
        }

        // 2. 开着的变更请求 head 上的 check run（含 Actions 的 job，也含第三方检查）。
        for sha in cur.heads.clone() {
            let path = self.repo_path(&format!("/commits/{sha}/check-runs?per_page=100"));
            let resp = self.send("GET", &path, None, None)?;
            for run in resp
                .body
                .get("check_runs")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                if s(run, "/status") == Some("completed") {
                    events.push(map_check_run(
                        run,
                        &self.config.repo,
                        &self.config.principals,
                    ));
                }
            }
        }

        // 3. Actions 工作流运行（覆盖不在变更请求上的运行，例如推到默认分支）。
        let since = cur.runs_since.clone();
        let runs = self.get_pages(
            &self.repo_path("/actions/runs?status=completed&per_page=100"),
            |items| match &since {
                // 首次只看第一页。
                None => false,
                Some(t) => items
                    .iter()
                    .all(|r| s(r, "/updated_at").is_some_and(|u| u > t.as_str())),
            },
        )?;
        let mut newest = since.clone();
        for run in runs.iter().rev() {
            let Some(u) = s(run, "/updated_at") else {
                continue;
            };
            if since.as_deref().is_some_and(|t| u <= t) {
                continue;
            }
            if newest.as_deref().is_none_or(|n| u > n) {
                newest = Some(u.to_string());
            }
            events.push(map_workflow_run(
                run,
                &self.config.repo,
                &self.config.principals,
            ));
        }
        cur.runs_since = newest;

        let cursor = serde_json::to_string(&cur)
            .map_err(|e| RpcError::new(codes::INTERNAL, e.to_string()))?;
        Ok(PollResult {
            events,
            cursor: Some(cursor),
        })
    }

    // ---------- effect.execute ----------

    pub fn execute(&mut self, req: &EffectRequest) -> R<EffectOutcome> {
        if req.plugin != PLUGIN_ID {
            return Err(RpcError::invalid(format!(
                "副作用指定插件 {}，这里是 {PLUGIN_ID}",
                req.plugin
            )));
        }
        let p = &req.params;
        let html = format!("https://github.com/{}", self.config.repo);
        match req.kind {
            EffectKind::ChangeOpen => {
                // 中性参数（协议 §8）：`branch` 是源分支，`base` 是目标基线，可省略。
                let branch = str_param(p, "branch")?;
                let title = str_param(p, "title")?;
                let base = match p
                    .get("base")
                    .and_then(Value::as_str)
                    .filter(|b| !b.is_empty())
                {
                    Some(b) => b.to_string(),
                    None => match self.config.base.clone() {
                        Some(b) => b,
                        None => self.default_branch()?,
                    },
                };
                let body = json!({
                    "head": branch, "base": base, "title": title,
                    "body": p.get("body").and_then(Value::as_str).unwrap_or(""),
                    "draft": p.get("draft").and_then(Value::as_bool).unwrap_or(false),
                });
                let r = self.send("POST", &self.repo_path("/pulls"), Some(body), None)?;
                let n = r.body.get("number").and_then(Value::as_u64).unwrap_or(0);
                Ok(EffectOutcome {
                    external_ref: Some(
                        s(&r.body, "/html_url")
                            .map(str::to_string)
                            .unwrap_or(format!("{html}/pull/{n}")),
                    ),
                    change: Some(change_key(&self.config.repo, n)),
                    // 开单时记下仓库、编号、源分支、目标基线（审计 004 A3）：内核按 `base` 绑定合并目标。
                    detail: json!({
                        "repo": self.config.repo, "number": n, "branch": branch,
                        "base": s(&r.body, "/base/ref").unwrap_or(&base),
                        "head_sha": s(&r.body, "/head/sha"),
                    }),
                })
            }
            EffectKind::ChangeComment | EffectKind::IssueComment => {
                let want = if req.kind == EffectKind::ChangeComment {
                    TargetKind::Change
                } else {
                    TargetKind::Issue
                };
                let n = self.target_of(req, want)?;
                let body = str_param(p, "body")?;
                self.confirm_kind(n, want)?;
                let r = self.send(
                    "POST",
                    &self.repo_path(&format!("/issues/{n}/comments")),
                    Some(json!({ "body": body })),
                    None,
                )?;
                let id = r.body.get("id").and_then(Value::as_u64).unwrap_or(0);
                let kind = if req.kind == EffectKind::ChangeComment {
                    "pull"
                } else {
                    "issues"
                };
                Ok(EffectOutcome {
                    change: None,
                    external_ref: Some(
                        s(&r.body, "/html_url")
                            .map(str::to_string)
                            .unwrap_or(format!("{html}/{kind}/{n}#issuecomment-{id}")),
                    ),
                    detail: json!({ "number": n, "comment_id": id }),
                })
            }
            EffectKind::ChangeLabel => {
                let n = self.target_of(req, TargetKind::Change)?;
                let labels = str_list(p, "labels");
                let reviewers = str_list(p, "reviewers");
                if labels.is_empty() && reviewers.is_empty() {
                    return Err(RpcError::invalid("labels 和 reviewers 至少给一个"));
                }
                self.confirm_kind(n, TargetKind::Change)?;
                if !labels.is_empty() {
                    self.send(
                        "POST",
                        &self.repo_path(&format!("/issues/{n}/labels")),
                        Some(json!({ "labels": labels })),
                        None,
                    )?;
                }
                if !reviewers.is_empty() {
                    // 多步动作（审计 005 E5）：宿主不自动重试 change.label；后一步失败时写明前一步已经做了，
                    // 由值守人决定要不要补，免得整条重发把标签再打一次。
                    self.send(
                        "POST",
                        &self.repo_path(&format!("/pulls/{n}/requested_reviewers")),
                        Some(json!({ "reviewers": reviewers })),
                        None,
                    )
                    .map_err(|mut e| {
                        if !labels.is_empty() {
                            e.message = format!("标签已加上，请评审人这一步失败：{}", e.message);
                            e.data["done_steps"] = json!(["labels"]);
                        }
                        e
                    })?;
                }
                Ok(EffectOutcome {
                    change: None,
                    external_ref: Some(format!("{html}/pull/{n}#labels={}", labels.join(","))),
                    detail: json!({ "number": n, "labels": labels, "reviewers": reviewers }),
                })
            }
            EffectKind::GitMerge => {
                // 合并接口本身只认变更请求，只需静态核对。
                let n = self.target_of(req, TargetKind::Change)?;
                let method = p.get("method").and_then(Value::as_str).unwrap_or("merge");
                if !["merge", "squash", "rebase"].contains(&method) {
                    return Err(RpcError::invalid(format!(
                        "method 只能是 merge/squash/rebase，收到 {method}"
                    )));
                }
                // 合并绑定验收时的提交（审计 003 H4）和目标基线（审计 004 A3）。
                let sha = str_param(p, "sha")?;
                let want_base = p
                    .get("base")
                    .and_then(Value::as_str)
                    .filter(|b| !b.is_empty());
                // 插件契约（协议 §8）：发合并请求前读取当前变更，head 或基线和申请不一致就拒绝，不发请求。
                let pr = self.send("GET", &self.repo_path(&format!("/pulls/{n}")), None, None)?;
                let head = s(&pr.body, "/head/sha").unwrap_or("");
                let base = s(&pr.body, "/base/ref").unwrap_or("");
                if head != sha {
                    return Err(merge_refused(
                        FAIL_HEAD_MISMATCH,
                        format!(
                            "变更 #{n} 当前 head 是 {head}，申请绑定的是 {sha}；没有发合并请求"
                        ),
                    ));
                }
                if let Some(b) = want_base
                    && b != base
                {
                    return Err(merge_refused(
                        FAIL_BASE_MISMATCH,
                        format!("变更 #{n} 当前基线是 {base}，申请绑定的是 {b}；没有发合并请求"),
                    ));
                }
                let body = json!({ "merge_method": method, "sha": sha });
                let path = self.repo_path(&format!("/pulls/{n}/merge"));
                let bound = Bound {
                    number: n,
                    sha,
                    base: want_base,
                };
                let (merged_sha, readback) = match self.send("PUT", &path, Some(body), None) {
                    // 审计 005 E4：成功响应也要明确 merged=true，否则结果不明。
                    Ok(r) if r.body.get("merged").and_then(Value::as_bool) == Some(true) => {
                        (r.body.get("sha").cloned().unwrap_or(Value::Null), None)
                    }
                    Ok(r) => {
                        return Err(merge_unclear(
                            format!(
                                "PUT {path} 返回 {}，但响应没有写明 merged=true；不当作已合并",
                                r.status
                            ),
                            json!({ "response": {
                                "status": r.status, "merged": r.body.get("merged"),
                                "sha": r.body.get("sha"), "message": r.body.get("message"),
                            }}),
                        ));
                    }
                    Err(e) => {
                        let (sha, seen) = self.merge_failed(&bound, e)?;
                        (sha, Some(seen))
                    }
                };
                let mut detail = json!({ "number": n, "sha": merged_sha, "base": base });
                if let Some(seen) = readback {
                    detail["readback"] = seen;
                }
                Ok(EffectOutcome {
                    change: None,
                    external_ref: Some(format!("{html}/pull/{n}#merged")),
                    detail,
                })
            }
            EffectKind::NotifySend => Err(RpcError::invalid("github 插件不执行 notify.send")),
        }
    }

    /// 合并请求失败后按原因分层（审计 004 B5）。409 是 GitHub 明确说 head 不符；
    /// 405、422 等其余拒绝原样带 `rejected`；限流带 `rate_limited`。
    /// 超时、连接断、5xx 结果不明：先读平台状态，按 [`judge_readback`] 的规则判断（审计 005 E4）：
    /// 读回同一变更、head 和基线等于申请绑定值、明确 merged=true 才当成功（返回合并提交和读到的字段）；
    /// 同样一致且明确 merged=false 返回 `not_applied`；其余返回 `unknown`，`data.observed` 带实际字段。
    fn merge_failed(&mut self, bound: &Bound<'_>, mut e: RpcError) -> R<(Value, Value)> {
        let n = bound.number;
        let kind = e.data.get("kind").and_then(Value::as_str).unwrap_or("");
        let status = e.data.get("status").and_then(Value::as_u64);
        if kind == "rejected" && status == Some(409) {
            e.data["kind"] = json!(FAIL_HEAD_MISMATCH);
            return Err(e);
        }
        let unclear = e.code == codes::TRANSPORT || status.is_some_and(|s| s >= 500);
        if !unclear {
            return Err(e);
        }
        let pr = match self.send("GET", &self.repo_path(&format!("/pulls/{n}")), None, None) {
            Ok(pr) => pr,
            Err(read) => {
                return Err(merge_unclear(
                    format!("{}；随后读取变更 #{n} 也失败：{}", e.message, read.message),
                    json!({ "readback_error": read.message }),
                ));
            }
        };
        let seen = observed_fields(&pr.body);
        match judge_readback(bound, &pr.body) {
            Readback::Merged => Ok((
                pr.body
                    .get("merge_commit_sha")
                    .cloned()
                    .unwrap_or(Value::Null),
                seen,
            )),
            Readback::NotMerged => Err(RpcError {
                code: codes::REJECTED,
                message: format!(
                    "{}；随后读取变更 #{n}：head、基线与申请一致，明确没有合并",
                    e.message
                ),
                data: json!({ "kind": FAIL_NOT_APPLIED, "observed": seen }),
            }),
            Readback::Unclear(why) => Err(merge_unclear(
                format!("{}；随后读取变更 #{n}：{why}，结果不明", e.message),
                json!({ "observed": seen }),
            )),
        }
    }

    /// 副作用的作用对象（审计 002 N1）：目标种类必须和副作用类型一致。
    /// 链接写明了种类（`.../pull/N` 是变更请求，`.../issues/N` 是议题）就当场核对，不一致直接拒绝；
    /// 只给编号的，执行前再用 [`Self::confirm_kind`] 向平台确认。
    fn target_of(&self, req: &EffectRequest, want: TargetKind) -> R<u64> {
        let (n, kind) = self.parse_target(req.target.as_deref())?;
        if let Some(kind) = kind
            && kind != want
        {
            return Err(RpcError::invalid(format!(
                "{} 只能作用于{}，target {} 是{}",
                req.kind.as_str(),
                kind_name(want),
                req.target.as_deref().unwrap_or(""),
                kind_name(kind)
            )));
        }
        Ok(n)
    }

    /// 向平台确认编号 `n` 的种类：变更请求查 `/pulls/N`；议题查 `/issues/N` 且不能带
    /// `pull_request`（平台上变更请求也是议题）。
    fn confirm_kind(&mut self, n: u64, want: TargetKind) -> R<()> {
        match want {
            TargetKind::Change => {
                match self.send("GET", &self.repo_path(&format!("/pulls/{n}")), None, None) {
                    Ok(_) => Ok(()),
                    Err(mut e) if e.code == codes::NOT_FOUND => {
                        e.message = format!("#{n} 不是本仓库的变更请求（或不存在）：{}", e.message);
                        Err(e)
                    }
                    Err(e) => Err(e),
                }
            }
            TargetKind::Issue => {
                let r = self.send("GET", &self.repo_path(&format!("/issues/{n}")), None, None)?;
                if r.body.get("pull_request").is_some_and(|v| !v.is_null()) {
                    return Err(RpcError::invalid(format!(
                        "#{n} 是变更请求，issue.comment 只能作用于议题"
                    )));
                }
                Ok(())
            }
        }
    }

    /// 解析 `7`、`#7` 或本仓库的 `.../pull/7`、`.../issues/7` 链接：(编号, 链接写明的种类)。
    fn parse_target(&self, target: Option<&str>) -> R<(u64, Option<TargetKind>)> {
        let t =
            target.ok_or_else(|| RpcError::invalid("缺少 target（变更请求或议题的编号或链接）"))?;
        let t = t.trim().trim_start_matches('#');
        let t = t.split('#').next().unwrap_or(t).trim_end_matches('/');
        if let Ok(n) = t.parse() {
            return Ok((n, None));
        }
        let prefix = format!("https://github.com/{}/", self.config.repo);
        let rest = t.strip_prefix(&prefix).ok_or_else(|| {
            RpcError::invalid(format!("target {t} 不在仓库 {} 里", self.config.repo))
        })?;
        let (kind, n) = rest
            .split_once('/')
            .ok_or_else(|| RpcError::invalid(format!("看不懂 target {t}")))?;
        let kind = match kind {
            "pull" => TargetKind::Change,
            "issues" => TargetKind::Issue,
            _ => return Err(RpcError::invalid(format!("看不懂 target {t}"))),
        };
        let n = n
            .parse()
            .map_err(|_| RpcError::invalid(format!("看不懂 target {t}")))?;
        Ok((n, Some(kind)))
    }

    // ---------- effect.observe ----------

    /// 按 `effect.execute` 返回的引用查是否生效：
    /// `.../pull/N` 存在即生效；`#merged` 看是否已合并；`#labels=a,b` 看标签都在；
    /// `#issuecomment-ID` 看评论存在。
    pub fn observe(&mut self, r: &str) -> R<EffectObservation> {
        let (base, frag) = r.split_once('#').unwrap_or((r, ""));
        let (n, _) = self.parse_target(Some(base))?;
        if let Some(id) = frag.strip_prefix("issuecomment-") {
            let id: u64 = id
                .parse()
                .map_err(|_| RpcError::invalid(format!("看不懂 ref {r}")))?;
            return match self.send(
                "GET",
                &self.repo_path(&format!("/issues/comments/{id}")),
                None,
                None,
            ) {
                Ok(_) => Ok(EffectObservation {
                    effective: true,
                    detail: json!({ "comment_id": id }),
                }),
                Err(e) if e.code == codes::NOT_FOUND => Ok(EffectObservation {
                    effective: false,
                    detail: json!({ "reason": "comment_missing" }),
                }),
                Err(e) => Err(e),
            };
        }
        if let Some(want) = frag.strip_prefix("labels=") {
            let labels = self.get_pages(
                &self.repo_path(&format!("/issues/{n}/labels?per_page=100")),
                |_| true,
            )?;
            let have: BTreeSet<&str> = labels.iter().filter_map(|l| s(l, "/name")).collect();
            let missing: Vec<&str> = want
                .split(',')
                .filter(|w| !w.is_empty() && !have.contains(w))
                .collect();
            return Ok(EffectObservation {
                effective: missing.is_empty(),
                detail: json!({ "missing": missing }),
            });
        }
        let pr = self.send("GET", &self.repo_path(&format!("/pulls/{n}")), None, None)?;
        let merged = pr
            .body
            .get("merged")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let state = s(&pr.body, "/state").unwrap_or("").to_string();
        // 读回的身份和绑定值原样交给内核核对（审计 006 H3）：仓库取平台返回的基线仓库，
        // 编号取返回体里的；缺了就不给 `change`，内核按对不上处理。
        let repo = s(&pr.body, "/base/repo/full_name").unwrap_or(&self.config.repo);
        let change = pr
            .body
            .get("number")
            .and_then(Value::as_u64)
            .map(|num| change_key(repo, num));
        Ok(EffectObservation {
            effective: if frag == "merged" { merged } else { true },
            detail: json!({
                "number": n, "state": state, "merged": merged,
                "change": change, "repo": repo,
                "head_sha": s(&pr.body, "/head/sha"), "base": s(&pr.body, "/base/ref"),
            }),
        })
    }
}

fn kind_name(k: TargetKind) -> &'static str {
    match k {
        TargetKind::Change => "变更请求",
        TargetKind::Issue => "议题",
    }
}

fn page_items(body: &Value) -> Vec<Value> {
    match body {
        Value::Array(a) => a.clone(),
        // 有的列表接口把数组包在对象里，例如 {"workflow_runs": [...]}。
        Value::Object(o) => o
            .values()
            .find_map(|v| v.as_array().cloned())
            .unwrap_or_default(),
        _ => Vec::new(),
    }
}

fn str_param<'a>(p: &'a Value, key: &str) -> R<&'a str> {
    p.get(key)
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty())
        .ok_or_else(|| RpcError::invalid(format!("params 缺少 {key}")))
}

fn str_list(p: &Value, key: &str) -> Vec<String> {
    p.get(key)
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// 合并失败的中性类别（协议 §8，内核按它分层处理）。
pub const FAIL_HEAD_MISMATCH: &str = "head_mismatch";
pub const FAIL_BASE_MISMATCH: &str = "base_mismatch";
pub const FAIL_NOT_APPLIED: &str = "not_applied";
pub const FAIL_UNKNOWN: &str = "unknown";

/// 合并申请绑定的值：变更编号、head 提交、目标基线（可能缺）。
struct Bound<'a> {
    number: u64,
    sha: &'a str,
    base: Option<&'a str>,
}

/// 失败后读回变更请求的结论（审计 005 E4）。
#[derive(Debug, PartialEq)]
enum Readback {
    Merged,
    NotMerged,
    Unclear(String),
}

/// 读回的字段和申请绑定值逐项核对：编号、head、基线都一致才看 `merged`；
/// `merged` 必须是明确的布尔值。缺字段或不一致一律结果不明。
fn judge_readback(bound: &Bound<'_>, pr: &Value) -> Readback {
    let number = pr.get("number").and_then(Value::as_u64);
    if number != Some(bound.number) {
        return Readback::Unclear(format!("读回的编号是 {number:?}，不是 #{}", bound.number));
    }
    let head = s(pr, "/head/sha");
    if head != Some(bound.sha) {
        return Readback::Unclear(format!(
            "读回的 head 是 {}，申请绑定的是 {}",
            head.unwrap_or("（缺失）"),
            bound.sha
        ));
    }
    let base = s(pr, "/base/ref");
    match bound.base {
        Some(want) if base == Some(want) => {}
        Some(want) => {
            return Readback::Unclear(format!(
                "读回的基线是 {}，申请绑定的是 {want}",
                base.unwrap_or("（缺失）")
            ));
        }
        None => return Readback::Unclear("申请没有绑定基线，无从核对".into()),
    }
    match pr.get("merged").and_then(Value::as_bool) {
        Some(true) => Readback::Merged,
        Some(false) => Readback::NotMerged,
        None => Readback::Unclear("读回的数据没有 merged 字段".into()),
    }
}

/// 读回的实际字段，原样留给值守人核对。
fn observed_fields(pr: &Value) -> Value {
    json!({
        "number": pr.get("number"), "head_sha": pr.pointer("/head/sha"),
        "base": pr.pointer("/base/ref"), "merged": pr.get("merged"),
        "state": pr.get("state"), "merge_commit_sha": pr.get("merge_commit_sha"),
    })
}

/// 结果不明的合并：类别 `unknown`，`extra` 的字段并进 `data`。
fn merge_unclear(message: String, extra: Value) -> RpcError {
    let mut data = json!({ "kind": FAIL_UNKNOWN });
    if let Value::Object(m) = extra {
        for (k, v) in m {
            data[k] = v;
        }
    }
    RpcError {
        code: codes::REJECTED,
        message,
        data,
    }
}

/// 插件自己拒绝（或确认没生效）的合并：带中性类别。
fn merge_refused(kind: &str, message: String) -> RpcError {
    RpcError {
        code: codes::REJECTED,
        message,
        data: json!({ "kind": kind }),
    }
}

/// 把 HTTP 错误翻成 JSON-RPC 错误。
pub fn api_error(method: &str, path: &str, resp: &Response) -> RpcError {
    let msg = s(&resp.body, "/message").unwrap_or("").to_string();
    let what = format!("{method} {path} 返回 {}：{msg}", resp.status);
    let remaining_zero = resp.header("x-ratelimit-remaining") == Some("0");
    let retry_after = resp
        .header("retry-after")
        .and_then(|v| v.parse::<u64>().ok());
    let limited = resp.status == 429
        || (resp.status == 403
            && (remaining_zero || retry_after.is_some() || msg.contains("rate limit")));
    let (code, mut data) = if limited {
        (
            codes::RATE_LIMITED,
            json!({
                "kind": "rate_limited",
                "retry_after": retry_after,
                "reset": resp.header("x-ratelimit-reset").and_then(|v| v.parse::<u64>().ok()),
            }),
        )
    } else {
        match resp.status {
            401 => (codes::UNAUTHORIZED, json!({ "kind": "unauthorized" })),
            403 => (
                codes::FORBIDDEN,
                json!({ "kind": "forbidden", "hint": "令牌缺少所需权限，见 docs/plugins/github.md" }),
            ),
            // 没权限的私有仓库也返回 404。
            404 => (
                codes::NOT_FOUND,
                json!({ "kind": "not_found", "hint": "对象不存在，或令牌看不到这个仓库" }),
            ),
            405 | 409 | 422 => (codes::REJECTED, json!({ "kind": "rejected" })),
            _ => (codes::INTERNAL, json!({ "kind": "http_error" })),
        }
    };
    data["status"] = json!(resp.status);
    RpcError {
        code,
        message: what,
        data,
    }
}

// ---------- 事件映射 ----------

/// 变更请求的稳定引用："仓库#编号"。change.open 的执行结果和事件的 `change` 用同一写法。
pub fn change_key(repo: &str, number: u64) -> String {
    format!("{repo}#{number}")
}

/// 事件所属变更请求、对应提交：(change, head_sha)。
type Link = (Option<String>, Option<String>);

#[allow(clippy::too_many_arguments)]
fn neutral(
    id: String,
    kind: ExternalKind,
    external_ref: &str,
    link: Link,
    account: &str,
    body: Option<&str>,
    mut data: Value,
    principals: &[String],
) -> WatchEvent {
    let trusted = principals.iter().any(|p| p == account);
    if body.is_some() {
        // 非负责人写的正文一律不可信（AUT-4）；内核落账时还会按账号再判一次。
        data["body_trusted"] = json!(trusted);
    }
    WatchEvent {
        id,
        kind,
        external_ref: external_ref.to_string(),
        change: link.0,
        head_sha: link.1,
        actor: ExternalActor {
            account: account.to_string(),
        },
        body: body.map(str::to_string),
        data,
        occurred_at: None,
    }
}

/// 负责人的动作额外产出一条 `principal.acted`。
fn principal_acted(base: &WatchEvent, action: &str, principals: &[String]) -> Option<WatchEvent> {
    principals
        .contains(&base.actor.account)
        .then(|| WatchEvent {
            id: format!("{}:principal", base.id),
            kind: ExternalKind::PrincipalActed,
            external_ref: base.external_ref.clone(),
            change: base.change.clone(),
            head_sha: base.head_sha.clone(),
            actor: base.actor.clone(),
            body: None,
            data: json!({ "action": action, "event": base.id }),
            occurred_at: None,
        })
}

/// 旧开单别名用的变更链接（审计 005 F1）：只有事件所属仓库就是配置的仓库、PR 的 `html_url`
/// 恰好等于按仓库和编号拼出的链接时才给；对不上（仓库不符、编号缺失或冲突）就不给，内核不会凭它认领。
fn change_link(e: &Value, p: &Value, repo: &str) -> Option<String> {
    if s(e, "/repo/name").is_some_and(|name| name != repo) {
        return None;
    }
    let n = p["pull_request"].get("number").and_then(Value::as_u64)?;
    let url = s(p, "/pull_request/html_url")?;
    (url == format!("https://github.com/{repo}/pull/{n}")).then(|| url.to_string())
}

/// 把一条仓库事件（`/repos/{repo}/events` 的元素）映射成中性事件。不关心的事件返回空。
/// `repo` 是配置的仓库（`owner/name`），用来写变更请求的稳定引用。
pub fn map_repo_event(e: &Value, repo: &str, principals: &[String]) -> Vec<WatchEvent> {
    let Some(eid) = s(e, "/id") else {
        return Vec::new();
    };
    let id = format!("gh-event:{eid}");
    let actor = s(e, "/actor/login").unwrap_or("");
    let at = s(e, "/created_at");
    let p = e.get("payload").cloned().unwrap_or(Value::Null);
    let action = s(&p, "/action").unwrap_or("");
    let key = |n: Option<&Value>| n.and_then(Value::as_u64).map(|n| change_key(repo, n));
    let link = |p: &Value| change_link(e, p, repo);
    let mut out = Vec::new();
    let mut push = |ev: WatchEvent, act: &str| {
        let extra = principal_acted(&ev, act, principals);
        out.push(ev);
        out.extend(extra);
    };
    match s(e, "/type").unwrap_or("") {
        "PullRequestEvent" => {
            let pr = &p["pull_request"];
            let merged = pr.get("merged").and_then(Value::as_bool).unwrap_or(false)
                || pr.get("merged_at").is_some_and(|v| !v.is_null());
            let (kind, act) = match action {
                "opened" | "reopened" => (ExternalKind::ChangeOpened, "opened_change"),
                "closed" if merged => (ExternalKind::ChangeMerged, "merged"),
                "closed" => (ExternalKind::ChangeClosed, "closed_change"),
                _ => (ExternalKind::ChangeUpdated, "updated_change"),
            };
            let body = matches!(action, "opened" | "edited")
                .then(|| s(pr, "/body"))
                .flatten();
            let data = json!({
                "action": action, "number": p.get("number").or(pr.get("number")),
                "title": pr.get("title"), "head": s(pr, "/head/ref"), "head_sha": s(pr, "/head/sha"),
                "base": s(pr, "/base/ref"), "created_at": at,
            });
            push(
                neutral(
                    id,
                    kind,
                    s(pr, "/html_url").unwrap_or(""),
                    (
                        key(p.get("number").or(pr.get("number"))),
                        s(pr, "/head/sha").map(str::to_string),
                    ),
                    actor,
                    body,
                    data,
                    principals,
                ),
                act,
            );
        }
        "PullRequestReviewEvent" => {
            let r = &p["review"];
            let verdict = match s(r, "/state").unwrap_or("").to_ascii_lowercase().as_str() {
                "approved" => "approve",
                "changes_requested" => "request_changes",
                _ => "comment",
            };
            let data = json!({
                "verdict": verdict, "number": p["pull_request"].get("number"),
                "change": s(&p, "/pull_request/html_url"),
                "change_link": link(&p), "created_at": at,
            });
            let url = s(r, "/html_url")
                .or(s(&p, "/pull_request/html_url"))
                .unwrap_or("");
            push(
                neutral(
                    id,
                    ExternalKind::ReviewSubmitted,
                    url,
                    (
                        key(p["pull_request"].get("number")),
                        s(r, "/commit_id").map(str::to_string),
                    ),
                    actor,
                    s(r, "/body"),
                    data,
                    principals,
                ),
                "reviewed",
            );
        }
        "PullRequestReviewCommentEvent" if action == "created" => {
            let c = &p["comment"];
            let data = json!({
                "path": c.get("path"), "line": c.get("line"), "number": p["pull_request"].get("number"),
                "change": s(&p, "/pull_request/html_url"),
                "change_link": link(&p), "created_at": at,
            });
            push(
                neutral(
                    id,
                    ExternalKind::ReviewComment,
                    s(c, "/html_url").unwrap_or(""),
                    (
                        key(p["pull_request"].get("number")),
                        s(c, "/commit_id").map(str::to_string),
                    ),
                    actor,
                    s(c, "/body"),
                    data,
                    principals,
                ),
                "replied",
            );
        }
        "IssueCommentEvent" if action == "created" => {
            let c = &p["comment"];
            let on_change = p["issue"].get("pull_request").is_some_and(|v| !v.is_null());
            // 变更请求下的普通讨论算评审意见，没有文件和行号。
            let kind = if on_change {
                ExternalKind::ReviewComment
            } else {
                ExternalKind::IssueComment
            };
            let data = json!({
                "number": p["issue"].get("number"), "on_change": on_change,
                "thread": s(&p, "/issue/html_url"), "created_at": at,
            });
            push(
                neutral(
                    id,
                    kind,
                    s(c, "/html_url").unwrap_or(""),
                    (
                        on_change.then(|| key(p["issue"].get("number"))).flatten(),
                        None,
                    ),
                    actor,
                    s(c, "/body"),
                    data,
                    principals,
                ),
                "replied",
            );
        }
        "IssuesEvent" => {
            let i = &p["issue"];
            let (kind, act) = match action {
                "opened" | "reopened" => (ExternalKind::IssueOpened, "opened_issue"),
                "closed" => (ExternalKind::IssueClosed, "closed_issue"),
                _ => return out,
            };
            let body = (action == "opened").then(|| s(i, "/body")).flatten();
            let data = json!({ "action": action, "number": i.get("number"), "title": i.get("title"), "created_at": at });
            push(
                neutral(
                    id,
                    kind,
                    s(i, "/html_url").unwrap_or(""),
                    (None, None),
                    actor,
                    body,
                    data,
                    principals,
                ),
                act,
            );
        }
        "PushEvent" => {
            // 推送没有中性事件类型，只在负责人推送时记 principal.acted。
            if principals.iter().any(|p| p == actor) {
                let r = s(&p, "/ref").unwrap_or("");
                out.push(WatchEvent {
                    id: format!("{id}:principal"),
                    kind: ExternalKind::PrincipalActed,
                    external_ref: format!("{}#{r}", s(e, "/repo/name").unwrap_or("")),
                    change: None,
                    head_sha: s(&p, "/head").map(str::to_string),
                    actor: ExternalActor { account: actor.into() },
                    body: None,
                    data: json!({ "action": "pushed", "ref": r, "head_sha": s(&p, "/head"), "created_at": at }),
                    occurred_at: None,
                });
            }
        }
        _ => {}
    }
    // 外部时间（审计 005 E1）：平台事件的创建时间，供内核按外部时间排序。
    let occurred = at.and_then(rfc3339_ms);
    for ev in &mut out {
        ev.occurred_at = occurred;
    }
    out
}

/// RFC 3339 时间（`2026-12-17T08:00:00Z`、带小数秒或 `+08:00` 偏移）→ 毫秒级 Unix 时间戳。
/// 格式不对返回 `None`：宁可缺时间，也不填错的时间。
pub fn rfc3339_ms(t: &str) -> Option<Timestamp> {
    let b = t.trim().as_bytes();
    let num = |r: std::ops::Range<usize>| -> Option<i64> {
        let s = std::str::from_utf8(b.get(r)?).ok()?;
        s.bytes()
            .all(|c| c.is_ascii_digit())
            .then(|| s.parse().ok())
            .flatten()
    };
    if b.len() < 20 || b[4] != b'-' || b[7] != b'-' || !matches!(b[10], b'T' | b't' | b' ') {
        return None;
    }
    if b[13] != b':' || b[16] != b':' {
        return None;
    }
    let (y, mo, d) = (num(0..4)?, num(5..7)?, num(8..10)?);
    let (h, mi, sec) = (num(11..13)?, num(14..16)?, num(17..19)?);
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || h > 23 || mi > 59 || sec > 60 {
        return None;
    }
    let mut i = 19;
    let mut ms = 0i64;
    if b[i] == b'.' {
        i += 1;
        let start = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        if i == start {
            return None;
        }
        let frac = std::str::from_utf8(&b[start..i.min(start + 3)]).ok()?;
        ms = frac.parse::<i64>().ok()? * 10i64.pow(3 - frac.len() as u32);
    }
    let offset_min = match b.get(i..)? {
        [b'Z' | b'z'] => 0,
        [sign @ (b'+' | b'-'), h1, h2, b':', m1, m2] => {
            let digits = [*h1, *h2, *m1, *m2];
            if !digits.iter().all(u8::is_ascii_digit) {
                return None;
            }
            let v = |x: u8, y: u8| i64::from((x - b'0') * 10 + (y - b'0'));
            let m = v(*h1, *h2) * 60 + v(*m1, *m2);
            if *sign == b'+' { m } else { -m }
        }
        _ => return None,
    };
    // 公历日期 → 自 1970-01-01 起的天数（Howard Hinnant 的 days_from_civil）。
    let yy = if mo <= 2 { y - 1 } else { y };
    let era = yy.div_euclid(400);
    let yoe = yy - era * 400;
    let mp = (mo + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let secs = days * 86_400 + h * 3600 + mi * 60 + sec - offset_min * 60;
    Some(secs * 1000 + ms)
}

/// 检查结果和变更请求的关联（审计 005 E2）：平台在运行或 job 上给出的 `pull_requests`。
/// 只认指向本仓库的条目：唯一一个就填 `change`；多个把候选放进 `data.change_candidates`，
/// 不填 `change`；没有关联又不知道来源分支，标 `data.attribution = "ambiguous"`，内核不据此返工。
fn check_link(run: &Value, repo: &str, branch: Option<&str>, data: &mut Value) -> Option<String> {
    let suffix = format!("/repos/{repo}");
    let mut keys: Vec<String> = Vec::new();
    for pr in run
        .get("pull_requests")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(n) = pr.get("number").and_then(Value::as_u64) else {
            continue;
        };
        // 平台会把别的仓库（例如 fork）的同 SHA 变更请求也列进来：基线仓库不是本仓库的不认。
        let base_repo = s(pr, "/base/repo/url")
            .or(s(pr, "/url").and_then(|u| u.rsplit_once("/pulls/").map(|(r, _)| r)));
        if base_repo.is_some_and(|u| !u.ends_with(&suffix)) {
            continue;
        }
        let k = change_key(repo, n);
        if !keys.contains(&k) {
            keys.push(k);
        }
    }
    let attribution = match (keys.len(), branch.is_some_and(|b| !b.is_empty())) {
        (1, _) => "change",
        (0, true) => "branch",
        _ => "ambiguous",
    };
    data["attribution"] = json!(attribution);
    if keys.len() > 1 {
        data["change_candidates"] = json!(keys);
    }
    (keys.len() == 1).then(|| keys.remove(0))
}

fn conclusion(c: Option<&str>) -> &'static str {
    match c.unwrap_or("") {
        "success" => "success",
        "cancelled" => "cancelled",
        "skipped" | "neutral" => "neutral",
        _ => "failure",
    }
}

/// check run → `check.completed`。执行者记为检查所属的应用。
/// PR 关联和来源分支按 [`check_link`] 处理；分支取 `check_suite.head_branch`（有就带）。
pub fn map_check_run(run: &Value, repo: &str, principals: &[String]) -> WatchEvent {
    let id = run.get("id").map(|v| v.to_string()).unwrap_or_default();
    let app = s(run, "/app/slug").unwrap_or("unknown");
    let branch = s(run, "/check_suite/head_branch");
    let mut data = json!({
        "source_kind": "check_run", "name": run.get("name"),
        "conclusion": conclusion(s(run, "/conclusion")), "raw_conclusion": run.get("conclusion"),
        "head_sha": run.get("head_sha"), "completed_at": run.get("completed_at"),
        "branch": branch,
    });
    let change = check_link(run, repo, branch, &mut data);
    let mut ev = neutral(
        format!("gh-check-run:{id}"),
        ExternalKind::CheckCompleted,
        s(run, "/html_url").unwrap_or(""),
        (change, s(run, "/head_sha").map(str::to_string)),
        &format!("app/{app}"),
        None,
        data,
        principals,
    );
    ev.occurred_at = s(run, "/completed_at").and_then(rfc3339_ms);
    ev
}

/// Actions 工作流运行 → `check.completed`。同一运行重跑算新事件（ID 带 attempt）。
/// 保留平台给的 PR 关联（[`check_link`]）和来源分支 `head_branch`。
pub fn map_workflow_run(run: &Value, repo: &str, principals: &[String]) -> WatchEvent {
    let id = run.get("id").map(|v| v.to_string()).unwrap_or_default();
    let attempt = run.get("run_attempt").and_then(Value::as_u64).unwrap_or(1);
    let actor = s(run, "/triggering_actor/login")
        .or(s(run, "/actor/login"))
        .unwrap_or("");
    let branch = s(run, "/head_branch");
    let mut data = json!({
        "source_kind": "workflow_run", "name": run.get("name"),
        "conclusion": conclusion(s(run, "/conclusion")), "raw_conclusion": run.get("conclusion"),
        "head_sha": run.get("head_sha"), "branch": branch,
        "event": run.get("event"), "updated_at": run.get("updated_at"),
    });
    let change = check_link(run, repo, branch, &mut data);
    let mut ev = neutral(
        format!("gh-workflow-run:{id}:{attempt}"),
        ExternalKind::CheckCompleted,
        s(run, "/html_url").unwrap_or(""),
        (change, s(run, "/head_sha").map(str::to_string)),
        actor,
        None,
        data,
        principals,
    );
    ev.occurred_at = s(run, "/updated_at").and_then(rfc3339_ms);
    ev
}

/// 维护游标里的 head 列表：变更请求打开或推了新提交就加，关了就去掉旧的。
fn track_heads(heads: &mut Vec<String>, e: &Value) {
    if s(e, "/type") != Some("PullRequestEvent") {
        return;
    }
    let Some(sha) = s(e, "/payload/pull_request/head/sha") else {
        return;
    };
    let action = s(e, "/payload/action").unwrap_or("");
    heads.retain(|h| h != sha);
    if action != "closed" {
        heads.push(sha.to_string());
        if heads.len() > MAX_HEADS {
            heads.remove(0);
        }
    }
}

#[cfg(test)]
mod tests;
