//! serve 里的一轮接线：每个插件轮询落账并唤醒承诺 → 给已验收的承诺申请下一步副作用 →
//! 执行已过守门或已获批准的副作用 → 观察已执行的副作用。出错只记日志，下一轮重试。

use cadre_kernel::Kernel;
use cadre_types::*;

use crate::{PluginConfig, PluginHost};

/// realm 里配置的所有插件。
pub struct Wiring {
    hosts: Vec<PluginHost>,
}

impl Wiring {
    /// 按配置启动全部插件。
    pub fn start(configs: Vec<PluginConfig>) -> Result<Self> {
        let hosts = configs
            .into_iter()
            .map(PluginHost::start)
            .collect::<Result<Vec<_>>>()?;
        Ok(Self { hosts })
    }

    pub fn ids(&self) -> Vec<String> {
        self.hosts.iter().map(|h| h.id().to_string()).collect()
    }

    /// 跑一轮，返回人看的日志行。
    pub fn round(&mut self, kernel: &Kernel) -> Vec<String> {
        let mut logs = Vec::new();
        for host in &mut self.hosts {
            let id = host.id().to_string();
            if let Err(e) = round_one(host, kernel, &mut logs) {
                logs.push(format!("插件 {id} 本轮出错（下一轮重试）：{}", e.message));
            }
        }
        logs
    }
}

fn round_one(host: &mut PluginHost, kernel: &Kernel, logs: &mut Vec<String>) -> Result<()> {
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
        match host.observe(kernel, &st.record.id) {
            Ok(o) if o.status == EffectStatus::Observed => {
                logs.push(format!("{} 已确认生效", st.record.id));
            }
            Ok(_) => {}
            // 观察出错落账可查（审计 005 E3）；同一副作用同一原因只记一次、只打印一次。
            Err(e) => {
                if kernel.record_observe_error(&id, &st.record.id, &e.message)? {
                    logs.push(format!(
                        "! {} 查询是否生效出错（下一轮重试）：{}",
                        st.record.id, e.message
                    ));
                }
            }
        }
    }
    Ok(())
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
    format!(
        "! 插件 {} 的 {} {}{} 没有处理：{}{}",
        u.source, u.kind, u.event_id, what, u.reason, candidates
    )
}
