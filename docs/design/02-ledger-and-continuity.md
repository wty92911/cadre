# 账本与连续性

本篇要做到：沙箱只是算力，状态在外面，换任何 agent 来都能原地继续。对应机制 CON-1 至 CON-7，见[机制注册表](../rationale/mechanisms.md)。

## 1. 账本即事实（CON-1）

- 账本是只追加的事件流，每个 realm 一个库（SQLite，WAL 模式）。
- 内核是唯一写入者。agent 通过 MCP 或 CLI 请内核写，不直接碰数据库。
- 一切状态都是事件的投影，可删可重建：目标进度、承诺、决定、预算、教训都是。
- 规矩：**没写回的就当没发生**。会话里的推理、草稿，沙箱里没推送的文件，会话一结束就没了。

### 事件信封

```rust
pub struct Event {
    pub id: Ulid,
    pub realm: RealmId,
    pub stream: StreamId,          // goal / commitment / session / …
    pub seq: u64,                  // 流内序号，用于乐观并发
    pub kind: EventKind,           // 例如 "checkpoint.written"
    pub schema: u16,               // payload 版本，读取时升级
    pub actor: Actor,              // Session{seat, runner, model} | Principal | Kernel(component) | Watcher(plugin)
    pub epoch: Option<u64>,        // 租约 fencing token
    pub causation: Option<Ulid>,   // 由哪个事件引起
    pub correlation: Option<Ulid>, // 属于哪条因果链
    pub idempotency_key: Option<String>,
    pub taint: Taint,              // Trusted | Untrusted { source }
    pub payload: serde_json::Value,
    pub at: Timestamp,
    pub prev_hash: [u8; 32],       // 哈希链，防篡改
    pub hash: [u8; 32],
}
```

### 主要对象（投影）

| 对象 | 说明 |
|---|---|
| Goal | 目标：契约版本、当前期、状态、持租约的 Steward、涉及的项目 |
| Charter | 契约，版本化。修改产生新版本；削弱验收要走单向门（VER-5）|
| Commitment | 承诺：一块需要活过会话、可以交接的工作，带验收（检查、判断标准、不变量、风险）|
| Session | 一次席位会话：席位、运行器、模型、沙箱、起止时间、结束原因、用量 |
| Lease | 某个范围（目标或承诺）当前由谁持有：epoch、到期时间 |
| Checkpoint | 交班记录，见第 3 节 |
| Receipt | 执行凭证（VER-1）|
| Claim / GateResult / AuditReport / Challenge | 声明、闸门结果、审计报告、质询 |
| Decision | 决定（act / act_and_log / ask），带理由、选错的代价、可选的预测 |
| Effect | 副作用的申请和执行结果 |
| Lesson / Case / Tension / Proposal | 教训、判例、张力、制度提案，见[进化](06-evolution.md)|

### 事件类型（初版）

```
goal.created        charter.drafted      charter.ratified     charter.amended
tranche.funded      tranche.claimed      tranche.gated        goal.closed
commitment.opened   commitment.updated   commitment.claimed   commitment.verified   commitment.abandoned
session.started     session.ended        session.usage        lease.acquired        lease.renewed         lease.expired
checkpoint.written  receipt.recorded     digest.written
claim.submitted     gate.evaluated       audit.reported       challenge.raised      challenge.answered
decision.recorded   decision.escalated   decision.resolved
effect.requested    effect.executed      effect.failed        effect.observed
message.sent        andon.pulled         andon.released
budget.reserved     budget.settled       budget.breached
external.observed
lesson.proposed     lesson.adopted       lesson.exposed       lesson.cited          lesson.retired
case.recorded       prediction.recorded  prediction.scored
tension.filed       proposal.filed       proposal.resolved    experiment.assigned
```

## 2. 租约与防僵尸写（CON-2）

- 每个目标、每个承诺，同一时刻最多一个持有者。租约有到期时间，默认 20 分钟。
- 续租的方式是写检查点（或轻量的 renew）。长时间不写回的会话会自然失去租约。
- 每次取得租约，epoch 加 1。所有写操作都带 epoch，内核拒绝旧 epoch 的写入。这是分布式锁里 fencing token 的做法：旧会话哪怕还在跑，也改不了已经交出去的范围。
- 租约过期后，范围标记为"无人"，按唤醒规则开新班次接手。

## 3. 交班检查点（CON-3）

参照医疗交班的 SBAR / I-PASS：

```yaml
checkpoint:
  situation: 现在处于什么状态，一两句
  background: [引用：契约条款、生效的决定、相关承诺]   # 只放引用，不复述
  assessment:
    known: [已确认的事实，带凭证或链接]
    ruled_out: [已排除的路线和原因]                     # 最容易丢，也最值钱
    risks: [...]
  next_action: 下一步具体做什么                          # 必填，粒度要能直接执行
  open_questions: [...]
  artifacts: [branch@sha, blob 哈希]
  confidence: low | medium | high
  cites: [L-12]                                         # 用到的教训，进化统计用
```

- `next_action` 必填。同一个 `next_action` 连续出现 3 次，触发打转检测（AUT-5）。
- 改代码的承诺，检查点必须带**已推送**的 sha（WIP 提交即可），内核会确认远端确实存在。沙箱随时可能被收走，没推送的改动等于没有。
- 什么时候写：续租时；做完一个有意义的步骤时；做有风险的事之前；收到"请结束班次"时。

## 4. 交接包编译（CON-4）

交接包编译器是确定性的，不调用大模型。输入是（席位、范围、token 预算），输出是 markdown 加 JSON。

| 顺序 | 段落 | 默认预算 | 说明 |
|---|---|---|---|
| 1 | 组织协议 | 固定 | 见[组织协议与接口](04-protocol.md)|
| 2 | 你是谁 | ~300 | 席位、范围、授权摘要、剩余预算、租约 |
| 3 | 意图链 | ~600 | 根目标和父目标意图的**原文**（ALN-2）|
| 4 | 验收 | ~800 | 当前承诺或目标的检查、判断标准、不变量 |
| 5 | 生效的决定 | ~800 | 与范围相关且仍然有效的决定 |
| 6 | 最近检查点 | ~1200 | 上一班的交班记录 |
| 7 | 待处理 | ~1000 | actionable 事件全文，加"期间的告知"摘要 |
| 8 | 相关教训 | ~800 | 按适用条件匹配的前几条，带出处 |
| 9 | 偏好 | ~400 | 与席位相关的偏好条目（审计席位不给）|
| 10 | 怎么查更多 | ~200 | 每段的展开命令 |
| 11 | 不可信内容 | 余量 | 用围栏包裹并标注来源（AUT-4）|

- 超出预算时按优先级截断，截掉的部分留展开指针（渐进披露），agent 需要时自己查。
- 长历史不直接塞进去。Curator 定期写"摘要"事件，编译器用摘要代替原始事件：总结由席位做，编译器只负责挑选和裁剪。
- 每个交接包都记下哈希和组成，事后可以分析"接手成功率"和"交接包组成"的关系，据此调整各段预算（EVO-9）。
- 不进交接包的东西：战绩和计分板（防止刷分，见 EVO-12）、审计席位看不到的执行者推理。

## 5. 班次上限（CON-5）

- 换班看上下文劣化，不看工时。时长、轮数、运行器报告的上下文占用，任一项到上限，内核就发"请写检查点并结束"，宽限 5 分钟后终止会话。
- 默认值在 [defaults/seats.toml](../../defaults/seats.toml) 里。运行器不报告上下文占用时，只看时长和轮数。
- 下一次触发时开新会话，拿新的交接包。一个长目标是一串短班次，而不是一个越来越长的会话。

## 6. 唤醒分级（CON-6）

前身项目的经验：发给负责人 agent 的叫醒消息里，大半是不需要动作的告知（补了评审人、检查还在跑……），却每条都叫醒一轮。

- 事件分 `actionable` 和 `informational` 两类。观察者插件给默认分类，路由规则可以覆盖。
- informational 先暂存，附在下一次交接包的"期间的告知"里，不单独唤醒。
- 同一范围短时间内的多条 actionable 合并成一次唤醒。

## 7. 混沌演练（CON-7）

"换谁都能接着干"必须测出来，不能靠相信。

- `cadre drill chaos`：在回放基准或真实的低风险目标上，随机终止会话、提前过期租约、重复投递消息。
- 指标：
  - 接手成功率：承诺在 1.2 倍预算内到达 verified；
  - 丢步数：重复的凭证和重复劳动；
  - 被拒的旧 epoch 写入数；
  - 恢复耗时。
- 内核本身用确定性仿真测（见[技术栈](08-tech-stack.md)）；混沌演练测的是"内核 + 交接包 + 真实 agent"这一整套。

## 8. 现场抢救（CON-8）

会话非正常结束时，worktree 里常有没提交的改动。M0 为了不丢数据把目录留下，但分支还被它检出，新 worktree 建不出来，承诺每轮派工都失败（[自用记录 001](../dogfood/001-first-run.md) 第 1 条）。结论：**现场先保全成提交，再无条件放开分支。**

- **先确认进程都停了。** 主进程被回收不代表现场静止：同一进程组里的后台子进程还能写。抢救前调度器终止并确认会话的整个进程组已退出；确认不了就不抢救，保留目录（[审计 001](../audits/001-m1-guard.md) 第 9 项）。
- **何时抢救。** 会话以崩溃（`Crashed`）、被杀（`Killed`）、失租（`LeaseLost`）或超过班次上限（`ShiftCap`）结束，且 worktree 有未提交改动或未推送提交。正常交班（`Released`、`Completed`）不抢救，照常 teardown。
- **怎么抢救。** 调度器在 worktree 里 `git add -A` 后提交一条 `WIP（抢救）` 提交，提交信息写会话 ID 和结束原因；跳过钩子和签名，因为这是保全现场，不是交付。**只在本地保全，不推送**：现场里可能有未忽略的敏感文件或大文件，推到远端（尤其是公开仓库）就收不回来。提交时禁用全部 git 钩子（`core.hooksPath=/dev/null`，不只是 `--no-verify`），前后都核对 HEAD 仍是承诺自己的分支。提交前逐个检查待提交文件，下面任何一条命中就不提交，原样留在目录里，路径和原因只进不可信消息（[审计 002](../audits/002-m1-guard-recheck.md) N5）：
  - **路径**：文件名像凭据（`.env`、`.env.*`、`id_rsa*`、`*.pem`、`*.key` 等），或任一级目录是凭据目录（`.ssh/`、`.aws/`、`.gnupg/`、`.docker/`、`.kube/`、`.azure/`、`.gcloud/`、`.config/gcloud/` 等，所以 `.ssh/config` 也算）；
  - **内容**：读的是暂存区里将要提交的那份内容（不是磁盘路径），所以改名的副本也逃不掉：私钥头（完整的 `-----BEGIN <大写标签> PRIVATE KEY-----` 头行，含 OpenSSH、PGP 私钥块；PuTTY 私钥）、DER 编码的私钥或 PKCS#12、常见令牌格式（AWS 访问密钥 ID、GitHub、GitLab、Slack、Google API、Stripe、npm、`sk-` 开头的模型 API 密钥、JWT）、`aws_secret_access_key` 带值的赋值、`.netrc` 式的 `machine` 加 `password` 行、高熵长串（≥ 32 个字符、大小写字母和数字都有、香农熵 ≥ 4.3 比特/字符；纯十六进制串按哈希处理不算，带 `.` 的按域名、文件名处理不算）。令牌和高熵串既看切出的整个词，也单独看每个 `=` 右边的值，所以 `KEY=value`、`--key=value`、`KEY: value`、带引号的写法都认得出（[审计 003](../audits/003-m1-guard-recheck-2.md) M2）。锁文件里的校验和字段（npm、yarn、pnpm 的 `sha512-…` integrity，Go 的 `h1:…`）不按高熵串算，但已知令牌格式照查；`.env.example`、`.env.sample`、`.env.template` 等环境模板不按文件名留下，内容照查（L3）；
  - **拿不准**：磁盘上的文件有多个硬链接（可能是工作区外某个凭据的别名）、读不出暂存内容的，一律不提交，原因写「拿不准」；
  - **大小**：超过 5 MiB。

  宁可多留不可多交：误判只是让下一班多看一眼目录，漏判就是凭据进了提交。没有遗留文件就拆掉 worktree，有就保留目录并释放分支。留下的每个文件在不可信消息里写成「路径（原因）」，原因细到命中的是哪条特征（如「疑似凭据（AWS 访问密钥 ID）」「疑似凭据（高熵长串）」「拿不准（有硬链接…）」），下一班据此核对是不是误判。

  **按特征识别的局限。** 这是启发式过滤，不是密钥扫描器，两头都会错：没见过格式的凭据（短口令、自定义前缀的令牌、纯十六进制的密钥、拆成几段拼接的值）认不出来；长得像凭据的东西（测试和文档里的样例、随机种子、编码过的二进制、没列入豁免的校验和）会被留下。所以抢救只在本地保全、不推送，留下的文件原样在目录里等人看。本仓的误判样本（审计 003 L3）不代表一般项目的误判率。
- **分支归属。** 会话自己开承诺时，分支只能在 `cadre/<本目标ID>/` 下、是合法的 git 分支名，内核拒绝其他分支名（[审计 001](../audits/001-m1-guard.md) 第 1 项，[审计 002](../audits/002-m1-guard-recheck.md) N4）。不论谁开、给没给分支，内核都在开承诺的同一事务里对**最终分支**（含默认生成的 `cadre/<目标>/<承诺>`）核对：账本里唯一，且不和已有承诺的分支互为路径前缀。默认名的地盘——`cadre`、`cadre/<目标>`、`cadre/<目标>/C-<数字>` 及其下的路径——谁都不能显式占用，免得负责人给别的目标指定的名字撞上以后生成的默认名；地盘以外负责人照旧自由命名（[审计 003](../audits/003-m1-guard-recheck-2.md) M1）。规则细节见 [M0 规格 · 承诺](m0-spec.md)。
- **内部 git 调用统一净化。** 内核、调度器和 CLI 自己调 git（查 HEAD、反证基线的祖先核对、建树、抢救、释放分支）都走 `cadre_kernel::git` 一个封装：清掉继承的全部 `GIT_*` 环境变量、固定 `-C <仓库>`、用 `core.hooksPath=/dev/null` 禁用全部钩子（包括改 HEAD 时触发的 `reference-transaction`），并关掉 `core.fsmonitor`。这样调用方环境里的 `GIT_DIR` 引不走核对，仓库配置里的钩子也不会以调度器的身份执行（[审计 002](../audits/002-m1-guard-recheck.md) N3、N6）。
- **可信与不可信分开。** git 的错误输出和现场里的文件名都来自会话，只进一条不可信（`Untrusted{source: git}`）的 fyi 消息；可信的 actionable 正文只写调度器自己核实过的事实。
- **通知。** 给该承诺发一条 actionable 消息：抢救提交的 sha（只在本地）、**未经验证，先看清再决定沿用还是推倒**。下一班在交接包的待处理里看到它。
- **抢救失败也要放开分支。** 提交失败时保留目录、记一行日志，再把旧 worktree 的 HEAD 改成 detached（只改 HEAD，不碰索引，所以遗留的 `index.lock` 不挡释放），然后核对该目录确实不再检出这条分支。核对不过就如实说「分支释放失败」，不声称已释放；锁文件一律不删。提交已落在本地分支上的，新班次从本地分支接着干；连提交都没成的，改动留在旧目录里等人看。任何 teardown 失败（包括正常交班时工作区脏）都走这条兜底，分支永远不被调度器自己留下的目录卡住。
- **重启回收。** 调度器把每个会话的进程号记在 work_root 下。重启后派工前，若承诺分支被某个 worktree 占着，只回收同时满足以下条件的：目录在本调度器的 work_root 下、目录名对应本承诺的会话、该会话在账本里已结束（租约已失）、记录的进程组已不存在。回收按正常收尾走抢救或拆除；不满足的一律不动，记日志（[审计 001](../audits/001-m1-guard.md) 第 8 项）。
- **度量。** 崩溃后承诺可派率 100%；抢救提交被沿用率（下一班在其上继续提交而不是推倒）。测试：`cadre-runner` 的调度测试用 script 运行器复现自用记录 001（杀在未提交时，`crasher-dirty`），再派工必须成功；同一套测试里放改名、硬链接的凭据副本和 `.ssh/config`，抢救提交里必须一个都没有。

## 9. 存储、备份与导出

- 账本放在 `~/.cadre/realms/<realm>/ledger.db`。大对象按内容寻址（BLAKE3），放本地目录或 S3 兼容存储。
- 代码产出只认 git 远端上的分支，沙箱里没推送的不算。
- 备份：SQLite 在线备份，或持续复制到对象存储。
- 导出：按目标导出 markdown 加 JSONL，方便人看和归档；导出时校验哈希链，确认没被改过。
