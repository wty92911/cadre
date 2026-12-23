//! `cadre done <slice>` / `cadre done --main`：执行验收命令、计算代码树指纹、写证据与交接骨架。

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
            "工作区存在未提交的业务代码改动，不能生成完成证据（请先 git commit）：\n  {}",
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
        touched_verify_paths: touched_verify,
        out_of_scope,
    };

    let ev_rel = plan.slice_evidence_rel(&slice.id);
    let ev_full = repo.join(&ev_rel);
    if let Some(parent) = ev_full.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&ev_full, serde_json::to_string_pretty(&ev)? + "\n")?;

    let doc_rel = plan.slice_doc_rel(&slice.id);
    let doc_full = repo.join(&doc_rel);
    let should_write_doc = !doc_full.exists()
        || args.summary.is_some()
        || args.unverified.is_some()
        || args.for_lead.is_some();
    if should_write_doc {
        let mut doc = String::new();
        let _ = writeln!(doc, "# 切片交接：{} / {}", plan.slug, slice.id);
        let _ = writeln!(doc);
        let _ = writeln!(doc, "## 结果");
        let _ = writeln!(
            doc,
            "\n{}\n",
            args.summary
                .as_deref()
                .unwrap_or("（请用 1～3 句话说明实际交付的结果与验证覆盖）")
        );
        let _ = writeln!(doc, "## 未验证的部分");
        let _ = writeln!(doc, "\n{}\n", args.unverified.as_deref().unwrap_or("无。"));
        let _ = writeln!(doc, "## 需要 Lead 处理");
        let _ = writeln!(doc, "\n{}\n", args.for_lead.as_deref().unwrap_or("无。"));
        std::fs::write(&doc_full, doc)?;
    }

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
