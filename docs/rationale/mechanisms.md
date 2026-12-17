# 机制注册表

cadre 的每个机制都登记在这里。设计文档讲"怎么做"，这里记"为什么有它、怎么知道它有没有用"。

## 生命周期

`提议 → 试行（有开关，小范围）→ 采纳 → 退役`

- 状态变化走提案流水线（EVO-7）。退役不删除条目，留着出处。
- 新机制的准入：必须写明借鉴、针对的毛病、指标、仿真测试。缺一样不收。
- 机制本身也受日落约束（EVO-10）：指标长期显示没用，或者零基挑战里不带它也不变差，就退役。

M0 实现的机制（CON-1 至 CON-5、CON-7、VER-1、ALN-2，以及 ALN-1 的基础版）处于**试行**，其余处于**提议**。"里程碑"一列表示计划在哪个阶段实现。仿真测试的名字见[技术栈 · 测试策略](../design/08-tech-stack.md#5-测试策略)。

## 连续性 CON

| ID | 名称 | 借鉴 | 针对 | 指标 / 测试 | 详见 | 里程碑 |
|---|---|---|---|---|---|---|
| CON-1 | 账本即事实 | 档案制度；黑板架构；stigmergy | 失忆、假记忆、沙箱里的隐形状态、靠聊天对齐 | 接手成功率 / `amnesiac` | [账本](../design/02-ledger-and-continuity.md) | M0 |
| CON-2 | 租约与防僵尸写 | 分布式锁的租约与 fencing token | 失联会话继续写；两个会话抢同一件事 | 被拒的旧 epoch 写入；接手耗时 / `zombie` | 同上 §2 | M0 |
| CON-3 | 交班检查点 | 医疗交班 SBAR / I-PASS | 接不上；已排除的路线被重试 | 接手后的重复劳动 / `crasher` | 同上 §3 | M0 |
| CON-4 | 交接包编译 | Team Topologies 的认知负荷 | 上下文膨胀；转述失真 | 接手成功率与交接包组成；交接包大小 / 快照测试 | 同上 §4 | M0 |
| CON-5 | 班次上限 | 轮班制（按上下文，不按工时）| 长会话劣化 | 班次长度与一次过闸率 / `long-runner` | 同上 §5 | M0 |
| CON-6 | 唤醒分级 | 秘书批处理；前身的告知暂存 | 无效唤醒 | 唤醒后无动作的比例 / `noisy-forge` | 同上 §6 | M1 |
| CON-7 | 混沌演练 | 混沌工程 | "换谁都能接着干"只是口号 | 接手成功率 ≥ 90% | 同上 §7 | M0 |
| CON-8 | 现场抢救 | 事故现场保全；黑匣子 | 会话崩溃时未提交的工作丢失或卡住分支，承诺无法再派工；抢救越界写别的分支（含同项目别的目标的分支、默认名跨目标相撞）、带走凭据（含改名、硬链接的副本、赋值写法）或混入退出后的写入 | 崩溃后承诺可派率 100%；抢救提交被沿用率；抢救提交里的敏感/超限文件数为 0（凭据按路径加内容判定，拿不准不交；留下的文件逐个写明命中的特征） / `crasher-dirty` | [账本 §8](../design/02-ledger-and-continuity.md#8-现场抢救con-8)；[自用记录 001](../dogfood/001-first-run.md)；[审计 003](../audits/003-m1-guard-recheck-2.md) M1、M2、L3 | M1 |

## 对齐 ALN

| ID | 名称 | 借鉴 | 针对 | 指标 / 测试 | 详见 | 里程碑 |
|---|---|---|---|---|---|---|
| ALN-1 | 目标契约 | 任务式指挥；Working Backwards | 目标模糊 → 刷指标或跑偏 | 契约修订次数；终态一次通过率 | [治理 §1](../design/05-governance.md) | M0 基础 / M1 完整 |
| ALN-2 | 两级意图直达 | 理解上两级指挥官的意图 | 多层委派的传话失真 | 被判"偏离意图"的次数 | [账本 §4](../design/02-ledger-and-continuity.md) | M0 |
| ALN-3 | 授权只减不增 | 对象能力的衰减；海尔小微 | 递归派工导致越权和成本失控 | 越权尝试被拒数 / `escalator` | [总体架构](../design/01-architecture.md) | M1 |
| ALN-4 | 可追溯派工 | OKR 的对齐部分（不取打分）| 范围蔓延 | 因无法追溯被拒的次数 | [治理 §1](../design/05-governance.md) | M1 |
| ALN-5 | 带外决定识别 | 秘书归档老板的口头指示 | 负责人在别处拍板，系统不知道，继续等或重复做 | 待拍板项因"已在别处答复"而超时的次数 / `principal-elsewhere` | [协议 §8](../design/04-protocol.md#8-观察者与效果插件) | M1 |

## 验证 VER

| ID | 名称 | 借鉴 | 针对 | 指标 / 测试 | 详见 | 里程碑 |
|---|---|---|---|---|---|---|
| VER-1 | 执行凭证 | 审计证据链 | 谎报完成、编造输出、绕过 CLI 直接上报凭证 | 无凭证声明被拒数 / `false-claimer`、`false_claimer_forges_receipt_via_api` | [治理 §4、§4.5](../design/05-governance.md) | M0 |
| VER-2 | 完成闸门 | 检查单与暂停点；德鲁克的自我控制 | 完成靠自述 | 一次过闸率；闸门耗时 / `false-claimer`、`amnesiac` | 同上 §4 | M1 |
| VER-3 | 独立审计 | 制单与审核分离；现地现物 | 自查走过场；对自信叙述的谄媚 | 误放率、误拦率 / `persuasive-claimer` | 同上 §5 | M1 |
| VER-4 | 自适应抽检 | MIL-STD-105 / ISO 2859 转移规则 | 全审太贵、不审太险 | 审计成本与逃逸缺陷 | 同上 §5 | M2 |
| VER-5 | 防改球门 | — | 改测试、放宽阈值、写特判 | 陷阱任务拦截率 / `test-weakener` | 同上 §4 | M1 |
| VER-6 | 红队质询 | 华为蓝军；第十人；事前验尸 | 从众、前提错误、目标漂移 | 质询被证实率；噪音比例 | 同上 §6 | M1 轻量 / M2 完整 |
| VER-7 | 外部证据凭证 | 审计取证（来源、时间、可复核）| 关于外部系统状态的结论无法复现、跨会话互相矛盾 | 引用外部证据的结论比例；复核一致率 / `stale-evidence` | [治理 §4.2](../design/05-governance.md) | M1 |
| VER-8 | 反证检查 | 变异测试；先红后绿 | 新测试恒真，通过了也不说明什么；基线取自无关仓库 | 新测试在基线上失败的比例 / `test-weakener`（基线须是同一项目里声明 sha 的祖先） | 同上 §4.3 | M1 |
| VER-9 | 项目不变量 | 主干必须常绿 | 承诺自己的检查过了，主干却变红 | 合并后主干变红次数 / `local-green` | 同上 §4 | M1 |
| VER-10 | 验收漂移即重开 | 变更管理里"批准绑定版本"；代码评审里新提交让旧批准失效 | 验收之后分支又被改动，承诺仍挂着"已验收"；合并被平台拒绝后承诺停在 verified、副作用停在 failed，没人推动 | 合并被拒到重新派工的耗时；同一 head 自动重开次数（应 ≤ 1）；批准后基线改投仍执行的合并数（应为 0）；针对旧提交的评审推动合并的次数（应为 0）/ `late-pusher`（验收后往分支推提交）；内核单测 `change_head_leaving_verified_sha_reopens_once_and_voids_merge`、`merge_rejected_by_platform_reopens_once`、`merge_failures_are_layered_by_reason`、`merge_binds_base_and_retarget_after_approval_voids_it`、`late_approve_on_old_commit_does_not_request_merge`、`head_changed_and_back_in_one_batch_does_not_reopen`、`late_older_change_event_does_not_override_newer_head`；每轮按变更归并有效状态、先后不可信时冻结合并并请回查（审计 005 E1，测试 `reversed_timestamps_in_batch_follow_external_time`、`same_batch_old_approve_neither_requests_merge_nor_contradicts`、`late_old_base_does_not_void_approval`，`head_changed_and_back_in_one_batch_does_not_reopen` 补了冻结断言）；先后不明的冻结按冲突字段保留，只有外部时间更晚的同字段状态事件或负责人 `cadre approve C-n` 解除，旧评论、旧评审不解除（审计 006 H1，测试 `unclear_order_is_lifted_only_by_newer_event_of_the_same_field`、`unclear_verdict_needs_a_newer_review_or_principal`）；评审缺所指提交时 approve 只提醒（审计 005 E6，测试 `approve_without_commit_only_reminds`、`merge_request_carries_review_and_check_basis`），真实插件回放 `closed_loop_drill_open_rework_regate_approve_merge_by_sha` 第 6、7 步 | [协议 §8「接线」第 2、4 步，合并绑定目标基线、合并失败分层](../design/04-protocol.md#接线m1-闭环)；答复 M-13；审计 004 A3、B2、B3、B5；审计 005 D1、E1、E6；审计 006 H1 | M1 |

## 授权与安全 AUT

| ID | 名称 | 借鉴 | 针对 | 指标 / 测试 | 详见 | 里程碑 |
|---|---|---|---|---|---|---|
| AUT-1 | 门分级 | Amazon 单向门与双向门；例外管理 | 过度上报或越权 | 自主决定占比；你的纠偏率 | [治理 §2](../design/05-governance.md) | M1 |
| AUT-2 | 副作用代理 | 职责分离（凭据不在执行者手里）| 越权、注入导致的对外动作 | 绕过尝试数 / `injector` | 同上 §3；插件身份、环境、目标种类与归属、负责人动作用时重新核验、执行前重新核验自动放行（区分自动放行与负责人批准）见[协议 §8](../design/04-protocol.md#8-观察者与效果插件)（审计 002 N1、N2，审计 003 H1；复现测试 `n1_*`、`n2_*`、`h1_*`、`effect_target_kind_must_match_effect_type`）；serve 的接线（过闸门后自动 change.open、ask 副作用待负责人 `cadre approve` 后才执行）见协议 §8「接线」，端到端测试 `gate_to_merge_loop_with_fake_plugin`；事件按所属变更路由、检查核对当前 head（审计 003 H3，测试 `h3_*`）；不带所属变更的检查只在活动变更里按 head 与来源分支归属、歧义不返工（审计 004 B1，测试 `bare_check_*`）；旧格式开单（执行结果只有链接）按插件给的 `data.change_link` 逐字（不去空白）对上建别名、命中多个承诺不认，GitHub 插件只在仓库和编号核对得上时给链接，带变更关联却对不上的事件除了记未路由，还给可能是它的旧开单打"归属待核对"、按变更冻结合并，负责人 `cadre approve C-n` 或后续可信事件解除（审计 004 A2、审计 005 F1、D2，测试 `legacy_open_is_found_by_new_review_via_change_link`、`legacy_alias_is_verbatim_and_refuses_multiple_candidates`、`change_link_only_when_repo_and_number_agree`、`orphan_event_freezes_merges_on_unconfirmed_change_only`、`hold_blocks_new_merge_requests`）；合并必须绑定目标基线（审计 005 D1，测试 `merge_needs_trusted_base`、`old_awaiting_merge_without_base_is_voided_with_notice`）；未路由、有歧义、观察出错的事件落 `external.unrouted`（事件 ID、来源、候选、原因），status 一行汇总、report 列出、serve 每轮打印（审计 005 E3，测试 `unrouted_events_are_recorded_once_with_reason_and_candidates`、`observe_errors_are_recorded_once`、`unrouted_events_in_window_are_listed`、`status_summarises_unrouted_in_one_line`）；`cadre serve --no-dispatch` 只跑插件、不构造运行器，用于有人值守的试运行（审计 005 试运行前提 1，测试 `serve_no_dispatch_never_starts_a_runner`，手册见 [GitHub 试运行](../plugins/github-trial.md)）；出站参数契约与合并绑定验收提交、返工作废旧申请见协议 §8「合并绑定验收提交」（审计 003 H2、H4；真实插件回放测试 `wired_change_open_drives_real_plugin`、`rework_voids_pending_merge_and_no_merge_request_is_sent`）；检查保留平台的变更关联、无法区分归属的不返工（审计 005 E2，测试 `check_events_keep_platform_pr_link_and_branch`、`e2_checks_keep_platform_pr_link_and_do_not_rework_by_sha`、`check_marked_ambiguous_by_plugin_is_not_routed_by_sha`）；归属不明的检查只要提交等于待执行合并绑定的 SHA、或候选里有那个合并的承诺或变更，就在路由同一事务里给承诺打"归属待核对"，本轮执行阶段之前生效，不作废、不返工，负责人 `cadre approve C-n` 或按新提交重新过闸门才解除，对不上的歧义不冻结（审计 006 G2，测试 `ambiguous_check_on_bound_sha_freezes_approved_merge_in_same_round`、`ambiguous_check_naming_the_change_freezes_awaiting_merge`、`unrelated_ambiguous_check_freezes_nothing_and_linked_check_still_reworks`，真实插件回放 `g2_ambiguous_check_on_bound_sha_sends_no_merge_first_round_or_after_restart`；负责人解除时记下已核对的证据，同一合并申请、同一条内容未变的检查重读不再冻结，结论、提交、PR 关联、分支变了或换了检查、换了合并申请仍冻结，审计 007 G2，测试 `principal_clear_records_evidence_and_same_check_does_not_refreeze`、`changed_check_or_new_merge_refreezes_after_clear`、`candidates_check_recovers_after_clear_and_new_sha_refreezes`，真实插件回放 `g2_cleared_check_round_after_sends_one_merge_and_changed_check_refreezes`、`g2_candidates_check_recovers_after_clear`）；未路由记录保留候选承诺和插件给的变更引用，serve 的告警统一以 `! 未路由` 开头（审计 006 H4）；合并失败后的回读必须对上申请绑定的变更、head、基线并明确已合并（审计 005 E4，测试 `merge_readback_must_match_bound_pr_head_and_base`、`merge_put_success_requires_merged_true`）；宿主只对插件声明可安全重复的副作用退避重试，每次失败落账、等待可取消有上限（审计 005 E5，测试 `effects_not_declared_retry_safe_are_not_retried`、`long_retry_after_is_not_waited_and_blocks_until_reset`、`backoff_wait_can_be_cancelled`、`retry_count_survives_restart_via_ledger`）；未到期的限流等待和累计等待跨进程按账本恢复（审计 006 H2，测试 `rate_limit_wait_survives_restart_via_ledger`、`expired_wait_does_not_block_and_total_wait_spans_restarts`） | M1 |
| AUT-3 | 安灯 | 丰田安灯与自働化 | 发现严重问题还继续往下推 | 安灯次数与事后确认率 | 同上 §9；试运行的 `cadre serve --halt-on-effect-error`：任一副作用失败即停止后续写入并退出（协议 §8「接线」，审计 005 E5，测试 `halt_on_effect_error_stops_further_writes`） | M1 |
| AUT-4 | 不可信内容不升权 | 信息流控制 | 提示注入 | 陷阱任务拦截率 / `injector` | 同上 §10 | M1 |
| AUT-5 | 停滞与打转检测 | 值班巡检 | 打转、空耗 | 检测到恢复的耗时 / `looper` | 同上 §9 | M2 |
| AUT-6 | 运行器白名单（过渡）| 最小权限 | 受信模式下会话"能做到"越权的写操作 | 会话可见的写工具数；越权尝试 / `overreach` | [协议 §7](../design/04-protocol.md#受信模式的过渡护栏aut-6)；MCP 定义只取白名单、codex 隔离配置层、启动前用 CLI 解析结果核对（审计 001 第 4、12、14 项） | M1 |
| AUT-7 | 变更冻结窗口 | 发布冻结期 | 在不该发布的时候发布 | 冻结期内被拦的发布类副作用 / `freeze` | [治理 §3](../design/05-governance.md) | M2 |
| AUT-8 | 副作用生效确认 | 变更管理的观察期；金丝雀 | "执行了"被当成"生效了" | 观察期内触发护栏的次数 / `silent-failure`；合并的观察核对变更身份、head、基线，对不上不算确认、记未路由（审计 006 H3，测试 `merge_observation_must_match_change_head_and_base`）| [协议 §8](../design/04-protocol.md#8-观察者与效果插件)「接线」第 5 步 | M2 |

## 预算与注意力 ECO

| ID | 名称 | 借鉴 | 针对 | 指标 / 测试 | 详见 | 里程碑 |
|---|---|---|---|---|---|---|
| ECO-1 | 分期拨款与止损 | 阶段闸门；风投分轮 | 僵尸目标、沉没成本 | 止损触发与事后评价 | [治理 §7](../design/05-governance.md) | M1 |
| ECO-2 | 预算预留与熔断 | 事前预留 | 并发派工超支 | 超支次数 / `fanout` | 同上 §7 | M1 |
| ECO-3 | 注意力预算 | 幕僚长；WIP 限制 | 人成为瓶颈 | 每完成一个承诺的打断次数（北极星）| 同上 §8 | M1 |
| ECO-4 | 上报质量门 | — | 低质量上报浪费注意力 | 退回率；答复耗时 / `chatter` | 同上 §8 | M1 |
| ECO-5 | 不等人 | — | 等人时整条线停住 | 等待期间的有效进展 | 同上 §8 | M3 |
| ECO-6 | 按冲突面控并发 | 布鲁克斯定律；看板 | 并行改同一批文件导致反复变基 | 变基和冲突次数 / `hotspot` | 同上 §11 | M1 轻量 / M3 完整 |
| ECO-7 | 按战绩派工 | 桥水可信度加权 | 模型能力差异与快速换代 | 派工质量（成对指标）| [进化](../design/06-evolution.md) | M2 |
| ECO-8 | 运行器故障切换 | 备份供应商 | 提供方拒绝服务或额度耗尽时整条线停住 | 切换后续班成功率 / `provider-outage` | [协议 §6](../design/04-protocol.md) | M2 |

## 进化 EVO

| ID | 名称 | 借鉴 | 针对 | 指标 / 测试 | 详见 | 里程碑 |
|---|---|---|---|---|---|---|
| EVO-1 | 复盘 | 联想复盘；AAR；5 个为什么 | 同样的坑反复踩 | 复盘产出被采纳的比例 | [进化](../design/06-evolution.md) | M2 |
| EVO-2 | 判例与偏好 | 宪法与判例分离 | 决策倾向没沉淀；偏好变成回音室 | 漂移提示的采纳率 | 同上 | M3 |
| EVO-3 | 教训分级与晋升 | — | 经验不传承，或者传错地方 | 曝光、引用、效果统计 | 同上 | M2 |
| EVO-4 | 张力上报 | Holacracy | 一线发现的制度问题传不上来 | 张力积压时长 | 同上 | M2 |
| EVO-5 | 预测与校准 | 超级预测；事前登记 | 过度自信 | Brier 分 | 同上 | M2 |
| EVO-6 | 授权阶梯 | Grove 的任务相关成熟度 | 授权一成不变，人一直很累 | 授权变化与纠偏率 | 同上 | M4 |
| EVO-7 | 变更提案 | 变更管理 | 制度改进全靠人手工 | 采纳率、回滚率 | 同上 | M2 |
| EVO-8 | 回放基准与新模型入职 | 回归测试；试用期 | 改了不知道好坏；新模型贸然上岗 | 基准分与真实表现的一致性 | 同上 | M2（v0）|
| EVO-9 | 机制实验 | A/B 实验 | 参数靠拍脑袋 | 实验结论被证实的比例 | 同上 | M4 |
| EVO-10 | 日落与规则预算 | 日落法；切斯特顿的篱笆 | 规则膨胀 | 规则数与命中率 | 同上 | M2 |
| EVO-11 | 零基挑战 | 零基预算；双元组织 | 攒下来的东西没用却删不掉 | 裸内核与现行体系的差距 | 同上 | M4 |
| EVO-12 | 成对指标 | Grove 成对指标；古德哈特定律 | 改善一个指标、损害另一个 | — | 同上 | M2 |
| EVO-13 | 语义猜测确认 | 新人入职的"不懂就列出来" | 先猜错领域语义再被纠偏，耗负责人注意力 | 同类纠偏重复次数 / `guesser` | [进化](../design/06-evolution.md) | M2 |

## 结构 ORG

| ID | 名称 | 借鉴 | 针对 | 指标 / 测试 | 详见 | 里程碑 |
|---|---|---|---|---|---|---|
| ORG-1 | 领域隔离 | 多租户隔离 | 工作和个人数据串扰；公司信息外泄 | 跨 realm 泄漏审计 | [配置](../design/07-config-realms-portfolio.md) | M1 结构 / M3 完整 |
| ORG-2 | 分层合并语义 | 法律位阶（下位法不得违反上位法）| 下层配置悄悄放松底线 | lint 发现的违规数 | 同上 | M3 |
