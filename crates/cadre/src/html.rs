//! 零服务器自包含单文件 HTML 视图（`cadre status --html/--open`、`cadre report --html/--open`）。
//!
//! 与终端输出、`--json` 共用同一份账本投影数据（docs/design/09-design-language.md 原则 6）：
//! 不调用外部 CDN，离线秒开，支持 `prefers-color-scheme` 深浅主题和手动切换，提供命令一键复制。

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;

use crate::output::{CliError, CliResult};
use crate::report::Report;

/// 内嵌极简矢量 Logo（与 docs/assets/logo.svg 一致）。
const LOGO_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="28" height="28" viewBox="0 0 96 96" aria-hidden="true"><rect width="96" height="96" rx="21" fill="#3D5A80"/><g fill="#FFFFFF"><path d="M78 18H42A24 24 0 0 0 18 42V54A24 24 0 0 0 42 78H78L66 66H42A12 12 0 0 1 30 54V42A12 12 0 0 1 42 30H66Z"/><path d="M42 39H78V45H42ZM42 51H66V57H42Z"/></g></svg>"##;

const CSS: &str = r##"
:root {
  --bg: #f8fafc;
  --surface: #ffffff;
  --surface-alt: #f1f5f9;
  --border: #e2e8f0;
  --border-strong: #cbd5e1;
  --text: #0f172a;
  --muted: #475569;
  --dim: #64748b;
  --indigo: #3d5a80;
  --indigo-soft: #eef3f8;
  --green: #2e7d5b;
  --green-soft: #ecfdf5;
  --amber: #b87314;
  --amber-soft: #fffbeb;
  --amber-border: #fde68a;
  --red: #b83b3b;
  --red-soft: #fef2f2;
  --red-border: #fecaca;
  --mono: ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace;
  --sans: -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, "PingFang SC", "Hiragino Sans GB", sans-serif;
}
@media (prefers-color-scheme: dark) {
  :root:not([data-theme="light"]) {
    --bg: #0b1120;
    --surface: #111827;
    --surface-alt: #1e293b;
    --border: #1f2937;
    --border-strong: #334155;
    --text: #f8fafc;
    --muted: #cbd5e1;
    --dim: #94a3b8;
    --indigo: #7fa3c9;
    --indigo-soft: #172536;
    --green: #34d399;
    --green-soft: #06281e;
    --amber: #f59e0b;
    --amber-soft: #2b1d07;
    --amber-border: #78350f;
    --red: #f87171;
    --red-soft: #2d1115;
    --red-border: #7f1d1d;
  }
}
:root[data-theme="dark"] {
  --bg: #0b1120;
  --surface: #111827;
  --surface-alt: #1e293b;
  --border: #1f2937;
  --border-strong: #334155;
  --text: #f8fafc;
  --muted: #cbd5e1;
  --dim: #94a3b8;
  --indigo: #7fa3c9;
  --indigo-soft: #172536;
  --green: #34d399;
  --green-soft: #06281e;
  --amber: #f59e0b;
  --amber-soft: #2b1d07;
  --amber-border: #78350f;
  --red: #f87171;
  --red-soft: #2d1115;
  --red-border: #7f1d1d;
}
* { box-sizing: border-box; }
body {
  margin: 0;
  background: var(--bg);
  color: var(--text);
  font-family: var(--sans);
  font-size: 14px;
  line-height: 1.55;
}
.wrap { max-width: 1020px; margin: 0 auto; padding: 28px 20px 56px; }
header {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 16px;
  padding-bottom: 18px;
  border-bottom: 1px solid var(--border);
  margin-bottom: 22px;
}
.brand { display: flex; align-items: center; gap: 12px; }
.brand h1 { margin: 0; font-size: 18px; font-weight: 700; letter-spacing: -0.01em; }
.brand .sub { font-size: 12.5px; color: var(--dim); font-family: var(--mono); }
.toolbar { display: flex; align-items: center; gap: 8px; }
.btn {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  padding: 5px 10px;
  border-radius: 7px;
  border: 1px solid var(--border-strong);
  background: var(--surface);
  color: var(--text);
  font-size: 12px;
  font-family: var(--sans);
  cursor: pointer;
}
.btn:hover { border-color: var(--indigo); color: var(--indigo); }
.btn-mono { font-family: var(--mono); }
.kpis {
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(190px, 1fr));
  gap: 12px;
  margin-bottom: 24px;
}
.kpi {
  background: var(--surface);
  border: 1px solid var(--border);
  border-radius: 10px;
  padding: 14px 16px;
}
.kpi.warn { border-color: var(--amber-border); background: var(--amber-soft); }
.kpi .label { font-size: 12px; color: var(--dim); margin-bottom: 4px; }
.kpi .val { font-size: 22px; font-weight: 700; font-variant-numeric: tabular-nums; }
.kpi .hint { font-size: 12px; color: var(--muted); margin-top: 4px; }
.section { margin-top: 26px; }
.section-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  margin-bottom: 12px;
}
.section-head h2 {
  margin: 0;
  font-size: 14px;
  font-weight: 700;
  color: var(--muted);
  letter-spacing: 0.02em;
}
.filters { display: flex; gap: 6px; flex-wrap: wrap; }
.chip {
  padding: 3px 10px;
  border-radius: 999px;
  border: 1px solid var(--border);
  background: var(--surface);
  color: var(--muted);
  font-size: 12px;
  cursor: pointer;
}
.chip.active { background: var(--indigo); border-color: var(--indigo); color: #fff; }
.card {
  background: var(--surface);
  border: 1px solid var(--border);
  border-radius: 10px;
  margin-bottom: 14px;
  overflow: hidden;
}
.card.warn { border-color: var(--amber-border); }
.card-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  padding: 13px 16px;
  background: var(--surface-alt);
  border-bottom: 1px solid var(--border);
}
.card-title { display: flex; align-items: center; gap: 10px; min-width: 0; }
.card-title strong { font-size: 15px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.id {
  font-family: var(--mono);
  font-size: 12px;
  font-weight: 600;
  color: var(--indigo);
  background: var(--indigo-soft);
  padding: 2px 7px;
  border-radius: 5px;
  flex-shrink: 0;
}
.badge {
  display: inline-flex;
  align-items: center;
  gap: 4px;
  font-size: 12px;
  font-weight: 600;
  padding: 2px 8px;
  border-radius: 999px;
  flex-shrink: 0;
}
.badge.verified { color: var(--green); background: var(--green-soft); }
.badge.active { color: var(--indigo); background: var(--indigo-soft); }
.badge.open { color: var(--dim); background: var(--surface-alt); }
.badge.failed { color: var(--red); background: var(--red-soft); }
.badge.warn { color: var(--amber); background: var(--amber-soft); }
.progress-wrap { display: flex; align-items: center; gap: 10px; flex-shrink: 0; }
.bar {
  width: 96px;
  height: 7px;
  background: var(--border);
  border-radius: 999px;
  overflow: hidden;
}
.bar > span { display: block; height: 100%; background: var(--green); border-radius: 999px; }
.bar.indigo > span { background: var(--indigo); }
.rows { list-style: none; margin: 0; padding: 0; }
.row {
  display: flex;
  align-items: flex-start;
  justify-content: space-between;
  gap: 14px;
  padding: 12px 16px;
  border-top: 1px solid var(--border);
}
.row:first-child { border-top: none; }
.row-main { min-width: 0; flex: 1; }
.row-top { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; }
.row-title { font-weight: 500; }
.row-meta { font-size: 12px; color: var(--dim); margin-top: 4px; font-family: var(--mono); }
.row-next { font-size: 12.5px; color: var(--muted); margin-top: 5px; }
.row-actions { display: flex; gap: 6px; flex-shrink: 0; align-items: center; }
.kv { display: grid; grid-template-columns: 84px 1fr; gap: 4px 10px; margin-top: 8px; font-size: 13px; }
.kv dt { color: var(--dim); }
.kv dd { margin: 0; color: var(--text); }
.spend-bar-row {
  display: grid;
  grid-template-columns: 76px 1fr 140px;
  gap: 12px;
  align-items: center;
  padding: 10px 16px;
  border-top: 1px solid var(--border);
}
.spend-bar-row:first-child { border-top: none; }
.spend-track { height: 8px; background: var(--surface-alt); border-radius: 999px; overflow: hidden; }
.spend-track > span { display: block; height: 100%; background: var(--indigo); border-radius: 999px; }
.empty {
  padding: 28px;
  text-align: center;
  color: var(--dim);
  background: var(--surface);
  border: 1px dashed var(--border-strong);
  border-radius: 10px;
}
.toast {
  position: fixed;
  right: 20px;
  bottom: 20px;
  background: var(--text);
  color: var(--bg);
  padding: 8px 14px;
  border-radius: 8px;
  font-size: 12.5px;
  opacity: 0;
  pointer-events: none;
  transition: opacity 0.18s ease;
}
.toast.show { opacity: 0.94; }
@media (max-width: 640px) {
  .row { flex-direction: column; }
  .spend-bar-row { grid-template-columns: 64px 1fr; }
}
"##;

const JS: &str = r##"
function copyCmd(btn) {
  const cmd = btn.getAttribute("data-cmd") || "";
  if (!cmd) return;
  if (navigator.clipboard && navigator.clipboard.writeText) {
    navigator.clipboard.writeText(cmd).then(() => showToast("已复制：" + cmd)).catch(() => fallbackCopy(cmd));
  } else {
    fallbackCopy(cmd);
  }
}
function fallbackCopy(cmd) {
  const ta = document.createElement("textarea");
  ta.value = cmd;
  ta.style.position = "fixed";
  ta.style.opacity = "0";
  document.body.appendChild(ta);
  ta.select();
  try { document.execCommand("copy"); showToast("已复制：" + cmd); } catch (_) {}
  document.body.removeChild(ta);
}
let toastTimer;
function showToast(msg) {
  const el = document.getElementById("toast");
  if (!el) return;
  el.textContent = msg;
  el.classList.add("show");
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => el.classList.remove("show"), 1800);
}
function toggleTheme() {
  const root = document.documentElement;
  const cur = root.getAttribute("data-theme");
  const dark = cur ? cur === "dark" : window.matchMedia("(prefers-color-scheme: dark)").matches;
  root.setAttribute("data-theme", dark ? "light" : "dark");
}
function filterStatus(kind, btn) {
  document.querySelectorAll(".chip").forEach(c => c.classList.remove("active"));
  if (btn) btn.classList.add("active");
  document.querySelectorAll(".row[data-status]").forEach(r => {
    const st = r.getAttribute("data-status");
    const show = kind === "all" || st === kind || (kind === "active" && st === "claimed");
    r.style.display = show ? "" : "none";
  });
}
"##;

fn esc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

fn copy_button(label: &str, cmd: &str) -> String {
    format!(
        r#"<button type="button" class="btn btn-mono" data-cmd="{}" onclick="copyCmd(this)">{}</button>"#,
        esc(cmd),
        esc(label)
    )
}

fn shell(title: &str, subtitle: &str, body: &str) -> String {
    format!(
        r##"<!doctype html>
<html lang="zh-CN">
<head>
<meta charset="utf-8" />
<meta name="viewport" content="width=device-width, initial-scale=1" />
<title>{title}</title>
<style>{CSS}</style>
</head>
<body>
<div class="wrap">
  <header>
    <div class="brand">
      {LOGO_SVG}
      <div>
        <h1>{title}</h1>
        <div class="sub">{subtitle}</div>
      </div>
    </div>
    <div class="toolbar">
      <button type="button" class="btn" onclick="toggleTheme()">切换主题</button>
    </div>
  </header>
  {body}
</div>
<div id="toast" class="toast" role="status" aria-live="polite"></div>
<script>{JS}</script>
</body>
</html>
"##,
        title = esc(title),
        subtitle = esc(subtitle),
    )
}

fn status_badge(status: &str) -> (&'static str, &'static str) {
    match status {
        "verified" => ("verified", "✓ 已验证"),
        "active" => ("active", "● 进行中"),
        "claimed" => ("active", "● 待验收"),
        "abandoned" => ("failed", "✕ 已放弃"),
        _ => ("open", "○ 待开始"),
    }
}

fn str_of(v: &Value) -> &str {
    v.as_str().unwrap_or("")
}

/// 从 `status` 投影数据生成自包含单文件 HTML。
pub fn render_status(data: &Value, all: bool, db_label: &str) -> String {
    let goals = data["goals"].as_array().cloned().unwrap_or_default();
    let shown: Vec<&Value> = goals
        .iter()
        .filter(|g| all || g["goal"]["status"].as_str() != Some("closed"))
        .collect();
    let hidden = goals.len() - shown.len();

    let mut total_c = 0usize;
    let mut verified_c = 0usize;
    let mut active_c = 0usize;
    let mut open_c = 0usize;
    for g in &shown {
        for c in g["commitments"].as_array().into_iter().flatten() {
            total_c += 1;
            match c["commitment"]["status"].as_str().unwrap_or("") {
                "verified" => verified_c += 1,
                "active" | "claimed" => active_c += 1,
                "open" => open_c += 1,
                _ => {}
            }
        }
    }
    let sessions = data["sessions"].as_array().map(Vec::len).unwrap_or(0);
    let awaiting = data["awaiting"].as_array().cloned().unwrap_or_default();
    let unrouted_count = data["unrouted"]["count"].as_u64().unwrap_or(0);
    let pct = (verified_c * 100).checked_div(total_c).unwrap_or(0);

    let mut body = String::new();
    // KPI 区
    let warn_class = if !awaiting.is_empty() || unrouted_count > 0 {
        "kpi warn"
    } else {
        "kpi"
    };
    let _ = write!(
        body,
        r#"<div class="kpis">
  <div class="kpi">
    <div class="label">活跃目标</div>
    <div class="val">{goals_n}</div>
    <div class="hint">{hidden_hint}</div>
  </div>
  <div class="kpi">
    <div class="label">承诺完成度</div>
    <div class="val">{verified_c} / {total_c}</div>
    <div class="hint">进行中 {active_c} · 待开始 {open_c} · 完成率 {pct}%</div>
  </div>
  <div class="kpi">
    <div class="label">运行中会话</div>
    <div class="val">{sessions}</div>
    <div class="hint">按租约实时投影</div>
  </div>
  <div class="{warn_class}">
    <div class="label">需要你处理</div>
    <div class="val">{asks}</div>
    <div class="hint">待拍板 {aw} · 未路由 {unrouted_count}</div>
  </div>
</div>"#,
        goals_n = shown.len(),
        hidden_hint = if hidden > 0 {
            format!("另有 {hidden} 个已关闭目标（--all 可见）")
        } else {
            "全部目标均已展开".to_string()
        },
        asks = awaiting.len() + usize::try_from(unrouted_count).unwrap_or(0),
        aw = awaiting.len(),
    );

    // 待拍板置顶
    if !awaiting.is_empty() {
        body.push_str(
            r#"<div class="section"><div class="section-head"><h2>! 等待审批</h2></div>"#,
        );
        for e in &awaiting {
            let id = str_of(&e["record"]["id"]);
            let scope = str_of(&e["record"]["scope"]);
            let kind = str_of(&e["record"]["request"]["kind"]);
            let target = e["record"]["request"]["target"]
                .as_str()
                .unwrap_or("无目标");
            let approve_cmd = format!("cadre approve {id}");
            let show_cmd = format!("cadre show {id}");
            let _ = write!(
                body,
                r#"<div class="card warn"><ul class="rows"><li class="row">
  <div class="row-main">
    <div class="row-top"><span class="badge warn">! 待拍板</span><span class="id">{id}</span><span class="row-title">{scope} 申请 {kind}</span></div>
    <div class="row-meta">目标：{target}</div>
  </div>
  <div class="row-actions">{btn_approve}{btn_show}</div>
</li></ul></div>"#,
                id = esc(id),
                scope = esc(scope),
                kind = esc(kind),
                target = esc(target),
                btn_approve = copy_button("复制批准命令", &approve_cmd),
                btn_show = copy_button("查看详情", &show_cmd),
            );
        }
        body.push_str("</div>");
    }

    // 目标与承诺列表
    body.push_str(
        r#"<div class="section">
  <div class="section-head">
    <h2>目标与承诺</h2>
    <div class="filters">
      <button type="button" class="chip active" onclick="filterStatus('all', this)">全部</button>
      <button type="button" class="chip" onclick="filterStatus('active', this)">进行中</button>
      <button type="button" class="chip" onclick="filterStatus('open', this)">待开始</button>
      <button type="button" class="chip" onclick="filterStatus('verified', this)">已验证</button>
    </div>
  </div>"#,
    );

    if shown.is_empty() {
        body.push_str(
            r#"<div class="empty">还没有目标。运行 <code>cadre goal new --title "..." --intent "..."</code> 新建目标。</div>"#,
        );
    }

    for g in &shown {
        let goal = &g["goal"];
        let gid = str_of(&goal["id"]);
        let gtitle = str_of(&goal["title"]);
        let gstatus = str_of(&goal["status"]);
        let proj_badge = goal["project"]
            .as_str()
            .and_then(|p| Path::new(p).file_name().and_then(|n| n.to_str()))
            .filter(|n| !n.is_empty())
            .map(|n| format!(r#"<span class="badge open">{}</span>"#, esc(n)))
            .unwrap_or_default();
        let cs = g["commitments"].as_array().cloned().unwrap_or_default();
        let done = cs
            .iter()
            .filter(|c| c["commitment"]["status"].as_str() == Some("verified"))
            .count();
        let gpct = (done * 100).checked_div(cs.len()).unwrap_or(0);

        let _ = write!(
            body,
            r#"<div class="card">
  <div class="card-head">
    <div class="card-title"><span class="id">{gid}</span><strong>{gtitle}</strong>{proj_badge}</div>
    <div class="progress-wrap">
      <div class="bar"><span style="width:{gpct}%"></span></div>
      <span class="sub">{done}/{total} · {gstatus}</span>
    </div>
  </div>
  <ul class="rows">"#,
            gid = esc(gid),
            gtitle = esc(gtitle),
            done = done,
            total = cs.len(),
            gstatus = esc(gstatus),
        );

        if cs.is_empty() {
            body.push_str(r#"<li class="row"><div class="row-main"><span class="row-meta">尚未拆分承诺</span></div></li>"#);
        }

        for c in &cs {
            let cm = &c["commitment"];
            let cid = str_of(&cm["id"]);
            let ctitle = str_of(&cm["title"]);
            let cstatus = str_of(&cm["status"]);
            let (badge_cls, badge_txt) = status_badge(cstatus);
            let branch = cm["branch"].as_str().unwrap_or("");
            let lease_meta = c["lease"].as_object().map(|l| {
                format!(
                    "{} · epoch {}",
                    str_of(&l["session"]),
                    l["epoch"].as_u64().unwrap_or(0)
                )
            });
            let mut meta_parts = Vec::new();
            if !branch.is_empty() {
                meta_parts.push(branch.to_string());
            }
            if let Some(lm) = lease_meta {
                meta_parts.push(lm);
            }
            let next_html = c["latest_checkpoint"]["next_action"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(|n| format!(r#"<div class="row-next">下一步：{}</div>"#, esc(n)))
                .unwrap_or_default();
            let show_cmd = format!("cadre show {cid}");

            let _ = write!(
                body,
                r#"<li class="row" data-status="{st}">
  <div class="row-main">
    <div class="row-top"><span class="badge {badge_cls}">{badge_txt}</span><span class="id">{cid}</span><span class="row-title">{ctitle}</span></div>
    {meta_html}{next_html}
  </div>
  <div class="row-actions">{btn}</div>
</li>"#,
                st = esc(cstatus),
                cid = esc(cid),
                ctitle = esc(ctitle),
                meta_html = if meta_parts.is_empty() {
                    String::new()
                } else {
                    format!(
                        r#"<div class="row-meta">{}</div>"#,
                        esc(&meta_parts.join(" · "))
                    )
                },
                btn = copy_button(&show_cmd, &show_cmd),
            );
        }

        body.push_str("</ul></div>");
    }
    body.push_str("</div>");

    shell("cadre status", db_label, &body)
}

fn fmt_dollars(cents: u64) -> String {
    format!("${}.{:02}", cents / 100, cents % 100)
}

/// 从 `Report` 投影数据生成自包含单文件 HTML。
pub fn render_report(r: &Report) -> String {
    let window = format!("{} → {}", r.window.since_iso, r.window.until_iso);
    let mut body = String::new();

    if r.events_in_window == 0 && r.pending.is_empty() && r.approved.is_empty() {
        let _ = write!(
            body,
            r#"<div class="empty">{} 之间账本里没有事件，也没有等你拍板的事。</div>"#,
            esc(&window)
        );
        return shell("cadre report", &window, &body);
    }

    let cost_val = match r.spend.cost_cents {
        Some(c) => fmt_dollars(c),
        None if r.spend.sessions > 0 && r.spend.manual_sessions == r.spend.sessions => {
            "由宿主统计".to_string()
        }
        None => "拿不到".to_string(),
    };
    let warn_cls = if r.pending.is_empty() && r.unrouted.is_empty() {
        "kpi"
    } else {
        "kpi warn"
    };

    let _ = write!(
        body,
        r#"<div class="kpis">
  <div class="kpi">
    <div class="label">已验证交付</div>
    <div class="val">{v}</div>
    <div class="hint">被拒声明 {rej} · 打转 {lp} · 抢救 {sv}</div>
  </div>
  <div class="kpi">
    <div class="label">时间窗花费</div>
    <div class="val">{cost_val}</div>
    <div class="hint">{sess} 个会话（{wu} 个有用量记录）</div>
  </div>
  <div class="{warn_cls}">
    <div class="label">待你拍板</div>
    <div class="val">{pend}</div>
    <div class="hint">已批准待执行 {appr} · 未路由 {unr}</div>
  </div>
</div>"#,
        v = r.verified.len(),
        rej = r.rejected.len(),
        lp = r.loops.len(),
        sv = r.salvages.len(),
        cost_val = esc(&cost_val),
        sess = r.spend.sessions,
        wu = r.spend.with_usage,
        pend = r.pending.len(),
        appr = r.approved.len(),
        unr = r.unrouted.len(),
    );

    if !r.pending.is_empty() {
        body.push_str(r#"<div class="section"><div class="section-head"><h2>! 待拍板</h2></div>"#);
        for p in &r.pending {
            let approve_cmd = format!("cadre approve {}", p.effect);
            let reject_cmd = format!("cadre reject {} --reason \"\"", p.effect);
            let _ = write!(
                body,
                r#"<div class="card warn"><ul class="rows"><li class="row">
  <div class="row-main">
    <div class="row-top"><span class="badge warn">! 待拍板</span><span class="id">{id}</span><span class="row-title">{q}</span></div>
    <dl class="kv">
      <dt>范围</dt><dd>{scope}</dd>
      <dt>选项</dt><dd>{opts}</dd>
      <dt>推荐</dt><dd>{rec}</dd>
      <dt>选错代价</dt><dd>{cost}</dd>
    </dl>
  </div>
  <div class="row-actions">{b1}{b2}</div>
</li></ul></div>"#,
                id = esc(&p.effect),
                q = esc(&p.question),
                scope = esc(&p.scope),
                opts = esc(&p.options.join(" / ")),
                rec = esc(&p.recommendation),
                cost = esc(&p.cost_if_wrong),
                b1 = copy_button("批准命令", &approve_cmd),
                b2 = copy_button("拒绝命令", &reject_cmd),
            );
        }
        body.push_str("</div>");
    }

    if !r.approved.is_empty() {
        body.push_str(r#"<div class="section"><div class="section-head"><h2>已批准待执行</h2></div><div class="card"><ul class="rows">"#);
        for a in &r.approved {
            let target = a.target.as_deref().unwrap_or("无目标");
            let _ = write!(
                body,
                r#"<li class="row"><div class="row-main"><div class="row-top"><span class="badge active">● 待执行</span><span class="id">{id}</span><span class="row-title">{kind}（{target}）</span></div><div class="row-meta">范围：{scope}</div></div></li>"#,
                id = esc(&a.effect),
                kind = esc(&a.kind),
                target = esc(target),
                scope = esc(&a.scope),
            );
        }
        body.push_str("</ul></div></div>");
    }

    if !r.verified.is_empty() {
        body.push_str(r#"<div class="section"><div class="section-head"><h2>完成项与凭证</h2></div><div class="card"><ul class="rows">"#);
        for v in &r.verified {
            let short_sha = v.sha.get(..10).unwrap_or(&v.sha);
            let show_cmd = format!("cadre show {}", v.commitment);
            let _ = write!(
                body,
                r#"<li class="row">
  <div class="row-main">
    <div class="row-top"><span class="badge verified">✓ 已验证</span><span class="id">{cid}</span><span class="row-title">{title}</span></div>
    <div class="row-meta">声明 {claim} · sha {sha} · 凭证 {rs}</div>
  </div>
  <div class="row-actions">{btn}</div>
</li>"#,
                cid = esc(&v.commitment),
                title = esc(&v.title),
                claim = esc(&v.claim),
                sha = esc(short_sha),
                rs = esc(&v.receipts.join("、")),
                btn = copy_button(&show_cmd, &show_cmd),
            );
        }
        body.push_str("</ul></div></div>");
    }

    if !r.rejected.is_empty() {
        body.push_str(r#"<div class="section"><div class="section-head"><h2>被拒的声明</h2></div><div class="card"><ul class="rows">"#);
        for x in &r.rejected {
            let short_sha = x.sha.get(..10).unwrap_or(&x.sha);
            let first = x
                .failures
                .first()
                .and_then(|f| f.lines().next())
                .unwrap_or("闸门未通过");
            let _ = write!(
                body,
                r#"<li class="row"><div class="row-main">
  <div class="row-top"><span class="badge failed">✕ 未过闸</span><span class="id">{cid}</span><span class="row-title">{title}</span></div>
  <div class="row-meta">声明 {claim} · sha {sha}</div>
  <div class="row-next">{first}</div>
</div></li>"#,
                cid = esc(&x.commitment),
                title = esc(&x.title),
                claim = esc(&x.claim),
                sha = esc(short_sha),
                first = esc(first),
            );
        }
        body.push_str("</ul></div></div>");
    }

    if r.spend.with_usage > 0 {
        body.push_str(r#"<div class="section"><div class="section-head"><h2>会话花费分布</h2></div><div class="card">"#);
        let max_weight: u64 = r
            .spend
            .per_session
            .iter()
            .map(session_weight)
            .max()
            .unwrap_or(1)
            .max(1);
        for x in &r.spend.per_session {
            let w = session_weight(x);
            let pct = (w * 100) / max_weight;
            let detail = match (&x.usage, x.cost_cents) {
                (None, _) => "用量拿不到".to_string(),
                (Some(u), None) => format!("入 {} / 出 {}", u.input_tokens, u.output_tokens),
                (Some(u), Some(c)) => format!(
                    "{} · 入 {} / 出 {}",
                    fmt_dollars(c),
                    u.input_tokens,
                    u.output_tokens
                ),
            };
            let _ = write!(
                body,
                r#"<div class="spend-bar-row">
  <span class="id">{sid}</span>
  <div>
    <div class="spend-track"><span style="width:{pct}%"></span></div>
    <div class="row-meta">{scope} · {model}</div>
  </div>
  <div class="row-meta" style="text-align:right">{detail}</div>
</div>"#,
                sid = esc(&x.session),
                scope = esc(&x.scope),
                model = esc(&x.model),
                detail = esc(&detail),
            );
        }
        body.push_str("</div></div>");
    }

    if !r.unrouted.is_empty() {
        body.push_str(r#"<div class="section"><div class="section-head"><h2>! 未路由外部事件</h2></div><div class="card warn"><ul class="rows">"#);
        for u in &r.unrouted {
            let _ = write!(
                body,
                r#"<li class="row"><div class="row-main">
  <div class="row-top"><span class="badge warn">! {src}</span><span class="id">{eid}</span><span class="row-title">{kind}：{reason}</span></div>
  {cand}
</div></li>"#,
                src = esc(&u.source),
                eid = esc(&u.event_id),
                kind = esc(&u.kind),
                reason = esc(&u.reason),
                cand = if u.candidates.is_empty() {
                    String::new()
                } else {
                    format!(
                        r#"<div class="row-meta">候选：{}</div>"#,
                        esc(&u.candidates.join("、"))
                    )
                },
            );
        }
        body.push_str("</ul></div></div>");
    }

    shell("cadre report", &window, &body)
}

fn session_weight(x: &crate::report::SessionSpend) -> u64 {
    if let Some(m) = x.cost_micros
        && m > 0
    {
        return m;
    }
    x.usage
        .as_ref()
        .map(|u| u.input_tokens + u.output_tokens)
        .unwrap_or(0)
}

/// 决定 HTML 写入路径：显式给路径就用它，否则写到账本旁的 `views/<name>.html`。
pub fn resolve_path(db: &Path, explicit: Option<PathBuf>, default_name: &str) -> PathBuf {
    explicit.unwrap_or_else(|| {
        db.parent()
            .unwrap_or_else(|| Path::new("."))
            .join("views")
            .join(default_name)
    })
}

/// 写入单文件 HTML（原子覆盖），按需在默认浏览器里打开。
pub fn write_and_maybe_open(path: &Path, html: &str, open_browser: bool) -> CliResult<PathBuf> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent).map_err(|e| {
            CliError::io(
                format!("创建输出目录 {} 失败：{e}", parent.display()),
                "检查目录权限或通过 --html 指定其他路径",
            )
        })?;
    }
    std::fs::write(path, html).map_err(|e| {
        CliError::io(
            format!("写入 HTML 文件 {} 失败：{e}", path.display()),
            "检查目标路径是否可写",
        )
    })?;
    let abs = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    if open_browser {
        open_in_browser(&abs)?;
    }
    Ok(abs)
}

fn open_in_browser(path: &Path) -> CliResult<()> {
    #[cfg(target_os = "macos")]
    let status = Command::new("open").arg(path).status();
    #[cfg(target_os = "windows")]
    let status = Command::new("cmd")
        .args(["/C", "start", ""])
        .arg(path)
        .status();
    #[cfg(all(unix, not(target_os = "macos")))]
    let status = Command::new("xdg-open").arg(path).status();

    match status {
        Ok(s) if s.success() => Ok(()),
        Ok(s) => Err(CliError::io(
            format!("拉起默认浏览器失败（退出码 {:?}）", s.code()),
            format!("请手动在浏览器里打开：{}", path.display()),
        )),
        Err(e) => Err(CliError::io(
            format!("无法调用系统浏览器打开文件：{e}"),
            format!("请手动在浏览器里打开：{}", path.display()),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn status_html_escapes_user_content_and_includes_copy_actions() {
        let data = json!({
            "goals": [{
                "goal": {"id": "G-1", "title": "<script>alert(1)</script>", "status": "open"},
                "lease": null,
                "commitments": [{
                    "commitment": {"id": "C-1", "title": "接口 & 回归", "status": "verified", "branch": "cadre/G-1/C-1"},
                    "lease": null,
                    "latest_checkpoint": null,
                }]
            }],
            "sessions": [],
            "awaiting": [{
                "record": {"id": "E-1", "scope": "C-1", "request": {"kind": "git.merge", "target": "pr/1"}}
            }],
            "unrouted": {"count": 0, "latest": null}
        });
        let html = render_status(&data, false, "/tmp/ledger.db");
        assert!(html.contains("&lt;script&gt;alert(1)&lt;/script&gt;"));
        assert!(!html.contains("<script>alert(1)</script>"));
        assert!(html.contains("cadre approve E-1"));
        assert!(html.contains("cadre show C-1"));
        assert!(html.contains("prefers-color-scheme: dark"));
    }
}
