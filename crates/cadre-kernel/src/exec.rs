//! 受信执行路径（VER-1；审计 001 第 11 项）。
//!
//! 执行凭证要证明"这条命令在这个提交上真的跑过、退出码是这个"。如果凭证内容由调用方填，
//! 持会话令牌的人就能直接写一张"退出码 0"的凭证。所以：
//!
//! - 只有内核经 [`Executor`] 亲自执行的命令，凭证才标 `executed = true`（[`crate::Kernel::execute`]）；
//! - [`crate::Kernel::record_receipt`] 收下的是调用方上报的结果，一律 `executed = false`，
//!   可以作为证据引用，不能满足验收检查。
//!
//! 执行器由构造 [`crate::Kernel`] 的一方（组合根：`cadre` 二进制、调度器、仿真）注入，
//! 默认是 [`ProcessExecutor`]。信任边界见治理 §4。

use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;

use cadre_types::{CadreError, ErrorCode, Result};

/// 凭证里保留输出的末尾字符数。
pub const TAIL_CHARS: usize = 4000;
/// 内存里保留的末尾字节数上限（超过两倍就裁到这个数）。
const TAIL_BYTES: usize = 64 * 1024;
/// 标准输出不超过这么多字节、且整体是 JSON 时，存进凭证供数值判定使用。
pub const JSON_MAX_BYTES: usize = 256 * 1024;

/// 命令输出的去向（例如透传到终端）。
pub struct ExecIo {
    pub stdout: Box<dyn Write + Send>,
    pub stderr: Box<dyn Write + Send>,
}

impl ExecIo {
    /// 丢弃输出。
    pub fn discard() -> Self {
        Self {
            stdout: Box::new(std::io::sink()),
            stderr: Box::new(std::io::sink()),
        }
    }
}

/// 一次执行的结果。时间由内核按自己的时钟记录。
#[derive(Debug, Clone, PartialEq)]
pub struct ExecOutcome {
    /// 执行前工作目录所在仓库的 HEAD。
    pub sha: Option<String>,
    /// 执行前工作区有未提交改动（含未跟踪文件）。
    pub dirty: bool,
    pub exit_code: i32,
    /// 标准输出加标准错误的 blake3。
    pub output_hash: String,
    /// 输出末尾 [`TAIL_CHARS`] 个字符。
    pub output_tail: String,
    /// 标准输出整体是 JSON（含根标量、`null`）时的值。
    pub stdout_json: Option<serde_json::Value>,
}

/// 受信执行器：执行命令、查 git。
pub trait Executor: Send + Sync {
    /// 在 `cwd` 里用 `sh -c` 执行 `cmd`，输出同时写到 `io`。
    fn run(&self, cmd: &str, cwd: &Path, io: ExecIo) -> Result<ExecOutcome>;

    /// 在仓库 `repo` 里，`base` 是不是 `head` 的祖先。`Err` 是没法判定的原因（提交不在这个仓库里等）。
    fn is_ancestor(&self, repo: &Path, base: &str, head: &str)
    -> std::result::Result<bool, String>;
}

/// 默认执行器：真的起进程。
#[derive(Debug, Default, Clone, Copy)]
pub struct ProcessExecutor;

fn git_in(cwd: &Path, args: &[&str]) -> Option<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(cwd)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

impl Executor for ProcessExecutor {
    fn run(&self, cmd: &str, cwd: &Path, io: ExecIo) -> Result<ExecOutcome> {
        // 记录的是"被测试的那个状态"：命令执行之前的 HEAD 和工作区。
        let sha = git_in(cwd, &["rev-parse", "HEAD"]).filter(|s| !s.is_empty());
        let dirty =
            sha.is_some() && git_in(cwd, &["status", "--porcelain"]).is_none_or(|s| !s.is_empty());
        let mut child = Command::new("sh")
            .arg("-c")
            .arg(cmd)
            .current_dir(cwd)
            .stdin(Stdio::inherit())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| {
                CadreError::new(
                    ErrorCode::InvalidInput,
                    format!("无法启动 sh：{e}"),
                    "确认本机有 /bin/sh，且工作目录可访问",
                )
            })?;
        let col = Arc::new(Mutex::new(Collector::default()));
        let copy = Arc::new(Mutex::new(StdoutCopy::default()));
        let mut pumps = Vec::new();
        if let Some(o) = child.stdout.take() {
            pumps.push(pump(o, io.stdout, col.clone(), Some(copy.clone())));
        }
        if let Some(e) = child.stderr.take() {
            pumps.push(pump(e, io.stderr, col.clone(), None));
        }
        let status = child.wait().map_err(|e| {
            CadreError::new(
                ErrorCode::Storage,
                format!("等待命令结束失败：{e}"),
                "重试；如果反复出现，检查系统资源",
            )
        })?;
        for p in pumps {
            let _ = p.join();
        }
        let (output_hash, output_tail) = {
            let c = col.lock().unwrap_or_else(|e| e.into_inner());
            (
                c.hasher.finalize().to_hex().to_string(),
                tail_chars(&c.tail),
            )
        };
        let stdout_json = copy.lock().unwrap_or_else(|e| e.into_inner()).json();
        Ok(ExecOutcome {
            sha,
            dirty,
            exit_code: exit_code_of(status),
            output_hash,
            output_tail,
            stdout_json,
        })
    }

    fn is_ancestor(
        &self,
        repo: &Path,
        base: &str,
        head: &str,
    ) -> std::result::Result<bool, String> {
        for s in [base, head] {
            if !is_hex_sha(s) {
                return Err(format!("`{s}` 不是完整的提交 sha"));
            }
        }
        for s in [base, head] {
            let spec = format!("{s}^{{commit}}");
            if git_in(repo, &["cat-file", "-e", &spec]).is_none() {
                return Err(format!("提交 {s} 不在项目仓库 {} 里", repo.display()));
            }
        }
        let st = Command::new("git")
            .arg("-C")
            .arg(repo)
            .args(["merge-base", "--is-ancestor", base, head])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map_err(|e| format!("无法执行 git：{e}"))?;
        match st.code() {
            Some(0) => Ok(true),
            Some(1) => Ok(false),
            c => Err(format!("git merge-base 异常退出（{c:?}）")),
        }
    }
}

/// 完整的十六进制提交 sha（SHA-1 40 位或 SHA-256 64 位）。
pub fn is_hex_sha(s: &str) -> bool {
    matches!(s.len(), 40 | 64) && s.bytes().all(|b| b.is_ascii_hexdigit())
}

#[derive(Default)]
struct Collector {
    hasher: blake3::Hasher,
    tail: Vec<u8>,
}

impl Collector {
    fn push(&mut self, chunk: &[u8]) {
        self.hasher.update(chunk);
        self.tail.extend_from_slice(chunk);
        if self.tail.len() > TAIL_BYTES * 2 {
            let cut = self.tail.len() - TAIL_BYTES;
            self.tail.drain(..cut);
        }
    }
}

/// 标准输出的完整副本（超过上限就放弃）。
#[derive(Default)]
pub struct StdoutCopy {
    buf: Vec<u8>,
    overflow: bool,
}

impl StdoutCopy {
    pub fn push(&mut self, chunk: &[u8]) {
        if self.overflow {
            return;
        }
        if self.buf.len() + chunk.len() > JSON_MAX_BYTES {
            self.overflow = true;
            self.buf = Vec::new();
            return;
        }
        self.buf.extend_from_slice(chunk);
    }

    /// 整体是 JSON 就返回它，包括根标量（`90`、`"x"`、`true`）和 `null`。
    pub fn json(&self) -> Option<serde_json::Value> {
        if self.overflow {
            return None;
        }
        let s = std::str::from_utf8(&self.buf).ok()?.trim();
        if s.is_empty() {
            return None;
        }
        serde_json::from_str(s).ok()
    }
}

fn pump<R: Read + Send + 'static>(
    mut src: R,
    mut sink: Box<dyn Write + Send>,
    col: Arc<Mutex<Collector>>,
    copy: Option<Arc<Mutex<StdoutCopy>>>,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let mut buf = [0u8; 8192];
        loop {
            match src.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let _ = sink.write_all(&buf[..n]);
                    let _ = sink.flush();
                    if let Ok(mut c) = col.lock() {
                        c.push(&buf[..n]);
                    }
                    if let Some(cp) = &copy
                        && let Ok(mut c) = cp.lock()
                    {
                        c.push(&buf[..n]);
                    }
                }
            }
        }
    })
}

/// 末尾 [`TAIL_CHARS`] 个字符。
pub fn tail_chars(bytes: &[u8]) -> String {
    let s = String::from_utf8_lossy(bytes);
    let total = s.chars().count();
    if total <= TAIL_CHARS {
        s.into_owned()
    } else {
        s.chars().skip(total - TAIL_CHARS).collect()
    }
}

fn exit_code_of(status: std::process::ExitStatus) -> i32 {
    if let Some(c) = status.code() {
        return c;
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(sig) = status.signal() {
            return 128 + sig;
        }
    }
    1
}
