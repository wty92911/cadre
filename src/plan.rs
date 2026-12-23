//! `cadre plan`：初始化计划（init）、扫描仓库热点与共变冲突面（--scan）、确定性校验计划（--check）。

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::Path;

use anyhow::{Context, Result, bail};
use serde::Serialize;

use crate::git;
use crate::model::{
    CADRE_DIR, Config, Plan, find_cycle, has_dependency_order, list_work_slugs, norm_path,
    path_matches, paths_overlap, validate_id,
};
use crate::style::Style;

/// 初始化 `.cadre/config.toml`（若不存在）和 `.cadre/work/<slug>/plan.md` 骨架。
pub fn init_plan(
    repo: &Path,
    slug: &str,
    title: Option<&str>,
    verify: Option<&str>,
) -> Result<String> {
    validate_id(slug)?;
    let cadre_dir = repo.join(CADRE_DIR);
    std::fs::create_dir_all(&cadre_dir)?;

    let cfg_path = cadre_dir.join("config.toml");
    let mut created_cfg = false;
    if !cfg_path.exists() {
        let base = git::current_branch(repo).unwrap_or_else(|| "main".into());
        let verify_cmd = verify
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("cargo test");
        let cfg_text = format!(
            r#"# Cadre 仓库配置（随 Git 提交，所有本地/云端 Agent 共享）
base = "{base}"
branch_prefix = "cadre"
verify = "{verify_cmd}"
# 高频修改的热点文件，必须在并行计划中指定唯一写入者
hotspots = []
# 忽略越界检查的锁文件或生成文件
ignore = ["Cargo.lock", "package-lock.json", "pnpm-lock.yaml", "yarn.lock"]
# 改动以下路径时在 status 中单独提醒（只提示不拦截）
verify_paths = ["tests/", ".github/", "cantus.toml", "Makefile", "justfile"]
"#
        );
        std::fs::write(&cfg_path, cfg_text)?;
        created_cfg = true;
    }

    let work_dir = cadre_dir.join("work").join(slug);
    let plan_path = work_dir.join("plan.md");
    if plan_path.exists() {
        bail!("计划已存在：{}", plan_path.display());
    }
    std::fs::create_dir_all(work_dir.join("slices"))?;

    let cfg = Config::load(repo)?;
    let title = title.unwrap_or(slug);
    let verify_cmd = verify.unwrap_or(&cfg.verify);
    let plan_text = format!(
        r#"+++
title = "{title}"
base = "{base}"
verify = "{verify_cmd}"

[[slice]]
id = "example"
title = "第一个工作切片（按真实写冲突面修改）"
writes = ["src/"]
tier = "standard"
review = false
risk = "填写最可能出错的具体业务场景"
verify = "{verify_cmd}"
needs = []
+++

服务目标与阶段：见 `docs/goal.md`（当前阶段：填写阶段名，短期独立任务可留空）

## 要达到什么

用 2～3 句话写清本次交付的最终状态与业务价值。

## 不做什么

写清明确排除在本次之外的范围，防止执行时蔓延。

## 已定的事

记录关键接口、数据结构与不可逆约定；具体代码不变量交给仓库自身或 cantus。
"#,
        base = cfg.base,
    );
    std::fs::write(&plan_path, plan_text)?;

    let mut msg = format!("✓ 已创建计划 {}", plan_path.display());
    if created_cfg {
        let _ = write!(msg, "\n  同时生成默认配置 {}", cfg_path.display());
    }
    let _ = write!(
        msg,
        "\n→ 编辑 plan.md 后运行 `cadre plan --check {slug}` 校验切片边界"
    );
    Ok(msg)
}

#[derive(Debug, Clone, Serialize)]
pub struct ScanOutput {
    pub repo: String,
    pub commits_scanned: usize,
    pub hotspots: Vec<(String, usize)>,
    pub cochanges: Vec<(String, String, usize)>,
    pub cantus_modules: Vec<CantusModule>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CantusModule {
    pub name: String,
    pub paths: Vec<String>,
}

/// 扫描 Git 历史热点、高频共变文件簇以及可选的 `cantus.toml` 模块边界。
pub fn scan_repo(repo: &Path, commits: usize) -> Result<ScanOutput> {
    let report = git::scan_history(repo, commits)?;
    let cantus_modules = read_cantus_modules(repo);
    Ok(ScanOutput {
        repo: repo.display().to_string(),
        commits_scanned: report.commits_scanned,
        hotspots: report.hotspots,
        cochanges: report.cochanges,
        cantus_modules,
    })
}

/// 若仓库存在 `cantus.toml`，轻量读取模块名与路径列表（零强依赖，不存在或解析不了直接跳过）。
fn read_cantus_modules(repo: &Path) -> Vec<CantusModule> {
    let p = repo.join("cantus.toml");
    let Ok(raw) = std::fs::read_to_string(p) else {
        return Vec::new();
    };
    let Ok(val) = toml::from_str::<toml::Value>(&raw) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    if let Some(arr) = val.get("module").and_then(|v| v.as_array()) {
        for m in arr {
            let name = m
                .get("id")
                .or_else(|| m.get("name"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let paths: Vec<String> = m
                .get("paths")
                .and_then(|v| v.as_array())
                .into_iter()
                .flatten()
                .filter_map(|v| v.as_str().map(norm_path))
                .collect();
            if !name.is_empty() && !paths.is_empty() {
                out.push(CantusModule { name, paths });
            }
        }
    }
    out
}

pub fn render_scan(out: &ScanOutput, st: &Style) -> String {
    let mut h = String::new();
    let _ = writeln!(
        h,
        "{}  {}  {}",
        st.brand("cadre"),
        st.bold("冲突面扫描"),
        st.dim(&format!("近 {} 次提交", out.commits_scanned))
    );
    let _ = writeln!(h, "{}", st.rule());

    if !out.hotspots.is_empty() {
        let _ = writeln!(h, "\n{}\n", st.section("热点文件（建议指定唯一写入者）"));
        for (file, count) in &out.hotspots {
            let _ = writeln!(h, "  {}  {}", st.amber(&format!("{count:>3} 次")), file);
        }
    } else {
        let _ = writeln!(h, "\n仓库暂无足够提交历史可供热点分析。");
    }

    if !out.cochanges.is_empty() {
        let _ = writeln!(h, "\n{}\n", st.section("高频共变文件对（拆分时注意耦合）"));
        for (a, b, count) in &out.cochanges {
            let _ = writeln!(
                h,
                "  {}  {}  {}  {}",
                st.indigo(&format!("{count:>3} 次")),
                a,
                st.dim("↔"),
                b
            );
        }
    }

    if !out.cantus_modules.is_empty() {
        let _ = writeln!(h, "\n{}\n", st.section("已发现 cantus 模块边界"));
        for m in &out.cantus_modules {
            let _ = writeln!(
                h,
                "  {}  {}",
                st.indigo(&m.name),
                st.dim(&m.paths.join(" · "))
            );
        }
    }
    h
}

#[derive(Debug, Clone, Serialize)]
pub struct CheckFinding {
    pub slug: String,
    pub level: String, // "error" | "warn"
    pub message: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct CheckResult {
    pub ok: bool,
    pub checked_plans: Vec<String>,
    pub findings: Vec<CheckFinding>,
}

/// 确定性校验单个或全部活跃计划：切片唯一性、必填项、循环依赖、并行写入重叠、热点唯一归属。
pub fn check_plans(repo: &Path, target_slug: Option<&str>) -> Result<CheckResult> {
    let cfg = Config::load(repo)?;
    let slugs = match target_slug {
        Some(s) => vec![s.to_string()],
        None => list_work_slugs(repo)?,
    };
    if slugs.is_empty() {
        bail!("未找到任何活跃计划（.cadre/work/*/plan.md）；可用 `cadre plan --init <名称>` 新建");
    }

    let mut findings = Vec::new();
    for slug in &slugs {
        if let Err(e) = validate_id(slug) {
            findings.push(CheckFinding {
                slug: slug.clone(),
                level: "error".into(),
                message: e.to_string(),
            });
            continue;
        }
        let plan = match Plan::load(repo, slug, &cfg) {
            Ok(p) => p,
            Err(e) => {
                findings.push(CheckFinding {
                    slug: slug.clone(),
                    level: "error".into(),
                    message: format!("{e:#}"),
                });
                continue;
            }
        };
        validate_plan(&plan, &cfg, &mut findings);
    }

    let ok = !findings.iter().any(|f| f.level == "error");
    Ok(CheckResult {
        ok,
        checked_plans: slugs,
        findings,
    })
}

fn validate_plan(plan: &Plan, cfg: &Config, findings: &mut Vec<CheckFinding>) {
    let mut err = |msg: String| {
        findings.push(CheckFinding {
            slug: plan.slug.clone(),
            level: "error".into(),
            message: msg,
        });
    };

    if plan.slices.is_empty() {
        err("计划里至少要声明 1 个 `[[slice]]`".into());
        return;
    }

    let mut ids = BTreeSet::new();
    for s in &plan.slices {
        if let Err(e) = validate_id(&s.id) {
            err(format!("切片 `{}`：{e}", s.id));
        }
        if !ids.insert(s.id.as_str()) {
            err(format!("切片 ID 重复：`{}`", s.id));
        }
        if s.writes.is_empty() {
            err(format!(
                "切片 `{}` 缺少 `writes`（必须写明允许修改的路径）",
                s.id
            ));
        }
        for w in &s.writes {
            let nw = norm_path(w);
            if nw.is_empty() || nw.starts_with('/') || nw.contains("..") {
                err(format!(
                    "切片 `{}` 的路径 `{w}` 非法：必须是仓内相对路径",
                    s.id
                ));
            }
        }
        if s.risk.trim().is_empty() {
            err(format!(
                "切片 `{}` 缺少 `risk`（写明最可能犯的具体业务错）",
                s.id
            ));
        }
        if plan.verify_for(s).trim().is_empty() {
            err(format!("切片 `{}` 缺少 `verify` 验收命令", s.id));
        }
    }

    // 检查依赖引用存在性
    for s in &plan.slices {
        for dep in &s.needs {
            if dep == &s.id {
                err(format!("切片 `{}` 不能依赖自己", s.id));
            } else if !ids.contains(dep.as_str()) {
                err(format!("切片 `{}` 依赖了不存在的切片 `{dep}`", s.id));
            }
        }
    }

    // 检查循环依赖
    if let Some(cycle) = find_cycle(&plan.slices) {
        err(format!("切片依赖存在环：{}", cycle.join(" -> ")));
    }

    // 检查并行切片写入路径重叠
    for i in 0..plan.slices.len() {
        for j in (i + 1)..plan.slices.len() {
            let a = &plan.slices[i];
            let b = &plan.slices[j];
            if has_dependency_order(&plan.slices, &a.id, &b.id) {
                continue;
            }
            for wa in &a.writes {
                for wb in &b.writes {
                    if paths_overlap(wa, wb) {
                        err(format!(
                            "并行切片 `{}`（`{wa}`）与 `{}`（`{wb}`）写入路径重叠；请拆清边界，或通过 `needs` 明确先后顺序",
                            a.id, b.id
                        ));
                    }
                }
            }
        }
    }

    // 检查 config.hotspots 归属
    for hot in &cfg.hotspots {
        let mut owners = Vec::new();
        for s in &plan.slices {
            if s.writes
                .iter()
                .any(|w| path_matches(hot, w) || paths_overlap(hot, w))
            {
                owners.push(s.id.as_str());
            }
        }
        if owners.len() > 1 {
            // 仅当这些 owner 之间存在并行对时报警
            let mut parallel_conflict = false;
            for i in 0..owners.len() {
                for j in (i + 1)..owners.len() {
                    if !has_dependency_order(&plan.slices, owners[i], owners[j]) {
                        parallel_conflict = true;
                    }
                }
            }
            if parallel_conflict {
                err(format!(
                    "热点文件 `{hot}` 被多个并行切片覆盖（{}），必须指定唯一写入者",
                    owners.join("、")
                ));
            }
        }
    }

    // 轻量提示：切片过多
    drop(err);
    if plan.slices.len() > 8 {
        findings.push(CheckFinding {
            slug: plan.slug.clone(),
            level: "warn".into(),
            message: format!(
                "当前计划拆出了 {} 个切片，过细可能增加集成成本，建议合并高耦合项",
                plan.slices.len()
            ),
        });
    }
}

pub fn render_check(res: &CheckResult, st: &Style) -> String {
    let mut h = String::new();
    let label = if res.ok {
        format!(
            "{} 计划校验通过（{}）",
            st.green("✓"),
            res.checked_plans.join("、")
        )
    } else {
        let errs = res.findings.iter().filter(|f| f.level == "error").count();
        format!("{} 计划校验未通过：{} 项错误", st.red("✕"), errs)
    };
    let _ = writeln!(h, "{label}");
    for f in &res.findings {
        let mark = if f.level == "error" {
            st.red("✕")
        } else {
            st.amber("!")
        };
        let _ = writeln!(h, "  {mark} [{}] {}", f.slug, f.message);
    }
    h
}

/// 解析目标工作目录的 slug：显式指定则用之，否则在只有一个活跃计划时自动选中。
pub fn resolve_slug(repo: &Path, explicit: Option<&str>) -> Result<String> {
    if let Some(s) = explicit {
        return Ok(s.to_string());
    }
    // 如果当前分支形如 `<prefix>/<slug>/<slice>`，优先据此推断
    let cfg = Config::load(repo)?;
    if let Some(branch) = git::current_branch(repo)
        && let Some(rest) = branch.strip_prefix(&format!("{}/", cfg.branch_prefix))
        && let Some((slug, _)) = rest.split_once('/')
    {
        let p = repo.join(CADRE_DIR).join("work").join(slug).join("plan.md");
        if p.exists() {
            return Ok(slug.to_string());
        }
    }
    let slugs = list_work_slugs(repo)?;
    match slugs.len() {
        0 => {
            bail!(
                "当前仓库没有活跃计划（.cadre/work/*/plan.md）；先运行 `cadre plan --init <名称>`"
            )
        }
        1 => Ok(slugs.into_iter().next().unwrap()),
        _ => bail!(
            "存在多个活跃计划（{}），请用 `--work <名称>` 指定",
            slugs.join("、")
        ),
    }
}

/// 顺手提供一个快速查找：给定切片名在所有活跃计划里唯一匹配。
pub fn resolve_work_and_slice(
    repo: &Path,
    explicit_work: Option<&str>,
    slice_id: &str,
) -> Result<(Plan, String)> {
    let cfg = Config::load(repo)?;
    if let Some(w) = explicit_work {
        let plan = Plan::load(repo, w, &cfg)?;
        if plan.slice(slice_id).is_none() {
            bail!("计划 `{w}` 中不存在切片 `{slice_id}`");
        }
        return Ok((plan, slice_id.to_string()));
    }
    let slugs = list_work_slugs(repo)?;
    let mut hits: Vec<Plan> = Vec::new();
    for slug in slugs {
        let p = Plan::load(repo, &slug, &cfg).with_context(|| format!("读取计划 `{slug}` 失败"))?;
        if p.slice(slice_id).is_some() {
            hits.push(p);
        }
    }
    match hits.len() {
        0 => bail!("找不到切片 `{slice_id}`；请检查 `.cadre/work/*/plan.md`"),
        1 => Ok((hits.into_iter().next().unwrap(), slice_id.to_string())),
        _ => {
            let names: Vec<&str> = hits.iter().map(|p| p.slug.as_str()).collect();
            bail!(
                "多个计划都包含切片 `{slice_id}`（{}），请用 `--work <计划名>` 指定",
                names.join("、")
            );
        }
    }
}

#[allow(dead_code)]
pub fn hotspots_map(items: &[(String, usize)]) -> BTreeMap<&str, usize> {
    items.iter().map(|(k, v)| (k.as_str(), *v)).collect()
}
