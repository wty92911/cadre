//! `cadre status`：Team Lead 实时对账与派工指挥屏（零切分支，状态由 Git 与本机 worktree 实时推导）。

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::Path;

use anyhow::Result;
use serde::Serialize;

use crate::git;
use crate::model::{
    CADRE_DIR, Config, Evidence, ModelTier, Plan, is_ignored_path, list_work_slugs, norm_path,
    path_matches,
};
use crate::style::{Style, ago, now_unix, pad, width};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SliceState {
    NotStarted,
    Active,
    Ready,
    NeedsReverify,
    Integrated,
}

impl SliceState {
    pub fn label(self) -> &'static str {
        match self {
            SliceState::NotStarted => "未开始",
            SliceState::Active => "进行中",
            SliceState::Ready => "待集成",
            SliceState::NeedsReverify => "需重验",
            SliceState::Integrated => "已集成",
        }
    }

    pub fn mark(self) -> &'static str {
        match self {
            SliceState::NotStarted => "○",
            SliceState::Active => "●",
            SliceState::Ready => "◐",
            SliceState::NeedsReverify => "!",
            SliceState::Integrated => "✓",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Alert {
    pub scope: String,
    pub message: String,
    pub hint: Option<String>,
}

/// 当前可立即并发派出的切片（未开始 + 所有依赖已集成 + 分支与 worktree 均不存在）。
#[derive(Debug, Clone, Serialize)]
pub struct DispatchItem {
    pub slice: String,
    pub tier: ModelTier,
    pub review: bool,
    pub brief_cmd: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct SliceStatus {
    pub id: String,
    pub title: String,
    pub branch: String,
    pub tier: ModelTier,
    pub review: bool,
    pub writes: Vec<String>,
    pub needs: Vec<String>,
    pub risk: String,
    pub verify: String,
    pub state: SliceState,
    pub branch_exists: bool,
    pub worktree: Option<String>,
    pub commits_ahead: usize,
    pub dirty_code_files: Vec<String>,
    pub changed_files: Vec<String>,
    pub out_of_scope: Vec<String>,
    pub overlaps_with: Vec<(String, String)>,
    pub last_commit_at: Option<u64>,
    pub evidence: Option<Evidence>,
    pub trust_note: String,
    pub awaiting_review: bool,
    pub for_lead: Option<String>,
    pub remote_only: bool,
    pub stale_hint: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct WorkStatus {
    pub repo: String,
    pub repo_name: String,
    pub slug: String,
    pub title: String,
    pub base: String,
    pub slices: Vec<SliceStatus>,
    pub alerts: Vec<Alert>,
    pub dispatchable: Vec<DispatchItem>,
    pub unplanned_branches: Vec<String>,
    pub main_verified: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct MultiStatus {
    pub works: Vec<WorkStatus>,
}

pub fn inspect_repo(repo: &Path, explicit_slug: Option<&str>) -> Result<Vec<WorkStatus>> {
    let cfg = Config::load(repo)?;
    let slugs = match explicit_slug {
        Some(s) => vec![s.to_string()],
        None => list_work_slugs(repo)?,
    };
    let mut works = Vec::new();
    for slug in slugs {
        let plan = Plan::load(repo, &slug, &cfg)?;
        works.push(inspect_work(repo, &plan, &cfg)?);
    }
    Ok(works)
}

pub fn inspect_work(repo: &Path, plan: &Plan, cfg: &Config) -> Result<WorkStatus> {
    let worktrees = git::worktree_branches(repo);
    let now = now_unix();
    let repo_name = repo
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("repo")
        .to_string();

    let mut slices = Vec::new();
    let mut alerts = Vec::new();
    let mut planned_branches = BTreeSet::new();

    for spec in &plan.slices {
        let branch = plan.branch_for(spec);
        planned_branches.insert(branch.clone());
        let doc_rel = plan.slice_doc_rel(&spec.id);
        let ev_rel = plan.slice_evidence_rel(&spec.id);
        let wt_path = worktrees.get(&branch).cloned();

        // 1. 是否已在主干集成
        let integrated = git::resolve_ref(repo, &plan.base).is_some()
            && git::blob_exists(repo, &plan.base, &doc_rel);
        if integrated {
            let ev = read_evidence_from_git(repo, &plan.base, &ev_rel);
            let (trust_note, awaiting_review) = evidence_trust_note(ev.as_ref(), spec.review);
            slices.push(SliceStatus {
                id: spec.id.clone(),
                title: spec.title.clone(),
                branch,
                tier: spec.tier,
                review: spec.review,
                writes: spec.writes.clone(),
                needs: spec.needs.clone(),
                risk: spec.risk.clone(),
                verify: plan.verify_for(spec),
                state: SliceState::Integrated,
                branch_exists: false,
                worktree: wt_path.map(|p| p.display().to_string()),
                commits_ahead: 0,
                dirty_code_files: Vec::new(),
                changed_files: Vec::new(),
                out_of_scope: Vec::new(),
                overlaps_with: Vec::new(),
                last_commit_at: None,
                evidence: ev,
                trust_note,
                awaiting_review,
                for_lead: None,
                remote_only: false,
                stale_hint: None,
            });
            continue;
        }

        // 2. 查本地分支或 origin/<branch>
        let (active_ref, remote_only) = if git::resolve_ref(repo, &branch).is_some() {
            (Some(branch.clone()), false)
        } else {
            let remote_ref = format!("origin/{branch}");
            if git::resolve_ref(repo, &remote_ref).is_some() {
                (Some(remote_ref), true)
            } else {
                (None, false)
            }
        };

        let mut dirty_code_files = Vec::new();
        if let Some(wt) = &wt_path {
            for f in git::dirty_files(wt).unwrap_or_default() {
                let n = norm_path(&f);
                if n != CADRE_DIR && !n.starts_with(&format!("{CADRE_DIR}/")) {
                    dirty_code_files.push(n);
                }
            }
        }

        let Some(ref_name) = active_ref else {
            slices.push(SliceStatus {
                id: spec.id.clone(),
                title: spec.title.clone(),
                branch,
                tier: spec.tier,
                review: spec.review,
                writes: spec.writes.clone(),
                needs: spec.needs.clone(),
                risk: spec.risk.clone(),
                verify: plan.verify_for(spec),
                state: SliceState::NotStarted,
                branch_exists: false,
                worktree: wt_path.map(|p| p.display().to_string()),
                commits_ahead: 0,
                dirty_code_files,
                changed_files: Vec::new(),
                out_of_scope: Vec::new(),
                overlaps_with: Vec::new(),
                last_commit_at: None,
                evidence: None,
                trust_note: String::new(),
                awaiting_review: false,
                for_lead: None,
                remote_only: false,
                stale_hint: None,
            });
            continue;
        };

        let ahead = if git::resolve_ref(repo, &plan.base).is_some() {
            git::commits_ahead(repo, &plan.base, &ref_name)
        } else {
            0
        };
        let last_commit_at = git::commit_timestamp(repo, &ref_name);

        let mut changed_set: BTreeSet<String> = BTreeSet::new();
        if git::resolve_ref(repo, &plan.base).is_some() {
            for f in git::changed_files_since_base(repo, &plan.base, &ref_name).unwrap_or_default()
            {
                changed_set.insert(f);
            }
        }
        for f in &dirty_code_files {
            changed_set.insert(f.clone());
        }
        let changed_files: Vec<String> = changed_set
            .into_iter()
            .filter(|f| !is_ignored_path(f, cfg))
            .collect();

        // 越界与兄弟重叠检查
        let mut out_of_scope = Vec::new();
        let mut overlaps_with = Vec::new();
        for f in &changed_files {
            if !spec.writes.iter().any(|w| path_matches(f, w)) {
                out_of_scope.push(f.clone());
                for other in &plan.slices {
                    if other.id != spec.id && other.writes.iter().any(|w| path_matches(f, w)) {
                        overlaps_with.push((f.clone(), other.id.clone()));
                    }
                }
            }
        }

        // 读切片交接文档中的「需要 Lead 处理」
        let doc_text = wt_path
            .as_ref()
            .and_then(|wt| std::fs::read_to_string(wt.join(&doc_rel)).ok())
            .or_else(|| git::show_file(repo, &ref_name, &doc_rel));
        let for_lead = doc_text.as_deref().and_then(extract_for_lead);

        // 读证据（优先活跃 worktree 本地文件，再读分支 Git 对象）
        let ev = wt_path
            .as_ref()
            .and_then(|wt| std::fs::read_to_string(wt.join(&ev_rel)).ok())
            .and_then(|raw| serde_json::from_str::<Evidence>(&raw).ok())
            .or_else(|| read_evidence_from_git(repo, &ref_name, &ev_rel));

        let cur_tree = git::code_tree_hash(repo, &ref_name).ok();
        let has_work = ahead > 0 || !dirty_code_files.is_empty();

        let (state, stale_hint) = if !has_work && ev.is_none() {
            (SliceState::NotStarted, None)
        } else if let Some(ev_ref) = &ev {
            let tree_matches = cur_tree.as_deref() == Some(ev_ref.code_tree_hash.as_str());
            if !ev_ref.passed {
                (
                    SliceState::NeedsReverify,
                    Some(format!("最近验收退出码 {}", ev_ref.exit_code)),
                )
            } else if !tree_matches {
                (
                    SliceState::NeedsReverify,
                    Some("证据之后代码已变更，需重跑 `cadre done`".into()),
                )
            } else if !dirty_code_files.is_empty() {
                (
                    SliceState::NeedsReverify,
                    Some("工作区有未提交业务改动，提交后需重跑 `cadre done`".into()),
                )
            } else {
                (SliceState::Ready, None)
            }
        } else {
            let idle = last_commit_at.and_then(|ts| {
                let mins = now.saturating_sub(ts) / 60;
                (mins >= 120).then(|| format!("已 {mins} 分钟无新提交（需查看）"))
            });
            (SliceState::Active, idle)
        };

        if let Some(ask) = &for_lead {
            alerts.push(Alert {
                scope: spec.id.clone(),
                message: format!("需要 Lead 处理：{ask}"),
                hint: Some(format!("处理后清空 `{doc_rel}` 对应段落再合入")),
            });
        }

        if !out_of_scope.is_empty() {
            let mut msg = format!("改了计划外的文件：{}", out_of_scope.join("、"));
            if !overlaps_with.is_empty() {
                let others: BTreeSet<&str> =
                    overlaps_with.iter().map(|(_, o)| o.as_str()).collect();
                let list: Vec<&str> = others.into_iter().collect();
                let _ = write!(msg, "，与 {} 重叠", list.join("、"));
            }
            alerts.push(Alert {
                scope: spec.id.clone(),
                message: msg,
                hint: Some("收回越界改动，或由 Lead 调整 plan.md 的 writes 边界".into()),
            });
        }

        if let Some(ev_ref) = &ev
            && !ev_ref.touched_verify_paths.is_empty()
        {
            alerts.push(Alert {
                scope: spec.id.clone(),
                message: format!(
                    "改动了测试或验收路径：{}",
                    ev_ref.touched_verify_paths.join("、")
                ),
                hint: Some(format!(
                    "派只读复核确认未削弱验收：`cadre brief {} --work {} --review`",
                    spec.id, plan.slug
                )),
            });
        }

        let (trust_note, awaiting_review) = evidence_trust_note(ev.as_ref(), spec.review);
        if state == SliceState::Ready && awaiting_review {
            alerts.push(Alert {
                scope: spec.id.clone(),
                message: "验收已通过，待独立只读复核".into(),
                hint: Some(format!(
                    "运行 `cadre brief {} --work {} --review` 派跨模型复核",
                    spec.id, plan.slug
                )),
            });
        }

        slices.push(SliceStatus {
            id: spec.id.clone(),
            title: spec.title.clone(),
            branch,
            tier: spec.tier,
            review: spec.review,
            writes: spec.writes.clone(),
            needs: spec.needs.clone(),
            risk: spec.risk.clone(),
            verify: plan.verify_for(spec),
            state,
            branch_exists: true,
            worktree: wt_path.map(|p| p.display().to_string()),
            commits_ahead: ahead,
            dirty_code_files,
            changed_files,
            out_of_scope,
            overlaps_with,
            last_commit_at,
            evidence: ev,
            trust_note,
            awaiting_review,
            for_lead,
            remote_only,
            stale_hint,
        });
    }

    // 计算当前可立即并发派出的切片：未开始 + 所有依赖已集成 + 分支与 worktree 均不存在
    let integrated_ids: BTreeSet<&str> = slices
        .iter()
        .filter(|s| s.state == SliceState::Integrated)
        .map(|s| s.id.as_str())
        .collect();
    let dispatchable: Vec<DispatchItem> = slices
        .iter()
        .filter(|s| {
            s.state == SliceState::NotStarted
                && !s.branch_exists
                && s.worktree.is_none()
                && s.needs
                    .iter()
                    .all(|dep| integrated_ids.contains(dep.as_str()))
        })
        .map(|s| DispatchItem {
            slice: s.id.clone(),
            tier: s.tier,
            review: s.review,
            brief_cmd: format!("cadre brief {} --work {}", s.id, plan.slug),
        })
        .collect();

    // 主干合并后整体验收检查
    let integrated_count = integrated_ids.len();
    let main_ev =
        read_evidence_from_git(repo, &plan.base, &plan.main_evidence_rel()).or_else(|| {
            std::fs::read_to_string(repo.join(plan.main_evidence_rel()))
                .ok()
                .and_then(|raw| serde_json::from_str::<Evidence>(&raw).ok())
        });
    let main_tree = git::code_tree_hash(repo, &plan.base).ok();
    let main_verified = main_ev
        .as_ref()
        .is_some_and(|e| e.passed && main_tree.as_deref() == Some(e.code_tree_hash.as_str()));

    if integrated_count > 0 && !main_verified {
        alerts.push(Alert {
            scope: plan.base.clone(),
            message: format!("合并切片后 `{}` 尚未运行整体验收", plan.base),
            hint: Some(format!(
                "在主干运行 `cadre done --main --work {}`",
                plan.slug
            )),
        });
    }

    // 计划外分支扫描（只提示，不催补表）
    let mut unplanned_branches = Vec::new();
    let all_active_slugs: BTreeSet<String> = list_work_slugs(repo)?.into_iter().collect();
    for b in git::list_branches(repo, &plan.branch_prefix) {
        if planned_branches.contains(&b) {
            continue;
        }
        if let Some(rest) = b.strip_prefix(&format!("{}/", plan.branch_prefix))
            && let Some((br_slug, _)) = rest.split_once('/')
            && (br_slug == plan.slug || !all_active_slugs.contains(br_slug))
        {
            unplanned_branches.push(b);
        }
    }

    Ok(WorkStatus {
        repo: repo.display().to_string(),
        repo_name,
        slug: plan.slug.clone(),
        title: plan.title.clone(),
        base: plan.base.clone(),
        slices,
        alerts,
        dispatchable,
        unplanned_branches,
        main_verified,
    })
}

/// 解析 `<slice>.md` 中的 `## 需要 Lead 处理` 段落；空或“无”时返回 None。
fn extract_for_lead(doc: &str) -> Option<String> {
    let mut in_sec = false;
    let mut lines = Vec::new();
    for line in doc.lines() {
        let t = line.trim();
        if t == "## 需要 Lead 处理" {
            in_sec = true;
            continue;
        }
        if in_sec {
            if line.starts_with("## ") || line.starts_with("# ") {
                break;
            }
            if !t.is_empty() {
                lines.push(t);
            }
        }
    }
    let body = lines.join("；");
    let clean = body.trim().trim_end_matches(['。', '.', '！', '!']).trim();
    if clean.is_empty()
        || matches!(
            clean.to_lowercase().as_str(),
            "无" | "暂无" | "none" | "n/a" | "-"
        )
    {
        None
    } else {
        Some(body)
    }
}

fn read_evidence_from_git(repo: &Path, rev: &str, rel: &str) -> Option<Evidence> {
    let raw = git::show_file(repo, rev, rel)?;
    serde_json::from_str(&raw).ok()
}

fn evidence_trust_note(ev: Option<&Evidence>, requires_review: bool) -> (String, bool) {
    let Some(ev) = ev else {
        return (String::new(), false);
    };
    if !ev.passed {
        return (format!("验收未过（退出码 {}）", ev.exit_code), false);
    }
    match ev.trust.as_str() {
        "ci" => ("CI 验收通过".into(), false),
        "review" => {
            let who = ev.reviewer.as_deref().unwrap_or("独立复核");
            (format!("已复核（{who}）"), false)
        }
        _ if requires_review => ("本机验收通过 · 待复核".into(), true),
        _ => ("本机验收通过".into(), false),
    }
}

pub fn render_status(works: &[WorkStatus], st: &Style) -> String {
    let mut h = String::new();
    let now = now_unix();
    if works.is_empty() {
        let _ = writeln!(h, "{}  当前没有活跃计划。", st.brand("cadre"));
        let _ = writeln!(h, "{} cadre plan --init <名称>  # 新建计划", st.dim("→"));
        return h;
    }

    for (idx, w) in works.iter().enumerate() {
        if idx > 0 {
            let _ = writeln!(h);
        }
        let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
        for s in &w.slices {
            *counts.entry(s.state.label()).or_insert(0) += 1;
        }
        let mut parts = vec![format!("{} 个切片", w.slices.len())];
        for label in ["已集成", "待集成", "需重验", "进行中", "未开始"] {
            if let Some(&n) = counts.get(label) {
                parts.push(format!("{n} {label}"));
            }
        }
        let head_left = format!("{}  {}", st.brand(&w.slug), st.bold(&w.title));
        let _ = writeln!(h, "{head_left}  {}", st.dim(&parts.join(" · ")));
        let _ = writeln!(h, "{}", st.rule());

        // 顶部预警区（需要 Lead 处理、越界、待复核、主干未整体验收）
        if !w.alerts.is_empty() {
            for a in &w.alerts {
                let _ = writeln!(h, "{} {}  {}", st.amber("!"), st.bold(&a.scope), a.message);
                if let Some(hint) = &a.hint {
                    let _ = writeln!(h, "  {} {}", st.dim("→"), st.dim(hint));
                }
            }
            let _ = writeln!(h);
        }

        // 切片列表（带档位与真实状态，不画虚百分比）
        let idw = w.slices.iter().map(|s| width(&s.id)).max().unwrap_or(0);
        for s in &w.slices {
            let mark_colored = match s.state {
                SliceState::Integrated => st.green(s.state.mark()),
                SliceState::Ready if s.awaiting_review => st.amber(s.state.mark()),
                SliceState::Ready => st.indigo(s.state.mark()),
                SliceState::NeedsReverify => st.amber(s.state.mark()),
                SliceState::Active => st.bold(s.state.mark()),
                SliceState::NotStarted => st.dim(s.state.mark()),
            };
            let lead_plain = format!("{} {}", s.state.mark(), pad(&s.id, idw));
            let title = if s.title.is_empty() {
                s.writes.join("、")
            } else {
                s.title.clone()
            };
            let mut right_parts = vec![
                format!("[{}]", s.tier.as_str()),
                s.state.label().to_string(),
            ];
            if s.state == SliceState::Ready && !s.trust_note.is_empty() {
                right_parts.push(s.trust_note.clone());
            } else if let Some(ts) = s.last_commit_at
                && matches!(s.state, SliceState::Active | SliceState::NeedsReverify)
            {
                right_parts.push(format!("{}有改动", ago(ts, now)));
            } else if s.state == SliceState::NotStarted && s.branch_exists {
                right_parts.push("分支已建".into());
            }
            if !s.needs.is_empty() && matches!(s.state, SliceState::NotStarted | SliceState::Active)
            {
                right_parts.push(format!("依赖 {}", s.needs.join("、")));
            }
            let row = st.row(&lead_plain, &title, &right_parts.join(" · "));
            let row = row.replacen(s.state.mark(), &mark_colored, 1);
            let _ = writeln!(h, "{row}");

            if let Some(hint) = &s.stale_hint {
                let _ = writeln!(h, "{}{}", " ".repeat(4 + idw), st.dim(hint));
            }
            if !s.dirty_code_files.is_empty() {
                let _ = writeln!(
                    h,
                    "{}{}",
                    " ".repeat(4 + idw),
                    st.dim(&format!(
                        "worktree 未提交：{}",
                        s.dirty_code_files.join("、")
                    ))
                );
            }
        }

        // 本波可并发派出的切片清单（直接驱动派工）
        if !w.dispatchable.is_empty() {
            let _ = writeln!(h, "\n{}", st.section("本波可派"));
            for d in &w.dispatchable {
                let rev = if d.review { " · 需复核" } else { "" };
                let _ = writeln!(
                    h,
                    "{} {}  {}",
                    st.dim("→"),
                    d.brief_cmd,
                    st.dim(&format!("# 档位 {}{rev}", d.tier.as_str()))
                );
            }
        }

        if !w.unplanned_branches.is_empty() {
            let _ = writeln!(
                h,
                "\n{} 计划外分支：{}",
                st.dim("·"),
                st.dim(&w.unplanned_branches.join("、"))
            );
        }
    }

    h
}
