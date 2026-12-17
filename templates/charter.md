---
# 契约模板。立约时 Steward 会根据你的一句话起草，你只需要修改和批准。
mode: deliver              # deliver | improve | explore | maintain
realm: personal
projects: [notes]          # 可以跨同一 realm 内的多个项目
horizon: 6w                # 预计跨度；维持型写 ongoing
tranches:                  # 分期拨款（ECO-1）
  - name: 第一期
    budget: { agent_hours: 20, usd: 0, max_concurrency: 4 }
    attention: { max_interrupts: 3 }
    gate: "冲突合并方案在模拟断网测试中跑通"
  - name: 第二期
    budget: { agent_hours: 40, max_concurrency: 6 }
    attention: { max_interrupts: 2 }
    gate: "终态全部验收"
reserved_decisions: []     # 除单向门之外，你还想亲自拍板的事
final_acceptance: notify   # notify：终态通过后通知你；principal：要你亲自验收
---

# <目标名>

## 意图

为什么做，做成了对谁有什么用。一两段即可。所有下级会话的交接包都会带这一段原文。

## 终态

做成是什么样。每一条都要能检验：

- [ ] 机器可查：……（会变成闸门复跑的检查）
- [ ] 需要判断：……（由审计逐条给结论）

## 约束与红线

- 不能做的事、不能碰的东西。

## 不做什么

- 明确排除的范围，防止蔓延。

## 止损

- 出现什么情况就停下来问你，或者直接停。

## 前提与假设

- 这个计划依赖哪些前提。红队会逐条攻击它们。

## 背景与资料

- 链接、已有结论、已经排除的路线。
