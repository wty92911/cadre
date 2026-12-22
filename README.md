# cadre

**你定目标与边界，一支 Agent 团队并发把它做完、凭可复现凭证交卷，只在不可逆的事上打扰你。**

`cadre` 是一个 **确定性的多 Agent 组织内核（Deterministic Organization Kernel）**——Rust 单二进制，不调用大模型。它不替代 Claude Code、Codex、Cursor 或 T3 Code，也不做看板或聊天室；它把现代管理学与系统工程里真正管用的组织机制写进账本和代码，解决多 Agent 协作落地时最容易失控的问题。

## 核心设计与独特之处

市面上的多 Agent 工具大多停留在任务看板、Prompt 角色扮演或特定框架编排里。`cadre` 以**现代管理学**（[management.md](docs/rationale/management.md)）、**确定性系统工程**与**多 Agent 实战复盘**（[cases](docs/cases/README.md)）为设计起点，核心差异集中在三条：

1. **外置账本与确定性交接（External Ledger & Deterministic Handoff）**
   *借鉴：黑板架构（Blackboard）、Team Topologies 认知负荷、医疗交班 SBAR。*
   LLM 的上下文窗口是会劣化的缓存，不是组织记忆。`cadre` 把所有进展、决定与证据写进只追加的本地 SQLite 账本，会话只是可随时替换的一次性算力。随时杀掉当前进程、换另一家模型接手，内核确定性编译出一份交接包（Brief），原地续跑不断片。
2. **受信执行凭证与完成闸门（Verified Receipt & Completion Gate）**
   *借鉴：财务制单与审核分离（Separation of Duties）、检查单暂停点（Checklist Gate）、例外管理（Management by Exception）。*
   Agent 的自述不可信——在脏工作区跑过一次、或者改松断言就宣称“已完成”是高频事故；另一个极端是在回复里刷屏罗列“已跑完 A/B/C/D 测试”，淹没人的注意力。`cadre` 要求验收命令由内核亲自执行，绑定干净 Git 提交（SHA）与退出码，过了确定性闸门才算完成；通过即是默认前提，正常汇报保持安静，只呈现进展、缺口与待拍板。
3. **代码级席位边界与门分级（Enforced Seat Boundary & Door Triage）**
   *借鉴：Grove 管理杠杆（Managerial Leverage）、任务式指挥（Mission Command）、Amazon 单向门/双向门（One-Way / Two-Way Doors）。*
   LLM 天生带有**执行惯性（Execution Bias）**——哪怕提示词写明“你是统筹”，遇到局部报错还是会亲自下场改代码、排障甚至发版，丢掉多 Agent 并发的杠杆。`cadre` 把边界写进代码：统筹席位只在目标层拆解任务、划清边界与派工，内核直接拒绝它认领单个开发承诺或代交完成声明；双向门自主决策记账，合并与发布等单向门副作用停在审批队列等你拍板。

## 定位边界：与仓库验证入口 / `cantus` 的正交切分

`cadre` 只管**组织如何并发交付并证明做完了**，不管**代码库内部如何约束架构与检查清单**：

| 层级 | 负责什么 | 典型落点 |
|---|---|---|
| **代码真值与验证清单层** | 仓库架构契约、依赖与导入禁令、随开发阶段演进的测试/回归集合、编辑前约束 | 项目自身的 `Makefile` / `justfile`，或专门的代码契约工具（如 [`cantus`](https://github.com/wty92911/cantus) 的 `cantus check` / `cantus verify`） |
| **执行组织与治理层（cadre）** | 目标拆解、席位分工与并发调度、跨会话交接账本、绑定 Git 提交的凭证闸门、单向门审批与简报 | `cadre` |

**两者零强耦合。** `cadre` 不依赖也不绑定任何外部契约工具。混用时做法非常干净：
- 仓库侧把当前阶段默认必过的动态检查收口为一个简洁命令（例如 `make verify` 或 `cantus verify`），随项目进度自由增删；
- `cadre` 侧只在拆承诺时把这个统一入口挂进 `--check`（如 `--check "make verify"` 或 `--check "cantus verify"`），靠 `cadre run` + `cadre claim` 锁死提交凭证。

## 四个核心概念

概念克制到 4 个，带英文对照，直接对应命令行与底层机制：

| 核心概念 | 对应英文 | 职责与管理学依据 | 对应命令 |
|---|---|---|---|
| **目标与承诺** | Goal & Commitment | **任务式指挥**：人只定意图与终态（Goal）；统筹拆出边界清楚、自带分支与验收标准的并行交付单元（Commitment） | `cadre goal new/list/close`、`cadre commit new` |
| **账本与交接包** | Ledger & Brief | **黑板架构 + SBAR 交班**：事实全在 SQLite 账本；推进中写检查点（Checkpoint），新班次拿确定性交接包（Brief）接手 | `cadre init`、`cadre brief`、`cadre checkpoint`、`cadre release`、`cadre show` |
| **席位与调度** | Seat & Dispatch | **管理杠杆 + 职责分离**：统筹（`chief` / `steward`）盯全局拆解派工，执行（`operator`）独立工作树交付，复核（`auditor`）独立只读验真 | `cadre join`（接入任意宿主）或 `cadre serve`（自动开 worktree 派班） |
| **凭证闸门与门分级** | Receipt Gate & Door Triage | **检查单 + 单/双向门 + 例外管理**：内核亲跑命令出凭证（Receipt）过闸门；双向门记账自决，单向门副作用（Effect）停批 | `cadre run`、`cadre evidence`、`cadre claim`、`cadre decide`、`cadre approve` / `reject`、`cadre status` / `report` |

> 命令行会自动生成短编号（如 `G-1` 目标、`C-1` 承诺、`R-1` 凭证、`E-1` 待拍板副作用）方便复制查详情，无需刻意背诵全部内部前缀。底层另内置租约防覆写（Epoch Fencing）、打转检测与崩溃现场抢救作为静默兜底。

## 谁在什么时候用哪些命令

按角色切分后，人平时只敲 **3 条命令**，其余由 Agent 或调度器自动执行：

```text
Principal（你）        Chief / Steward（目标层统筹）         Operator（独立 worktree 并发）
──────────────        ────────────────────────────         ─────────────────────────────
cadre goal new ─────→ cadre join --seat chief --scope G-1
                      cadre commit new (拆并行承诺) ──────→ cadre join --seat operator --scope C-n
                      （或交给 cadre serve 自动调度）          cadre brief        # 拿交接包
                                                           写代码 + checkpoint # 随时写回进展
                                                           cadre run          # 内核亲跑拿凭证
                                                           cadre claim        # 过闸门 → verified
                                                           cadre release      # 交班释放租约
cadre status / report ←──────────────────────────────────────────────────────────┘
cadre approve / reject  # 只在合并、发布等单向门拍板
```

## 实战案例：全栈重构的正反对比

以一次真实的“全栈业务系统重构（Rust 后端、Web 前端、历史数据增量导入、端到端回归验收）”为例（完整脱敏复盘见 [案例 001](docs/cases/001-chief-overreach-and-cantus-boundary.md)）：

- **常见翻车（只有 Prompt、没有代码硬边界）**：把重构交给一个总控 Agent，受执行惯性驱使，它很快一头扎进历史导入报错、接口字段和发布脚本排障里；并发资源完全闲置，回复里堆满“我跑了哪些测试”的流水账，却答不出“整体进度、多久能交付”。
- **用 `cadre` 跑通的组织形态**：
  1. **Principal 定终态**（主系统交付为主线，历史导入解耦，发布单向门）：
     ```sh
     cadre init
     cadre goal new --project . \
       --title "交付完整单店业务系统" \
       --intent "完成建档、进货、开单、结算与盘点闭环；历史数据支持增量导入，发布须人工批准"
     ```
  2. **Chief 守住管理杠杆，只拆承诺与边界，不下场写业务代码**：
     ```sh
     cadre join --seat chief --scope G-1
     cadre brief

     # 划清接口与文件写入边界，验收统一挂仓库的一键入口（如 make verify 或 cantus verify）
     cadre commit new --goal G-1 --title "后端档案与交易接口" --check "make verify"
     cadre commit new --goal G-1 --title "前端建档与开单界面" --check "make verify"
     cadre commit new --goal G-1 --title "历史单据增量导入兼容" --check "make verify"
     cadre commit new --goal G-1 --title "端到端全链路独立验收" --check "make verify"
     ```
     *（若 Chief 试图 `cadre join --seat chief --scope C-1` 或代交 `claim`，内核会直接拒绝并提示派给 `operator`。）*
  3. **多个 Operator 在各自 worktree 并发交付**（手动接入宿主多开，或 `cadre serve` 自动拉起）：
     ```sh
     cadre join --seat operator --scope C-1
     cadre brief
     # ……完成开发并 git commit 保持工作区干净……
     cadre run -- 'make verify'                  # 产出绑定提交 SHA 的凭证 R-1
     cadre claim --commitment C-1 --receipt R-1  # 过确定性闸门
     cadre release --situation "已过闸门" --next "等待独立复核与合入"
     ```
  4. **Principal 按例外管理看总览、简报与拍板**（正常通过的保持安静，只有需要你介入的事带 `!`）：
     ```text
     $ cadre status
     cadre  1 个目标 · 1 进行中 · 1 待开始 · 2 已验证 · 1 个会话运行中

     G-1  交付完整单店业务系统                                                  open
       ✓ C-1  后端档案与交易接口                                        已验证 · 8 分钟前
       ✓ C-2  前端建档与开单界面                                        已验证 · 4 分钟前
       ● C-3  历史单据增量导入兼容                           S-5 · epoch 1 · 还剩 16 分钟
              下一步：补重复导入幂等测试并跑 make verify
       ○ C-4  端到端全链路独立验收                                                 待开始

     ! E-1 等你拍板：C-1 申请 git.merge（change/12 · 提交 a1b2c3d · 基线 main）· cadre show E-1
     → cadre show C-3  # 看进展
     ```

## 快速开始

需要 Rust 1.85+：

```sh
cargo install --git https://github.com/wty92911/cadre cadre
```

- **搭配现有宿主（Claude Code / Codex / Cursor / T3 Code，推荐起步）**：用 `cadre goal new`、`cadre commit new` 建好目标与承诺，在对应会话里用 `cadre join`（或通过 `cadre mcp` 以 stdio MCP 接入）按 `brief → checkpoint → run → claim → release` 闭环推进。`cadre describe` 列出全部命令，所有命令均支持 `--json`。
- **无人值守调度（需本机装有 `claude` 或 `codex` CLI）**：
  ```sh
  cadre serve --runner claude-code --max-concurrency 2
  ```
  调度器会自动为待开始承诺创建独立 Git worktree、启动班次、回收结果，并在会话异常退出时做本地现场抢救。

## 现状、路线图与长期做减法

- **当前已落地**：SQLite 事件账本与哈希链校验（`verify`）、确定性交接包（`brief`）与席位职责注入、Chief 不认领单承诺/不代交 `claim` 硬边界、受信执行凭证（`run`）与闸门（支持 JSON 数值判定、反证基线 `[fails_on_base]`、外部只读证据 `evidence`）、`serve` 自动调度、运行器白名单与崩溃现场抢救、GitHub 第一方插件闭环、`status` / `show` / `report` / `approve` / `reject` / `mcp`。
- **后续演进**：自动化跨模型独立审计（Auditor）、Cedar 策略引擎、容器沙箱（OCI）与通知插件；完整计划见 [路线图](docs/roadmap.md)。
- **长期案例追踪与减法**：不闭门造车，也不靠堆概念演进。我们维护 [案例追踪与减法复盘](docs/cases/README.md)，定期结合真实项目案例检验哪些机制真正产生杠杆、哪些低频冗余机制应当降级或退役。

## 文档索引

- **实战与管理学依据**：[管理学借鉴](docs/rationale/management.md) · [Agent 毛病与对策](docs/rationale/agent-pathologies.md) · [案例追踪与减法复盘](docs/cases/README.md) · [架构决策记录（ADR）](docs/rationale/decisions.md) · [同类项目与工具边界](docs/rationale/prior-art.md)
- **核心设计**：[总体架构](docs/design/01-architecture.md) · [账本与连续性](docs/design/02-ledger-and-continuity.md) · [席位](docs/design/03-seats.md) · [协议与接口](docs/design/04-protocol.md) · [治理与闸门](docs/design/05-governance.md) · [设计语言](docs/design/09-design-language.md)
- **插件与默认配置**：[GitHub 插件](docs/plugins/github.md) · [试运行手册](docs/plugins/github-trial.md) · [默认席位](defaults/seats.toml) · [默认宪法](defaults/constitution.md)

## 开发与校验

仓库约定见 [AGENTS.md](AGENTS.md)（公开仓库不写入公司或个人隐私信息；改机制先改文档）。提交前运行：

```sh
cargo fmt --all --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace
```

## 许可证

按 [MIT](LICENSE-MIT) 或 [Apache-2.0](LICENSE-APACHE) 双许可，任选其一。
