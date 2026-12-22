<div align="center">

<img src="docs/assets/logo.svg" width="80" height="80" alt="cadre">

# cadre

**确定性的多 Agent 组织内核**

把后台黑盒运行的多 Agent 变成清晰可控的交付团队：进展一屏可见，接班不断片，验收有凭证，关键操作等你批。

<p>
  <a href="README.md"><strong>简体中文</strong></a> ·
  <a href="README.en.md">English</a>
</p>

<p>
  <img src="https://img.shields.io/badge/Rust-stable-3D5A80?style=flat-square" alt="Rust stable" />
  <a href="LICENSE-MIT"><img src="https://img.shields.io/badge/License-MIT%20%7C%20Apache--2.0-3D5A80?style=flat-square" alt="License MIT or Apache-2.0" /></a>
</p>

<p>
  <a href="#引入它有什么效果">可见效果</a> ·
  <a href="#工作原理">工作原理</a> ·
  <a href="#快速上手">快速上手</a> ·
  <a href="#核心概念">核心概念</a> ·
  <a href="#状态与文档">状态与文档</a>
</p>

</div>

---

`cadre` 是一个零大模型调用的 Rust 单二进制 CLI。它用本地只追加 SQLite 账本协调多个编程 Agent（Claude Code、Codex、Cursor、T3 Code 等），不替代你现有的开发工具。

## 引入它有什么效果

多 Agent 并行跑起来之后，最常见的痛点有两个：**Agent 自己容易跑偏返工**（统筹陷入底层修 bug、并发闲置、换会话失忆、没测完就喊完成），**人也看不到全局**（翻几十屏聊天记录，依然不知道进度、花费和风险）。

引入 `cadre` 后，两边都有直接变化：

| 视角 | 带来的直接效果 |
|---|---|
| **对人（看得见的掌控感）** | 不用翻聊天记录。一条 `cadre status` 看全盘拆分与当前下一步，一条 `cadre report` 看已验证交付、花费与缺口，只在合并等受控操作时收到 `!` 待审批提示。 |
| **对 Agent（更稳、更快、可接班）** | 统筹（`chief`）受内核约束专心拆解与派工；执行者（`operator`）在独立 Git worktree 并行交付，会话中断后随时换模型从交接包原地续跑，必须跑过仓库验收命令并绑定干净提交才算完成。 |

**你日常实际看到的就是这样两屏信息**（正常通过的保持安静，只有需要你介入的带 `!`）：

```text
$ cadre status
cadre  1 个目标 · 1 进行中 · 1 待开始 · 2 已验证 · 1 个会话运行中
────────────────────────────────────────────────────────────────────────────────

G-1  重构单店业务系统                                        ━━━─── 2/4 · open
  ✓ C-1  后端档案与交易接口                                        已验证 · 8 分钟前
  ✓ C-2  前端建档与开单界面                                        已验证 · 4 分钟前
  ● C-3  历史单据增量导入兼容                           S-5 · epoch 1 · 还剩 16 分钟
         下一步：补重复导入幂等测试并运行 make verify
  ○ C-4  端到端全链路独立验收                                                 待开始

────────────────────────────────────────────────────────────────────────────────
! E-1 等你拍板：C-1 申请 git.merge（change/12 · 提交 a1b2c3d · 基线 main）· cadre show E-1
→ cadre show C-3  # 看进展
```

```text
$ cadre report --since 7d
cadre  简报                         2026-12-15T00:00:00Z 至 2026-12-22T00:00:00Z
────────────────────────────────────────────────────────────────────────────────
进展：2 个承诺已验证
花费：4 个会话；$1.84；输入 9.6 万、输出 1.2 万 token
! 要你做：1 件事等你拍板
```

需要更直观的图形化仪表盘或归档周报时，直接加上 `--open`（或 `--html [文件]`）生成零服务器、支持深浅主题与命令一键复制的单文件 HTML 视图：

```sh
cadre status --open
cadre report --since 7d --open
```

## 工作原理

<p align="center">
  <img src="docs/assets/architecture.svg" alt="Cadre 架构与工作流：负责人定义目标并审批关键操作，Chief 或 Steward 拆解承诺，确定性内核通过账本、交接包、凭证闸门与审批队列协调多个并行 Operator 执行仓库检查" width="100%" />
</p>

1. **外置账本与交接包（External Ledger & Brief）**：进度、决定与凭证全部写入本地 SQLite 账本（带哈希链）。任意会话结束或更换模型后，下一位 Agent 运行 `cadre brief` 即可恢复目标意图、生效决定与最新检查点。
2. **受信执行凭证与完成闸门（Receipt & Gate）**：验收命令通过 `cadre run` 由内核亲自执行，自动记录干净工作区的 Git 提交 SHA 与退出码；`cadre claim` 逐条核对凭证后才将承诺标记为 `verified`。
3. **席位边界与审批（Seat Boundary & Approval）**：`chief` 在目标层拆分承诺、协调依赖，内核拒绝其认领单个承诺或代交 `claim`（`steward` 可在无人持有时按规则代交）。经插件接入的外部副作用（如 `git.merge`）默认进入审批队列，由 `cadre approve` / `reject` 放行。

> **设计起点**：机制源自现代管理学（任务式指挥 Mission Command、Grove 管理杠杆、单/双向门、职责分离、例外管理）、系统工程（黑板架构、检查单暂停点）与多 Agent 协作实战复盘。详见 [管理学借鉴](docs/rationale/management.md) 与 [案例复盘](docs/cases/README.md)。

## 快速上手

需要 **Rust stable**：

```sh
cargo install --git https://github.com/wty92911/cadre cadre
```

### 方式一：搭配现有 Agent 会话（Claude Code / Codex / Cursor / T3 Code）

不同角色在各自终端或会话中运行（`cadre join` 同时输出一段 `cadre mcp` 配置，可直接挂给支持 MCP 的宿主）：

```sh
# 1. 负责人：初始化账本并定义目标
cadre init
cadre goal new --project . \
  --title "重构单店业务系统" \
  --intent "完成建档、进货、开单、结算与盘点闭环；历史数据支持增量导入"
```

```sh
# 2. 统筹会话（Chief）：在目标层拆分并行承诺，挂上项目统一的验收命令
cadre join --seat chief --scope G-1
# 按上一条输出执行 export CADRE_SESSION_TOKEN=... 与 export CADRE_DB=...

cadre brief
cadre commit new --goal G-1 --title "后端档案与交易接口" --check "make verify"
cadre commit new --goal G-1 --title "前端建档与开单界面" --check "make verify"
cadre commit new --goal G-1 --title "历史单据增量导入兼容" --check "make verify"
```

```sh
# 3. 执行会话（Operator，在 C-1 的独立 worktree 中）：推进、验证并交卷
cadre join --seat operator --scope C-1
# 按上一条输出执行 export CADRE_SESSION_TOKEN=... 与 export CADRE_DB=...

cadre brief
# ……编写代码并 git commit 保持工作区干净，中途随时 cadre checkpoint 存进度……
cadre run -- 'make verify'                  # 产出绑定提交 SHA 的凭证 R-1
cadre claim --commitment C-1 --receipt R-1  # 过确定性闸门
cadre release --situation "接口与回归测试已通过" --next "等待独立复核与合入"
```

```sh
# 4. 负责人：随时看全局进度、花费简报，或审批受控副作用
cadre status
cadre report --since 7d
cadre approve E-1
```

> **关于 `--check`**：`cadre` 不管理仓库内部的测试清单或架构契约。推荐在仓库侧把默认必过的检查收口成一个命令（如 `Makefile` 的 `make verify`、`cargo test`，或使用 [`cantus`](https://github.com/wty92911/cantus) 时的 `cantus verify`），按退出码直接接入 `--check`。

### 方式二：自动调度（`cadre serve`）

如果本机已安装 `claude` 或 `codex` CLI，建好目标和承诺后可直接启动调度器，自动创建独立 Git worktree、派发班次并在异常退出时保留现场：

```sh
cadre serve --runner claude-code --max-concurrency 2
```

## 核心概念

| 概念 | 用途 | 常用命令 |
|---|---|---|
| **目标与承诺**（Goal & Commitment） | 负责人定义意图与终态；统筹拆出独立分支、带验收标准的并行交付单元 | `goal new/list/close` · `commit new` |
| **账本与交接包**（Ledger & Brief） | SQLite 账本记录唯一事实；中途用检查点写回状态，交班时用交接包恢复上下文 | `init` · `brief` · `checkpoint` · `release` · `show` |
| **席位与调度**（Seat & Dispatch） | 区分统筹（`chief` / `steward`）、执行（`operator`）与复核（`auditor`） | `join` · `serve` · `message` · `mcp` |
| **凭证闸门与审批**（Receipt Gate & Approval） | 内核执行验收生成凭证过闸门；可逆决定记账，受控副作用进审批队列 | `run` · `evidence` · `claim` · `decide` · `approve` / `reject` · `status` / `report` |

使用 `cadre show C-1` 查看任意对象与事件流，`cadre describe` 列出全部命令；所有命令均支持 `--json`。

## 状态与文档

- **已实现**：SQLite 哈希链账本（`verify`）、确定性交接包（`brief`）、内核级 Chief 边界、受信执行凭证（`run` / `evidence` / JSON 数值断言 / `[fails_on_base]` 反证检查）、`serve` 自动调度与运行器白名单、异常退出工作区保全、GitHub 第一方插件闭环、`status` / `show` / `report` / `approve` / `reject` / `mcp`。
- **路线图**：跨模型自动审计（Auditor）、Cedar 策略引擎、OCI 容器沙箱与通知插件，见 [路线图](docs/roadmap.md)。

<details>
<summary><strong>Workspace 模块结构</strong></summary>

| crate | 职责 |
|---|---|
| `cadre-types` | 共享领域类型：事件、目标、承诺、检查点、凭证、插件中性协议 |
| `cadre-kernel` | 确定性内核：账本、租约、席位边界、完成闸门、插件接线（零 LLM） |
| `cadre-packet` | 确定性交接包编译器与组织协议 |
| `cadre-runner` | 运行器适配（`claude-code`、`codex`、`script`）、worktree 沙箱、白名单与异常现场保全 |
| `cadre-plugin` / `cadre-plugin-github` | 平台中立插件宿主与 GitHub 第一方参考插件 |
| `cadre-sim` | Agent 故障仿真与混沌演练 |
| `cadre` | CLI、`serve` 调度器、`report` 简报、stdio MCP 服务 |

</details>

- **设计**：[总体架构](docs/design/01-architecture.md) · [账本与连续性](docs/design/02-ledger-and-continuity.md) · [席位](docs/design/03-seats.md) · [协议与接口](docs/design/04-protocol.md) · [治理与闸门](docs/design/05-governance.md) · [设计语言](docs/design/09-design-language.md)
- **依据与实战**：[管理学借鉴](docs/rationale/management.md) · [Agent 常见故障](docs/rationale/agent-pathologies.md) · [架构决策记录（ADR）](docs/rationale/decisions.md) · [案例复盘](docs/cases/README.md) · [同类项目](docs/rationale/prior-art.md)
- **插件与贡献**：[GitHub 插件](docs/plugins/github.md) · [试运行手册](docs/plugins/github-trial.md) · [开发与贡献约定](AGENTS.md)

按 [MIT](LICENSE-MIT) 或 [Apache-2.0](LICENSE-APACHE) 双许可，任选其一。
