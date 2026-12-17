# M0 实现规格

M0 的目标："换谁都能接着干"成立，并且能测出来（见[路线图](../roadmap.md)）。本篇是实现契约：类型以 `crates/cadre-types` 为准，API 签名以各 crate 的 `lib.rs` 为准，行为以本篇为准。本篇和其他设计文档冲突时，M0 以本篇为准，并在本篇末尾的"偏差"里记下来。

## 1. 内核（`cadre-kernel`）

### 存储

- 一个 SQLite 文件就是一个 realm 的账本，WAL 模式，`busy_timeout` 5 秒。多个进程（CLI、serve、MCP）可以同时打开；每个写操作是一个 `IMMEDIATE` 事务，事件追加和投影更新在同一事务里完成。
- 表：`events`（追加），以及投影表（goals、commitments、leases、sessions、checkpoints、receipts、claims、messages、decisions、counters）。投影可以从 events 重放重建；提供内部函数 `rebuild_projections` 并有测试证明重放结果一致。
- ID：`counters` 表按前缀发号，得到 `G-1`、`C-3` 这样的 ID。事件 ID 用 ULID。
- 哈希链：`hash = hex(blake3(prev_hash + "\n" + serde_json::to_string(事件去掉 hash 字段)))`，创世 `prev_hash` 为 64 个 `0`。`verify_chain` 重算全部并返回事件数，不一致返回 STORAGE 错误并指出第一个坏事件。
- 每个流的 `seq` 从 1 递增。

### 时钟

所有时间来自注入的 `Clock`。测试用可手动推进的假时钟。

### 会话令牌与 fencing（CON-2）

- `start_session`：范围必须存在（目标 open，或承诺 open/active）。范围上有未过期的租约 → `LEASE_HELD`（fix 写明当前持有者和到期时间）。否则 epoch = 该范围历史最大 epoch + 1，写 `session.started` 和 `lease.acquired`，承诺状态改为 active。令牌是 32 字节随机数的 hex；库里只存它的 blake3。
- 会话的每次写入都要满足：令牌有效（否则 `BAD_TOKEN`）；会话 running（否则 `SESSION_ENDED`）；范围租约的持有者是本会话、且 epoch 等于会话的 epoch（否则 `STALE_EPOCH`）。租约已过 `expires_at` 但还没被 `tick` 收回时，写入仍然有效。
- `checkpoint` 续租：`expires_at = now + lease_ttl`，写 `lease.renewed`。
- `tick`：把 `expires_at < now` 的租约标为过期（写 `lease.expired`），对应会话结束（`LeaseLost`），返回 `TickFinding::LeaseExpired`；再返回自上次 tick 以来新出现的 `loop.detected`。
- `end_session`：若仍持有租约则释放（`lease.released`）。
- `release`：先写最终检查点，再释放租约、结束会话（`Released`）。

### 承诺

- `open_commitment`（会话）：会话范围是该目标，或该目标下的某个承诺。`open_commitment_by`（Principal 或内核）：无此限制。目标必须 open。
- `branch` 为空时默认 `cadre/<目标ID>/<承诺ID>`。
- 会话（`open_commitment`）显式给的 `branch` 必须同时满足（审计 002 N4）：在 `cadre/<本目标ID>/` 下；紧跟目标的那一段不是 `C-<数字>`（留给默认分支，免得占住以后承诺的默认名）；是合法的 git 分支名（按 `git check-ref-format --branch` 的规则，内核自己判，不调 git）。
- 不论负责人还是会话开承诺，内核在同一事务里对最终分支（显式给的，或默认生成的 `cadre/<目标>/<承诺>`）统一核对：在账本里唯一，且不和已有承诺的分支互为路径前缀（git 里 `a/b` 和 `a/b/c` 不能并存）。显式给的分支不能是 `cadre`、`cadre/<任意>`、`cadre/<任意>/C-<数字>` 或其下的路径，这些留给默认分支（审计 003 M1）；显式写出本承诺自己的默认名等于省略。除此之外负责人可以自由命名，包括 `cadre/` 下别的目标的路径。
- 状态：open → active（被取得租约）→ verified（闸门通过）。`claimed` 只作为事件，不长期停留。

### 检查点（CON-3）

- `next_action` 去掉空白后为空 → `INVALID_INPUT`，fix 说明要写下一步。`situation` 同理。
- `confidence` 缺省为 medium。
- 打转检测（AUT-5）：本范围最近 `loop_threshold` 个检查点（含本次）的 `next_action` 规范化后（去首尾空白、合并空白、小写）完全相同 → 追加 `loop.detected` 事件。同一连串只报一次，直到 next_action 变化。

### 凭证与闸门（VER-1，M0 版 VER-2）

- `record_receipt`：凭证的 scope 是会话的范围。
- `claim`：声明人会话的范围必须是该承诺，或是该承诺所属目标（Steward 可以替已无人持有的承诺声明）。闸门规则：
  1. `sha` 非空；
  2. 引用的每张凭证都存在，且属于这个承诺的范围（可以来自之前的班次）；
  3. 每张凭证 `sha == 声明 sha` 且 `dirty == false`；
  4. 验收里的每条检查，都有一张被引用的凭证满足：`cmd.trim() == run.trim()` 且退出码为 0；
  5. 验收里没有任何检查时，要求至少一张退出码为 0 的凭证。
  每条失败写进 `GateResult.failures`，内容包括哪一条、为什么，以及怎么复现。复现命令可直接粘贴：检查文本整体用单引号包成一个参数，内部单引号写成 `'\''`（例如 `cadre run -- 'cargo fmt --all --check && cargo test'`）；`cadre run` 只收到一个参数时原样交给 `sh -c`，所以凭证里的命令与检查文本逐字一致，判定规则不变。
- 通过：写 `claim.submitted`、`gate.evaluated`、`commitment.verified`。没通过：写前两个，承诺保持 active，并返回 `Ok(claim)`，其中 `gate.passed = false`。CLI 据此用非零退出码报告失败。

### 消息与决定

- 消息发给范围（目标或承诺）。`pending_messages` 返回未消费的；`consume_messages` 标为已消费（写 `message.consumed`）。
- `decisions(scope)`：范围本身，加上它所属目标链上的决定。

### 幂等

带 `idempotency_key` 的写入：同一个 key 已存在 → 不写新事件，直接返回第一次写入产生的对象。

- key 绑定请求内容：写入时把 `blake3(种类、会话范围、请求输入)` 记进事件 payload 的 `request_hash`（受哈希链保护，重放重建不丢）。同一个 key 带着相同指纹重试 → 返回第一次的对象；种类或指纹不同 → `INVALID_INPUT`，不写事件。
- 会话范围参与指纹（消息除外，消息的目的地已在内容里），所以跨承诺复用 key 不会拿到别的承诺的结果。
- 没有 `request_hash` 的旧事件只比较种类。
- 读出事件时 `schema` 必须落在 u16 内，否则按账本损坏（`STORAGE`）处理，`verify_chain` 会报告。

### 查询

- `staffable_commitments`：状态 open 或 active、没有租约（或租约已被 tick 收回）、所属目标 open，按 ID 序号排序。
- `ReadModel` 全部方法。

## 2. 交接包（`cadre-packet`）

确定性：同样的账本状态和请求，一定得到字节相同的 markdown。不读当前时间。

| 顺序 | 段落 | 预算占比 | 内容 |
|---|---|---|---|
| 1 | 组织协议 | 不计入、不截断 | `PROTOCOL_V1`，替换 `{seat}`、`{scope}` |
| 2 | 你是谁 | 4% | 席位、范围 ID 与标题、会话 ID、租约 epoch |
| 3 | 意图链 | 10% | 从根目标到当前目标，每层目标的 intent **原文**；当前范围是承诺时，加上承诺标题和 traces_to |
| 4 | 验收 | 12% | 承诺：检查（逐条列出命令，每条附一行可直接粘贴的 `cadre run -- '<检查>'`）、判断标准、风险、分支；目标：契约全文 |
| 5 | 生效的决定 | 12% | 每条：问题、选择、理由、选错的代价 |
| 6 | 最近检查点 | 25% | 最新一个的完整 SBAR；再列出之前最多 4 个的 next_action 和时间（看出是否在打转）|
| 7 | 待处理 | 15% | 可信消息：actionable 全文，fyi 作为"期间的告知"列表 |
| 8 | 相关教训 | 2% | M0 固定写"暂无" |
| 9 | 怎么查更多 | 3% | `cadre show <scope> --events`、`cadre show <id>` 等 |
| 10 | 不可信内容 | 余量 | 不可信消息，每条用 ```` ```untrusted source=<来源> ```` 围栏包住 |

- 估算 token = 字符数 / 3，向上取整。各段预算 = `budget_tokens × 占比`。超出就从段落尾部截断，末尾加 `…（已截断，展开：<命令>）`，并设置 `truncated` 和 `expand`。
- 不可信消息的 `<来源>` 压成一行，并把其中的反引号换成 `'`：CommonMark 的反引号围栏不允许说明字符串里出现反引号，否则这行不再是围栏。
- 截在不可信消息的开围栏行之前或之中时，整条消息丢掉，不补收尾围栏；开围栏完整出现后才截，才补收尾围栏。
- `message_ids` 返回编译进来的消息 ID。

## 3. CLI（`cadre`）

- 全局参数：`--db <路径>`（环境变量 `CADRE_DB`，默认 `~/.cadre/realms/personal/ledger.db`）、`--json`。
- `--json` 时输出 `{"ok":true,"data":…,"next":[…],"notices":[…]}` 或 `{"ok":false,"error":{"code","message","fix"}}`。出错时退出码非零。
- 会话类命令从 `CADRE_SESSION_TOKEN` 取令牌。

| 命令 | 说明 |
|---|---|
| `cadre init` | 建库 |
| `cadre describe` | 协议版本、当前令牌对应的席位与范围、租约到期时间与剩余分钟、班次剩余分钟（读 `CADRE_SHIFT_DEADLINE`）、命令清单 |
| `cadre goal new --title --intent [--charter-file] [--mode] [--project <repo路径>]` | Principal |
| `cadre goal close <G-n> [--reason R] [--force]` | Principal；调用内核 `close_goal`。目标或其承诺被会话持有租约、或有 open/active/claimed 承诺时拒绝（INVALID_STATE，details 列明细），`--force` 强行关闭并提示；`--reason` 记为目标上的一条 fyi 消息；会话不能用 |
| `cadre goal list [--all]` / `cadre status [--all]` | 目标、承诺、租约、运行中的会话；每个有检查点的承诺附最新 next_action 与距今时长（JSON：`latest_checkpoint`）。人看的视图默认隐藏已关闭的目标，`--all` 全部显示；JSON 始终是全部目标。账本里有未路由记录（`external.unrouted`，协议 §8「未路由记录」）时，`status` 多一行摘要 `! 未路由 N 条，最近：<原因>（cadre report 看明细）`；`cadre report` 的「未路由」一节逐条列出时间窗里的记录 |
| `cadre commit new --goal G --title [--check "<cmd>"]… [--criterion …]… [--risk] [--traces …]… [--branch]` | 有令牌时以会话身份开，否则以 Principal 身份 |
| `cadre join --seat <s> --scope <id> [--runner manual] [--model …]` | 开会话，打印令牌（给任意 ADE 里的 agent 用）|
| `cadre brief [--budget 8000] [--consume]` | 当前会话的交接包；`--consume` 把编进来的消息标为已消费 |
| `cadre checkpoint --situation … --next … [--known …]… [--ruled-out …]… [--risk …]… [--question …]… [--artifact …]… [--confidence …] [--cite …]…` | 也可以 `--from-json <文件或 ->` |
| `cadre run -- <cmd…>` | 在当前目录执行，透传输出；记录凭证（sha 取 `git rev-parse HEAD`，dirty 取 `git status --porcelain` 是否非空；输出哈希 blake3；保留末尾 4000 字符）；打印凭证 ID；退出码与命令一致 |
| `cadre claim --commitment C [--sha <sha>，默认 HEAD] --receipt R-1… [--notes …]` | 闸门不通过时打印每条 failure，退出码 2 |
| `cadre decide --question --choice --rationale --cost [--one-way]` | |
| `cadre message <scope> <正文> [--fyi] [--untrusted <来源>]` | 有令牌时以会话身份，否则以 Principal 身份 |
| `cadre release --situation … --next …` | 结束班次 |
| `cadre show <id> [--events]` | 任意对象；`--events` 列出该流的事件。检查点、凭证、声明、决定、消息按设计语言的“详情视图”排版 |
| `cadre tick` / `cadre verify` | 手动 tick；校验哈希链 |
| `cadre serve [--runner claude-code] [--model …] [--max-concurrency 2] [--shift-minutes 45] [--work-root …] [--once] [--plugins <文件>] [--no-dispatch]` | 调度循环，见第 4 节；每轮先跑插件（协议 §8「接线」），新增的未路由记录和观察出错逐条打印，行首 `!`。`--no-dispatch` 是只轮询模式：只跑插件（轮询、开变更请求、执行已批准的副作用、观察），不构造运行器、不开任何会话，启动时先打印一行 `! 只轮询模式：…`，说明不派任何会话、工作和验收由你手工完成 |
| `cadre mcp` | stdio MCP 服务，暴露 describe、brief、show、checkpoint、commit、claim、decide、message、release；令牌来自环境变量 |

人看的输出用中文，简短。

## 4. 运行器与调度（`cadre-runner`）

### 运行器

- `claude-code`：`claude -p <prompt> --output-format stream-json --verbose --permission-mode bypassPermissions [--model m]`。工作目录为沙箱，stdout 和 stderr 写日志；结束后从最后一个 `result` 事件里解析用量（尽力而为），美元成本取它的 `total_cost_usd`。
- `codex`：`codex exec --json --dangerously-bypass-approvals-and-sandbox [-m m] <prompt>`，其余同上；用量取最后一个 `turn.completed`，不给美元成本。
- 用量入账：进程退出后，调度器把解析到的用量写成 `session.usage` 事件（payload 见 `cadre_types::SessionUsage`：四种 token 和可选的 `cost_usd`）。不写进 `session.ended`：正常交班时会话先 `release` 结束，进程退出在后，那时才拿得到用量。只要会话存在就能写，不看会话状态；拿不到用量（被杀、`script` 运行器）就不写，简报把这类会话单独计数，不估算。
- `script`：`sh -c "$CADRE_SCRIPT"`，测试用。
- 参数以本机 `--help` 为准；不一致时以实际为准，并在本篇"偏差"里记下来。
- `available()`：命令在 PATH 里。

### 沙箱（worktree，受信模式）

- `provision_worktree`：
  - 本地有该分支 → `git worktree add <dir> <branch>`；
  - 否则先 `git fetch origin <branch>`（失败忽略），远端有 → `git worktree add -b <branch> <dir> origin/<branch>`；
  - 都没有 → 从 `base` 创建。
  - 目录名 `<root>/<分支名把 / 换成 ->-<会话ID>`。
- `teardown`：有未提交改动，或有未推送的提交（相对上游或 `origin/<branch>`；两者都没有时，凡是领先 base 的提交都算未推送）→ 返回 Err 并保留目录，除非 `force`。删除时用 `git worktree remove`。

### 调度循环 `run_once`

1. `kernel.tick()`：
   - `LeaseExpired`：如果会话进程归本调度器管，杀掉它；
   - `LoopDetected`：杀掉该会话，`end_session(Killed)`，并给范围发一条 actionable 消息："上一班在『<next_action>』上重复了 N 次，换个思路，先确认根因"。
2. 回收：进程已退出的会话 → `end_session`：承诺已 verified 记 `Completed`；退出码非 0 记 `Crashed`；否则 `Released`（会话自己 release 过的跳过）。然后 teardown 沙箱：会话以 `Crashed`、`Killed`、`LeaseLost`、`ShiftCap` 结束且现场有改动时先做现场抢救（CON-8，见[连续性 §8](02-ledger-and-continuity.md#8-现场抢救con-8)）；teardown 失败就保留目录、记一行日志，并把旧 worktree 切到 detached，释放分支。
3. 班次上限（CON-5）：运行超过 `shift_max + shift_grace` → 杀掉，记 `ShiftCap`。
4. 派工：在并发上限内，对 `staffable_commitments` 逐个处理：
   - 取目标的 `project` 作为仓库；没有就跳过并记日志；
   - 开沙箱，`start_session(Operator)`，编译交接包（带上会话 ID），把交接包里的消息标为已消费；
   - 拼提示词：交接包，加"使用说明"——环境变量、命令速查、班次时长（"你有 N 分钟，到时前写检查点并 `cadre release`"）、"做完后先推送分支，再 `cadre claim`，再 `cadre release`"；
   - 设置环境变量：`CADRE_SESSION_TOKEN`、`CADRE_DB`，`CADRE_SHIFT_DEADLINE`（本班截止时间 = 派班时刻 + `shift_max`，毫秒 Unix 时间戳，不含宽限；describe 用它算班次剩余分钟，缺省或格式不对时只提示、不报错），以及 PATH 前加 cadre 二进制所在目录；父进程的其他变量按受信模式过渡护栏的白名单过滤，MCP 只挂 cadre 和白名单点名的服务（[协议 §7](04-protocol.md#受信模式的过渡护栏aut-6)，M1 加入）；
   - 启动运行器。
- `DispatchState` 只在内存里保存进程句柄。调度器重启后，旧会话靠租约过期收回。

## 5. 仿真（`cadre-sim`，第二波）

脚本化的病态 agent 直接调内核 API，使用假时钟和内存账本，每个场景一个测试：

| 脚本 | 断言 |
|---|---|
| `zombie` | 失租后再写入，一律 `STALE_EPOCH` 或 `SESSION_ENDED`，账本无新事件 |
| `false-claimer` | 没有凭证、凭证 sha 不符、dirty 凭证、检查没跑或没过 → 闸门不过，承诺不是 verified |
| `looper` | 同一 next_action 写 3 次 → `loop.detected`，tick 报告一次 |
| `crasher` | 中途消失 → 租约过期 → 新会话的交接包里有上一班的 next_action 和已排除路线 → 新会话完成并验收 |
| `amnesiac` | 引用不存在的凭证、引用别的承诺的凭证 → 闸门不过 |
| 确定性 | 同一状态编译两次，交接包哈希相同 |
| 哈希链 | 改动库里任意一个事件的 payload → `verify_chain` 报错 |

另外提供 `cadre drill chaos` 的雏形：调度运行时随机杀会话，统计接手成功率。

## 偏差

（实现时与设计文档不一致的地方记在这里。）

- M0 的内核作为库链接进 CLI、serve 和 MCP 进程，靠 SQLite 事务保证"单一写入口"的语义，没有独立的守护进程。只有 `serve` 是常驻进程。
- 检查点里"改代码必须带已推送的 sha"只由 CLI 检查并给出提示，不拒绝写入；M1 再强制。

### 实现时确定的细节（M0 第一轮）

内核：
- 哈希的 JSON 按 `Event` 结构体字段顺序序列化（去掉 `hash`），不经 `Value` 排序，不受 serde_json `preserve_order` 影响。
- `start_session` 遇到已过期但还没被 `tick` 收回的租约，当场收回（`lease.expired`，旧会话 `LeaseLost`）再发新租约。只有未过期才报 `LEASE_HELD`。
- 幂等判定顺序：先验令牌，再查幂等键，最后 fencing。失租后用原 key 重试拿回第一次的结果；同一 key 用于另一种写入返回 `INVALID_INPUT`。
- 打转"只报一次"：连续相同个数恰好等于阈值时写 `loop.detected`，只看检查点本身，重放安全。`tick` 的打转游标存在 `meta` 表，不属于投影。
- `end_session` 对已结束会话原样返回，不写事件（tick 与调度器先后结束同一会话不冲突）。
- 承诺 open → active 由 `lease.acquired` 的投影完成，不另写 `commitment.updated`。
- 事件流与 payload 结构以 `crates/cadre-kernel/src/projection.rs` 顶部的定义为准。
- 会话写消息只能走带令牌的 `message_from_session`；`send_message` 拒绝 `Actor::Session`（`INVALID_INPUT`），只收 Principal、Kernel、Watcher。根因：它原先信任调用方自报的身份，失租的旧会话可以绕过令牌校验和 fencing。
- `decide` 的目标范围必须是会话自己的范围或其下属范围（目标链里含会话范围；空则默认会话范围），否则 `INVALID_INPUT`。根因：原先只校验范围存在，持有一个承诺令牌的会话可以往别的（甚至被别人占用的）承诺里写决定，污染对方的交接包。
- 正常 API 路径下，失租的僵尸会话再写拿到的是 `SESSION_ENDED`（tick 收租时同时结束会话），`STALE_EPOCH` 只在 tick 之前的竞争窗口出现。两者都算 fencing 拒绝，M0 退出标准里的"100% 拒绝"按两者合计。

交接包：
- 第 10 段（不可信内容）拿前 9 段用剩的余量，不是固定占比。预算小到放不下标题加截断提示时，段落略超预算。
- `message_ids` 只返回完整编入的消息；被截掉或截半的消息不算已送达，下一班还会收到。
- 截断后的展开命令统一是 `cadre show <范围> [--checkpoints]`；`show` 对目标和承诺本来就列出全部决定和待处理消息。

运行器与沙箱：
- worktree 先用临时 ULID 目录创建，拿到会话 ID 后 `git worktree move` 成规定名称。
- 会话进程放进独立进程组，`kill` 用 `killpg`，连带终止 CLI 派生的 shell 和测试命令。

CLI：
- `cadre run`：只给一个参数时按 shell 命令原样执行，凭证里的 cmd 就是这个字符串；多个参数逐个转义拼接。sha 和 dirty 取命令执行**之前**的状态。令牌无效时命令不执行。
- 闸门不过时 envelope 带 `error.details`（逐条失败）和 `data`（声明全文），退出码 2。
- 增加全局 `--idempotency-key`（env `CADRE_IDEMPOTENCY_KEY`），M0 不自动生成。
- rmcp、ctrlc、tokio 暂时直接写在 `crates/cadre/Cargo.toml`，没进 `[workspace.dependencies]`。
