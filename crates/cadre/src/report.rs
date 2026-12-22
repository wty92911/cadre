//! 负责人简报（`cadre report`）：从账本事件投影出一个时间窗里的进展、花费和待拍板。
//!
//! 只读、纯函数：同一组事件、同一时间窗，输出字节一致（不读当前时间，相对时间都相对窗口终点）。
//! 人看的 Markdown 和 `--json` 由同一个 [`Report`] 生成。

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write as _;

use cadre_types::kinds::SESSION_USAGE;
use cadre_types::{Event, Timestamp, kinds};
use serde::Serialize;
use serde_json::Value;

use crate::style::{Mark, Style};

/// 半开时间窗 `[since, until)`，毫秒时间戳。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Window {
    pub since: Timestamp,
    pub until: Timestamp,
}

impl Window {
    fn contains(&self, at: Timestamp) -> bool {
        at >= self.since && at < self.until
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub window: WindowOut,
    /// 窗口内的事件条数；为 0 且没有待拍板时简报只有一句话。
    pub events_in_window: usize,
    /// 顶部三行：进展如何、花了多少、要我做什么。
    pub headline: Headline,
    pub pending: Vec<Pending>,
    /// 负责人批准了、还没执行完的副作用：不再请示，单独列出（审计 003 M3）。
    pub approved: Vec<Approved>,
    pub verified: Vec<Verified>,
    pub rejected: Vec<Rejected>,
    pub loops: Vec<LoopItem>,
    pub salvages: Vec<Salvage>,
    /// 窗口内落账的未路由、有歧义、观察出错的外部事件（审计 005 E3）。
    pub unrouted: Vec<Unrouted>,
    pub spend: Spend,
}

/// 一条没处理的外部事件（`external.unrouted`）。
#[derive(Debug, Clone, Serialize)]
pub struct Unrouted {
    pub source: String,
    pub event_id: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub stage: String,
    pub reason: String,
    pub candidates: Vec<String>,
    pub external_ref: Option<String>,
    pub at: Timestamp,
}

#[derive(Debug, Clone, Serialize)]
pub struct WindowOut {
    pub since: Timestamp,
    pub until: Timestamp,
    pub since_iso: String,
    pub until_iso: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Headline {
    pub progress: String,
    pub spend: String,
    pub asks: String,
}

/// 等负责人拍板的事（门级为 ask、到窗口终点还没答复、也没执行或失败的副作用）。
#[derive(Debug, Clone, Serialize)]
pub struct Pending {
    pub effect: String,
    pub scope: String,
    pub kind: String,
    pub target: Option<String>,
    pub question: String,
    pub options: Vec<String>,
    pub recommendation: String,
    pub cost_if_wrong: String,
    pub asked_at: Timestamp,
}

/// 负责人已批准、到窗口终点还没执行或失败的副作用：等下一轮执行，不需要再拍板。
#[derive(Debug, Clone, Serialize)]
pub struct Approved {
    pub effect: String,
    pub scope: String,
    pub kind: String,
    pub target: Option<String>,
    pub asked_at: Timestamp,
    pub approved_at: Timestamp,
}

#[derive(Debug, Clone, Serialize)]
pub struct Verified {
    pub commitment: String,
    pub title: String,
    pub claim: String,
    pub sha: String,
    pub receipts: Vec<String>,
    pub at: Timestamp,
}

#[derive(Debug, Clone, Serialize)]
pub struct Rejected {
    pub commitment: String,
    pub title: String,
    pub claim: String,
    pub sha: String,
    pub failures: Vec<String>,
    pub at: Timestamp,
}

#[derive(Debug, Clone, Serialize)]
pub struct LoopItem {
    pub scope: String,
    pub session: String,
    pub count: u64,
    pub next_action: String,
    pub at: Timestamp,
}

/// 异常结束的会话（崩溃、被杀、失租、超时）：调度器会对它们做现场抢救。
#[derive(Debug, Clone, Serialize)]
pub struct Salvage {
    pub session: String,
    pub scope: String,
    pub reason: String,
    pub at: Timestamp,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
}

impl Usage {
    fn add(&mut self, o: &Usage) {
        self.input_tokens += o.input_tokens;
        self.output_tokens += o.output_tokens;
        self.cache_read_tokens += o.cache_read_tokens;
        self.cache_write_tokens += o.cache_write_tokens;
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct SessionSpend {
    pub session: String,
    pub scope: String,
    pub model: String,
    /// 没有用量记录时为 null：拿不到，不估算。
    pub usage: Option<Usage>,
    /// 美元成本：只有 runner 报了才有，单位百万分之一美元，按条累加不取整。
    pub cost_micros: Option<u64>,
    /// 显示用：`cost_micros` 四舍五入到美分。
    pub cost_cents: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Spend {
    pub sessions: usize,
    /// 通过外部宿主手工接入（`runner == "manual"`）的会话数。
    pub manual_sessions: usize,
    /// 有用量记录的会话数。
    pub with_usage: usize,
    /// 有美元成本的会话数。
    pub with_cost: usize,
    /// 有用量记录的会话的合计；一个都没有时为 null。
    pub usage: Option<Usage>,
    /// 有美元成本的会话的合计（百万分之一美元）；一个都没有时为 null。
    pub cost_micros: Option<u64>,
    /// 显示用：`cost_micros` 合计后再四舍五入到美分（审计 003 L2）。
    pub cost_cents: Option<u64>,
    pub per_session: Vec<SessionSpend>,
}

// ------------------------------------------------------------------ 投影

fn s(v: &Value, k: &str) -> String {
    v[k].as_str().unwrap_or("").to_string()
}

fn u(v: &Value, k: &str) -> u64 {
    v[k].as_u64().unwrap_or(0)
}

/// 异常结束原因的中文说法；正常交班返回 None。和调度器的抢救条件一致。
fn abnormal(reason: &str) -> Option<&'static str> {
    match reason {
        "crashed" => Some("崩溃"),
        "killed" => Some("被杀"),
        "lease_lost" => Some("失租"),
        "shift_cap" => Some("超过班次上限"),
        _ => None,
    }
}

/// 待拍板的推荐和选错的代价。事件里带了就用事件的，否则按副作用类型给。
fn advice(kind: &str, gate_source: &str, verified: bool, scope: &str) -> (String, String) {
    let recommendation = if gate_source.ends_with("ownership-unknown") {
        "先核对目标是不是 cadre 建的，确认后再批准".to_string()
    } else if verified {
        format!("批准，{scope} 已过闸门")
    } else if scope.starts_with("C-") {
        format!("暂不批，{scope} 还没过闸门")
    } else {
        "看过目标和参数再定".to_string()
    };
    let cost = match kind {
        "git.merge" => "错批：没看过的改动进主干，要回滚；错拒：已过闸门的承诺停在合并前",
        "change.open" => "错批：多一个要关掉的变更请求；错拒：评审和检查不会开始",
        "change.comment" | "issue.comment" => "错批：对外留言撤不回；错拒：对方收不到进展",
        "change.label" => "错批：标签要手动改回；错拒：依赖标签的流程不触发",
        "notify.send" => "错批：消息发出撤不回；错拒：对方不知道这件事",
        _ => "错批：对外动作可能撤不回；错拒：相关承诺停住",
    };
    (recommendation, cost.to_string())
}

/// 从事件投影出简报。`events` 是账本全部事件（按位置顺序）。
pub fn build(events: &[Event], w: Window, iso: fn(Timestamp) -> String) -> Report {
    let upto: Vec<&Event> = events.iter().filter(|e| e.at < w.until).collect();
    let in_window = upto.iter().filter(|e| w.contains(e.at)).count();

    let mut titles: HashMap<String, String> = HashMap::new();
    let mut claims: HashMap<String, &Value> = HashMap::new();
    let mut verified_set: BTreeSet<String> = BTreeSet::new();
    let mut sessions: BTreeMap<String, (String, String, String, Timestamp)> = BTreeMap::new();
    let mut effects: Vec<&Event> = Vec::new();
    let mut settled: BTreeSet<String> = BTreeSet::new();
    let mut questions: HashMap<String, &Value> = HashMap::new();
    // 负责人的答复：副作用 → (批准？, 时间)。拒绝的移除，批准未执行的另列。
    let mut answered: HashMap<String, (bool, Timestamp)> = HashMap::new();
    // 自动放行的申请：执行前重新核验转成 ask 的，也要进待拍板（审计 003 H1）。
    let mut auto: HashMap<String, &Event> = HashMap::new();
    let mut regated: HashMap<String, String> = HashMap::new();

    let mut verified = Vec::new();
    let mut rejected = Vec::new();
    let mut loops = Vec::new();
    let mut salvages = Vec::new();
    let mut unrouted = Vec::new();
    let mut usage: BTreeMap<String, (Usage, Option<u64>)> = BTreeMap::new();

    for e in &upto {
        let p = &e.payload;
        let inside = w.contains(e.at);
        match e.kind.as_str() {
            kinds::COMMITMENT_OPENED | kinds::COMMITMENT_UPDATED => {
                if let Some(t) = p["title"].as_str() {
                    titles.insert(s(p, "id"), t.to_string());
                }
            }
            kinds::CLAIM_SUBMITTED => {
                claims.insert(s(p, "id"), p);
            }
            kinds::COMMITMENT_VERIFIED => {
                let id = s(p, "id");
                verified_set.insert(id.clone());
                if inside {
                    let claim = s(p, "claim");
                    let c = claims.get(&claim).copied().unwrap_or(&Value::Null);
                    verified.push(Verified {
                        title: titles.get(&id).cloned().unwrap_or_default(),
                        commitment: id,
                        sha: s(c, "sha"),
                        receipts: c["receipts"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(|r| r.as_str().map(str::to_string))
                            .collect(),
                        claim,
                        at: e.at,
                    });
                }
            }
            kinds::GATE_EVALUATED if inside && p["gate"]["passed"] == Value::Bool(false) => {
                let id = s(p, "commitment");
                let claim = s(p, "claim");
                let c = claims.get(&claim).copied().unwrap_or(&Value::Null);
                rejected.push(Rejected {
                    title: titles.get(&id).cloned().unwrap_or_default(),
                    commitment: id,
                    sha: s(c, "sha"),
                    failures: p["gate"]["failures"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|f| f.as_str().map(str::to_string))
                        .collect(),
                    claim,
                    at: e.at,
                });
            }
            kinds::LOOP_DETECTED if inside => loops.push(LoopItem {
                scope: s(p, "scope"),
                session: s(p, "session"),
                count: u(p, "count"),
                next_action: s(p, "next_action"),
                at: e.at,
            }),
            kinds::SESSION_STARTED => {
                let sv = &p["session"];
                sessions.insert(
                    s(sv, "id"),
                    (s(sv, "scope"), s(sv, "model"), s(sv, "runner"), e.at),
                );
            }
            kinds::SESSION_ENDED if inside => {
                if let Some(reason) = abnormal(p["reason"].as_str().unwrap_or("")) {
                    let id = s(p, "id");
                    let scope = sessions.get(&id).map(|x| x.0.clone()).unwrap_or_default();
                    salvages.push(Salvage {
                        session: id,
                        scope,
                        reason: reason.to_string(),
                        at: e.at,
                    });
                }
            }
            SESSION_USAGE if inside => {
                let one = Usage {
                    input_tokens: u(p, "input_tokens"),
                    output_tokens: u(p, "output_tokens"),
                    cache_read_tokens: u(p, "cache_read_tokens"),
                    cache_write_tokens: u(p, "cache_write_tokens"),
                };
                // 先换成百万分之一美元再累加，显示时才取整到分：两笔 $0.004 合计 $0.01。
                let micros = p["cost_usd"]
                    .as_f64()
                    .map(|d| (d * 1_000_000.0).round().max(0.0) as u64);
                let entry = usage.entry(s(p, "session")).or_default();
                entry.0.add(&one);
                entry.1 = match (entry.1, micros) {
                    (Some(a), Some(b)) => Some(a + b),
                    (a, b) => a.or(b),
                };
            }
            kinds::EXTERNAL_UNROUTED if inside => unrouted.push(Unrouted {
                source: s(p, "source"),
                event_id: s(p, "event_id"),
                kind: s(p, "type"),
                stage: s(p, "stage"),
                reason: s(p, "reason"),
                candidates: p["candidates"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|c| c.as_str().map(str::to_string))
                    .collect(),
                external_ref: p["external_ref"].as_str().map(str::to_string),
                at: e.at,
            }),
            kinds::EFFECT_REQUESTED if p["gate"] == "ask" => effects.push(e),
            kinds::EFFECT_REQUESTED => {
                auto.insert(s(p, "id"), e);
            }
            kinds::EFFECT_RECHECKED => {
                let id = s(p, "id");
                if p["gate"] == "ask"
                    && let Some(req) = auto.get(&id)
                {
                    effects.push(req);
                    regated.insert(id, format!("recheck:{}", s(p, "gate_source")));
                } else {
                    settled.insert(id);
                }
            }
            kinds::DECISION_ESCALATED => {
                questions.insert(s(p, "effect"), p);
            }
            kinds::EFFECT_APPROVED => {
                answered.insert(s(p, "id"), (true, e.at));
            }
            kinds::EFFECT_REJECTED => {
                answered.insert(s(p, "id"), (false, e.at));
            }
            kinds::EFFECT_EXECUTED | kinds::EFFECT_FAILED | kinds::EFFECT_OBSERVED => {
                settled.insert(s(p, "id"));
            }
            _ => {}
        }
    }

    // 待拍板：不受起点限制，到窗口终点还挂着的都算。
    // 和内核状态一致：拒绝的移除，批准未执行的单独列出，只有没答复的才请示。
    let mut pending = Vec::new();
    let mut approved = Vec::new();
    for e in effects {
        let p = &e.payload;
        let id = s(p, "id");
        if settled.contains(&id) {
            continue;
        }
        let scope = s(p, "scope");
        let kind = s(&p["request"], "kind");
        let target = p["request"]["target"].as_str().map(str::to_string);
        match answered.get(&id) {
            Some((false, _)) => continue,
            Some((true, at)) => {
                approved.push(Approved {
                    effect: id,
                    scope,
                    kind,
                    target,
                    asked_at: e.at,
                    approved_at: *at,
                });
                continue;
            }
            None => {}
        }
        let esc = questions.get(&id).copied().unwrap_or(&Value::Null);
        let gate_source = regated
            .get(&id)
            .map(String::as_str)
            .unwrap_or_else(|| p["gate_source"].as_str().unwrap_or(""));
        let (rec, cost) = advice(&kind, gate_source, verified_set.contains(&scope), &scope);
        let question = esc["question"]
            .as_str()
            .map(str::to_string)
            .unwrap_or_else(|| {
                format!(
                    "是否执行副作用 {kind}（{}）？",
                    target.as_deref().unwrap_or("无目标")
                )
            });
        pending.push(Pending {
            effect: id,
            scope,
            kind,
            target,
            question,
            options: vec!["批准".into(), "拒绝".into()],
            recommendation: esc["recommendation"].as_str().map_or(rec, str::to_string),
            cost_if_wrong: esc["cost_if_wrong"].as_str().map_or(cost, str::to_string),
            asked_at: e.at,
        });
    }

    // 花费：窗口内开始的会话，加上窗口内有用量记录的会话。
    let mut ids: BTreeSet<String> = sessions
        .iter()
        .filter(|(_, v)| w.contains(v.3))
        .map(|(k, _)| k.clone())
        .collect();
    ids.extend(usage.keys().cloned());
    let mut ids: Vec<String> = ids.into_iter().collect();
    ids.sort_by_key(|id| id_num(id));
    let manual_sessions = ids
        .iter()
        .filter(|id| sessions.get(*id).is_some_and(|x| x.2 == "manual"))
        .count();
    let per_session: Vec<SessionSpend> = ids
        .iter()
        .map(|id| {
            let (scope, model) = sessions
                .get(id)
                .map(|x| (x.0.clone(), x.1.clone()))
                .unwrap_or_default();
            let used = usage.get(id);
            SessionSpend {
                session: id.clone(),
                scope,
                model,
                usage: used.map(|x| x.0.clone()),
                cost_micros: used.and_then(|x| x.1),
                cost_cents: used.and_then(|x| x.1).map(cents),
            }
        })
        .collect();
    let with_usage = per_session.iter().filter(|x| x.usage.is_some()).count();
    let with_cost = per_session
        .iter()
        .filter(|x| x.cost_cents.is_some())
        .count();
    let total = (with_usage > 0).then(|| {
        let mut t = Usage::default();
        for x in per_session.iter().filter_map(|x| x.usage.as_ref()) {
            t.add(x);
        }
        t
    });
    let cost_total: Option<u64> =
        (with_cost > 0).then(|| per_session.iter().filter_map(|x| x.cost_micros).sum());
    let spend = Spend {
        sessions: per_session.len(),
        manual_sessions,
        with_usage,
        with_cost,
        usage: total,
        cost_micros: cost_total,
        cost_cents: cost_total.map(cents),
        per_session,
    };

    let headline = Headline {
        progress: progress_line(verified.len(), rejected.len(), loops.len(), salvages.len()),
        spend: spend_line(&spend),
        asks: if pending.is_empty() {
            "要你做：没有".to_string()
        } else {
            format!("要你做：{} 件事等你拍板", pending.len())
        },
    };

    Report {
        window: WindowOut {
            since: w.since,
            until: w.until,
            since_iso: iso(w.since),
            until_iso: iso(w.until),
        },
        events_in_window: in_window,
        headline,
        pending,
        approved,
        verified,
        rejected,
        loops,
        salvages,
        unrouted,
        spend,
    }
}

/// `C-12` → 12，用于按编号排序；不是这种形状的排最后。
fn id_num(id: &str) -> (u64, String) {
    let n = id
        .split_once('-')
        .and_then(|(_, n)| n.parse().ok())
        .unwrap_or(u64::MAX);
    (n, id.to_string())
}

fn progress_line(verified: usize, rejected: usize, loops: usize, salvages: usize) -> String {
    let mut parts = vec![format!("{verified} 个承诺已验证")];
    if rejected > 0 {
        parts.push(format!("{rejected} 个声明被拒"));
    }
    if loops > 0 {
        parts.push(format!("{loops} 次打转"));
    }
    if salvages > 0 {
        parts.push(format!("{salvages} 个会话异常结束"));
    }
    format!("进展：{}", parts.join("，"))
}

/// token 数的短写：12345 → 1.2 万，1234567 → 123.5 万。整数运算，避免浮点差异。
fn tokens(n: u64) -> String {
    if n < 10_000 {
        return n.to_string();
    }
    let tenths = (n + 500) / 1000; // 以千为单位四舍五入
    format!("{}.{} 万", tenths / 10, tenths % 10)
}

/// 百万分之一美元四舍五入到美分。只在显示前调用一次，累加一律用百万分之一美元。
fn cents(micros: u64) -> u64 {
    (micros + 5_000) / 10_000
}

fn dollars(cents: u64) -> String {
    format!("${}.{:02}", cents / 100, cents % 100)
}

fn usage_text(x: &Usage) -> String {
    format!(
        "输入 {}、输出 {}、缓存读 {}、缓存写 {} token",
        tokens(x.input_tokens),
        tokens(x.output_tokens),
        tokens(x.cache_read_tokens),
        tokens(x.cache_write_tokens)
    )
}

fn spend_line(sp: &Spend) -> String {
    if sp.sessions == 0 {
        return "花费：没有会话".to_string();
    }
    let mut s = format!("花费：{} 个会话", sp.sessions);
    let Some(x) = &sp.usage else {
        if sp.manual_sessions == sp.sessions {
            s.push_str("（外部宿主接入，用量由宿主统计）");
        } else {
            s.push_str("；token 和美元成本拿不到，账本里没有用量记录");
        }
        return s;
    };
    // 只汇总有记录的会话；拿不到的单独计数并说出来，不估算。
    match sp.cost_cents {
        None => s.push_str("；美元成本拿不到"),
        Some(c) => {
            let _ = write!(s, "；{}", dollars(c));
            let no_cost = sp.with_usage - sp.with_cost;
            if no_cost > 0 {
                let _ = write!(s, "（另有 {no_cost} 个会话只有 token，美元成本拿不到）");
            }
        }
    }
    let _ = write!(s, "；{}", usage_text(x));
    let missing = sp.sessions - sp.with_usage;
    if missing > 0 {
        let _ = write!(s, "；{missing} 个会话拿不到用量，没算进去");
    }
    s
}

/// 相对窗口终点的“多久前”，保证确定性。
fn before(at: Timestamp, until: Timestamp) -> String {
    let secs = ((until - at) / 1000).max(0);
    match secs {
        0..=59 => "不到 1 分钟".to_string(),
        60..=3599 => format!("{} 分钟", secs / 60),
        3600..=86399 => format!("{} 小时", secs / 3600),
        _ => format!("{} 天", secs / 86400),
    }
}

fn short(sha: &str) -> &str {
    sha.get(..10).unwrap_or(sha)
}

// ------------------------------------------------------------------ 渲染

/// 每个列表最多显示的条数，保证一份周简报在一屏半以内；多出的给一句话。
const LIST_CAP: usize = 10;

/// 带记号的一行：记号上色，ID 按同列表最宽的补齐。
fn marked(st: &Style, m: Mark, id: &str, idw: usize, title: &str, right: &str) -> String {
    let plain = format!("{} {}", m.symbol(), crate::style::pad(id, idw));
    let row = st.row(0, &plain, title, right);
    row.replacen(m.symbol(), &st.mark(m), 1)
}

fn more(h: &mut String, st: &Style, total: usize, cmd: &str) {
    if total > LIST_CAP {
        let _ = writeln!(
            h,
            "{}",
            st.dim(&format!("另有 {} 项未显示 · {cmd}", total - LIST_CAP))
        );
    }
}

/// 人看的简报。顶部是品牌头、时间窗和三行结论，其余按待拍板、完成项、被拒、打转与抢救、花费明细排。
pub fn render(r: &Report, st: &Style) -> String {
    let mut h = String::new();
    let window = format!("{} 至 {}", r.window.since_iso, r.window.until_iso);
    if r.events_in_window == 0 && r.pending.is_empty() && r.approved.is_empty() {
        let _ = writeln!(h, "{window} 之间账本里没有事件，也没有等你拍板的事。");
        return h;
    }
    let header = st
        .row(0, "cadre", "简报", &window)
        .replacen("cadre", &st.brand("cadre"), 1);
    let _ = writeln!(h, "{header}");
    let _ = writeln!(h, "{}", st.rule());
    let _ = writeln!(h, "{}", r.headline.progress);
    let _ = writeln!(h, "{}", r.headline.spend);
    if r.pending.is_empty() {
        let _ = writeln!(h, "{}", r.headline.asks);
    } else {
        let _ = writeln!(h, "{}", st.attention(&r.headline.asks));
    }

    let until = r.window.until;
    let json_cmd = format!(
        "cadre report --since {} --until {} --json",
        r.window.since_iso, r.window.until_iso
    );
    let max_w = st.width;
    if !r.pending.is_empty() {
        let _ = writeln!(h, "\n{}\n", st.section("待拍板"));
        let idw = crate::style::max_width(r.pending.iter().map(|p| p.effect.as_str()));
        for p in r.pending.iter().take(LIST_CAP) {
            let right = format!("{} · 等了 {}", p.scope, before(p.asked_at, until));
            let _ = writeln!(
                h,
                "{}",
                marked(st, Mark::Attention, &p.effect, idw, &p.question, &right)
            );
            for line in [
                format!("选项：{}", p.options.join(" / ")),
                format!("推荐：{}", p.recommendation),
                format!("选错的代价：{}", p.cost_if_wrong),
            ] {
                let _ = writeln!(h, "  {}", st.dim(&crate::style::truncate(&line, max_w - 2)));
            }
        }
        more(&mut h, st, r.pending.len(), &json_cmd);
    }

    if !r.approved.is_empty() {
        let _ = writeln!(h, "\n{}\n", st.section("已批准待执行"));
        let idw = crate::style::max_width(r.approved.iter().map(|a| a.effect.as_str()));
        for a in r.approved.iter().take(LIST_CAP) {
            let what = format!("{}（{}）", a.kind, a.target.as_deref().unwrap_or("无目标"));
            let right = format!("{} · 批准于 {}前", a.scope, before(a.approved_at, until));
            let _ = writeln!(
                h,
                "{}",
                marked(st, Mark::Active, &a.effect, idw, &what, &right)
            );
        }
        more(&mut h, st, r.approved.len(), &json_cmd);
    }

    if !r.verified.is_empty() {
        let _ = writeln!(h, "\n{}\n", st.section("完成项与凭证"));
        let idw = crate::style::max_width(r.verified.iter().map(|v| v.commitment.as_str()));
        for v in r.verified.iter().take(LIST_CAP) {
            let mut right = vec![v.claim.clone()];
            if !v.sha.is_empty() {
                right.push(short(&v.sha).to_string());
            }
            if !v.receipts.is_empty() {
                right.push(v.receipts.join("、"));
            }
            let _ = writeln!(
                h,
                "{}",
                marked(
                    st,
                    Mark::Verified,
                    &v.commitment,
                    idw,
                    &v.title,
                    &right.join(" · ")
                )
            );
        }
        more(&mut h, st, r.verified.len(), &json_cmd);
    }

    if !r.rejected.is_empty() {
        let _ = writeln!(h, "\n{}\n", st.section("被拒的声明"));
        let idw = crate::style::max_width(r.rejected.iter().map(|x| x.commitment.as_str()));
        for x in r.rejected.iter().take(LIST_CAP) {
            let mut right = vec![x.claim.clone()];
            if !x.sha.is_empty() {
                right.push(short(&x.sha).to_string());
            }
            let _ = writeln!(
                h,
                "{}",
                marked(
                    st,
                    Mark::Failed,
                    &x.commitment,
                    idw,
                    &x.title,
                    &right.join(" · ")
                )
            );
            if let Some(f) = x.failures.first() {
                let extra = if x.failures.len() > 1 {
                    format!("（另有 {} 项）", x.failures.len() - 1)
                } else {
                    String::new()
                };
                let first = f.lines().next().unwrap_or("");
                let room = max_w.saturating_sub(2 + crate::style::width(&extra) + 6);
                let line = format!("未过：{}{extra}", crate::style::truncate(first, room));
                let _ = writeln!(h, "  {}", st.dim(&line));
            }
        }
        more(&mut h, st, r.rejected.len(), &json_cmd);
    }

    if !r.loops.is_empty() || !r.salvages.is_empty() {
        let _ = writeln!(h, "\n{}\n", st.section("打转与抢救"));
        let idw = crate::style::max_width(
            r.loops
                .iter()
                .map(|l| l.scope.as_str())
                .chain(r.salvages.iter().map(|x| x.session.as_str())),
        );
        for l in r.loops.iter().take(LIST_CAP) {
            let title = format!("打转：同一个下一步连续 {} 次：{}", l.count, l.next_action);
            let _ = writeln!(
                h,
                "{}",
                marked(st, Mark::Attention, &l.scope, idw, &title, &l.session)
            );
        }
        more(&mut h, st, r.loops.len(), &json_cmd);
        for x in r.salvages.iter().take(LIST_CAP) {
            let title = format!("{}，现场交调度器抢救", x.reason);
            let _ = writeln!(
                h,
                "{}",
                marked(st, Mark::Failed, &x.session, idw, &title, &x.scope)
            );
        }
        more(&mut h, st, r.salvages.len(), &json_cmd);
    }

    if !r.unrouted.is_empty() {
        let _ = writeln!(h, "\n{}\n", st.section("未路由"));
        let idw = crate::style::max_width(r.unrouted.iter().map(|u| u.event_id.as_str()));
        for u in r.unrouted.iter().take(LIST_CAP) {
            let right = format!("{} · {}前", u.source, before(u.at, until));
            let title = format!("{}：{}", u.kind, u.reason);
            let _ = writeln!(
                h,
                "{}",
                marked(st, Mark::Attention, &u.event_id, idw, &title, &right)
            );
            let mut extra = Vec::new();
            if let Some(r) = &u.external_ref {
                extra.push(r.clone());
            }
            if !u.candidates.is_empty() {
                extra.push(format!("候选 {}", u.candidates.join("、")));
            }
            if !extra.is_empty() {
                let line = crate::style::truncate(&extra.join(" · "), max_w.saturating_sub(2));
                let _ = writeln!(h, "  {}", st.dim(&line));
            }
        }
        more(&mut h, st, r.unrouted.len(), &json_cmd);
    }

    // 一个会话都没有用量记录时，第二行已经说了拿不到，不再逐个列。
    if r.spend.with_usage > 0 {
        let _ = writeln!(h, "\n{}\n", st.section("花费明细"));
        let w = crate::style::max_width(r.spend.per_session.iter().map(|x| x.session.as_str()));
        for x in r.spend.per_session.iter().take(LIST_CAP) {
            let used = match (&x.usage, x.cost_cents) {
                (None, _) => "用量拿不到".to_string(),
                // 美元在前：窄终端截断时先丢 token 明细。
                (Some(u), None) => format!("美元成本拿不到；{}", usage_text(u)),
                (Some(u), Some(c)) => format!("{}；{}", dollars(c), usage_text(u)),
            };
            let right = [x.scope.as_str(), x.model.as_str()]
                .iter()
                .filter(|p| !p.is_empty())
                .copied()
                .collect::<Vec<_>>()
                .join(" · ");
            let _ = writeln!(
                h,
                "{}",
                st.row(0, &crate::style::pad(&x.session, w), &used, &right)
            );
        }
        more(&mut h, st, r.spend.per_session.len(), &json_cmd);
    }
    h
}

/// 简报末尾的下一步：先处理第一件待拍板，再给同一份数据的 JSON。
pub fn next_steps(r: &Report) -> Vec<String> {
    let mut next = Vec::new();
    if let Some(p) = r.pending.first() {
        next.push(format!("看待拍板的范围：cadre show {}", p.scope));
    }
    next.push(format!(
        "同一份数据的 JSON：cadre report --since {} --until {} --json",
        r.window.since_iso, r.window.until_iso
    ));
    next
}

// ------------------------------------------------------------------ 时间参数

/// 解析 `--since`：`7d`、`24h`、`30m`（相对 `until`），或 UTC 时间 `2026-12-10`、`2026-12-10T08:00:00Z`。
pub fn parse_since(raw: &str, until: Timestamp) -> Option<Timestamp> {
    let raw = raw.trim();
    if let Some(ms) = parse_iso(raw) {
        return Some(ms);
    }
    let unit = raw.chars().last()?;
    let num = &raw[..raw.len() - unit.len_utf8()];
    let n: i64 = num.parse().ok().filter(|n| *n >= 0)?;
    let unit_ms = match unit {
        'd' => 86_400_000,
        'h' => 3_600_000,
        'm' => 60_000,
        _ => return None,
    };
    Some(until - n.checked_mul(unit_ms)?)
}

/// 解析 UTC 时间：`YYYY-MM-DD` 或 `YYYY-MM-DDTHH:MM:SSZ`（`Z` 可省）。
pub fn parse_iso(raw: &str) -> Option<Timestamp> {
    let raw = raw.trim().trim_end_matches('Z');
    let (date, time) = raw.split_once('T').unwrap_or((raw, "00:00:00"));
    let d: Vec<i64> = date
        .split('-')
        .map(|x| x.parse().ok())
        .collect::<Option<_>>()?;
    let t: Vec<i64> = time
        .split(':')
        .map(|x| x.parse().ok())
        .collect::<Option<_>>()?;
    let [y, mo, da] = d[..] else { return None };
    let (hh, mm, ss) = match t[..] {
        [hh, mm] => (hh, mm, 0),
        [hh, mm, ss] => (hh, mm, ss),
        _ => return None,
    };
    if !(1..=12).contains(&mo) || !(1..=31).contains(&da) || hh > 23 || mm > 59 || ss > 59 {
        return None;
    }
    // Howard Hinnant 的 days_from_civil
    let y = if mo <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (mo + 9) % 12;
    let doy = (153 * mp + 2) / 5 + da - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some((days * 86_400 + hh * 3600 + mm * 60 + ss) * 1000)
}

#[cfg(test)]
mod tests {
    use super::*;
    use cadre_types::{Actor, Taint};
    use serde_json::json;

    fn iso(ms: Timestamp) -> String {
        format!("t{ms}")
    }

    fn ev(n: usize, stream: &str, kind: &str, at: Timestamp, payload: Value) -> Event {
        Event {
            id: format!("E{n:04}"),
            stream: stream.into(),
            seq: 1,
            kind: kind.into(),
            schema: 1,
            actor: Actor::Principal,
            epoch: None,
            causation: None,
            idempotency_key: None,
            taint: Taint::Trusted,
            payload,
            at,
            prev_hash: String::new(),
            hash: String::new(),
        }
    }

    fn ledger() -> Vec<Event> {
        let mut v = Vec::new();
        let mut push = |stream: &str, kind: &str, at, p| {
            let n = v.len();
            v.push(ev(n, stream, kind, at, p));
        };
        push(
            "C-1",
            kinds::COMMITMENT_OPENED,
            100,
            json!({"id":"C-1","title":"做完的"}),
        );
        push(
            "C-2",
            kinds::COMMITMENT_OPENED,
            100,
            json!({"id":"C-2","title":"被拒的"}),
        );
        push(
            "S-1",
            kinds::SESSION_STARTED,
            1_000,
            json!({"session":{"id":"S-1","scope":"C-1","model":"m1"}}),
        );
        push(
            "S-2",
            kinds::SESSION_STARTED,
            1_100,
            json!({"session":{"id":"S-2","scope":"C-2","model":"m2"}}),
        );
        push(
            "C-1",
            kinds::CLAIM_SUBMITTED,
            2_000,
            json!({"id":"L-1","commitment":"C-1","sha":"0123456789abcdef","receipts":["R-1","R-2"]}),
        );
        push(
            "C-1",
            kinds::GATE_EVALUATED,
            2_000,
            json!({"claim":"L-1","commitment":"C-1","gate":{"passed":true,"failures":[]}}),
        );
        push(
            "C-1",
            kinds::COMMITMENT_VERIFIED,
            2_000,
            json!({"id":"C-1","claim":"L-1"}),
        );
        push(
            "C-2",
            kinds::CLAIM_SUBMITTED,
            2_100,
            json!({"id":"L-2","commitment":"C-2","sha":"fedcba9876543210","receipts":[]}),
        );
        push(
            "C-2",
            kinds::GATE_EVALUATED,
            2_100,
            json!({"claim":"L-2","commitment":"C-2","gate":{"passed":false,"failures":["缺少凭证\n详情","第二项"]}}),
        );
        push(
            "C-2",
            kinds::LOOP_DETECTED,
            2_200,
            json!({"scope":"C-2","session":"S-2","count":3,"next_action":"补测试"}),
        );
        push(
            "S-2",
            kinds::SESSION_ENDED,
            2_300,
            json!({"id":"S-2","reason":"crashed"}),
        );
        push(
            "S-1",
            SESSION_USAGE,
            2_400,
            json!({"session":"S-1","input_tokens":12_345,"output_tokens":678,"cache_read_tokens":0,"cache_write_tokens":0,"cost_usd":1.234}),
        );
        push(
            "C-1",
            kinds::EFFECT_REQUESTED,
            2_500,
            json!({"id":"E-1","scope":"C-1","request":{"kind":"git.merge","plugin":"p","target":"change/1"},"gate":"ask","gate_source":"default-table"}),
        );
        push(
            "C-1",
            kinds::DECISION_ESCALATED,
            2_500,
            json!({"effect":"E-1","question":"是否执行副作用 git.merge（change/1）？"}),
        );
        push(
            "C-1",
            kinds::EFFECT_REQUESTED,
            2_600,
            json!({"id":"E-2","scope":"C-1","request":{"kind":"change.open","plugin":"p"},"gate":"ask","gate_source":"default-table"}),
        );
        push("C-1", kinds::EFFECT_EXECUTED, 2_700, json!({"id":"E-2"}));
        v
    }

    #[test]
    fn projects_every_section() {
        let r = build(
            &ledger(),
            Window {
                since: 0,
                until: 10_000,
            },
            iso,
        );
        assert_eq!(r.verified.len(), 1);
        assert_eq!(r.verified[0].receipts, vec!["R-1", "R-2"]);
        assert_eq!(r.verified[0].title, "做完的");
        assert_eq!(r.rejected[0].failures.len(), 2);
        assert_eq!(r.loops[0].count, 3);
        assert_eq!(r.salvages[0].scope, "C-2");
        assert_eq!(r.pending.len(), 1, "E-2 已执行，不算待拍板");
        assert!(r.pending[0].recommendation.contains("已过闸门"));
        assert_eq!(r.spend.sessions, 2);
        assert_eq!(r.spend.with_usage, 1);
        assert_eq!(r.spend.cost_cents, Some(123));
        assert_eq!(r.headline.asks, "要你做：1 件事等你拍板");
        assert_eq!(
            r.headline.spend,
            "花费：2 个会话；$1.23；输入 1.2 万、输出 678、缓存读 0、缓存写 0 token；1 个会话拿不到用量，没算进去"
        );
    }

    #[test]
    fn rechecked_auto_effect_is_pending() {
        // 审计 003 H1：自动放行的申请执行前重新核验转成 ask，简报里要列为待拍板；转成 deny 的不列。
        let mut v = ledger();
        for (n, (id, gate)) in [("E-3", "ask"), ("E-4", "deny")].into_iter().enumerate() {
            v.push(ev(
                100 + n,
                "C-1",
                kinds::EFFECT_REQUESTED,
                3_000,
                json!({"id":id,"scope":"C-1","request":{"kind":"change.comment","plugin":"p","target":"change/7"},"gate":"act","gate_source":"default-table"}),
            ));
            v.push(ev(
                110 + n,
                "C-1",
                kinds::EFFECT_RECHECKED,
                3_100,
                json!({"id":id,"gate":gate,"gate_source":"ownership-unknown"}),
            ));
        }
        let r = build(
            &v,
            Window {
                since: 0,
                until: 10_000,
            },
            iso,
        );
        let ids: Vec<&str> = r.pending.iter().map(|p| p.effect.as_str()).collect();
        assert_eq!(ids, vec!["E-1", "E-3"]);
        assert!(r.pending[1].recommendation.contains("核对目标"));
    }

    #[test]
    fn window_bounds_and_pending_survives_since() {
        // 起点在所有事件之后：只剩还挂着的待拍板。
        let r = build(
            &ledger(),
            Window {
                since: 5_000,
                until: 10_000,
            },
            iso,
        );
        assert_eq!(r.events_in_window, 0);
        assert!(r.verified.is_empty());
        assert_eq!(r.pending.len(), 1);
        // 终点在执行之前：E-2 仍待拍板。
        let r = build(
            &ledger(),
            Window {
                since: 0,
                until: 2_650,
            },
            iso,
        );
        assert_eq!(r.pending.len(), 2);
    }

    /// C-25：多条用量按会话累加；只有 token 的会话和完全拿不到的会话都单独计数，不估算。
    #[test]
    fn spend_sums_ledger_usage_and_names_what_is_missing() {
        let mut l = ledger();
        let n = l.len();
        l.push(ev(
            n,
            "S-3",
            kinds::SESSION_STARTED,
            1_200,
            json!({"session":{"id":"S-3","scope":"C-1","model":"m3"}}),
        ));
        // S-1 第二条用量（例如续跑），S-3 的运行器给不出美元成本。
        l.push(ev(
            n + 1,
            "S-1",
            SESSION_USAGE,
            2_800,
            json!({"session":"S-1","input_tokens":5,"output_tokens":2,"cost_usd":0.5}),
        ));
        l.push(ev(
            n + 2,
            "S-3",
            SESSION_USAGE,
            2_900,
            json!({"session":"S-3","input_tokens":100,"output_tokens":10,"cache_read_tokens":7,"cache_write_tokens":3}),
        ));
        let r = build(
            &l,
            Window {
                since: 0,
                until: 10_000,
            },
            iso,
        );
        assert_eq!(r.spend.sessions, 3);
        assert_eq!(r.spend.with_usage, 2);
        assert_eq!(r.spend.with_cost, 1);
        assert_eq!(r.spend.cost_cents, Some(173));
        let u = r.spend.usage.clone().unwrap();
        assert_eq!(
            (
                u.input_tokens,
                u.output_tokens,
                u.cache_read_tokens,
                u.cache_write_tokens
            ),
            (12_450, 690, 7, 3)
        );
        assert_eq!(
            r.headline.spend,
            "花费：3 个会话；$1.73（另有 1 个会话只有 token，美元成本拿不到）；输入 1.2 万、输出 690、缓存读 7、缓存写 3 token；1 个会话拿不到用量，没算进去"
        );
        let out = render(&r, &Style::plain(80));
        assert!(out.contains("用量拿不到"), "{out}");
        assert!(out.contains("美元成本拿不到"), "{out}");
    }

    /// 审计 003 M3：批准、拒绝各一条后，待拍板只剩没答复的；批准未执行的单独列出，执行完的不出现。
    #[test]
    fn unrouted_events_in_window_are_listed() {
        // 审计 005 E3：未路由记录在简报里逐条列出，窗口外的不列。
        let mut l = ledger();
        for (n, at) in [("old", 50), ("gh-event:1", 3_000)] {
            let i = l.len();
            l.push(ev(
                i,
                "plugin:github",
                kinds::EXTERNAL_UNROUTED,
                at,
                json!({"source":"github","event_id":n,"type":"review.submitted","stage":"route",
                       "reason":"旧开单链接命中多个承诺，归属有冲突，不认","candidates":["C-1","C-2"],
                       "external_ref":"https://example.invalid/r/1"}),
            ));
        }
        let r = build(
            &l,
            Window {
                since: 100,
                until: 10_000,
            },
            iso,
        );
        assert_eq!(r.unrouted.len(), 1);
        assert_eq!(r.unrouted[0].event_id, "gh-event:1");
        assert_eq!(r.unrouted[0].candidates, vec!["C-1", "C-2"]);
        let out = render(&r, &Style::plain(120));
        assert!(out.contains("未路由 ─"), "{out}");
        assert!(out.contains("gh-event:1"), "{out}");
        assert!(out.contains("候选 C-1、C-2"), "{out}");
        assert!(!out.contains("old"), "{out}");
    }

    #[test]
    fn answered_effects_leave_pending_and_approved_is_listed_separately() {
        let mut l = ledger();
        let mut push = |kind: &str, at, p| {
            let n = l.len();
            l.push(ev(n, "C-1", kind, at, p));
        };
        for (id, at) in [("E-3", 3_000), ("E-4", 3_100), ("E-5", 3_200)] {
            push(
                kinds::EFFECT_REQUESTED,
                at,
                json!({"id":id,"scope":"C-1","request":{"kind":"git.merge","plugin":"p","target":format!("change/{id}")},"gate":"ask","gate_source":"default-table"}),
            );
        }
        push(
            kinds::EFFECT_APPROVED,
            3_500,
            json!({"id":"E-3","note":null}),
        );
        push(
            kinds::EFFECT_REJECTED,
            3_600,
            json!({"id":"E-4","note":"不合"}),
        );
        push(
            kinds::EFFECT_APPROVED,
            3_700,
            json!({"id":"E-5","note":null}),
        );
        push(kinds::EFFECT_EXECUTED, 3_800, json!({"id":"E-5"}));
        let w = Window {
            since: 0,
            until: 10_000,
        };
        let r = build(&l, w, iso);
        let pending: Vec<&str> = r.pending.iter().map(|p| p.effect.as_str()).collect();
        assert_eq!(pending, vec!["E-1"], "拒绝的移除，批准的不再请示");
        let approved: Vec<&str> = r.approved.iter().map(|a| a.effect.as_str()).collect();
        assert_eq!(approved, vec!["E-3"], "执行完的 E-5 不再出现");
        assert_eq!(r.approved[0].approved_at, 3_500);
        assert_eq!(r.headline.asks, "要你做：1 件事等你拍板");
        let out = render(&r, &Style::plain(80));
        assert!(out.contains("已批准待执行 ─"), "{out}");
        assert!(out.contains("● E-3"), "{out}");
        assert!(!out.contains("E-4"), "{out}");
        assert!(out.find("待拍板 ─") < out.find("已批准待执行 ─"), "{out}");

        // 终点在批准之前：E-3、E-4 都还在待拍板。
        let r = build(
            &l,
            Window {
                since: 0,
                until: 3_550,
            },
            iso,
        );
        let pending: Vec<&str> = r.pending.iter().map(|p| p.effect.as_str()).collect();
        assert_eq!(pending, vec!["E-1", "E-4", "E-5"]);
        assert_eq!(r.approved.len(), 1);

        // 窗口里没有事件、只剩已批准待执行：不能只说一句"没有事件"。
        let mut only = l.clone();
        only.retain(|e| e.payload["id"] != "E-1");
        let r = build(
            &only,
            Window {
                since: 9_000,
                until: 10_000,
            },
            iso,
        );
        assert!(r.pending.is_empty());
        assert_eq!(r.headline.asks, "要你做：没有");
        let out = render(&r, &Style::plain(80));
        assert!(out.contains("● E-3"), "{out}");
    }

    /// 审计 003 L2：金额先按百万分之一美元累加，显示时才取整到分。
    #[test]
    fn cost_sums_before_rounding() {
        let mut l: Vec<Event> = Vec::new();
        for (n, at) in [(0, 1_000), (1, 1_100)] {
            l.push(ev(
                n,
                "S-1",
                SESSION_USAGE,
                at,
                json!({"session":"S-1","input_tokens":1,"output_tokens":1,"cost_usd":0.004}),
            ));
        }
        let r = build(
            &l,
            Window {
                since: 0,
                until: 10_000,
            },
            iso,
        );
        assert_eq!(r.spend.cost_micros, Some(8_000));
        assert_eq!(r.spend.cost_cents, Some(1));
        assert_eq!(r.spend.per_session[0].cost_cents, Some(1));
        assert!(
            r.headline.spend.starts_with("花费：1 个会话；$0.01；"),
            "{}",
            r.headline.spend
        );

        // 跨会话同样先累加再取整：两个会话各 $0.004，每个显示 $0.00，合计 $0.01。
        l[1].payload["session"] = json!("S-2");
        let r = build(
            &l,
            Window {
                since: 0,
                until: 10_000,
            },
            iso,
        );
        assert_eq!(r.spend.cost_cents, Some(1));
        assert!(
            r.headline.spend.starts_with("花费：2 个会话；$0.01；"),
            "{}",
            r.headline.spend
        );
        assert_eq!(cents(4_999), 0);
        assert_eq!(cents(5_000), 1);
    }

    #[test]
    fn no_usage_says_unavailable_not_zero() {
        let mut l = ledger();
        l.retain(|e| e.kind != SESSION_USAGE);
        let r = build(
            &l,
            Window {
                since: 0,
                until: 10_000,
            },
            iso,
        );
        assert_eq!(r.spend.usage, None);
        assert_eq!(r.spend.cost_cents, None);
        assert!(r.headline.spend.contains("拿不到"));
        let out = render(&r, &Style::plain(80));
        assert!(out.contains("token 和美元成本拿不到"));
        assert!(!out.contains("花费明细 ─"), "都拿不到时不逐个列：{out}");
    }

    #[test]
    fn empty_window_is_one_sentence() {
        let r = build(
            &[],
            Window {
                since: 0,
                until: 10,
            },
            iso,
        );
        let out = render(&r, &Style::plain(80));
        assert_eq!(out.lines().count(), 1, "{out}");
    }

    #[test]
    fn render_is_deterministic_and_top_three_lines_answer() {
        let w = Window {
            since: 0,
            until: 10_000,
        };
        let a = render(&build(&ledger(), w, iso), &Style::plain(80));
        let b = render(&build(&ledger(), w, iso), &Style::plain(80));
        assert_eq!(a, b);
        let lines: Vec<&str> = a.lines().collect();
        assert!(lines[0].starts_with("cadre"), "{a}");
        assert!(lines[1].starts_with("───"), "{a}");
        assert!(lines[2].starts_with("进展："), "{a}");
        assert!(lines[3].starts_with("花费："), "{a}");
        assert!(lines[4].starts_with("! 要你做："), "{a}");
        let order = [
            "待拍板 ─",
            "完成项与凭证 ─",
            "被拒的声明 ─",
            "打转与抢救 ─",
            "花费明细 ─",
        ];
        let pos: Vec<usize> = order.iter().map(|s| a.find(s).expect(s)).collect();
        assert!(pos.windows(2).all(|p| p[0] < p[1]), "{a}");
    }

    #[test]
    fn time_parsing() {
        assert_eq!(parse_iso("1970-01-02"), Some(86_400_000));
        assert_eq!(parse_iso("2026-12-17T08:00:00Z"), Some(1_797_494_400_000));
        assert_eq!(parse_since("7d", 7 * 86_400_000), Some(0));
        assert_eq!(parse_since("2h", 7_200_000), Some(0));
        assert_eq!(parse_since("x", 0), None);
        assert_eq!(parse_since("昨天", 0), None);
        assert_eq!(parse_since("", 0), None);
        assert_eq!(parse_iso("2026-13-01"), None);
        assert_eq!(tokens(12_345), "1.2 万");
        assert_eq!(tokens(9_999), "9999");
    }
}
