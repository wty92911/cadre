//! 插件配置文件（协议 §8「插件配置」）。
//!
//! realm 级：账本旁边的 `plugins.toml`（例如 `~/.cadre/realms/personal/plugins.toml`），
//! `cadre serve --plugins <文件>` 可以换一个文件（例如放在项目里）。格式：
//!
//! ```toml
//! [[plugins]]
//! id = "github"                       # 插件 ID，由配置固定；plugin.describe 报的必须一致
//! command = "cadre-plugin-github"     # 可执行文件
//! args = ["--repo", "owner/name"]
//! credentials = ["GITHUB_TOKEN"]      # 凭据环境变量名：值从 serve 的环境里取，只发给这个插件
//! principals = ["my-login"]           # 负责人在这个平台上的账号
//! attests_principal = true            # 账号来自平台认证（可证明账号），默认 false
//! [plugins.env]                       # 可选：固定的非机密环境变量
//! LOG_LEVEL = "info"
//! ```
//!
//! 插件进程只拿到 `PATH`、`credentials` 列出的变量和 `env`；宿主的其他环境变量一概不继承。

use std::collections::BTreeMap;
use std::path::Path;

use cadre_types::*;
use serde::Deserialize;

use crate::PluginConfig;

/// `plugins.toml` 的内容。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginsFile {
    #[serde(default)]
    pub plugins: Vec<PluginEntry>,
}

/// 一个插件的登记项。
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginEntry {
    pub id: String,
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub credentials: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub principals: Vec<String>,
    #[serde(default)]
    pub attests_principal: bool,
}

fn bad(msg: impl Into<String>, fix: impl Into<String>) -> CadreError {
    CadreError::new(ErrorCode::InvalidInput, msg, fix)
}

impl PluginsFile {
    pub fn parse(text: &str) -> Result<Self> {
        let f: PluginsFile = toml::from_str(text).map_err(|e| {
            bad(
                format!("插件配置格式不对：{e}"),
                "对照协议 §8「插件配置」改 plugins.toml",
            )
        })?;
        let mut seen = std::collections::BTreeSet::new();
        for p in &f.plugins {
            if p.id.trim().is_empty() || p.command.trim().is_empty() {
                return Err(bad(
                    "插件配置缺 id 或 command",
                    "每个 [[plugins]] 都要写 id 和 command",
                ));
            }
            if !seen.insert(p.id.clone()) {
                return Err(bad(
                    format!("插件 ID {} 登记了两次", p.id),
                    "同一 realm 里插件 ID 唯一",
                ));
            }
        }
        Ok(f)
    }

    /// 解析成宿主配置。凭据的值从 `lookup`（通常是 serve 进程的环境变量）里取，缺了就报错。
    pub fn resolve(&self, lookup: impl Fn(&str) -> Option<String>) -> Result<Vec<PluginConfig>> {
        self.plugins
            .iter()
            .map(|p| {
                let mut env: Vec<(String, String)> = Vec::new();
                if let Some(path) = lookup("PATH") {
                    env.push(("PATH".into(), path));
                }
                for name in &p.credentials {
                    let v = lookup(name).ok_or_else(|| {
                        bad(
                            format!("插件 {} 需要的凭据 {name} 不在环境变量里", p.id),
                            format!("启动 serve 前设置 {name}，或从 plugins.toml 里去掉这个插件"),
                        )
                    })?;
                    env.push((name.clone(), v));
                }
                env.extend(p.env.iter().map(|(k, v)| (k.clone(), v.clone())));
                Ok(PluginConfig {
                    program: p.command.clone(),
                    args: p.args.clone(),
                    env,
                    trust: PluginTrust {
                        plugin: p.id.clone(),
                        principals: p.principals.clone(),
                        attests_principal: p.attests_principal,
                    },
                })
            })
            .collect()
    }
}

/// 读插件配置文件。文件不存在返回 None（没有配置插件）。
pub fn load_plugins(path: &Path) -> Result<Option<PluginsFile>> {
    match std::fs::read_to_string(path) {
        Ok(text) => PluginsFile::parse(&text).map(Some),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(bad(
            format!("读不了插件配置 {}：{e}", path.display()),
            "检查文件权限",
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_resolves_credentials_from_env() {
        let f = PluginsFile::parse(
            r#"
[[plugins]]
id = "github"
command = "cadre-plugin-github"
args = ["--repo", "o/n"]
credentials = ["GITHUB_TOKEN"]
principals = ["me"]
attests_principal = true
[plugins.env]
X = "1"
"#,
        )
        .unwrap();
        let env = |k: &str| match k {
            "PATH" => Some("/bin".to_string()),
            "GITHUB_TOKEN" => Some("t".to_string()),
            _ => None,
        };
        let cfg = f.resolve(env).unwrap();
        assert_eq!(cfg.len(), 1);
        assert_eq!(cfg[0].trust.plugin, "github");
        assert!(cfg[0].trust.attests_principal);
        assert_eq!(
            cfg[0].env,
            vec![
                ("PATH".into(), "/bin".into()),
                ("GITHUB_TOKEN".into(), "t".into()),
                ("X".into(), "1".into())
            ]
        );
        let missing = f.resolve(|_| None).unwrap_err();
        assert!(missing.message.contains("GITHUB_TOKEN"));
    }

    #[test]
    fn rejects_unknown_fields_and_duplicates() {
        assert!(PluginsFile::parse("[[plugins]]\nid='a'\ncommand='x'\ntoken='leak'\n").is_err());
        assert!(
            PluginsFile::parse(
                "[[plugins]]\nid='a'\ncommand='x'\n[[plugins]]\nid='a'\ncommand='y'\n"
            )
            .is_err()
        );
        assert!(PluginsFile::parse("").unwrap().plugins.is_empty());
    }
}
