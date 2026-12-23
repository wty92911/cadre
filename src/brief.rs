//! `cadre brief <slice>`：确定性编译可直接派给 ADE（T3 Code / Orca / Cursor 等）子 Agent 的任务书。

use std::fmt::Write as _;
use std::path::Path;

use anyhow::{Context, Result};
use serde::Serialize;

use crate::git;
use crate::model::{Config, Plan, has_dependency_order};
use crate::plan::resolve_work_and_slice;

#[derive(Debug, Clone, Serialize)]
pub struct BriefOutput {
    pub work: String,
    pub slice: String,
    pub branch: String,
    pub base: String,
    pub writes: Vec<String>,
    pub verify: String,
    pub markdown: String,
}

pub fn compile_brief(
    repo: &Path,
    explicit_work: Option<&str>,
    slice_id: &str,
) -> Result<BriefOutput> {
    let cfg = Config::load(repo)?;
    let (plan, _) = resolve_work_and_slice(repo, explicit_work, slice_id)?;
    let slice = plan
        .slice(slice_id)
        .with_context(|| format!("计划 `{}` 中找不到切片 `{slice_id}`", plan.slug))?;
    let branch = plan.branch_for(slice);
    let verify = plan.verify_for(slice);

    let mut md = String::new();
    let title = if slice.title.is_empty() {
        slice.id.as_str()
    } else {
        slice.title.as_str()
    };
    let _ = writeln!(md, "# 任务书：{} / {}（{}）", plan.slug, slice.id, title);
    let _ = writeln!(md);
    let _ = writeln!(md, "- **所属计划**：{}（`{}`）", plan.title, plan.slug);
    let _ = writeln!(md, "- **基线分支**：`{}`", plan.base);
    let _ = writeln!(
        md,
        "- **工作分支**：`{branch}`（请在独立 worktree 或该分支上修改）"
    );
    let _ = writeln!(md, "- **允许写入范围**：{}", fmt_paths(&slice.writes));
    let _ = writeln!(md, "- **核心业务风险**：{}", slice.risk.trim());
    let _ = writeln!(md, "- **验收命令**：`{verify}`");

    // 兄弟并行切片禁区
    let mut forbidden: Vec<String> = Vec::new();
    for other in &plan.slices {
        if other.id == slice.id || has_dependency_order(&plan.slices, &slice.id, &other.id) {
            continue;
        }
        forbidden.push(format!("`{}`：{}", other.id, fmt_paths(&other.writes)));
    }
    if !forbidden.is_empty() {
        let _ = writeln!(md);
        let _ = writeln!(md, "## 并行禁区（不要修改以下切片的写入范围）");
        let _ = writeln!(md);
        for line in &forbidden {
            let _ = writeln!(md, "- {line}");
        }
        let _ = writeln!(
            md,
            "\n如发现必须改动范围外文件，不要静默越界：请在 `{}` 的「需要 Lead 处理」中写明原因。",
            plan.slice_doc_rel(&slice.id)
        );
    }

    // 仓库热点提醒
    if !cfg.hotspots.is_empty() {
        let _ = writeln!(md);
        let _ = writeln!(md, "## 仓库热点文件");
        let _ = writeln!(md);
        let _ = writeln!(
            md,
            "以下文件高频冲突，除非落在你的允许写入范围内，否则禁止改动：{}。",
            fmt_paths(&cfg.hotspots)
        );
    }

    // 上游依赖及已有交接摘要
    if !slice.needs.is_empty() {
        let _ = writeln!(md);
        let _ = writeln!(md, "## 上游依赖");
        let _ = writeln!(md);
        for dep_id in &slice.needs {
            let dep_doc = plan.slice_doc_rel(dep_id);
            let integrated = git::blob_exists(repo, &plan.base, &dep_doc);
            let status_tag = if integrated {
                "已合入主干"
            } else {
                "尚未合入主干"
            };
            let _ = writeln!(md, "### `{dep_id}`（{status_tag}）");
            if let Some(content) = read_slice_doc(repo, &plan, dep_id) {
                let _ = writeln!(md, "{}\n", content.trim());
            } else {
                let _ = writeln!(md, "暂无交接记录。\n");
            }
        }
    }

    // 计划意图原文
    if !plan.body.is_empty() {
        let _ = writeln!(md);
        let _ = writeln!(md, "## 计划背景与意图原文");
        let _ = writeln!(md);
        let _ = writeln!(md, "{}", plan.body);
    }

    // 当前切片已有交接（跨会话/跨机器续跑时自动带出）
    if let Some(existing) = read_slice_doc(repo, &plan, &slice.id) {
        let _ = writeln!(md);
        let _ = writeln!(md, "## 本切片已有交接记录（接手前先读）");
        let _ = writeln!(md);
        let _ = writeln!(md, "{}", existing.trim());
    }

    // 收尾规则（只多 1 条命令）
    let _ = writeln!(md);
    let _ = writeln!(md, "## 交付与交接要求");
    let _ = writeln!(md);
    let _ = writeln!(
        md,
        "1. 代码改动全部提交到 `{branch}`，保持工作区业务文件干净。"
    );
    let _ = writeln!(
        md,
        "2. 收尾只需运行一条命令：`cadre done {} --work {}`（内核会亲自执行 `{verify}`、生成绑定代码树指纹的证据文件与交接骨架）。",
        slice.id, plan.slug
    );
    let _ = writeln!(
        md,
        "3. 将 `{}` 与 `{}` 一并提交到分支；如遇中断，在 `{}` 中补写「试过但不通的路」与「下一步」。",
        plan.slice_doc_rel(&slice.id),
        plan.slice_evidence_rel(&slice.id),
        plan.slice_doc_rel(&slice.id),
    );

    Ok(BriefOutput {
        work: plan.slug.clone(),
        slice: slice.id.clone(),
        branch,
        base: plan.base.clone(),
        writes: slice.writes.clone(),
        verify,
        markdown: md,
    })
}

fn fmt_paths(paths: &[String]) -> String {
    paths
        .iter()
        .map(|p| format!("`{p}`"))
        .collect::<Vec<_>>()
        .join("、")
}

/// 优先从当前工作树读切片交接文档，其次从该切片分支，最后从主干。
fn read_slice_doc(repo: &Path, plan: &Plan, slice_id: &str) -> Option<String> {
    let rel = plan.slice_doc_rel(slice_id);
    let local = repo.join(&rel);
    if local.exists()
        && let Ok(s) = std::fs::read_to_string(&local)
    {
        return Some(s);
    }
    if let Some(s) = plan.slice(slice_id) {
        let br = plan.branch_for(s);
        if let Some(content) = git::show_file(repo, &br, &rel) {
            return Some(content);
        }
    }
    git::show_file(repo, &plan.base, &rel)
}
