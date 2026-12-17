# M0 对抗仿真

脚本直接调用真实内核和交接包编译器。时钟手动推进，命令的执行结果由脚本提供。内核生成的令牌和事件 ID 仍然随机，断言只比较同一账本里的值。除双实例竞争和篡改事件需要临时 SQLite 文件外，仿真使用内存账本。

在仓库根目录运行。第三条命令单独复现已知问题，修复前预期失败。

```sh
export CARGO_TARGET_DIR=target/sim
cargo test -p cadre-sim -- --nocapture
cargo test -p cadre-sim -- --ignored
```

## 如何判定接手成功

- `drill_chaos(seed)` 按种子选择要杀掉的会话，从可派工队列重新派工。接手者从交接包读取命令和提交。核对原始指令、闸门结果和承诺状态后才记一次成功。每轮十个任务。这个库函数不启动 CLI 或外部运行器。
- `crasher` 连续五次丢失会话，检查每次接班都拿到最新下一步、已排除路线和两级意图原文，第六班完成验收。
- `amnesiac` 重建投影后，只给接班脚本交接包。它从中读出命令、提交和上一班的凭证编号，生成可通过闸门的声明。
- `seeded_interleavings` 固定使用种子 0 到 99，每条序列 16 步。每步都查运行中会话与租约是否一一对应、已验收承诺是否有通过的声明和合格凭证、哈希链是否完整。

## 已复现的问题

下列测试用 `#[ignore = "BUG: ..."]` 保留期望行为。修复后去掉相应标记，纳入常规回归。前两项通过 Rust 库接口复现，未证明 CLI 或 MCP 暴露同一路径。

| 测试 | 期望 | 当前结果 |
|---|---|---|
| `zombie_cannot_impersonate_a_session_through_send_message` | 会话发信必须通过令牌校验 | 收租后用旧会话信息构造 Actor，直接调用 send_message 仍能写入可信消息 |
| `decision_requires_authority_over_destination` | 会话不能替另一个有持有者的承诺做决定 | C-1 的令牌能把决定写入 C-2，接班人会在生效的决定中看到它 |
| `replay_must_not_report_another_commitment_as_passed` | 两个承诺的声明不能互相冒用成功结果 | C-2 无凭证复用 C-1 的键时得到 C-1 的成功声明。C-2 仍是 active。这符合 M0 全局键重放规则，但只看 passed 的调用方会误判 |
| `injector_backtick_in_source` | 来源字段不能破坏 Markdown 围栏 | 来源含反引号时，开围栏的说明字符串无效，正文可成为普通标题 |
| `truncation_before_opener_must_not_add_a_closer` | 消息开围栏还没有输出时不应补围栏 | 在消息头部截断会产生孤立围栏，把后面的展开提示包进代码块 |
| `hash_chain_rejects_schema_overflow` | 非法 schema 应使校验失败 | 数据库中 schema 加 65536 后转为 u16 丢失高位，verify_chain 仍通过。常规 payload 篡改能检出并定位 |
