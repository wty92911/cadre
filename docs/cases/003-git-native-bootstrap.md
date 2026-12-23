# 案例 003：Git 原生 `.cadre/` 重构与双 worktree 自举验证

结论：将 `cadre` 从 ~3.4 万行 8-crate SQLite 内核+调度器缩减为 ~3,100 行单 crate Git 原生对账工具（`plan / brief / done / status / close`），并用本仓库的 `self-bootstrap` 计划完成双 worktree 并行自举交付，验证了零合并冲突、实时越界检测、代码树指纹证据与 1 条命令收尾闭环。

## 1. 场景与目标

- **场景**：在 `cadre` 仓库自身上运行双切片并行计划（`edge-tests` 写 `tests/`、`doc-align` 写 `docs/design/09-design-language.md` 与 `docs/cases/`），检验 Git 原生 `.cadre/` 工作流。
- **目标**：验证从 `plan --scan` → `plan --init` → `plan --check` → `brief` → 双 worktree 并行开发 → 实时 `status` 监控 → 各自 `done` → 无冲突合并 `main` → `done --main` → `close` 归档的全流程。

## 2. 发生了什么

1. **首次跑 `plan --scan` 当场暴露 1 个真实问题**：旧版热点扫描会把 Git 历史里已删除的归档文件（如 `crates/cadre-kernel/src/wiring.rs`）也列进热点榜，当场增加现存文件过滤后结果立刻清晰。
2. **双 worktree 并行开发与实时对账**：两个切片在独立 worktree 中各自修改，主仓库跑 `cadre status` 无需切分支即可实时看到两个 worktree 的未提交改动与状态变化；两边完成 `cadre done` 后合并主干实现 **0 合并冲突**。
3. **主干整体验收提醒准确生效**：切片合入 `main` 后，`cadre status` 自动预警 `! main 合并切片后 main 尚未运行整体验收`，运行 `cadre done --main` 后解除，随后 `cadre close` 压缩为一页归档。

## 3. 根因归类

- `机制简化验证`：通过彻底移除 SQLite 账本、租约/令牌、调度器与共享状态表，把执行者仪式压缩为 1 条命令（`cadre done`），消除了案例 002 暴露的“事后补打卡”摩擦。

## 4. 改了什么（大幅减法）

- **删除 / 归档**：将旧 8-crate 代码（~4 万行）封存至 Git tag `archive/v0-ledger`，主干不保留双轨并存。
- **保留与收紧**：固定 5 个命令、3 种 `.cadre/` 文件、状态全由 Git 与 worktree 实时推导、证据绑定去 `.cadre/` 后的代码树指纹（[ADR-017](../rationale/decisions.md#adr-017-转向-git-原生-cadre-对账与派工架构归档-sqlite-账本与调度器)）。

## 5. 复查信号

下一个包含 ≥ 8 个切片的真实业务项目按两周对照检验标准（见 [路线图](../roadmap.md#实战验证通过线两周对照检验)）复查：计划是否 100% 先于切片首个代码提交、`.cadre/` 是否零合并冲突、以及越界预警是否真正帮 Lead 避免了冲突返工。
