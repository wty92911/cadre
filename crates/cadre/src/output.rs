//! 统一的返回格式：`Reply`（成功）、`CliError`（失败）和 JSON envelope。

use cadre_types::CadreError;
use serde::Serialize;
use serde_json::{Value, json};

use crate::style::{Mark, Style};

/// 一次成功调用的结果。`human` 是给人看的中文渲染，`data` 是同一内容的结构化形式。
#[derive(Debug, Clone, Default)]
pub struct Reply {
    pub data: Value,
    pub next: Vec<String>,
    pub notices: Vec<String>,
    pub human: String,
    /// 人看的输出里不打印 `next`（例如 brief 的输出就是交接包本身）。
    pub quiet_next: bool,
}

impl Reply {
    pub fn new(data: impl Serialize, human: impl Into<String>) -> Self {
        Self {
            data: serde_json::to_value(data).unwrap_or(Value::Null),
            next: Vec::new(),
            notices: Vec::new(),
            human: human.into(),
            quiet_next: false,
        }
    }

    pub fn with_next(mut self, next: Vec<String>) -> Self {
        self.next = next;
        self
    }

    pub fn with_notices(mut self, notices: Vec<String>) -> Self {
        self.notices = notices;
        self
    }

    pub fn envelope(&self) -> Value {
        json!({
            "ok": true,
            "data": self.data,
            "next": self.next,
            "notices": self.notices,
        })
    }
}

/// 失败。所有失败都带 `code`、`message`、`fix`（agent 读错误就知道怎么改）。
/// 装在 Box 里，免得 `Result` 的错误分支过大。
#[derive(Debug, Clone)]
pub struct CliError(Box<ErrorBody>);

impl std::ops::Deref for CliError {
    type Target = ErrorBody;
    fn deref(&self) -> &ErrorBody {
        &self.0
    }
}

impl std::ops::DerefMut for CliError {
    fn deref_mut(&mut self) -> &mut ErrorBody {
        &mut self.0
    }
}

#[derive(Debug, Clone)]
pub struct ErrorBody {
    pub code: String,
    pub message: String,
    pub fix: String,
    /// 进程退出码：一般错误 1，闸门不过 2。
    pub exit: i32,
    /// 失败时仍有意义的数据（例如没通过闸门的声明）。
    pub data: Option<Value>,
    /// 给人看的逐条细节（例如闸门每一项没过的原因）。
    pub details: Vec<String>,
}

impl CliError {
    pub fn new(code: &str, message: impl Into<String>, fix: impl Into<String>) -> Self {
        Self(Box::new(ErrorBody {
            code: code.to_string(),
            message: message.into(),
            fix: fix.into(),
            exit: 1,
            data: None,
            details: Vec::new(),
        }))
    }

    pub fn invalid(message: impl Into<String>, fix: impl Into<String>) -> Self {
        Self::new("INVALID_INPUT", message, fix)
    }

    pub fn io(message: impl Into<String>, fix: impl Into<String>) -> Self {
        Self::new("IO", message, fix)
    }

    pub fn with_exit(mut self, exit: i32) -> Self {
        self.0.exit = exit;
        self
    }

    pub fn envelope(&self) -> Value {
        let mut error = json!({
            "code": self.code,
            "message": self.message,
            "fix": self.fix,
        });
        if !self.details.is_empty() {
            error["details"] = json!(self.details);
        }
        let mut v = json!({"ok": false, "error": error});
        if let Some(d) = &self.data {
            v["data"] = d.clone();
        }
        v
    }
}

impl From<CadreError> for CliError {
    fn from(e: CadreError) -> Self {
        let code = serde_json::to_value(e.code)
            .ok()
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_else(|| format!("{:?}", e.code));
        let exit = if code == "GATE_FAILED" { 2 } else { 1 };
        Self(Box::new(ErrorBody {
            code,
            message: e.message,
            fix: e.fix,
            exit,
            data: None,
            details: Vec::new(),
        }))
    }
}

impl From<anyhow::Error> for CliError {
    fn from(e: anyhow::Error) -> Self {
        CliError::new(
            "INTERNAL",
            format!("{e:#}"),
            "检查上面的错误信息；如果是环境问题，修好后重试",
        )
    }
}

pub type CliResult<T> = Result<T, CliError>;

/// 安全地写一行到 stdout；管道下游提前关闭（`BrokenPipe`）时安静忽略，不 panic。
pub fn write_stdout_line(s: &str) {
    use std::io::Write;
    let mut out = std::io::stdout().lock();
    if let Err(e) = writeln!(out, "{s}")
        && e.kind() != std::io::ErrorKind::BrokenPipe
    {
        let _ = writeln!(std::io::stderr(), "写入标准输出失败：{e}");
    }
}

/// 打印成功结果。
pub fn print_reply(json: bool, reply: &Reply) {
    if json {
        write_stdout_line(&reply.envelope().to_string());
        return;
    }
    let out = Style::stdout();
    if !reply.human.is_empty() {
        write_stdout_line(reply.human.trim_end());
    }
    let err = Style::stderr();
    for n in &reply.notices {
        eprintln!("{}", err.attention(n));
    }
    if !reply.next.is_empty() && !reply.quiet_next {
        write_stdout_line("");
        for n in &reply.next {
            write_stdout_line(&out.next(n));
        }
    }
}

/// 失败的人类可读形式：发生了什么 → 为什么 → 怎么办。
pub fn render_error(s: &Style, err: &CliError) -> String {
    let mut lines = vec![format!("{} {}", s.mark(Mark::Failed), err.message)];
    for d in &err.details {
        lines.push(format!("  {} {d}", s.mark(Mark::Sep)));
    }
    lines.push(format!("  {}", s.dim(&format!("原因 {}", err.code))));
    // 怎么办：是命令就给可粘贴的 `→`，否则写成明确的动作。
    let fix = err.fix.trim();
    if fix.starts_with("cadre ") || crate::style::split_next(fix).1.is_some() {
        lines.push(s.next(fix));
    } else {
        lines.push(format!("  怎么办：{fix}"));
    }
    lines.join("\n")
}

/// 打印失败结果。
pub fn print_error(json: bool, err: &CliError) {
    if json {
        write_stdout_line(&err.envelope().to_string());
        return;
    }
    eprintln!("{}", render_error(&Style::stderr(), err));
}
