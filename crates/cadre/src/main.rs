//! `cadre`：Cadre 的命令行、调度器（serve）和 MCP 服务（mcp）。单一二进制。

mod cli;
mod ctx;
mod git;
mod html;
mod mcp;
mod ops;
mod output;
mod report;
mod run;
mod serve;
mod style;
mod tools;

use std::io::Read;

use cadre_types::{Confidence, GoalMode, Risk, Seat};
use clap::Parser;

use cli::*;
use ctx::Ctx;
use ops::*;
use output::*;

fn main() {
    let code = real_main();
    std::process::exit(code);
}

/// 命令行里（`--` 之前）有没有 `--json`：clap 解析失败时也要能按 JSON 报错。
fn wants_json(args: &[String]) -> bool {
    args.iter()
        .skip(1)
        .take_while(|a| a.as_str() != "--")
        .any(|a| a == "--json")
}

fn real_main() -> i32 {
    let args: Vec<String> = std::env::args().collect();
    let cli = match Cli::try_parse_from(&args) {
        Ok(c) => c,
        Err(e) => {
            use clap::error::ErrorKind;
            if matches!(e.kind(), ErrorKind::DisplayHelp | ErrorKind::DisplayVersion) {
                let _ = e.print();
                return 0;
            }
            if wants_json(&args) {
                let first = e.to_string();
                let first = first.lines().next().unwrap_or("参数错误").to_string();
                let err = CliError::invalid(
                    first,
                    "用 `cadre <命令> --help` 查看该命令的参数；`cadre describe` 列出全部命令",
                );
                print_error(true, &err);
            } else {
                let _ = e.print();
            }
            return 1;
        }
    };
    let ctx = Ctx::from_env(cli.db.clone(), cli.idempotency_key.clone());
    let json = cli.json;

    match cli.cmd {
        Cmd::Run { cmd } => {
            let (code, result) = run::run(&ctx, cmd, None, json);
            match result {
                Ok(reply) => run::print_run_reply(json, &reply),
                Err(e) => print_error(json, &e),
            }
            code
        }
        Cmd::Evidence(a) => {
            let ev = cadre_types::Evidence {
                source: a.source,
                window: a.window.filter(|w| !w.trim().is_empty()),
                reported: false,
            };
            let (code, result) = run::run(&ctx, a.cmd, Some(ev), json);
            match result {
                Ok(reply) => run::print_run_reply(json, &reply),
                Err(e) => print_error(json, &e),
            }
            code
        }
        Cmd::Serve(a) => finish(
            json,
            serve::serve(
                &ctx,
                serve::ServeIn {
                    runner: a.runner,
                    model: a.model,
                    max_concurrency: a.max_concurrency,
                    shift_minutes: a.shift_minutes,
                    work_root: a.work_root,
                    once: a.once,
                    plugins: a.plugins,
                    no_dispatch: a.no_dispatch,
                    halt_on_effect_error: a.halt_on_effect_error,
                },
                json,
            ),
        ),
        Cmd::Mcp => match mcp::serve(ctx) {
            Ok(()) => 0,
            Err(e) => {
                // stdout 是协议通道，错误只能走 stderr。
                print_error(false, &e);
                e.exit
            }
        },
        other => finish(json, dispatch(&ctx, other)),
    }
}

fn finish(json: bool, result: CliResult<Reply>) -> i32 {
    match result {
        Ok(reply) => {
            print_reply(json, &reply);
            0
        }
        Err(e) => {
            print_error(json, &e);
            e.exit
        }
    }
}

/// 读 `--from-json`：文件路径，或 `-` 表示标准输入。
fn read_json_input(src: &str) -> CliResult<CheckpointIn> {
    let text = if src == "-" {
        let mut s = String::new();
        std::io::stdin()
            .read_to_string(&mut s)
            .map_err(|e| CliError::io(format!("读标准输入失败：{e}"), "检查管道是否正确"))?;
        s
    } else {
        std::fs::read_to_string(src).map_err(|e| {
            CliError::io(format!("读不了 {src}：{e}"), "检查 --from-json 的文件路径")
        })?
    };
    serde_json::from_str(&text).map_err(|e| {
        CliError::invalid(
            format!("检查点 JSON 格式不对：{e}"),
            "字段：situation、next_action（必填）、background、known、ruled_out、risks、open_questions、artifacts、confidence、cites",
        )
    })
}

fn checkpoint_in(f: CheckpointFlags) -> CliResult<CheckpointIn> {
    if let Some(src) = &f.from_json {
        return read_json_input(src);
    }
    Ok(CheckpointIn {
        situation: f.situation.unwrap_or_default(),
        next_action: f.next.unwrap_or_default(),
        background: f.background,
        known: f.known,
        ruled_out: f.ruled_out,
        risks: f.risk,
        open_questions: f.question,
        artifacts: f.artifact,
        confidence: f.confidence.map(Confidence::from),
        cites: f.cite,
    })
}

fn dispatch(ctx: &Ctx, cmd: Cmd) -> CliResult<Reply> {
    match cmd {
        Cmd::Init => init(ctx),
        Cmd::Describe => describe(ctx),
        Cmd::Goal { action } => match action {
            GoalCmd::New(a) => goal_new(
                ctx,
                GoalNewIn {
                    title: a.title,
                    intent: a.intent,
                    charter_file: a.charter_file,
                    mode: GoalMode::from(a.mode),
                    project: a.project,
                },
            ),
            GoalCmd::List(a) => goal_list(ctx, a.all),
            GoalCmd::Close(a) => goal_close(
                ctx,
                GoalCloseIn {
                    goal: a.goal,
                    reason: a.reason,
                    force: a.force,
                },
            ),
        },
        Cmd::Status(a) => status(ctx, a.all, a.project, a.html, a.open),
        Cmd::Commit { action } => match action {
            CommitCmd::New(a) => commit_new(
                ctx,
                CommitIn {
                    goal: a.goal,
                    title: a.title,
                    checks: a.check,
                    criteria: a.criterion,
                    risk: a.risk.map(Risk::from),
                    traces_to: a.traces,
                    branch: a.branch,
                },
            ),
        },
        Cmd::Join(a) => join(
            ctx,
            JoinIn {
                seat: Seat::from(a.seat),
                scope: a.scope,
                runner: a.runner,
                model: a.model,
            },
        ),
        Cmd::Brief(a) => brief(
            ctx,
            BriefIn {
                budget_tokens: a.budget,
                consume: a.consume,
            },
        ),
        Cmd::Checkpoint(f) => checkpoint(ctx, checkpoint_in(f)?),
        Cmd::Claim(a) => claim(
            ctx,
            ClaimIn {
                commitment: a.commitment,
                sha: a.sha,
                base: a.base,
                receipts: a.receipt,
                notes: a.notes.unwrap_or_default(),
            },
        ),
        Cmd::Decide(a) => decide(
            ctx,
            DecideIn {
                question: a.question,
                choice: a.choice,
                rationale: a.rationale,
                cost_if_wrong: a.cost,
                one_way: a.one_way,
            },
        ),
        Cmd::Message(a) => message(
            ctx,
            MessageIn {
                to: a.scope,
                body: a.body,
                kind: None,
                fyi: a.fyi,
                untrusted_source: a.untrusted,
            },
        ),
        Cmd::Release(f) => release(ctx, checkpoint_in(f)?),
        Cmd::Show(a) => show(
            ctx,
            ShowIn {
                id: a.id,
                events: a.events,
                checkpoints: a.checkpoints,
            },
        ),
        Cmd::Approve(a) => effect_resolve(ctx, &a.effect, true, a.note),
        Cmd::Reject(a) => effect_resolve(ctx, &a.effect, false, a.reason),
        Cmd::Report(a) => report(ctx, &a.since, a.until.as_deref(), a.html, a.open),
        Cmd::Tick => tick(ctx),
        Cmd::Verify => verify(ctx),
        Cmd::Run { .. } | Cmd::Evidence(_) | Cmd::Serve(_) | Cmd::Mcp => {
            unreachable!("在 real_main 里单独处理")
        }
    }
}
