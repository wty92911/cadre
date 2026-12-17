//! 调用上下文：账本路径、会话令牌、幂等键。

use std::path::{Path, PathBuf};
use std::sync::Arc;

use cadre_kernel::{Kernel, KernelConfig, SessionToken};
use cadre_types::{Session, SystemClock, WriteOpts};

use crate::output::{CliError, CliResult};

pub const TOKEN_ENV: &str = "CADRE_SESSION_TOKEN";
pub const DB_ENV: &str = "CADRE_DB";
/// serve 派班时写入：本班截止时间（毫秒 Unix 时间戳）。
pub const SHIFT_DEADLINE_ENV: &str = "CADRE_SHIFT_DEADLINE";

#[derive(Debug, Clone)]
pub struct Ctx {
    pub db: PathBuf,
    pub token: Option<SessionToken>,
    pub idem: Option<String>,
}

/// 默认账本：`~/.cadre/realms/personal/ledger.db`。
pub fn default_db() -> PathBuf {
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    home.join(".cadre")
        .join("realms")
        .join("personal")
        .join("ledger.db")
}

impl Ctx {
    pub fn from_env(db: Option<PathBuf>, idem: Option<String>) -> Ctx {
        let db = db.unwrap_or_else(default_db);
        let db = std::path::absolute(&db).unwrap_or(db);
        let token = std::env::var(TOKEN_ENV)
            .ok()
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty())
            .map(SessionToken);
        Ctx { db, token, idem }
    }

    /// realm 名：账本放在 `realms/<名字>/` 下时取这个名字，否则是 personal。
    pub fn realm(&self) -> String {
        let dir = self.db.parent();
        let realms = dir.and_then(Path::parent).and_then(Path::file_name);
        if realms.is_some_and(|n| n == "realms")
            && let Some(name) = dir.and_then(Path::file_name)
        {
            return name.to_string_lossy().into_owned();
        }
        "personal".to_string()
    }

    /// 打开账本（不存在就建，包括目录）。每次调用都重新打开：SQLite WAL 允许多进程并发。
    pub fn kernel(&self) -> CliResult<Kernel> {
        if let Some(parent) = self.db.parent() {
            std::fs::create_dir_all(parent).map_err(|e| {
                CliError::io(
                    format!("无法创建账本目录 {}：{e}", parent.display()),
                    "检查目录权限，或用 --db / CADRE_DB 指定一个可写的位置",
                )
            })?;
        }
        let config = KernelConfig {
            realm: self.realm(),
            ..KernelConfig::default()
        };
        Ok(Kernel::open(&self.db, config, Arc::new(SystemClock))?)
    }

    pub fn need_token(&self) -> CliResult<&SessionToken> {
        self.token.as_ref().ok_or_else(no_token)
    }

    /// 取令牌并换出会话。
    pub fn session(&self, kernel: &Kernel) -> CliResult<(SessionToken, Session)> {
        let token = self.need_token()?.clone();
        let session = kernel.authenticate(&token)?;
        Ok((token, session))
    }

    pub fn opts(&self) -> WriteOpts {
        WriteOpts {
            idempotency_key: self.idem.clone(),
        }
    }
}

pub fn no_token() -> CliError {
    CliError::new(
        "NO_TOKEN",
        format!("这个命令要以会话身份执行，但没有找到环境变量 {TOKEN_ENV}"),
        "先用 `cadre join --seat operator --scope <承诺ID>` 取得令牌，再 `export CADRE_SESSION_TOKEN=<令牌>`",
    )
}
