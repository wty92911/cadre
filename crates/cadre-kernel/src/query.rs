//! 投影表的读写。读函数都接受 `&Connection`（事务也可以）。

use cadre_types::*;
use rusqlite::{Connection, OptionalExtension, Params, params};
use serde::de::DeserializeOwned;

use crate::store::{RAW_COLS, SqlExt, enum_str, id_num, raw_from_row, storage, to_json};

pub(crate) fn not_found(what: &str, id: &str) -> CadreError {
    CadreError::new(
        ErrorCode::NotFound,
        format!("没有{what} {id}"),
        "用 `cadre status` 看现有的目标和承诺，或 `cadre show <id>` 确认 ID",
    )
}

fn parse<T: DeserializeOwned>(data: &str) -> Result<T> {
    serde_json::from_str(data).map_err(storage)
}

fn get<T: DeserializeOwned>(conn: &Connection, table: &str, id: &str) -> Result<Option<T>> {
    let data: Option<String> = conn
        .query_row(
            &format!("SELECT data FROM {table} WHERE id = ?1"),
            [id],
            |r| r.get(0),
        )
        .optional()
        .st()?;
    data.map(|d| parse(&d)).transpose()
}

fn list<T: DeserializeOwned, P: Params>(conn: &Connection, sql: &str, p: P) -> Result<Vec<T>> {
    let mut stmt = conn.prepare_cached(sql).st()?;
    let rows = stmt.query_map(p, |r| r.get::<_, String>(0)).st()?;
    rows.map(|r| r.st().and_then(|d| parse(&d))).collect()
}

// ------------------------------------------------------------------ 目标

pub(crate) fn find_goal(conn: &Connection, id: &str) -> Result<Option<Goal>> {
    get(conn, "goals", id)
}

pub(crate) fn goal(conn: &Connection, id: &str) -> Result<Goal> {
    find_goal(conn, id)?.ok_or_else(|| not_found("目标", id))
}

pub(crate) fn goals(conn: &Connection) -> Result<Vec<Goal>> {
    list(conn, "SELECT data FROM goals ORDER BY num", [])
}

pub(crate) fn put_goal(conn: &Connection, g: &Goal) -> Result<()> {
    conn.execute(
        "INSERT INTO goals(id, num, parent, status, data) VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(id) DO UPDATE SET status = excluded.status, data = excluded.data",
        params![
            g.id,
            id_num(&g.id),
            g.parent,
            enum_str(&g.status),
            to_json(g)?
        ],
    )
    .st()?;
    Ok(())
}

// ------------------------------------------------------------------ 承诺

pub(crate) fn find_commitment(conn: &Connection, id: &str) -> Result<Option<Commitment>> {
    get(conn, "commitments", id)
}

pub(crate) fn commitment(conn: &Connection, id: &str) -> Result<Commitment> {
    find_commitment(conn, id)?.ok_or_else(|| not_found("承诺", id))
}

pub(crate) fn commitments_of(conn: &Connection, goal_id: &str) -> Result<Vec<Commitment>> {
    goal(conn, goal_id)?;
    list(
        conn,
        "SELECT data FROM commitments WHERE goal = ?1 ORDER BY num",
        [goal_id],
    )
}

/// 账本里全部承诺（跨目标），按编号排序。
pub(crate) fn all_commitments(conn: &Connection) -> Result<Vec<Commitment>> {
    list(conn, "SELECT data FROM commitments ORDER BY num", [])
}

pub(crate) fn put_commitment(conn: &Connection, c: &Commitment) -> Result<()> {
    conn.execute(
        "INSERT INTO commitments(id, num, goal, status, data) VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(id) DO UPDATE SET status = excluded.status, data = excluded.data",
        params![
            c.id,
            id_num(&c.id),
            c.goal,
            enum_str(&c.status),
            to_json(c)?
        ],
    )
    .st()?;
    Ok(())
}

/// open/active、没有持有中的租约、所属目标 open，按序号。
pub(crate) fn staffable_commitments(conn: &Connection) -> Result<Vec<Commitment>> {
    list(
        conn,
        "SELECT c.data FROM commitments c
         JOIN goals g ON g.id = c.goal
         LEFT JOIN leases l ON l.scope = c.id AND l.state = 'held'
         WHERE c.status IN ('open', 'active') AND g.status = 'open' AND l.scope IS NULL
         ORDER BY c.num",
        [],
    )
}

// ------------------------------------------------------------------ 范围

/// 范围（目标或承诺）。
pub(crate) enum Scope {
    Goal(Goal),
    Commitment(Commitment),
}

pub(crate) fn find_scope(conn: &Connection, id: &str) -> Result<Option<Scope>> {
    if let Some(g) = find_goal(conn, id)? {
        return Ok(Some(Scope::Goal(g)));
    }
    Ok(find_commitment(conn, id)?.map(Scope::Commitment))
}

pub(crate) fn scope(conn: &Connection, id: &str) -> Result<Scope> {
    find_scope(conn, id)?.ok_or_else(|| not_found("范围（目标或承诺）", id))
}

/// 范围本身，加上它所属的目标链（由近到远）。
pub(crate) fn scope_chain(conn: &Connection, id: &str) -> Result<Vec<Id>> {
    let mut chain = vec![id.to_string()];
    let mut next = match scope(conn, id)? {
        Scope::Goal(g) => g.parent,
        Scope::Commitment(c) => Some(c.goal),
    };
    while let Some(gid) = next {
        if chain.contains(&gid) || chain.len() > 64 {
            break;
        }
        let g = goal(conn, &gid)?;
        chain.push(gid);
        next = g.parent;
    }
    Ok(chain)
}

// ------------------------------------------------------------------ 会话

pub(crate) fn find_session(conn: &Connection, id: &str) -> Result<Option<Session>> {
    get(conn, "sessions", id)
}

pub(crate) fn session(conn: &Connection, id: &str) -> Result<Session> {
    find_session(conn, id)?.ok_or_else(|| not_found("会话", id))
}

pub(crate) fn session_by_token_hash(conn: &Connection, hash: &str) -> Result<Option<Session>> {
    let data: Option<String> = conn
        .query_row(
            "SELECT data FROM sessions WHERE token_hash = ?1",
            [hash],
            |r| r.get(0),
        )
        .optional()
        .st()?;
    data.map(|d| parse(&d)).transpose()
}

pub(crate) fn running_sessions(conn: &Connection) -> Result<Vec<Session>> {
    list(
        conn,
        "SELECT data FROM sessions WHERE status = 'running' ORDER BY num",
        [],
    )
}

pub(crate) fn insert_session(conn: &Connection, s: &Session, token_hash: &str) -> Result<()> {
    conn.execute(
        "INSERT INTO sessions(id, num, scope, status, token_hash, data)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            s.id,
            id_num(&s.id),
            s.scope,
            enum_str(&s.status),
            token_hash,
            to_json(s)?
        ],
    )
    .st()?;
    Ok(())
}

pub(crate) fn update_session(conn: &Connection, s: &Session) -> Result<()> {
    conn.execute(
        "UPDATE sessions SET status = ?2, data = ?3 WHERE id = ?1",
        params![s.id, enum_str(&s.status), to_json(s)?],
    )
    .st()?;
    Ok(())
}

// ------------------------------------------------------------------ 租约

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LeaseState {
    Held,
    Expired,
    Released,
}

impl LeaseState {
    fn as_str(self) -> &'static str {
        match self {
            LeaseState::Held => "held",
            LeaseState::Expired => "expired",
            LeaseState::Released => "released",
        }
    }
}

/// 范围上最近一次租约（每个范围只留一行，epoch 单调递增）。
pub(crate) fn lease_row(conn: &Connection, scope: &str) -> Result<Option<(Lease, LeaseState)>> {
    conn.query_row(
        "SELECT scope, session, epoch, expires_at, state FROM leases WHERE scope = ?1",
        [scope],
        |r| {
            let state: String = r.get(4)?;
            Ok((
                Lease {
                    scope: r.get(0)?,
                    session: r.get(1)?,
                    epoch: r.get::<_, i64>(2)? as u64,
                    expires_at: r.get(3)?,
                },
                match state.as_str() {
                    "held" => LeaseState::Held,
                    "expired" => LeaseState::Expired,
                    _ => LeaseState::Released,
                },
            ))
        },
    )
    .optional()
    .st()
}

/// 持有中的租约（包括已过 expires_at 但还没被 tick 收回的）。
pub(crate) fn held_lease(conn: &Connection, scope: &str) -> Result<Option<Lease>> {
    Ok(lease_row(conn, scope)?
        .filter(|(_, st)| *st == LeaseState::Held)
        .map(|(l, _)| l))
}

pub(crate) fn put_lease(conn: &Connection, l: &Lease, state: LeaseState) -> Result<()> {
    conn.execute(
        "INSERT INTO leases(scope, session, epoch, expires_at, state) VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(scope) DO UPDATE SET session = excluded.session, epoch = excluded.epoch,
             expires_at = excluded.expires_at, state = excluded.state",
        params![
            l.scope,
            l.session,
            l.epoch as i64,
            l.expires_at,
            state.as_str()
        ],
    )
    .st()?;
    Ok(())
}

/// `expires_at < now` 且仍持有的租约，按到期时间排序。
pub(crate) fn overdue_leases(conn: &Connection, now: Timestamp) -> Result<Vec<Lease>> {
    let mut stmt = conn
        .prepare_cached(
            "SELECT scope, session, epoch, expires_at FROM leases
             WHERE state = 'held' AND expires_at < ?1 ORDER BY expires_at, scope",
        )
        .st()?;
    let rows = stmt
        .query_map([now], |r| {
            Ok(Lease {
                scope: r.get(0)?,
                session: r.get(1)?,
                epoch: r.get::<_, i64>(2)? as u64,
                expires_at: r.get(3)?,
            })
        })
        .st()?;
    rows.map(|r| r.st()).collect()
}

// ------------------------------------------------------------------ 检查点

pub(crate) fn checkpoints(conn: &Connection, scope: &str, limit: usize) -> Result<Vec<Checkpoint>> {
    list(
        conn,
        "SELECT data FROM checkpoints WHERE scope = ?1 ORDER BY num DESC LIMIT ?2",
        params![scope, clamp(limit)],
    )
}

pub(crate) fn find_checkpoint(conn: &Connection, id: &str) -> Result<Option<Checkpoint>> {
    get(conn, "checkpoints", id)
}

pub(crate) fn put_checkpoint(conn: &Connection, c: &Checkpoint) -> Result<()> {
    conn.execute(
        "INSERT OR REPLACE INTO checkpoints(id, num, scope, data) VALUES (?1, ?2, ?3, ?4)",
        params![c.id, id_num(&c.id), c.scope, to_json(c)?],
    )
    .st()?;
    Ok(())
}

// ------------------------------------------------------------------ 凭证

pub(crate) fn find_receipt(conn: &Connection, id: &str) -> Result<Option<Receipt>> {
    get(conn, "receipts", id)
}

pub(crate) fn receipts_of(conn: &Connection, scope: &str) -> Result<Vec<Receipt>> {
    list(
        conn,
        "SELECT data FROM receipts WHERE scope = ?1 ORDER BY num",
        [scope],
    )
}

pub(crate) fn put_receipt(conn: &Connection, r: &Receipt) -> Result<()> {
    conn.execute(
        "INSERT OR REPLACE INTO receipts(id, num, scope, data) VALUES (?1, ?2, ?3, ?4)",
        params![r.id, id_num(&r.id), r.scope, to_json(r)?],
    )
    .st()?;
    Ok(())
}

// ------------------------------------------------------------------ 声明

pub(crate) fn find_claim(conn: &Connection, id: &str) -> Result<Option<Claim>> {
    get(conn, "claims", id)
}

pub(crate) fn claim(conn: &Connection, id: &str) -> Result<Claim> {
    find_claim(conn, id)?.ok_or_else(|| not_found("声明", id))
}

pub(crate) fn claims_of(conn: &Connection, commitment: &str) -> Result<Vec<Claim>> {
    list(
        conn,
        "SELECT data FROM claims WHERE commitment = ?1 ORDER BY num",
        [commitment],
    )
}

pub(crate) fn put_claim(conn: &Connection, c: &Claim) -> Result<()> {
    conn.execute(
        "INSERT OR REPLACE INTO claims(id, num, commitment, data) VALUES (?1, ?2, ?3, ?4)",
        params![c.id, id_num(&c.id), c.commitment, to_json(c)?],
    )
    .st()?;
    Ok(())
}

// ------------------------------------------------------------------ 消息

pub(crate) fn find_message(conn: &Connection, id: &str) -> Result<Option<Message>> {
    get(conn, "messages", id)
}

pub(crate) fn pending_messages(conn: &Connection, scope: &str) -> Result<Vec<Message>> {
    list(
        conn,
        "SELECT data FROM messages WHERE to_scope = ?1 AND consumed = 0 ORDER BY num",
        [scope],
    )
}

pub(crate) fn put_message(conn: &Connection, m: &Message) -> Result<()> {
    conn.execute(
        "INSERT OR REPLACE INTO messages(id, num, to_scope, consumed, data)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![m.id, id_num(&m.id), m.to, m.consumed as i64, to_json(m)?],
    )
    .st()?;
    Ok(())
}

// ------------------------------------------------------------------ 决定

pub(crate) fn find_decision(conn: &Connection, id: &str) -> Result<Option<Decision>> {
    get(conn, "decisions", id)
}

/// 范围本身和它所属目标链上的决定，新的在前。
pub(crate) fn decisions(conn: &Connection, scope: &str) -> Result<Vec<Decision>> {
    let mut out: Vec<Decision> = Vec::new();
    for s in scope_chain(conn, scope)? {
        out.extend(list::<Decision, _>(
            conn,
            "SELECT data FROM decisions WHERE scope = ?1",
            [&s],
        )?);
    }
    out.sort_by_key(|d| std::cmp::Reverse(id_num(&d.id)));
    Ok(out)
}

pub(crate) fn put_decision(conn: &Connection, d: &Decision) -> Result<()> {
    conn.execute(
        "INSERT OR REPLACE INTO decisions(id, num, scope, data) VALUES (?1, ?2, ?3, ?4)",
        params![d.id, id_num(&d.id), d.scope, to_json(d)?],
    )
    .st()?;
    Ok(())
}

// ------------------------------------------------------------------ 事件

fn clamp(limit: usize) -> i64 {
    i64::try_from(limit).unwrap_or(i64::MAX)
}

pub(crate) fn events(
    conn: &Connection,
    stream: Option<&str>,
    after: Option<&str>,
    limit: usize,
) -> Result<Vec<Event>> {
    let after_pos: i64 = match after {
        None => 0,
        Some(id) => conn
            .query_row("SELECT pos FROM events WHERE id = ?1", [id], |r| r.get(0))
            .optional()
            .st()?
            .ok_or_else(|| not_found("事件", id))?,
    };
    let mut stmt = conn
        .prepare_cached(&format!(
            "SELECT {RAW_COLS} FROM events
             WHERE pos > ?1 AND (?2 IS NULL OR stream = ?2) ORDER BY pos LIMIT ?3"
        ))
        .st()?;
    let rows = stmt
        .query_map(params![after_pos, stream, clamp(limit)], raw_from_row)
        .st()?;
    rows.map(|r| r.st().and_then(|raw| raw.decode())).collect()
}

/// 带某个幂等键的第一条事件：(kind, payload)。
pub(crate) fn idempotent_event(
    conn: &Connection,
    key: &str,
) -> Result<Option<(String, serde_json::Value)>> {
    let row: Option<(String, String)> = conn
        .query_row(
            "SELECT kind, payload FROM events WHERE idempotency_key = ?1 ORDER BY pos LIMIT 1",
            [key],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .st()?;
    row.map(|(k, p)| Ok((k, parse(&p)?))).transpose()
}

/// 某插件某事件 ID 已经落账的 `external.observed` 的事件类型。结构化去重键，和幂等键无关。
pub(crate) fn observed_external_kind(
    conn: &Connection,
    plugin: &str,
    event_id: &str,
) -> Result<Option<String>> {
    conn.query_row(
        "SELECT json_extract(payload, '$.type') FROM events
         WHERE kind = 'external.observed'
           AND json_extract(payload, '$.source') = ?1
           AND json_extract(payload, '$.id') = ?2
         ORDER BY pos LIMIT 1",
        [plugin, event_id],
        |r| r.get(0),
    )
    .optional()
    .st()
}

/// 当前最大事件位置（tick 游标用）。
pub(crate) fn max_event_pos(conn: &Connection) -> Result<i64> {
    conn.query_row("SELECT COALESCE(MAX(pos), 0) FROM events", [], |r| r.get(0))
        .st()
}

pub(crate) fn loop_events_after(
    conn: &Connection,
    pos: i64,
) -> Result<Vec<(i64, serde_json::Value)>> {
    let mut stmt = conn
        .prepare_cached("SELECT pos, payload FROM events WHERE kind = ?1 AND pos > ?2 ORDER BY pos")
        .st()?;
    let rows = stmt
        .query_map(params![kinds::LOOP_DETECTED, pos], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
        })
        .st()?;
    rows.map(|r| {
        let (p, payload) = r.st()?;
        Ok((p, parse(&payload)?))
    })
    .collect()
}
