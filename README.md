<div align="center">

<img src="docs/assets/logo.svg" width="80" height="80" alt="cadre">

# cadre

**Git 原生的多 Agent 组织协议与实时对账工具**

让一个 Lead 带着一队 Agent 持续推进项目目标：拆得开、派得准、接得上、看得清。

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
  <a href="#五个命令与三种文件">命令与文件</a> ·
  <a href="#文档与路线图">文档</a>
</p>

</div>

---

`cadre` 是一个零大模型调用、零 SQLite、单二进制的纯 Rust CLI。它不启动 Agent，也不与 T3 Code、Orca、Cursor 等现代 ADE 重复造编排轮子；它把多 Agent 的**分工计划、派工任务书、代码树指纹证据与交接记录**以纯文本沉淀在仓库的 `.cadre/` 目录中，随 Git 流转。

## 引入它有什么效果

多 Agent 在 ADE 里并行开发时，最常遇到两类失控：**分工靠拍脑袋导致互相改爆热点文件**，以及**人翻几十屏对话依然看不清“谁做到哪了、有没有越界、测过之后代码有没有又被改过”**。

| 视角 | 带来的直接效果 |
|---|---|
| **对 Team Lead（看得见的掌控感）** | 不切分支、不翻聊天记录。一行 `cadre status`（或 `--open` 浏览器打开）扫完主干、全部分支与本机活跃 worktree，实时标出**越界修改、兄弟路径重叠、验收后代码变动（需重验）与主干合并后未整体验收**。 |
| **对 Agent（低摩擦、随时接手）** | 先用 `cadre plan --scan` 拿 Git 热点与共变证据划清写入边界；`cadre brief <slice>` 直接输出可派给子 Agent 的任务书；子 Agent 收尾只需 **1 条命令** `cadre done <slice>`；状态在 Git 里，换宿主、换模型或跨云端拉仓库即可原地接手。 |

**你日常实际看到的一屏雷达**（正常状态安静，偏差与风险以 `!` 置顶）：

```text
$ cadre status
purchase-history  进货历史可查  3 个切片 · 1 已集成 · 1 待集成 · 1 进行中
────────────────────────────────────────────────────────────────────────────────────────
! search-ui  改了计划外的文件：src/server.rs，与 import 重叠
  → 收回越界改动，或由 Lead 调整 plan.md 的 writes 边界
! main  合并切片后 `main` 尚未运行整体验收
  → 在主干运行 `cadre done --main --work purchase-history`

✓ import      历史导入与幂等校验                                        [heavy] · 已集成
◐ price-hint  同牌报价提示                              [standard] · 待集成 · 本机验收通过
● search-ui   进货单筛选界面                    [fast] · 进行中 · 18 分钟前有改动 · 依赖 import

本波可派 ───────────────────────────────────────────────────────────────────────────────
→ cadre brief export --work purchase-history  # 档位 fast
```

需要依赖关系与写入边界可视化时，直接加上 `--open`（或 `--html [文件|-]`）打开零服务器单文件 HTML 雷达：

```sh
cadre status --open
```

## 工作原理

<p align="center">
  <img src="docs/assets/architecture.svg" alt="Cadre Git 原生架构：Team Lead 写 .cadre/work/plan.md，cadre brief 生成任务书交给 T3 Code 或 Orca 等 ADE 并发执行，子 Agent 用 cadre done 产出代码树指纹证据，cadre status 实时扫描分支与 worktree 暴露越界与需重验" width="100%" />
</p>

1. **按真实冲突面拆切片，不靠角色扮演**：`cadre plan --scan` 统计 Git 近期热点文件与高频共变文件簇（若仓内存在 `cantus.toml` 会一并展示模块边界）；每个切片必须明确 **写哪里（`writes`）、最可能错在哪（`risk`）、怎么单独验证（`verify`）与依赖关系（`needs`）**，`cadre plan --check` 静态拦截并行重叠与循环依赖。
2. **`.cadre/` 不存状态字段，多分支并行合并零冲突**：遵循“一文件一写者”——Lead 写 `plan.md`，每个执行者只在自己分支写 `slices/<slice>.md` 与 `slices/<slice>.evidence.json`。全部状态（`未开始 / 进行中 / 待集成 / 需重验 / 已集成`）均由 Git 分支与活跃 worktree 实时推导，杜绝状态表过期与合并冲突。
3. **证据绑定“去掉 `.cadre/` 后的代码树指纹”**：`cadre done` 在干净工作区执行切片的 `verify` 命令，将退出码与代码树哈希写入证据文件。只改交接文档不会让证据失效；修改任意业务代码立刻触发「需重验」；改动测试或验收路径（`verify_paths`）时自动标红提醒复核。

> **在工具链中的边界**：ADE（T3 Code / Orca / Cursor）负责拉起并发 Agent 与管理 worktree；仓库自身（`Makefile` / `justfile` 或 [`cantus`](https://github.com/wty92911/cantus) 的 `cantus verify`）负责代码长期不变量与检查清单；`cadre` 专注**本次目标的分工边界、跨会话交接与计划-现实对账**。更多理论与实战依据见 [管理学借鉴](docs/rationale/management.md) 与 [案例复盘](docs/cases/README.md)。

## 快速上手

需要 **Rust stable**：

```sh
cargo install --git https://github.com/wty92911/cadre cadre
```

### 场景适配（按任务体量选最轻姿势）

- **单 Agent 一次做完的小任务**：直接做，不使用 `cadre`。
- **多路并行交付（数小时短波次，或跨天/跨云端长期任务）**：

```sh
# 1. Lead：先扫热点冲突面，再建计划并校验边界
cadre plan --scan
cadre plan --init purchase-history --title "进货历史可查" --verify "make verify"
# 编辑 .cadre/work/purchase-history/plan.md，拆分互不重叠的 [[slice]]
cadre plan --check purchase-history
git add .cadre && git commit -m "cadre: 新增 purchase-history 计划"

# 2. Lead：为每个切片编译任务书，直接发给 T3 Code / Orca 里的并发子 Agent
cadre brief import --work purchase-history
cadre brief search-ui --work purchase-history

# 3. 执行 Agent（在各自独立 worktree / 分支 cadre/purchase-history/<slice> 上）：
#    写完业务代码并 git commit 后，只需运行 1 条命令
cadre done import --summary "支持幂等导入并补齐重复单据回归测试"
git add .cadre && git commit -m "cadre: 完成 import"

# 4. Lead：随时看实时对账雷达；合入主干后跑一次整体验收并归档
cadre status --open
cadre done --main --work purchase-history
cadre close purchase-history
```

> 若项目使用 `cantus`，将 `--verify` 设为 `"cantus verify"`（或在切片级设为 `"cantus verify --only rust"`）即可零耦合对接。

## 五个命令与三种文件

| 命令 | 角色 | 用途 |
|---|---|---|
| `cadre plan --scan / --init / --check` | Lead | 扫描热点与共变文件簇、初始化计划、校验路径重叠/循环依赖/热点归属 |
| `cadre brief <slice> [--review]` | Lead → 执行者 / 复核者 | 编译执行任务书（含允许写路径、并行禁区、推荐档位）或独立只读复核任务书 |
| `cadre done <slice> [--main / --review]` | 执行者 / Lead | 执行验收并写入代码树指纹证据，或记录独立只读复核结论（无损保留手写交接） |
| `cadre status [--open / --repos]` | Lead / 负责人 | 实时对账与派工屏：算本波可派切片与档位，置顶越界修改、待复核与「需要 Lead 处理」 |
| `cadre close <slug>` | Lead | 全部切片合入主干后压缩成一页 `.cadre/archive/<slug>.md` 并清理工作目录 |

仓库内只产生三种 `.cadre/` 文件：`config.toml`（仓库默认配置）、`work/<slug>/plan.md`（分工计划，切片带 `tier` 档位与 `review` 标记）、`work/<slug>/slices/<slice>.{md,evidence.json}`（各切片交接与证据）。配套一页通用组织协议见 [skills/cadre-lead/SKILL.md](skills/cadre-lead/SKILL.md)，所有命令均支持 `--json`。

## 文档与路线图

- **架构与取舍**：[架构设计](docs/design/01-architecture.md) · [路线图与验证标准](docs/roadmap.md) · [架构决策记录（ADR-017）](docs/rationale/decisions.md) · [设计语言](docs/design/09-design-language.md)
- **依据与复盘**：[管理学借鉴](docs/rationale/management.md) · [Agent 常见故障](docs/rationale/agent-pathologies.md) · [案例复盘](docs/cases/README.md) · [同类项目](docs/rationale/prior-art.md)
- **历史归档**：旧 SQLite 账本与调度器版本已完整封存于 Git tag `archive/v0-ledger`；参与开发见 [AGENTS.md](AGENTS.md)。

按 [MIT](LICENSE-MIT) 或 [Apache-2.0](LICENSE-APACHE) 双许可，任选其一。
