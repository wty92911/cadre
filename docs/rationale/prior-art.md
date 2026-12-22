# 同类项目

> 资料截至 2026 年 12 月，以各项目的最新文档为准。这里只记录对 cadre 设计有影响的部分。

## Paperclip

[paperclipai/paperclip](https://github.com/paperclipai/paperclip)：开源、自托管，把一群 agent 当成一家公司来运营。

- 特点：
  - 组织架构图，agent 有角色、头衔和汇报关系，任务沿层级委派；
  - 按 agent 设月度预算，到限即停，预算扣减是原子的；
  - 心跳：agent 按计划醒来，看有没有活，干完回到空闲；也可以由事件触发；
  - 不自己做 agent，而是协调 Claude Code、Codex、Cursor 等现成的 agent。
- 借鉴：预算原子扣减（ECO-2）；自带 agent、自己只做组织层的定位。
- 不同：cadre 不用头衔和组织架构图（ADR-004）；角色是带权限、可见范围和考核的席位；有凭证闸门和独立审计；有基于回放基准的进化回路；内核不调用大模型；工作和个人数据硬隔离。

## Gas Town 与 Beads

[Gas Town](https://github.com/gastownhall/gastown)：Steve Yegge 的多 agent 编排器，建在他的 [Beads](https://github.com/steveyegge/beads) 之上。Beads 是一个基于 git 的任务与记忆层。

- 特点：
  - 一组有名字的角色（Mayor、Polecats、Refinery、Witness、Deacon 等）；
  - 工作状态通过 Beads 持久化在 git 里，agent 重启也不丢上下文。
- 借鉴：
  - 状态放在 agent 外面（CON-1）；
  - 按顺序合入的思路（Refinery），对应 cadre 的按冲突面控并发（ECO-6）；
  - 巡检角色（Witness），对应停滞与打转检测（AUT-5）。
- 不同：
  - 有评论认为它的概念太多、彼此重叠（例如 [Maggie Appleton 的笔记](https://maggieappleton.com/gastown)），所以 cadre 设了概念预算（ADR-004）；
  - cadre 不以 git 为账本，而是由内核单写（ADR-002），git 只放代码。

## Agent Client Protocol（ACP）

[ACP](https://agentclientprotocol.com) 是编辑器（客户端）和 coding agent 之间的开放协议，Zed 发起，已有注册表和几十个 agent 实现。cadre 把它当作运行器协议之一：内核扮演 ACP 客户端，就能驱动任何 ACP agent（ADR-005）。

## 各家 ADE 和 CLI 自带的子 agent 与多 agent 能力

它们解决的是单个会话内部的分工。cadre 不替代它们，会话里照常可以用（见[总体架构 · 有机执行](../design/01-architecture.md#有机执行内核管什么不管什么)）。cadre 解决的是会话之外的问题：跨会话的连续性、验收、授权、预算、注意力和进化。

## 代码契约与静态真值工具（如 Cantus）

[Cantus](https://github.com/wty92911/cantus) 等工具解决的是**仓库内部的代码真值与一键验证问题**：活契约树、模块依赖拓扑与跨语言静态禁令（`cantus check`）、随项目阶段演进的一键验证入口（`cantus verify`）、编辑前按路径注入约束（`cantus context` + Hook）、工程品味沉淀（`cantus taste`）。

cadre 与它**职责正交、松耦合配合**（[ADR-015](decisions.md#adr-015-与代码契约工具如-cantus正交解耦)）：
- **代码真值工具 / 仓库脚本管“代码怎么守规矩、这一阶段要跑哪些检查”**（收口成一个简洁命令，如 `make verify` 或 `cantus verify`）；
- **cadre 管“一支 agent 团队怎么把目标做完并证明做完了”**（目标与承诺拆解、席位分工、跨会话交接、绑定提交 `sha` 的验收凭证、单向门审批与简报）。

两者互不依赖，可以各自单独使用；一起用时，只需把 `make verify` 或 `cantus verify` 作为一条普通的 `--check` 挂进 `cadre commit new`，由 `cadre run` 生成凭证过闸门即可。过了就是默认前提，汇报里不用刷屏复述跑了哪些检查。

## 前身

作者在工作中做过的 Issue / MR 编排工具。吸收了什么、暴露了什么问题，见[路线图 · 与前身的关系](../roadmap.md#与前身的关系)。
