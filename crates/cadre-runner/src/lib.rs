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

pub mod allow;
pub mod dispatch;
pub mod sandbox;
mod secrets;

pub use allow::Allowlist;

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
    /// 这些显式给出的变量总会传给会话；父进程的其他变量按 `allow` 过滤（AUT-6）。
    pub env: BTreeMap<String, String>,
    /// 项目白名单：额外放行的环境变量和 MCP 服务。
    pub allow: Allowlist,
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
    /// 美元成本：claude 结果事件里的 total_cost_usd；codex 不给，为 None（不估算）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<f64>,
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
    /// 主进程结束后，确认它的整个进程组都已退出（残留的后台子进程会被终止）。
    /// 返回 Err 表示无法确认，调用方不得抢救现场。
    fn ensure_group_stopped(&mut self) -> anyhow::Result<()> {
        Ok(())
    }
}

/// 进程组 `pgid` 里是否还有进程。
#[cfg(unix)]
pub(crate) fn group_alive(pgid: u32) -> anyhow::Result<bool> {
    // SAFETY: 信号 0 只做存在性检查，不影响目标进程。
    if unsafe { libc::killpg(pgid as libc::pid_t, 0) } == 0 {
        return Ok(true);
    }
    let err = std::io::Error::last_os_error();
    match err.raw_os_error() {
        Some(libc::ESRCH) => Ok(false),
        // 组里还有进程，只是不归我们管（或是僵尸），按仍在算。
        Some(libc::EPERM) => Ok(true),
        _ => Err(err.into()),
    }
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

    /// 运行器自身登录和配置要用的变量，在基础白名单之外放行。
    fn runner_env(self) -> &'static [&'static str] {
        match self {
            Self::Claude => &["ANTHROPIC_*", "CLAUDE_CONFIG_DIR"],
            Self::Codex => &["OPENAI_*", "CODEX_HOME"],
            Self::Script => &[],
        }
    }

    /// 白名单过滤后的环境，还没换成会话私有的运行器配置目录。
    fn base_env(self, spec: &SessionSpec) -> BTreeMap<String, String> {
        spec.allow
            .session_env(self.runner_env(), env::vars(), &spec.env)
    }

    fn session_env(self, spec: &SessionSpec) -> BTreeMap<String, String> {
        let mut env = self.base_env(spec);
        if matches!(self, Self::Codex) {
            env.insert(
                "CODEX_HOME".into(),
                Self::codex_home_path(spec).to_string_lossy().into_owned(),
            );
        }
        env
    }

    /// codex 的会话私有配置目录，放在日志旁（沙箱外），隔离用户级和项目级的配置层。
    fn codex_home_path(spec: &SessionSpec) -> PathBuf {
        spec.log_path.with_extension("codex-home")
    }

    /// claude-code 的 MCP 配置文件放在日志旁边（沙箱外），里面有会话令牌，只给本人读。
    fn mcp_config_path(spec: &SessionSpec) -> PathBuf {
        spec.log_path.with_extension("mcp.json")
    }

    fn command(self, spec: &SessionSpec) -> anyhow::Result<Command> {
        let mut cmd = Command::new(self.program());
        let session_env = self.session_env(spec);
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
                    "--strict-mcp-config",
                    "--mcp-config",
                ]);
                cmd.arg(Self::mcp_config_path(spec));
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
        cmd.env_clear().envs(&session_env);
        Ok(cmd)
    }

    /// 写好运行器的 MCP 配置，并用运行器自己能给出的解析结果核对服务集合；不一致就拒绝启动。
    fn prepare_mcp(self, spec: &SessionSpec) -> anyhow::Result<()> {
        match self {
            Self::Claude => self.write_mcp_config(spec),
            Self::Codex => {
                self.write_codex_home(spec)?;
                self.check_codex(spec)
            }
            Self::Script => Ok(()),
        }
    }

    fn write_mcp_config(self, spec: &SessionSpec) -> anyhow::Result<()> {
        let config = allow::claude_mcp_config(&spec.allow, &self.session_env(spec));
        let path = Self::mcp_config_path(spec);
        write_private(&path, &serde_json::to_vec_pretty(&config)?)
            .with_context(|| format!("写 MCP 配置 {} 失败", path.display()))?;
        allow::check_claude_config(&spec.allow, &path)
    }

    fn write_codex_home(self, spec: &SessionSpec) -> anyhow::Result<()> {
        let base = self.base_env(spec);
        let user_home = allow::user_codex_home(&base);
        let env = self.session_env(spec);
        let config = allow::codex_config(&spec.allow, &env, user_home.as_deref(), &spec.workdir)?;
        let home = Self::codex_home_path(spec);
        remove_stale(&home)?;
        let mut dir = std::fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            dir.mode(0o700);
        }
        dir.create(&home)
            .with_context(|| format!("建 codex 配置目录 {} 失败", home.display()))?;
        write_private(&home.join("config.toml"), config.to_string().as_bytes())?;
        // 登录态沿用用户的：只链接 auth.json，不带其他配置。
        #[cfg(unix)]
        if let Some(auth) = user_home
            .map(|h| h.join("auth.json"))
            .filter(|a| a.is_file())
        {
            std::os::unix::fs::symlink(auth, home.join("auth.json"))?;
        }
        Ok(())
    }

    fn check_codex(self, spec: &SessionSpec) -> anyhow::Result<()> {
        let env = self.session_env(spec);
        let mut child = Command::new(self.program())
            .args(["mcp", "list", "--json"])
            .env_clear()
            .envs(&env)
            .current_dir(&spec.workdir)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .context("启动 codex mcp list 失败，无法核对 MCP 服务")?;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while child.try_wait()?.is_none() {
            if std::time::Instant::now() > deadline {
                let _ = child.kill();
                let _ = child.wait();
                anyhow::bail!("codex mcp list 超时，无法核对 MCP 服务，拒绝启动");
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let out = child.wait_with_output()?;
        anyhow::ensure!(
            out.status.success(),
            "codex mcp list 失败（{}），拒绝启动：{}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        );
        allow::check_codex_listing(&spec.allow, &env, &out.stdout)
    }
}

/// 删掉同名的旧文件、旧目录或符号链接（不跟随链接）。
fn remove_stale(path: &Path) -> std::io::Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => std::fs::remove_dir_all(path),
        Ok(_) => std::fs::remove_file(path),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

/// 先清掉旧文件，再独占创建、权限 0600 地写入（里面可能有令牌）。
fn write_private(path: &Path, bytes: &[u8]) -> anyhow::Result<()> {
    use std::io::Write;
    remove_stale(path)?;
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    opts.open(path)?.write_all(bytes)?;
    Ok(())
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
        self.prepare_mcp(spec)?;
        let log = File::create(&spec.log_path)?;
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }
        let child = cmd
            .current_dir(&spec.workdir)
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
            usage = Usage::deserialize(&event["usage"]).ok().map(|u| Usage {
                cost_usd: event["total_cost_usd"].as_f64(),
                ..u
            });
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

    fn ensure_group_stopped(&mut self) -> anyhow::Result<()> {
        anyhow::ensure!(self.exit.is_some(), "主进程仍在运行");
        #[cfg(unix)]
        {
            // 主进程已回收，但同组的后台子进程可能还在写 worktree（审计 001 第 9 项）。
            // 组里还有进程时内核不会把这个号分给新进程，所以按组号发信号仍指向同一组。
            let pgid = self.pid();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while group_alive(pgid)? {
                anyhow::ensure!(
                    std::time::Instant::now() < deadline,
                    "进程组 {pgid} 在限时内没有全部退出"
                );
                // SAFETY: 见上；ESRCH 表示组已空。
                unsafe { libc::killpg(pgid as libc::pid_t, libc::SIGKILL) };
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        }
        Ok(())
    }
}
