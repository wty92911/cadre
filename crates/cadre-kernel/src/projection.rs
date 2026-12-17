//! 事件 → 投影。写路径和重放走同一个 [`apply`]，所以重放结果和增量结果一致。

use cadre_types::*;
use rusqlite::Connection;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::query::{self as q, LeaseState};
use crate::store::{self, SqlExt, bump_counter, storage};

/// `session.started` 的 payload：会话对象，加上令牌的 blake3（令牌本身不入库）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct SessionStarted {
    pub session: Session,
    pub token_hash: String,
}

/// `session.ended` 的 payload。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct SessionEnded {
    pub id: Id,
    pub reason: EndReason,
    pub at: Timestamp,
}

/// `claim.submitted` 的 payload（闸门结果在随后的 `gate.evaluated` 里）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct ClaimSubmitted {
    pub id: Id,
    pub commitment: Id,
    pub session: Id,
    pub sha: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    pub receipts: Vec<Id>,
    pub notes: String,
    pub at: Timestamp,
}

/// `gate.evaluated` 的 payload。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct GateEvaluated {
    pub claim: Id,
    pub commitment: Id,
    pub gate: GateResult,
}

/// 只带对象 ID 的 payload（goal.closed、commitment.verified、message.consumed 等）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Ref {
    pub id: Id,
}

/// `commitment.updated` 的 payload：只更新给出的字段。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct CommitmentUpdated {
    pub id: Id,
    #[serde(default)]
    pub status: Option<CommitmentStatus>,
    /// 变更请求的外部引用（过闸门后内核申请的 change.open 执行结果）。投影不存，按事件查。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub change_ref: Option<String>,
    /// 为什么改（例如评审要求修改而重开）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// 因变更请求的 head 离开验收提交而自动重开时，那个 head（同一个 head 只自动重开一次）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drift_head: Option<String>,
}

fn payload<T: DeserializeOwned>(e: &Event) -> Result<T> {
    serde_json::from_value(e.payload.clone()).map_err(|err| {
        storage(format!(
            "事件 {}（{}）的 payload 无法解析：{err}",
            e.id, e.kind
        ))
    })
}

fn set_commitment_status(conn: &Connection, id: &str, status: CommitmentStatus) -> Result<()> {
    let mut c = q::commitment(conn, id)?;
    c.status = status;
    q::put_commitment(conn, &c)
}

/// 把一条事件应用到投影。未知类型忽略（向前兼容）。
pub(crate) fn apply(conn: &Connection, e: &Event) -> Result<()> {
    match e.kind.as_str() {
        kinds::GOAL_CREATED => {
            let g: Goal = payload(e)?;
            q::put_goal(conn, &g)?;
            bump_counter(conn, &g.id)?;
        }
        kinds::GOAL_CLOSED => {
            let r: Ref = payload(e)?;
            let mut g = q::goal(conn, &r.id)?;
            g.status = GoalStatus::Closed;
            q::put_goal(conn, &g)?;
        }
        kinds::COMMITMENT_OPENED => {
            let c: Commitment = payload(e)?;
            q::put_commitment(conn, &c)?;
            bump_counter(conn, &c.id)?;
        }
        kinds::COMMITMENT_UPDATED => {
            let u: CommitmentUpdated = payload(e)?;
            if let Some(status) = u.status {
                set_commitment_status(conn, &u.id, status)?;
            }
        }
        kinds::COMMITMENT_VERIFIED => {
            let r: Ref = payload(e)?;
            set_commitment_status(conn, &r.id, CommitmentStatus::Verified)?;
        }
        kinds::COMMITMENT_ABANDONED => {
            let r: Ref = payload(e)?;
            set_commitment_status(conn, &r.id, CommitmentStatus::Abandoned)?;
        }
        kinds::SESSION_STARTED => {
            let s: SessionStarted = payload(e)?;
            q::insert_session(conn, &s.session, &s.token_hash)?;
            bump_counter(conn, &s.session.id)?;
        }
        kinds::SESSION_ENDED => {
            let p: SessionEnded = payload(e)?;
            let mut s = q::session(conn, &p.id)?;
            s.status = SessionStatus::Ended;
            s.ended_at = Some(p.at);
            s.end_reason = Some(p.reason);
            q::update_session(conn, &s)?;
        }
        kinds::LEASE_ACQUIRED => {
            let l: Lease = payload(e)?;
            q::put_lease(conn, &l, LeaseState::Held)?;
            // 承诺被取得租约：open → active。
            if let Some(c) = q::find_commitment(conn, &l.scope)?
                && c.status == CommitmentStatus::Open
            {
                set_commitment_status(conn, &c.id, CommitmentStatus::Active)?;
            }
        }
        kinds::LEASE_RENEWED => {
            let l: Lease = payload(e)?;
            q::put_lease(conn, &l, LeaseState::Held)?;
        }
        kinds::LEASE_EXPIRED => {
            let l: Lease = payload(e)?;
            q::put_lease(conn, &l, LeaseState::Expired)?;
        }
        kinds::LEASE_RELEASED => {
            let l: Lease = payload(e)?;
            q::put_lease(conn, &l, LeaseState::Released)?;
        }
        kinds::CHECKPOINT_WRITTEN => {
            let c: Checkpoint = payload(e)?;
            q::put_checkpoint(conn, &c)?;
            bump_counter(conn, &c.id)?;
        }
        kinds::RECEIPT_RECORDED => {
            let r: Receipt = payload(e)?;
            q::put_receipt(conn, &r)?;
            bump_counter(conn, &r.id)?;
        }
        kinds::CLAIM_SUBMITTED => {
            let c: ClaimSubmitted = payload(e)?;
            let claim = Claim {
                id: c.id,
                commitment: c.commitment,
                session: c.session,
                sha: c.sha,
                base: c.base,
                receipts: c.receipts,
                notes: c.notes,
                gate: GateResult {
                    passed: false,
                    failures: Vec::new(),
                },
                at: c.at,
            };
            q::put_claim(conn, &claim)?;
            bump_counter(conn, &claim.id)?;
        }
        kinds::GATE_EVALUATED => {
            let g: GateEvaluated = payload(e)?;
            let mut claim = q::claim(conn, &g.claim)?;
            claim.gate = g.gate;
            q::put_claim(conn, &claim)?;
        }
        kinds::DECISION_RECORDED => {
            let d: Decision = payload(e)?;
            q::put_decision(conn, &d)?;
            bump_counter(conn, &d.id)?;
        }
        kinds::MESSAGE_SENT => {
            let m: Message = payload(e)?;
            q::put_message(conn, &m)?;
            bump_counter(conn, &m.id)?;
        }
        kinds::MESSAGE_CONSUMED => {
            let r: Ref = payload(e)?;
            if let Some(mut m) = q::find_message(conn, &r.id)? {
                m.consumed = true;
                q::put_message(conn, &m)?;
            }
        }
        kinds::EFFECT_REQUESTED => {
            let r: Ref = payload(e)?;
            bump_counter(conn, &r.id)?;
        }
        // commitment.claimed、loop.detected 等只作为事件，不改投影。
        _ => {}
    }
    Ok(())
}

/// 清空投影表，按全局顺序重放全部事件。调用方负责事务。
pub(crate) fn rebuild(conn: &Connection) -> Result<()> {
    for t in store::PROJECTION_TABLES {
        conn.execute(&format!("DELETE FROM {t}"), []).st()?;
    }
    for raw in store::all_raw_events(conn)? {
        apply(conn, &raw.decode()?)?;
    }
    Ok(())
}
