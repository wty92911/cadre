//! 观察者事件落账与副作用守门（协议 §8）。
//!
//! - 插件不能直接写账本：它返回的事件由这里加上来源、可信度和内核时间后落账（`external.observed`）。
//! - 副作用先过静态默认门级表（[`EffectKind::default_gate`]）：act / act_and_log 才能执行；
//!   ask 落账为待拍板（`decision.escalated`），不执行；deny 只落账请求和结论。

use cadre_types::*;
use rusqlite::{Connection, OptionalExtension};
use serde_json::json;

use crate::store::{self, Draft, SqlExt, storage, to_value};
use crate::{Ctx, Kernel, invalid, invalid_state, query as q};

/// meta 表里插件游标的键前缀。
const CURSOR_PREFIX: &str = "watch_cursor:";

impl Kernel {
    /// 插件上次 `watch.poll` 返回的游标。
    pub fn watch_cursor(&self, plugin: &str) -> Result<Option<String>> {
        self.read(|conn| store::meta_get(conn, &format!("{CURSOR_PREFIX}{plugin}")))
    }

    /// 把插件返回的一批事件落到 `stream`（目标或承诺）上，并更新游标，同一事务。
    ///
    /// - 身份和信任来自 `trust`（realm 配置），不信插件自报。只有可证明账号的插件
    ///   （`attests_principal`）报的负责人账号事件才可信；其余一律不可信（AUT-4）。
    ///   插件自报的 `principal.acted` 若账号不在负责人账号里，整批拒收。
    /// - 去重按结构化键 `(source, 事件 ID)` 查 `external.observed`，和会话幂等键不在一个空间。
    ///   同一键类型不同算冲突，整批回滚。
    /// - `expected_cursor` 是发起轮询时读到的游标；当前游标已经变了就整批回滚（比较后再写）。
    ///
    /// 返回新落账的事件（重复的事件跳过）。
    pub fn record_observations(
        &self,
        trust: &PluginTrust,
        stream: &str,
        expected_cursor: Option<&str>,
        poll: PollResult,
    ) -> Result<Vec<Event>> {
        self.set_plugin_trust(trust.clone());
        self.write(|cx| {
            q::scope(cx.conn, stream)?;
            let routed = observe_batch(cx, trust, expected_cursor, poll, &mut |_, _| {
                Ok(Some(stream.to_string()))
            })?;
            Ok(routed.into_iter().map(|(_, e)| e).collect())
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

    pub(crate) fn gate_effect(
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
        // 合并必须绑定目标基线（审计 005 D1）：不接受只给 SHA 的申请，执行时也不补值。
        if request.kind == EffectKind::GitMerge
            && request
                .params
                .get("base")
                .and_then(serde_json::Value::as_str)
                .is_none_or(|b| b.trim().is_empty())
        {
            return Err(invalid(
                "git.merge 申请没有目标基线（params.base）",
                "在 params 里写明要合进的分支；不知道基线就先在平台上确认，不要申请",
            ));
        }
        let (gate, gate_source) = gate_of(cx, scope, &request)?;
        let record = EffectRecord {
            id: cx.next_id("E")?,
            scope: scope.to_string(),
            request,
            gate,
            gate_source: gate_source.into(),
        };
        let requested = cx.emit(
            Draft::new(scope, kinds::EFFECT_REQUESTED, actor, to_value(&record)?).epoch(epoch),
        )?;
        let status = match gate {
            GateLevel::Act | GateLevel::ActAndLog => EffectStatus::Approved,
            GateLevel::Deny => EffectStatus::Denied,
            GateLevel::Ask => {
                escalate(cx, &record, gate, &requested)?;
                EffectStatus::AwaitingPrincipal
            }
        };
        let authority = (status == EffectStatus::Approved).then_some(EffectAuthority::Auto);
        Ok(EffectState {
            record,
            status,
            outcome: None,
            authority,
        })
    }

    /// 执行前核验（审计 003 H1）：插件宿主调 `effect.execute` 之前必须调这里，
    /// 只有返回 `Approved` 的才交给插件。
    ///
    /// - 自动放行的：按**当前**配置（静态门级表、目标种类与归属、插件信任）重新守门。
    ///   仍能执行就原样返回；结果变成 ask 就落 `effect.rechecked` 和 `decision.escalated`，转待拍板；
    ///   变成 deny 就落 `effect.rechecked`，转被拒。原 `effect.requested` 不改写。
    /// - 负责人批准的：批准只对这一个副作用有效，照常执行；只有当前结果为 deny（目标种类不符等）时转被拒。
    /// - 其余状态原样返回，调用方不执行。
    pub fn authorize_effect(&self, id: &str) -> Result<EffectState> {
        self.write(|cx| {
            let mut st = effect_state(cx.conn, id)?;
            if st.status != EffectStatus::Approved {
                return Ok(st);
            }
            let (gate, source) = gate_of(cx, &st.record.scope, &st.record.request)?;
            let keep = match st.authority {
                Some(EffectAuthority::Principal) => gate != GateLevel::Deny,
                _ => gate.executes(),
            };
            if keep {
                return Ok(st);
            }
            let rechecked = cx.emit(Draft::new(
                &st.record.scope,
                kinds::EFFECT_RECHECKED,
                &Actor::Kernel {
                    component: "gate".into(),
                },
                json!({
                    "id": id,
                    "gate": gate,
                    "gate_source": source,
                    "was": {
                        "gate": st.record.gate,
                        "gate_source": st.record.gate_source,
                        "authority": st.authority,
                    },
                }),
            ))?;
            st.record.gate = gate;
            st.record.gate_source = recheck_source(source);
            st.authority = None;
            st.status = if gate == GateLevel::Ask {
                escalate(cx, &st.record, gate, &rechecked)?;
                EffectStatus::AwaitingPrincipal
            } else {
                EffectStatus::Denied
            };
            Ok(st)
        })
    }

    /// 副作用当前状态（由账本事件推出）。
    pub fn effect(&self, id: &str) -> Result<EffectState> {
        self.read(|conn| effect_state(conn, id))
    }

    /// 插件执行完成后记账。只有已过守门（act / act_and_log）且还没执行的副作用能记。
    /// 执行的是 change.open、且范围是承诺时，外部引用同时记在承诺上（`commitment.updated` 的 `change_ref`）。
    pub fn record_effect_executed(&self, id: &str, outcome: EffectOutcome) -> Result<EffectState> {
        self.write(|cx| {
            let st = Self::transition_in(
                cx,
                id,
                kinds::EFFECT_EXECUTED,
                EffectStatus::Executed,
                |st| {
                    st.outcome = Some(outcome.clone());
                    json!({ "id": id, "outcome": outcome, "authority": st.authority })
                },
            )?;
            if st.record.request.kind == EffectKind::ChangeOpen
                && let Some(r) = outcome.external_ref.as_deref()
                && q::find_commitment(cx.conn, &st.record.scope)?.is_some()
            {
                cx.emit(
                    Draft::new(
                        &st.record.scope,
                        kinds::COMMITMENT_UPDATED,
                        &Actor::Kernel {
                            component: "wiring".into(),
                        },
                        json!({ "id": st.record.scope, "change_ref": r }),
                    )
                    .taint(plugin_text(&st.record.request.plugin)),
                )?;
            }
            Ok(st)
        })
    }

    /// 插件执行失败，不知道类别（当作可重试的失败，不动承诺）。
    pub fn record_effect_failed(&self, id: &str, error: &str) -> Result<EffectState> {
        self.record_effect_failed_as(id, error, None)
    }

    /// 插件执行失败，带插件给的中性类别 `kind`（JSON-RPC 错误的 `data.kind`，记进
    /// `effect.failed`）。`git.merge` 失败且类别是 [`crate::FAILURE_REJECTED`]、绑定的又是
    /// 承诺当前的验收提交时，承诺自动重开（见协议 §8「接线」）。
    pub fn record_effect_failed_as(
        &self,
        id: &str,
        error: &str,
        kind: Option<&str>,
    ) -> Result<EffectState> {
        self.record_effect_failed_detail(id, error, kind, serde_json::Value::Null)
    }

    /// 同 [`Self::record_effect_failed_as`]，另把插件给的结构化细节（例如合并失败后读回的实际字段、
    /// 限流的下次允许时间，审计 005 E4、E5）记进 `effect.failed` 的 `detail`。细节来自插件，只供人核对。
    pub fn record_effect_failed_detail(
        &self,
        id: &str,
        error: &str,
        kind: Option<&str>,
        detail: serde_json::Value,
    ) -> Result<EffectState> {
        let kind = kind.map(str::trim).filter(|k| !k.is_empty());
        self.write(|cx| {
            let (st, failed) =
                Self::transition_event(cx, id, kinds::EFFECT_FAILED, EffectStatus::Failed, |_| {
                    let mut p = json!({ "id": id, "error": error, "kind": kind });
                    if !detail.is_null() {
                        p["detail"] = detail.clone();
                    }
                    p
                })?;
            crate::wiring::after_effect_failed(cx, &st, kind, &failed)?;
            Ok(st)
        })
    }

    /// 宿主执行一次失败、随后会退避重试同一申请（审计 005 E5）：落 `effect.attempt_failed`，
    /// 不改副作用状态。`detail` 带插件给的类别、等待和下次允许执行的时间，供值守人逐次核对；
    /// 宿主也按这些记录数已经重试过几次，重启后不从零开始。只对待执行（Approved）的副作用有效。
    pub fn record_effect_attempt_failed(
        &self,
        id: &str,
        error: &str,
        detail: serde_json::Value,
    ) -> Result<()> {
        self.write(|cx| {
            let st = effect_state(cx.conn, id)?;
            if st.status != EffectStatus::Approved {
                return Err(invalid_state(
                    format!("副作用 {id} 处于 {:?}，不能记一次执行失败", st.status),
                    "只有待执行的副作用会被宿主重试",
                ));
            }
            let mut p = json!({ "id": id, "error": error });
            if let serde_json::Value::Object(m) = detail.clone() {
                for (k, v) in m {
                    p[k] = v;
                }
            }
            cx.emit(
                Draft::new(
                    &st.record.scope,
                    kinds::EFFECT_ATTEMPT_FAILED,
                    &Actor::Watcher {
                        plugin: st.record.request.plugin.clone(),
                    },
                    p,
                )
                .taint(plugin_text(&st.record.request.plugin)),
            )?;
            Ok(())
        })
    }

    /// 副作用已经落账的执行失败次数（`effect.attempt_failed` 条数），宿主据此限制重试次数。
    pub fn effect_attempts_failed(&self, id: &str) -> Result<usize> {
        self.read(|conn| {
            conn.query_row(
                "SELECT COUNT(*) FROM events WHERE kind = ?1 AND json_extract(payload, '$.id') = ?2",
                rusqlite::params![kinds::EFFECT_ATTEMPT_FAILED, id],
                |r| r.get::<_, i64>(0),
            )
            .st()
            .map(|n| n as usize)
        })
    }

    /// 同一申请已经退避等过的总毫秒数（`effect.attempt_failed` 的 `wait_ms` 之和），
    /// 宿主重启后累计等待接着算（审计 006 H2）。
    pub fn effect_waited_ms(&self, id: &str) -> Result<u64> {
        self.read(|conn| {
            conn.query_row(
                "SELECT COALESCE(SUM(json_extract(payload, '$.wait_ms')), 0) FROM events
                 WHERE kind = ?1 AND json_extract(payload, '$.id') = ?2",
                rusqlite::params![kinds::EFFECT_ATTEMPT_FAILED, id],
                |r| r.get::<_, i64>(0),
            )
            .st()
            .map(|n| n.max(0) as u64)
        })
    }

    /// 插件 `plugin` 账本里记下的限流等待（审计 006 H2）：它执行的副作用里，最近一条执行记录
    /// （`effect.attempt_failed`、`effect.failed`、`effect.executed`）如果是带 `retry_at` 的限流失败，
    /// 返回那个下次允许执行的时间（Unix 毫秒）；之后又执行成功过、或没有限流记录返回 None。
    /// 是否已到期由调用方按本机时间判断。
    pub fn plugin_retry_at(&self, plugin: &str) -> Result<Option<i64>> {
        self.read(|conn| {
            let mut stmt = conn
                .prepare_cached(
                    "SELECT kind, json_extract(payload, '$.id'),
                            COALESCE(json_extract(payload, '$.retry_at'),
                                     json_extract(payload, '$.detail.retry_at'))
                     FROM events WHERE kind IN (?1, ?2, ?3)
                       AND json_extract(payload, '$.id') IN (
                         SELECT json_extract(payload, '$.id') FROM events
                         WHERE kind = ?4 AND json_extract(payload, '$.request.plugin') = ?5)
                     ORDER BY pos DESC LIMIT 1",
                )
                .st()?;
            let row: Option<(String, String, Option<i64>)> = stmt
                .query_row(
                    rusqlite::params![
                        kinds::EFFECT_ATTEMPT_FAILED,
                        kinds::EFFECT_FAILED,
                        kinds::EFFECT_EXECUTED,
                        kinds::EFFECT_REQUESTED,
                        plugin
                    ],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()
                .st()?;
            Ok(row
                .and_then(|(kind, _, at)| (kind != kinds::EFFECT_EXECUTED).then_some(at).flatten()))
        })
    }

    /// 观察到副作用已经生效（AUT-8）。只对已执行的副作用有效。
    /// `plugin` 是做观察的插件（宿主配置的 ID），必须是执行该副作用的那个。
    pub fn record_effect_observed(
        &self,
        id: &str,
        plugin: &str,
        observation: EffectObservation,
    ) -> Result<EffectState> {
        self.write(|cx| {
            let mut st = effect_state(cx.conn, id)?;
            if st.record.request.plugin != plugin {
                return Err(invalid(
                    format!(
                        "副作用 {id} 由插件 {} 执行，插件 {plugin} 不能替它记观察",
                        st.record.request.plugin
                    ),
                    "交给执行它的插件的宿主观察",
                ));
            }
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
            // 合并的观察也核对变更身份和绑定值（审计 006 H3）：对不上不算确认，记未路由。
            if let Some(why) =
                crate::wiring::merge_observation_mismatch(cx.conn, &st, &observation.detail)?
            {
                let d = &observation.detail;
                let text = |k: &str| {
                    d.get(k)
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_string)
                };
                crate::wiring::record_unrouted(
                    cx,
                    UnroutedRecord {
                        source: plugin.to_string(),
                        event_id: id.to_string(),
                        kind: "effect.observe".into(),
                        external_ref: st.outcome.as_ref().and_then(|o| o.external_ref.clone()),
                        change: text("change"),
                        head_sha: text("head_sha"),
                        stage: UNROUTED_STAGE_OBSERVE.into(),
                        reason: format!("观察到的合并和申请对不上，不算确认生效：{why}"),
                        candidates: vec![st.record.scope.clone()],
                        occurred_at: None,
                    },
                )?;
                return Ok(st);
            }
            cx.emit(
                Draft::new(
                    &st.record.scope,
                    kinds::EFFECT_OBSERVED,
                    &Actor::Watcher {
                        plugin: st.record.request.plugin.clone(),
                    },
                    json!({ "id": id, "observation": observation }),
                )
                .taint(plugin_text(&st.record.request.plugin)),
            )?;
            st.status = EffectStatus::Observed;
            Ok(st)
        })
    }

    fn transition_in(
        cx: &Ctx<'_>,
        id: &str,
        kind: &'static str,
        to: EffectStatus,
        payload: impl FnOnce(&mut EffectState) -> serde_json::Value,
    ) -> Result<EffectState> {
        Self::transition_event(cx, id, kind, to, payload).map(|(st, _)| st)
    }

    /// 同 [`Self::transition_in`]，同时返回落账的事件。
    fn transition_event(
        cx: &Ctx<'_>,
        id: &str,
        kind: &'static str,
        to: EffectStatus,
        payload: impl FnOnce(&mut EffectState) -> serde_json::Value,
    ) -> Result<(EffectState, Event)> {
        {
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
            let ev = cx.emit(
                Draft::new(
                    &st.record.scope,
                    kind,
                    &Actor::Watcher {
                        plugin: st.record.request.plugin.clone(),
                    },
                    p,
                )
                .taint(plugin_text(&st.record.request.plugin)),
            )?;
            st.status = to;
            Ok((st, ev))
        }
    }
}

/// 按当前配置给一次副作用请求守门：返回门级和来源。申请时和执行前核验（审计 003 H1）共用。
fn gate_of(
    cx: &Ctx<'_>,
    scope: &str,
    request: &EffectRequest,
) -> Result<(GateLevel, &'static str)> {
    let default = request.kind.default_gate();
    // 带目标的副作用要核对目标（审计 001 第 6 项、审计 002 N1）：
    // - 账本里已知目标是另一种对象（比如拿议题的地址做 change.comment）：拒绝；
    // - 不是 cadre 自己创建、也没在范围内由负责人登记过的同类对象：act / act_and_log 转 ask。
    Ok(
        match (request.target.as_deref(), request.kind.target_kind()) {
            (_, _) if default == GateLevel::Deny => (default, "default-table"),
            (Some(target), Some(want)) => {
                let known = TargetFacts::collect(cx, scope, &request.plugin, target)?;
                if known.kinds.iter().any(|k| *k != want) {
                    (GateLevel::Deny, "target-kind-mismatch")
                } else if default.executes() && !known.owned.contains(&want) {
                    (GateLevel::Ask, "ownership-unknown")
                } else {
                    (default, "default-table")
                }
            }
            (Some(_), None) if default.executes() => (GateLevel::Ask, "ownership-unknown"),
            _ => (default, "default-table"),
        },
    )
}

/// 重新核验后门级来源的写法：`recheck:<来源>`。
fn recheck_source(source: &str) -> String {
    format!("recheck:{source}")
}

/// ask 的副作用进待拍板队列（`decision.escalated`），由 `cause` 引起。
fn escalate(cx: &Ctx<'_>, record: &EffectRecord, gate: GateLevel, cause: &Event) -> Result<()> {
    let kernel = Actor::Kernel {
        component: "gate".into(),
    };
    cx.emit(
        Draft::new(
            &record.scope,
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
        .caused_by(cause),
    )?;
    Ok(())
}

/// 一批插件事件落账的公共部分：校验游标、负责人、去重，按 `route` 决定落到哪条流
/// （返回 None 的事件不落账，只推进游标）。返回落账的 (原事件, 账本事件)。
pub(crate) fn observe_batch(
    cx: &Ctx<'_>,
    trust: &PluginTrust,
    expected_cursor: Option<&str>,
    poll: PollResult,
    route: &mut dyn FnMut(&Connection, &WatchEvent) -> Result<Option<String>>,
) -> Result<Vec<(WatchEvent, Event)>> {
    let plugin = trust.plugin.as_str();
    if plugin.trim().is_empty() {
        return Err(invalid("插件 ID 为空", "用 realm 配置里登记的插件 ID"));
    }
    let cursor_key = format!("{CURSOR_PREFIX}{plugin}");
    let current = store::meta_get(cx.conn, &cursor_key)?;
    if current.as_deref() != expected_cursor {
        return Err(invalid_state(
            format!(
                "插件 {plugin} 的游标已从 {} 变为 {}，这次轮询过时了",
                expected_cursor.unwrap_or("（空）"),
                current.as_deref().unwrap_or("（空）")
            ),
            "同一插件的轮询要串行；重新读游标再轮询",
        ));
    }
    let actor = Actor::Watcher {
        plugin: plugin.to_string(),
    };
    let untrusted = Taint::Untrusted {
        source: format!("plugin:{plugin}"),
    };
    let mut out = Vec::new();
    for ev in poll.events {
        let named_principal = trust.principals.iter().any(|p| p == &ev.actor.account);
        if ev.kind == ExternalKind::PrincipalActed && !named_principal {
            return Err(invalid(
                format!(
                    "插件 {plugin} 报告 principal.acted，但账号 {} 不是负责人",
                    ev.actor.account
                ),
                "插件只报事实；是不是负责人由内核按配置的账号判定，检查插件映射或负责人账号配置",
            ));
        }
        if let Some(prev) = q::observed_external_kind(cx.conn, plugin, &ev.id)? {
            if prev != ev.kind.as_str() {
                return Err(invalid(
                    format!(
                        "插件 {plugin} 的事件 {} 已经以 {prev} 落账，这次报成 {}",
                        ev.id,
                        ev.kind.as_str()
                    ),
                    "同一事件 ID 只能对应一种事件；检查插件的事件 ID 生成",
                ));
            }
            continue;
        }
        let Some(stream) = route(cx.conn, &ev)? else {
            continue;
        };
        let by_principal = trust.attests_principal && named_principal;
        let taint = if by_principal {
            Taint::Trusted
        } else {
            untrusted.clone()
        };
        let observed = ObservedEvent {
            source: plugin.to_string(),
            event: ev.clone(),
            by_principal,
            attested: trust.attests_principal,
            observed_at: cx.now,
        };
        let d = Draft::new(
            &stream,
            kinds::EXTERNAL_OBSERVED,
            &actor,
            to_value(&observed)?,
        )
        .taint(taint);
        out.push((ev, cx.emit(d)?));
    }
    if let Some(c) = poll.cursor {
        store::meta_set(cx.conn, &cursor_key, &c)?;
    }
    Ok(out)
}

/// payload 里带插件返回的 detail 或错误文本的事件：内容不可信，状态迁移由内核按事件种类推出。
fn plugin_text(plugin: &str) -> Taint {
    Taint::Untrusted {
        source: format!("plugin:{plugin}"),
    }
}

/// 账本里关于一个副作用目标的已知事实（只看同一插件）。
#[derive(Debug, Default)]
struct TargetFacts {
    /// 已知它是哪种对象：cadre 用 change.open 开出来的是变更请求；
    /// 经重新核验的负责人事件按事件类型说明种类。
    kinds: Vec<TargetKind>,
    /// 在本范围或上级目标里归属成立的种类。
    owned: Vec<TargetKind>,
}

impl TargetFacts {
    fn collect(cx: &Ctx<'_>, scope: &str, plugin: &str, target: &str) -> Result<Self> {
        let mut out = Self::default();
        if target.trim().is_empty() {
            return Ok(out);
        }
        let conn = cx.conn;
        let chain = q::scope_chain(conn, scope)?;
        let add = |kind: TargetKind, in_chain: bool, out: &mut Self| {
            if !out.kinds.contains(&kind) {
                out.kinds.push(kind);
            }
            if in_chain && !out.owned.contains(&kind) {
                out.owned.push(kind);
            }
        };
        // cadre 自己创建的：同一插件执行 change.open 返回的外部引用。
        let mut stmt = conn
            .prepare_cached(
                "SELECT json_extract(payload, '$.id') FROM events
                 WHERE kind = ?1 AND json_extract(payload, '$.outcome.external_ref') = ?2",
            )
            .st()?;
        let ids = stmt
            .query_map(rusqlite::params![kinds::EFFECT_EXECUTED, target], |r| {
                r.get::<_, String>(0)
            })
            .st()?
            .collect::<std::result::Result<Vec<_>, _>>()
            .st()?;
        for id in ids {
            let st = effect_state(conn, &id)?;
            if st.record.request.plugin == plugin
                && st.record.request.kind == EffectKind::ChangeOpen
            {
                add(
                    TargetKind::Change,
                    chain.contains(&st.record.scope),
                    &mut out,
                );
            }
        }
        // 范围内登记过的：同一插件报来、按当前配置重新核验过的负责人事件。
        let mut stmt = conn
            .prepare_cached(
                "SELECT stream, payload FROM events
                 WHERE kind = ?1
                   AND json_extract(payload, '$.source') = ?2
                   AND json_extract(payload, '$.external_ref') = ?3",
            )
            .st()?;
        let rows = stmt
            .query_map(
                rusqlite::params![kinds::EXTERNAL_OBSERVED, plugin, target],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
            )
            .st()?
            .collect::<std::result::Result<Vec<_>, _>>()
            .st()?;
        for (stream, payload) in rows {
            let Ok(o) = serde_json::from_str::<ObservedEvent>(&payload) else {
                continue;
            };
            if !principal_verified(&cx.trust, &o) {
                continue;
            }
            if let Some(kind) = o.event.kind.target_kind() {
                add(kind, chain.contains(&stream), &mut out);
            }
        }
        Ok(out)
    }
}

/// 一条落账的外部事件现在还能不能当负责人动作用（审计 002 N2）。三条都要满足：
/// 落账时就来自可证明账号的插件（`attested`，旧事件没有这个字段，一律不算）；
/// 这个插件现在仍登记为可证明账号；账号现在仍在负责人账号里。
/// 授权和投影用到负责人动作（ALN-5 关闭待拍板项、目标归属等）都要走这里，不能只看 `by_principal`。
pub(crate) fn principal_verified(trust: &[PluginTrust], o: &ObservedEvent) -> bool {
    o.by_principal
        && o.attested
        && trust.iter().any(|t| {
            t.plugin == o.source
                && t.attests_principal
                && t.principals.iter().any(|p| p == &o.event.actor.account)
        })
}

/// 从 `effect.*` 事件推出副作用状态。
pub(crate) fn effect_state(conn: &Connection, id: &str) -> Result<EffectState> {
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
                let authority = (status == EffectStatus::Approved).then_some(EffectAuthority::Auto);
                state = Some(EffectState {
                    record,
                    status,
                    outcome: None,
                    authority,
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
            kinds::EFFECT_APPROVED => {
                if let Some(s) = state.as_mut() {
                    s.status = EffectStatus::Approved;
                    s.authority = Some(EffectAuthority::Principal);
                }
            }
            kinds::EFFECT_RECHECKED => {
                if let Some(s) = state.as_mut() {
                    let gate: GateLevel = v
                        .get("gate")
                        .cloned()
                        .map(serde_json::from_value)
                        .transpose()
                        .map_err(storage)?
                        .unwrap_or(GateLevel::Ask);
                    s.record.gate = gate;
                    s.record.gate_source =
                        recheck_source(v.get("gate_source").and_then(|g| g.as_str()).unwrap_or(""));
                    s.authority = None;
                    s.status = match gate {
                        GateLevel::Deny => EffectStatus::Denied,
                        _ => EffectStatus::AwaitingPrincipal,
                    };
                }
            }
            kinds::EFFECT_REJECTED => {
                if let Some(s) = state.as_mut() {
                    s.status = EffectStatus::Rejected;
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
