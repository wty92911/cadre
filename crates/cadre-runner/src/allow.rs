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
    pub mcp: Section,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Section {
    #[serde(default)]
    pub allow: Vec<String>,
}

impl Allowlist {
    /// 读 `<repo>/.cadre/runner.toml`；没有这个文件就是空白名单。
    pub fn load(repo: &Path) -> anyhow::Result<Self> {
        let path = repo.join(CONFIG_PATH);
        match std::fs::read_to_string(&path) {
            Ok(text) => {
                toml::from_str(&text).with_context(|| format!("{} 格式不对", path.display()))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e).with_context(|| format!("读取 {} 失败", path.display())),
        }
    }

    pub fn env_allowed(&self, runner_env: &[&str], name: &str) -> bool {
        BASE_ENV
            .iter()
            .chain(runner_env)
            .copied()
            .chain(self.env.allow.iter().map(String::as_str))
            .any(|p| matches(p, name))
    }

    pub fn mcp_allowed(&self, name: &str) -> bool {
        name == CADRE_MCP || self.mcp.allow.iter().any(|p| matches(p, name))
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

fn home(env: &BTreeMap<String, String>) -> Option<PathBuf> {
    env.get("HOME").map(PathBuf::from)
}

fn read_json(path: &Path) -> Option<serde_json::Value> {
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

/// claude-code 的 MCP 配置：cadre 自己，加上白名单里点名、且能在 claude 配置里找到定义的服务。
/// 定义按 用户级 → 项目级（~/.claude.json 的 projects）→ 仓库 .mcp.json 的顺序查，后者覆盖前者。
pub(crate) fn claude_mcp_config(
    allow: &Allowlist,
    env: &BTreeMap<String, String>,
    workdir: &Path,
) -> serde_json::Value {
    let mut servers = serde_json::Map::new();
    if !allow.mcp.allow.is_empty() {
        let user = env
            .get("CLAUDE_CONFIG_DIR")
            .map(|d| Path::new(d).join(".claude.json"))
            .or_else(|| home(env).map(|h| h.join(".claude.json")));
        let user = user.and_then(|p| read_json(&p));
        let mut sources = Vec::new();
        if let Some(user) = &user {
            sources.push(user["mcpServers"].clone());
            sources
                .push(user["projects"][workdir.to_string_lossy().as_ref()]["mcpServers"].clone());
        }
        if let Some(project) = read_json(&workdir.join(".mcp.json")) {
            sources.push(project["mcpServers"].clone());
        }
        for source in sources {
            if let serde_json::Value::Object(map) = source {
                for (name, def) in map {
                    if name != CADRE_MCP && allow.mcp_allowed(&name) {
                        servers.insert(name, def);
                    }
                }
            }
        }
    }
    let mut cadre_env = serde_json::Map::new();
    for key in ["CADRE_SESSION_TOKEN", "CADRE_DB"] {
        if let Some(v) = env.get(key) {
            cadre_env.insert(key.into(), v.clone().into());
        }
    }
    servers.insert(
        CADRE_MCP.into(),
        serde_json::json!({
            "command": cadre_bin(env),
            "args": ["mcp"],
            "env": cadre_env,
        }),
    );
    serde_json::json!({ "mcpServers": servers })
}

/// codex 的 MCP 处理：codex 没有 strict 模式，所以列出它配置里的服务，白名单外的逐个 `enabled=false`，
/// 再用 `-c` 挂上 cadre。令牌不进命令行，靠 `env_vars` 从会话环境转给 cadre。
pub(crate) fn codex_mcp_args(
    allow: &Allowlist,
    env: &BTreeMap<String, String>,
    workdir: &Path,
) -> Vec<String> {
    let codex_home = env
        .get("CODEX_HOME")
        .map(PathBuf::from)
        .or_else(|| home(env).map(|h| h.join(".codex")));
    let mut names = std::collections::BTreeSet::new();
    for path in codex_home
        .map(|h| h.join("config.toml"))
        .into_iter()
        .chain([workdir.join(".codex/config.toml")])
    {
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        if let Ok(t) = text.parse::<toml::Table>()
            && let Some(toml::Value::Table(servers)) = t.get("mcp_servers")
        {
            names.extend(servers.keys().cloned());
        }
    }
    let mut args = Vec::new();
    for name in names {
        if name != CADRE_MCP && !allow.mcp_allowed(&name) {
            args.push("-c".into());
            args.push(format!("mcp_servers.{}.enabled=false", toml_key(&name)));
        }
    }
    let bin = cadre_bin(env).to_string_lossy().into_owned();
    for kv in [
        format!(
            "mcp_servers.{CADRE_MCP}.command={}",
            toml::Value::String(bin)
        ),
        format!("mcp_servers.{CADRE_MCP}.args=[\"mcp\"]"),
        format!("mcp_servers.{CADRE_MCP}.env_vars=[\"CADRE_SESSION_TOKEN\",\"CADRE_DB\"]"),
    ] {
        args.push("-c".into());
        args.push(kv);
    }
    args
}

fn toml_key(name: &str) -> String {
    if !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        name.into()
    } else {
        toml::Value::String(name.into()).to_string()
    }
}
