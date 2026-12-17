# GitHub 插件

`crates/cadre-plugin-github` 是协议 §8 的第一方参考实现：把 GitHub 仓库里的 PR、评审、检查、Issue 映射成中性事件进账本，把中性副作用翻译成 GitHub REST 调用。GitHub 的概念只出现在这个 crate 和这篇文档里；内核只看到中性类型（[协议 §8](../design/04-protocol.md#8-观察者与效果插件)）。

## 结论

- 一个插件进程管一个仓库。可执行文件 `cadre-plugin-github`，stdio 上跑 JSON-RPC 2.0，实现 `plugin.describe`、`watch.poll`、`effect.execute`、`effect.observe`。
- 令牌只从环境变量 `GITHUB_TOKEN` 读，由内核按 realm 发放；不进进程参数，不进日志。
- 传输是 REST，用 `curl` 子进程发请求（不引入 TLS 依赖），令牌经 stdin 交给 curl 的配置（`-K -`）。不依赖 `gh` CLI。
- 游标是一段 JSON：仓库事件 ID + ETag + Actions 运行时间戳 + 开着的 PR 的 head 提交。去重靠事件 ID，由内核负责。
- 测试全部回放录制的响应（`tests/fixtures/*.json`），不访问网络。

## 启动

```sh
GITHUB_TOKEN=… cadre-plugin-github --repo owner/name --principal <负责人账号> [--principal …] [--api https://ghe.example/api/v3] [--base main]
```

| 参数 | 说明 |
|---|---|
| `--repo` | 必填，`owner/name` |
| `--principal` | 负责人的 GitHub 账号，可重复。只用来产出 `principal.acted` 和标注正文可信度；最终判定在内核，按内核配置的账号再判一次 |
| `--api` | API 根，默认 `https://api.github.com`；GitHub Enterprise Server 填 `https://<host>/api/v3` |
| `--base` | `change.open` 的目标基线，例如 `main`。申请参数里没给 `base` 时用它；不配就取仓库的默认分支（多一次 `GET /repos/{repo}`）。这是协议 §8 里目标基线的配置来源：内核申请 `change.open` 时不传 `base`，所以经 cadre 开的 PR 都以它为基线。试运行要显式配 |

环境变量 `CADRE_GITHUB_REPLAY=<文件>` 让插件不走网络，按顺序回放录制的响应，仅供测试；同时设 `CADRE_GITHUB_REPLAY_LOG=<文件>` 会把收到的请求（方法、路径、正文，不含请求头）逐行记下，跨进程的测试用它断言插件实际发了什么。

realm 配置：写进账本旁的 `plugins.toml`，格式见[协议 §8「插件配置」](../design/04-protocol.md#插件配置)。插件进程只拿到这里发的环境变量；`id` 由配置固定，插件自报的不算。GitHub 事件的作者来自 API 认证，可以配置为可证明账号，负责人账号的事件因此可信；不配就一律不可信（协议 §8）。

```toml
[[plugins]]
id = "github"
command = "cadre-plugin-github"
args = ["--repo", "owner/name", "--principal", "my-login", "--base", "main"]
credentials = ["GITHUB_TOKEN"]
principals = ["my-login"]
attests_principal = true
```

启动 `cadre serve` 前在环境里设好 `GITHUB_TOKEN`；serve 只把它发给这个插件。

## 令牌权限

推荐 fine-grained personal access token 或 GitHub App 安装令牌，只授权目标仓库：

| 权限 | 级别 | 用途 |
|---|---|---|
| Metadata | Read | 必需，仓库事件列表 |
| Pull requests | Read and write | 读 PR 与评审；`change.open`、`git.merge`、请评审人 |
| Issues | Read and write | 读 Issue 与评论；`change.comment`、`issue.comment`、`change.label`（标签走 Issues 接口）|
| Checks | Read | 读 check run |
| Actions | Read | 读工作流运行 |
| Contents | Read and write | `git.merge` 需要写分支 |

只观察不执行时，全部给 Read 即可。classic token 的 `repo` scope 能用但权限过宽，试运行不要用；试运行优先用只装在试验仓库上的独立 GitHub App，分阶段授权，见[试运行手册](github-trial.md)。

## 事件映射

数据来源：`GET /repos/{repo}/events`（仓库事件）、`GET /repos/{repo}/commits/{sha}/check-runs`（开着的 PR 的 head 上的检查）、`GET /repos/{repo}/actions/runs?status=completed`（工作流运行）。

| GitHub | 条件 | 中性事件 | 事件 ID |
|---|---|---|---|
| `PullRequestEvent` | `opened` / `reopened` | `change.opened` | `gh-event:<事件ID>` |
| | `closed` 且已合并 | `change.merged` | 同上 |
| | `closed` 未合并 | `change.closed` | 同上 |
| | 其他（`synchronize`、`edited` 等）| `change.updated` | 同上 |
| `PullRequestReviewEvent` | | `review.submitted`，`data.verdict` 为 `approve` / `request_changes` / `comment` | 同上 |
| `PullRequestReviewCommentEvent` | `created` | `review.comment`，带 `data.path`、`data.line` | 同上 |
| `IssueCommentEvent` | `created`，在 PR 上 | `review.comment`（`data.on_change = true`，无文件行号）| 同上 |
| | `created`，在 Issue 上 | `issue.comment` | 同上 |
| `IssuesEvent` | `opened` / `reopened` | `issue.opened` | 同上 |
| | `closed` | `issue.closed` | 同上 |
| check run | `status = completed` | `check.completed`，执行者记为 `app/<应用>` | `gh-check-run:<ID>` |
| Actions 工作流运行 | 已完成 | `check.completed`，执行者记为触发人 | `gh-workflow-run:<ID>:<attempt>` |
| 负责人账号做的上述动作 | | 额外一条 `principal.acted`，`data.action` 说明动作 | `<原事件ID>:principal` |
| `PushEvent` | 仅负责人 | `principal.acted`（`action = pushed`）| `gh-event:<事件ID>:principal` |

评审和行评另带 `data.change_link`（所属 PR 的链接），只给旧格式开单做别名用（协议 §8「接线」第 1 步）。插件只在 PR 的 `html_url` 与按配置的仓库和 PR 编号拼出的标准链接完全一致时才填它，对不上就不填，免得别的仓库或伪造的链接冒充本仓库的 PR。内核那边逐字比较、不去空格，同插件多条旧开单撞上同一链接时不归属、记为未路由。

每条事件的 `external_ref` 是它自己的链接（评审、行评、运行的地址）；所属 PR 写在 `change`，格式 `owner/repo#编号`（PR 事件、评审、行评、PR 下的讨论）；提交写在 `head_sha`（PR 事件是 PR 的 head，check run 和工作流运行是被检查的提交，评审和行评是它们针对的提交）。check run 和工作流运行保留平台给的 PR 关联（审计 005 E2）：只认 `pull_requests` 里基线仓库是本仓库的条目，唯一一个就填 `change`；多个时不填 `change`，候选写进 `data.change_candidates`；来源分支写进 `data.branch`（工作流运行取 `head_branch`，check run 取 `check_suite.head_branch`，有才带）。`data.attribution` 说明归属依据：`change`（唯一关联）、`branch`（没有关联、有来源分支，由内核按 head 和分支核对）、`ambiguous`（多个候选，或既没有关联也没有分支，内核不据此返工）。

**外部时间。** 每条事件的 `occurred_at` 是平台给的时间换算成的毫秒级 Unix 时间戳：仓库事件取 `created_at`，check run 取 `completed_at`，工作流运行取 `updated_at`。时间不是合法的 RFC 3339 就不填，宁可缺也不填错。`change.open` 的执行结果也带 `change`。

`check.completed` 的 `data.conclusion` 归一成 `success` / `failure` / `cancelled` / `neutral`，原值在 `data.raw_conclusion`。其他仓库事件（star、fork 等）忽略。

**字段缺失时。** 插件不补值、不猜：

- 评审、行评没有 `commit_id`：`head_sha` 留空。内核把它当"针对哪一版未知"：approve 只发提醒、不产生合并申请，request_changes 仍会重开承诺（审计 005 E6）。批准前到平台上核对评审所指的提交。
- 事件里没有 PR 编号：不填 `change`，内核退回用 `external_ref` 比对（协议 §8「接线」第 1 步），多半对不上，记为未路由。
- 检查的 `conclusion` 缺失或不在 `success` / `cancelled` / `skipped` / `neutral` 里（例如 `timed_out`、`action_required`）：一律归成 `failure`，原值留在 `data.raw_conclusion`。
- 仓库事件没有 `id`：整条丢掉。工作流运行没有 `run_attempt` 时按第 1 次算。
- 平台时间不是合法的 RFC 3339：不填 `occurred_at`（见上文「外部时间」），内核对这条事件做不了迟到判断，同类事件内容冲突时按"先后不明"冻结合并（协议 §8「接线」第 2 步）。
- 工作流运行和 check run 没有指向本仓库的 PR 关联：不填 `change`，只带提交和（有的话）`data.branch`，由内核按 head 和分支找变更；分支也没有就标 `ambiguous`，不路由（审计 005 E2）。

**主动查询。** 事件只是线索，不是事实的唯一来源。插件每轮主动查游标里开着的 PR 的 head 上的 check run；`git.merge` 执行前先 `GET` 一次 PR；执行过的副作用由内核调 `effect.observe`，插件再查平台确认（PR 存在、评论存在、标签都在、已合并）。查询出错时内核记一条未路由（`stage = observe`），下一轮再查。

**不可信正文。** 带正文的事件在 `data.body_trusted` 标出作者是否负责人；内核落账时按自己配置的负责人账号再判一次，非负责人一律 `untrusted(plugin:github)`（AUT-4）。插件只对负责人产出 `principal.acted`，否则内核整批拒收。

## 游标

`watch.poll` 返回的游标是 JSON 字符串，内核原样保存，插件不留状态：

| 字段 | 语义 |
|---|---|
| `event_id` | 已处理到的仓库事件 ID。事件 ID 单调递增、列表新的在前；翻页直到碰到不新于它的事件 |
| `etag` | 上次事件列表第一页的 ETag。下次带 `If-None-Match`，没有新事件时得 304，不耗额度 |
| `runs_since` | 已处理到的工作流运行的 `updated_at`；首次只看第一页 |
| `heads` | 仍开着的 PR 的 head 提交（最多 30 个），每次轮询查它们的 check run；PR 关闭就移除 |

游标只为少拉数据。check run 每次轮询都会重报已完成的，重复的事件由内核按 `external:github:<事件ID>` 去重。仓库事件接口只保留最近 300 条，轮询间隔太长会漏。事件延迟通常是几十秒，但 GitHub 不保证上限，几分钟也可能，所以不能当时序保证：某一轮没看到事件不代表平台上没发生。漏掉的 PR 状态以 `effect.observe` 的主动查询为准；负责人批准前要直接到平台上看。

轮询出错（限流、404、权限不足）时返回 JSON-RPC 错误，游标不前进，下次从原处重拉。

## 副作用

| 中性副作用 | 参数 | REST 调用 | 返回的 `external_ref` | `effect.observe` 判定 |
|---|---|---|---|---|
| `change.open` | `params.branch`（源分支，填进 PR 的 `head`）、`title`，可选 `base`、`body`、`draft` | 基线没给时先取 `--base`，再取 `GET /repos/{repo}` 的 `default_branch`；然后 `POST /repos/{repo}/pulls` | PR 链接 | PR 存在 |
| `change.comment` | `target` PR，`params.body` | `POST /repos/{repo}/issues/{n}/comments` | 评论链接 `…#issuecomment-<ID>` | 评论存在 |
| `change.label` | `target` PR，`params.labels`、`params.reviewers`（至少一个）| `POST …/issues/{n}/labels`、`POST …/pulls/{n}/requested_reviewers` | `…/pull/<n>#labels=a,b` | 标签都在 |
| `git.merge` | `target` PR，`params.sha`（必填，验收时的提交），可选 `params.base`（目标基线）、`params.method`（`merge` / `squash` / `rebase`）| 先 `GET /repos/{repo}/pulls/{n}`：head 不是 `sha` 报 `head_mismatch`、基线不是 `base` 报 `base_mismatch`，都不发合并请求；一致再 `PUT /repos/{repo}/pulls/{n}/merge`，请求体带 `sha`，响应要写明 `merged: true` 才算成功。409 报 `head_mismatch`；5xx / 传输失败先再读 PR：编号、head、基线都和申请一致且 `merged: true` 才按成功返回，一致且 `merged: false` 报 `not_applied`，读不到、缺字段或不一致报 `unknown`（`data.observed` 带读到的字段）| `…/pull/<n>#merged` | 已合并；`detail` 带读到的 `change`（基线仓库#编号）、`head_sha`、`base`，内核逐项对照申请绑定值，对不上不算确认（审计 006 H3）|
| `issue.comment` | `target` Issue，`params.body` | `POST /repos/{repo}/issues/{n}/comments` | 评论链接 | 评论存在 |

**`base` 分两层。** 插件接口按协议 §8 的中性参数实现，`base` 在两种副作用里都是可选的；经内核走的路径更严：

| 副作用 | 插件接口（单独调用插件时）| 经内核（`cadre serve`）|
|---|---|---|
| `change.open` | `base` 可选，没给就用 `--base`，再没有就用仓库默认分支 | 内核不传 `base`，总是落到 `--base` 或默认分支；开单结果的 `detail.base` 记下实际基线 |
| `git.merge` | `base` 可选；给了就在合并前核对，不给就不核对基线 | `params.base` 必须非空：缺基线的申请守门时就拒绝，旧账本里的缺基线申请批准时拒绝、执行前作废（审计 005 D1）。所以经内核发到插件的合并总带基线，插件总会核对 |

不给 `base` 的 `git.merge` 只出现在绕过内核直接调插件的场景（例如插件自己的单元测试），不要依赖它。

`target` 可以是编号（`7`、`#7`）或本仓库的 PR / Issue 链接；别的仓库的链接拒收。目标种类必须和副作用类型一致（审计 002 N1）：`change.*` 和 `git.merge` 只作用于 PR，`issue.comment` 只作用于 Issue。链接写明了种类（`…/pull/n`、`…/issues/n`）就当场核对，不一致直接拒绝、不发请求；`change.comment`、`change.label`、`issue.comment` 执行前再向平台确认（`GET …/pulls/{n}` 要存在；`GET …/issues/{n}` 不能带 `pull_request`），不对就不执行。门级由内核按协议 §8 的默认表决定，插件只执行已经过门的请求。`notify.send` 不归这个插件。

## 错误

HTTP 错误翻成带类别的 JSON-RPC 错误，`data.status` 是 HTTP 状态码：

| code | 类别 | 来自 |
|---|---|---|
| -32001 | `not_found` | 404（令牌看不到的私有仓库也是 404）|
| -32002 | `forbidden` | 403，令牌缺权限 |
| -32003 | `rate_limited` | 429，或 403 且 `x-ratelimit-remaining: 0` / 带 `retry-after`；`data.reset`、`data.retry_after` 给出何时重试 |
| -32004 | `unauthorized` | 401，或没传 `GITHUB_TOKEN`（不发请求）|
| -32005 | `rejected` | 405 / 409 / 422，例如 PR 不可合并、合并带的 `sha` 不是 head。`git.merge` 的 409 改报 `head_mismatch`，内核据此重开承诺；405 / 422 不自动返工，转负责人（协议 §8「合并失败分层」）|
| -32006 | 传输失败 | curl 起不来或连不上 |
| -32602 | 参数不对 | 缺参数、`target` 不在本仓库，不发请求 |

`plugin.describe` 的 `retry_safe` 只有 `git.merge`：它执行前会重新读取 PR、核对 head 和基线，已合并的会被拒绝，重复执行不会合两次。开单、评论、打标签、请评审人重复发会留下重复结果，限流后宿主不自动重试，直接落账交值守人；`change.label` 先打标签再请评审人，后一步失败时错误写明"标签已加上"，`data.done_steps = ["labels"]`。

## 闭环演练

结论：`过闸 → 自动开 PR → 评审/检查回流 → 返工 → 重新验收 → 负责人批准 → 按验收 SHA 合并` 在离线回放里走得通，平台拒绝 head 不符的合并时不会被当成成功，承诺会自动重开、重新派工。接真实令牌前，下面「还要人工确认」的几项要有人在一个试验仓库上过一遍。

测试是 `crates/cadre-plugin-github/tests/host.rs` 的 `closed_loop_drill_open_rework_regate_approve_merge_by_sha`：真内核 + `Wiring` + 真实 `cadre-plugin-github` 进程，回放 `tests/fixtures/wired_loop.json`，不联网。每次 `wiring.round` 等于 `cadre serve` 的一轮（轮询落账并唤醒 → 申请下一步副作用 → 执行已批准的 → 观察）。夹具全是合成数据（`acme/widgets`、PR #8）；临时 git 仓库每次生成的提交不同，夹具里的提交写成 `@SHA1@`、`@SHA2@`、`@SHA3@`，测试换成真实提交后再交给插件。

### 覆盖的步骤

| 步 | 平台上发生的事（回放）| 断言 |
|---|---|---|
| 1 | 承诺在 sha1 过闸门 | 插件发 `POST /pulls`（`head` 是承诺分支，`base` 是 `--base`）；`change.open` 观察后为 observed |
| 2 | PR 已开；评审甲 approve；sha1 上检查通过 | 三条事件按变更 / head 落到承诺上；`git.merge` 进待拍板，`params.sha = sha1` |
| 3 | 评审乙 request_changes | 承诺重开为 active，发 actionable 消息；合并申请作废，再批准被拒（"已作废"）|
| 4 | 返工提交 sha2 过闸门；PR 同步到 sha2；sha2 上检查通过、评审 approve；sha1 上迟到一条失败检查 | 同 head 的检查和评审落账；旧 head 的失败检查不落账、不重开承诺；新的合并申请进待拍板，`params.sha = sha2` |
| 5 | 反例：负责人批准前，别人往分支推了 sha3（没过闸门）；事件接口有延迟，这一轮还看不到推送事件 | 申请仍绑定 sha2，批准成功 |
| 6 | 下一轮执行，插件先读 PR（head 仍是 sha2），再 `PUT /pulls/8/merge` 带 `sha = sha2`，回放 409（head 已变）| 副作用落 failed，日志报执行失败 |
| 7 | 同一轮里，合并被拒（`head_mismatch`）触发 VER-10；再跑一轮，迟到的 sha3 推送事件落账 | 承诺自动重开为 active（`reason` 写明哪条合并被拒，带 `drift_head`），发 actionable 消息，可以重新派工；迟到事件不再重开；不再发合并请求，也不按旧验收重新申请 |
| 7′ | 评审在 sha3 上 request_changes | 只发返工消息，承诺已经重开过，不再重开 |
| 8 | sha3 过闸门；sha3 上检查通过、评审 approve | 合并进待拍板，`params.sha = sha3` |
| 9 | 负责人批准；下一轮执行，回放 200；观察到已合并 | 批准当下不发请求；下一轮的合并请求带 sha3；副作用为 observed |

最后核对回放刚好用完（47 条），插件没有多发或少发请求。

### 还要人工确认

回放只按方法和路径匹配，请求体和平台的真实行为靠人工核对。按[审计 004「试运行前提」](../audits/004-m1-loop-recheck.md#试运行前提)，第一次接真实令牌必须先满足前四条，否则不试。[审计 005](../audits/005-m1-trial-readiness.md#试运行前提收紧) 又收紧了一轮（只轮询模式、独立 App、分阶段授权、逐条负向验证），可照着做的步骤见[试运行手册](github-trial.md)；两处不一致时以手册为准。

1. **全新的 realm 和账本。** 一个试验仓库、一个承诺、一个 PR、一个 `cadre serve`；不复用旧账本（旧格式的开单记录见审计 004 A2）。第一次试运行不让会话碰得到审批用的账本：本机 `cadre approve` 以操作系统用户为信任边界，会话和负责人同一个系统用户时内核分不出谁在批准（审计 004 A1，见[协议 §8 负责人拍板](../design/04-protocol.md#接线m1-闭环)）。
2. **独立的机器人账号，最小权限。** 开 PR、合并用的令牌属于单独的机器人账号，不是负责人本人；按上文「令牌权限」只授权试验仓库、设短有效期、只给开 PR 和合并所需的权限；机器人不在分支保护的绕过名单里。`--principal` 和 `plugins.toml` 的 `principals` 写负责人的真实账号，不能和机器人同一个，免得机器人的动作被当成负责人动作。
3. **平台侧分支保护，先做负向验证。** 目标分支开保护：作者（负责人）是唯一有效审批人；新提交使旧批准失效；禁止直接推送。保护要覆盖所有可能的合并目标，不只是 `main`：插件读 PR 和发合并之间的改投只能靠平台拦（审计 006 G1）。接合并权限前先在平台上证明两件事：作者没批准就合不进去；在保持最新批准、检查通过、无冲突的前提下，执行身份也没法把 PR 改投到不受保护的分支再合并。规则集怎么设、怎么验证见手册第 3、4 步。平台做不到时，撤掉令牌的合并权限，只演练开 PR 和收评审。
4. **批准前在平台上核对。** 本地 `cadre approve` 之前，在平台上看一遍仓库、PR 编号、基线、完整 head SHA、当前 head 上的评审和检查，和 `cadre show E-n` 的参数一致再批准。
5. **异常先停。** 试运行用 `cadre serve --halt-on-effect-error` 启动：不自动重试，任一副作用执行失败就停止后续写入并退出；轮询和观察出错（包括 403）只记日志、下一轮重试，不会让它退出，要值守人手动停。出现迟到事件、关联歧义、超时、任何 4xx，先停 `cadre serve`，到平台上查清现状再决定批准、拒绝还是返工；不要靠重跑碰运气。合并失败按原因分层（审计 004 B5，协议 §8「合并失败分层」）：限流和确认没合并的由内核重新申请、仍要负责人再批；结果不明的先到平台上确认是否已合并。
6. **事件延迟和漏读。** 仓库事件接口的延迟通常几十秒，但没有保证的上限；只留最近 300 条。没看到事件不等于没发生，批准前直接看平台。试运行期间一个仓库只开一个 PR，事件量远低于 300 条。
7. **旧 head 和同 SHA 的检查（审计 004 B1）。** 游标里 PR 的旧 head 不会因为新提交移除，PR 关闭时也只移除关闭那一刻的 head，更早的要等超过 30 个才被挤掉。演练里 sha1、sha2 的检查每轮都会再查一次；检查结果按 head 核对：插件给了所属 PR 的，只认那个 PR 的当前 head；只有提交级结果的（工作流运行、check run 不带 PR），内核只在未关闭未合并的变更里按 head 和来源分支找，候选不唯一或分支不符就不路由、只记作未路由，不重开也不作废。所以不会因为别的分支上同 SHA 的失败而返工，但两个 PR 共用同一 SHA 且检查不带分支时，这条检查谁也不归，要人去平台上看。另外多耗额度。PR 多、提交多时留意额度。
8. **请求体和 409。** 抓一次真实请求，确认 `POST /pulls` 的 `head` / `base` / `title` 和合并的 `merge_method` / `sha` 被平台接受；验收后再推一个提交，用旧 SHA 调 `PUT /pulls/{n}/merge`（绕过插件执行前的读取，直接验证平台这一道），确认返回 409、PR 没被合并；再走一次插件路径，确认 `effect.failed` 的 `kind` 是 `head_mismatch`（405 / 422 是 `rejected`）、承诺按 VER-10 自动重开（[协议 §8「接线」](../design/04-protocol.md#接线m1-闭环)）。同一个 head 第二次被拒时承诺停在 verified、发消息请负责人处理，确认这条消息有人看。
9. **分支先推上去。** `change.open` 只开 PR，不推分支。确认会话交班前分支已推到 GitHub，否则开 PR 会 422。
10. **日志脱敏，结束撤销。** 抓包和 `cadre serve` 日志里不留令牌（请求头、URL、报错原文都查一遍）再归档或分享；试运行结束立即撤销令牌、删掉机器人在试验仓库的权限。
