//! 运行器、沙箱与调度循环。
//!
//! - [`Runner`]：把任意 agent CLI 接进来（M0：claude-code、codex 的 headless 模式）。
//! - [`sandbox`]：一次性沙箱（M0：git worktree）。
//! - [`dispatch`]：`cadre serve` 的调度循环：过期租约、给可派工的承诺开班次、执行班次上限。
//!
//! 行为规格见 docs/design/m0-spec.md §运行器与调度。

use std::collections::BTreeMap;
use std::env;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

use anyhow::Context;
use serde::{Deserialize, Serialize};

pub mod dispatch;
pub mod sandbox;

#[cfg(test)]
mod tests;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunnerInfo {
    pub id: String,
    pub families: Vec<String>,
    pub resume: bool,
    pub usage_reports: bool,
}

/// 启动一个席位会话所需的一切。
#[derive(Debug, Clone, PartialEq)]
pub struct SessionSpec {
    pub workdir: PathBuf,
    pub model: Option<String>,
    /// 组织协议 + 交接包 + 使用说明。
    pub prompt: String,
    /// 至少包含 CADRE_SESSION_TOKEN、CADRE_DB、PATH（含 cadre 二进制所在目录）。
    pub env: BTreeMap<String, String>,
    /// 运行器把原始输出写到这里，便于事后排查。
    pub log_path: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Usage {
    /// claude-code 不含缓存；codex 的 input_tokens 已含缓存读。
    pub input_tokens: u64,
    pub output_tokens: u64,
    /// 缓存读：claude 的 cache_read_input_tokens，codex 的 cached_input_tokens。
    #[serde(
        default,
        alias = "cache_read_input_tokens",
        alias = "cached_input_tokens"
    )]
    pub cache_read_tokens: u64,
    /// 缓存写：claude 的 cache_creation_input_tokens，codex 的 cache_write_input_tokens。
    #[serde(
        default,
        alias = "cache_creation_input_tokens",
        alias = "cache_write_input_tokens"
    )]
    pub cache_write_tokens: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub enum SessionExit {
    Exited { code: i32, usage: Option<Usage> },
    Killed,
}

pub trait RunningSession: Send {
    fn pid(&self) -> u32;
    /// 非阻塞：还在跑返回 None。
    fn try_wait(&mut self) -> anyhow::Result<Option<SessionExit>>;
    fn kill(&mut self) -> anyhow::Result<()>;
}

pub trait Runner: Send + Sync {
    fn info(&self) -> RunnerInfo;
    /// 本机是否可用（命令存在等）。
    fn available(&self) -> bool;
    fn start(&self, spec: &SessionSpec) -> anyhow::Result<Box<dyn RunningSession>>;
}

/// 按 id 取内置运行器：`claude-code`、`codex`、`script`（测试用：执行 CADRE_SCRIPT 指定的 shell 脚本）。
pub fn builtin(id: &str) -> Option<Box<dyn Runner>> {
    Some(Box::new(match id {
        "claude-code" => Builtin::Claude,
        "codex" => Builtin::Codex,
        "script" => Builtin::Script,
        _ => return None,
    }))
}

#[derive(Clone, Copy)]
enum Builtin {
    Claude,
    Codex,
    Script,
}

impl Builtin {
    fn program(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Script => "sh",
        }
    }

    fn command(self, spec: &SessionSpec) -> anyhow::Result<Command> {
        let mut cmd = Command::new(self.program());
        match self {
            Self::Claude => {
                cmd.args([
                    "-p",
                    &spec.prompt,
                    "--output-format",
                    "stream-json",
                    "--verbose",
                    "--permission-mode",
                    "bypassPermissions",
                ]);
                if let Some(model) = &spec.model {
                    cmd.args(["--model", model]);
                }
            }
            Self::Codex => {
                cmd.args([
                    "exec",
                    "--json",
                    "--dangerously-bypass-approvals-and-sandbox",
                ]);
                if let Some(model) = &spec.model {
                    cmd.args(["-m", model]);
                }
                cmd.arg(&spec.prompt);
            }
            Self::Script => {
                cmd.arg("-c").arg(
                    spec.env
                        .get("CADRE_SCRIPT")
                        .context("未指定 CADRE_SCRIPT")?,
                );
            }
        }
        Ok(cmd)
    }
}

impl Runner for Builtin {
    fn info(&self) -> RunnerInfo {
        let (id, families) = match self {
            Self::Claude => ("claude-code", vec!["claude".into()]),
            Self::Codex => ("codex", vec!["gpt".into()]),
            Self::Script => ("script", vec![]),
        };
        RunnerInfo {
            id: id.into(),
            families,
            resume: !matches!(self, Self::Script),
            usage_reports: !matches!(self, Self::Script),
        }
    }

    fn available(&self) -> bool {
        env::var_os("PATH").is_some_and(|paths| {
            env::split_paths(&paths).any(|dir| {
                let Ok(meta) = dir.join(self.program()).metadata() else {
                    return false;
                };
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    if meta.permissions().mode() & 0o111 == 0 {
                        return false;
                    }
                }
                meta.is_file()
            })
        })
    }

    fn start(&self, spec: &SessionSpec) -> anyhow::Result<Box<dyn RunningSession>> {
        let mut cmd = self.command(spec)?;
        if let Some(parent) = spec.log_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let log = File::create(&spec.log_path)?;
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }
        let child = cmd
            .current_dir(&spec.workdir)
            .envs(&spec.env)
            .stdin(Stdio::null())
            .stdout(log.try_clone()?)
            .stderr(log)
            .spawn()
            .with_context(|| format!("启动 {} 失败", self.program()))?;
        Ok(Box::new(Process {
            child,
            runner: *self,
            log_path: spec.log_path.clone(),
            exit: None,
        }))
    }
}

struct Process {
    child: Child,
    runner: Builtin,
    log_path: PathBuf,
    exit: Option<SessionExit>,
}

// stderr 和事件共用日志。忽略诊断行，最后一条结果事件为准。
fn read_usage(path: &Path, runner: Builtin) -> Option<Usage> {
    let kind = match runner {
        Builtin::Claude => "result",
        Builtin::Codex => "turn.completed",
        Builtin::Script => return None,
    };
    let mut usage = None;
    for line in BufReader::new(File::open(path).ok()?)
        .split(b'\n')
        .map_while(Result::ok)
    {
        if let Ok(event) = serde_json::from_slice::<serde_json::Value>(&line)
            && event["type"] == kind
        {
            usage = Usage::deserialize(&event["usage"]).ok();
        }
    }
    usage
}

impl RunningSession for Process {
    fn pid(&self) -> u32 {
        self.child.id()
    }

    fn try_wait(&mut self) -> anyhow::Result<Option<SessionExit>> {
        if self.exit.is_none()
            && let Some(status) = self.child.try_wait()?
        {
            self.exit = Some(SessionExit::Exited {
                code: status.code().unwrap_or(-1),
                usage: read_usage(&self.log_path, self.runner),
            });
        }
        Ok(self.exit.clone())
    }

    fn kill(&mut self) -> anyhow::Result<()> {
        if self.try_wait()?.is_some() {
            return Ok(());
        }
        // 一起终止 CLI 启动的 shell 和测试命令，避免回收后仍有人写 worktree。
        #[cfg(unix)]
        {
            // SAFETY: spawn 时为子进程建立了独立进程组，且这里尚未 wait 回收其 PID。
            if unsafe { libc::killpg(self.pid() as libc::pid_t, libc::SIGKILL) } == -1 {
                let err = std::io::Error::last_os_error();
                if err.raw_os_error() != Some(libc::ESRCH) {
                    return Err(err.into());
                }
            }
        }
        #[cfg(not(unix))]
        self.child.kill()?;
        self.child.wait()?;
        self.exit = Some(SessionExit::Killed);
        Ok(())
    }
}
