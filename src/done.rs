//! `cadre done <slice>` / `--main` / `--review`：执行验收、计算代码树指纹、记录复核与无损更新交接文档。

use std::fmt::Write as _;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Instant;

use anyhow::{Context, Result, bail};
use serde::Serialize;

use crate::git;
use crate::model::{CADRE_DIR, Config, Evidence, is_ignored_path, norm_path, path_matches};
use crate::plan::{resolve_slug, resolve_work_and_slice};
use crate::style::{Style, now_unix};

#[derive(Debug, Clone)]
pub struct DoneArgs {
    pub slice: Option<String>,
    pub work: Option<String>,
    pub main_check: bool,
    pub reviewer: Option<String>,
    pub summary: Option<String>,
    pub unverified: Option<String>,
    pub for_lead: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DoneResult {
    pub evidence: Evidence,
    pub evidence_path: String,
    pub slice_doc_path: Option<String>,
}

pub fn run_done(repo: &Path, args: DoneArgs, json: bool) -> Result<(i32, DoneResult)> {
    let cfg = Config::load(repo)?;
    if args.main_check && args.reviewer.is_some() {
        bail!("`--main` 与 `--review` 不能同时使用");
    }

    // 校验业务工作区干净（允许 .cadre/ 下有未提交文件）
    let dirty = git::dirty_files(repo)?;
    let dirty_code: Vec<String> = dirty
        .into_iter()
        .filter(|f| {
            let n = norm_path(f);
            n != CADRE_DIR && !n.starts_with(&format!("{CADRE_DIR}/"))
        })
        .collect();
    if !dirty_code.is_empty() {
        bail!(
            "工作区存在未提交的业务代码改动，不能生成或复核证据（请先 git commit）：\n  {}",
            dirty_code.join("\n  ")
        );
    }

    let head = git::head_sha(repo)?;
    let tree_hash = git::code_tree_hash(repo, "HEAD")?;

    if args.main_check {
        let slug = resolve_slug(repo, args.work.as_deref())?;
        let plan = crate::model::Plan::load(repo, &slug, &cfg)?;
        let verify_cmd = plan.default_verify.clone();
        let (code, dur_ms) = exec_shell(repo, &verify_cmd, json)?;
        let ev = Evidence {
            slice: "_main".into(),
            work: plan.slug.clone(),
            commit: head,
            code_tree_hash: tree_hash,
            command: verify_cmd,
            exit_code: code,
            passed: code == 0,
            duration_ms: dur_ms,
            trust: "local".into(),
            recorded_at: now_unix(),
            reviewer: None,
            review_note: None,
            touched_verify_paths: Vec::new(),
            out_of_scope: Vec::new(),
        };
        let rel = plan.main_evidence_rel();
        let full = repo.join(&rel);
        if let Some(parent) = full.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&full, serde_json::to_string_pretty(&ev)? + "\n")?;
        let exit = if ev.passed { 0 } else { 2 };
        return Ok((
            exit,
            DoneResult {
                evidence: ev,
                evidence_path: rel,
                slice_doc_path: None,
            },
        ));
    }

    let slice_id = args
        .slice
        .as_deref()
        .context("请指定切片名：`cadre done <切片>`，或在主干整体验收时用 `cadre done --main`")?;
    let (plan, _) = resolve_work_and_slice(repo, args.work.as_deref(), slice_id)?;
    let slice = plan
        .slice(slice_id)
        .with_context(|| format!("计划 `{}` 中不存在切片 `{slice_id}`", plan.slug))?;

    let ev_rel = plan.slice_evidence_rel(&slice.id);
    let ev_full = repo.join(&ev_rel);

    // 独立只读复核记录模式：不重跑命令，但强制要求已有通过证据且代码树指纹与当前 HEAD 一致
    if let Some(reviewer) = args.reviewer {
        let reviewer = reviewer.trim().to_string();
        if reviewer.is_empty() {
            bail!("`--review` 必须提供复核者标识（如模型名或评审人）");
        }
        let note = args
            .summary
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .context("使用 `--review` 时必须用 `--summary \"<复核结论>\"` 写明结论")?
            .to_string();
        let raw = std::fs::read_to_string(&ev_full).with_context(|| {
            format!(
                "找不到验收证据 {}；请先在切片分支运行 `cadre done {}` 通过验收",
                ev_rel, slice.id
            )
        })?;
        let mut ev: Evidence = serde_json::from_str(&raw)
            .with_context(|| format!("解析 {} 失败", ev_full.display()))?;
        if !ev.passed {
            bail!(
                "切片 `{}` 最近一次验收未通过（退出码 {}），不能标记为已复核",
                slice.id,
                ev.exit_code
            );
        }
        if ev.code_tree_hash != tree_hash {
            bail!(
                "当前代码树已偏离验收证据（证据 {} != 当前 {}）；请先重跑 `cadre done {}` 再复核",
                &ev.code_tree_hash[..ev.code_tree_hash.len().min(12)],
                &tree_hash[..tree_hash.len().min(12)],
                slice.id
            );
        }
        ev.trust = "review".into();
        ev.reviewer = Some(reviewer);
        ev.review_note = Some(note);
        ev.recorded_at = now_unix();
        std::fs::write(&ev_full, serde_json::to_string_pretty(&ev)? + "\n")?;
        return Ok((
            0,
            DoneResult {
                evidence: ev,
                evidence_path: ev_rel,
                slice_doc_path: None,
            },
        ));
    }

    let verify_cmd = plan.verify_for(slice);

    // 对比相对基线的改动文件，记录越界与敏感验收路径修改
    let changed = if git::resolve_ref(repo, &plan.base).is_some() {
        git::changed_files_since_base(repo, &plan.base, "HEAD").unwrap_or_default()
    } else {
        Vec::new()
    };
    let mut out_of_scope = Vec::new();
    let mut touched_verify = Vec::new();
    for f in &changed {
        if is_ignored_path(f, &cfg) {
            continue;
        }
        if !slice.writes.iter().any(|w| path_matches(f, w)) {
            out_of_scope.push(f.clone());
        }
        if cfg.verify_paths.iter().any(|vp| path_matches(f, vp)) {
            touched_verify.push(f.clone());
        }
    }

    let (code, dur_ms) = exec_shell(repo, &verify_cmd, json)?;
    let ev = Evidence {
        slice: slice.id.clone(),
        work: plan.slug.clone(),
        commit: head,
        code_tree_hash: tree_hash,
        command: verify_cmd,
        exit_code: code,
        passed: code == 0,
        duration_ms: dur_ms,
        trust: "local".into(),
        recorded_at: now_unix(),
        reviewer: None,
        review_note: None,
        touched_verify_paths: touched_verify,
        out_of_scope,
    };

    if let Some(parent) = ev_full.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&ev_full, serde_json::to_string_pretty(&ev)? + "\n")?;

    let doc_rel = plan.slice_doc_rel(&slice.id);
    let doc_full = repo.join(&doc_rel);
    upsert_slice_doc(
        &doc_full,
        &plan.slug,
        &slice.id,
        args.summary.as_deref(),
        args.unverified.as_deref(),
        args.for_lead.as_deref(),
    )?;

    let exit = if ev.passed { 0 } else { 2 };
    Ok((
        exit,
        DoneResult {
            evidence: ev,
            evidence_path: ev_rel,
            slice_doc_path: Some(doc_rel),
        },
    ))
}

/// 无损更新切片交接文档：文件不存在时生成骨架；已存在时只替换本次显式传入的 `## ...` 段落，
/// 完整保留手写的「试过但不通的路」「下一步」以及其他未传入段落。
fn upsert_slice_doc(
    path: &Path,
    slug: &str,
    slice_id: &str,
    summary: Option<&str>,
    unverified: Option<&str>,
    for_lead: Option<&str>,
) -> Result<()> {
    if !path.exists() {
        let mut doc = String::new();
        let _ = writeln!(doc, "# 切片交接：{slug} / {slice_id}\n");
        let _ = writeln!(
            doc,
            "## 结果\n\n{}\n",
            summary.unwrap_or("（请用 1～3 句话说明实际交付的结果与验证覆盖）")
        );
        let _ = writeln!(doc, "## 未验证的部分\n\n{}\n", unverified.unwrap_or("无。"));
        let _ = writeln!(doc, "## 需要 Lead 处理\n\n{}\n", for_lead.unwrap_or("无。"));
        std::fs::write(path, doc)?;
        return Ok(());
    }
    if summary.is_none() && unverified.is_none() && for_lead.is_none() {
        return Ok(());
    }
    let mut text = std::fs::read_to_string(path)?;
    if let Some(v) = summary {
        text = replace_md_section(&text, "结果", v);
    }
    if let Some(v) = unverified {
        text = replace_md_section(&text, "未验证的部分", v);
    }
    if let Some(v) = for_lead {
        text = replace_md_section(&text, "需要 Lead 处理", v);
    }
    std::fs::write(path, text)?;
    Ok(())
}

/// 替换 Markdown 文档中指定 `## <heading>` 的正文，保留其他所有段落原样不变；若不存在则追加到末尾。
fn replace_md_section(doc: &str, heading: &str, new_body: &str) -> String {
    let target = format!("## {heading}");
    let lines: Vec<&str> = doc.lines().collect();
    let mut start = None;
    for (i, line) in lines.iter().enumerate() {
        if line.trim() == target {
            start = Some(i);
            break;
        }
    }
    let Some(s_idx) = start else {
        let mut out = doc.trim_end().to_string();
        let _ = write!(out, "\n\n{target}\n\n{}\n", new_body.trim());
        return out;
    };
    let mut end = lines.len();
    for (i, line) in lines.iter().enumerate().skip(s_idx + 1) {
        if line.starts_with("## ") || line.starts_with("# ") {
            end = i;
            break;
        }
    }
    let mut out = String::new();
    for line in &lines[..=s_idx] {
        out.push_str(line);
        out.push('\n');
    }
    out.push('\n');
    out.push_str(new_body.trim());
    out.push('\n');
    if end < lines.len() {
        out.push('\n');
        for line in &lines[end..] {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

fn exec_shell(repo: &Path, cmd_str: &str, json: bool) -> Result<(i32, u64)> {
    let start = Instant::now();
    let mut cmd = if cfg!(windows) {
        let mut c = Command::new("cmd");
        c.args(["/C", cmd_str]);
        c
    } else {
        let mut c = Command::new("sh");
        c.args(["-c", cmd_str]);
        c
    };
    cmd.current_dir(repo).stdin(Stdio::null());
    if json {
        cmd.stdout(Stdio::null());
    }
    let status = cmd
        .status()
        .with_context(|| format!("执行验收命令失败：`{cmd_str}`"))?;
    let code = status.code().unwrap_or(-1);
    let dur = start.elapsed().as_millis() as u64;
    Ok((code, dur))
}

pub fn render_done(res: &DoneResult, st: &Style) -> String {
    let ev = &res.evidence;
    let short_sha = &ev.commit[..ev.commit.len().min(10)];
    let short_tree = &ev.code_tree_hash[..ev.code_tree_hash.len().min(12)];
    let secs = (ev.duration_ms as f64) / 1000.0;
    let mut h = String::new();
    if ev.trust == "review" {
        let rev = ev.reviewer.as_deref().unwrap_or("reviewer");
        let _ = writeln!(
            h,
            "{} {} 独立复核已记录（{}）  {}",
            st.green("✓"),
            st.bold(&ev.slice),
            rev,
            st.dim(&format!("sha {short_sha} · tree {short_tree}"))
        );
        if let Some(note) = &ev.review_note {
            let _ = writeln!(h, "  {}", st.dim(note));
        }
        let _ = writeln!(
            h,
            "{} git add {} && git commit -m \"cadre: 复核通过 {}\"",
            st.dim("→"),
            res.evidence_path,
            ev.slice
        );
        return h;
    }

    if ev.passed {
        let _ = writeln!(
            h,
            "{} {} 验收通过  {}",
            st.green("✓"),
            st.bold(&ev.slice),
            st.dim(&format!(
                "sha {short_sha} · tree {short_tree} · {secs:.1}s · 凭证 {}",
                res.evidence_path
            ))
        );
    } else {
        let _ = writeln!(
            h,
            "{} {} 验收未通过（退出码 {}）  {}",
            st.red("✕"),
            st.bold(&ev.slice),
            ev.exit_code,
            st.dim(&format!(
                "sha {short_sha} · {secs:.1}s · 已记入 {}",
                res.evidence_path
            ))
        );
    }
    if !ev.out_of_scope.is_empty() {
        let _ = writeln!(
            h,
            "{} 检测到越界修改（不在 writes 范围内）：{}",
            st.amber("!"),
            ev.out_of_scope.join("、")
        );
    }
    if !ev.touched_verify_paths.is_empty() {
        let _ = writeln!(
            h,
            "{} 修改了测试或验收相关路径（请复核）：{}",
            st.amber("!"),
            ev.touched_verify_paths.join("、")
        );
    }
    if let Some(doc) = &res.slice_doc_path {
        let _ = writeln!(
            h,
            "{} git add {} {} && git commit -m \"cadre: 完成 {}\"",
            st.dim("→"),
            res.evidence_path,
            doc,
            ev.slice
        );
    } else {
        let _ = writeln!(
            h,
            "{} git add {} && git commit -m \"cadre: 主干整体验收通过\"",
            st.dim("→"),
            res.evidence_path
        );
    }
    h
}
