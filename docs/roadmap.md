# 路线图与验证标准

`cadre` 遵循 [ADR-017](rationale/decisions.md#adr-017-转向-git-原生-cadre-对账与派工架构归档-sqlite-账本与调度器) 的极简边界：**5 个命令、3 种文件、单 crate 纯 Rust**。所有旧 SQLite 账本与调度器代码已归档至 `archive/v0-ledger` tag。

## 当前阶段：Git 原生核心落地与自举验证

已实现并有端到端真实 Git 测试覆盖：
- `cadre plan --init / --scan / --check`（热点与高频共变扫描、可选读 `cantus.toml` 模块、路径重叠/循环依赖/热点唯一归属校验）
- `cadre brief <slice>`（确定性编译任务书，含并行禁区与上游交接）
- `cadre done <slice>` / `--main`（工作区干净核对、亲跑验收命令、去 `.cadre/` 代码树指纹、越界与测试路径变动标记）
- `cadre status [--open / --html / --repos]`（不切分支实时扫主干、分支与活跃 worktree，检测越界与兄弟重叠，提供单文件 HTML 依赖图与雷达）
- `cadre close <slug>`（收尾压缩为一页归档）

## 实战验证通过线（两周对照检验）

在真实业务项目（≥ 8 个切片、两种宿主、至少一次跨会话/跨机器接手）中检验以下指标，并与“普通 Issue + 模板”对照：

| 检验项 | 通过线 |
|---|---|
| 计划先于切片首个代码提交 | 100%（彻底消灭事后补打卡） |
| `.cadre/` 引起的并行合并冲突 | 0 |
| 新 Agent 只靠仓库接手切片 | 无需人口头补充上下文即可续跑 |
| 执行者额外操作 | ≤ 1 条命令（`cadre done`） |
| Team Lead 30 秒看懂现状 | 从 `cadre status` 直接答出分工偏差、卡点与质量可信度 |
| 偏差提示价值 | 越界/重叠预警真正改变 Lead 决策，误报少于真报 |

**止损条件**：如果在真实项目中反复出现“事后补写 `plan.md`”，或离线接手与偏差检测收益不优于“普通 Issue + 模板”，则停止扩张二进制功能，仅保留 `plan.md` 模板与拆分规范。

## 明确不做

- 不内建 Agent 调度器、headless CLI 运行器或工作流引擎（交给 T3 Code、Orca、Cursor 等 ADE）
- 不内建 SQLite 数据库或常驻 Web 服务器
- 不定义仓库内部代码契约或测试清单（交给 `Makefile` / `justfile` / `cantus`）
- 不增加超越 5 命令上限的新概念（新增一个必须先删一个）
