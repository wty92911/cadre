# 席位

> 完整定义在 [defaults/seats.toml](../../defaults/seats.toml)。机制编号见[机制注册表](../rationale/mechanisms.md)。

## 席位不是人设

一个角色要同时具备下面六样，才算一个席位。缺任何一样，它就只是提示词里的一个称呼，不要建。

| 要素 | 含义 | 谁来执行 |
|---|---|---|
| 权限 | 能对账本做哪些写操作、能申请哪些副作用 | 守门（Cedar 策略）|
| 可见范围 | 交接包里给什么、不给什么 | 交接包编译器 |
| 触发 | 什么事件会让内核拉起这个席位 | 路由规则 |
| 派工约束 | 用什么档位、是否必须换模型家族、能否续聊 | 调度 |
| 输出 | 必须交回的结构化对象 | 书记官（schema 校验）|
| 考核 | 影响派工和抽检的战绩 | 遥测投影 |

席位的提示词只由一句 purpose 和输出 schema 生成，其余内容来自组织协议和交接包。不写"你是一名资深架构师"这类话。

## 一览

| 席位 | 填充者 | 一句话 | 典型触发 | 和别人最不一样的约束 |
|---|---|---|---|---|
| Steward 负责人 | agent | 对一个目标的结果负责 | 拨款、失租、待处理事件、期末 | 每个目标同一时刻只有一个；不能审自己的声明 |
| Operator 执行者 | agent | 把一块工作做完并交凭证 | Steward 申请、认领承诺 | 只能写自己承诺的范围；可以在预算切片内再要人 |
| Auditor 审计 | agent | 核实声明是不是真的 | 声明提交（按风险与抽检）| 换模型家族；看不到执行者的推理和你的偏好；必须复现 |
| Challenger 红队 | agent | 攻击前提和计划 | 立约、单向门、期末、一致同意、定期 | 能看你的偏好，并专门挑战它；质询必须可证伪 |
| Curator 组织发展 | agent | 维护组织的记忆和制度 | 定时、目标结束 | 只能提案；碰不到宪法、测试集和自己的权限 |
| Chief 幕僚长 | agent | 跨目标统筹，替你挡一层 | 每周、熔断、目标冲突、注意力超额 | 授权介于 Steward 和你之间 |
| Principal | 你 | 董事会 | 立约、单向门、制度变更 | 注意力有预算 |

## 各席位要点

### Steward
- 借鉴：Amazon 的单线程负责人；任务式指挥里的下级指挥官。
- 怎么干完全自己定：自己做、申请 Operator、切子目标、用宿主自带的子 agent，都可以。
- 内核检查的义务：
  - 20 分钟内要有检查点，否则失租；
  - 期末前要回应所有 high 级质询；
  - 声明人和审计人必须是不同的模型家族。
- 考核：每期进展与预算之比、上报次数和被推翻率、交接后的接手成功率、逃逸缺陷。

### Operator
- 借鉴：华为的"让听得见炮声的人呼唤炮火"。在预算切片内可以直接申请人手和资源，不必层层上报。
- 看得到：意图链、自己承诺的验收、相关决定、上一班检查点、相关教训和偏好。别的承诺要主动查，按权限过滤。
- 义务：声明必须引用与提交 sha 匹配的凭证；改代码的承诺，检查点要带已推送的 sha。
- 考核：一次过闸率、审计发现（按严重度）、返工次数、成本。

### Auditor
- 借鉴：财务的制单与审核分离；丰田的现地现物。
- 看得到：验收、声明、凭证、diff 与产物、契约相关段落。
- 看不到：执行者检查点里的判断和推理、你的偏好、其他审计的结论。
- 每次都是新会话，模型家族与声明人不同；在自己的干净沙箱里检出提交，可以跑任何命令。
- 报告里的 `reproduced` 至少要有一项，否则报告无效。专门检查有没有动测试、调阈值、写特判（VER-5）。
- 考核：误放率（之后出现的逃逸缺陷）、误拦率（被裁决推翻）。

### Challenger
- 借鉴：华为的蓝军；"第十人"；Klein 的事前验尸。
- 一致同意触发：两个以上席位对高影响计划意见一致，又没有任何异议记录时，内核自动拉起。
- 质询格式：前提、反证、失效场景、严重度、**证伪测试**。给不出证伪测试的不算有效质询。
- 只能质询，不能拦截。但 high 级质询没有回应（接受、缓解，或驳回并说明理由），期末闸门不放行。
- 考核：事后被证实的比例；噪音比例，即被驳回且驳回正确的比例。

### Curator
- 借鉴：联想复盘；军队的 AAR；Holacracy 的治理会议；日落法。
- 可以写：摘要、教训（项目内直接生效，带有效期）、判例归纳、复盘、制度提案（附回放基准结果）。
- 不能：改宪法；看或改回放基准的测试集；改自己的权限；改守门核心。
- 考核：提案采纳率、采纳后成对指标的变化、被回滚次数。

### Chief
- 借鉴：幕僚长作为注意力防火墙；投资组合管理。
- 可以在组合预算内调拨，调整优先级和并发。超出 Steward 授权、但在 Chief 授权内的上报，由它直接裁决并进审计流。质量不合格的上报，它可以合并、改写或退回。
- 跨 realm 时只看汇总数字，不看内容（ORG-1）。
- 考核：你推翻它裁决的比例；你被打断的次数。

### Principal
- 只有你能：改宪法、批准放权类变更、维护评估集的测试集、批准跨 realm 迁移、拍板单向门。
- 入口：CLI、任何接了 cadre 的 agent、Web、通知渠道里的回复。

## 词表

动作：

- 账本类：`checkpoint.write` `commitment.write` `claim.submit` `decision.record` `decision.escalate` `message.send` `staff.request` `goal.child.create` `andon.pull` `tension.file` `audit.report` `challenge.raise` `lesson.write` `digest.write` `proposal.file` `budget.allocate` `decision.triage`
- `effect.request`：申请副作用的入口。真正放不放行，由守门按下面具体的副作用动作判定。
- 副作用类（属于动作组 `effects`）：`git.merge` `git.tag` `forge.write` `release.publish` `deploy` `message.external` `spend` `secret.issue` `data.delete` `knowledge.promote`

可见项：`charter` `intent_chain` `goal.state` `commitments` `acceptance` `checkpoints.full` `checkpoints.facts`（去掉判断和推理）`decisions.in_force` `claims` `receipts` `artifacts` `audit_reports` `challenges` `lessons` `cases` `profile.preferences` `telemetry` `portfolio`

## 代码席位

内核组件（书记官、司库、调度、守门、联络、观察者）的职责见[总体架构](01-architecture.md#内核组件)。它们没有提示词，所以不在 seats.toml 里。
