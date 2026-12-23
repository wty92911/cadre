//! `cadre brief <slice>` / `--review`：确定性编译可直接派给 ADE 子 Agent 的执行或独立复核任务书。

use std::fmt::Write as _;
use std::path::Path;

use anyhow::{Context, Result};
use serde::Serialize;

use crate::git;
use crate::model::{Config, Evidence, ModelTier, Plan, has_dependency_order, path_matches};
use crate::plan::resolve_work_and_slice;

#[derive(Debug, Clone, Serialize)]
pub struct BriefOutput {
    pub mode: String, // "execute" | "review"
    pub work: String,
    pub slice: String,
    pub branch: String,
    pub base: String,
    pub tier: ModelTier,
    pub review: bool,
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
    let _ = writeln!(md, "- **建议模型档位**：`{}`", slice.tier.as_str());
    let _ = writeln!(
        md,
        "- **是否要求独立复核**：{}",
        if slice.review {
            "是（完成后由 Lead 派跨模型只读复核）"
        } else {
            "否"
        }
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
        "2. 收尾只需运行一条命令：`cadre done {} --work {}`（执行 `{verify}`、生成绑定代码树指纹的证据与交接骨架）。",
        slice.id, plan.slug
    );
    let _ = writeln!(
        md,
        "3. 将 `{}` 与 `{}` 一并提交到分支；如遇中断，在 `{}` 中补充「试过但不通的路」与「下一步」（`cadre done` 不会覆盖已有手写段落）。",
        plan.slice_doc_rel(&slice.id),
        plan.slice_evidence_rel(&slice.id),
        plan.slice_doc_rel(&slice.id),
    );

    Ok(BriefOutput {
        mode: "execute".into(),
        work: plan.slug.clone(),
        slice: slice.id.clone(),
        branch,
        base: plan.base.clone(),
        tier: slice.tier,
        review: slice.review,
        writes: slice.writes.clone(),
        verify,
        markdown: md,
    })
}

/// 编译独立只读复核任务书：以 `risk` 为核心攻击目标，不喂执行者自述过程，只看边界、实际 diff 与证据。
pub fn compile_review_brief(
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

    let ref_name = if git::resolve_ref(repo, &branch).is_some() {
        Some(branch.clone())
    } else {
        let remote = format!("origin/{branch}");
        git::resolve_ref(repo, &remote).map(|_| remote)
    };
    let changed = ref_name
        .as_deref()
        .and_then(|r| git::changed_files_since_base(repo, &plan.base, r).ok())
        .unwrap_or_default();
    let touched_verify: Vec<&String> = changed
        .iter()
        .filter(|f| cfg.verify_paths.iter().any(|vp| path_matches(f, vp)))
        .collect();
    let ev = ref_name
        .as_deref()
        .and_then(|r| git::show_file(repo, r, &plan.slice_evidence_rel(&slice.id)))
        .and_then(|raw| serde_json::from_str::<Evidence>(&raw).ok());

    let mut md = String::new();
    let _ = writeln!(md, "# 独立只读复核任务书：{} / {}", plan.slug, slice.id);
    let _ = writeln!(md);
    let _ = writeln!(
        md,
        "- **角色约束**：只读复核，**禁止修改业务文件、禁止切分支或提交**；建议由与执行者不同的模型家族承担。"
    );
    let _ = writeln!(md, "- **核查范围**：`git diff {}...{branch}`", plan.base);
    let _ = writeln!(md, "- **允许写入范围**：{}", fmt_paths(&slice.writes));
    let _ = writeln!(md, "- **头号攻击目标（核心风险）**：{}", slice.risk.trim());
    let _ = writeln!(md, "- **验收命令**：`{verify}`");
    if let Some(e) = &ev {
        let short_sha = &e.commit[..e.commit.len().min(10)];
        let short_tree = &e.code_tree_hash[..e.code_tree_hash.len().min(12)];
        let _ = writeln!(
            md,
            "- **当前证据**：sha `{short_sha}` · tree `{short_tree}` · 退出码 `{}`",
            e.exit_code
        );
    } else {
        let _ = writeln!(
            md,
            "- **当前证据**：分支上尚未找到 `evidence.json`（请先确认执行者是否已运行 `cadre done`）"
        );
    }

    if !changed.is_empty() {
        let _ = writeln!(md);
        let _ = writeln!(md, "## 相对 `{}` 的实际改动文件", plan.base);
        let _ = writeln!(md);
        for f in &changed {
            let _ = writeln!(md, "- `{f}`");
        }
    }

    if !touched_verify.is_empty() {
        let _ = writeln!(md);
        let _ = writeln!(md, "## 重点核查：以下测试或验收路径发生变动");
        let _ = writeln!(md);
        for f in touched_verify {
            let _ = writeln!(md, "- `{f}`（逐行确认未削弱断言、未放宽阈值、未删测试）");
        }
    }

    if !plan.body.is_empty() {
        let _ = writeln!(md);
        let _ = writeln!(md, "## 计划目标与约束原文");
        let _ = writeln!(md);
        let _ = writeln!(md, "{}", plan.body);
    }

    let _ = writeln!(md);
    let _ = writeln!(md, "## 复核检查单与交付格式");
    let _ = writeln!(md);
    let _ = writeln!(
        md,
        "1. 围绕「核心风险」构造具体反例或边界场景，检查当前实现是否真能挡住。"
    );
    let _ = writeln!(
        md,
        "2. 检查是否存在越界修改、静默吞错、未处理的竞态或削弱验收。"
    );
    let _ = writeln!(
        md,
        "3. 回报结论：**通过 / 需修改** + 按严重度列出的具体文件行号与反例。若通过，由 Lead 在该切片 worktree 执行：\n   `cadre done {} --work {} --review <复核者> --summary \"<一句话结论>\"`",
        slice.id, plan.slug
    );

    Ok(BriefOutput {
        mode: "review".into(),
        work: plan.slug.clone(),
        slice: slice.id.clone(),
        branch,
        base: plan.base.clone(),
        tier: slice.tier,
        review: slice.review,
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
pub fn read_slice_doc(repo: &Path, plan: &Plan, slice_id: &str) -> Option<String> {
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
