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
use crate::style::{Mark, Style, truncate};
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
        "cadre goal list | cadre status",
        "目标、承诺、租约、运行中的会话",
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
    ("cadre tick | cadre verify", "手动 tick；校验哈希链"),
    ("cadre serve [--runner claude-code] [--once]", "调度循环"),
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
fn iso_utc(ms: Timestamp) -> String {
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
    Ok(json!({"goals": goals, "sessions": sessions}))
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

/// 一条承诺：记号、ID、标题，右栏写谁、何时；进行中的再跟一行下一步。
fn commitment_rows(st: &Style, h: &mut String, c: &Value, t: Timestamp) {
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
    let lead = format!("{} {id}", mark.symbol());
    let row = st.row(2, &lead, cm["title"].as_str().unwrap_or(""), &right);
    // 记号上色：row 里是纯文本，这里换成带语义色的版本。
    let row = row.replacen(mark.symbol(), &st.mark(mark), 1);
    let _ = writeln!(h, "{row}");
    if matches!(status, "active" | "claimed")
        && let Some(cp) = cp
    {
        let next = cp["next_action"].as_str().unwrap_or("");
        if !next.is_empty() {
            let line = truncate(&format!("下一步：{next}"), st.width.saturating_sub(7));
            let _ = writeln!(h, "       {}", st.dim(&line));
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
fn overview_human(data: &Value, with_sessions: bool, all: bool) -> String {
    let st = Style::stdout();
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
    let _ = writeln!(h, "{}  {}", st.brand("cadre"), summary.join(" · "));

    if shown.is_empty() {
        let _ = writeln!(h);
        let _ = writeln!(h, "还没有目标。");
    }
    let mut focus: Option<String> = None;
    let mut first_open: Option<String> = None;
    for g in &shown {
        let goal = &g["goal"];
        let _ = writeln!(h);
        let right = lease_right(&g["lease"], t)
            .unwrap_or_else(|| goal["status"].as_str().unwrap_or("").to_string());
        let _ = writeln!(
            h,
            "{}",
            st.row(
                0,
                goal["id"].as_str().unwrap_or(""),
                goal["title"].as_str().unwrap_or(""),
                &right
            )
        );
        for c in g["commitments"].as_array().cloned().unwrap_or_default() {
            commitment_rows(&st, &mut h, &c, t);
            let id = c["commitment"]["id"].as_str().unwrap_or("").to_string();
            match c["commitment"]["status"].as_str().unwrap_or("") {
                "active" | "claimed" if focus.is_none() => focus = Some(id),
                "open" if first_open.is_none() => first_open = Some(id),
                _ => {}
            }
        }
    }
    let mut tail = Vec::new();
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
    if !tail.is_empty() {
        let _ = writeln!(h);
        for l in tail {
            let _ = writeln!(h, "{l}");
        }
    }
    h
}

pub fn goal_list(ctx: &Ctx) -> CliResult<Reply> {
    let k = ctx.kernel()?;
    let mut data = overview_data(&k)?;
    data.as_object_mut().map(|o| o.remove("sessions"));
    Ok(Reply::new(&data, overview_human(&data, false, true)))
}

pub fn status(ctx: &Ctx, all: bool) -> CliResult<Reply> {
    let k = ctx.kernel()?;
    let data = overview_data(&k)?;
    Ok(Reply::new(&data, overview_human(&data, true, all)))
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
fn push_notices(artifacts: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for a in artifacts {
        let Some((branch, sha)) = a.rsplit_once('@') else {
            continue;
        };
        if branch.is_empty() || sha.len() < 7 || !sha.chars().all(|c| c.is_ascii_hexdigit()) {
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
    Ok(Reply::new(&data, show_human(&data, &id)))
}

/// `show` 的人类视图：先一行“它是什么、现在怎样”，再列依据。
fn show_human(data: &Value, id: &str) -> String {
    let st = Style::stdout();
    let t = now();
    let mut h = String::new();
    let str_of = |v: &Value| v.as_str().unwrap_or("").to_string();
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
        for c in &cs {
            commitment_rows(&st, &mut h, c, t);
        }
    } else if let Some(c) = data.get("commitment").filter(|c| c.is_object()) {
        let status = str_of(&c["status"]);
        let mark = commitment_mark(&status);
        let right =
            lease_right(&data["lease"], t).unwrap_or_else(|| status_word(&status).to_string());
        let row = st.row(
            0,
            &format!("{} {id}", mark.symbol()),
            &str_of(&c["title"]),
            &right,
        );
        let row = row
            .replacen(mark.symbol(), &st.mark(mark), 1)
            .replacen(id, &st.focus(id), 1);
        let _ = writeln!(h, "{row}");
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
            for cp in cps {
                let lead = str_of(&cp["id"]);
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
                        &lead,
                        &format!("下一步：{}", str_of(&cp["next_action"])),
                        &right
                    )
                );
            }
        }
        if let Some(rs) = data["receipts"].as_array().filter(|v| !v.is_empty()) {
            let _ = writeln!(h, "\n凭证");
            for r in rs {
                let code = r["exit_code"].as_i64().unwrap_or(-1);
                let mark = if code == 0 {
                    Mark::Verified
                } else {
                    Mark::Failed
                };
                let lead = format!("{} {}", mark.symbol(), str_of(&r["id"]));
                let right = format!(
                    "退出码 {code} · {}",
                    ago(r["ended_at"].as_i64().unwrap_or(0), t)
                );
                let row = st.row(2, &lead, &str_of(&r["cmd"]), &right);
                let _ = writeln!(h, "{}", row.replacen(mark.symbol(), &st.mark(mark), 1));
            }
        }
        if let Some(ls) = data["claims"].as_array().filter(|v| !v.is_empty()) {
            let _ = writeln!(h, "\n声明");
            for l in ls {
                let passed = l["gate"]["passed"].as_bool().unwrap_or(false);
                let mark = if passed { Mark::Verified } else { Mark::Failed };
                let sha = str_of(&l["sha"]);
                let title = if passed {
                    "闸门通过".to_string()
                } else {
                    format!(
                        "闸门未过（{} 项）",
                        l["gate"]["failures"].as_array().map(Vec::len).unwrap_or(0)
                    )
                };
                let lead = format!("{} {}", mark.symbol(), str_of(&l["id"]));
                let right = format!(
                    "sha {} · {}",
                    &sha[..sha.len().min(10)],
                    ago(l["at"].as_i64().unwrap_or(0), t)
                );
                let row = st.row(2, &lead, &title, &right);
                let _ = writeln!(h, "{}", row.replacen(mark.symbol(), &st.mark(mark), 1));
            }
        }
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
        let _ = writeln!(
            h,
            "{}",
            row.replacen(mark.symbol(), &st.mark(mark), 1)
                .replacen(id, &st.focus(id), 1)
        );
        let _ = writeln!(
            h,
            "  {}",
            st.meta(&[
                str_of(&sess["runner"]),
                str_of(&sess["model"]),
                format!("epoch {}", sess["epoch"])
            ])
        );
    } else {
        // 检查点、凭证、声明、消息、决定：字段逐行列出。
        let _ = writeln!(h, "{}", st.focus(id));
        for (k, v) in data.as_object().into_iter().flatten() {
            if k == "events" || k == "all_checkpoints" {
                continue;
            }
            for (field, val) in v.as_object().into_iter().flatten() {
                let text = match val {
                    Value::String(x) => x.clone(),
                    Value::Null => continue,
                    other => other.to_string(),
                };
                let text = truncate(&text.replace('\n', " "), st.width.saturating_sub(18));
                let _ = writeln!(h, "  {}  {text}", st.dim(&format!("{field:<14}")));
            }
        }
    }
    if let Some(cps) = data["all_checkpoints"].as_array() {
        let _ = writeln!(h, "\n全部检查点（{} 个）", cps.len());
        for cp in cps {
            let right = format!(
                "{} · {}",
                str_of(&cp["session"]),
                ago(cp["at"].as_i64().unwrap_or(0), t)
            );
            let _ = writeln!(
                h,
                "{}",
                st.row(2, &str_of(&cp["id"]), &str_of(&cp["situation"]), &right)
            );
            let _ = writeln!(
                h,
                "    {}",
                st.dim(&truncate(
                    &format!("下一步：{}", str_of(&cp["next_action"])),
                    st.width.saturating_sub(4)
                ))
            );
        }
    }
    if let Some(evs) = data["events"].as_array() {
        let _ = writeln!(h, "\n事件（{} 条）", evs.len());
        for e in evs {
            let actor = match &e["actor"] {
                Value::String(x) => x.clone(),
                Value::Object(o) => o
                    .values()
                    .next()
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                other => other.to_string(),
            };
            let lead = format!("#{:<3}", e["seq"]);
            let right = format!("{actor} · {}", ago(e["at"].as_i64().unwrap_or(0), t));
            let _ = writeln!(h, "{}", st.row(2, &lead, &str_of(&e["kind"]), &right));
        }
    }
    let _ = writeln!(h);
    let _ = writeln!(
        h,
        "{}",
        st.next(&format!("完整字段：cadre show {id} --json"))
    );
    h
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
    Ok(json!({"events": hits}))
}

// ------------------------------------------------------------------ 维护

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

    #[test]
    fn shift_view_handles_missing_and_bad_values() {
        assert_eq!(shift_view(None, 0), Ok(None));
        assert_eq!(shift_view(Some("  "), 0), Ok(None));
        assert!(shift_view(Some("abc"), 0).is_err());
        let v = shift_view(Some("120000"), 0).unwrap().unwrap();
        assert_eq!(v["remaining_minutes"], json!(2));
    }
}
