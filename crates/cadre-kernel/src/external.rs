//! 观察者事件落账与副作用守门（协议 §8）。
//!
//! - 插件不能直接写账本：它返回的事件由这里加上来源、可信度和内核时间后落账（`external.observed`）。
//! - 副作用先过静态默认门级表（[`EffectKind::default_gate`]）：act / act_and_log 才能执行；
//!   ask 落账为待拍板（`decision.escalated`），不执行；deny 只落账请求和结论。

use cadre_types::*;
use rusqlite::Connection;
use serde_json::json;

use crate::store::{self, Draft, SqlExt, storage, to_value};
use crate::{Ctx, Kernel, invalid, invalid_state, query as q};

/// meta 表里插件游标的键前缀。
const CURSOR_PREFIX: &str = "watch_cursor:";

/// 幂等键：同一插件的同一事件只落账一次。
fn observed_key(plugin: &str, id: &str) -> String {
    format!("external:{plugin}:{id}")
}

impl Kernel {
    /// 插件上次 `watch.poll` 返回的游标。
    pub fn watch_cursor(&self, plugin: &str) -> Result<Option<String>> {
        self.read(|conn| store::meta_get(conn, &format!("{CURSOR_PREFIX}{plugin}")))
    }

    /// 把插件返回的一批事件落到 `stream`（目标或承诺）上，并更新游标，同一事务。
    ///
    /// `principals` 是负责人在该插件平台上的账号；只有这些账号写的事件可信，
    /// 其余一律标为不可信（AUT-4）。插件自报的 `principal.acted` 若账号不在其中，整批拒收。
    /// 返回新落账的事件（重复的事件跳过）。
    pub fn record_observations(
        &self,
        plugin: &str,
        stream: &str,
        principals: &[String],
        poll: PollResult,
    ) -> Result<Vec<Event>> {
        if plugin.trim().is_empty() {
            return Err(invalid("插件 ID 为空", "用 plugin.describe 返回的 id"));
        }
        self.write(|cx| {
            q::scope(cx.conn, stream)?;
            let actor = Actor::Watcher {
                plugin: plugin.to_string(),
            };
            let mut out = Vec::new();
            for ev in poll.events {
                let by_principal = principals.iter().any(|p| p == &ev.actor.account);
                if ev.kind == ExternalKind::PrincipalActed && !by_principal {
                    return Err(invalid(
                        format!(
                            "插件 {plugin} 报告 principal.acted，但账号 {} 不是负责人",
                            ev.actor.account
                        ),
                        "插件只报事实；是不是负责人由内核按配置的账号判定，检查插件映射或负责人账号配置",
                    ));
                }
                let key = observed_key(plugin, &ev.id);
                if q::idempotent_event(cx.conn, &key)?.is_some() {
                    continue;
                }
                let taint = if by_principal {
                    Taint::Trusted
                } else {
                    Taint::Untrusted {
                        source: format!("plugin:{plugin}"),
                    }
                };
                let observed = ObservedEvent {
                    source: plugin.to_string(),
                    event: ev,
                    by_principal,
                    observed_at: cx.now,
                };
                let mut d = Draft::new(
                    stream,
                    kinds::EXTERNAL_OBSERVED,
                    &actor,
                    to_value(&observed)?,
                )
                .taint(taint);
                d.idempotency_key = Some(key);
                out.push(cx.emit(d)?);
            }
            if let Some(c) = poll.cursor {
                store::meta_set(cx.conn, &format!("{CURSOR_PREFIX}{plugin}"), &c)?;
            }
            Ok(out)
        })
    }

    /// Principal 或内核组件请求一个副作用，在 `scope` 上落账并守门。
    /// 会话请求走 [`Kernel::request_effect_as_session`]，身份由令牌换来。
    pub fn request_effect(
        &self,
        actor: &Actor,
        scope: &str,
        request: EffectRequest,
    ) -> Result<EffectState> {
        if matches!(actor, Actor::Session { .. }) {
            return Err(invalid(
                "request_effect 不接受会话身份",
                "会话请求副作用要带令牌（request_effect_as_session）",
            ));
        }
        self.write(|cx| Self::gate_effect(cx, actor, None, scope, request))
    }

    /// 会话请求副作用：校验令牌和租约，在会话所在范围上落账并守门。
    pub fn request_effect_as_session(
        &self,
        token: &crate::SessionToken,
        request: EffectRequest,
    ) -> Result<EffectState> {
        self.write(|cx| {
            let s = Self::session_for_write(cx.conn, token)?;
            let actor = Actor::Session {
                id: s.id.clone(),
                seat: s.seat,
                runner: s.runner.clone(),
                model: s.model.clone(),
            };
            Self::gate_effect(cx, &actor, Some(s.epoch), &s.scope, request)
        })
    }

    fn gate_effect(
        cx: &Ctx<'_>,
        actor: &Actor,
        epoch: Option<u64>,
        scope: &str,
        request: EffectRequest,
    ) -> Result<EffectState> {
        q::scope(cx.conn, scope)?;
        if request.plugin.trim().is_empty() {
            return Err(invalid("副作用没有指定插件", "填上执行它的插件 ID"));
        }
        let gate = request.kind.default_gate();
        let record = EffectRecord {
            id: cx.next_id("E")?,
            scope: scope.to_string(),
            request,
            gate,
            gate_source: "default-table".into(),
        };
        let requested = cx.emit(
            Draft::new(scope, kinds::EFFECT_REQUESTED, actor, to_value(&record)?).epoch(epoch),
        )?;
        let status = match gate {
            GateLevel::Act | GateLevel::ActAndLog => EffectStatus::Approved,
            GateLevel::Deny => EffectStatus::Denied,
            GateLevel::Ask => {
                let kernel = Actor::Kernel {
                    component: "gate".into(),
                };
                cx.emit(
                    Draft::new(
                        scope,
                        kinds::DECISION_ESCALATED,
                        &kernel,
                        json!({
                            "effect": record.id,
                            "question": format!(
                                "是否执行副作用 {}（{}）？",
                                record.request.kind.as_str(),
                                record.request.target.as_deref().unwrap_or("无目标")
                            ),
                            "gate": gate,
                        }),
                    )
                    .caused_by(&requested),
                )?;
                EffectStatus::AwaitingPrincipal
            }
        };
        Ok(EffectState {
            record,
            status,
            outcome: None,
        })
    }

    /// 副作用当前状态（由账本事件推出）。
    pub fn effect(&self, id: &str) -> Result<EffectState> {
        self.read(|conn| effect_state(conn, id))
    }

    /// 插件执行完成后记账。只有已过守门（act / act_and_log）且还没执行的副作用能记。
    pub fn record_effect_executed(&self, id: &str, outcome: EffectOutcome) -> Result<EffectState> {
        self.effect_transition(id, kinds::EFFECT_EXECUTED, EffectStatus::Executed, |st| {
            st.outcome = Some(outcome.clone());
            json!({ "id": id, "outcome": outcome })
        })
    }

    /// 插件执行失败。
    pub fn record_effect_failed(&self, id: &str, error: &str) -> Result<EffectState> {
        self.effect_transition(
            id,
            kinds::EFFECT_FAILED,
            EffectStatus::Failed,
            |_| json!({ "id": id, "error": error }),
        )
    }

    /// 观察到副作用已经生效（AUT-8）。只对已执行的副作用有效。
    pub fn record_effect_observed(
        &self,
        id: &str,
        observation: EffectObservation,
    ) -> Result<EffectState> {
        self.write(|cx| {
            let mut st = effect_state(cx.conn, id)?;
            if st.status != EffectStatus::Executed {
                return Err(invalid_state(
                    format!("副作用 {id} 处于 {:?}，不能记观察结果", st.status),
                    "只有已执行的副作用需要观察",
                ));
            }
            if !observation.effective {
                // 还没生效：不改状态，调用方过一会儿再查。
                return Ok(st);
            }
            cx.emit(Draft::new(
                &st.record.scope,
                kinds::EFFECT_OBSERVED,
                &Actor::Watcher {
                    plugin: st.record.request.plugin.clone(),
                },
                json!({ "id": id, "observation": observation }),
            ))?;
            st.status = EffectStatus::Observed;
            Ok(st)
        })
    }

    fn effect_transition(
        &self,
        id: &str,
        kind: &'static str,
        to: EffectStatus,
        payload: impl FnOnce(&mut EffectState) -> serde_json::Value,
    ) -> Result<EffectState> {
        self.write(|cx| {
            let mut st = effect_state(cx.conn, id)?;
            if st.status != EffectStatus::Approved {
                return Err(invalid_state(
                    format!(
                        "副作用 {id} 处于 {:?}（门级 {:?}），不能执行",
                        st.status, st.record.gate
                    ),
                    "只有守门结果为 act / act_and_log 且未执行的副作用可以执行；ask 要等负责人拍板",
                ));
            }
            let p = payload(&mut st);
            cx.emit(Draft::new(
                &st.record.scope,
                kind,
                &Actor::Watcher {
                    plugin: st.record.request.plugin.clone(),
                },
                p,
            ))?;
            st.status = to;
            Ok(st)
        })
    }
}

/// 从 `effect.*` 事件推出副作用状态。
fn effect_state(conn: &Connection, id: &str) -> Result<EffectState> {
    let mut stmt = conn
        .prepare_cached(
            "SELECT kind, payload FROM events
             WHERE kind LIKE 'effect.%' AND json_extract(payload, '$.id') = ?1
             ORDER BY pos",
        )
        .st()?;
    let rows = stmt
        .query_map([id], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })
        .st()?;
    let mut state: Option<EffectState> = None;
    for row in rows {
        let (kind, payload) = row.st()?;
        let v: serde_json::Value = serde_json::from_str(&payload).map_err(storage)?;
        match kind.as_str() {
            kinds::EFFECT_REQUESTED => {
                let record: EffectRecord = serde_json::from_value(v).map_err(storage)?;
                let status = match record.gate {
                    GateLevel::Act | GateLevel::ActAndLog => EffectStatus::Approved,
                    GateLevel::Ask => EffectStatus::AwaitingPrincipal,
                    GateLevel::Deny => EffectStatus::Denied,
                };
                state = Some(EffectState {
                    record,
                    status,
                    outcome: None,
                });
            }
            kinds::EFFECT_EXECUTED => {
                if let Some(s) = state.as_mut() {
                    s.status = EffectStatus::Executed;
                    s.outcome = v
                        .get("outcome")
                        .cloned()
                        .map(serde_json::from_value)
                        .transpose()
                        .map_err(storage)?;
                }
            }
            kinds::EFFECT_FAILED => {
                if let Some(s) = state.as_mut() {
                    s.status = EffectStatus::Failed;
                }
            }
            kinds::EFFECT_OBSERVED => {
                if let Some(s) = state.as_mut() {
                    s.status = EffectStatus::Observed;
                }
            }
            _ => {}
        }
    }
    state.ok_or_else(|| q::not_found("副作用", id))
}
