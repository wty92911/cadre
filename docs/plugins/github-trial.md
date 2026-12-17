# GitHub 插件：第一次有人值守的单 PR 试运行

结论：按下面九步做，一个试验仓库、一个承诺、一个 PR、一个 `cadre serve --no-dispatch`。工作、验收和交班都由负责人手工完成，cadre 只轮询、开 PR、执行你批准过的合并。任何一步的"预期结果"没出现就停，不往下走。

依据是[审计 005「试运行前提（收紧）」](../audits/005-m1-trial-readiness.md#试运行前提收紧)。插件本身的说明见 [GitHub 插件](github.md)，内核行为见[协议 §8「接线」](../design/04-protocol.md#接线m1-闭环)。

## 先知道的限制

以 G-13 合并后的状态为准，未修复项见[审计 005](../audits/005-m1-trial-readiness.md#新发现)。写这篇时还不知道哪些已经修好，所以手册按"都没修"来设防：

| 项 | 问题 | 本手册怎么防 |
|---|---|---|
| D1 | 合并申请缺基线时拦不住改投；读 PR 和发合并之间仍可能被改投 | 已修（C-36）：合并必须绑定非空基线，缺基线的申请拒绝批准、执行前作废。读取和合并之间的空档是平台接口所限，仍要靠：试运行期间冻结目标分支，结束后核对（第 9 步）；平台规则拦改投（第 3、4 步） |
| D2 | 旧开单的归属异常处理不完整 | 已修（C-36）：对不上的事件按变更冻结合并，澄清后恢复；全新 realm 本来也没有旧格式开单 |
| E1 | head、评审、基线的事件顺序各判各的 | 已修（C-36）：每轮按变更归并成一个状态再判断，时间缺失或矛盾就冻结合并请回查。仍然只开一个 PR，批准前看平台，不看日志下结论 |
| E2 | 工作流运行的 PR 关联可能丢失或错配 | 已修（C-37）：保留平台给的 PR 关联和来源分支，无法区分的不返工。必要检查仍以平台上 PR 页面显示的为准 |
| E3 | 未路由事件对值守人不可见 | 已修（C-38）：落账为 `external.unrouted`，`cadre status` 有 `! 未路由` 一行、`cadre report` 列明细、serve 每轮打印；没有这行也要按第 7 步核对平台 |
| E4 | 合并失败后的回读证据要求太低 | 已修（C-37）：回读必须对上 PR、head、基线且明确已合并，否则记为结果不明。任何合并失败仍先到平台上看 PR 是否已合并、合到哪 |
| E5 | 自动重试不可控 | 已修（C-37）：只对声明可安全重复的副作用重试，每次失败落账，等待可取消。试运行用 `--halt-on-effect-error` 启动：不重试，任一副作用失败就停止写入并退出 |
| E6 | 评审缺 `commit_id` 时仍会推动流程；评审人不必是负责人 | 已修（C-36）：缺提交的 approve 只提醒，待拍板展示评审来源和所指提交。批准前仍在平台上核对评审人和评审所指的提交 |
| F1 | 旧开单别名依赖插件给的链接 | 已修（C-38）：逐字比较、多候选不认、插件核验仓库和编号；全新 realm 本来也用不到别名 |

## 1. 建空试验仓库与初始提交

**做什么。** 在 GitHub 上新建一个空仓库，不放任何真实业务代码和数据，私有即可。本地克隆后放三样东西提交到 `main`：

- `README.md`：一句话说明这是试验仓库。
- `check.sh`：验收检查，例如 `test -s README.md`，退出码 0 表示通过。
- 一个 Actions 工作流，在 `pull_request` 上跑 `sh check.sh`。它是第 3 步要设成"必要"的检查。

推上去后，在仓库设置里关掉不需要的合并方式，只留一种（例如 merge commit）。

**预期结果。** `main` 上有一个提交；随便开一个草稿 PR 能看到工作流跑完并通过（看完关掉）。

**失败时怎么办。** 工作流不跑或不通过就先修工作流，修好前不设保护：必要检查一直不过，后面的负向验证就分不清是检查没过还是保护在拦。

## 2. 建身份，阶段一权限

**做什么。** 首选一个独立的 GitHub App，只安装在试验仓库上：

| 权限 | 阶段一 | 阶段二（第 4 步通过后）|
|---|---|---|
| Metadata | Read | Read |
| Contents | Read | **Read and write** |
| Pull requests | Read and write | Read and write |
| Checks | Read | Read |
| Actions | Read | Read |

Checks 和 Actions 的读权限也要给：插件每轮都查 check run 和工作流运行，任何一个 403 整次轮询都算失败、游标不前进。Issues 不给，试运行不用议题和标签。

用 App 私钥换安装令牌（`POST /app/installations/{安装ID}/access_tokens`，可以在请求体里用 `repositories` 和 `permissions` 再收窄），令牌一小时过期。过期后插件请求会报 `unauthorized`：停 serve、换令牌、重启。

做不了 App 时退而用细粒度个人令牌：属于一个单独的机器人账号（不是负责人本人），只授权试验仓库，有效期设到最短，权限同上表。**不用经典令牌**，它的 `repo` scope 覆盖账号下所有仓库。

无论哪种：App 或机器人不在任何保护规则的绕过名单里；它的账号不写进 `--principal` 和 `principals`。

**预期结果。** 用令牌 `GET /repos/{owner}/{name}` 返回 200；对同一账号下另一个仓库返回 404。

**失败时怎么办。** 能看到别的仓库就是授权范围错了：删掉令牌或卸载 App，重建。

## 3. 设分支保护

**做什么。** 用仓库规则集（ruleset）保护 `main` 以及除试验工作分支以外的所有分支（例如目标选"所有分支"，排除 `trial/**`）。规则：

- 合并前必须走 PR；
- 至少 1 个批准；
- 有新提交时作废旧批准（dismiss stale approvals）；
- 必要检查：第 1 步的工作流；
- 禁止直接推送、禁止强推、禁止删除；
- 绕过名单为空，管理员也不例外。

单人试运行不要勾"最近一次推送须由他人批准"：负责人自己推的提交，负责人自己就批不了。

**预期结果。** 规则集状态是 Active，绕过名单为空。

**失败时怎么办。** 平台不支持其中某条（例如组织策略不允许）：记下来，第 4 步对应的验证不可能通过，按第 4 步的"失败时"处理。

## 4. 阶段二权限与逐条负向验证

**做什么。** 给 App 加 Contents 写（细粒度令牌就重发一个带写权限的）。cadre 还没启动；下面的请求都用**这同一个令牌**手工发，因为它就是 cadre 将来实际合并用的身份。令牌经标准输入交给 curl，不出现在命令行参数里：

```sh
printf 'header = "Authorization: Bearer %s"\n' "$GITHUB_TOKEN" \
  | curl -sS -K - -X PUT -H 'Accept: application/vnd.github+json' \
      https://api.github.com/repos/<owner>/<name>/pulls/<n>/merge -d '{"sha":"<完整SHA>"}'
```

开一个无业务影响的探针 PR（分支 `trial/probe`，改一行 README），等必要检查通过、确认没有冲突，再逐条验证。每条都记下返回码、返回正文里的原因、之后 `GET …/pulls/<n>` 的 `merged`：

| # | 验证 | 预期 |
|---|---|---|
| a | 负责人没批准时，用令牌调合并 | 被拒，原因是缺批准；PR `merged = false` |
| b | 负责人批准后，往探针分支推一个有实质改动的提交，等检查通过，再调合并 | 旧批准被作废；合并被拒，原因是缺批准；PR 未合并 |
| c | 用令牌直接改 `main`（例如 `PUT /repos/{repo}/contents/<文件>` 指定 `branch: main`）；负责人本人 `git push origin main` 和 `git push --force origin main` | 全部被拒，`main` 的最新提交不变 |
| d | 建分支 `probe-base`，把探针 PR 的基线改成它，再调合并 | 被拒（`probe-base` 同样受保护）；PR 未合并 |
| e | 单独做：把探针 PR 恢复到可合并（基线回 `main`，负责人在最新 head 上批准，检查通过），用**旧** SHA 调合并 | 409；PR 未合并 |

注意：

- 不能拿缺权限（403、"Resource not accessible"）、有冲突、检查没过造成的失败当证据。每次被拒都看原因，原因不是保护规则就修好前提再测。
- e 和 a 分开做：a 证明缺批准会被拒，e 证明 head 变了会被拒；混在一起分不清是哪一道拦下的。
- 测完关掉探针 PR，删掉 `trial/probe` 和 `probe-base`。

**预期结果。** a 到 e 全部符合预期。这时才进入第 5 步，cadre 拿到的是带 Contents 写的令牌。

**失败时怎么办。** 任何一条不符合：撤掉 Contents 写（App 改回阶段一权限并重新取令牌；细粒度令牌直接撤销），本次试运行只演练开 PR 和收评审，不演练合并。

## 5. 全新 realm 与 `plugins.toml`

**做什么。** 不复用任何旧账本。另起一个 realm，例如 `gh-trial`：

```sh
export CADRE_DB=~/.cadre/realms/gh-trial/ledger.db
cadre init
```

在账本旁写 `~/.cadre/realms/gh-trial/plugins.toml`（格式见[协议 §8「插件配置」](../design/04-protocol.md#插件配置)，不认识的字段会报错）：

```toml
[[plugins]]
id = "github"
command = "/绝对路径/cadre-plugin-github"
args = ["--repo", "<owner>/<name>", "--principal", "<负责人账号>", "--base", "main"]
credentials = ["GITHUB_TOKEN"]
principals = ["<负责人账号>"]
attests_principal = true
```

令牌只放在启动 serve 的那个终端的环境变量里，不写进这个文件，也不写进 `env` 段：

```sh
export GITHUB_TOKEN=…   # 第 4 步那个令牌
```

`command` 写绝对路径：插件进程只拿到 `PATH`、`GITHUB_TOKEN` 和 `env`。

**预期结果。** `cadre status` 能跑，没有任何目标；`plugins.toml` 里查不到令牌。

**失败时怎么办。** `cadre init` 报已存在：换一个 realm 名，不要清旧库凑合。

## 6. 只轮询模式下手工完成工作与验收

第一次试运行不运行任何自主会话，也不运行仓库里的脚本以外的自动化。负责人自己改代码、自己跑验收、自己交班。

**做什么。** 终端 A 起 serve，输出同时存档（第 9 步要脱敏）：

```sh
cadre serve --no-dispatch --halt-on-effect-error 2>&1 | tee ~/gh-trial-serve.log
```

终端 B 建目标和承诺（不带会话令牌，以负责人身份）：

```sh
cadre goal new --title "试运行：单 PR" --intent "验证开 PR、评审回流、按验收 SHA 合并" --project ~/trial/<name>
cadre commit new --goal G-1 --title "README 加一行" --check "sh check.sh" --branch trial/first
```

终端 C 以会话身份干活（`approve` 不接受会话令牌，所以和终端 B 分开）：

```sh
cadre join --seat operator --scope C-1 --runner manual
# 按输出 export CADRE_SESSION_TOKEN 和 CADRE_DB
cd ~/trial/<name>
git switch -c trial/first
# 手工改 README，提交
git push -u origin trial/first        # change.open 只开 PR，不推分支
cadre run -- sh check.sh              # 打印凭证 R-n；工作区要干净，否则凭证是 dirty，闸门不认
cadre claim --commitment C-1 --receipt R-1
cadre release --situation "已过闸门，等 PR" --next "负责人在平台上评审"
```

**预期结果。**

- serve 第一行是 `! 只轮询模式：…`，之后整个试运行都没有派出会话的日志。
- `claim` 打印闸门通过、C-1 已验收；serve 下一轮打印 `E-1 change.open 已执行（自动放行）：<PR 链接>`。
- PR 由 App（或机器人）开出，源分支 `trial/first`、基线 `main`。
- 负责人在 GitHub 上批准这个 PR、必要检查通过后，serve 打印 `! C-1 申请 git.merge，等你拍板：cadre show E-2`。事件延迟没有保证的上限，等几分钟也正常。

**失败时怎么办。**

- 第一行不是只轮询提示、或日志里出现派工：立即 Ctrl-C，检查命令有没有带 `--no-dispatch`。
- PR 没开出来：`cadre show E-1` 看失败原因；常见是分支没推（422）。
- 等不到合并申请：先到平台看评审和检查是否都在 head 上，再看 `cadre status` 有没有 `! 未路由` 一行。不要靠重跑或手工补事件推进。

## 7. 批准前核对

每次 `cadre approve` 之前逐条过，任何一条不确定就不批：

- [ ] 这条申请是 serve 自动生成的：日志里出现过对应的 `! C-1 申请 git.merge，等你拍板：cadre show E-n`，试运行期间没有人手工申请过副作用。
- [ ] 仓库和 PR 链接正确，就是试验仓库的那个 PR。
- [ ] 申请带明确的基线（`main`）；没有基线的不批（D1）。
- [ ] 申请里的分支和**完整** SHA，与 C-1 最近一次验收的提交一致。
- [ ] 平台上：评审人是负责人本人；评审所指的提交就是这个 SHA；必要检查在这个 SHA 上通过；`main` 的最新提交和你预期的一致（没有被别人动过）。
- [ ] 预期的事件都到了；没有"提交未知"的评审；检查没有歧义；serve 日志和平台看到的一致。
- [ ] `cadre status` 没有 `! 未路由` 行，或每一条都已经在平台上查清、和这个 PR 无关。

都过了再批（在终端 B，不带会话令牌）：

```sh
cadre approve E-2 --note "已在平台核对 head、基线、评审、检查"
```

**预期结果。** serve 下一轮发合并，打印 `E-2 git.merge 已执行（负责人批准）`，再下一轮或之后打印 `E-2 已确认生效`；平台上 PR 已合并，合并进 `main` 的正是批准的 SHA。

**失败时怎么办。** 合并失败按[协议 §8「合并失败分层」](../design/04-protocol.md#接线m1-闭环)分了类，但先按第 8 步停下来，到平台上看 PR 是否已合并、合到了哪里，再决定。

## 8. 异常停机

出现下面任何一种就停：超时、任何 4xx、保护似乎没生效、结果不明、日志和平台对不上、出现没预料到的 `! 未路由`。

**做什么。** 顺序是先阻止写入，再查平台：

1. 终端 A 按 Ctrl-C。serve 在当前一轮结束后退出；用了 `--halt-on-effect-error` 时副作用失败会自己停下并退出（错误 `EFFECT_HALTED`）。等不及就从别的终端结束这个进程。
2. 撤掉写权限：App 挂起安装或改回阶段一权限；细粒度令牌直接撤销。之后用旧令牌发一个只读请求，确认已经失效或没有写权限。
3. 到平台上查：PR 状态、是否合并、`main` 的最新提交、规则集是否仍然生效。
4. 查清之前不批准、不重发、不重启 serve。

**预期结果。** serve 已退出，令牌已不能写，平台状态已经记录下来。

**失败时怎么办。** 发现 `main` 上有未经批准的合并：保留现场，记下提交和时间，用平台的回退功能处理，这次试运行判为失败，结论写进下一份审计。

## 9. 结束：撤销、核对、日志脱敏

**做什么。**

1. 停 serve。
2. 卸载 App（或删除 App）；细粒度令牌撤销；机器人账号移出试验仓库。
3. `unset GITHUB_TOKEN`，关掉启动 serve 的终端；确认 shell 历史里没有令牌原文。
4. 核对目标分支（D1）：试运行期间 `main` 冻结，除了这次批准的合并没有别的变化。`git log origin/main` 里只多出这一次合并，合进去的是批准的 SHA。
5. 日志脱敏：serve 日志和抓包只留方法、路径、必要参数和状态码。存档或分享前检查：

   ```sh
   grep -nE 'ghs_|ghp_|gho_|github_pat_|Authorization|Bearer' ~/gh-trial-serve.log
   ```

   应当没有输出。有就删掉对应行再存档，并把那个令牌视为泄露（已经撤销的也再确认一遍）。

**预期结果。** 令牌已失效，`main` 只多了这一次合并，日志里没有凭据。

**失败时怎么办。** `main` 上有冻结期间的其他变化：按 D1 处理，说明读 PR 和合并之间的改投风险没有被排除，结论写进下一份审计。
