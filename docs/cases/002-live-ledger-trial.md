# 案例 002：真实活跃账本只读试用暴露的 5 项摩擦

结论：在一个已有 800+ 条事件、跨多个项目的真实本地账本上试运行 `cadre status` / `report` / `--html`，正面验证了 `cadre + 仓库一键检查（cantus verify）` 松耦合闭环，也直接抓出 5 项真实工程摩擦：管道 `Broken pipe` panic、外部宿主会话的用量提示生硬、跨项目账本缺少 `--project` 筛选、废弃承诺无轻量化关闭途径、以及宿主并行子 Agent 时退化为主线程串行补打卡的现象。

## 1. 场景与目标

- **场景**：多 Agent 并行推进一个全栈业务系统交付（外部宿主派发多路子 Agent 并行开发与独立复核），使用本机共享账本（含历史项目与当前项目的 17 个目标、50+ 个承诺、841 条事件）。
- **目标**：用升级后的 `cadre` 二进制只读运行 `verify`、`status`、`report --since 24h` 及单文件 HTML 视图，检验真实使用摩擦。

## 2. 发生了什么

1. **管道下游提前关闭直接 panic**：运行 `cadre status --json | ...` 在下游提前退出时，stdout 触发 `Broken pipe (os error 32)` panic。
2. **外部宿主模式下的花费行提示尴尬**：窗口内 9 个会话全部通过外部宿主（`runner = manual`）接入，账本没有 `session.usage` 事件；`cadre report` 仍显示“token 和美元成本拿不到，账本里没有用量记录”，看起来像统计坏掉了。
3. **跨项目账本一屏混杂**：不同仓库的历史目标与废弃的 `open` 目标同时出现在 `cadre status` 默认视图里，拉低全局完成度读数，无法只聚焦当前仓库。
4. **宿主并发模式退化为“主线程补打卡”**：虽然宿主层面并行开了多个子 Agent，但账本里 0 个 `chief` / `steward` 会话，9 个会话全是 `operator (manual / unknown)` 串行按波次完成，说明让每个子 Agent 手工走 `join → export → brief → run → claim → release` 仍有接入摩擦。
5. **正面验证**：验收命令自然收敛为单一入口（`--check "cantus verify"` 或子集 `--only ...`），凭证均干净落账且退出码为 0，印证了 [ADR-015](../rationale/decisions.md#adr-015-与代码契约工具如-cantus正交解耦)。

## 3. 根因归类

- `机制缺失`（工程细节）：CLI stdout 未处理 `BrokenPipe`；`status` 缺少 `--project` 筛选。
- `呈现失真`：`report` 未区分“调度器漏记用量”和“外部宿主手工接入本来就由宿主统计用量”。
- `工具耦合 / 接入摩擦`：在自带子 Agent 编排的宿主中，子会话逐个手动 `join` + `export` 成本偏高，导致主线程替大家事后集中补交验收。

## 4. 改了什么（先修最实在的，不急着造新命令）

- **立刻修复的 3 项小改动**：
  1. `output::write_stdout_line` 静默处理 `BrokenPipe`，彻底消除管道 panic；
  2. `report` 识别全员 `manual` 外部宿主会话时显示“外部宿主接入，用量由宿主统计”（HTML 显示“由宿主统计”），仅在非 `manual` 调度会话缺失用量时提示“拿不到”；
  3. `cadre status` 增加 `--project <路径>` 筛选当前仓库目标，并在 HTML 目标卡片展示项目目录名。
- **暂不急着加的（观察后再定，防过度设计）**：
  - 单条承诺废弃（`commit abandon`）与宿主子 Agent 更轻量的介入方式先记录在案，观察下一轮实战后决定是简化接入手续还是调整命令，不盲目堆子命令。

## 5. 复查信号

1. 常用管道命令（`cadre status | head`、`cadre status --json | jq`）零 panic；
2. 在多项目机器上用 `cadre status --project .` 能否一眼看清当前项目状态；
3. 下一轮真实项目里，`chief` 会话与并行 `operator` 是否真正落地到账本中，而不再是单线程事后补打卡。
