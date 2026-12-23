# Cadre 仓库约定

给在本仓库里工作的 Agent 和贡献者。

- **公开仓库，不写公司或个人隐私信息。** 内部系统名、地址、真实业务数据、截图、会话链接都不进入仓库。
- **中文文档，克制使用中英对照专业术语。** 代码标识符用英文；面向外部读者写作，不带入会话回复痕迹。
- **概念与命令硬上限（ADR-017）。** CLI 固定为 5 个命令（`plan` / `brief` / `done` / `status` / `close`）、`.cadre/` 固定为 3 种文件（`config.toml` / `plan.md` / `slices/*`）。新增任何命令或文件类型前，必须先删一个并写 ADR。
- **改机制先改文档。** 机制调整先同步 [docs/design/01-architecture.md](docs/design/01-architecture.md) 与 [docs/rationale/decisions.md](docs/rationale/decisions.md)。
- **呈现遵守设计语言。** 终端与单文件 HTML 均遵守 [docs/design/09-design-language.md](docs/design/09-design-language.md)。
- **纯减法与零重依赖。** 保持单 crate 纯 Rust，不引入 SQLite、常驻服务或重型编排引擎。

## 开发与门禁

提交前必须全部通过：

```sh
cargo fmt --all --check && cargo clippy --all-targets -- -D warnings && cargo test
```

提交信息用中文，一行说清改了什么。
