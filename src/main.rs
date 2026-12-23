//! cadre：Git 原生的多 Agent 分工计划、派工任务书与计划-现实对账 CLI。
//! 严格保持 5 个核心命令：plan / brief / done / status / close。

mod brief;
mod close;
mod done;
mod git;
mod html;
mod model;
mod plan;
mod status;
mod style;

use std::path::PathBuf;

use anyhow::{Result, bail};
use clap::{Args, Parser, Subcommand};

use style::{Style, write_stdout};

#[derive(Parser, Debug)]
#[command(
    name = "cadre",
    version,
    about = "Git 原生的多 Agent 分工计划、任务书与对账雷达（plan / brief / done / status / close）"
)]
struct Cli {
    /// 指定目标 Git 仓库路径（缺省为当前目录所在仓库）
    #[arg(long, global = true, value_name = "路径")]
    repo: Option<PathBuf>,

    /// 输出结构化 JSON
    #[arg(long, global = true)]
    json: bool,

    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand, Debug)]
enum Cmd {
    /// 初始化、扫描冲突面热点或校验 `.cadre/work/<名称>/plan.md`
    Plan(PlanCmd),
    /// 为单个切片确定性编译可直接派给子 Agent 的任务书
    Brief(BriefArgs),
    /// 执行验收命令、绑定代码树指纹并写入证据与交接骨架
    Done(DoneCliArgs),
    /// Team Lead 实时对账雷达：从 Git 分支与活跃 worktree 推导进度与越界偏差
    Status(StatusArgs),
    /// 收尾：把已合入主干的计划压缩成一页归档到 `.cadre/archive/`
    Close(CloseArgs),
}

#[derive(Args, Debug)]
struct PlanCmd {
    /// 初始化一个新计划（传入语义短名，如 purchase-history）
    #[arg(long, value_name = "名称")]
    init: Option<String>,
    /// 计划标题（配合 --init）
    #[arg(long)]
    title: Option<String>,
    /// 默认验收命令（配合 --init）
    #[arg(long)]
    verify: Option<String>,
    /// 扫描 Git 历史热点、高频共变文件与 cantus 模块边界
    #[arg(long)]
    scan: bool,
    /// --scan 扫描的最近提交数
    #[arg(long, default_value_t = 50)]
    commits: usize,
    /// 校验活跃计划（路径重叠、循环依赖、热点唯一归属、必填风险与验收）
    #[arg(long)]
    check: bool,
    /// 指定要校验的计划短名（省略则校验全部）
    #[arg(value_name = "名称")]
    slug: Option<String>,
}

#[derive(Args, Debug)]
struct BriefArgs {
    /// 切片 ID
    slice: String,
    /// 所属计划短名（仅有一个活跃计划时可省略）
    #[arg(long, value_name = "名称")]
    work: Option<String>,
    /// 生成独立只读复核任务书（以核心风险为攻击目标，不改代码）
    #[arg(long)]
    review: bool,
}

#[derive(Args, Debug)]
struct DoneCliArgs {
    /// 切片 ID（与 --main 二选一）
    slice: Option<String>,
    /// 所属计划短名（仅有一个活跃计划或位于切片分支上时可省略）
    #[arg(long, value_name = "名称")]
    work: Option<String>,
    /// 在主干合并切片后运行整体验收
    #[arg(long)]
    main: bool,
    /// 记录独立只读复核通过（传入复核者标识，如模型名或评审人；需配 --summary 且与 --main 互斥）
    #[arg(long, value_name = "复核者")]
    review: Option<String>,
    /// 写入切片交接文档的「结果」或复核结论摘要（配合 --review 时必填）
    #[arg(long)]
    summary: Option<String>,
    /// 写入切片交接文档的「未验证的部分」
    #[arg(long)]
    unverified: Option<String>,
    /// 写入切片交接文档的「需要 Lead 处理」
    #[arg(long)]
    for_lead: Option<String>,
}

#[derive(Args, Debug)]
struct StatusArgs {
    /// 指定计划短名（省略则列出当前仓库全部活跃计划）
    #[arg(value_name = "名称")]
    slug: Option<String>,
    /// 同时汇总多个本地仓库的活跃计划
    #[arg(long, num_args = 1.., value_name = "仓库路径")]
    repos: Vec<PathBuf>,
    /// 生成自包含单文件 HTML 雷达（不给路径则写到系统临时目录；给 - 输出到 stdout）
    #[arg(long, num_args = 0..=1, default_missing_value = "", value_name = "文件")]
    html: Option<PathBuf>,
    /// 生成单文件 HTML 并用默认浏览器打开
    #[arg(long)]
    open: bool,
}

#[derive(Args, Debug)]
struct CloseArgs {
    /// 计划短名
    slug: String,
    /// 即使仍有未合入主干的切片也强制归档
    #[arg(long)]
    force: bool,
}

fn main() {
    let code = match run() {
        Ok(code) => code,
        Err(e) => {
            eprintln!("✕ {e:#}");
            1
        }
    };
    std::process::exit(code);
}

fn resolve_repo(explicit: Option<PathBuf>) -> Result<PathBuf> {
    let start = match explicit {
        Some(p) => p,
        None => std::env::current_dir()?,
    };
    git::repo_root(&start)
}

fn run() -> Result<i32> {
    let cli = Cli::parse();
    let st = Style::stdout();

    match cli.cmd {
        Cmd::Plan(a) => {
            let repo = resolve_repo(cli.repo)?;
            if let Some(slug) = a.init {
                let msg = plan::init_plan(&repo, &slug, a.title.as_deref(), a.verify.as_deref())?;
                if cli.json {
                    write_stdout(
                        &serde_json::json!({ "ok": true, "slug": slug, "message": msg })
                            .to_string(),
                    );
                } else {
                    write_stdout(&msg);
                }
                return Ok(0);
            }
            if a.scan {
                let out = plan::scan_repo(&repo, a.commits)?;
                if cli.json {
                    write_stdout(&serde_json::to_string_pretty(&out)?);
                } else {
                    write_stdout(plan::render_scan(&out, &st).trim_end());
                }
                return Ok(0);
            }
            // 默认或显式 --check 执行校验
            let res = plan::check_plans(&repo, a.slug.as_deref())?;
            if cli.json {
                write_stdout(&serde_json::to_string_pretty(&res)?);
            } else {
                write_stdout(plan::render_check(&res, &st).trim_end());
            }
            Ok(if res.ok { 0 } else { 1 })
        }
        Cmd::Brief(a) => {
            let repo = resolve_repo(cli.repo)?;
            let out = if a.review {
                brief::compile_review_brief(&repo, a.work.as_deref(), &a.slice)?
            } else {
                brief::compile_brief(&repo, a.work.as_deref(), &a.slice)?
            };
            if cli.json {
                write_stdout(&serde_json::to_string_pretty(&out)?);
            } else {
                write_stdout(out.markdown.trim_end());
            }
            Ok(0)
        }
        Cmd::Done(a) => {
            let repo = resolve_repo(cli.repo)?;
            let (code, res) = done::run_done(
                &repo,
                done::DoneArgs {
                    slice: a.slice,
                    work: a.work,
                    main_check: a.main,
                    reviewer: a.review,
                    summary: a.summary,
                    unverified: a.unverified,
                    for_lead: a.for_lead,
                },
                cli.json,
            )?;
            if cli.json {
                write_stdout(&serde_json::to_string_pretty(&res)?);
            } else {
                write_stdout(done::render_done(&res, &st).trim_end());
            }
            Ok(code)
        }
        Cmd::Status(a) => {
            let mut works = Vec::new();
            if !a.repos.is_empty() {
                for r in &a.repos {
                    let root = git::repo_root(r)?;
                    works.extend(status::inspect_repo(&root, a.slug.as_deref())?);
                }
            } else {
                let repo = resolve_repo(cli.repo)?;
                works.extend(status::inspect_repo(&repo, a.slug.as_deref())?);
            }

            if a.html.is_some() || a.open {
                let html_text = html::render_status_html(&works);
                if a.html.as_deref() == Some(std::path::Path::new("-")) {
                    if a.open {
                        bail!("`--html -` 输出到标准输出，不能与 `--open` 同用");
                    }
                    write_stdout(&html_text);
                    return Ok(0);
                }
                let target = a
                    .html
                    .filter(|p| !p.as_os_str().is_empty())
                    .unwrap_or_else(|| std::env::temp_dir().join("cadre-status.html"));
                let abs = html::write_and_maybe_open(&target, &html_text, a.open)?;
                if cli.json {
                    write_stdout(
                        &serde_json::json!({ "ok": true, "html_path": abs, "works": works })
                            .to_string(),
                    );
                } else {
                    write_stdout(&format!(
                        "{} 已生成 HTML 视图  {}",
                        st.green("✓"),
                        st.dim(&abs.display().to_string())
                    ));
                }
                return Ok(0);
            }

            if cli.json {
                write_stdout(&serde_json::to_string_pretty(&status::MultiStatus {
                    works,
                })?);
            } else {
                write_stdout(status::render_status(&works, &st).trim_end());
            }
            Ok(0)
        }
        Cmd::Close(a) => {
            let repo = resolve_repo(cli.repo)?;
            let msg = close::close_work(&repo, &a.slug, a.force)?;
            if cli.json {
                write_stdout(
                    &serde_json::json!({ "ok": true, "slug": a.slug, "message": msg }).to_string(),
                );
            } else {
                write_stdout(&msg);
            }
            Ok(0)
        }
    }
}
