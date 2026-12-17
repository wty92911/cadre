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
| `--base` | `change.open` 的目标基线，例如 `main`。申请参数里没给 `base` 时用它；不配就取仓库的默认分支（多一次 `GET /repos/{repo}`）。这是协议 §8 里目标基线的配置来源 |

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

只观察不执行时，全部给 Read 即可。classic token 用 `repo` scope。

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

每条事件的 `external_ref` 是它自己的链接（评审、行评、运行的地址）；所属 PR 写在 `change`，格式 `owner/repo#编号`（PR 事件、评审、行评、PR 下的讨论）；提交写在 `head_sha`（PR 事件是 PR 的 head，check run 和工作流运行是被检查的提交，评审和行评是它们针对的提交）。check run 和工作流运行不填 `change`，由内核按 head 找变更。`change.open` 的执行结果也带 `change`。

`check.completed` 的 `data.conclusion` 归一成 `success` / `failure` / `cancelled` / `neutral`，原值在 `data.raw_conclusion`。其他仓库事件（star、fork 等）忽略。

**不可信正文。** 带正文的事件在 `data.body_trusted` 标出作者是否负责人；内核落账时按自己配置的负责人账号再判一次，非负责人一律 `untrusted(plugin:github)`（AUT-4）。插件只对负责人产出 `principal.acted`，否则内核整批拒收。

## 游标

`watch.poll` 返回的游标是 JSON 字符串，内核原样保存，插件不留状态：

| 字段 | 语义 |
|---|---|
| `event_id` | 已处理到的仓库事件 ID。事件 ID 单调递增、列表新的在前；翻页直到碰到不新于它的事件 |
| `etag` | 上次事件列表第一页的 ETag。下次带 `If-None-Match`，没有新事件时得 304，不耗额度 |
| `runs_since` | 已处理到的工作流运行的 `updated_at`；首次只看第一页 |
| `heads` | 仍开着的 PR 的 head 提交（最多 30 个），每次轮询查它们的 check run；PR 关闭就移除 |

游标只为少拉数据。check run 每次轮询都会重报已完成的，重复的事件由内核按 `external:github:<事件ID>` 去重。仓库事件接口只保留最近 300 条、有几十秒延迟，轮询间隔太长会漏；漏掉的 PR 状态以 `effect.observe` 为准。

轮询出错（限流、404、权限不足）时返回 JSON-RPC 错误，游标不前进，下次从原处重拉。

## 副作用

| 中性副作用 | 参数 | REST 调用 | 返回的 `external_ref` | `effect.observe` 判定 |
|---|---|---|---|---|
| `change.open` | `params.branch`（源分支，填进 PR 的 `head`）、`title`，可选 `base`、`body`、`draft` | 基线没给时先取 `--base`，再取 `GET /repos/{repo}` 的 `default_branch`；然后 `POST /repos/{repo}/pulls` | PR 链接 | PR 存在 |
| `change.comment` | `target` PR，`params.body` | `POST /repos/{repo}/issues/{n}/comments` | 评论链接 `…#issuecomment-<ID>` | 评论存在 |
| `change.label` | `target` PR，`params.labels`、`params.reviewers`（至少一个）| `POST …/issues/{n}/labels`、`POST …/pulls/{n}/requested_reviewers` | `…/pull/<n>#labels=a,b` | 标签都在 |
| `git.merge` | `target` PR，`params.sha`（必填，验收时的提交），可选 `params.method`（`merge` / `squash` / `rebase`）| `PUT /repos/{repo}/pulls/{n}/merge`，请求体带 `sha`：PR 的 head 不是它，GitHub 返回 409，插件报 `rejected` | `…/pull/<n>#merged` | 已合并 |
| `issue.comment` | `target` Issue，`params.body` | `POST /repos/{repo}/issues/{n}/comments` | 评论链接 | 评论存在 |

`target` 可以是编号（`7`、`#7`）或本仓库的 PR / Issue 链接；别的仓库的链接拒收。目标种类必须和副作用类型一致（审计 002 N1）：`change.*` 和 `git.merge` 只作用于 PR，`issue.comment` 只作用于 Issue。链接写明了种类（`…/pull/n`、`…/issues/n`）就当场核对，不一致直接拒绝、不发请求；`change.comment`、`change.label`、`issue.comment` 执行前再向平台确认（`GET …/pulls/{n}` 要存在；`GET …/issues/{n}` 不能带 `pull_request`），不对就不执行。门级由内核按协议 §8 的默认表决定，插件只执行已经过门的请求。`notify.send` 不归这个插件。

## 错误

HTTP 错误翻成带类别的 JSON-RPC 错误，`data.status` 是 HTTP 状态码：

| code | 类别 | 来自 |
|---|---|---|
| -32001 | `not_found` | 404（令牌看不到的私有仓库也是 404）|
| -32002 | `forbidden` | 403，令牌缺权限 |
| -32003 | `rate_limited` | 429，或 403 且 `x-ratelimit-remaining: 0` / 带 `retry-after`；`data.reset`、`data.retry_after` 给出何时重试 |
| -32004 | `unauthorized` | 401，或没传 `GITHUB_TOKEN`（不发请求）|
| -32005 | `rejected` | 405 / 409 / 422，例如 PR 不可合并 |
| -32006 | 传输失败 | curl 起不来或连不上 |
| -32602 | 参数不对 | 缺参数、`target` 不在本仓库，不发请求 |
