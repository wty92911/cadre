//! `cadre serve`：调度循环。

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use cadre_runner::dispatch::{DispatchConfig, DispatchState, run_once};
use serde_json::json;

use crate::ctx::Ctx;
use crate::output::{CliError, CliResult, Reply};

pub struct ServeIn {
    pub runner: String,
    pub model: Option<String>,
    pub max_concurrency: usize,
    pub shift_minutes: u64,
    pub work_root: Option<PathBuf>,
    pub once: bool,
}

/// 跑调度循环。`--once` 返回本轮的 Reply；否则循环到 Ctrl-C 才返回。
pub fn serve(ctx: &Ctx, i: ServeIn, json: bool) -> CliResult<Reply> {
    let work_root = i.work_root.unwrap_or_else(|| {
        ctx.db
            .parent()
            .map(|p| p.join("work"))
            .unwrap_or_else(|| PathBuf::from("work"))
    });
    let cadre_bin = std::env::current_exe().map_err(|e| {
        CliError::io(
            format!("无法确定 cadre 二进制路径：{e}"),
            "用绝对路径运行 cadre",
        )
    })?;
    let config = DispatchConfig {
        db: ctx.db.clone(),
        work_root,
        runner: i.runner.clone(),
        model: i.model,
        max_concurrency: i.max_concurrency.max(1),
        shift_max: Duration::from_secs(i.shift_minutes.max(1) * 60),
        shift_grace: Duration::from_secs(120),
        poll_interval: Duration::from_secs(5),
        cadre_bin,
    };
    let poll = config.poll_interval;
    let mut state = DispatchState::new(config).map_err(|e| {
        CliError::new(
            "RUNNER_UNAVAILABLE",
            format!("无法启动调度器：{e:#}"),
            "运行器可选 claude-code、codex、script；确认对应命令（claude / codex）在 PATH 里，或用 --runner 换一个",
        )
    })?;

    if i.once {
        let lines = run_once(&mut state).map_err(|e| {
            CliError::new(
                "DISPATCH",
                format!("调度出错：{e:#}"),
                "查看错误信息；账本没有损坏的话，修好后重跑",
            )
        })?;
        let human = if lines.is_empty() {
            "本轮没有要做的事".to_string()
        } else {
            lines.join("\n")
        };
        return Ok(Reply::new(json!({"lines": lines}), human));
    }

    let stop = Arc::new(AtomicBool::new(false));
    {
        let stop = stop.clone();
        ctrlc::set_handler(move || stop.store(true, Ordering::SeqCst))
            .map_err(|e| CliError::new("INTERNAL", format!("无法注册 Ctrl-C 处理：{e}"), "重试"))?;
    }
    emit(
        json,
        &[format!(
            "调度器已启动：账本 {}，运行器 {}，并发 {}，Ctrl-C 退出",
            state.config.db.display(),
            state.config.runner,
            state.config.max_concurrency
        )],
    );
    while !stop.load(Ordering::SeqCst) {
        match run_once(&mut state) {
            Ok(lines) => emit(json, &lines),
            Err(e) => emit(json, &[format!("调度出错（下一轮重试）：{e:#}")]),
        }
        let mut waited = Duration::ZERO;
        while waited < poll && !stop.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(200));
            waited += Duration::from_millis(200);
        }
    }
    Ok(Reply::new(
        json!({"stopped": true}),
        "调度器已退出；还在跑的会话由租约过期收回",
    ))
}

fn emit(json: bool, lines: &[String]) {
    if lines.is_empty() {
        return;
    }
    if json {
        println!(
            "{}",
            json!({"ok": true, "data": {"lines": lines}, "next": [], "notices": []})
        );
    } else {
        for l in lines {
            println!("{l}");
        }
    }
}
