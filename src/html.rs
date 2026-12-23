//! 零服务器单文件 HTML 雷达视图（`cadre status --html [文件|-] / --open`）。
//! 只包含 Team Lead 真正要看的三件事：越界/风险预警、切片依赖与写入边界图、各切片状态与一键复制命令。

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};

use crate::status::{SliceState, WorkStatus};

const LOGO_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="28" height="28" viewBox="0 0 96 96" aria-hidden="true"><rect width="96" height="96" rx="21" fill="#3D5A80"/><g fill="#FFFFFF"><path d="M78 18H42A24 24 0 0 0 18 42V54A24 24 0 0 0 42 78H78L66 66H42A12 12 0 0 1 30 54V42A12 12 0 0 1 42 30H66Z"/><path d="M42 39H78V45H42ZM42 51H66V57H42Z"/></g></svg>"##;

const CSS: &str = r##"
:root {
  --bg: #f8fafc; --surface: #ffffff; --alt: #f1f5f9;
  --border: #e2e8f0; --border-strong: #cbd5e1;
  --text: #0f172a; --muted: #475569; --dim: #64748b;
  --indigo: #3d5a80; --indigo-soft: #eef3f8;
  --green: #2e7d5b; --green-soft: #ecfdf5;
  --amber: #b87314; --amber-soft: #fffbeb; --amber-border: #fde68a;
  --red: #b83b3b; --red-soft: #fef2f2; --red-border: #fecaca;
  --mono: ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace;
  --sans: -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, "PingFang SC", "Hiragino Sans GB", sans-serif;
}
@media (prefers-color-scheme: dark) {
  :root:not([data-theme="light"]) {
    --bg: #0b1120; --surface: #111827; --alt: #1e293b;
    --border: #1f2937; --border-strong: #334155;
    --text: #f8fafc; --muted: #cbd5e1; --dim: #94a3b8;
    --indigo: #7fa3c9; --indigo-soft: #172536;
    --green: #34d399; --green-soft: #06281e;
    --amber: #f59e0b; --amber-soft: #2b1d07; --amber-border: #78350f;
    --red: #f87171; --red-soft: #2d1115; --red-border: #7f1d1d;
  }
}
:root[data-theme="dark"] {
  --bg: #0b1120; --surface: #111827; --alt: #1e293b;
  --border: #1f2937; --border-strong: #334155;
  --text: #f8fafc; --muted: #cbd5e1; --dim: #94a3b8;
  --indigo: #7fa3c9; --indigo-soft: #172536;
  --green: #34d399; --green-soft: #06281e;
  --amber: #f59e0b; --amber-soft: #2b1d07; --amber-border: #78350f;
  --red: #f87171; --red-soft: #2d1115; --red-border: #7f1d1d;
}
* { box-sizing: border-box; }
body { margin: 0; background: var(--bg); color: var(--text); font-family: var(--sans); font-size: 14px; line-height: 1.55; }
.wrap { max-width: 1020px; margin: 0 auto; padding: 26px 20px 56px; }
header { display: flex; justify-content: space-between; align-items: center; gap: 14px; padding-bottom: 16px; border-bottom: 1px solid var(--border); margin-bottom: 22px; }
.brand { display: flex; align-items: center; gap: 12px; }
.brand h1 { margin: 0; font-size: 18px; font-weight: 700; }
.sub { font-size: 12.5px; color: var(--dim); font-family: var(--mono); }
.btn { padding: 5px 10px; border-radius: 7px; border: 1px solid var(--border-strong); background: var(--surface); color: var(--text); font-size: 12px; cursor: pointer; font-family: var(--mono); }
.btn:hover { border-color: var(--indigo); color: var(--indigo); }
.work { margin-bottom: 30px; }
.work-head { display: flex; align-items: baseline; justify-content: space-between; gap: 12px; margin-bottom: 12px; }
.work-head h2 { margin: 0; font-size: 16px; }
.card { background: var(--surface); border: 1px solid var(--border); border-radius: 10px; margin-bottom: 14px; overflow: hidden; }
.card.warn { border-color: var(--amber-border); background: var(--amber-soft); }
.alert { padding: 11px 16px; border-top: 1px solid var(--amber-border); }
.alert:first-child { border-top: none; }
.alert strong { color: var(--amber); font-family: var(--mono); margin-right: 8px; }
.alert .hint { color: var(--muted); font-size: 12.5px; margin-top: 3px; }
.rows { list-style: none; margin: 0; padding: 0; }
.row { display: flex; justify-content: space-between; align-items: flex-start; gap: 14px; padding: 13px 16px; border-top: 1px solid var(--border); }
.row:first-child { border-top: none; }
.row-main { flex: 1; min-width: 0; }
.row-top { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; }
.id { font-family: var(--mono); font-size: 12px; font-weight: 700; color: var(--indigo); background: var(--indigo-soft); padding: 2px 7px; border-radius: 5px; }
.badge { font-size: 12px; font-weight: 600; padding: 2px 8px; border-radius: 999px; }
.badge.integrated { color: var(--green); background: var(--green-soft); }
.badge.ready { color: var(--indigo); background: var(--indigo-soft); }
.badge.active { color: var(--text); background: var(--alt); }
.badge.stale { color: var(--amber); background: var(--amber-soft); }
.badge.open { color: var(--dim); background: var(--alt); }
.badge.danger { color: var(--red); background: var(--red-soft); }
.meta { font-size: 12px; color: var(--dim); font-family: var(--mono); margin-top: 4px; }
.risk { font-size: 12.5px; color: var(--muted); margin-top: 4px; }
.graph-box { padding: 14px 16px; overflow-x: auto; background: var(--surface); border: 1px solid var(--border); border-radius: 10px; margin-bottom: 14px; }
.graph-title { font-size: 12px; color: var(--dim); margin-bottom: 8px; font-weight: 600; }
.toast { position: fixed; right: 20px; bottom: 20px; background: var(--text); color: var(--bg); padding: 8px 14px; border-radius: 8px; font-size: 12.5px; opacity: 0; pointer-events: none; transition: opacity 0.16s ease; }
.toast.show { opacity: 0.94; }
"##;

const JS: &str = r##"
function copyCmd(btn) {
  const cmd = btn.getAttribute("data-cmd") || "";
  if (!cmd) return;
  if (navigator.clipboard && navigator.clipboard.writeText) {
    navigator.clipboard.writeText(cmd).then(() => toast("已复制：" + cmd)).catch(() => fallback(cmd));
  } else { fallback(cmd); }
}
function fallback(cmd) {
  const ta = document.createElement("textarea");
  ta.value = cmd; ta.style.position = "fixed"; ta.style.opacity = "0";
  document.body.appendChild(ta); ta.select();
  try { document.execCommand("copy"); toast("已复制：" + cmd); } catch (_) {}
  document.body.removeChild(ta);
}
let timer;
function toast(msg) {
  const el = document.getElementById("toast");
  if (!el) return;
  el.textContent = msg; el.classList.add("show");
  clearTimeout(timer);
  timer = setTimeout(() => el.classList.remove("show"), 1600);
}
function toggleTheme() {
  const root = document.documentElement;
  const cur = root.getAttribute("data-theme");
  const dark = cur ? cur === "dark" : window.matchMedia("(prefers-color-scheme: dark)").matches;
  root.setAttribute("data-theme", dark ? "light" : "dark");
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

fn badge_class(st: SliceState) -> &'static str {
    match st {
        SliceState::Integrated => "integrated",
        SliceState::Ready => "ready",
        SliceState::Active => "active",
        SliceState::NeedsReverify => "stale",
        SliceState::NotStarted => "open",
    }
}

/// 生成切片依赖与写入边界内联 SVG 图（越界切片标红）。
fn render_graph_svg(w: &WorkStatus) -> String {
    let n = w.slices.len();
    if n == 0 {
        return String::new();
    }
    let card_w = 210usize;
    let card_h = 74usize;
    let gap_x = 34usize;
    let pad_x = 16usize;
    let pad_y = 20usize;
    let total_w = pad_x * 2 + n * card_w + n.saturating_sub(1) * gap_x;
    let total_h = pad_y * 2 + card_h + 26;

    let mut pos = std::collections::BTreeMap::new();
    for (i, s) in w.slices.iter().enumerate() {
        let x = pad_x + i * (card_w + gap_x);
        pos.insert(s.id.as_str(), (x, pad_y));
    }

    let mut svg = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {total_w} {total_h}" width="{total_w}" height="{total_h}" role="img" aria-label="切片依赖与写入范围图">
  <defs>
    <marker id="dep-arr" viewBox="0 0 10 10" refX="8" refY="5" markerWidth="6" markerHeight="6" orient="auto">
      <path d="M 0 1 L 10 5 L 0 9 z" fill="var(--indigo)"/>
    </marker>
  </defs>"##
    );

    // 依赖连线（走底部弧线避免穿卡片）
    for s in &w.slices {
        let Some(&(tx, ty)) = pos.get(s.id.as_str()) else {
            continue;
        };
        for dep in &s.needs {
            let Some(&(fx, fy)) = pos.get(dep.as_str()) else {
                continue;
            };
            let x1 = fx + card_w / 2;
            let y1 = fy + card_h;
            let x2 = tx + card_w / 2;
            let y2 = ty + card_h;
            let cy = fy + card_h + 22;
            let _ = write!(
                svg,
                r##"<path d="M {x1} {y1} Q {mx} {cy} {x2} {y2}" fill="none" stroke="var(--indigo)" stroke-width="1.5" marker-end="url(#dep-arr)"/>"##,
                mx = (x1 + x2) / 2
            );
        }
    }

    // 节点卡片
    for s in &w.slices {
        let (x, y) = pos[s.id.as_str()];
        let has_err = !s.out_of_scope.is_empty();
        let stroke = if has_err {
            "var(--red)"
        } else if s.state == SliceState::Integrated {
            "var(--green)"
        } else if s.state == SliceState::Ready {
            "var(--indigo)"
        } else {
            "var(--border-strong)"
        };
        let fill = if has_err {
            "var(--red-soft)"
        } else {
            "var(--alt)"
        };
        let writes = s.writes.join(", ");
        let writes_short: String = writes.chars().take(24).collect();
        let _ = write!(
            svg,
            r##"<g>
  <rect x="{x}" y="{y}" width="{card_w}" height="{card_h}" rx="8" fill="{fill}" stroke="{stroke}" stroke-width="1.6"/>
  <text x="{tx}" y="{ty1}" font-family="var(--mono)" font-size="12.5" font-weight="700" fill="var(--text)">{mark} {id}</text>
  <text x="{tx}" y="{ty2}" font-family="var(--mono)" font-size="11" fill="var(--dim)">{writes}</text>
  <text x="{tx}" y="{ty3}" font-family="var(--sans)" font-size="11.5" fill="var(--muted)">{st_label}</text>
</g>"##,
            tx = x + 12,
            ty1 = y + 23,
            ty2 = y + 43,
            ty3 = y + 61,
            mark = esc(s.state.mark()),
            id = esc(&s.id),
            writes = esc(&writes_short),
            st_label = esc(if has_err {
                "越界修改"
            } else {
                s.state.label()
            }),
        );
    }

    svg.push_str("</svg>");
    svg
}

pub fn render_status_html(works: &[WorkStatus]) -> String {
    let mut body = String::new();
    if works.is_empty() {
        body.push_str(
            r#"<div class="card"><div class="row"><div class="row-main">当前没有活跃计划。运行 <code>cadre plan --init &lt;名称&gt;</code> 新建计划。</div></div></div>"#,
        );
    }

    for w in works {
        let _ = write!(
            body,
            r#"<section class="work">
  <div class="work-head">
    <h2><span class="id">{slug}</span> {title}</h2>
    <span class="sub">{repo} · base {base}</span>
  </div>"#,
            slug = esc(&w.slug),
            title = esc(&w.title),
            repo = esc(&w.repo_name),
            base = esc(&w.base),
        );

        if !w.alerts.is_empty() {
            body.push_str(r#"<div class="card warn">"#);
            for a in &w.alerts {
                let hint = a
                    .hint
                    .as_deref()
                    .map(|h| format!(r#"<div class="hint">→ {}</div>"#, esc(h)))
                    .unwrap_or_default();
                let _ = write!(
                    body,
                    r#"<div class="alert"><strong>! {scope}</strong>{msg}{hint}</div>"#,
                    scope = esc(&a.scope),
                    msg = esc(&a.message),
                );
            }
            body.push_str("</div>");
        }

        let _ = write!(
            body,
            r#"<div class="graph-box"><div class="graph-title">切片依赖与写入边界</div>{}</div>"#,
            render_graph_svg(w)
        );

        body.push_str(r#"<div class="card"><ul class="rows">"#);
        for s in &w.slices {
            let brief_cmd = format!("cadre brief {} --work {}", s.id, w.slug);
            let review_cmd = format!("cadre brief {} --work {} --review", s.id, w.slug);
            let done_cmd = format!("cadre done {} --work {}", s.id, w.slug);
            let out_badge = if !s.out_of_scope.is_empty() {
                format!(
                    r#"<span class="badge danger">! 越界 {} 处</span>"#,
                    s.out_of_scope.len()
                )
            } else {
                String::new()
            };
            let review_btn = if s.awaiting_review {
                format!(
                    r#"<button type="button" class="btn" data-cmd="{}" onclick="copyCmd(this)">review</button>"#,
                    esc(&review_cmd)
                )
            } else {
                String::new()
            };
            let _ = write!(
                body,
                r#"<li class="row">
  <div class="row-main">
    <div class="row-top">
      <span class="badge {bcls}">{mark} {label}</span>
      <span class="id">{id}</span>
      <span class="badge open">{tier}</span>
      <strong>{title}</strong>
      {out_badge}
    </div>
    <div class="meta">分支：{branch} · 写入：{writes}{trust}</div>
    <div class="risk">核心风险：{risk}</div>
  </div>
  <div style="display:flex;gap:6px;flex-shrink:0">
    <button type="button" class="btn" data-cmd="{bcmd}" onclick="copyCmd(this)">brief</button>
    {review_btn}
    <button type="button" class="btn" data-cmd="{dcmd}" onclick="copyCmd(this)">done</button>
  </div>
</li>"#,
                bcls = badge_class(s.state),
                mark = esc(s.state.mark()),
                label = esc(s.state.label()),
                id = esc(&s.id),
                tier = esc(s.tier.as_str()),
                title = esc(&s.title),
                branch = esc(&s.branch),
                writes = esc(&s.writes.join("、")),
                trust = if s.trust_note.is_empty() {
                    String::new()
                } else {
                    format!(" · {}", s.trust_note)
                },
                risk = esc(&s.risk),
                bcmd = esc(&brief_cmd),
                dcmd = esc(&done_cmd),
            );
        }
        body.push_str("</ul></div></section>");
    }

    format!(
        r##"<!doctype html>
<html lang="zh-CN">
<head>
<meta charset="utf-8" />
<meta name="viewport" content="width=device-width, initial-scale=1" />
<title>cadre status</title>
<style>{CSS}</style>
</head>
<body>
<div class="wrap">
  <header>
    <div class="brand">
      {LOGO_SVG}
      <div>
        <h1>cadre status</h1>
        <div class="sub">Git 原生计划与现实对账视图</div>
      </div>
    </div>
    <button type="button" class="btn" onclick="toggleTheme()">切换主题</button>
  </header>
  {body}
</div>
<div id="toast" class="toast" role="status" aria-live="polite"></div>
<script>{JS}</script>
</body>
</html>
"##
    )
}

pub fn write_and_maybe_open(path: &Path, html: &str, open: bool) -> Result<PathBuf> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, html)
        .with_context(|| format!("写入 HTML 文件失败：{}", path.display()))?;
    let abs = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    if open {
        #[cfg(target_os = "macos")]
        let status = Command::new("open").arg(&abs).status();
        #[cfg(target_os = "windows")]
        let status = Command::new("cmd")
            .args(["/C", "start", ""])
            .arg(&abs)
            .status();
        #[cfg(all(unix, not(target_os = "macos")))]
        let status = Command::new("xdg-open").arg(&abs).status();
        match status {
            Ok(s) if s.success() => {}
            _ => bail!("无法拉起默认浏览器，请手动打开：{}", abs.display()),
        }
    }
    Ok(abs)
}
