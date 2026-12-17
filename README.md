# cadre

**你只定目标，一支 agent 团队长期把它做完、做好，而且越做越会做。**

cadre 是一个组织内核。它把目标、事实、授权、预算、验收和复盘写成代码里的机制；具体干活交给任何现成的 agent（Claude Code、Codex，或任何支持 ACP 的 agent），怎么干不做限制。

它不是看板，也不是 agent 框架。agent 随时可以被杀掉、被替换，接手者从账本编译出的交接包原地继续；说"做完了"必须附上可复现的凭证，过了闸门才算数。

```
$ cadre status
cadre  1 个目标 · 1 进行中 · 1 待开始 · 1 个会话运行中

G-2  修掉第一次自用暴露的摩擦                                               open
  ● C-1  交接包与闸门给出可直接复制的验收命令       S-1 · epoch 1 · 还剩 20 分钟
       下一步：补端到端测试
  ○ C-2  一个非常长的承诺标题，用来检查按终端宽度截断时以省略号结尾而且…  待开始

另有 1 个已关闭的目标未显示 · cadre status --all
→ cadre show C-1  # 看进展
```

## 快速开始

需要 Rust 1.85+，以及本机装好的 `claude` 或 `codex` CLI。

```sh
cargo install --git https://github.com/wty92911/cadre cadre

cadre init
cadre goal new --project . --title "给 CLI 加 --version" \
  --intent "用户要能一眼看到自己装的是哪个版本"
cadre commit new --goal G-1 --title "实现 --version" --check "cargo test"
cadre serve --runner claude-code     # 调度器：给承诺开班次，Ctrl-C 退出
cadre status                         # 另开一个终端看进展
```

在任何 agent 会话里也能加入：`cadre join --seat operator --scope C-1` 拿到令牌，然后用 `cadre brief`、`cadre checkpoint`、`cadre run -- <检查>`、`cadre claim` 干活。`cadre describe` 列出全部命令；所有命令都支持 `--json`。

## 它对付什么

单个 agent 已经很能干。但把一件要做几周的事交给它，会撞上一类和能力无关的问题：

| 毛病 | cadre 的机制 |
|---|---|
| 上下文越跑越长，换个会话就断片 | 事实全在账本；每个班次从交接包开始，班次有上限 |
| 说"做完了"却没验证 | 声明必须引用 `cadre run` 留下的凭证；闸门逐条核对 sha、命令和退出码 |
| 失联的会话还在写 | 租约加 epoch fencing，旧会话的写入一律被拒 |
| 原地打转 | 连续相同的下一步会触发打转检测，换人换思路 |
| 要么事事都问，要么该问的不问 | 决定分单向门和双向门；打断有预算（M1）|
| 规则越攒越多，没人清理 | 机制有指标和日落条款（M2）|

完整的毛病清单和对策见 [agent 的毛病与对策](docs/rationale/agent-pathologies.md)。

## 五条原则

1. **事实在外面，上下文只是缓存。** 持久状态全部在账本里，沙箱只是一次性的算力。
2. **管边界和结果，不管过程。** 内核只规定契约、授权、预算、证据和升级；怎么做由 agent 决定，不依赖会过时的 skills。
3. **制度写在代码里，不写在提示词里。** 角色是"席位"：权限、可见范围、触发、产出、考核，由内核强制执行。注入 agent 的只有一页组织协议。
4. **内核不调用大模型。** 内核是确定性的，可以仿真测试，不花 token。
5. **人的注意力最贵。** 打断有预算，上报有质量门，授权随战绩逐步放开。

## 核心概念

只有这几个。新增概念要先写[架构决策记录](docs/rationale/decisions.md)。

| 概念 | 一句话 |
|---|---|
| 目标与契约 | 你写的唯一东西：意图、终态、红线、预算、止损条件 |
| 账本 | 只追加的事件流，唯一事实源；状态和视图都是它的投影 |
| 席位 | 机制化的角色：能做什么、能看什么、何时被拉起、交什么、怎么考核 |
| 声明与凭证 | "做完了"必须附可复现的凭证，过了闸门才算完成 |
| 决定 | 按单向门和双向门分级：自己定、做了报、先问人 |
| 领域与偏好包 | 工作和个人数据硬隔离；你的风格是一个可替换、可审计的配置包 |

## 现状

M0（连续性骨架）已经能用，并且已经在开发它自己。

- 用 cadre 开发 cadre 的第一轮：3 个目标、8 个承诺全部过闸门；故意杀掉的 2 个会话都被下一班接上；10 个班次共花约 3.1 美元。见[自用记录 001](docs/dogfood/001-first-run.md)。
- 另一个模型家族写的对抗仿真打出 6 个缺陷，全部交回 cadre 自己修复。
- 下一步是 M1：运行器白名单、现场抢救、GitHub 插件、外部证据凭证，以及按[设计语言](docs/design/09-design-language.md)重做所有呈现。见[路线图](docs/roadmap.md)。

| crate | 作用 |
|---|---|
| `cadre-types` | 共享类型：事件、目标、承诺、检查点、凭证 |
| `cadre-kernel` | 账本、租约、闸门、打转检测；不调用大模型 |
| `cadre-packet` | 确定性的交接包编译器 |
| `cadre-runner` | 运行器（claude-code、codex、script）、worktree 沙箱、调度循环 |
| `cadre-sim` | 病态 agent 对抗仿真与混沌演练 |
| `cadre` | CLI、`serve` 调度器、MCP 服务 |

## 文档

设计：
[总体架构](docs/design/01-architecture.md) ·
[账本与连续性](docs/design/02-ledger-and-continuity.md) ·
[席位](docs/design/03-seats.md) ·
[协议与接口](docs/design/04-protocol.md) ·
[治理](docs/design/05-governance.md) ·
[进化](docs/design/06-evolution.md) ·
[配置与跨项目](docs/design/07-config-realms-portfolio.md) ·
[技术栈](docs/design/08-tech-stack.md) ·
[设计语言](docs/design/09-design-language.md) ·
[M0 实现规格](docs/design/m0-spec.md)

依据（改机制前先读）：
[管理学借鉴](docs/rationale/management.md) ·
[agent 的毛病与对策](docs/rationale/agent-pathologies.md) ·
[机制注册表](docs/rationale/mechanisms.md) ·
[架构决策记录](docs/rationale/decisions.md) ·
[同类项目](docs/rationale/prior-art.md)

插件：[GitHub 插件](docs/plugins/github.md) · [GitHub 试运行手册](docs/plugins/github-trial.md)

计划与记录：[路线图](docs/roadmap.md) · [自用记录](docs/dogfood/001-first-run.md) · 审计记录 [001](docs/audits/001-m1-guard.md) · [002](docs/audits/002-m1-guard-recheck.md) · [003](docs/audits/003-m1-guard-recheck-2.md) · [004](docs/audits/004-m1-loop-recheck.md) · [005](docs/audits/005-m1-trial-readiness.md) · [006](docs/audits/006-m1-trial-dry-run.md) · [007](docs/audits/007-m1-trial-blockers.md)

默认配置：[宪法](defaults/constitution.md) · [席位](defaults/seats.toml) · [授权策略](defaults/policies/base.cedar) · [默认偏好包](profiles/default/profile.toml) · [契约模板](templates/charter.md)

## 参与

仓库约定见 [AGENTS.md](AGENTS.md)：中文文档、改机制先改文档、新机制要写明针对的毛病和度量方式。提交前跑：

```sh
cargo fmt --all --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace
```

## 许可证

按 [MIT](LICENSE-MIT) 或 [Apache-2.0](LICENSE-APACHE) 双许可，任选其一。
