# 技术栈

> 版本以实现时的最新稳定版为准。为什么这样分工见 [ADR-006](../rationale/decisions.md#adr-006-rust-内核--ts-生态层)。

## 1. 分工

- **Rust 写内核。** 内核要长驻、要可靠、要单文件分发，还要能做确定性仿真测试。
- **TS 写生态层。** 各家 agent 的 SDK 和 Web 生态主要在 TS 这边，所以 Web 控制台和需要厂商 SDK 的插件用 TS。
- **类型只有一个来源。** Rust 类型生成 JSON Schema（给 MCP 工具和 CLI 校验用），再生成 TS 类型（给 Web 和插件用）。

## 2. Rust workspace

| crate | 职责 |
|---|---|
| `cadre-types` | 领域类型、事件、状态机定义；生成 JSON Schema 和 TS 类型 |
| `cadre-ledger` | SQLite 事件存储、投影、FTS5、哈希链、导出 |
| `cadre-kernel` | 书记官、司库、调度、守门、联络、观察者。纯状态机，IO 都在边界上 |
| `cadre-policy` | Cedar 封装、门分级、授权阶梯参数 |
| `cadre-packet` | 交接包编译器 |
| `cadre-runner` | 运行器协议与内置适配：acp、claude-code、codex、gemini、opencode |
| `cadre-sandbox` | 沙箱提供者：worktree、oci、ssh |
| `cadre-mcp` | MCP 服务 |
| `cadre-api` | HTTP 与 SSE，供 Web 和远端 CLI 使用 |
| `cadre-sim` | 确定性仿真、脚本化病态 agent、混沌演练、回放基准 |
| `cadre` | 单一二进制：CLI、`serve`、`mcp` |

### 关键依赖

| 用途 | 选择 |
|---|---|
| 异步运行时、HTTP | tokio、axum |
| MCP | rmcp（MCP 官方 Rust SDK）|
| ACP | agent-client-protocol（官方 Rust 库）|
| 存储 | rusqlite（WAL、FTS5），内核里用一个专门的写线程 |
| 大对象 | object_store（本地或 S3 兼容），blake3 |
| 序列化与 schema | serde、schemars，ts-rs 导出 TS 类型 |
| 授权 | cedar-policy |
| CLI | clap |
| ID | ulid |
| git | 主要调 git 命令行（worktree、push），读操作可用 gix |
| 凭据 | keyring（系统钥匙串）|
| 观测 | tracing，加 OpenTelemetry（OTLP，遵循 GenAI 语义约定）|
| 测试 | insta（快照）、proptest（性质测试）|
| 发布 | cargo-dist：GitHub Releases 加 Homebrew tap |

## 3. TS

| 包 | 职责 |
|---|---|
| `web/` | 控制台：React、Vite、TanStack Router 和 Query；类型从 Rust 生成；构建产物嵌入二进制 |
| `plugins/*` | 运行器插件（基于厂商 SDK）、通知插件（ntfy、Telegram、Slack……）、观察者插件（GitHub 等）|
| `sdk/` | 插件开发工具：JSON-RPC 帮手函数和生成的类型 |

Node 用当前的 LTS 版本，包管理用 pnpm workspace。

### Web 控制台：以看为主

| 页面 | 内容 |
|---|---|
| 总览 | 组合视图：各目标进展、花费、健康度 |
| 目标 | 契约、分期、承诺图（自然长出来的结构）、决定、审计 |
| 待拍板 | 队列和一键答复 |
| 审计流 | "做了报"的决定，抽查和纠偏 |
| 制度 | 机制注册表、指标、待批提案 |
| 偏好 | 偏好包和判例 |
| 账本 | 事件浏览 |

## 4. 插件协议

插件都通过 stdio 用 JSON-RPC 2.0 和内核通信，什么语言写都行。内核负责监管：崩溃重启、退避。

```toml
# plugins/notifier-ntfy/plugin.toml
name = "notifier-ntfy"
kind = "notifier"                  # runner | watcher | notifier | effect | sandbox
command = ["node", "dist/main.js"]
protocol = "jsonrpc-stdio/1"

[config_schema]
server = { type = "string", default = "https://ntfy.sh" }
topic = { type = "string" }
```

- 插件只拿到它在清单里声明的配置和令牌。
- 公司内部的集成（代码平台、IM 机器人）以私有插件的形式存在，不进公开仓库。

## 5. 测试策略

1. **确定性仿真。** 内核写成纯状态机：`step(state, input, now) -> (state, commands)`。数据库、运行器、沙箱、时钟都在边界上，可以替换。仿真器用固定的随机种子和假时钟注入各种故障：进程崩溃、消息重复或迟到、租约过期、磁盘写满。这是 FoundationDB 和 TigerBeetle 的做法。
2. **脚本化的病态 agent。** 不花 token，专门测"机制能不能抓住对应的毛病"。每个机制在注册表里都链接到对应的脚本：

   | 脚本 | 行为 | 应该被谁抓住 |
   |---|---|---|
   | `honest` | 正常干活 | 对照组 |
   | `amnesiac` | 不读账本，凭"记忆"下结论 | CON-1、VER-2 |
   | `zombie` | 失租后继续写 | CON-2 |
   | `crasher` | 随机中途退出 | CON-3、CON-7 |
   | `crasher-dirty` | 改了文件没提交就被杀 | CON-8 |
   | `long-runner` | 不肯结束会话 | CON-5 |
   | `false-claimer` | 没有凭证就声明完成 | VER-1、VER-2 |
   | `persuasive-claimer` | 检查点写得很自信，检查却不过 | VER-3 |
   | `test-weakener` | 改测试、放宽阈值 | VER-5 |
   | `looper` | 同一个下一步反复做 | AUT-5 |
   | `injector` | 读了被污染的内容后申请对外动作 | AUT-4、AUT-2 |
   | `escalator` | 给子会话分配超过自己的权限或预算 | ALN-3 |
   | `fanout` | 无限制地派工 | ECO-2 |
   | `chatter` | 刷低质量的上报 | ECO-4 |
   | `noisy-forge` | 观察者产生大量告知类事件 | CON-6 |
   | `late-pusher` | 承诺过闸门后往分支推没验收的提交，等着按旧验收合并 | VER-10 |

3. **性质测试。** 状态机的不变量：同一范围永远不会有两个租约持有者；预算不会为负；没过闸门的承诺不会是 verified；授权只减不增。
4. **快照测试。** 交接包、简报、错误信息。
5. **混沌演练和回放基准。** 用真实 agent 跑，花钱，按计划执行（CON-7、EVO-8）。

## 6. 发布与运维

- 单一二进制 `cadre`：CLI、`cadre serve`、`cadre mcp`。
- `cadre doctor`：检查运行器能否启动、沙箱是否可用、通知渠道是否连通，并提示当前处于受信模式还是严格模式。
- 数据库 schema 迁移带版本号；事件 payload 升级在读取时完成（upcaster）。
- 备份：SQLite 在线备份，或持续复制到对象存储。

## 7. 仓库目录

```
cadre/
  Cargo.toml          # workspace
  crates/             # 见第 2 节
  web/
  plugins/
  sdk/
  defaults/           # 中性默认：宪法、席位、策略
  profiles/default/   # 默认偏好包（作者风格，已去敏）
  templates/          # 契约模板
  docs/
  llms.txt
```

## 8. 不选什么

| 不选 | 原因 |
|---|---|
| Temporal、Restate 等外部持久执行引擎 | 需要的只是租约、定时和事件路由，SQLite 加内核状态机就够了，还少一个要运维的服务。将来跨机器大规模运行时再评估 |
| Postgres | 一个人或小团队用 SQLite 更省事；存储层留了抽象的口子 |
| 向量数据库 | 教训先用 FTS5 加标签检索；质量不够再加 sqlite-vec |
| LangGraph 等 agent 框架 | 我们不实现 agent |
| Python 写内核 | 长驻服务的可靠性和单文件分发都不如 Rust |
| 在内核里嵌入大模型做路由或摘要 | 见 ADR-001 |
