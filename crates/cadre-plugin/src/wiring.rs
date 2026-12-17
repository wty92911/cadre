//! serve 里的一轮接线：每个插件轮询落账并唤醒承诺 → 给已验收的承诺申请下一步副作用 →
//! 执行已过守门或已获批准的副作用 → 观察已执行的副作用。出错只记日志，下一轮重试。

use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use cadre_kernel::Kernel;
use cadre_types::*;

use crate::{PluginConfig, PluginHost, RetryPolicy};

/// realm 里配置的所有插件。
pub struct Wiring {
    hosts: Vec<PluginHost>,
    /// 任一副作用执行失败就停（`cadre serve --halt-on-effect-error`，审计 005 E5）。
    halt_on_effect_error: bool,
    /// 停下的原因。停下之后 [`Self::round`] 什么都不做。
    halted: Option<String>,
}

impl Wiring {
    /// 按配置启动全部插件。
    pub fn start(configs: Vec<PluginConfig>) -> Result<Self> {
        let hosts = configs
            .into_iter()
            .map(PluginHost::start)
            .collect::<Result<Vec<_>>>()?;
        Ok(Self {
            hosts,
            halt_on_effect_error: false,
            halted: None,
        })
    }

    /// 试运行用（审计 005 E5）：关闭自动重试；任一副作用执行失败，本轮立即停止后续的执行和观察，
    /// 之后的轮次什么都不做，由调用方（serve）看 [`Self::halted`] 退出。
    pub fn halt_on_effect_error(mut self) -> Self {
        self.halt_on_effect_error = true;
        for h in &mut self.hosts {
            h.set_retry(RetryPolicy::none());
        }
        self
    }

    /// 退避等待的取消标志（serve 的 Ctrl-C）。
    pub fn with_cancel(mut self, cancel: Arc<AtomicBool>) -> Self {
        for h in &mut self.hosts {
            h.set_cancel(cancel.clone());
        }
        self
    }

    /// 因副作用失败停下的原因；没停返回 `None`。
    pub fn halted(&self) -> Option<&str> {
        self.halted.as_deref()
    }

    pub fn ids(&self) -> Vec<String> {
        self.hosts.iter().map(|h| h.id().to_string()).collect()
    }

    /// 跑一轮，返回人看的日志行。
    pub fn round(&mut self, kernel: &Kernel) -> Vec<String> {
        let mut logs = Vec::new();
        if self.halted.is_some() {
            return logs;
        }
        let halt = self.halt_on_effect_error;
        for host in &mut self.hosts {
            let id = host.id().to_string();
            match round_one(host, kernel, halt, &mut logs) {
                Ok(Some(why)) => {
                    logs.push(format!(
                        "!! 副作用失败，按 --halt-on-effect-error 停止后续写入：{why}"
                    ));
                    self.halted = Some(why);
                    break;
                }
                Ok(None) => {}
                Err(e) => logs.push(format!("插件 {id} 本轮出错（下一轮重试）：{}", e.message)),
            }
        }
        logs
    }
}

/// 跑一个插件的一轮。`halt` 时任一副作用执行失败就立即返回 `Some(原因)`，不再执行和观察后面的。
fn round_one(
    host: &mut PluginHost,
    kernel: &Kernel,
    halt: bool,
    logs: &mut Vec<String>,
) -> Result<Option<String>> {
    let id = host.id().to_string();
    let polled = host.poll_routed(kernel)?;
    for u in &polled.unrouted_records {
        logs.push(unrouted_line(u));
    }
    for w in &polled.wakes {
        if w.reopened {
            logs.push(format!(
                "{} 收到 {}，已重开等待派工",
                w.commitment,
                w.kind.as_str()
            ));
        } else {
            logs.push(format!("{} 收到 {}", w.commitment, w.kind.as_str()));
        }
    }
    let supports = host.description().effects.clone();
    for st in kernel.request_followup_effects(&id, &supports)? {
        if st.status == EffectStatus::AwaitingPrincipal {
            logs.push(format!(
                "! {} 申请 {}，等你拍板：cadre show {}",
                st.record.scope,
                st.record.request.kind.as_str(),
                st.record.id
            ));
        }
    }
    let mine: Vec<EffectState> = kernel
        .effects()?
        .into_iter()
        .filter(|e| e.record.request.plugin == id)
        .collect();
    for st in mine.iter().filter(|e| e.status == EffectStatus::Approved) {
        // 冻结待核对的合并不执行，也不当成执行失败（审计 006 G2）：冻结和路由同一事务落账，
        // 本轮执行阶段之前就生效。
        if let Some(why) = kernel.effect_frozen(&st.record.id)? {
            logs.push(format!(
                "! {} {} 冻结待核对，没有执行：{why}。核对后 cadre approve {} 解除",
                st.record.id,
                st.record.request.kind.as_str(),
                st.record.scope
            ));
            continue;
        }
        let was_verified = kernel
            .commitment(&st.record.scope)
            .is_ok_and(|c| c.status == CommitmentStatus::Verified);
        match host.execute_approved(kernel, &st.record.id) {
            Ok(done) if done.status == EffectStatus::AwaitingPrincipal => logs.push(format!(
                "! {} {} 自动放行的依据已失效（{}），转待拍板：cadre show {}",
                done.record.id,
                done.record.request.kind.as_str(),
                done.record.gate_source,
                done.record.id
            )),
            Ok(done) if done.status == EffectStatus::Denied => logs.push(format!(
                "{} {} 按当前配置不允许执行（{}），已拒绝",
                done.record.id,
                done.record.request.kind.as_str(),
                done.record.gate_source
            )),
            // 审计 004 C1：只有真的执行了才报已执行；被前一条的结果作废的、还在等批准的按实际状态列出。
            Ok(done) if done.status == EffectStatus::Rejected => logs.push(format!(
                "{} {} 已作废，没有执行：cadre show {}",
                done.record.id,
                done.record.request.kind.as_str(),
                done.record.id
            )),
            Ok(done) if !matches!(done.status, EffectStatus::Executed | EffectStatus::Observed) => {
                logs.push(format!(
                    "{} {} 没有执行，当前状态 {:?}：cadre show {}",
                    done.record.id,
                    done.record.request.kind.as_str(),
                    done.status,
                    done.record.id
                ))
            }
            Ok(done) => logs.push(format!(
                "{} {} 已执行（{}）{}",
                done.record.id,
                done.record.request.kind.as_str(),
                done.authority.map_or("?", |a| a.label()),
                done.outcome
                    .as_ref()
                    .and_then(|o| o.external_ref.as_deref())
                    .map(|r| format!("：{r}"))
                    .unwrap_or_default()
            )),
            Err(e) => {
                logs.push(format!("{} 执行失败：{}", st.record.id, e.message));
                if halt {
                    return Ok(Some(format!(
                        "{} {} 执行失败：{}",
                        st.record.id,
                        st.record.request.kind.as_str(),
                        e.message
                    )));
                }
                // 合并被平台拒绝时内核可能已把承诺重开（head 离开了验收提交）。
                let scope = &st.record.scope;
                if was_verified
                    && kernel
                        .commitment(scope)
                        .is_ok_and(|c| c.status == CommitmentStatus::Active)
                {
                    logs.push(format!(
                        "{scope} 的 {} 被平台拒绝，已重开等待派工",
                        st.record.request.kind.as_str()
                    ));
                }
            }
        }
    }
    for st in kernel
        .effects()?
        .into_iter()
        .filter(|e| e.record.request.plugin == id && e.status == EffectStatus::Executed)
        .filter(|e| e.outcome.as_ref().is_some_and(|o| o.external_ref.is_some()))
    {
        let seen = observe_unrouted(kernel, &st.record.id)?;
        match host.observe(kernel, &st.record.id) {
            Ok(o) if o.status == EffectStatus::Observed => {
                logs.push(format!("{} 已确认生效", st.record.id));
            }
            // 合并的观察对不上绑定值（审计 006 H3）：不算确认，新记的未路由本轮打印。
            Ok(_) => {
                for u in observe_unrouted(kernel, &st.record.id)?.split_off(seen.len()) {
                    logs.push(unrouted_line(&u));
                }
            }
            // 观察出错落账可查（审计 005 E3）；同一副作用同一原因只记一次、只打印一次。
            Err(e) => {
                if kernel.record_observe_error(&id, &st.record.id, &e.message)? {
                    logs.push(format!(
                        "! 未路由：{} 查询是否生效出错（下一轮重试）：{}",
                        st.record.id, e.message
                    ));
                }
            }
        }
    }
    Ok(None)
}

/// 副作用 `effect` 观察阶段落的未路由记录，按落账顺序。
fn observe_unrouted(kernel: &Kernel, effect: &str) -> Result<Vec<UnroutedRecord>> {
    Ok(kernel
        .unrouted(None)?
        .into_iter()
        .map(|(_, u)| u)
        .filter(|u| u.stage == UNROUTED_STAGE_OBSERVE && u.event_id == effect)
        .collect())
}

/// 一条未路由记录给值守人看的一行（审计 005 E3）。
pub fn unrouted_line(u: &UnroutedRecord) -> String {
    let what = u
        .change
        .as_deref()
        .or(u.external_ref.as_deref())
        .map(|r| format!(" {r}"))
        .unwrap_or_default();
    let candidates = if u.candidates.is_empty() {
        String::new()
    } else {
        format!("；候选 {}", u.candidates.join("、"))
    };
    // 和 status 的汇总行一样以"! 未路由"开头（审计 006 H4），值守人按前缀过滤。
    format!(
        "! 未路由：插件 {} 的 {} {}{} 没有处理：{}{}",
        u.source, u.kind, u.event_id, what, u.reason, candidates
    )
}
