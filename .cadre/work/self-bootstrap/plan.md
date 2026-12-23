+++
title = "自举验证：补齐边界回归测试与对齐设计文档"
base = "main"
verify = "cargo fmt --all --check && cargo clippy --all-targets -- -D warnings && cargo test"

[[slice]]
id = "edge-tests"
title = "补齐热点冲突、串行共享路径与多仓库 status 回归测试"
writes = ["tests/"]
risk = "热点校验漏报并行覆盖，或串行依赖误报为写入冲突"
verify = "cargo fmt --all --check && cargo clippy --all-targets -- -D warnings && cargo test"

[[slice]]
id = "doc-align"
title = "清理设计语言旧命令残留并补记自举案例"
writes = ["docs/design/09-design-language.md", "docs/cases/"]
risk = "设计语言文档仍残留已删除的 SQLite/report 旧命令，误导外部读者"
verify = "cargo test"
+++

## 要达到什么

用新版 Git 原生 cadre 完成本仓库的首次真实双切片并行自举交付：
1. `edge-tests` 补齐关键边界条件回归测试（热点归属、串行依赖允许重叠路径、`plan --scan` 忽略已删文件、`status --repos` 多仓库汇总）；
2. `doc-align` 将 `docs/design/09-design-language.md` 更新为对齐 5 命令架构，并在 `docs/cases/` 补充自举记录。

## 不做什么

不新增 CLI 子命令，不修改 `src/` 核心逻辑，不修改 `README.md` 与 `README.en.md`。

## 已定的事

两个切片在各自独立分支（`cadre/self-bootstrap/edge-tests` 与 `cadre/self-bootstrap/doc-align`）并行开发，收尾各自执行一次 `cadre done <slice>` 并随代码提交 `.cadre/work/self-bootstrap/slices/`。
