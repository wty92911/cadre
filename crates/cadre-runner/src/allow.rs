//! 受信模式的过渡护栏（AUT-6）：会话只拿到白名单里的环境变量和 MCP 服务。
//!
//! 项目在自己仓库的 `.cadre/runner.toml` 里追加白名单，格式见 docs/design/04-protocol.md §7。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::Context;
use serde::Deserialize;

/// 项目白名单在仓库里的位置。
pub const CONFIG_PATH: &str = ".cadre/runner.toml";

/// 任何会话都保留的基础变量。结尾的 `*` 表示前缀匹配。
pub const BASE_ENV: &[&str] = &[
    "PATH",
    "HOME",
    "USER",
    "LOGNAME",
    "SHELL",
    "TMPDIR",
    "TERM",
    "TZ",
    "LANG",
    "LANGUAGE",
    "LC_*",
    "CADRE_*",
    // 推分支是会话唯一的产出通道（协议 §7），推送靠 ssh-agent；受信模式下越权推送由分支保护兜底。
    "SSH_AUTH_SOCK",
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "NO_PROXY",
    "ALL_PROXY",
    "http_proxy",
    "https_proxy",
    "no_proxy",
    "all_proxy",
];

/// cadre 自己的 MCP 服务名，总是挂载，不受白名单影响。
pub const CADRE_MCP: &str = "cadre";

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Allowlist {
    #[serde(default)]
    pub env: Section,
    #[serde(default)]
    pub mcp: McpSection,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Section {
    #[serde(default)]
    pub allow: Vec<String>,
}

/// 放行的 MCP 服务：名字连同完整定义都写在白名单里，这是定义的唯一来源（审计 001 第 4 项）。
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct McpSection {
    #[serde(default)]
    pub servers: BTreeMap<String, McpServer>,
}

/// 一个 stdio MCP 服务的完整定义。
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct McpServer {
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    /// 从会话环境转给服务的变量名；变量本身也得在 `[env]` 里放行。
    #[serde(default)]
    pub env_vars: Vec<String>,
}

impl Allowlist {
    /// 读 `<repo>/.cadre/runner.toml`；没有这个文件就是空白名单。
    pub fn load(repo: &Path) -> anyhow::Result<Self> {
        let path = repo.join(CONFIG_PATH);
        let allow: Self = match std::fs::read_to_string(&path) {
            Ok(text) => {
                toml::from_str(&text).with_context(|| format!("{} 格式不对", path.display()))?
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Self::default(),
            Err(e) => return Err(e).with_context(|| format!("读取 {} 失败", path.display())),
        };
        allow
            .validate()
            .with_context(|| format!("{} 格式不对", path.display()))?;
        Ok(allow)
    }

    fn validate(&self) -> anyhow::Result<()> {
        for (name, def) in &self.mcp.servers {
            anyhow::ensure!(name != CADRE_MCP, "MCP 服务名 {CADRE_MCP} 是保留的");
            anyhow::ensure!(
                !name.is_empty()
                    && name
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.')),
                "MCP 服务名 {name:?} 只能用字母、数字、_、-、."
            );
            anyhow::ensure!(!def.command.is_empty(), "MCP 服务 {name} 没写 command");
        }
        Ok(())
    }

    pub fn env_allowed(&self, runner_env: &[&str], name: &str) -> bool {
        BASE_ENV
            .iter()
            .chain(runner_env)
            .copied()
            .chain(self.env.allow.iter().map(String::as_str))
            .any(|p| matches(p, name))
    }

    /// 会话里应当启用的全部 MCP 服务名：cadre 加白名单里定义的。
    pub fn mcp_names(&self) -> std::collections::BTreeSet<String> {
        std::iter::once(CADRE_MCP.to_owned())
            .chain(self.mcp.servers.keys().cloned())
            .collect()
    }

    /// 会话的完整环境：父进程里白名单内的变量，加上调度器显式给的（后者优先）。
    pub fn session_env(
        &self,
        runner_env: &[&str],
        parent: impl IntoIterator<Item = (String, String)>,
        explicit: &BTreeMap<String, String>,
    ) -> BTreeMap<String, String> {
        let mut env: BTreeMap<_, _> = parent
            .into_iter()
            .filter(|(k, _)| self.env_allowed(runner_env, k))
            .collect();
        env.extend(explicit.clone());
        env
    }
}

fn matches(pattern: &str, name: &str) -> bool {
    match pattern.strip_suffix('*') {
        Some(prefix) => name.starts_with(prefix),
        None => pattern == name,
    }
}

/// 在会话 PATH 里找 cadre 二进制（调度器把它的目录放在最前面）；找不到就交给 PATH 解析。
pub(crate) fn cadre_bin(env: &BTreeMap<String, String>) -> PathBuf {
    env.get("PATH")
        .and_then(|p| {
            std::env::split_paths(p)
                .map(|d| d.join("cadre"))
                .find(|c| c.is_file())
        })
        .unwrap_or_else(|| "cadre".into())
}

fn cadre_server(env: &BTreeMap<String, String>) -> McpServer {
    McpServer {
        command: cadre_bin(env).to_string_lossy().into_owned(),
        args: vec!["mcp".into()],
        env_vars: vec!["CADRE_SESSION_TOKEN".into(), "CADRE_DB".into()],
    }
}

/// 会话应当启用的全部服务：白名单里的，加上 cadre 自己（同名以 cadre 为准）。
fn expected_servers(
    allow: &Allowlist,
    env: &BTreeMap<String, String>,
) -> BTreeMap<String, McpServer> {
    let mut servers = allow.mcp.servers.clone();
    servers.insert(CADRE_MCP.into(), cadre_server(env));
    servers
}

/// claude-code 的 MCP 配置：配合 `--strict-mcp-config`，会话只有这里列出的服务。
/// 定义只取白名单，不读 `~/.claude.json` 和工作树的 `.mcp.json`；变量值从会话环境取，所以文件要 0600。
pub(crate) fn claude_mcp_config(
    allow: &Allowlist,
    env: &BTreeMap<String, String>,
) -> serde_json::Value {
    let servers: serde_json::Map<_, _> = expected_servers(allow, env)
        .into_iter()
        .map(|(name, def)| {
            let vars: serde_json::Map<_, _> = def
                .env_vars
                .iter()
                .filter_map(|k| Some((k.clone(), env.get(k)?.clone().into())))
                .collect();
            let value = serde_json::json!({
                "command": def.command,
                "args": def.args,
                "env": vars,
            });
            (name, value)
        })
        .collect();
    serde_json::json!({ "mcpServers": servers })
}

/// 核对 claude 配置文件里的服务集合。claude 没有不连服务就能列出解析结果的命令，
/// 只能把写出去的文件读回来核对，再靠 `--strict-mcp-config` 保证不加载别处的定义。
pub(crate) fn check_claude_config(allow: &Allowlist, path: &Path) -> anyhow::Result<()> {
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("读回 MCP 配置 {} 失败", path.display()))?;
    let value: serde_json::Value = serde_json::from_str(&text)?;
    let names: std::collections::BTreeSet<String> = value["mcpServers"]
        .as_object()
        .map(|m| m.keys().cloned().collect())
        .unwrap_or_default();
    anyhow::ensure!(
        names == allow.mcp_names(),
        "MCP 配置里的服务 {names:?} 与白名单 {:?} 不一致，拒绝启动",
        allow.mcp_names()
    );
    Ok(())
}

/// 用户原来的 codex 配置目录（会话私有目录之外）。
pub(crate) fn user_codex_home(env: &BTreeMap<String, String>) -> Option<PathBuf> {
    env.get("CODEX_HOME")
        .map(PathBuf::from)
        .or_else(|| env.get("HOME").map(|h| Path::new(h).join(".codex")))
}

/// 会话私有 `CODEX_HOME` 里的 config.toml：沿用用户配置里与 MCP、信任无关的设置（模型、提供方等），
/// 去掉全部 `mcp_servers`、项目信任和项目根标记，只写白名单里的服务；工作目录显式标为不受信，
/// 这样 codex 不会加载工作树及其上级目录的 `.codex/config.toml`（审计 001 第 4 项）。
pub(crate) fn codex_config(
    allow: &Allowlist,
    env: &BTreeMap<String, String>,
    user_home: Option<&Path>,
    workdir: &Path,
) -> anyhow::Result<toml::Table> {
    let mut config = match user_home.map(|h| h.join("config.toml")) {
        Some(path) => match std::fs::read_to_string(&path) {
            Ok(text) => text
                .parse::<toml::Table>()
                .with_context(|| format!("{} 格式不对", path.display()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => toml::Table::new(),
            Err(e) => return Err(e).with_context(|| format!("读取 {} 失败", path.display())),
        },
        None => toml::Table::new(),
    };
    for key in [
        "mcp_servers",
        "projects",
        "project_root_markers",
        "profile",
        "profiles",
    ] {
        config.remove(key);
    }
    let mut servers = toml::Table::new();
    for (name, def) in expected_servers(allow, env) {
        let mut t = toml::Table::new();
        t.insert("command".into(), def.command.into());
        t.insert("args".into(), def.args.into());
        t.insert("env_vars".into(), def.env_vars.into());
        servers.insert(name, t.into());
    }
    config.insert("mcp_servers".into(), servers.into());
    let mut projects = toml::Table::new();
    for dir in [workdir.to_path_buf(), workdir.canonicalize()?] {
        let mut trust = toml::Table::new();
        trust.insert("trust_level".into(), "untrusted".into());
        projects.insert(dir.to_string_lossy().into_owned(), trust.into());
    }
    config.insert("projects".into(), projects.into());
    Ok(config)
}

/// 用 `codex mcp list --json` 让 codex 自己解析配置，核对实际启用的服务和白名单完全一致：
/// 名字集合相同，每个服务的 command、args 与白名单定义相同。不一致就拒绝启动。
pub(crate) fn check_codex_listing(
    allow: &Allowlist,
    env: &BTreeMap<String, String>,
    listing: &[u8],
) -> anyhow::Result<()> {
    let listed: Vec<serde_json::Value> =
        serde_json::from_slice(listing).context("codex mcp list --json 的输出读不懂")?;
    let expected = expected_servers(allow, env);
    let mut enabled = BTreeMap::new();
    for server in &listed {
        if server["enabled"] != serde_json::Value::Bool(false) {
            let name = server["name"].as_str().unwrap_or_default().to_owned();
            enabled.insert(name, &server["transport"]);
        }
    }
    let names: std::collections::BTreeSet<_> = enabled.keys().cloned().collect();
    let want: std::collections::BTreeSet<_> = expected.keys().cloned().collect();
    anyhow::ensure!(
        names == want,
        "codex 实际启用的 MCP 服务 {names:?} 与白名单 {want:?} 不一致，拒绝启动"
    );
    for (name, def) in &expected {
        let t = enabled[name];
        let args: Vec<&str> = t["args"]
            .as_array()
            .map(|a| a.iter().filter_map(|v| v.as_str()).collect())
            .unwrap_or_default();
        anyhow::ensure!(
            t["command"].as_str() == Some(def.command.as_str()) && args == def.args,
            "codex 解析出的 MCP 服务 {name} 定义与白名单不同，拒绝启动"
        );
    }
    Ok(())
}
