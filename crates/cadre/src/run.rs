//! `cadre run -- <cmd…>`：执行命令、透传输出、记录凭证。

use std::io::Write;

use cadre_kernel::exec::{StdoutCopy, tail_chars};
use cadre_kernel::{ExecIo, ExecRequest};
use cadre_types::{Clock, Evidence, NewReceipt, SystemClock};
use serde_json::json;

use crate::ctx::Ctx;
use crate::git;
use crate::ops::shell_quote;
use crate::output::{CliError, CliResult, Reply};
use crate::style::{Mark, Style, truncate};

/// 只有一个参数时，它本身就是一条 shell 命令，原样使用；多个参数则逐个转义后拼接。
pub fn join_command(args: &[String]) -> String {
    if args.len() == 1 {
        args[0].clone()
    } else {
        args.iter()
            .map(|a| shell_quote(a))
            .collect::<Vec<_>>()
            .join(" ")
    }
}

/// 返回 `(进程退出码, 要打印的结果)`。命令本身的退出码优先；记录凭证失败时返回错误。
/// `evidence` 不为空时记录的是外部证据凭证（`cadre evidence`）。
pub fn run(
    ctx: &Ctx,
    args: Vec<String>,
    evidence: Option<Evidence>,
    json: bool,
) -> (i32, CliResult<Reply>) {
    match run_inner(ctx, args, evidence, json) {
        Ok((code, reply)) => (code, Ok(reply)),
        Err(e) => (e.exit, Err(e)),
    }
}

fn run_inner(
    ctx: &Ctx,
    args: Vec<String>,
    evidence: Option<Evidence>,
    json: bool,
) -> CliResult<(i32, Reply)> {
    // 先确认令牌有效，免得跑完一个十分钟的测试才发现会话已经结束。
    ctx.need_token()?;
    let kernel = ctx.kernel()?;
    let (token, _session) = ctx.session(&kernel)?;

    let cmd = join_command(&args);
    if cmd.trim().is_empty() {
        return Err(CliError::invalid(
            "没有要执行的命令",
            "用法：cadre run -- <命令…>，例如 cadre run -- cargo test",
        ));
    }
    let cwd = std::env::current_dir()
        .map_err(|e| CliError::io(format!("读不到当前目录：{e}"), "确认当前目录存在且可访问"))?;
    // --json 时 stdout 只留给 envelope，命令的标准输出改走 stderr。
    let out_sink: Box<dyn Write + Send> = if json {
        Box::new(std::io::stderr())
    } else {
        Box::new(std::io::stdout())
    };
    // 受信执行路径：命令由内核的执行器执行，凭证内容来自执行结果（治理 §4）。
    let receipt = kernel
        .execute(
            &token,
            ExecRequest {
                cmd: cmd.clone(),
                cwd,
                evidence: evidence.clone(),
            },
            ExecIo {
                stdout: out_sink,
                stderr: Box::new(std::io::stderr()),
            },
            ctx.opts(),
        )
        .map_err(|e| {
            let mut err = CliError::from(e);
            err.message = format!("命令执行或凭证记录失败：{}", err.message);
            err
        })?;
    let exit_code = receipt.exit_code;
    let sha = receipt.sha.clone();
    let dirty = receipt.dirty;

    let st = Style::stderr();
    let sha_short = sha
        .as_deref()
        .map(|s| s[..s.len().min(10)].to_string())
        .unwrap_or_else(|| "无 sha".into());
    let mark = if exit_code != 0 {
        Mark::Failed
    } else if dirty || sha.is_none() {
        Mark::Attention
    } else {
        Mark::Verified
    };
    let secs = ((receipt.ended_at - receipt.started_at).max(0) as f64 / 1000.0).round() as i64;
    let human = format!(
        "{} {}  {} {}",
        st.mark(mark),
        truncate(&receipt.cmd, 60),
        st.mark(Mark::Sep),
        st.meta(&[
            format!("退出码 {exit_code}"),
            format!("{secs} 秒"),
            sha_short,
            if dirty {
                "工作区有未提交改动".into()
            } else {
                String::new()
            },
            format!(
                "{} {}",
                if evidence.is_some() {
                    "证据凭证"
                } else {
                    "凭证"
                },
                receipt.id
            ),
        ])
    );
    let mut notices = Vec::new();
    if sha.is_none() {
        notices.push(
            "当前目录不是 git 仓库，或还没有提交：这张凭证没有 sha，闸门不会接受".to_string(),
        );
    }
    if dirty {
        notices.push(
            "工作区有未提交的改动：先提交（并推送），再重新 `cadre run`，才能作为完成凭证"
                .to_string(),
        );
    }
    if exit_code != 0 {
        notices.push(format!("命令退出码 {exit_code}，这张凭证证明的是失败"));
    }
    let mut next = Vec::new();
    if exit_code == 0 && !dirty && receipt.scope.starts_with("C-") {
        next.push(format!(
            "检查都通过后：cadre claim --commitment {} --receipt {}…",
            receipt.scope, receipt.id
        ));
    }
    let data = json!({"receipt": receipt});
    // 非 json：人看的一行写到 stderr，stdout 留给命令自己的输出。
    let reply = Reply {
        data,
        next,
        notices,
        human,
        quiet_next: true,
    };
    Ok((exit_code, reply))
}

/// MCP 的 `evidence` 工具：查询由调用方执行，结果原文交给 cadre 记录（`reported = true`）。
#[derive(Debug, Clone, Default, serde::Deserialize)]
#[serde(default)]
pub struct EvidenceIn {
    pub source: String,
    pub window: Option<String>,
    /// 只读查询的命令或查询文本。
    pub query: String,
    /// 查询结果原文。整体保存哈希，保留末尾片段；是 JSON 时一并保存供判定。
    pub result: String,
}

pub fn record_reported(ctx: &Ctx, i: EvidenceIn) -> CliResult<Reply> {
    let kernel = ctx.kernel()?;
    let (token, _session) = ctx.session(&kernel)?;
    if i.query.trim().is_empty() || i.source.trim().is_empty() {
        return Err(CliError::invalid(
            "证据缺查询文本或数据源标识",
            "传 source（数据源）、query（只读查询的命令或文本）、result（结果原文）",
        ));
    }
    let now = SystemClock.now();
    let sha = git::head_sha();
    let dirty = sha.is_some() && git::is_dirty();
    let mut copy = StdoutCopy::default();
    copy.push(i.result.as_bytes());
    let receipt = kernel.record_receipt(
        &token,
        NewReceipt {
            cmd: i.query,
            cwd: std::env::current_dir()
                .map(|p| p.display().to_string())
                .unwrap_or_default(),
            sha,
            dirty,
            exit_code: 0,
            output_hash: blake3::hash(i.result.as_bytes()).to_hex().to_string(),
            output_tail: tail_chars(i.result.as_bytes()),
            started_at: now,
            ended_at: now,
            stdout_json: copy.json(),
            evidence: Some(Evidence {
                source: i.source,
                window: i.window.filter(|w| !w.trim().is_empty()),
                reported: true,
            }),
        },
        ctx.opts(),
    )?;
    let human = format!(
        "证据凭证 {}（调用方提交的结果，只能作为证据引用，不能满足验收检查）",
        receipt.id
    );
    Ok(Reply::new(json!({"receipt": receipt}), human))
}

/// `run` 的打印方式：stdout 属于命令输出，所以人看的提示全部走 stderr。
pub fn print_run_reply(json: bool, reply: &Reply) {
    if json {
        crate::output::write_stdout_line(&reply.envelope().to_string());
        return;
    }
    let st = Style::stderr();
    eprintln!("{}", reply.human);
    for n in &reply.notices {
        eprintln!("{}", st.attention(n));
    }
    for n in &reply.next {
        eprintln!("{}", st.next(n));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_arg_is_a_shell_command_verbatim() {
        assert_eq!(
            join_command(&["cargo test && echo hi".into()]),
            "cargo test && echo hi"
        );
    }

    #[test]
    fn multiple_args_are_shell_escaped() {
        let args: Vec<String> = ["cargo", "test", "-p", "sync", "--", "--nocapture"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(join_command(&args), "cargo test -p sync -- --nocapture");
        let args: Vec<String> = ["sh", "-c", "echo 'a b'; exit 3"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(join_command(&args), "sh -c 'echo '\\''a b'\\''; exit 3'");
    }

    #[test]
    fn tail_keeps_last_4000_chars() {
        let s = "好".repeat(5000);
        assert_eq!(tail_chars(s.as_bytes()).chars().count(), 4000);
        assert_eq!(tail_chars(b"short"), "short");
    }
}
