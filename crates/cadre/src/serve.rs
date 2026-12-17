//! `cadre serve`：调度循环。

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use cadre_kernel::Kernel;
use cadre_plugin::{Wiring, load_plugins};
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
    pub plugins: Option<PathBuf>,
    /// 只轮询模式：不构造运行器、不派会话（审计 005 试运行前提 1）。
    pub no_dispatch: bool,
    /// 任一副作用执行失败就停止后续写入并退出（审计 005 E5）。
    pub halt_on_effect_error: bool,
}

/// 只轮询模式启动时的醒目提示。
pub const NO_DISPATCH_BANNER: &str = "! 只轮询模式：不派任何会话、不启动运行器；工作、验收和交班由你手工完成。插件照常轮询、开变更请求、执行已批准的副作用";

/// 按插件配置启动插件（协议 §8）。默认读账本旁的 `plugins.toml`；文件不存在就不启插件。
fn start_plugins(
    ctx: &Ctx,
    path: Option<PathBuf>,
    halt: bool,
    stop: Arc<AtomicBool>,
) -> CliResult<Option<(Wiring, Kernel)>> {
    let explicit = path.is_some();
    let path = path.unwrap_or_else(|| {
        ctx.db
            .parent()
            .map(|p| p.join("plugins.toml"))
            .unwrap_or_else(|| PathBuf::from("plugins.toml"))
    });
    let file = match load_plugins(&path)? {
        Some(f) => f,
        None if explicit => {
            return Err(CliError::invalid(
                format!("插件配置 {} 不存在", path.display()),
                "检查 --plugins 的路径；格式见协议 §8「插件配置」",
            ));
        }
        None => return Ok(None),
    };
    if file.plugins.is_empty() {
        return Ok(None);
    }
    let configs = file.resolve(|k| std::env::var(k).ok())?;
    let mut wiring = Wiring::start(configs)?.with_cancel(stop);
    if halt {
        wiring = wiring.halt_on_effect_error();
    }
    Ok(Some((wiring, ctx.kernel()?)))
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
    // Ctrl-C 同时取消插件宿主正在进行的退避等待（审计 005 E5）。
    let stop = Arc::new(AtomicBool::new(false));
    {
        let stop = stop.clone();
        ctrlc::set_handler(move || stop.store(true, Ordering::SeqCst))
            .map_err(|e| CliError::new("INTERNAL", format!("无法注册 Ctrl-C 处理：{e}"), "重试"))?;
    }
    let mut plugins = start_plugins(ctx, i.plugins, i.halt_on_effect_error, stop.clone())?;
    // 只轮询模式下不构造调度器：运行器不检查、不启动，也就不可能派出会话。
    let mut state = if i.no_dispatch {
        None
    } else {
        Some(DispatchState::new(config).map_err(|e| {
            CliError::new(
                "RUNNER_UNAVAILABLE",
                format!("无法启动调度器：{e:#}"),
                "运行器可选 claude-code、codex、script；确认对应命令（claude / codex）在 PATH 里，或用 --runner 换一个；只想轮询插件就加 --no-dispatch",
            )
        })?)
    };

    if i.once {
        let mut lines = Vec::new();
        if state.is_none() {
            lines.push(NO_DISPATCH_BANNER.to_string());
        }
        lines.extend(plugin_round(&mut plugins));
        if let Some(why) = halted(&plugins) {
            emit(json, &lines);
            return Err(halt_error(why));
        }
        if let Some(state) = state.as_mut() {
            let dispatched = run_once(state).map_err(|e| {
                CliError::new(
                    "DISPATCH",
                    format!("调度出错：{e:#}"),
                    "查看错误信息；账本没有损坏的话，修好后重跑",
                )
            })?;
            lines.extend(dispatched);
        }
        let human = if lines.is_empty() {
            "本轮没有要做的事".to_string()
        } else {
            lines.join("\n")
        };
        return Ok(Reply::new(json!({"lines": lines}), human));
    }

    match &state {
        Some(state) => emit(
            json,
            &[format!(
                "调度器已启动：账本 {}，运行器 {}，并发 {}，Ctrl-C 退出",
                state.config.db.display(),
                state.config.runner,
                state.config.max_concurrency
            )],
        ),
        None => emit(
            json,
            &[
                NO_DISPATCH_BANNER.to_string(),
                format!("只轮询已启动：账本 {}，Ctrl-C 退出", ctx.db.display()),
            ],
        ),
    }
    if let Some((w, _)) = &plugins {
        emit(json, &[format!("插件已启动：{}", w.ids().join("、"))]);
    }
    if i.halt_on_effect_error {
        emit(
            json,
            &[
                "已开启 --halt-on-effect-error：不自动重试，任一副作用失败就停止后续写入并退出"
                    .into(),
            ],
        );
    }
    while !stop.load(Ordering::SeqCst) {
        // 先接插件：评审要求修改会让承诺重开，同一轮就能派工。
        emit(json, &plugin_round(&mut plugins));
        if let Some(why) = halted(&plugins) {
            return Err(halt_error(why));
        }
        if let Some(state) = state.as_mut() {
            match run_once(state) {
                Ok(lines) => emit(json, &lines),
                Err(e) => emit(json, &[format!("调度出错（下一轮重试）：{e:#}")]),
            }
        }
        let mut waited = Duration::ZERO;
        while waited < poll && !stop.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(200));
            waited += Duration::from_millis(200);
        }
    }
    Ok(Reply::new(
        json!({"stopped": true}),
        if state.is_some() {
            "调度器已退出；还在跑的会话由租约过期收回"
        } else {
            "只轮询已退出"
        },
    ))
}

fn halted(plugins: &Option<(Wiring, Kernel)>) -> Option<String> {
    plugins
        .as_ref()
        .and_then(|(w, _)| w.halted().map(str::to_string))
}

fn halt_error(why: String) -> CliError {
    CliError::new(
        "EFFECT_HALTED",
        format!("副作用执行失败，已停止（--halt-on-effect-error）：{why}"),
        "先在平台上核对实际状态，用 cadre show <E-n> 看落账的失败细节；处置完再重启 serve",
    )
}

fn plugin_round(plugins: &mut Option<(Wiring, Kernel)>) -> Vec<String> {
    match plugins {
        Some((w, k)) => w.round(k),
        None => Vec::new(),
    }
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
