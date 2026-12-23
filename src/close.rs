//! `cadre close <slug>`：把已收尾的计划压缩为一页归档到 `.cadre/archive/<slug>.md` 并清理工作目录。

use std::fmt::Write as _;
use std::path::Path;

use anyhow::{Result, bail};

use crate::model::{CADRE_DIR, Config, Evidence, Plan};
use crate::status::{SliceState, inspect_work};

pub fn close_work(repo: &Path, slug: &str, force: bool) -> Result<String> {
    let cfg = Config::load(repo)?;
    let plan = Plan::load(repo, slug, &cfg)?;
    let status = inspect_work(repo, &plan, &cfg)?;

    let unmerged: Vec<&str> = status
        .slices
        .iter()
        .filter(|s| s.state != SliceState::Integrated)
        .map(|s| s.id.as_str())
        .collect();
    if !unmerged.is_empty() && !force {
        bail!(
            "计划 `{slug}` 仍有未合入主干的切片（{}）；确认强制归档请加 `--force`",
            unmerged.join("、")
        );
    }

    let archive_dir = repo.join(CADRE_DIR).join("archive");
    std::fs::create_dir_all(&archive_dir)?;
    let archive_path = archive_dir.join(format!("{slug}.md"));

    let mut md = String::new();
    let _ = writeln!(md, "# 归档：{}（`{}`）", plan.title, plan.slug);
    let _ = writeln!(md);
    let _ = writeln!(md, "- **基线**：`{}`", plan.base);
    let _ = writeln!(md, "- **切片总数**：{}", plan.slices.len());
    if !unmerged.is_empty() {
        let _ = writeln!(md, "- **强制归档时未合入切片**：{}", unmerged.join("、"));
    }
    if !plan.body.is_empty() {
        let _ = writeln!(md);
        let _ = writeln!(md, "## 原始目标");
        let _ = writeln!(md);
        let _ = writeln!(md, "{}", plan.body);
    }
    let _ = writeln!(md);
    let _ = writeln!(md, "## 切片交付摘要");
    let _ = writeln!(md);

    let work_dir = repo.join(CADRE_DIR).join("work").join(slug);
    for s in &plan.slices {
        let ev_path = repo.join(plan.slice_evidence_rel(&s.id));
        let ev_note = std::fs::read_to_string(&ev_path)
            .ok()
            .and_then(|raw| serde_json::from_str::<Evidence>(&raw).ok())
            .map(|ev| {
                let short = &ev.commit[..ev.commit.len().min(10)];
                let flag = if ev.passed { "通过" } else { "未过" };
                format!("验收{flag} · sha `{short}` · `{}`", ev.command)
            })
            .unwrap_or_else(|| "无本地证据记录".into());
        let _ = writeln!(md, "### `{}` — {}", s.id, s.title);
        let _ = writeln!(md, "- 写入范围：{}", s.writes.join("、"));
        let _ = writeln!(md, "- 验证：{ev_note}");
        let doc_path = repo.join(plan.slice_doc_rel(&s.id));
        if let Ok(doc) = std::fs::read_to_string(&doc_path) {
            let _ = writeln!(md);
            for line in doc.trim().lines() {
                if !line.starts_with("# ") {
                    let _ = writeln!(md, "{line}");
                }
            }
        }
        let _ = writeln!(md);
    }

    std::fs::write(&archive_path, md)?;
    std::fs::remove_dir_all(&work_dir)?;

    Ok(format!(
        "✓ 已归档至 {}，并清理 {}\n→ git add .cadre && git commit -m \"cadre: 归档 {slug}\"",
        archive_path.display(),
        work_dir.display()
    ))
}
