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
//! - git.merge 绑定最近一次验收的提交（`params.sha`，审计 003 H4）。承诺因返工离开已验收状态时，
//!   它上面还没执行的合并申请作废（内核落 `effect.rejected`，`voided = true`）；
//!   负责人批准和插件执行前都再核对一次承诺状态和 SHA，对不上就不批、不执行。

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
                let Some(sha) = verified_sha(cx.conn, &c.id)? else {
                    continue;
                };
                let req = EffectRequest {
                    kind: EffectKind::GitMerge,
                    plugin: plugin.to_string(),
                    target: Some(change_ref),
                    params: json!({ "commitment": c.id, "branch": branch, "sha": sha }),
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

    /// 插件执行副作用之前的最后一次核对（审计 003 H4）：git.merge 绑定的提交必须仍是承诺
    /// 最近一次验收的提交，承诺也必须仍处在已验收状态。对不上就作废这条申请
    /// （落 `effect.rejected`，`voided = true`）并返回错误，调用方不得执行。
    /// 不是待执行状态的副作用原样返回，调用方按状态决定。
    pub fn preflight_effect(&self, id: &str) -> Result<EffectState> {
        let (st, refused) = self.write(|cx| {
            let mut st = effect_state(cx.conn, id)?;
            if st.status != EffectStatus::Approved {
                return Ok((st, None));
            }
            let Err(why) = merge_binding(cx.conn, &st)? else {
                return Ok((st, None));
            };
            void_effect(cx, &st, &why, None)?;
            st.status = EffectStatus::Rejected;
            Ok((st, Some(why)))
        })?;
        match refused {
            None => Ok(st),
            Some(why) => Err(invalid_state(
                format!("副作用 {id} 执行前核对没过，已作废，没有执行：{why}"),
                "承诺重新过闸门后，内核会按新的验收提交重新申请合并",
            )),
        }
    }

    fn resolve_effect(&self, id: &str, approve: bool, note: Option<&str>) -> Result<EffectState> {
        self.write(|cx| {
            let mut st = effect_state(cx.conn, id)?;
            if st.status == EffectStatus::Rejected
                && let Some(why) = voided_reason(cx.conn, id)?
            {
                return Err(invalid_state(
                    format!("副作用 {id} 已作废，不能再批准或拒绝：{why}"),
                    "承诺重新过闸门后，内核会按新的验收提交重新申请；批准新的那条",
                ));
            }
            if approve
                && st.status == EffectStatus::AwaitingPrincipal
                && let Err(why) = merge_binding(cx.conn, &st)?
            {
                return Err(invalid_state(
                    format!("不能批准副作用 {id}：{why}"),
                    "这条申请绑定的不是当前的验收结果；等承诺重新过闸门、内核重新申请后批准新的那条",
                ));
            }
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
        // 返工：承诺离开已验收状态，它上面还没执行的合并申请作废（审计 003 H4）。
        for st in effects_on_scope(cx.conn, &c.id)? {
            if st.record.request.kind == EffectKind::GitMerge
                && matches!(
                    st.status,
                    EffectStatus::AwaitingPrincipal | EffectStatus::Approved
                )
            {
                let why = format!("承诺 {} 因{reason}回到进行中，申请绑定的验收提交作废", c.id);
                void_effect(cx, &st, &why, Some(event))?;
            }
        }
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

/// 承诺最近一次过闸门时验收的提交（声明里的 sha）。没过过闸门就是 None。
fn verified_sha(conn: &Connection, commitment: &str) -> Result<Option<String>> {
    let claim: Option<String> = conn
        .query_row(
            "SELECT json_extract(payload, '$.claim') FROM events
             WHERE stream = ?1 AND kind = ?2 ORDER BY pos DESC LIMIT 1",
            rusqlite::params![commitment, kinds::COMMITMENT_VERIFIED],
            |r| r.get::<_, Option<String>>(0),
        )
        .optional()
        .st()?
        .flatten();
    match claim {
        Some(id) => Ok(Some(q::claim(conn, &id)?.sha)),
        None => Ok(None),
    }
}

/// git.merge 绑定的提交是否仍然有效（审计 003 H4）。外层 Err 是存储错误；
/// 内层 Err 是对不上的原因（给人看）。别的副作用一律有效。
fn merge_binding(conn: &Connection, st: &EffectState) -> Result<std::result::Result<(), String>> {
    if st.record.request.kind != EffectKind::GitMerge {
        return Ok(Ok(()));
    }
    let Some(sha) = st
        .record
        .request
        .params
        .get("sha")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
    else {
        return Ok(Err(
            "合并申请没有绑定验收时的提交（params.sha），不知道要合的是哪一版".into(),
        ));
    };
    let Some(c) = q::find_commitment(conn, &st.record.scope)? else {
        // 目标范围上的合并没有验收可比，只要求带上 sha，由平台按 sha 核对 head。
        return Ok(Ok(()));
    };
    if c.status != CommitmentStatus::Verified {
        return Ok(Err(format!(
            "承诺 {} 现在是 {}，不在已验收状态（例如评审要求返工后回到了进行中），申请绑定的提交 {sha} 已不是验收结果",
            c.id,
            status_name(c.status)
        )));
    }
    match verified_sha(conn, &c.id)? {
        Some(v) if v == sha => Ok(Ok(())),
        Some(v) => Ok(Err(format!(
            "承诺 {} 最近一次验收的提交是 {v}，申请绑定的是 {sha}",
            c.id
        ))),
        None => Ok(Err(format!("承诺 {} 没有过闸门的记录", c.id))),
    }
}

fn status_name(s: CommitmentStatus) -> String {
    serde_json::to_value(s)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_else(|| format!("{s:?}"))
}

/// 作废一条还没执行的副作用：内核落 `effect.rejected`（`voided = true`，带原因），之后不会执行。
fn void_effect(cx: &Ctx<'_>, st: &EffectState, why: &str, cause: Option<&Event>) -> Result<()> {
    let mut d = Draft::new(
        &st.record.scope,
        kinds::EFFECT_REJECTED,
        &wiring_actor(),
        json!({ "id": st.record.id, "note": why, "voided": true }),
    );
    if let Some(e) = cause {
        d = d.caused_by(e);
    }
    cx.emit(d)?;
    Ok(())
}

/// 副作用被内核作废的原因；不是作废的返回 None。
fn voided_reason(conn: &Connection, id: &str) -> Result<Option<String>> {
    conn.query_row(
        "SELECT json_extract(payload, '$.note') FROM events
         WHERE kind = ?1 AND json_extract(payload, '$.id') = ?2
           AND json_extract(payload, '$.voided') = 1
         ORDER BY pos DESC LIMIT 1",
        rusqlite::params![kinds::EFFECT_REJECTED, id],
        |r| r.get::<_, Option<String>>(0),
    )
    .optional()
    .st()
    .map(Option::flatten)
}

/// 范围上的所有副作用（不分插件），按申请顺序。
fn effects_on_scope(conn: &Connection, scope: &str) -> Result<Vec<EffectState>> {
    let mut stmt = conn
        .prepare_cached(
            "SELECT json_extract(payload, '$.id') FROM events
             WHERE stream = ?1 AND kind = ?2 ORDER BY pos",
        )
        .st()?;
    let ids = stmt
        .query_map(rusqlite::params![scope, kinds::EFFECT_REQUESTED], |r| {
            r.get::<_, String>(0)
        })
        .st()?
        .collect::<std::result::Result<Vec<_>, _>>()
        .st()?;
    ids.iter().map(|id| effect_state(conn, id)).collect()
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    fn kernel_and_goal() -> (Kernel, Id) {
        let k = Kernel::in_memory(Default::default(), Arc::new(SystemClock)).unwrap();
        let g = k
            .create_goal(
                &Actor::Principal,
                NewGoal {
                    title: "合并".into(),
                    intent: "按验收提交合并".into(),
                    charter: String::new(),
                    mode: GoalMode::Deliver,
                    parent: None,
                    project: None,
                },
                WriteOpts::default(),
            )
            .unwrap()
            .id;
        (k, g)
    }

    #[test]
    fn merge_without_sha_is_not_approved_and_legacy_approval_is_voided_before_execute() {
        // 审计 003 H4：合并申请必须绑定提交。修复前批准、还没执行的旧申请没有 sha，执行前作废。
        let (k, g) = kernel_and_goal();
        let st = k
            .request_effect(
                &Actor::Principal,
                &g,
                EffectRequest {
                    kind: EffectKind::GitMerge,
                    plugin: "plat".into(),
                    target: Some("plat://changes/1".into()),
                    params: json!({}),
                },
            )
            .unwrap();
        assert_eq!(st.status, EffectStatus::AwaitingPrincipal);
        let id = st.record.id.clone();
        let e = k.approve_effect(&id, None).unwrap_err();
        assert!(e.to_string().contains("params.sha"), "{e}");
        assert_eq!(
            k.effect(&id).unwrap().status,
            EffectStatus::AwaitingPrincipal
        );

        // 旧版本落下的批准。
        k.write(|cx| {
            cx.emit(Draft::new(
                &g,
                kinds::EFFECT_APPROVED,
                &Actor::Principal,
                json!({ "id": id }),
            ))
        })
        .unwrap();
        assert_eq!(k.effect(&id).unwrap().status, EffectStatus::Approved);
        let e = k.preflight_effect(&id).unwrap_err();
        assert!(e.to_string().contains("已作废"), "{e}");
        assert_eq!(k.effect(&id).unwrap().status, EffectStatus::Rejected);
        // 作废的不能再批准，并说明原因。
        let e = k.approve_effect(&id, None).unwrap_err();
        assert!(e.to_string().contains("已作废"), "{e}");
        assert!(e.to_string().contains("params.sha"), "{e}");
        // 作废不算执行：执行记账也被拒。
        assert!(
            k.record_effect_executed(
                &id,
                EffectOutcome {
                    external_ref: None,
                    change: None,
                    detail: Value::Null
                }
            )
            .is_err()
        );
    }

    #[test]
    fn other_effects_pass_preflight_unchanged() {
        let (k, g) = kernel_and_goal();
        let st = k
            .request_effect(
                &Actor::Principal,
                &g,
                EffectRequest {
                    kind: EffectKind::ChangeOpen,
                    plugin: "plat".into(),
                    target: None,
                    params: json!({ "branch": "b", "title": "t" }),
                },
            )
            .unwrap();
        assert_eq!(st.status, EffectStatus::Approved);
        assert_eq!(
            k.preflight_effect(&st.record.id).unwrap().status,
            EffectStatus::Approved
        );
    }
}
