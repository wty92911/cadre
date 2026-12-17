# Cadre 仓库约定

给在本仓库里工作的 agent 和人。

- **公开仓库，不写公司内部信息。** 内部系统名、地址、项目名、数据、截图都不进来。工作相关的集成写成私有插件，放在别的仓库。
- **中文文档，说人话。** 代码标识符用英文。先结论后依据，不造新词。
- **改机制先改文档。** 机制的增删改，先更新 [docs/rationale/mechanisms.md](docs/rationale/mechanisms.md) 里对应的条目和相关设计文档。架构取舍写进 [docs/rationale/decisions.md](docs/rationale/decisions.md)。
- **新机制的准入。** 必须写明：针对哪种毛病、借鉴了什么、用什么指标度量、仿真里用哪个病态脚本测。缺一样不收。
- **概念预算。** README 的核心概念表就是上限。要新增概念，先写 ADR。
- **呈现遵守设计语言。** CLI 输出、交接包、简报、文档都按 [docs/design/09-design-language.md](docs/design/09-design-language.md)；新增记号或颜色先改那篇。
- **平台中立。** 内核和公开代码只用中性的事件和副作用类型（见协议 §8），不出现任何代码平台或公司平台专属的字段名；GitHub 只存在于 GitHub 插件里。
- **默认配置保持中性。** `defaults/` 只放对任何人都成立的东西；带个人倾向的放 `profiles/`。
- **代码阶段的门禁（代码落地后补全）：** `cargo fmt --check`、`cargo clippy -- -D warnings`、`cargo test`、`pnpm -r typecheck`、`pnpm -r test`。

## 开发

- 工作区：Rust workspace（`crates/*`）。M0 的实现契约见 [docs/design/m0-spec.md](docs/design/m0-spec.md)；类型以 `crates/cadre-types` 为准。
- 提交前：`cargo fmt --all --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace`。
- 不要改别的 crate 的公开签名；确实需要时在交回说明里写清楚，由集成者决定。
- 提交信息用中文，一行说清改了什么。
