//! 存储层：表结构、事件追加、哈希链、ID 发号。

use cadre_types::*;
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use serde_json::Value;

use crate::projection;

/// 创世事件的 `prev_hash`。
pub(crate) const GENESIS: &str = "0000000000000000000000000000000000000000000000000000000000000000";

/// 可以从 events 重放重建的投影表。`meta`（tick 游标等）不在其中。
pub(crate) const PROJECTION_TABLES: &[&str] = &[
    "goals",
    "commitments",
    "sessions",
    "leases",
    "checkpoints",
    "receipts",
    "claims",
    "messages",
    "decisions",
    "counters",
];

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS events (
    pos             INTEGER PRIMARY KEY AUTOINCREMENT,
    id              TEXT NOT NULL UNIQUE,
    stream          TEXT NOT NULL,
    seq             INTEGER NOT NULL,
    kind            TEXT NOT NULL,
    schema          INTEGER NOT NULL,
    actor           TEXT NOT NULL,
    epoch           INTEGER,
    causation       TEXT,
    idempotency_key TEXT,
    taint           TEXT NOT NULL,
    payload         TEXT NOT NULL,
    at              INTEGER NOT NULL,
    prev_hash       TEXT NOT NULL,
    hash            TEXT NOT NULL,
    UNIQUE (stream, seq)
);
CREATE INDEX IF NOT EXISTS events_idem ON events(idempotency_key) WHERE idempotency_key IS NOT NULL;
CREATE INDEX IF NOT EXISTS events_kind ON events(kind);
CREATE INDEX IF NOT EXISTS events_external ON events(
    json_extract(payload, '$.source'), json_extract(payload, '$.id')
) WHERE kind = 'external.observed';

CREATE TABLE IF NOT EXISTS goals (
    id TEXT PRIMARY KEY, num INTEGER NOT NULL, parent TEXT, status TEXT NOT NULL, data TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS commitments (
    id TEXT PRIMARY KEY, num INTEGER NOT NULL, goal TEXT NOT NULL, status TEXT NOT NULL, data TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS commitments_goal ON commitments(goal);
CREATE TABLE IF NOT EXISTS sessions (
    id TEXT PRIMARY KEY, num INTEGER NOT NULL, scope TEXT NOT NULL, status TEXT NOT NULL,
    token_hash TEXT NOT NULL UNIQUE, data TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS leases (
    scope TEXT PRIMARY KEY, session TEXT NOT NULL, epoch INTEGER NOT NULL,
    expires_at INTEGER NOT NULL, state TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS checkpoints (
    id TEXT PRIMARY KEY, num INTEGER NOT NULL, scope TEXT NOT NULL, data TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS checkpoints_scope ON checkpoints(scope, num);
CREATE TABLE IF NOT EXISTS receipts (
    id TEXT PRIMARY KEY, num INTEGER NOT NULL, scope TEXT NOT NULL, data TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS receipts_scope ON receipts(scope, num);
CREATE TABLE IF NOT EXISTS claims (
    id TEXT PRIMARY KEY, num INTEGER NOT NULL, commitment TEXT NOT NULL, data TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS messages (
    id TEXT PRIMARY KEY, num INTEGER NOT NULL, to_scope TEXT NOT NULL, consumed INTEGER NOT NULL,
    data TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS messages_to ON messages(to_scope, consumed, num);
CREATE TABLE IF NOT EXISTS decisions (
    id TEXT PRIMARY KEY, num INTEGER NOT NULL, scope TEXT NOT NULL, data TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS counters (prefix TEXT PRIMARY KEY, value INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
"#;

pub(crate) fn init_schema(conn: &Connection) -> Result<()> {
    conn.execute_batch(SCHEMA).st()?;
    conn.execute(
        "INSERT OR IGNORE INTO meta(key, value) VALUES ('schema_version', '1')",
        [],
    )
    .st()?;
    Ok(())
}

// ------------------------------------------------------------------ 错误

pub(crate) fn storage(e: impl std::fmt::Display) -> CadreError {
    CadreError::new(
        ErrorCode::Storage,
        format!("账本读写失败：{e}"),
        "稍后重试；反复出现时用 `cadre verify` 检查账本",
    )
}

pub(crate) trait SqlExt<T> {
    fn st(self) -> Result<T>;
}

impl<T> SqlExt<T> for rusqlite::Result<T> {
    fn st(self) -> Result<T> {
        self.map_err(storage)
    }
}

pub(crate) fn to_json<T: Serialize>(v: &T) -> Result<String> {
    serde_json::to_string(v).map_err(storage)
}

pub(crate) fn to_value<T: Serialize>(v: &T) -> Result<Value> {
    serde_json::to_value(v).map_err(storage)
}

/// 枚举的 snake_case 名，用作表里的状态列。
pub(crate) fn enum_str<T: Serialize>(v: &T) -> String {
    match serde_json::to_value(v) {
        Ok(Value::String(s)) => s,
        _ => String::new(),
    }
}

// ------------------------------------------------------------------ ID

/// `G-12` → 12。格式不对返回 0。
pub(crate) fn id_num(id: &str) -> i64 {
    id.split_once('-')
        .and_then(|(_, n)| n.parse().ok())
        .unwrap_or(0)
}

pub(crate) fn id_prefix(id: &str) -> &str {
    id.split_once('-').map(|(p, _)| p).unwrap_or("")
}

/// 按前缀发下一个号。发号本身不写库：创建对象的事件投影时会推进计数器。
pub(crate) fn next_id(conn: &Connection, prefix: &str) -> Result<Id> {
    let cur: Option<i64> = conn
        .query_row(
            "SELECT value FROM counters WHERE prefix = ?1",
            [prefix],
            |r| r.get(0),
        )
        .optional()
        .st()?;
    Ok(format!("{prefix}-{}", cur.unwrap_or(0) + 1))
}

/// 投影时推进计数器（取最大值，重放安全）。
pub(crate) fn bump_counter(conn: &Connection, id: &str) -> Result<()> {
    conn.execute(
        "INSERT INTO counters(prefix, value) VALUES (?1, ?2)
         ON CONFLICT(prefix) DO UPDATE SET value = max(value, excluded.value)",
        params![id_prefix(id), id_num(id)],
    )
    .st()?;
    Ok(())
}

pub(crate) fn random_bytes<const N: usize>() -> Result<[u8; N]> {
    let mut buf = [0u8; N];
    getrandom::fill(&mut buf).map_err(storage)?;
    Ok(buf)
}

fn new_ulid(now: Timestamp) -> Result<String> {
    let rand = u128::from_le_bytes(random_bytes::<16>()?);
    Ok(ulid::Ulid::from_parts(now.max(0) as u64, rand).to_string())
}

// ------------------------------------------------------------------ 事件

/// 内核保留的幂等键前缀：旧账本里外部事件用过 `external:<插件>:<事件 ID>`，调用方不能再用。
pub(crate) const RESERVED_KEY_PREFIX: &str = "external:";

/// payload 里记录请求指纹的字段名。
pub(crate) const REQUEST_HASH: &str = "request_hash";

/// 一次写入的幂等键和请求指纹。同一个键必须对应同一份请求内容。
pub(crate) struct Keyed {
    pub key: Option<String>,
    pub fp: String,
}

impl Keyed {
    pub fn none() -> Self {
        Self {
            key: None,
            fp: String::new(),
        }
    }

    /// 指纹 = blake3(kind、范围、请求内容)。范围是会话所在范围（主体直接写入时为空）。
    pub fn new<T: Serialize>(opts: &WriteOpts, kind: &str, scope: &str, input: &T) -> Result<Self> {
        let Some(key) = opts.idempotency_key.clone() else {
            return Ok(Self::none());
        };
        if key.starts_with(RESERVED_KEY_PREFIX) {
            return Err(crate::invalid(
                format!("幂等键 {key} 用了内核保留的前缀 {RESERVED_KEY_PREFIX}"),
                "换一个不以 external: 开头的幂等键（外部事件的去重键由内核管理）",
            ));
        }
        let body = to_json(&(kind, scope, input))?;
        Ok(Self {
            key: Some(key),
            fp: blake3::hash(body.as_bytes()).to_hex().to_string(),
        })
    }
}

/// 待追加的事件。`id`、`seq`、`at`、哈希由 [`append`] 填。
pub(crate) struct Draft {
    pub stream: Id,
    pub kind: &'static str,
    pub actor: Actor,
    pub epoch: Option<u64>,
    pub causation: Option<String>,
    pub idempotency_key: Option<String>,
    pub taint: Taint,
    pub payload: Value,
}

impl Draft {
    pub fn new(stream: impl Into<Id>, kind: &'static str, actor: &Actor, payload: Value) -> Self {
        Self {
            stream: stream.into(),
            kind,
            actor: actor.clone(),
            epoch: None,
            causation: None,
            idempotency_key: None,
            taint: Taint::Trusted,
            payload,
        }
    }
    pub fn epoch(mut self, epoch: Option<u64>) -> Self {
        self.epoch = epoch;
        self
    }
    pub fn caused_by(mut self, event: &Event) -> Self {
        self.causation = Some(event.id.clone());
        self
    }
    /// 带幂等键写入：键进事件，请求指纹进 payload（`request_hash`，随哈希链保护，重放不丢）。
    pub fn keyed(mut self, k: Keyed) -> Self {
        if k.key.is_some()
            && let Some(obj) = self.payload.as_object_mut()
        {
            obj.insert(REQUEST_HASH.into(), Value::String(k.fp));
        }
        self.idempotency_key = k.key;
        self
    }
    pub fn taint(mut self, taint: Taint) -> Self {
        self.taint = taint;
        self
    }
}

/// 参与哈希的字段：事件去掉 `hash`，字段顺序同 [`Event`]。
#[derive(Serialize)]
struct HashBody<'a> {
    id: &'a str,
    stream: &'a str,
    seq: u64,
    kind: &'a str,
    schema: u16,
    actor: &'a Actor,
    epoch: Option<u64>,
    causation: &'a Option<String>,
    idempotency_key: &'a Option<String>,
    taint: &'a Taint,
    payload: &'a Value,
    at: Timestamp,
    prev_hash: &'a str,
}

/// `hex(blake3(prev_hash + "\n" + json(事件去掉 hash)))`。
pub(crate) fn compute_hash(e: &Event) -> Result<String> {
    let body = HashBody {
        id: &e.id,
        stream: &e.stream,
        seq: e.seq,
        kind: &e.kind,
        schema: e.schema,
        actor: &e.actor,
        epoch: e.epoch,
        causation: &e.causation,
        idempotency_key: &e.idempotency_key,
        taint: &e.taint,
        payload: &e.payload,
        at: e.at,
        prev_hash: &e.prev_hash,
    };
    let json = to_json(&body)?;
    let mut h = blake3::Hasher::new();
    h.update(e.prev_hash.as_bytes());
    h.update(b"\n");
    h.update(json.as_bytes());
    Ok(h.finalize().to_hex().to_string())
}

/// 追加一条事件并立即更新投影（调用方负责事务）。
pub(crate) fn append(conn: &Connection, now: Timestamp, d: Draft) -> Result<Event> {
    let prev_hash: String = conn
        .query_row(
            "SELECT hash FROM events ORDER BY pos DESC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .optional()
        .st()?
        .unwrap_or_else(|| GENESIS.to_string());
    let last_seq: i64 = conn
        .query_row(
            "SELECT COALESCE(MAX(seq), 0) FROM events WHERE stream = ?1",
            [&d.stream],
            |r| r.get(0),
        )
        .st()?;
    let mut e = Event {
        id: new_ulid(now)?,
        stream: d.stream,
        seq: last_seq as u64 + 1,
        kind: d.kind.to_string(),
        schema: 1,
        actor: d.actor,
        epoch: d.epoch,
        causation: d.causation,
        idempotency_key: d.idempotency_key,
        taint: d.taint,
        payload: d.payload,
        at: now,
        prev_hash,
        hash: String::new(),
    };
    e.hash = compute_hash(&e)?;
    conn.execute(
        "INSERT INTO events(id, stream, seq, kind, schema, actor, epoch, causation,
                            idempotency_key, taint, payload, at, prev_hash, hash)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
        params![
            e.id,
            e.stream,
            e.seq as i64,
            e.kind,
            e.schema as i64,
            to_json(&e.actor)?,
            e.epoch.map(|x| x as i64),
            e.causation,
            e.idempotency_key,
            to_json(&e.taint)?,
            to_json(&e.payload)?,
            e.at,
            e.prev_hash,
            e.hash,
        ],
    )
    .st()?;
    projection::apply(conn, &e)?;
    Ok(e)
}

/// 库里存的原始事件行，解析前。
pub(crate) struct RawEvent {
    pub id: String,
    pub stream: String,
    pub seq: i64,
    pub kind: String,
    pub schema: i64,
    pub actor: String,
    pub epoch: Option<i64>,
    pub causation: Option<String>,
    pub idempotency_key: Option<String>,
    pub taint: String,
    pub payload: String,
    pub at: i64,
    pub prev_hash: String,
    pub hash: String,
}

pub(crate) const RAW_COLS: &str = "id, stream, seq, kind, schema, actor, epoch, causation, \
     idempotency_key, taint, payload, at, prev_hash, hash";

pub(crate) fn raw_from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<RawEvent> {
    Ok(RawEvent {
        id: r.get(0)?,
        stream: r.get(1)?,
        seq: r.get(2)?,
        kind: r.get(3)?,
        schema: r.get(4)?,
        actor: r.get(5)?,
        epoch: r.get(6)?,
        causation: r.get(7)?,
        idempotency_key: r.get(8)?,
        taint: r.get(9)?,
        payload: r.get(10)?,
        at: r.get(11)?,
        prev_hash: r.get(12)?,
        hash: r.get(13)?,
    })
}

impl RawEvent {
    pub fn decode(self) -> Result<Event> {
        let schema = u16::try_from(self.schema).map_err(|_| {
            storage(format!(
                "事件 {} 的 schema {} 超出 u16",
                self.id, self.schema
            ))
        })?;
        Ok(Event {
            id: self.id,
            stream: self.stream,
            seq: self.seq as u64,
            kind: self.kind,
            schema,
            actor: serde_json::from_str(&self.actor).map_err(storage)?,
            epoch: self.epoch.map(|x| x as u64),
            causation: self.causation,
            idempotency_key: self.idempotency_key,
            taint: serde_json::from_str(&self.taint).map_err(storage)?,
            payload: serde_json::from_str(&self.payload).map_err(storage)?,
            at: self.at,
            prev_hash: self.prev_hash,
            hash: self.hash,
        })
    }
}

pub(crate) fn all_raw_events(conn: &Connection) -> Result<Vec<RawEvent>> {
    let mut stmt = conn
        .prepare(&format!("SELECT {RAW_COLS} FROM events ORDER BY pos"))
        .st()?;
    let rows = stmt.query_map([], raw_from_row).st()?;
    rows.map(|r| r.st()).collect()
}

/// 重算整条哈希链，返回事件数。
pub(crate) fn verify_chain(conn: &Connection) -> Result<u64> {
    let mut prev = GENESIS.to_string();
    let mut n: u64 = 0;
    for raw in all_raw_events(conn)? {
        n += 1;
        let (id, stream, seq, kind) = (
            raw.id.clone(),
            raw.stream.clone(),
            raw.seq,
            raw.kind.clone(),
        );
        let bad = |why: &str| {
            CadreError::new(
                ErrorCode::Storage,
                format!("哈希链在第 {n} 个事件 {id}（{stream} #{seq}，{kind}）处断开：{why}"),
                "账本被改动过：从备份恢复，或导出事件逐条比对找出改动",
            )
        };
        if raw.prev_hash != prev {
            return Err(bad("prev_hash 接不上前一个事件"));
        }
        let stored = raw.hash.clone();
        let event = raw.decode().map_err(|_| bad("字段无法解析"))?;
        if compute_hash(&event)? != stored {
            return Err(bad("内容与哈希不符"));
        }
        prev = stored;
    }
    Ok(n)
}

// ------------------------------------------------------------------ meta

pub(crate) fn meta_get(conn: &Connection, key: &str) -> Result<Option<String>> {
    conn.query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| r.get(0))
        .optional()
        .st()
}

pub(crate) fn meta_set(conn: &Connection, key: &str, value: &str) -> Result<()> {
    conn.execute(
        "INSERT INTO meta(key, value) VALUES (?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![key, value],
    )
    .st()?;
    Ok(())
}
