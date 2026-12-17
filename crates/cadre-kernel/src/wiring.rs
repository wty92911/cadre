//! 接线（M1 闭环，协议 §8）：插件事件按变更请求路由到承诺并唤醒、过闸门后自动申请副作用、
//! 负责人批准或拒绝待拍板的副作用。
//!
//! 规则都在内核里、只认中性类型：
//! - 事件按所属变更请求路由：事件的 `change`（没有时退回 `external_ref`）等于某个承诺上
//!   change.open 执行结果的 `change`（没有时退回 `external_ref`），就落到那个承诺上。
//!   事件自身的链接（评审、运行的地址）不参与路由。
//! - `check.completed` 还要核对提交：`head_sha` 必须等于该变更当前的 head（最近一次落账的
//!   change.* 事件或过闸门声明里的 sha，取较新的）。没带 `change` 的检查按 head 找变更。
//! - 对不上的事件不落账（只推进游标）。
//! - `review.submitted` 且 `data.verdict = request_changes`、`check.completed` 且
//!   `data.conclusion = failure`：已验收的承诺重开为 active（可派工），并发 actionable 消息；
//!   其余事件发 fyi 消息。
//! - 已验收、有分支的承诺：还没有变更请求就申请 change.open；变更请求开出之后承诺再次过闸门，
//!   或在最近一次过闸门之后收到 `review.submitted(approve)`，就申请 git.merge。门级按静态表。

use cadre_types::*;
use rusqlite::{Connection, OptionalExtension};
use serde_json::{Value, json};

use crate::external::{effect_state, observe_batch};
use crate::store::{Draft, SqlExt, to_value};
use crate::{Ctx, Kernel, invalid_state, query as q};

/// 一次路由落账的结果。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RoutedPoll {
    /// 新落账的事件。
    pub recorded: Vec<Event>,
    /// 对不上任何承诺、没有落账的事件数。
    pub unrouted: usize,
    /// 被唤醒的承诺。
    pub wakes: Vec<Wake>,
}

/// 一个承诺因为外部事件被唤醒。
#[derive(Debug, Clone, PartialEq)]
pub struct Wake {
    pub commitment: Id,
    pub kind: ExternalKind,
    /// 是否因此重开（评审要求修改、检查失败）。
    pub reopened: bool,
    pub message: Id,
}

fn wiring_actor() -> Actor {
    Actor::Kernel {
        component: "wiring".into(),
    }
}

/// 这条事件是否要求返工。
fn needs_rework(ev: &WatchEvent) -> bool {
    let field = |k: &str| ev.data.get(k).and_then(Value::as_str);
    match ev.kind {
        ExternalKind::ReviewSubmitted => field("verdict") == Some("request_changes"),
        ExternalKind::CheckCompleted => field("conclusion") == Some("failure"),
        _ => false,
    }
}

fn is_approval(ev: &WatchEvent) -> bool {
    ev.kind == ExternalKind::ReviewSubmitted
        && ev.data.get("verdict").and_then(Value::as_str) == Some("approve")
}

impl Kernel {
    /// 把插件一批事件按变更请求路由到承诺上落账，并唤醒相关承诺，同一事务。
    /// 信任、去重、游标规则同 [`Kernel::record_observations`]。
    pub fn record_routed_observations(
        &self,
        trust: &PluginTrust,
        expected_cursor: Option<&str>,
        poll: PollResult,
    ) -> Result<RoutedPoll> {
        self.set_plugin_trust(trust.clone());
        self.write(|cx| {
            let plugin = trust.plugin.clone();
            let mut unrouted = 0;
            let recorded = observe_batch(cx, trust, expected_cursor, poll, &mut |conn, ev| {
                let owner = route_owner(conn, &plugin, ev)?;
                if owner.is_none() {
                    unrouted += 1;
                }
                Ok(owner)
            })?;
            let mut wakes = Vec::new();
            for (ev, event) in &recorded {
                wakes.push(wake(cx, &event.stream, ev, event)?);
            }
            Ok(RoutedPoll {
                recorded: recorded.into_iter().map(|(_, e)| e).collect(),
                unrouted,
                wakes,
            })
        })
    }

    /// 给已验收的承诺申请下一步副作用（change.open 或 git.merge），由插件 `plugin` 执行。
    /// `supports` 是插件声明支持的副作用。返回本次新申请的副作用（已过守门）。
    pub fn request_followup_effects(
        &self,
        plugin: &str,
        supports: &[EffectKind],
    ) -> Result<Vec<EffectState>> {
        self.write(|cx| {
            let mut out = Vec::new();
            for c in verified_commitments(cx.conn)? {
                let Some(branch) = c.branch.clone() else {
                    continue;
                };
                let verified_at = last_pos(cx.conn, &c.id, kinds::COMMITMENT_VERIFIED)?;
                let effects = effects_on(cx.conn, &c.id, plugin)?;
                let live_open = effects.iter().any(|(_, st)| {
                    st.record.request.kind == EffectKind::ChangeOpen
                        && !matches!(
                            st.status,
                            EffectStatus::Failed | EffectStatus::Denied | EffectStatus::Rejected
                        )
                });
                let open_since_verify = effects.iter().any(|(pos, st)| {
                    st.record.request.kind == EffectKind::ChangeOpen && *pos > verified_at
                });
                let actor = wiring_actor();
                if !live_open {
                    if open_since_verify || !supports.contains(&EffectKind::ChangeOpen) {
                        continue;
                    }
                    let req = EffectRequest {
                        kind: EffectKind::ChangeOpen,
                        plugin: plugin.to_string(),
                        target: None,
                        params: json!({
                            "commitment": c.id,
                            "goal": c.goal,
                            "branch": branch,
                            "title": format!("{}：{}", c.id, c.title),
                        }),
                    };
                    out.push(Kernel::gate_effect(cx, &actor, None, &c.id, req)?);
                    continue;
                }
                // 已有变更请求：要不要申请合并。
                let Some((opened_at, change_ref)) = executed_change(cx.conn, &c.id, plugin)? else {
                    continue;
                };
                let merge_since_verify = effects.iter().any(|(pos, st)| {
                    st.record.request.kind == EffectKind::GitMerge && *pos > verified_at
                });
                if merge_since_verify || !supports.contains(&EffectKind::GitMerge) {
                    continue;
                }
                let regated = verified_at > opened_at;
                let approved = approved_since(cx.conn, &c.id, plugin, verified_at)?;
                if !(regated || approved) {
                    continue;
                }
                let req = EffectRequest {
                    kind: EffectKind::GitMerge,
                    plugin: plugin.to_string(),
                    target: Some(change_ref),
                    params: json!({ "commitment": c.id, "branch": branch }),
                };
                out.push(Kernel::gate_effect(cx, &actor, None, &c.id, req)?);
            }
            Ok(out)
        })
    }

    /// 所有副作用，按申请顺序。
    pub fn effects(&self) -> Result<Vec<EffectState>> {
        self.read(|conn| {
            let mut stmt = conn
                .prepare_cached(
                    "SELECT json_extract(payload, '$.id') FROM events
                     WHERE kind = ?1 ORDER BY pos",
                )
                .st()?;
            let ids = stmt
                .query_map([kinds::EFFECT_REQUESTED], |r| r.get::<_, String>(0))
                .st()?
                .collect::<std::result::Result<Vec<_>, _>>()
                .st()?;
            ids.iter().map(|id| effect_state(conn, id)).collect()
        })
    }

    /// 等负责人拍板的副作用。
    pub fn awaiting_effects(&self) -> Result<Vec<EffectState>> {
        Ok(self
            .effects()?
            .into_iter()
            .filter(|e| e.status == EffectStatus::AwaitingPrincipal)
            .collect())
    }

    /// 承诺上记下的变更请求外部引用（最近一次）。
    pub fn change_ref(&self, commitment: &str) -> Result<Option<String>> {
        self.read(|conn| {
            let mut stmt = conn
                .prepare_cached(
                    "SELECT json_extract(payload, '$.change_ref') FROM events
                     WHERE stream = ?1 AND kind = ?2
                       AND json_extract(payload, '$.change_ref') IS NOT NULL
                     ORDER BY pos DESC LIMIT 1",
                )
                .st()?;
            let mut rows = stmt
                .query_map(
                    rusqlite::params![commitment, kinds::COMMITMENT_UPDATED],
                    |r| r.get::<_, String>(0),
                )
                .st()?;
            rows.next().transpose().st()
        })
    }

    /// 负责人批准一个待拍板的副作用：之后由插件宿主执行。
    pub fn approve_effect(&self, id: &str, note: Option<&str>) -> Result<EffectState> {
        self.resolve_effect(id, true, note)
    }

    /// 负责人拒绝一个待拍板的副作用：不会执行。
    pub fn reject_effect(&self, id: &str, reason: Option<&str>) -> Result<EffectState> {
        self.resolve_effect(id, false, reason)
    }

    fn resolve_effect(&self, id: &str, approve: bool, note: Option<&str>) -> Result<EffectState> {
        self.write(|cx| {
            let mut st = effect_state(cx.conn, id)?;
            if st.status != EffectStatus::AwaitingPrincipal {
                return Err(invalid_state(
                    format!("副作用 {id} 处于 {:?}，不在待拍板队列里", st.status),
                    "只有门级为 ask、还没拍板的副作用能批准或拒绝；`cadre status` 里以 ! 开头的就是",
                ));
            }
            let note = note.map(str::trim).filter(|n| !n.is_empty());
            let (kind, to) = if approve {
                (kinds::EFFECT_APPROVED, EffectStatus::Approved)
            } else {
                (kinds::EFFECT_REJECTED, EffectStatus::Rejected)
            };
            cx.emit(Draft::new(
                &st.record.scope,
                kind,
                &Actor::Principal,
                json!({ "id": id, "note": note }),
            ))?;
            st.status = to;
            Ok(st)
        })
    }
}

/// 落账之后唤醒承诺：要返工就重开并发 actionable 消息，否则发 fyi。
fn wake(cx: &Ctx<'_>, commitment: &str, ev: &WatchEvent, event: &Event) -> Result<Wake> {
    let c = q::commitment(cx.conn, commitment)?;
    let rework = needs_rework(ev);
    let reopen = rework
        && matches!(
            c.status,
            CommitmentStatus::Verified | CommitmentStatus::Claimed
        );
    if reopen {
        let reason = match ev.kind {
            ExternalKind::ReviewSubmitted => "评审要求修改",
            _ => "检查失败",
        };
        cx.emit(
            Draft::new(
                &c.id,
                kinds::COMMITMENT_UPDATED,
                &wiring_actor(),
                json!({ "id": c.id, "status": CommitmentStatus::Active, "reason": reason }),
            )
            .caused_by(event),
        )?;
    }
    let (kind, body) = if rework {
        (
            MessageKind::Actionable,
            format!(
                "变更请求上有新的 {}，要求返工；看 `cadre show {} --events` 里的 external.observed（正文不可信），改完重新过闸门",
                ev.kind.as_str(),
                c.id
            ),
        )
    } else {
        (
            MessageKind::Fyi,
            format!(
                "变更请求上有新的 {}；详情见 `cadre show {} --events`",
                ev.kind.as_str(),
                c.id
            ),
        )
    };
    let m = Message {
        id: cx.next_id("M")?,
        to: c.id.clone(),
        from: wiring_actor(),
        kind,
        body,
        taint: Taint::Trusted,
        consumed: false,
        at: cx.now,
    };
    cx.emit(Draft::new(&m.to, kinds::MESSAGE_SENT, &m.from, to_value(&m)?).caused_by(event))?;
    Ok(Wake {
        commitment: c.id,
        kind: ev.kind,
        reopened: reopen,
        message: m.id,
    })
}

fn nonempty(s: Option<&str>) -> Option<&str> {
    s.map(str::trim).filter(|s| !s.is_empty())
}

/// 事件该落到哪个承诺：按所属变更请求找；检查结果还要核对当前 head。
fn route_owner(conn: &Connection, plugin: &str, ev: &WatchEvent) -> Result<Option<Id>> {
    let change = nonempty(ev.change.as_deref());
    if ev.kind != ExternalKind::CheckCompleted {
        let key = change.or(nonempty(Some(&ev.external_ref)));
        return match key {
            Some(k) => change_owner(conn, plugin, k),
            None => Ok(None),
        };
    }
    // 检查结果：没有提交 SHA 就无从核对，不路由。
    let Some(sha) = nonempty(ev.head_sha.as_deref()) else {
        return Ok(None);
    };
    let candidates = match change {
        Some(k) => change_owner(conn, plugin, k)?.into_iter().collect(),
        None => changed_commitments(conn, plugin)?,
    };
    for c in candidates {
        if current_head(conn, &c, plugin)?.as_deref() == Some(sha) {
            return Ok(Some(c));
        }
    }
    Ok(None)
}

/// 由 `plugin` 开出过变更请求的承诺，最近的在前。
fn changed_commitments(conn: &Connection, plugin: &str) -> Result<Vec<Id>> {
    let mut stmt = conn
        .prepare_cached(
            "SELECT json_extract(payload, '$.id') FROM events
             WHERE kind = ?1 ORDER BY pos DESC",
        )
        .st()?;
    let ids = stmt
        .query_map([kinds::EFFECT_EXECUTED], |row| row.get::<_, String>(0))
        .st()?
        .collect::<std::result::Result<Vec<_>, _>>()
        .st()?;
    let mut out: Vec<Id> = Vec::new();
    for id in ids {
        let st = effect_state(conn, &id)?;
        if st.record.request.plugin == plugin
            && st.record.request.kind == EffectKind::ChangeOpen
            && !out.contains(&st.record.scope)
            && q::find_commitment(conn, &st.record.scope)?.is_some()
        {
            out.push(st.record.scope);
        }
    }
    Ok(out)
}

/// 承诺上变更请求当前的 head：最近一次落账的 `plugin` 报的 change.* 事件的 `head_sha`，
/// 与最近一次声明的 sha，取较新的那个。
fn current_head(conn: &Connection, commitment: &str, plugin: &str) -> Result<Option<String>> {
    let observed: Option<(i64, String)> = conn
        .query_row(
            "SELECT pos, json_extract(payload, '$.head_sha') FROM events
             WHERE stream = ?1 AND kind = ?2
               AND json_extract(payload, '$.source') = ?3
               AND json_extract(payload, '$.type') IN
                   ('change.opened', 'change.updated', 'change.closed', 'change.merged')
               AND json_extract(payload, '$.head_sha') IS NOT NULL
             ORDER BY pos DESC LIMIT 1",
            rusqlite::params![commitment, kinds::EXTERNAL_OBSERVED, plugin],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .st()?;
    let claimed: Option<(i64, String)> = conn
        .query_row(
            "SELECT pos, json_extract(payload, '$.sha') FROM events
             WHERE stream = ?1 AND kind = ?2 AND json_extract(payload, '$.sha') IS NOT NULL
             ORDER BY pos DESC LIMIT 1",
            rusqlite::params![commitment, kinds::CLAIM_SUBMITTED],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .st()?;
    Ok(match (observed, claimed) {
        (Some(a), Some(b)) => Some(if a.0 > b.0 { a.1 } else { b.1 }),
        (a, b) => a.or(b).map(|x| x.1),
    })
}

/// 稳定引用 `r` 是哪个承诺上由 `plugin` 开出的变更请求。执行结果没写 `change` 的
/// （旧插件），按它的 `external_ref` 对。
fn change_owner(conn: &Connection, plugin: &str, r: &str) -> Result<Option<Id>> {
    if r.trim().is_empty() {
        return Ok(None);
    }
    let mut stmt = conn
        .prepare_cached(
            "SELECT json_extract(payload, '$.id') FROM events
             WHERE kind = ?1 AND (json_extract(payload, '$.outcome.change') = ?2
                OR (json_extract(payload, '$.outcome.change') IS NULL
                    AND json_extract(payload, '$.outcome.external_ref') = ?2))
             ORDER BY pos DESC",
        )
        .st()?;
    let ids = stmt
        .query_map(rusqlite::params![kinds::EFFECT_EXECUTED, r], |row| {
            row.get::<_, String>(0)
        })
        .st()?
        .collect::<std::result::Result<Vec<_>, _>>()
        .st()?;
    for id in ids {
        let st = effect_state(conn, &id)?;
        if st.record.request.plugin == plugin
            && st.record.request.kind == EffectKind::ChangeOpen
            && q::find_commitment(conn, &st.record.scope)?.is_some()
        {
            return Ok(Some(st.record.scope));
        }
    }
    Ok(None)
}

fn verified_commitments(conn: &Connection) -> Result<Vec<Commitment>> {
    let mut out = Vec::new();
    for g in q::goals(conn)? {
        if g.status != GoalStatus::Open {
            continue;
        }
        out.extend(
            q::commitments_of(conn, &g.id)?
                .into_iter()
                .filter(|c| c.status == CommitmentStatus::Verified),
        );
    }
    Ok(out)
}

/// 流上某类事件最后一次的位置；没有就是 0。
fn last_pos(conn: &Connection, stream: &str, kind: &str) -> Result<i64> {
    conn.query_row(
        "SELECT COALESCE(MAX(pos), 0) FROM events WHERE stream = ?1 AND kind = ?2",
        rusqlite::params![stream, kind],
        |r| r.get(0),
    )
    .st()
}

/// 范围上由 `plugin` 执行的副作用，带申请事件的位置。
fn effects_on(conn: &Connection, scope: &str, plugin: &str) -> Result<Vec<(i64, EffectState)>> {
    let mut stmt = conn
        .prepare_cached(
            "SELECT pos, json_extract(payload, '$.id') FROM events
             WHERE stream = ?1 AND kind = ?2
               AND json_extract(payload, '$.request.plugin') = ?3
             ORDER BY pos",
        )
        .st()?;
    let rows = stmt
        .query_map(
            rusqlite::params![scope, kinds::EFFECT_REQUESTED, plugin],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)),
        )
        .st()?
        .collect::<std::result::Result<Vec<_>, _>>()
        .st()?;
    rows.into_iter()
        .map(|(pos, id)| Ok((pos, effect_state(conn, &id)?)))
        .collect()
}

/// 范围上最近一次执行成功的 change.open：(执行事件位置, 外部引用)。
fn executed_change(conn: &Connection, scope: &str, plugin: &str) -> Result<Option<(i64, String)>> {
    let mut stmt = conn
        .prepare_cached(
            "SELECT pos, json_extract(payload, '$.id'), json_extract(payload, '$.outcome.external_ref')
             FROM events WHERE stream = ?1 AND kind = ?2
               AND json_extract(payload, '$.outcome.external_ref') IS NOT NULL
             ORDER BY pos DESC",
        )
        .st()?;
    let rows = stmt
        .query_map(rusqlite::params![scope, kinds::EFFECT_EXECUTED], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })
        .st()?
        .collect::<std::result::Result<Vec<_>, _>>()
        .st()?;
    for (pos, id, r) in rows {
        let st = effect_state(conn, &id)?;
        if st.record.request.kind == EffectKind::ChangeOpen && st.record.request.plugin == plugin {
            return Ok(Some((pos, r)));
        }
    }
    Ok(None)
}

/// 位置 `after` 之后，承诺上是否落过 `plugin` 报的 `review.submitted(approve)`。
fn approved_since(conn: &Connection, scope: &str, plugin: &str, after: i64) -> Result<bool> {
    let mut stmt = conn
        .prepare_cached(
            "SELECT payload FROM events
             WHERE stream = ?1 AND kind = ?2 AND pos > ?3
               AND json_extract(payload, '$.source') = ?4",
        )
        .st()?;
    let rows = stmt
        .query_map(
            rusqlite::params![scope, kinds::EXTERNAL_OBSERVED, after, plugin],
            |r| r.get::<_, String>(0),
        )
        .st()?
        .collect::<std::result::Result<Vec<_>, _>>()
        .st()?;
    for p in rows {
        if let Ok(o) = serde_json::from_str::<ObservedEvent>(&p)
            && is_approval(&o.event)
        {
            return Ok(true);
        }
    }
    Ok(false)
}
