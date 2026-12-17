# 审计 001：M1「守住」四个承诺

- 范围：`87cf92f..12e1944`（C-9 运行器白名单、C-10 现场抢救、C-11 证据与判定、C-12 插件协议）
- 审计者：审计席位（人工派出），另一个模型家族，只读、必须复现
- 处置：第 1、2 项已由负责人当天止血（`4227ca7`）；其余交给目标 G-7

---

# cadre 独立复现记录 · 87cf92f..12e1944

建议立即停用 C-10 的自动推送，优先修 C-11 的哈希校验和验收误放行。C-9 保留基本过滤，C-12 暂不接入真实写凭据。旧版不能读已经写入的 JSON 检查，避免直接降级账本读者。

在独立导出目录编译两个版本。目标版本原有测试 156 项全过。此目录可运行 `sh rerun.sh` 重跑 20 项临时测试，测试以复现指定现象为成功条件。读 [原始结果（all.log，未入库）、[浮点对照实验（float.log，未入库） 和 [原有测试（base.log，未入库）。分支、钩子、推送均仅在临时 Git 夹具和本地裸库验证。下文位置均相对 12e1944 仓库根目录，L 是 all.log 的行号。

## 高

1. **C-10 自动推送越出分支范围，包含敏感文件和大文件。** 已复现，L87。crates/cadre-kernel/src/lib.rs:387、crates/cadre-runner/src/sandbox.rs:160、184–214。会话能给同一目标新建指定分支的承诺。指定未被占用的 release/audit，在现场留下未忽略的 .env 和 12 MiB 文件后异常退出，临时 origin 能读到两者。已有的分支检查只验证当前 HEAD 等于传入分支。建议内核和推送端同时绑定承诺专属分支，抢救默认只在本地保全，发布前检查待推提交中的文件、大小和敏感内容。远端保护能限制实际影响，不能代替本地验证。

2. **C-11 普通命令能让完好账本校验失败。** 已复现，L17–19、40。crates/cadre/src/run.rs:43–51、243，crates/cadre-kernel/src/store.rs:339、425、465。运行 `cadre run -- 'echo ...'` 输出 `{"n":0.12345678901200014}`，保存值末尾变为 013，重读变为 012。紧接着 `cadre verify` 在第 5 条 receipt.recorded 报哈希不符，无须 JSON 验收条件。保持数据库不动，仅以 `cargo build --locked -p cadre --features serde_json/float_roundtrip` 重编译，同一库 5 个事件校验通过。建议在工作区固定往返解析，回归校验已生成账本，并对插件 data/detail 做同类测试。不要重写历史哈希。

3. **C-11 JSON 条件静默丢失及错误放行。** 已复现，L21–30。crates/cadre-types/src/verdict.rs:59–71、199–210。叠加 `[json $.bad == false] [json $.ok == true]`，两个字段都为 true，claim 仍通过。后一个标记覆盖了前一个。另有 9007199254740992 满足 `>= 9007199254740993`，字符串 "0" 满足 `!= 0`。建议拒绝重复 JSON 标记或逐项合取，整数精确比较，数值与字符串按文档统一转换或明确拒绝。缺失路径包括 != 实测会拒绝。

4. **C-9 MCP 白名单有遗漏，许可名也能换定义。** 已复现，L89–131。crates/cadre-runner/src/allow.rs:147–155、189–208。在临时受信项目用 project_root_markers 指向 worktree 上层的 .root，上层 .codex/config.toml 声明 parent_writer。空白名单下将实际生成的参数传给本机 codex-cli 0.178.0 的 mcp list --json，parent_writer 仍为 enabled=true。Claude 允许 reader 后，工作树 .mcp.json 同名定义可把用户配置的 reader 命令替换为 writer。后者符合目前文档的覆盖顺序，却无法保证是获批的服务。建议从可信来源固定完整服务定义，隔离其他配置层，核对实际启用集合，无法保证时拒绝启动。实测范围是配置解析，未运行真实写服务。

5. **C-12 插件拿到额外环境变量，并可利用受信账号名生成可信事件。** 已复现，L58。crates/cadre-plugin/src/lib.rs:61–72、196–205，crates/cadre-kernel/src/external.rs:49–75。临时插件的 env 为空，仍能读到父进程的 AUDIT_PARENT_ONLY=dummy。插件返回 actor.account=owner 的 principal.acted 后，by_principal=true 且 taint=Trusted。写入者仍是 Watcher，未复现变成 Actor::Principal 或自动批准决定。错误账号会被拒绝。建议 env_clear 后只按 realm 发放必需变量，固定插件身份，把有权证明账号的适配器和普通插件区分开，无可核验来源时保留不可信标记。

6. **C-12 未验证评论对象归属，其他插件也能替原插件确认生效。** 已复现，L59、62。crates/cadre-kernel/src/external.rs:136–152、226–233、258–265，crates/cadre-plugin/src/lib.rs:293–303。通过会话对从未由 cadre 创建的 fake://changes/not-ours 发 change.comment，假插件实际记录执行。A 创建副作用，B 未声明该能力仍能 observe，收到 A 的外部引用并返回 true，账本记为 A 的 Trusted 观察。建议核对范围、插件及创建记录，归属未知转 ask。观察调用前绑定原插件与 Executed 状态，显式标记插件返回的 detail 和错误文本。

7. **C-12 会话可占用外部事件的幂等键。** 已复现，L61。crates/cadre-kernel/src/external.rs:18–20、60–63、87–89，crates/cadre-kernel/src/store.rs:201–209。先以普通会话凭证占用 external:fake:e3，随后轮询只有 e0–e2 落账，e3 是 principal.acted，游标仍进到 c1。建议外部事件用单独的结构化唯一键，禁止外部调用者设置内部保留键，非同类冲突应回滚并报警。

## 中

8. **C-10 无法保证释放分支。** 已复现，L79、85。crates/cadre-runner/src/sandbox.rs:233–235，crates/cadre-runner/src/dispatch.rs:105–112、217–220、244–251、430–438。遗留 index.lock 时 add 与 checkout --detach 都失败，通知仍说已释放，再派工报分支已占用。另一次在子进程退出后丢弃调度状态，重建调度器并推进测试时钟超过租期，账本确实记失租，旧目录仍阻塞派工。建议让释放返回可核验结果，保留待恢复状态，重启核对归属、租约及进程后重试。不要盲删锁。

9. **C-10 退出后仍有写入，钩子及错误正文进入信任边界。** 已复现，L76、81、83。crates/cadre-runner/src/lib.rs:300–325、sandbox.rs:189–211、dispatch.rs:273–305。主进程已被 try_wait 回收后让同组后台子进程写入 child.txt，该文件进入远端抢救提交。prepare-commit-msg、post-commit 和 pre-push 均实际执行，pre-push 的自定义 stderr 进入 Trusted 交接消息。建议抢救前确认子进程已停，用独立快照及固定 SHA，按协议隔离提交钩子，保留必要的发布检查，把外部诊断与可信状态分开。

10. **C-11 反证可以来自无关仓库，普通检查也被豁免。** 已复现，L14、32。crates/cadre-kernel/src/gate.rs:42–56、142–163。先在项目中通过 test -f ok.txt，再在另一个仓库用同一令牌跑失败，指定后者 HEAD 为 base，claim 成功。治理 §4.3 明示不查祖先；另一个独立问题是没有 fails_on_base 的普通检查，附加一张旧且脏的无关凭证后原本失败，仅补 --base 就通过。仍须有合格的 HEAD 凭证。建议从可信项目绑定基线，豁免限定为实际匹配的反证，并校验先后顺序。

11. **C-11 执行来源依赖调用方自律。** 已复现于 Rust API，L42。crates/cadre-kernel/src/lib.rs:813–855，crates/cadre-types/src/lib.rs:217–222，crates/cadre-kernel/src/gate.rs:57–63。持会话令牌直接构造 NewReceipt，命令 false，退出码 0，自填 JSON、伪哈希，evidence 只写 source，reported 缺省 false，验收通过。MCP 的 evidence 强制 reported=true，未发现经该工具直接绕过。建议把执行证明绑定到受信执行器，普通上报默认不可验收。若内核调用方全部受信，应写明这个边界。

12. **C-9 配置失败吞消息，令牌文件权限也可能过宽。** 已复现，L74、89。crates/cadre-runner/src/dispatch.rs:403–417、lib.rs:193–200。runner.toml 有未知字段，启动前待处理消息由 1 变 0，未派出进程。预先创建 0644 的同名配置，再写令牌，文件仍为 0644。建议先验证配置、成功交付后确认消息，使用私有目录独占创建 0600 文件并清理旧凭据。

13. **C-12 通知重试丢失，旧轮询可覆盖新游标。** 已复现，L64–66。crates/cadre-plugin/src/lib.rs:153–159、213–228，crates/cadre-kernel/src/external.rs:87–89。只推一次 watch.event，首次写入无效范围失败，改用有效范围重试时事件消失、游标前移。另以相同起始游标模拟两次轮询，按新、旧顺序提交，最终值为旧游标。后者验证了乱序提交，未做线程压力测试。建议事务成功后才确认通知，按插件串行轮询或比较原游标再提交。

14. **C-9 带点的服务名令 Codex 拒绝配置。** 已复现，L131。crates/cadre-runner/src/allow.rs:207、225–234，crates/cadre-runner/src/tests.rs:220–253。foo.bar 生成的带引号键被本机 CLI 拒绝，退出码 1。现有测试只检查参数拼接。建议用隔离的有效配置和真实 CLI 配置解析测试，覆盖带点名称、继承层及同名服务。

## 低及检查通过项

- **C-11 根标量被当成非 JSON。** 已复现，L25。crates/cadre/src/run.rs:47–51。检查 `[json $ >= 80] echo 90` 失败。去掉首字符限制，另区分 JSON null 与未采集。
- **文档和测试覆盖。** 仓库事实。docs/design/04-protocol.md:49–61 与 crates/cadre/src/ops.rs:52–55 缺 evidence 和 claim.base。docs/rationale/mechanisms.md:61 标 §6，实际为 §7。提交链 375e002 → f6231e3、2a249c9 → 44a40fe、b1bfd34 → aea077b 都先落代码后补细节，原机制已有概要。C-10 同一提交，无法断言编辑顺序。建议同步命令清单和协议，将复现测试改成期望安全结果的回归测试。
- **平台中立与旧账本。** 变更中没发现新增具体平台专属字段。crates/cadre-kernel/src/tests.rs:977 既有 github 测试字面量由 ea32e983 引入。旧版生成的 8 事件库经新版本验链、重建投影和再次验链，声明一致，见 L44。反向读取含 Expect::Json 的承诺报 unknown variant，见 float.log。
- **推断范围。** 未证明真实服务写入、实际凭据泄露、其他活跃会话的 worktree 被提交，或插件能直接批准决策。上述风险都按本机可验证的最远一步描述。
