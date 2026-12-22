//! 命令的实际逻辑。CLI 和 MCP 共用同一套：输入是普通结构体，输出是 [`Reply`]。

use std::fmt::Write as _;
use std::path::PathBuf;

use cadre_kernel::{Kernel, TickFinding};
use cadre_packet::PacketRequest;
use cadre_types::*;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::ctx::{Ctx, DB_ENV, SHIFT_DEADLINE_ENV, TOKEN_ENV};
use crate::git;
use crate::output::{CliError, CliResult, Reply};
use crate::style::{Mark, Style, max_width, pad, truncate, width as text_width};
use crate::tools;

/// 命令清单：describe 输出用。
pub const COMMANDS: &[(&str, &str)] = &[
    ("cadre init", "建库"),
    (
        "cadre describe",
        "协议版本、当前令牌对应的席位与范围、命令清单",
    ),
    (
        "cadre goal new --title T --intent I [--charter-file F] [--mode deliver] [--project <repo路径>]",
        "新建目标（Principal）",
    ),
    (
        "cadre goal close <G-n> [--reason R] [--force]",
        "关闭目标（Principal）；有会话持有租约或有未完结承诺时拒绝，--force 强行关闭",
    ),
    (
        "cadre goal list [--all] | cadre status [--all] [--project <路径>] [--html [文件]] [--open]",
        "目标、承诺、租约、运行中的会话（支持按项目筛选与单文件 HTML 视图）",
    ),
    (
        "cadre commit new --goal G --title T [--check \"<cmd>\"]… [--criterion …]… [--risk low|medium|high] [--traces …]… [--branch B]",
        "新建承诺；有令牌时以会话身份，否则以 Principal",
    ),
    (
        "cadre join --seat <席位> --scope <ID> [--runner manual] [--model M]",
        "开会话并取得租约，打印令牌",
    ),
    (
        "cadre brief [--budget 8000] [--consume]",
        "当前会话的交接包",
    ),
    (
        "cadre checkpoint --situation S --next N [--known …]… [--ruled-out …]… [--risk …]… [--question …]… [--artifact branch@sha]… [--confidence low|medium|high] [--cite …]… | --from-json <文件|->",
        "写检查点并续租",
    ),
    ("cadre run -- <cmd…>", "执行命令并记录凭证（claim 要引用）"),
    (
        "cadre claim --commitment C [--sha SHA] --receipt R-1… [--notes …]",
        "提交完成声明并过闸门，不通过时退出码 2",
    ),
    (
        "cadre decide --question Q --choice C --rationale R --cost X [--one-way]",
        "记录授权内的决定",
    ),
    (
        "cadre message <范围> <正文> [--fyi] [--untrusted <来源>]",
        "给目标或承诺发消息",
    ),
    (
        "cadre release --situation S --next N",
        "写最后一个检查点，释放租约，结束班次",
    ),
    (
        "cadre show <ID> [--events] [--checkpoints]",
        "查看任意对象或它的事件",
    ),
    (
        "cadre report [--since 7d] [--until <UTC 时间>] [--html [文件]] [--open]",
        "负责人简报：进展、花费、待拍板，同一时间窗输出不变（支持单文件 HTML 视图）",
    ),
    ("cadre tick | cadre verify", "手动 tick；校验哈希链"),
    (
        "cadre serve [--runner claude-code] [--plugins <文件>] [--once]",
        "调度循环：派工，并按插件配置轮询、开变更请求、执行已批准的副作用",
    ),
    (
        "cadre approve <E-n> [--note N] | cadre reject <E-n> [--reason R]",
        "负责人批准或拒绝待拍板的副作用",
    ),
    ("cadre mcp", "stdio MCP 服务"),
];

// ------------------------------------------------------------------ 输入

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct CheckpointIn {
    pub situation: String,
    #[serde(alias = "next")]
    pub next_action: String,
    pub background: Vec<String>,
    pub known: Vec<String>,
    pub ruled_out: Vec<String>,
    #[serde(alias = "risk")]
    pub risks: Vec<String>,
    #[serde(alias = "questions", alias = "question")]
    pub open_questions: Vec<String>,
    #[serde(alias = "artifact")]
    pub artifacts: Vec<String>,
    pub confidence: Option<Confidence>,
    #[serde(alias = "cite")]
    pub cites: Vec<String>,
}

impl CheckpointIn {
    fn into_new(self) -> NewCheckpoint {
        NewCheckpoint {
            situation: self.situation,
            background: self.background,
            known: self.known,
            ruled_out: self.ruled_out,
            risks: self.risks,
            next_action: self.next_action,
            open_questions: self.open_questions,
            artifacts: self.artifacts,
            confidence: self.confidence,
            cites: self.cites,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct BriefIn {
    #[serde(alias = "budget")]
    pub budget_tokens: usize,
    pub consume: bool,
}

impl Default for BriefIn {
    fn default() -> Self {
        Self {
            budget_tokens: 8000,
            consume: false,
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct ShowIn {
    #[serde(alias = "ref")]
    pub id: String,
    pub events: bool,
    pub checkpoints: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct CommitIn {
    pub goal: String,
    pub title: String,
    #[serde(alias = "check")]
    pub checks: Vec<String>,
    #[serde(alias = "criterion")]
    pub criteria: Vec<String>,
    pub risk: Option<Risk>,
    #[serde(alias = "traces")]
    pub traces_to: Vec<String>,
    pub branch: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct ClaimIn {
    pub commitment: String,
    pub sha: Option<String>,
    pub base: Option<String>,
    #[serde(alias = "receipt")]
    pub receipts: Vec<String>,
    pub notes: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct DecideIn {
    pub question: String,
    pub choice: String,
    pub rationale: String,
    #[serde(alias = "cost")]
    pub cost_if_wrong: String,
    pub one_way: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct MessageIn {
    #[serde(alias = "scope")]
    pub to: String,
    pub body: String,
    pub kind: Option<MessageKind>,
    pub fyi: bool,
    #[serde(alias = "untrusted")]
    pub untrusted_source: Option<String>,
}

#[derive(Debug, Clone)]
pub struct GoalNewIn {
    pub title: String,
    pub intent: String,
    pub charter_file: Option<PathBuf>,
    pub mode: GoalMode,
    pub project: Option<PathBuf>,
}

#[derive(Debug, Clone)]
pub struct GoalCloseIn {
    pub goal: String,
    pub reason: Option<String>,
    pub force: bool,
}

#[derive(Debug, Clone)]
pub struct JoinIn {
    pub seat: Seat,
    pub scope: String,
    pub runner: String,
    pub model: String,
}

// ------------------------------------------------------------------ 小工具

fn now() -> Timestamp {
    SystemClock.now()
}

/// 租约剩余时间的中文描述。
fn remaining(expires_at: Timestamp, now: Timestamp) -> String {
    let ms = expires_at - now;
    if ms <= 0 {
        "已过期".to_string()
    } else {
        format!("还剩 {} 分钟", (ms + 59_999) / 60_000)
    }
}

/// 距今多久的中文描述（向下取整，不足一分钟写“刚刚”）。
fn ago(at: Timestamp, now: Timestamp) -> String {
    let secs = ((now - at) / 1000).max(0);
    match secs {
        0..=59 => "刚刚".to_string(),
        60..=3599 => format!("{} 分钟前", secs / 60),
        3600..=86399 => format!("{} 小时前", secs / 3600),
        _ => format!("{} 天前", secs / 86400),
    }
}

fn remaining_text(minutes: i64) -> String {
    if minutes <= 0 {
        "已到期".to_string()
    } else {
        format!("还剩 {minutes} 分钟")
    }
}

/// 距离 `at` 还剩的整分钟数，向上取整；已过则为 0。
fn minutes_left(at: Timestamp, now: Timestamp) -> i64 {
    ((at - now).max(0) + 59_999) / 60_000
}

/// 毫秒时间戳 → UTC 的 `YYYY-MM-DDTHH:MM:SSZ`。
pub(crate) fn iso_utc(ms: Timestamp) -> String {
    let secs = ms.div_euclid(1000);
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // 公历日期换算（Howard Hinnant 的 civil_from_days）
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

/// 租约的 describe 视图：到期时间与剩余分钟。
fn lease_view(l: &Option<Lease>, now: Timestamp) -> Value {
    match l {
        Some(l) => json!({
            "session": l.session, "epoch": l.epoch, "expires_at": l.expires_at,
            "expires_at_iso": iso_utc(l.expires_at),
            "remaining_minutes": minutes_left(l.expires_at, now),
        }),
        None => Value::Null,
    }
}

/// 班次截止时间：serve 派班时写进环境变量（毫秒时间戳）。
/// 没设置返回 `Ok(None)`；值不对返回 `Err(提示)`。
fn shift_view(raw: Option<&str>, now: Timestamp) -> std::result::Result<Option<Value>, String> {
    let Some(raw) = raw.map(str::trim).filter(|r| !r.is_empty()) else {
        return Ok(None);
    };
    let deadline: Timestamp = raw
        .parse()
        .map_err(|_| format!("{SHIFT_DEADLINE_ENV}={raw} 不是毫秒时间戳，班次剩余时长未显示"))?;
    Ok(Some(json!({
        "deadline": deadline,
        "deadline_iso": iso_utc(deadline),
        "remaining_minutes": minutes_left(deadline, now),
    })))
}

/// 给人看的命令里需要引用时，整串用单引号包起来。
pub fn shell_quote(s: &str) -> String {
    if !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "_@%+=:,./-".contains(c))
    {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    }
}

fn lease_json(l: &Option<Lease>) -> Value {
    match l {
        Some(l) => json!({"session": l.session, "epoch": l.epoch, "expires_at": l.expires_at}),
        None => Value::Null,
    }
}

/// 范围的概况：类型、标题、状态；承诺还带检查和判断标准。
fn scope_info(k: &Kernel, scope: &str) -> Value {
    if scope.starts_with("G-")
        && let Ok(g) = k.goal(scope)
    {
        return json!({"kind": "goal", "id": g.id, "title": g.title, "status": g.status, "project": g.project});
    }
    if scope.starts_with("C-")
        && let Ok(c) = k.commitment(scope)
    {
        return json!({
            "kind": "commitment", "id": c.id, "title": c.title, "status": c.status,
            "goal": c.goal, "branch": c.branch,
            "checks": c.acceptance.checks.iter().map(|x| x.spec()).collect::<Vec<_>>(),
            "criteria": c.acceptance.criteria,
        });
    }
    json!({"id": scope})
}

/// 范围是承诺时，列出还要做的验收动作。
pub fn scope_next(k: &Kernel, scope: &str) -> Vec<String> {
    if !scope.starts_with("C-") {
        return Vec::new();
    }
    let Ok(c) = k.commitment(scope) else {
        return Vec::new();
    };
    let mut v: Vec<String> = c
        .acceptance
        .checks
        .iter()
        .map(|ch| format!("验收检查：{}", cadre_types::run_command_line(&ch.run)))
        .collect();
    v.push(format!(
        "检查都通过后：cadre claim --commitment {} --receipt <凭证ID>…",
        c.id
    ));
    v
}

fn mcp_config(ctx: &Ctx, token: &str) -> Value {
    let exe = std::env::current_exe()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|_| "cadre".into());
    json!({"mcpServers": {"cadre": {
        "command": exe,
        "args": ["mcp"],
        "env": {TOKEN_ENV: token, DB_ENV: ctx.db.display().to_string()},
    }}})
}

// ------------------------------------------------------------------ init / describe

pub fn init(ctx: &Ctx) -> CliResult<Reply> {
    let k = ctx.kernel()?;
    let events = k.verify_chain()?;
    Ok(Reply::new(
        json!({"db": ctx.db, "realm": ctx.realm(), "events": events}),
        format!(
            "账本已就绪：{}（realm {}，{} 条事件）",
            ctx.db.display(),
            ctx.realm(),
            events
        ),
    )
    .with_next(vec![
        "新建目标：cadre goal new --title <标题> --intent <意图> [--project <仓库路径>]".into(),
    ]))
}

pub fn describe(ctx: &Ctx) -> CliResult<Reply> {
    let k = ctx.kernel()?;
    let mut notices = Vec::new();
    let mut session = Value::Null;
    if let Some(token) = &ctx.token {
        match k.authenticate(token) {
            Ok(s) => {
                let t = now();
                let lease = k.lease(&s.scope).ok().flatten();
                let shift = shift_view(std::env::var(SHIFT_DEADLINE_ENV).ok().as_deref(), t)
                    .unwrap_or_else(|msg| {
                        notices.push(msg);
                        None
                    });
                session = json!({
                    "id": s.id, "seat": s.seat, "scope": s.scope, "epoch": s.epoch,
                    "runner": s.runner, "model": s.model, "status": s.status,
                    "lease": lease_view(&lease, t),
                    "shift": shift,
                    "scope_info": scope_info(&k, &s.scope),
                });
            }
            Err(e) => notices.push(format!(
                "令牌无效或会话已结束（{}）。修复：{}",
                e.message, e.fix
            )),
        }
    }
    let commands: Vec<Value> = COMMANDS
        .iter()
        .map(|(usage, summary)| json!({"usage": usage, "summary": summary}))
        .collect();
    let data = json!({
        "protocol": "cadre-protocol v1",
        "version": env!("CARGO_PKG_VERSION"),
        "realm": k.config().realm,
        "db": ctx.db,
        "session": session,
        "commands": commands,
        "tools": tools::describe_tools(),
    });

    let st = Style::stdout();
    let mut h = String::new();
    let _ = writeln!(
        h,
        "{}  {}",
        st.brand("cadre"),
        st.meta(&[
            "组织协议 v1".into(),
            format!("realm {}", k.config().realm),
            ctx.db.display().to_string(),
        ])
    );
    let _ = writeln!(h);
    match data["session"].as_object() {
        Some(s) => {
            let info = &s["scope_info"];
            let sid = s["id"].as_str().unwrap_or("");
            let scope = s["scope"].as_str().unwrap_or("");
            let lead = format!(
                "{} {sid}  {} @ {scope}",
                Mark::Active.symbol(),
                s["seat"].as_str().unwrap_or("")
            );
            let row = st.row(
                0,
                &lead,
                info["title"].as_str().unwrap_or("-"),
                &format!("epoch {}", s["epoch"]),
            );
            let _ = writeln!(h, "{}", row.replacen(scope, &st.focus(scope), 1));
            match s["lease"].as_object() {
                Some(l) => {
                    let _ = writeln!(
                        h,
                        "  {}",
                        st.meta(&[
                            format!("租约到期 {}", l["expires_at_iso"].as_str().unwrap_or("")),
                            remaining_text(l["remaining_minutes"].as_i64().unwrap_or(0)),
                        ])
                    );
                }
                None => {
                    let _ = writeln!(h, "  {}", st.attention("当前没有持有租约"));
                }
            }
            if let Some(shift) = s["shift"].as_object() {
                let _ = writeln!(
                    h,
                    "  {}",
                    st.meta(&[
                        format!("班次截止 {}", shift["deadline_iso"].as_str().unwrap_or("")),
                        remaining_text(shift["remaining_minutes"].as_i64().unwrap_or(0)),
                    ])
                );
            }
        }
        None => {
            let _ = writeln!(
                h,
                "{}",
                st.dim(&format!("没有会话令牌（环境变量 {TOKEN_ENV}）"))
            );
        }
    }
    let _ = writeln!(h);
    let _ = writeln!(h, "命令");
    for (usage, summary) in COMMANDS {
        let _ = writeln!(h, "  {usage}");
        let _ = writeln!(h, "      {}", st.dim(summary));
    }
    let _ = writeln!(h);
    let _ = writeln!(h, "{}", st.next("协议全文：cadre brief"));
    Ok(Reply::new(data, h).with_notices(notices))
}

// ------------------------------------------------------------------ 目标、承诺、概览

pub fn goal_new(ctx: &Ctx, i: GoalNewIn) -> CliResult<Reply> {
    let k = ctx.kernel()?;
    let charter = match &i.charter_file {
        Some(p) => std::fs::read_to_string(p).map_err(|e| {
            CliError::io(
                format!("读不了契约文件 {}：{e}", p.display()),
                "检查 --charter-file 路径",
            )
        })?,
        None => format!("# {}\n\n{}\n", i.title, i.intent),
    };
    let project = match &i.project {
        Some(p) => {
            let abs = std::fs::canonicalize(p).map_err(|e| {
                CliError::invalid(
                    format!("项目路径 {} 不可用：{e}", p.display()),
                    "--project 要给一个已存在的 git 仓库根目录",
                )
            })?;
            Some(abs.display().to_string())
        }
        None => None,
    };
    let g = k.create_goal(
        &Actor::Principal,
        NewGoal {
            title: i.title,
            intent: i.intent,
            charter,
            mode: i.mode,
            parent: None,
            project,
        },
        ctx.opts(),
    )?;
    let human = format!("已新建目标 {}：{}", g.id, g.title);
    let next = vec![format!(
        "拆承诺：cadre commit new --goal {} --title <标题> --check \"<验收命令>\"",
        g.id
    )];
    Ok(Reply::new(&g, human).with_next(next))
}

/// 关闭目标。有会话持有租约、或有未完结（open/active/claimed）的承诺时拒绝，
/// 除非 `--force`；原因记成目标上的一条 fyi 消息（内核的关闭事件不带原因）。
pub fn goal_close(ctx: &Ctx, i: GoalCloseIn) -> CliResult<Reply> {
    if ctx.token.is_some() {
        return Err(CliError::invalid(
            "会话不能关闭目标，这是 Principal 的动作",
            "Principal 在不带 CADRE_SESSION_TOKEN 的环境里运行；会话需要关闭时请用 `cadre message` 告知 Principal",
        ));
    }
    let k = ctx.kernel()?;
    let goal = k.goal(&i.goal)?;
    let mut blockers = Vec::new();
    if let Some(l) = k.lease(&goal.id)? {
        blockers.push(format!("目标 {} 被会话 {} 持有租约", goal.id, l.session));
    }
    for c in k.commitments_of(&goal.id)? {
        if let Some(l) = k.lease(&c.id)? {
            blockers.push(format!("承诺 {} 被会话 {} 持有租约", c.id, l.session));
        }
        if matches!(
            c.status,
            CommitmentStatus::Open | CommitmentStatus::Active | CommitmentStatus::Claimed
        ) {
            blockers.push(format!(
                "承诺 {} 未完结（{:?}）：{}",
                c.id, c.status, c.title
            ));
        }
    }
    if !blockers.is_empty() && !i.force {
        let mut e = CliError::new(
            "INVALID_STATE",
            format!("目标 {} 还不能关闭：{}", goal.id, blockers.join("；")),
            "先等承诺 verified 或放弃、会话交班；确认要强行关闭就加 --force",
        );
        e.details = blockers;
        return Err(e);
    }
    let reason = i.reason.filter(|r| !r.trim().is_empty());
    let g = k.close_goal(&Actor::Principal, &goal.id)?;
    if let Some(r) = &reason {
        k.send_message(
            &Actor::Principal,
            NewMessage {
                to: g.id.clone(),
                kind: MessageKind::Fyi,
                body: format!("目标关闭原因：{r}"),
                taint: Taint::Trusted,
            },
            WriteOpts::default(),
        )?;
    }
    let mut notices = Vec::new();
    if !blockers.is_empty() {
        notices.push(format!("已强行关闭；关闭时存在：{}", blockers.join("；")));
    }
    let human = match &reason {
        Some(r) => format!("已关闭目标 {}：{}（原因：{r}）", g.id, g.title),
        None => format!("已关闭目标 {}：{}", g.id, g.title),
    };
    Ok(Reply::new(&g, human).with_notices(notices))
}

fn overview_data(k: &Kernel) -> CliResult<Value> {
    let t = now();
    let mut goals = Vec::new();
    for g in k.goals()? {
        let mut cs = Vec::new();
        for c in k.commitments_of(&g.id)? {
            let lease = k.lease(&c.id)?;
            let latest = k.checkpoints(&c.id, 1)?.into_iter().next().map(|cp| {
                json!({
                    "id": cp.id,
                    "next_action": cp.next_action,
                    "at": cp.at,
                    "age_ms": (t - cp.at).max(0),
                })
            });
            cs.push(json!({
                "commitment": c,
                "lease": lease_json(&lease),
                "latest_checkpoint": latest,
            }));
        }
        let lease = k.lease(&g.id)?;
        goals.push(json!({"goal": g, "lease": lease_json(&lease), "commitments": cs}));
    }
    let sessions = k.running_sessions()?;
    let awaiting = k.awaiting_effects()?;
    // 未路由、有歧义、观察出错的外部事件（审计 005 E3）：一行汇总，明细看 cadre report。
    let unrouted = k.unrouted(None)?;
    let latest = unrouted
        .last()
        .map(|(e, r)| json!({"at": e.at, "record": r}));
    Ok(json!({
        "goals": goals,
        "sessions": sessions,
        "awaiting": awaiting,
        "unrouted": {"count": unrouted.len(), "latest": latest},
    }))
}

/// 承诺状态对应的记号。
fn commitment_mark(status: &str) -> Mark {
    match status {
        "active" | "claimed" => Mark::Active,
        "verified" => Mark::Verified,
        "abandoned" => Mark::Failed,
        _ => Mark::Open,
    }
}

/// 租约的右栏：`S-5 · epoch 1 · 还剩 17 分钟`。
fn lease_right(lease: &Value, t: Timestamp) -> Option<String> {
    let l = lease.as_object()?;
    Some(
        [
            l["session"].as_str().unwrap_or("").to_string(),
            format!("epoch {}", l["epoch"]),
            remaining(l["expires_at"].as_i64().unwrap_or(0), t),
        ]
        .join(" · "),
    )
}

/// 一组承诺里最宽的 ID（同一列表按它补齐）。
fn commitment_id_width<'a>(cs: impl IntoIterator<Item = &'a Value>) -> usize {
    max_width(
        cs.into_iter()
            .map(|c| c["commitment"]["id"].as_str().unwrap_or("")),
    )
}

/// 一条承诺：记号、ID、标题，右栏写谁、何时；进行中的再跟一行下一步。
/// `idw` 是同一列表里最宽的 ID，用来对齐标题列。
fn commitment_rows(st: &Style, h: &mut String, c: &Value, t: Timestamp, idw: usize) {
    let cm = &c["commitment"];
    let status = cm["status"].as_str().unwrap_or("");
    let mark = commitment_mark(status);
    let id = cm["id"].as_str().unwrap_or("");
    let cp = c["latest_checkpoint"].as_object();
    let right = lease_right(&c["lease"], t).unwrap_or_else(|| match (status, cp) {
        ("open", _) | (_, None) => status_word(status).to_string(),
        (_, Some(cp)) => format!(
            "{} · {}",
            status_word(status),
            ago(cp["at"].as_i64().unwrap_or(0), t)
        ),
    });
    let lead = format!("{} {}", mark.symbol(), pad(id, idw));
    let row = st.row(2, &lead, cm["title"].as_str().unwrap_or(""), &right);
    // 记号上色：row 里是纯文本，这里换成带语义色的版本。
    let row = row.replacen(mark.symbol(), &st.mark(mark), 1);
    let _ = writeln!(h, "{row}");
    if matches!(status, "active" | "claimed")
        && let Some(cp) = cp
    {
        let next = cp["next_action"].as_str().unwrap_or("");
        if !next.is_empty() {
            // 和标题列对齐：缩进 2 + 记号 2 + ID + 间隔 2。
            let indent = 6 + idw.max(text_width(id));
            let line = truncate(&format!("下一步：{next}"), st.width.saturating_sub(indent));
            let _ = writeln!(h, "{}{}", " ".repeat(indent), st.dim(&line));
        }
    }
}

fn status_word(status: &str) -> &str {
    match status {
        "open" => "待开始",
        "active" => "进行中",
        "claimed" => "待验收",
        "verified" => "已验证",
        "abandoned" => "已放弃",
        "closed" => "已关闭",
        other => other,
    }
}

/// status / goal list 的人类视图。`all` 为假时隐藏已关闭的目标（JSON 不受影响）。
fn overview_human(st: &Style, data: &Value, with_sessions: bool, all: bool) -> String {
    let t = now();
    let mut h = String::new();
    let goals = data["goals"].as_array().cloned().unwrap_or_default();
    let shown: Vec<&Value> = goals
        .iter()
        .filter(|g| all || g["goal"]["status"].as_str() != Some("closed"))
        .collect();
    let hidden = goals.len() - shown.len();

    // 第一行：现在怎样。
    let mut counts = [0usize; 4]; // 进行中、待开始、已验证、其他
    for g in &shown {
        for c in g["commitments"].as_array().into_iter().flatten() {
            match c["commitment"]["status"].as_str().unwrap_or("") {
                "active" | "claimed" => counts[0] += 1,
                "open" => counts[1] += 1,
                "verified" => counts[2] += 1,
                _ => counts[3] += 1,
            }
        }
    }
    let sessions = data["sessions"].as_array().map(Vec::len).unwrap_or(0);
    let mut summary = vec![format!("{} 个目标", shown.len())];
    if counts[0] > 0 {
        summary.push(format!("{} 进行中", counts[0]));
    }
    if counts[1] > 0 {
        summary.push(format!("{} 待开始", counts[1]));
    }
    if counts[2] > 0 {
        summary.push(format!("{} 已验证", counts[2]));
    }
    if with_sessions {
        summary.push(format!("{sessions} 个会话运行中"));
    }
    let _ = writeln!(h, "{}  {}", st.brand("cadre"), st.dim(&summary.join(" · ")));
    let _ = writeln!(h, "{}", st.rule());

    if shown.is_empty() {
        let _ = writeln!(h);
        let _ = writeln!(h, "还没有目标。");
    }
    // 同一列表里的 ID 按最宽的补齐：目标一列，承诺一列。
    let goal_w = max_width(shown.iter().map(|g| g["goal"]["id"].as_str().unwrap_or("")));
    let commit_w = commitment_id_width(
        shown
            .iter()
            .flat_map(|g| g["commitments"].as_array().into_iter().flatten()),
    );
    let mut focus: Option<String> = None;
    let mut first_open: Option<String> = None;
    for g in &shown {
        let goal = &g["goal"];
        let cs = g["commitments"].as_array().cloned().unwrap_or_default();
        let done = cs
            .iter()
            .filter(|c| c["commitment"]["status"].as_str() == Some("verified"))
            .count();
        let _ = writeln!(h);
        let base_right = lease_right(&g["lease"], t)
            .unwrap_or_else(|| goal["status"].as_str().unwrap_or("").to_string());
        let plain_bar = if cs.is_empty() {
            None
        } else {
            let filled = ((done * 6) + (cs.len() / 2)) / cs.len();
            let filled = filled.min(6);
            Some(format!(
                "{}{} {done}/{}",
                "━".repeat(filled),
                "─".repeat(6 - filled),
                cs.len()
            ))
        };
        let right = match &plain_bar {
            Some(bar) => format!("{bar} · {base_right}"),
            None => base_right,
        };
        let gid = goal["id"].as_str().unwrap_or("");
        let gtitle = goal["title"].as_str().unwrap_or("");
        let mut row = st.row(0, &pad(gid, goal_w), gtitle, &right);
        if st.color {
            row = row.replacen(gid, &st.bold(gid), 1);
            if let Some(bar) = &plain_bar {
                row = row.replacen(bar, &st.progress(done, cs.len(), 6), 1);
            }
        }
        let _ = writeln!(h, "{row}");
        for c in &cs {
            commitment_rows(st, &mut h, c, t, commit_w);
            let id = c["commitment"]["id"].as_str().unwrap_or("").to_string();
            match c["commitment"]["status"].as_str().unwrap_or("") {
                "active" | "claimed" if focus.is_none() => focus = Some(id),
                "open" if first_open.is_none() => first_open = Some(id),
                _ => {}
            }
        }
    }
    let mut tail = Vec::new();
    let mut alerts = Vec::new();
    if hidden > 0 {
        tail.push(st.dim(&format!(
            "另有 {hidden} 个已关闭的目标未显示 · cadre {} --all",
            if with_sessions { "status" } else { "goal list" }
        )));
    }
    let next = match (focus, first_open, shown.is_empty()) {
        (_, _, true) => Some("新建目标：cadre goal new --title <标题> --intent <意图>".to_string()),
        (Some(id), _, _) => Some(format!("看进展：cadre show {id}")),
        (None, Some(id), _) => Some(format!("开工：cadre join --seat operator --scope {id}")),
        _ => None,
    };
    if let Some(n) = next {
        tail.push(st.next(&n));
    }
    // 需要你的事单独分组放最后，一件一行。
    for e in data["awaiting"].as_array().into_iter().flatten() {
        let id = str_of(&e["record"]["id"]);
        alerts.push(st.attention(&format!(
            "{} 等你拍板：{} 申请 {}（{}{}）· cadre show {id}",
            id,
            str_of(&e["record"]["scope"]),
            str_of(&e["record"]["request"]["kind"]),
            e["record"]["request"]["target"].as_str().unwrap_or("无目标"),
            merge_binding_text(&e["record"]["request"]),
        )));
    }
    let unrouted = data["unrouted"]["count"].as_u64().unwrap_or(0);
    if unrouted > 0 {
        let r = &data["unrouted"]["latest"]["record"];
        alerts.push(st.attention(&format!(
            "未路由 {unrouted} 条，最近：{} {} {}（{}）· cadre report 看明细",
            str_of(&r["source"]),
            str_of(&r["type"]),
            str_of(&r["event_id"]),
            str_of(&r["reason"]),
        )));
    }
    if !alerts.is_empty() || !tail.is_empty() {
        let _ = writeln!(h);
        let _ = writeln!(h, "{}", st.rule());
        for a in alerts {
            let _ = writeln!(h, "{a}");
        }
        for l in tail {
            let _ = writeln!(h, "{l}");
        }
    }
    h
}

/// `goal list`：默认隐藏已关闭的目标，`--all` 全部显示。JSON 始终是全部目标。
pub fn goal_list(ctx: &Ctx, all: bool) -> CliResult<Reply> {
    let k = ctx.kernel()?;
    let mut data = overview_data(&k)?;
    data.as_object_mut().map(|o| o.remove("sessions"));
    let human = overview_human(&Style::stdout(), &data, false, all);
    Ok(Reply::new(&data, human))
}

pub fn status(
    ctx: &Ctx,
    all: bool,
    project: Option<PathBuf>,
    html: Option<PathBuf>,
    open: bool,
) -> CliResult<Reply> {
    let k = ctx.kernel()?;
    let mut data = overview_data(&k)?;
    if let Some(p) = project {
        let target = std::fs::canonicalize(&p).map_err(|e| {
            CliError::invalid(
                format!("项目路径 {} 不可用：{e}", p.display()),
                "--project 要给一个存在的目录路径，例如 --project .",
            )
        })?;
        let target_str = target.display().to_string();
        let mut allowed_scopes = std::collections::HashSet::new();
        if let Some(goals) = data["goals"].as_array_mut() {
            goals.retain(|g| g["goal"]["project"].as_str() == Some(target_str.as_str()));
            for g in goals.iter() {
                if let Some(gid) = g["goal"]["id"].as_str() {
                    allowed_scopes.insert(gid.to_string());
                }
                for c in g["commitments"].as_array().into_iter().flatten() {
                    if let Some(cid) = c["commitment"]["id"].as_str() {
                        allowed_scopes.insert(cid.to_string());
                    }
                }
            }
        }
        if let Some(sessions) = data["sessions"].as_array_mut() {
            sessions.retain(|s| {
                s["scope"]
                    .as_str()
                    .is_some_and(|sc| allowed_scopes.contains(sc))
            });
        }
        if let Some(awaiting) = data["awaiting"].as_array_mut() {
            awaiting.retain(|e| {
                e["record"]["scope"]
                    .as_str()
                    .is_some_and(|sc| allowed_scopes.contains(sc))
            });
        }
    }
    if html.is_some() || open {
        let html_text = crate::html::render_status(&data, all, &ctx.db.display().to_string());
        if html.as_deref() == Some(std::path::Path::new("-")) {
            if open {
                return Err(CliError::invalid(
                    "--html - 输出到标准输出，不能与 --open 同时使用",
                    "去掉 --open，或指定一个文件路径（例如 --html status.html --open）",
                ));
            }
            return Ok(Reply::new(&data, html_text));
        }
        let explicit = html.filter(|p| !p.as_os_str().is_empty());
        let target = crate::html::resolve_path(&ctx.db, explicit, "status.html");
        let abs = crate::html::write_and_maybe_open(&target, &html_text, open)?;
        data["html_path"] = json!(abs.display().to_string());
        let st = Style::stdout();
        let human = format!(
            "{} 已生成 HTML 视图  {}",
            st.mark(Mark::Verified),
            st.dim(&abs.display().to_string())
        );
        return Ok(Reply::new(&data, human));
    }
    Ok(Reply::new(
        &data,
        overview_human(&Style::stdout(), &data, true, all),
    ))
}

pub fn commit_new(ctx: &Ctx, i: CommitIn) -> CliResult<Reply> {
    let k = ctx.kernel()?;
    let checks = i
        .checks
        .iter()
        .map(|spec| Check::parse(spec))
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(|e| {
            CliError::invalid(
                format!("检查写法不对：{e}"),
                "检查是一条命令，可加前缀 `[json <路径> <运算符> <值>]`、`[fails_on_base]`，例如 \
                 `[json $.coverage >= 80] ./cov.sh`",
            )
        })?;
    let input = NewCommitment {
        goal: i.goal,
        title: i.title,
        traces_to: i.traces_to,
        acceptance: Acceptance {
            checks,
            criteria: i.criteria,
        },
        risk: i.risk.unwrap_or(Risk::Medium),
        branch: i.branch.filter(|b| !b.trim().is_empty()),
    };
    let c = match &ctx.token {
        Some(token) => k.open_commitment(token, input, ctx.opts())?,
        None => k.open_commitment_by(&Actor::Principal, input, ctx.opts())?,
    };
    let st = Style::stdout();
    let right = format!("{} · {}", c.goal, c.branch.as_deref().unwrap_or("无分支"));
    let row = st.row(
        0,
        &format!("{} {}", Mark::Open.symbol(), c.id),
        &c.title,
        &right,
    );
    let mut human = row.replacen(&c.id, &st.focus(&c.id), 1);
    for ch in &c.acceptance.checks {
        let _ = write!(human, "\n  {} {}", st.mark(Mark::Sep), ch.spec());
    }
    let next = vec![format!(
        "开工：cadre join --seat operator --scope {}（或 cadre serve 自动派工）",
        c.id
    )];
    Ok(Reply::new(&c, human).with_next(next))
}

// ------------------------------------------------------------------ 会话

pub fn join(ctx: &Ctx, i: JoinIn) -> CliResult<Reply> {
    let k = ctx.kernel()?;
    let (s, token) = k.start_session(StartSession {
        seat: i.seat,
        scope: i.scope,
        runner: i.runner,
        model: i.model,
    })?;
    let human = format!(
        "已加入：会话 {}，席位 {}，范围 {}，epoch {}\n\
         在你的 shell 里设置：\n  export {TOKEN_ENV}={}\n  export {DB_ENV}={}\n\
         然后 `cadre brief` 取交接包。",
        s.id,
        s.seat.as_str(),
        s.scope,
        s.epoch,
        token.0,
        ctx.db.display()
    );
    let data = json!({
        "session": s,
        "token": token.0,
        "env": {TOKEN_ENV: token.0, DB_ENV: ctx.db.display().to_string()},
        "mcp_config": mcp_config(ctx, &token.0),
    });
    let mut next = vec!["取交接包：cadre brief".to_string()];
    next.extend(scope_next(&k, &s.scope));
    Ok(Reply::new(data, human).with_next(next))
}

pub fn brief(ctx: &Ctx, i: BriefIn) -> CliResult<Reply> {
    ctx.need_token()?;
    let k = ctx.kernel()?;
    let (token, session) = ctx.session(&k)?;
    let packet = cadre_packet::compile(
        &k,
        &PacketRequest {
            seat: session.seat,
            scope: session.scope.clone(),
            budget_tokens: i.budget_tokens,
            session: Some(session.id.clone()),
        },
    )?;
    let mut notices = Vec::new();
    if i.consume {
        k.consume_messages(&token, &packet.message_ids)?;
    } else if !packet.message_ids.is_empty() {
        notices.push(format!(
            "交接包带入了 {} 条待处理消息；读完后用 `cadre brief --consume` 标为已消费",
            packet.message_ids.len()
        ));
    }
    for s in packet.sections.iter().filter(|s| s.truncated) {
        notices.push(format!(
            "段落「{}」被截断{}",
            s.name,
            s.expand
                .as_ref()
                .map(|e| format!("，展开：{e}"))
                .unwrap_or_default()
        ));
    }
    let sections: Vec<Value> = packet
        .sections
        .iter()
        .map(|s| json!({"name": s.name, "est_tokens": s.est_tokens, "truncated": s.truncated, "expand": s.expand}))
        .collect();
    let data = json!({
        "scope": packet.scope,
        "seat": packet.seat,
        "markdown": packet.markdown,
        "hash": packet.hash,
        "sections": sections,
        "message_ids": packet.message_ids,
        "consumed": i.consume,
    });
    let mut r = Reply::new(data, packet.markdown.clone()).with_notices(notices);
    r.next = scope_next(&k, &session.scope);
    r.quiet_next = true;
    Ok(r)
}

/// 检查点里的 `branch@sha` 是否已在远端；没推送就提示（不拒绝）。
/// 仓库未配置任何远端时，只校验本地提交是否存在，不误导执行 `git push origin`。
fn push_notices(artifacts: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let has_remote = git::git(&["remote"])
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false);
    for a in artifacts {
        let Some((branch, sha)) = a.rsplit_once('@') else {
            continue;
        };
        if branch.is_empty() || sha.len() < 7 || !sha.chars().all(|c| c.is_ascii_hexdigit()) {
            continue;
        }
        if !has_remote {
            let spec = format!("{sha}^{{commit}}");
            if let Err(e) = git::git(&["rev-parse", "--verify", "--quiet", &spec]) {
                out.push(format!(
                    "无法在本地仓库找到产物 {a}（{e}）。在仓库目录里运行，并确认 sha 存在"
                ));
            }
            continue;
        }
        match git::git(&["branch", "-r", "--contains", sha]) {
            Ok(s) if s.is_empty() => out.push(format!(
                "产物 {a} 还没推到远端，换人接手时拿不到这个提交。先推送：git push origin {branch}"
            )),
            Ok(_) => {}
            Err(e) => out.push(format!(
                "无法确认 {a} 是否已推送（{e}）。在仓库目录里运行，并确认 sha 存在"
            )),
        }
    }
    out
}

pub fn checkpoint(ctx: &Ctx, i: CheckpointIn) -> CliResult<Reply> {
    let token = ctx.need_token()?.clone();
    let k = ctx.kernel()?;
    let notices = push_notices(&i.artifacts);
    let cp = k.checkpoint(&token, i.into_new(), ctx.opts())?;
    let lease = k.lease(&cp.scope).ok().flatten();
    let st = Style::stdout();
    let lease_left = lease
        .as_ref()
        .map(|l| format!("租约{}", remaining(l.expires_at, now())))
        .unwrap_or_else(|| "没有租约".into());
    let human = format!(
        "{} 已记下 {}\n  {}",
        st.focus(&cp.id),
        st.meta(&[cp.scope.clone(), lease_left]),
        st.dim(&truncate(
            &format!("下一步：{}", cp.next_action),
            st.width.saturating_sub(2)
        ))
    );
    let data = json!({"checkpoint": cp, "lease": lease_json(&lease)});
    let mut next = scope_next(&k, &cp.scope);
    next.push("做完或到时间：cadre release --situation <现状> --next <下一步>".into());
    Ok(Reply::new(data, human)
        .with_notices(notices)
        .with_next(next))
}

pub fn claim(ctx: &Ctx, i: ClaimIn) -> CliResult<Reply> {
    let token = ctx.need_token()?.clone();
    let k = ctx.kernel()?;
    let sha = match i.sha.filter(|s| !s.trim().is_empty()) {
        Some(s) => s,
        None => git::head_sha().ok_or_else(|| {
            CliError::invalid(
                "没有指定 --sha，当前目录也不是 git 仓库（或还没有提交）",
                "在仓库目录里运行，或用 --sha <提交> 指定",
            )
        })?,
    };
    let claim = k.claim(
        &token,
        NewClaim {
            commitment: i.commitment.clone(),
            sha,
            receipts: i.receipts,
            notes: i.notes,
            base: i.base.filter(|b| !b.trim().is_empty()),
        },
        ctx.opts(),
    )?;
    if claim.gate.passed {
        let st = Style::stdout();
        let human = format!(
            "{} 闸门通过 · {} 已验收  {}",
            st.mark(Mark::Verified),
            st.focus(&claim.commitment),
            st.meta(&[
                format!("声明 {}", claim.id),
                format!("sha {}", &claim.sha[..claim.sha.len().min(10)]),
                format!("{} 张凭证", claim.receipts.len()),
            ])
        );
        return Ok(Reply::new(&claim, human).with_next(vec![
            "结束班次：cadre release --situation <现状> --next <下一步>".into(),
        ]));
    }
    let mut err = CliError::new(
        "GATE_FAILED",
        format!(
            "闸门未通过（{} 项）；声明 {} 已记录，承诺 {} 保持 active",
            claim.gate.failures.len(),
            claim.id,
            claim.commitment
        ),
        "按下面每一项处理（里面写了怎么复现），再用新的凭证重新 claim；觉得验收本身不对就 message 上报，不要改验收",
    )
    .with_exit(2);
    err.details = claim.gate.failures.clone();
    err.data = serde_json::to_value(&claim).ok();
    Err(err)
}

pub fn decide(ctx: &Ctx, i: DecideIn) -> CliResult<Reply> {
    ctx.need_token()?;
    let k = ctx.kernel()?;
    let (token, session) = ctx.session(&k)?;
    let d = k.decide(
        &token,
        NewDecision {
            scope: session.scope,
            question: i.question,
            choice: i.choice,
            rationale: i.rationale,
            cost_if_wrong: i.cost_if_wrong,
            door: if i.one_way {
                Door::OneWay
            } else {
                Door::TwoWay
            },
        },
        ctx.opts(),
    )?;
    let human = format!("已记录决定 {}：{} → {}", d.id, d.question, d.choice);
    Ok(Reply::new(&d, human))
}

pub fn message(ctx: &Ctx, i: MessageIn) -> CliResult<Reply> {
    let k = ctx.kernel()?;
    let kind = match (i.kind, i.fyi) {
        (Some(kind), _) => kind,
        (None, true) => MessageKind::Fyi,
        (None, false) => MessageKind::Actionable,
    };
    let taint = match i.untrusted_source.filter(|s| !s.trim().is_empty()) {
        Some(source) => Taint::Untrusted { source },
        None => Taint::Trusted,
    };
    let input = NewMessage {
        to: i.to,
        kind,
        body: i.body,
        taint,
    };
    let m = match &ctx.token {
        Some(token) => k.message_from_session(token, input, ctx.opts())?,
        None => k.send_message(&Actor::Principal, input, ctx.opts())?,
    };
    let human = format!("已发消息 {} 给 {}", m.id, m.to);
    Ok(Reply::new(&m, human))
}

pub fn release(ctx: &Ctx, i: CheckpointIn) -> CliResult<Reply> {
    let token = ctx.need_token()?.clone();
    let k = ctx.kernel()?;
    let notices = push_notices(&i.artifacts);
    let s = k.release(&token, i.into_new())?;
    let human = format!("班次已结束：会话 {}，租约已释放，令牌作废", s.id);
    Ok(Reply::new(&s, human).with_notices(notices))
}

// ------------------------------------------------------------------ 查看

const ALL_EVENTS: usize = 1_000_000;

fn events_json(k: &Kernel, stream: &str) -> CliResult<Value> {
    Ok(json!(k.events(Some(stream), None, ALL_EVENTS)?))
}

pub fn show(ctx: &Ctx, i: ShowIn) -> CliResult<Reply> {
    let k = ctx.kernel()?;
    let id = i.id.trim().to_string();
    if id.is_empty() {
        return Err(CliError::invalid(
            "没有给对象 ID",
            "用法：cadre show <ID>，ID 形如 G-1、C-3、S-2、K-5、R-7、L-1、M-2、D-1",
        ));
    }
    let mut data = match id.split('-').next().unwrap_or("") {
        "G" => {
            let goal = k.goal(&id)?;
            let mut cs = Vec::new();
            for c in k.commitments_of(&id)? {
                let lease = k.lease(&c.id)?;
                cs.push(json!({"commitment": c, "lease": lease_json(&lease)}));
            }
            json!({
                "goal": goal,
                "lease": lease_json(&k.lease(&id)?),
                "commitments": cs,
                "decisions": k.decisions(&id)?,
                "pending_messages": k.pending_messages(&id)?,
            })
        }
        "C" => json!({
            "commitment": k.commitment(&id)?,
            "change_ref": k.change_ref(&id)?,
            "lease": lease_json(&k.lease(&id)?),
            "checkpoints": k.checkpoints(&id, 3)?,
            "receipts": k.receipts_of(&id)?,
            "claims": k.claims_of(&id)?,
            "decisions": k.decisions(&id)?,
            "pending_messages": k.pending_messages(&id)?,
        }),
        "S" => {
            let s = k.session(&id)?;
            let lease = k.lease(&s.scope)?.filter(|l| l.session == s.id);
            json!({"session": s, "lease": lease_json(&lease)})
        }
        "K" | "R" | "L" | "M" | "D" => find_other(&k, &id)?,
        "E" => json!({ "effect": k.effect(&id)? }),
        _ => {
            return Err(CliError::invalid(
                format!("不认识的 ID：{id}"),
                "ID 形如 G-1（目标）、C-3（承诺）、S-2（会话）、K-5（检查点）、R-7（凭证）、L-1（声明）、M-2（消息）、D-1（决定）",
            ));
        }
    };
    if i.checkpoints {
        let scope = scope_of(&data, &id);
        data["all_checkpoints"] = json!(k.checkpoints(&scope, 200)?);
    }
    if i.events {
        data["events"] = events_json(&k, &id)?;
    }
    let human = show_human(&Style::stdout(), &data, &id, now());
    Ok(Reply::new(&data, human))
}

/// `show` 的人类视图：先一行“它是什么、现在怎样”，再列依据，最后是可复制的下一步。
fn show_human(st: &Style, data: &Value, id: &str, t: Timestamp) -> String {
    let mut h = String::new();
    let mut next: Vec<String> = Vec::new();
    if let Some(goal) = data.get("goal").filter(|g| g.is_object()) {
        let right = lease_right(&data["lease"], t).unwrap_or_else(|| str_of(&goal["status"]));
        let row = st.row(0, id, &str_of(&goal["title"]), &right);
        let _ = writeln!(h, "{}", row.replacen(id, &st.focus(id), 1));
        let _ = writeln!(
            h,
            "  {}",
            st.dim(&truncate(
                &str_of(&goal["intent"]),
                st.width.saturating_sub(2)
            ))
        );
        let cs = data["commitments"].as_array().cloned().unwrap_or_default();
        if !cs.is_empty() {
            let _ = writeln!(h);
        }
        let idw = commitment_id_width(&cs);
        for c in &cs {
            commitment_rows(st, &mut h, c, t, idw);
        }
    } else if let Some(c) = data.get("commitment").filter(|c| c.is_object()) {
        commitment_detail(st, &mut h, data, c, id, t);
    } else if let Some(sess) = data.get("session").filter(|s| s.is_object()) {
        let status = str_of(&sess["status"]);
        let mark = match status.as_str() {
            "running" => Mark::Active,
            "crashed" => Mark::Failed,
            _ => Mark::Verified,
        };
        let lead = format!("{} {id}", mark.symbol());
        let title = format!("{} @ {}", str_of(&sess["seat"]), str_of(&sess["scope"]));
        let right = lease_right(&data["lease"], t).unwrap_or(status);
        let row = st.row(0, &lead, &title, &right);
        let _ = writeln!(h, "{}", paint_lead(st, &row, Some(mark), id));
        let _ = writeln!(
            h,
            "  {}",
            st.meta(&[
                str_of(&sess["runner"]),
                str_of(&sess["model"]),
                format!("epoch {}", sess["epoch"])
            ])
        );
    } else if let Some(cp) = data.get("checkpoint").filter(|v| v.is_object()) {
        next = checkpoint_detail(st, &mut h, cp, id, t);
    } else if let Some(r) = data.get("receipt").filter(|v| v.is_object()) {
        next = receipt_detail(st, &mut h, r, id, t);
    } else if let Some(l) = data.get("claim").filter(|v| v.is_object()) {
        next = claim_detail(st, &mut h, l, id, t);
    } else if let Some(d) = data.get("decision").filter(|v| v.is_object()) {
        next = decision_detail(st, &mut h, d, id, t);
    } else if let Some(m) = data.get("message").filter(|v| v.is_object()) {
        next = message_detail(st, &mut h, m, id, t);
    } else if let Some(e) = data.get("effect").filter(|v| v.is_object()) {
        next = effect_detail(st, &mut h, e, id);
    } else {
        // 只在事件里找到的对象：列出这些事件。
        let _ = writeln!(h, "{}", st.focus(id));
    }
    if let Some(cps) = data["all_checkpoints"].as_array() {
        let _ = writeln!(h, "\n全部检查点（{} 个）", cps.len());
        let idw = max_width(cps.iter().map(|cp| cp["id"].as_str().unwrap_or("")));
        for cp in cps {
            let right = format!(
                "{} · {}",
                str_of(&cp["session"]),
                ago(cp["at"].as_i64().unwrap_or(0), t)
            );
            let _ = writeln!(
                h,
                "{}",
                st.row(
                    2,
                    &pad(&str_of(&cp["id"]), idw),
                    &str_of(&cp["situation"]),
                    &right
                )
            );
            let _ = writeln!(
                h,
                "{}{}",
                " ".repeat(4 + idw),
                st.dim(&truncate(
                    &format!("下一步：{}", str_of(&cp["next_action"])),
                    st.width.saturating_sub(4 + idw)
                ))
            );
        }
    }
    if let Some(evs) = data["events"].as_array() {
        let _ = writeln!(h, "\n事件（{} 条）", evs.len());
        let leads: Vec<String> = evs.iter().map(|e| format!("#{}", e["seq"])).collect();
        let idw = max_width(leads.iter().map(String::as_str));
        for (e, lead) in evs.iter().zip(&leads) {
            let right = format!(
                "{} · {}",
                actor_label(&e["actor"]),
                ago(e["at"].as_i64().unwrap_or(0), t)
            );
            let _ = writeln!(
                h,
                "{}",
                st.row(2, &pad(lead, idw), &str_of(&e["kind"]), &right)
            );
        }
    }
    let _ = writeln!(h);
    next.push(format!("完整字段：cadre show {id} --json"));
    for n in &next {
        let _ = writeln!(h, "{}", st.next(n));
    }
    h
}

fn str_of(v: &Value) -> String {
    v.as_str().unwrap_or("").to_string()
}

/// 行首的记号换成语义色、对象 ID 换成焦点色（`row` 产出的是纯文本）。
fn paint_lead(st: &Style, row: &str, mark: Option<Mark>, id: &str) -> String {
    let row = match mark {
        Some(m) => row.replacen(m.symbol(), &st.mark(m), 1),
        None => row.to_string(),
    };
    row.replacen(id, &st.focus(id), 1)
}

/// 写事件的是谁：会话写会话 ID，其余写角色。
fn actor_label(actor: &Value) -> String {
    match actor["type"].as_str() {
        Some("session") => str_of(&actor["id"]),
        Some("principal") => "Principal".to_string(),
        Some("kernel") => format!("kernel/{}", str_of(&actor["component"])),
        Some("watcher") => format!("watcher/{}", str_of(&actor["plugin"])),
        _ => match actor {
            Value::String(x) => x.clone(),
            other => other.to_string(),
        },
    }
}

/// 一段可能很长、可能多行的正文：`  <标签>：<正文>`，续行缩进 4 格，不截断。
fn labeled(h: &mut String, label: &str, text: &str) {
    let text = text.trim();
    if text.is_empty() {
        return;
    }
    let body = text.replace('\n', "\n    ");
    let _ = writeln!(h, "  {label}：{body}");
}

/// 一个列表小节：`\n<标题>` 下每项一行 `  · <项>`；空列表不出现。
fn list_section(st: &Style, h: &mut String, title: &str, items: &Value) {
    let items: Vec<String> = items
        .as_array()
        .into_iter()
        .flatten()
        .map(|v| match v {
            Value::String(x) => x.clone(),
            other => other.to_string(),
        })
        .filter(|x| !x.trim().is_empty())
        .collect();
    if items.is_empty() {
        return;
    }
    let _ = writeln!(h, "\n{title}");
    for it in items {
        let _ = writeln!(
            h,
            "  {} {}",
            st.mark(Mark::Sep),
            it.trim().replace('\n', "\n    ")
        );
    }
}

/// 标题被截断时，在下面补一行全文，免得详情视图丢信息。
fn full_if_truncated(h: &mut String, row: &str, label: &str, title: &str) {
    if !row.contains(title) {
        labeled(h, label, title);
    }
}

fn sha_short(sha: &str) -> &str {
    &sha[..sha.len().min(10)]
}

fn commitment_detail(st: &Style, h: &mut String, data: &Value, c: &Value, id: &str, t: Timestamp) {
    let status = str_of(&c["status"]);
    let mark = commitment_mark(&status);
    let right = lease_right(&data["lease"], t).unwrap_or_else(|| status_word(&status).to_string());
    let row = st.row(
        0,
        &format!("{} {id}", mark.symbol()),
        &str_of(&c["title"]),
        &right,
    );
    let _ = writeln!(h, "{}", paint_lead(st, &row, Some(mark), id));
    let _ = writeln!(
        h,
        "  {}",
        st.meta(&[
            str_of(&c["goal"]),
            str_of(&c["branch"]),
            format!("风险 {}", str_of(&c["risk"]))
        ])
    );
    let checks = c["acceptance"]["checks"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let criteria = c["acceptance"]["criteria"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    if !checks.is_empty() || !criteria.is_empty() {
        let _ = writeln!(h, "\n验收");
        if let Ok(parsed) = serde_json::from_value::<Vec<Check>>(json!(checks)) {
            for ch in parsed {
                let _ = writeln!(h, "  {} {}", st.mark(Mark::Sep), ch.spec());
            }
        }
        for cr in &criteria {
            let _ = writeln!(h, "  {} {}", st.mark(Mark::Sep), cr.as_str().unwrap_or(""));
        }
    }
    if let Some(cps) = data["checkpoints"].as_array().filter(|v| !v.is_empty()) {
        let _ = writeln!(h, "\n检查点");
        let idw = max_width(cps.iter().map(|cp| cp["id"].as_str().unwrap_or("")));
        for cp in cps {
            let right = format!(
                "{} · {}",
                str_of(&cp["session"]),
                ago(cp["at"].as_i64().unwrap_or(0), t)
            );
            let _ = writeln!(
                h,
                "{}",
                st.row(
                    2,
                    &pad(&str_of(&cp["id"]), idw),
                    &format!("下一步：{}", str_of(&cp["next_action"])),
                    &right
                )
            );
        }
    }
    if let Some(rs) = data["receipts"].as_array().filter(|v| !v.is_empty()) {
        let _ = writeln!(h, "\n凭证");
        let idw = max_width(rs.iter().map(|r| r["id"].as_str().unwrap_or("")));
        for r in rs {
            let mark = receipt_mark(r);
            let lead = format!("{} {}", mark.symbol(), pad(&str_of(&r["id"]), idw));
            let right = format!(
                "退出码 {} · {}",
                r["exit_code"].as_i64().unwrap_or(-1),
                ago(r["ended_at"].as_i64().unwrap_or(0), t)
            );
            let row = st.row(2, &lead, &str_of(&r["cmd"]), &right);
            let _ = writeln!(h, "{}", row.replacen(mark.symbol(), &st.mark(mark), 1));
        }
    }
    if let Some(ls) = data["claims"].as_array().filter(|v| !v.is_empty()) {
        let _ = writeln!(h, "\n声明");
        let idw = max_width(ls.iter().map(|l| l["id"].as_str().unwrap_or("")));
        for l in ls {
            let (mark, title) = claim_verdict(l);
            let lead = format!("{} {}", mark.symbol(), pad(&str_of(&l["id"]), idw));
            let right = format!(
                "sha {} · {}",
                sha_short(&str_of(&l["sha"])),
                ago(l["at"].as_i64().unwrap_or(0), t)
            );
            let row = st.row(2, &lead, &title, &right);
            let _ = writeln!(h, "{}", row.replacen(mark.symbol(), &st.mark(mark), 1));
        }
    }
}

/// 凭证的记号：退出码非零 ✕；退出码为零但工作区不干净 `!`（不能当完成凭证）；否则 ✓。
fn receipt_mark(r: &Value) -> Mark {
    match (
        r["exit_code"].as_i64().unwrap_or(-1),
        r["dirty"].as_bool().unwrap_or(false),
    ) {
        (0, false) => Mark::Verified,
        (0, true) => Mark::Attention,
        _ => Mark::Failed,
    }
}

/// 声明的结论：记号和一句话。
fn claim_verdict(l: &Value) -> (Mark, String) {
    if l["gate"]["passed"].as_bool().unwrap_or(false) {
        (Mark::Verified, "闸门通过".to_string())
    } else {
        let n = l["gate"]["failures"].as_array().map(Vec::len).unwrap_or(0);
        (Mark::Failed, format!("闸门未过（{n} 项）"))
    }
}

/// 检查点：现状 · 范围 · 会话 · 时间；下一步；SBAR 各段。
fn checkpoint_detail(
    st: &Style,
    h: &mut String,
    cp: &Value,
    id: &str,
    t: Timestamp,
) -> Vec<String> {
    let scope = str_of(&cp["scope"]);
    let situation = str_of(&cp["situation"]);
    let right = format!(
        "{scope} · {} · {}",
        str_of(&cp["session"]),
        ago(cp["at"].as_i64().unwrap_or(0), t)
    );
    let row = st.row(0, id, &situation, &right);
    let _ = writeln!(h, "{}", paint_lead(st, &row, None, id));
    full_if_truncated(h, &row, "现状", &situation);
    labeled(h, "下一步", &str_of(&cp["next_action"]));
    let _ = writeln!(
        h,
        "  {}",
        st.meta(&[format!("信心 {}", str_of(&cp["confidence"]))])
    );
    list_section(st, h, "背景", &cp["background"]);
    list_section(st, h, "已知", &cp["known"]);
    list_section(st, h, "已排除", &cp["ruled_out"]);
    list_section(st, h, "风险", &cp["risks"]);
    list_section(st, h, "待解问题", &cp["open_questions"]);
    list_section(st, h, "产物", &cp["artifacts"]);
    list_section(st, h, "引用", &cp["cites"]);
    vec![format!(
        "同一范围的全部检查点：cadre show {scope} --checkpoints"
    )]
}

/// 凭证：命令 · 退出码 · sha · 时间；用时、目录、工作区；输出末尾。
fn receipt_detail(st: &Style, h: &mut String, r: &Value, id: &str, t: Timestamp) -> Vec<String> {
    let mark = receipt_mark(r);
    let code = r["exit_code"].as_i64().unwrap_or(-1);
    let dirty = r["dirty"].as_bool().unwrap_or(false);
    let cmd = str_of(&r["cmd"]);
    let scope = str_of(&r["scope"]);
    let sha = match r["sha"].as_str() {
        Some(s) if !s.is_empty() => format!("sha {}", sha_short(s)),
        _ => "无 sha".to_string(),
    };
    let ended = r["ended_at"].as_i64().unwrap_or(0);
    let right = format!("退出码 {code} · {sha} · {}", ago(ended, t));
    let row = st.row(0, &format!("{} {id}", mark.symbol()), &cmd, &right);
    let _ = writeln!(h, "{}", paint_lead(st, &row, Some(mark), id));
    full_if_truncated(h, &row, "命令", &cmd);
    let secs = ((ended - r["started_at"].as_i64().unwrap_or(ended)) / 1000).max(0);
    let _ = writeln!(
        h,
        "  {}",
        st.meta(&[
            scope.clone(),
            str_of(&r["session"]),
            format!("{secs} 秒"),
            if dirty {
                "工作区有未提交改动"
            } else {
                "工作区干净"
            }
            .to_string(),
        ])
    );
    let _ = writeln!(h, "  {}", st.dim(&format!("目录 {}", str_of(&r["cwd"]))));
    let reported = r["evidence"]["reported"].as_bool().unwrap_or(false);
    if let Some(ev) = r["evidence"].as_object() {
        let mut parts = vec![format!("证据来源 {}", ev["source"].as_str().unwrap_or(""))];
        if let Some(w) = ev.get("window").and_then(Value::as_str) {
            parts.push(format!("时间窗 {w}"));
        }
        if reported {
            parts.push("调用方提交，只能作证据引用，不能满足验收检查".into());
        }
        let _ = writeln!(h, "  {}", st.meta(&parts));
    }
    if dirty && code == 0 {
        let _ = writeln!(
            h,
            "  {}",
            st.attention("不能作为完成凭证：先提交并推送，再重新 cadre run")
        );
    }
    let tail = str_of(&r["output_tail"]);
    let lines: Vec<&str> = tail.trim_end().lines().collect();
    if !lines.is_empty() {
        const TAIL: usize = 10;
        let start = lines.len().saturating_sub(TAIL);
        let _ = writeln!(h, "\n输出末尾（{} 行）", lines.len() - start);
        for l in &lines[start..] {
            let _ = writeln!(h, "  {}", truncate(l, st.width.saturating_sub(2)));
        }
    }
    let mut next = Vec::new();
    if code == 0 && !dirty && !reported && scope.starts_with("C-") {
        next.push(format!(
            "检查都通过后：cadre claim --commitment {scope} --receipt {id}"
        ));
    } else if !reported {
        next.push(format!("重跑：cadre run -- {}", shell_quote(&cmd)));
    }
    if !scope.is_empty() {
        next.push(format!("所属范围：cadre show {scope}"));
    }
    next
}

/// 声明：闸门结论 · 承诺 · sha · 时间；凭证、基线、备注；没过的项。
fn claim_detail(st: &Style, h: &mut String, l: &Value, id: &str, t: Timestamp) -> Vec<String> {
    let (mark, verdict) = claim_verdict(l);
    let commitment = str_of(&l["commitment"]);
    let right = format!(
        "sha {} · {}",
        sha_short(&str_of(&l["sha"])),
        ago(l["at"].as_i64().unwrap_or(0), t)
    );
    let title = format!("{commitment} {verdict}");
    let row = st.row(0, &format!("{} {id}", mark.symbol()), &title, &right);
    let _ = writeln!(h, "{}", paint_lead(st, &row, Some(mark), id));
    let receipts: Vec<String> = l["receipts"]
        .as_array()
        .into_iter()
        .flatten()
        .map(str_of)
        .collect();
    let mut meta = vec![
        str_of(&l["session"]),
        format!("凭证 {}", receipts.join(" ")),
    ];
    if let Some(base) = l["base"].as_str() {
        meta.push(format!("基线 {}", sha_short(base)));
    }
    let _ = writeln!(h, "  {}", st.meta(&meta));
    labeled(h, "备注", &str_of(&l["notes"]));
    let failures = l["gate"]["failures"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    if !failures.is_empty() {
        let _ = writeln!(h, "\n没过的项");
        for f in &failures {
            let _ = writeln!(h, "  {} {}", st.mark(Mark::Failed), str_of(f));
        }
    }
    let mut next = vec![format!("所属承诺：cadre show {commitment}")];
    if let Some(r) = receipts.first() {
        next.push(format!("引用的凭证：cadre show {r}"));
    }
    next
}

/// 决定：选择 · 范围 · 门 · 谁 · 时间；问题、理由、选错的代价。
fn decision_detail(st: &Style, h: &mut String, d: &Value, id: &str, t: Timestamp) -> Vec<String> {
    let scope = str_of(&d["scope"]);
    let choice = str_of(&d["choice"]);
    let door = match d["door"].as_str() {
        Some("one_way") => "单向门",
        _ => "双向门",
    };
    let right = format!(
        "{scope} · {door} · {} · {}",
        actor_label(&d["by"]),
        ago(d["at"].as_i64().unwrap_or(0), t)
    );
    let row = st.row(0, id, &choice, &right);
    let _ = writeln!(h, "{}", paint_lead(st, &row, None, id));
    full_if_truncated(h, &row, "选择", &choice);
    labeled(h, "问题", &str_of(&d["question"]));
    labeled(h, "理由", &str_of(&d["rationale"]));
    labeled(h, "选错的代价", &str_of(&d["cost_if_wrong"]));
    vec![format!("所属范围：cadre show {scope}")]
}

/// git.merge 申请绑定的验收提交和目标基线（审计 004 A3），拼在待拍板行里；别的副作用为空。
fn merge_binding_text(req: &Value) -> String {
    if req["kind"].as_str() != Some("git.merge") {
        return String::new();
    }
    let p = &req["params"];
    format!(
        " · 提交 {} · 基线 {} · {}",
        p["sha"].as_str().unwrap_or("未绑定"),
        p["base"].as_str().unwrap_or("未知"),
        merge_basis(&p["basis"]).join(" · ")
    )
}

/// git.merge 申请的依据（审计 005 E6）：评审来源和评审人、评审所指的提交、验收提交上的检查状态。
fn merge_basis(b: &Value) -> Vec<String> {
    let review = match b["trigger"].as_str() {
        Some("review") => format!(
            "评审 {}/{}（{}）",
            str_of(&b["review"]["source"]),
            str_of(&b["review"]["reviewer"]),
            if b["review"]["by_principal"].as_bool() == Some(true) {
                "负责人"
            } else {
                "非负责人"
            }
        ),
        Some("regate") => "重新过闸门（没有评审）".into(),
        _ => "评审来源未知".into(),
    };
    let commit = format!(
        "评审所指提交 {}",
        b["review"]["commit"].as_str().unwrap_or("未知")
    );
    let checks = match (
        b["checks"]["success"].as_u64(),
        b["checks"]["failure"].as_u64(),
        b["checks"]["other"].as_u64(),
    ) {
        (Some(0), Some(0), Some(0)) => "检查 没收到结果".to_string(),
        (Some(s), Some(f), Some(o)) => format!("检查 成功 {s} · 失败 {f} · 其他 {o}"),
        _ => "检查 未知".to_string(),
    };
    vec![review, commit, checks]
}

/// 副作用：种类 · 范围 · 状态；门级和来源、目标、验收提交与基线、参数；待拍板时给出选项和推荐。
fn effect_detail(st: &Style, h: &mut String, e: &Value, id: &str) -> Vec<String> {
    let r = &e["record"];
    let scope = str_of(&r["scope"]);
    let kind = str_of(&r["request"]["kind"]);
    let status = str_of(&e["status"]);
    let mark = match status.as_str() {
        "awaiting_principal" => Mark::Attention,
        "denied" | "rejected" | "failed" => Mark::Failed,
        "executed" | "observed" => Mark::Verified,
        _ => Mark::Active,
    };
    let lead = format!("{} {id}", mark.symbol());
    let right = format!("{scope} · {} · {status}", str_of(&r["request"]["plugin"]));
    let row = st.row(0, &lead, &kind, &right);
    let _ = writeln!(h, "{}", paint_lead(st, &row, Some(mark), id));
    labeled(
        h,
        "门级",
        &format!("{}（{}）", str_of(&r["gate"]), str_of(&r["gate_source"])),
    );
    if let Some(a) = e["authority"].as_str() {
        let label = match a {
            "principal" => "负责人批准",
            "auto" => "自动放行（执行前按当前配置重新核验）",
            other => other,
        };
        labeled(h, "授权", label);
    }
    labeled(h, "目标", r["request"]["target"].as_str().unwrap_or("无"));
    if kind == "git.merge" {
        let p = &r["request"]["params"];
        labeled(h, "验收提交", p["sha"].as_str().unwrap_or("未绑定"));
        labeled(h, "目标基线", p["base"].as_str().unwrap_or("未知"));
        let basis = merge_basis(&p["basis"]);
        labeled(h, "评审来源", &basis[0]);
        labeled(h, "所指提交", &basis[1]);
        labeled(h, "检查状态", &basis[2]);
    }
    labeled(h, "参数", &r["request"]["params"].to_string());
    if let Some(ext) = e["outcome"]["external_ref"].as_str() {
        labeled(h, "结果", ext);
    }
    if status == "awaiting_principal" {
        let _ = writeln!(h);
        let _ = writeln!(h, "{}", st.attention("等你拍板，二选一："));
        let _ = writeln!(
            h,
            "  批准：cadre approve {id}  · 下一轮 serve 由插件执行并记账"
        );
        let _ = writeln!(h, "  拒绝：cadre reject {id} --reason <理由>  · 不执行");
        let rec = if kind == "git.merge" {
            format!(
                "推荐批准：{scope} 已过闸门；批准前先看变更请求上的评审和检查（cadre show {scope} --events）"
            )
        } else {
            format!("推荐先看 {scope} 的证据再决定：cadre show {scope}")
        };
        let _ = writeln!(h, "  {}", st.dim(&rec));
        return vec![
            format!("cadre approve {id}"),
            format!("所属范围：cadre show {scope}"),
        ];
    }
    vec![format!("所属范围：cadre show {scope}")]
}

/// 负责人批准或拒绝待拍板的副作用。会话（带令牌）不能拍板：这是负责人的权力。
pub fn effect_resolve(
    ctx: &Ctx,
    id: &str,
    approve: bool,
    note: Option<String>,
) -> CliResult<Reply> {
    if ctx.token.is_some() {
        return Err(CliError::new(
            "FORBIDDEN",
            "会话不能批准或拒绝副作用",
            "这是负责人的事；在没有 CADRE_SESSION_TOKEN 的终端里运行，或用 cadre escalate/message 请负责人拍板",
        ));
    }
    let k = ctx.kernel()?;
    let id = id.trim();
    // 给承诺用：负责人核对平台后解除"归属待核对"（审计 005 D2），冻结的合并恢复。
    if approve && id.starts_with("C-") {
        let events = k.clear_ownership_hold(id, note.as_deref())?;
        let human = format!(
            "{} {id} 归属待核对已解除（核对过的事件：{}），冻结的合并恢复，下一轮 cadre serve 照常申请和执行",
            Style::stdout().mark(Mark::Verified),
            events.join("、")
        );
        return Ok(Reply::new(
            json!({ "commitment": id, "cleared": events }),
            human,
        ));
    }
    let st = if approve {
        k.approve_effect(id, note.as_deref())?
    } else {
        k.reject_effect(id, note.as_deref())?
    };
    let human = if approve {
        format!(
            "{} {id} 已批准：{}，下一轮 cadre serve 由插件 {} 执行，结果落账",
            Style::stdout().mark(Mark::Verified),
            st.record.request.kind.as_str(),
            st.record.request.plugin
        )
    } else {
        format!(
            "{} {id} 已拒绝：{} 不会执行",
            Style::stdout().mark(Mark::Failed),
            st.record.request.kind.as_str()
        )
    };
    Ok(Reply::new(json!({ "effect": st }), human))
}

/// 消息：正文首行 · 收件范围 · 时间；来自谁、类型、是否已消费、来源可信度；正文全文。
fn message_detail(st: &Style, h: &mut String, m: &Value, id: &str, t: Timestamp) -> Vec<String> {
    let to = str_of(&m["to"]);
    let body = str_of(&m["body"]);
    let first = body.lines().next().unwrap_or("").to_string();
    let right = format!("给 {to} · {}", ago(m["at"].as_i64().unwrap_or(0), t));
    let row = st.row(0, id, &first, &right);
    let _ = writeln!(h, "{}", paint_lead(st, &row, None, id));
    let kind = match m["kind"].as_str() {
        Some("actionable") => "待办",
        _ => "知会",
    };
    let state = if m["consumed"].as_bool().unwrap_or(false) {
        "已消费"
    } else {
        "待处理"
    };
    let mut meta = vec![
        format!("来自 {}", actor_label(&m["from"])),
        kind.to_string(),
        state.to_string(),
    ];
    if m["taint"]["type"].as_str() == Some("untrusted") {
        meta.push(format!("不可信，来源 {}", str_of(&m["taint"]["source"])));
    }
    let _ = writeln!(h, "  {}", st.meta(&meta));
    if body.trim() != first.trim() || !row.contains(&first) {
        let _ = writeln!(h, "\n正文");
        for l in body.trim_end().lines() {
            let _ = writeln!(h, "  {l}");
        }
    }
    vec![format!("收件范围：cadre show {to}")]
}

/// `show <id> --checkpoints` 里取检查点所在的范围：对象自己，或会话的范围。
fn scope_of(data: &Value, id: &str) -> String {
    data["session"]["scope"]
        .as_str()
        .map(str::to_string)
        .unwrap_or_else(|| id.to_string())
}

/// 检查点、凭证、声明、消息、决定没有按 ID 直接取的接口：在各范围里找，找不到再扫事件。
fn find_other(k: &Kernel, id: &str) -> CliResult<Value> {
    let mut scopes: Vec<String> = Vec::new();
    for g in k.goals()? {
        for c in k.commitments_of(&g.id)? {
            scopes.push(c.id);
        }
        scopes.push(g.id);
    }
    for scope in &scopes {
        match id.split('-').next().unwrap_or("") {
            "K" => {
                if let Some(x) = k
                    .checkpoints(scope, 10_000)?
                    .into_iter()
                    .find(|x| x.id == id)
                {
                    return Ok(json!({"checkpoint": x}));
                }
            }
            "R" => {
                if let Some(x) = k.receipts_of(scope)?.into_iter().find(|x| x.id == id) {
                    return Ok(json!({"receipt": x}));
                }
            }
            "L" => {
                if scope.starts_with("C-")
                    && let Some(x) = k.claims_of(scope)?.into_iter().find(|x| x.id == id)
                {
                    return Ok(json!({"claim": x}));
                }
            }
            "D" => {
                if let Some(x) = k.decisions(scope)?.into_iter().find(|x| x.id == id) {
                    return Ok(json!({"decision": x}));
                }
            }
            "M" => {
                if let Some(x) = k.pending_messages(scope)?.into_iter().find(|x| x.id == id) {
                    return Ok(json!({"message": x}));
                }
            }
            _ => {}
        }
    }
    // 已消费的消息等只在事件里：按 payload.id 找。
    let hits: Vec<Event> = k
        .events(None, None, ALL_EVENTS)?
        .into_iter()
        .filter(|e| e.payload.get("id").and_then(Value::as_str) == Some(id))
        .collect();
    if hits.is_empty() {
        return Err(CliError::new(
            "NOT_FOUND",
            format!("找不到对象 {id}"),
            "用 `cadre status` 看现有对象，或检查 ID 有没有写错",
        ));
    }
    // 已消费的消息：从发送事件还原，消费事件决定 consumed。
    if let Some(sent) = hits.iter().find(|e| e.kind == kinds::MESSAGE_SENT) {
        let mut m = sent.payload.clone();
        m["consumed"] = json!(hits.iter().any(|e| e.kind == kinds::MESSAGE_CONSUMED));
        return Ok(json!({"message": m}));
    }
    Ok(json!({"events": hits}))
}

// ------------------------------------------------------------------ 维护

/// `cadre report`：负责人简报。`--until` 缺省为现在；给定 `--until` 时输出只取决于账本。
pub fn report(
    ctx: &Ctx,
    since: &str,
    until: Option<&str>,
    html: Option<PathBuf>,
    open: bool,
) -> CliResult<Reply> {
    let until = match until {
        None => now(),
        Some(raw) => crate::report::parse_iso(raw).ok_or_else(|| {
            CliError::invalid(
                format!("看不懂 --until {raw}"),
                "写成 UTC 时间，例如 --until 2026-12-17 或 --until 2026-12-17T08:00:00Z",
            )
        })?,
    };
    let since = crate::report::parse_since(since, until).ok_or_else(|| {
        CliError::invalid(
            format!("看不懂 --since {since}"),
            "写成 7d、24h、30m，或 UTC 时间，例如 --since 2026-12-10",
        )
    })?;
    if since >= until {
        return Err(CliError::invalid(
            "时间窗的起点不早于终点",
            "把 --since 调早，或把 --until 调晚，例如 cadre report --since 7d",
        ));
    }
    let k = ctx.kernel()?;
    let events = k.events(None, None, ALL_EVENTS)?;
    let r = crate::report::build(&events, crate::report::Window { since, until }, iso_utc);
    if html.is_some() || open {
        let html_text = crate::html::render_report(&r);
        if html.as_deref() == Some(std::path::Path::new("-")) {
            if open {
                return Err(CliError::invalid(
                    "--html - 输出到标准输出，不能与 --open 同时使用",
                    "去掉 --open，或指定一个文件路径（例如 --html report.html --open）",
                ));
            }
            return Ok(Reply::new(&r, html_text));
        }
        let explicit = html.filter(|p| !p.as_os_str().is_empty());
        let target = crate::html::resolve_path(&ctx.db, explicit, "report.html");
        let abs = crate::html::write_and_maybe_open(&target, &html_text, open)?;
        let mut data = serde_json::to_value(&r).unwrap_or_else(|_| json!({}));
        data["html_path"] = json!(abs.display().to_string());
        let st = Style::stdout();
        let human = format!(
            "{} 已生成 HTML 简报  {}",
            st.mark(Mark::Verified),
            st.dim(&abs.display().to_string())
        );
        return Ok(Reply::new(&data, human));
    }
    let human = crate::report::render(&r, &Style::stdout());
    let next = crate::report::next_steps(&r);
    Ok(Reply::new(&r, human).with_next(next))
}

pub fn tick(ctx: &Ctx) -> CliResult<Reply> {
    let k = ctx.kernel()?;
    let findings = k.tick()?;
    let mut lines = Vec::new();
    let mut data = Vec::new();
    for f in &findings {
        match f {
            TickFinding::LeaseExpired { scope, session } => {
                lines.push(format!("租约过期：{scope}（会话 {session} 已结束）"));
                data.push(json!({"kind": "lease_expired", "scope": scope, "session": session}));
            }
            TickFinding::LoopDetected {
                scope,
                session,
                next_action,
            } => {
                lines.push(format!(
                    "检测到打转：{scope}（会话 {session}）反复在「{next_action}」上"
                ));
                data.push(json!({"kind": "loop_detected", "scope": scope, "session": session, "next_action": next_action}));
            }
        }
    }
    let human = if lines.is_empty() {
        "tick 完成，没有新情况".to_string()
    } else {
        lines.join("\n")
    };
    Ok(Reply::new(json!({"findings": data}), human))
}

pub fn verify(ctx: &Ctx) -> CliResult<Reply> {
    let k = ctx.kernel()?;
    let n = k.verify_chain()?;
    Ok(Reply::new(
        json!({"events": n, "intact": true}),
        format!("哈希链完整：{n} 条事件"),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ago_formats_elapsed_time() {
        let now = 10 * 86_400_000;
        assert_eq!(ago(now, now), "刚刚");
        assert_eq!(ago(now + 5_000, now), "刚刚", "时钟回拨按刚刚算");
        assert_eq!(ago(now - 59_999, now), "刚刚");
        assert_eq!(ago(now - 60_000, now), "1 分钟前");
        assert_eq!(ago(now - 3_599_000, now), "59 分钟前");
        assert_eq!(ago(now - 3_600_000, now), "1 小时前");
        assert_eq!(ago(now - 86_400_000, now), "1 天前");
    }

    #[test]
    fn minutes_round_up_and_floor_at_zero() {
        assert_eq!(minutes_left(60_000, 0), 1);
        assert_eq!(minutes_left(60_001, 0), 2);
        assert_eq!(minutes_left(1, 0), 1);
        assert_eq!(minutes_left(0, 5), 0);
        assert_eq!(minutes_left(-10, 0), 0);
    }

    #[test]
    fn iso_utc_formats_known_instants() {
        assert_eq!(iso_utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(iso_utc(951_782_400_000), "2000-02-29T00:00:00Z");
        assert_eq!(iso_utc(1_781_666_096_000), "2026-06-17T03:14:56Z");
    }

    /// 目标里一条承诺的 JSON，形状和 overview_data 一致。
    fn commitment(id: &str, status: &str, title: &str) -> Value {
        json!({
            "commitment": {"id": id, "status": status, "title": title},
            "lease": null,
            "latest_checkpoint": null,
        })
    }

    /// 某个子串在每一行里的显示列（按显示宽度算）。
    fn column_of(line: &str, needle: &str) -> usize {
        let at = line
            .find(needle)
            .unwrap_or_else(|| panic!("{line} 里没有 {needle}"));
        crate::style::width(&line[..at])
    }

    #[test]
    fn ids_of_different_width_keep_titles_aligned() {
        let data = json!({
            "goals": [
                {"goal": {"id": "G-9", "title": "九号目标", "status": "open"}, "lease": null,
                 "commitments": [commitment("C-9", "open", "短"), commitment("C-10", "open", "长一点")]},
                {"goal": {"id": "G-10", "title": "十号目标", "status": "open"}, "lease": null,
                 "commitments": [commitment("C-100", "verified", "中英 mixed 标题")]},
                {"goal": {"id": "G-11", "title": "已关闭", "status": "closed"}, "lease": null,
                 "commitments": []},
            ],
            "sessions": [],
        });
        let st = Style::plain(80);
        let h = overview_human(&st, &data, false, false);
        let lines: Vec<&str> = h.lines().collect();
        let line = |id: &str| *lines.iter().find(|l| l.contains(id)).unwrap();
        // 目标一列、承诺一列，各按最宽的 ID 补齐。
        assert_eq!(
            column_of(line("G-9"), "九号"),
            column_of(line("G-10"), "十号"),
            "{h}"
        );
        let c = column_of(line("C-9 "), "短");
        assert_eq!(c, column_of(line("C-10"), "长一点"), "{h}");
        assert_eq!(c, column_of(line("C-100"), "中英"), "{h}");
        // 默认隐藏已关闭，并给出看全部的命令。
        assert!(!h.contains("G-11"), "{h}");
        assert!(h.contains("cadre goal list --all"), "{h}");
        let all = overview_human(&st, &data, false, true);
        assert!(all.contains("G-11"), "{all}");
    }

    #[test]
    fn status_summarises_unrouted_in_one_line() {
        // 审计 005 E3：有未路由记录时 status 末尾一行汇总，没有时不出现。
        let mut data = json!({
            "goals": [{"goal": {"id": "G-1", "title": "目标", "status": "open"}, "lease": null,
                       "commitments": []}],
            "sessions": [],
            "unrouted": {"count": 0, "latest": null},
        });
        let st = Style::plain(160);
        assert!(!overview_human(&st, &data, true, false).contains("未路由"));
        data["unrouted"] = json!({"count": 2, "latest": {"at": 1, "record": {
            "source": "github", "type": "check.completed", "event_id": "gh-check-run:1",
            "stage": "route", "reason": "多个活动变更都对得上", "candidates": ["C-1", "C-2"]}}});
        let h = overview_human(&st, &data, true, false);
        let lines: Vec<&str> = h.lines().filter(|l| l.contains("未路由")).collect();
        assert_eq!(lines.len(), 1, "{h}");
        assert!(lines[0].starts_with("! 未路由 2 条"), "{h}");
        assert!(lines[0].contains("gh-check-run:1"), "{h}");
        assert!(lines[0].contains("cadre report"), "{h}");
    }

    #[test]
    fn show_receipts_and_claims_align_their_ids() {
        let data = json!({
            "commitment": {"id": "C-1", "status": "active", "title": "t", "goal": "G-1",
                           "branch": "b", "risk": "low", "acceptance": {"checks": [], "criteria": []}},
            "lease": null,
            "checkpoints": [],
            "receipts": [
                {"id": "R-9", "cmd": "true", "exit_code": 0, "dirty": false, "ended_at": 0},
                {"id": "R-10", "cmd": "false", "exit_code": 1, "dirty": false, "ended_at": 0},
            ],
            "claims": [],
        });
        let h = show_human(&Style::plain(80), &data, "C-1", 0);
        let lines: Vec<&str> = h.lines().collect();
        let line = |id: &str| *lines.iter().find(|l| l.contains(id)).unwrap();
        assert_eq!(
            column_of(line("R-9"), "true"),
            column_of(line("R-10"), "false"),
            "{h}"
        );
    }

    #[test]
    fn show_receipt_leads_with_conclusion_and_next_step() {
        let data = json!({"receipt": {
            "id": "R-3", "session": "S-1", "scope": "C-2", "cmd": "cargo test --workspace",
            "cwd": "/w", "sha": "0123456789abcdef", "dirty": false, "exit_code": 0,
            "output_hash": "h", "output_tail": "ok\n", "started_at": 0, "ended_at": 41_000,
        }});
        let h = show_human(&Style::plain(80), &data, "R-3", 41_000);
        let first = h.lines().next().unwrap();
        assert!(first.starts_with("✓ R-3  cargo test --workspace"), "{h}");
        assert!(first.ends_with("退出码 0 · sha 0123456789 · 刚刚"), "{h}");
        assert!(h.contains("41 秒"), "{h}");
        assert!(
            h.contains("→ cadre claim --commitment C-2 --receipt R-3"),
            "{h}"
        );
    }

    #[test]
    fn shift_view_handles_missing_and_bad_values() {
        assert_eq!(shift_view(None, 0), Ok(None));
        assert_eq!(shift_view(Some("  "), 0), Ok(None));
        assert!(shift_view(Some("abc"), 0).is_err());
        let v = shift_view(Some("120000"), 0).unwrap().unwrap();
        assert_eq!(v["remaining_minutes"], json!(2));
    }
}
