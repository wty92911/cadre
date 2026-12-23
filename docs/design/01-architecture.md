# 架构设计

结论：`cadre` 是一个 **Git 原生的多 Agent 分工计划、任务书编译与计划-现实对账工具**（单 crate 纯 Rust，零 LLM 调用，零 SQLite，零常驻服务）。它不启动或编排 Agent，而是给现代 ADE（T3 Code、Orca、Cursor 等）与仓库检查（`Makefile` / `cantus verify`）之间补上“为什么这样拆、谁负责哪块、实际改动有没有偏航、换谁来都能原地接手”的组织层。

## 在工具链中的边界

| 层 | 代表 | 负责什么 | 不负责什么 |
|---|---|---|---|
| **ADE / 执行宿主** | T3 Code、Orca、Cursor | 拉起模型、并发执行、管理 worktree 与会话 UI | 为什么这样拆业务、换宿主/跨机器如何接手 |
| **仓库真值与检查** | `cantus`、`Makefile`、`justfile` | 长期代码契约、静态依赖/导入禁令、统一验收（`cantus verify`） | 本次交付目标的切片拆分与进展对账 |
| **Git** | `git` | 代码历史、分支、worktree 真实文件改动 | 改动是否符合本次分工边界 |
| **cadre** | `cadre` | **分工计划（`plan.md`）、派工任务书（`brief`）、代码树指纹证据（`done`）、计划与现实实时对账（`status`）** | 启动 Agent、调度引擎、审批代理、防伪拦截 |

## `.cadre/` 文件布局与防冲突约定

```text
.cadre/
  config.toml                  # 仓库默认配置：base、verify、hotspots、ignore、verify_paths
  work/
    <slug>/                    # 语义短名，不用递增编号
      plan.md                  # 仅 Lead 写，派工前进入主干
      slices/
        <slice>.md             # 仅该切片执行者在自己分支新建：结果、未验证部分、需要 Lead 处理
        <slice>.evidence.json  # 只由 `cadre done` 覆盖写，绑定去 `.cadre/` 后的代码树指纹
  archive/
    <slug>.md                  # `cadre close` 压缩为一页归档，过程留在 Git 历史
```

防并发合并冲突的五条硬约定（全部经三分支并行合并实测验证）：

1. **一文件一写者**：Lead 写 `plan.md`，每个执行者只写自己分支下的 `slices/<slice>.*`。
2. **不存状态字段，不做共享状态表**：状态全部由 `cadre status` 从 Git 分支与活跃 worktree 实时推导，杜绝状态表过期与 `merge=union` 假绿。
3. **不用递增编号**：用语义短名（如 `purchase-history`、`import`），多分支并行永不撞号。
4. **切片文件与代码一起合入**：主干上出现 `slices/<slice>.md` 即自动视为「已集成」，兼容 merge、squash 与 rebase。
5. **证据绑定“去掉 `.cadre/` 后的代码树指纹”**：只更新交接文档不会让证据失效；修改任意业务代码会立刻触发「需重验」。

## 5 个命令闭环

| 命令 | 角色 | 做了什么 |
|---|---|---|
| `cadre plan --scan / --init / --check` | Team Lead | 扫描 Git 热点与共变文件簇、初始化 `plan.md`、确定性校验路径重叠/循环依赖/热点唯一归属 |
| `cadre brief <slice>` | Team Lead → 执行者 | 编译可直接派给 ADE 子 Agent 的任务书（意图原文、允许写路径、兄弟禁区、业务风险、上游交接、收尾命令） |
| `cadre done <slice>` / `--main` | 执行者 / Lead | 确认业务工作区干净、执行验收命令、计算代码树指纹、写 `<slice>.evidence.json` 与交接骨架 |
| `cadre status [--open]` | Team Lead | 不切分支，扫主干、分支与本机活跃 worktree，实时暴露越界修改、兄弟重叠、需重验与主干未整体验收 |
| `cadre close <slug>` | Team Lead | 全部切片合入主干后压成一页 `.cadre/archive/<slug>.md` 并清理工作目录 |

## 信任边界

`cadre` 是 Git 纯文本工具，不提供内核单写防伪（历史 SQLite 版本已归档在 `archive/v0-ledger` tag）。证据明确区分 `local` / `ci` / `review` 信任级别，并在改动 `verify_paths`（如 `tests/`、`cantus.toml`、`Makefile`）时自动在 `status` 中标出；真正的防伪信任交由 CI 与独立只读复核。
