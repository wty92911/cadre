//! `cadre-plugin-github`：stdio 上的 JSON-RPC 2.0，一行一条消息（协议 §8）。
//!
//! 用法：`cadre-plugin-github --repo owner/name [--principal 账号]... [--api URL] [--base 分支]`。
//! 令牌只从环境变量 `GITHUB_TOKEN` 读，由内核按 realm 传入。
//! 设了 `CADRE_GITHUB_REPLAY=<录制文件>` 时不走网络，按顺序回放录制的响应（测试用）；
//! 再设 `CADRE_GITHUB_REPLAY_LOG=<文件>` 会把收到的请求（不含请求头）逐行记下来。

use std::io::{BufRead, Write};

use cadre_plugin_github::transport::{CurlTransport, ReplayTransport, Transport};
use cadre_plugin_github::{Config, Plugin, RpcError, TOKEN_ENV};
use serde_json::{Value, json};

fn serve<T: Transport>(mut plugin: Plugin<T>) {
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        let reply = match serde_json::from_str::<Value>(&line) {
            Err(e) => json!({ "jsonrpc": "2.0", "id": null,
                "error": { "code": -32700, "message": format!("不是 JSON：{e}") } }),
            Ok(req) => {
                let id = req.get("id").cloned();
                let method = req.get("method").and_then(Value::as_str).unwrap_or("");
                let params = req.get("params").cloned().unwrap_or(Value::Null);
                let r = if method.is_empty() {
                    Err(RpcError {
                        code: -32600,
                        message: "缺少 method".into(),
                        data: Value::Null,
                    })
                } else {
                    plugin.handle(method, &params)
                };
                // 通知（没有 id）不回。
                let Some(id) = id else { continue };
                match r {
                    Ok(v) => json!({ "jsonrpc": "2.0", "id": id, "result": v }),
                    Err(e) => json!({ "jsonrpc": "2.0", "id": id, "error": e.to_json() }),
                }
            }
        };
        if writeln!(stdout, "{reply}")
            .and_then(|_| stdout.flush())
            .is_err()
        {
            break;
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let token = std::env::var(TOKEN_ENV).ok();
    let config = match Config::from_args(&args, token) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("cadre-plugin-github：{e}");
            std::process::exit(2);
        }
    };
    match std::env::var("CADRE_GITHUB_REPLAY") {
        Ok(path) => match ReplayTransport::from_file(&path) {
            Ok(t) => {
                let t = match std::env::var("CADRE_GITHUB_REPLAY_LOG") {
                    Ok(log) => t.with_log(log),
                    Err(_) => t,
                };
                serve(Plugin::new(config, t))
            }
            Err(e) => {
                eprintln!("cadre-plugin-github：{e}");
                std::process::exit(2);
            }
        },
        Err(_) => serve(Plugin::new(config, CurlTransport)),
    }
}
