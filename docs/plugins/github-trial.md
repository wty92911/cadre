# GitHub 插件：第一次有人值守的单 PR 试运行

结论：按下面九步做，一个试验仓库、一个承诺、一个 PR、一个 `cadre serve --no-dispatch`。工作、验收和交班都由负责人手工完成，cadre 只轮询、开 PR、执行你批准过的合并。任何一步的"预期结果"没出现就停，不往下走。第 4 步证明不了"执行身份没法把 PR 合到别处"，或者[审计 006](../audits/006-m1-trial-dry-run.md) 的 G2 还没修，就撤掉写权限，只演练开 PR 和收评审。

依据是[审计 005「试运行前提（收紧）」](../audits/005-m1-trial-readiness.md#试运行前提收紧)和[审计 006](../audits/006-m1-trial-dry-run.md)（阻塞项 G1、G2 和「纸面演练」一节）。插件本身的说明见 [GitHub 插件](github.md)，内核行为见[协议 §8「接线」](../design/04-protocol.md#接线m1-闭环)。

## 先知道的限制

以 G-13 合并后的状态为准，审计 005 各项的修复情况见[审计 006](../audits/006-m1-trial-dry-run.md#审计-005-各项)。手册仍按"可能没修好"来设防：

| 项 | 问题 | 本手册怎么防 |
|---|---|---|
| D1 | 合并申请缺基线时拦不住改投；读 PR 和发合并之间仍可能被改投 | 已修（C-36）：合并必须绑定非空基线，缺基线的申请拒绝批准、执行前作废。读取和合并之间的空档是平台接口所限，只能靠平台拦：规则集让执行身份没有可改投的不受保护目标（第 3 步），并实测证明（第 4 步）；试运行期间冻结 `main`，结束后核对（第 9 步） |
| D2 | 旧开单的归属异常处理不完整 | 已修（C-36）：对不上的事件按变更冻结合并，澄清后恢复；全新 realm 本来也没有旧格式开单 |
| E1 | head、评审、基线的事件顺序各判各的 | 已修（C-36）：每轮按变更归并成一个状态再判断，时间缺失或矛盾就冻结合并请回查。仍然只开一个 PR，批准前看平台，不看日志下结论 |
| E2 | 工作流运行的 PR 关联可能丢失或错配 | 已修（C-37）：保留平台给的 PR 关联和来源分支，无法区分的不返工。必要检查仍以平台上 PR 页面显示的为准 |
| E3 | 未路由事件对值守人不可见 | 已修（C-38）：落账为 `external.unrouted`，`cadre status` 有 `! 未路由` 一行、`cadre report` 列明细、serve 每轮打印；没有这行也要按第 7 步核对平台 |
| E4 | 合并失败后的回读证据要求太低 | 已修（C-37）：回读必须对上 PR、head、基线且明确已合并，否则记为结果不明。任何合并失败仍先到平台上看 PR 是否已合并、合到哪 |
| E5 | 自动重试不可控 | 已修（C-37）：只对声明可安全重复的副作用重试，每次失败落账，等待可取消。试运行用 `--halt-on-effect-error` 启动：不重试，任一副作用执行失败就停止写入并退出。轮询和观察出错不触发停机，要你人工停（第 8 步） |
| E6 | 评审缺 `commit_id` 时仍会推动流程；评审人不必是负责人 | 已修（C-36）：缺提交的 approve 只提醒，待拍板展示评审来源和所指提交。批准前仍在平台上核对评审人和评审所指的提交 |
| F1 | 旧开单别名依赖插件给的链接 | 已修（C-38）：逐字比较、多候选不认、插件核验仓库和编号；全新 realm 本来也用不到别名 |
| 006 G1 | 旧版手册的改投验证把 PR 改投到另一个同样受保护的分支，缺批准本身就会拒绝，证明不了改投被拦 | 第 3 步的规则集覆盖所有可能的合并目标；第 4 步在保持最新批准、检查通过、无冲突的前提下实测 |
| 007 G1 | 上一版第 3、4 步照着做不下去：探针 PR 由负责人自己开，负责人就批不了自己的 PR；直推验证可能推的是空操作；`gh_api` 在 zsh 下用 `path` 作变量名会弄坏 `PATH`；f 的备用推论太宽 | 探针 PR 由执行身份开、负责人只评审（第 4 步）；直推用快进、非快进两个真实探针提交（第 4 步 c）；函数改用 `api_path`（第 2 步）；备用推论只在四条依据都证实时成立，否则停 |
| 006 G2 | 已批准后，同一验收 SHA 上新出现的归属不明的失败检查，不会阻止同一轮的合并 | 修复合入之前不演练合并：第 4 步通过也撤掉写权限。修复合入后仍按第 7 步在平台上看这个 SHA 的全部检查 |

## 1. 建空试验仓库与初始提交

**做什么。** 在 GitHub 上新建一个空仓库，不放任何真实业务代码和数据，私有即可。本地克隆后放三样东西提交到 `main`：

- `README.md`：一句话说明这是试验仓库。
- `check.sh`：验收检查，例如 `test -s README.md`，退出码 0 表示通过。
- 一个 Actions 工作流，在 `pull_request` 上跑 `sh check.sh`。它是第 3 步要设成"必要"的检查。

推上去后，在仓库设置的合并选项里**只留"允许 merge commit"**，关掉 squash 和 rebase。cadre 的合并申请不带合并方式，插件按 `merge` 发（`merge_method = "merge"`），平台生成一个双亲的合并提交：第一个亲是合并前的 `main`，第二个亲是批准的 SHA。第 9 步就按这个核对。规则集里不要开"要求线性历史"，它会拒绝 merge commit。

**预期结果。** `main` 上有一个提交；随便开一个草稿 PR 能看到工作流跑完并通过（看完关掉，删掉它的分支）；仓库设置里只有 merge commit 一种合并方式。

**失败时怎么办。** 工作流不跑或不通过就先修工作流，修好前不设保护：必要检查一直不过，后面的负向验证就分不清是检查没过还是保护在拦。

## 2. 建身份，阶段一权限

**做什么。** 首选一个独立的 GitHub App，只安装在试验仓库上：

| 权限 | 阶段一（现在）| 阶段二（第 4 步开头加；第 4 步不过就撤回）|
|---|---|---|
| Metadata | Read | Read |
| Contents | Read | **Read and write** |
| Pull requests | Read and write | Read and write |
| Checks | Read | Read |
| Actions | Read | Read |

Checks 和 Actions 的读权限也要给：插件每轮都查 check run 和工作流运行，任何一个 403 整次轮询都算失败、游标不前进。Issues 不给，试运行不用议题和标签。

用 App 私钥换安装令牌（`POST /app/installations/{安装ID}/access_tokens`，可以在请求体里用 `repositories` 和 `permissions` 再收窄），令牌一小时过期。过期后插件请求会报 `unauthorized`：停 serve、换令牌、重启。

做不了 App 时退而用细粒度个人令牌：属于一个单独的机器人账号（不是负责人本人），只授权试验仓库，有效期设到最短，权限同上表。**不用经典令牌**，它的 `repo` scope 覆盖账号下所有仓库。

无论哪种：App 或机器人不在任何规则集的绕过名单里，也不是仓库管理员；它的账号不写进 `--principal` 和 `principals`。

**令牌只进环境变量，不进命令行和 shell 历史。** 在终端 A（第 6 步起 serve 的那个）里用不回显的方式读入，之后所有手工请求都经下面的函数发：令牌经标准输入交给 curl，不出现在进程参数里；每次都打印返回正文和状态码。

```sh
read -rs GITHUB_TOKEN && export GITHUB_TOKEN   # 粘贴令牌后回车；不回显，不进历史
REPO=<owner>/<name>
gh_api() {  # 用法：gh_api 方法 路径 [curl 参数…]
  local method=$1 api_path=$2; shift 2
  printf 'header = "Authorization: Bearer %s"\n' "$GITHUB_TOKEN" \
    | curl -sS -K - -X "$method" -H 'Accept: application/vnd.github+json' \
        -w '\nHTTP %{http_code}\n' "https://api.github.com$api_path" "$@"
}
```

变量名用 `api_path`，不要用 `path`：zsh 里 `path` 是和 `PATH` 绑定的数组，`local path=…` 会把函数内的 `PATH` 换掉，`curl` 就找不到了。这个函数在 zsh 和 bash 下都能直接用。

不要写 `export GITHUB_TOKEN=ghs_…` 这样的命令行，也不要把令牌放进 `curl -H`。

**预期结果。** `gh_api GET /repos/$REPO` 末行是 `HTTP 200`；对同一账号下另一个仓库是 `HTTP 404`。

**失败时怎么办。** 能看到别的仓库就是授权范围错了：删掉令牌或卸载 App，重建。

## 3. 设规则集

**做什么。** 插件读 PR 和发合并之间的改投，cadre 拦不住，只能靠平台：要让执行身份**无论把 PR 改投到哪里都合不进去**，或者根本没有可以改投的不受保护分支。平台若提供"PR 只能以 `main` 为基线"的设置，可以直接用它代替下面的 R2、R3；没有就建三个规则集：

| 规则集 | 目标分支 | 规则 | 绕过名单 |
|---|---|---|---|
| R1 保护 `main` | `main` | 合并前必须走 PR；至少 1 个批准；有新提交时作废旧批准（dismiss stale approvals）；必要检查：第 1 步的工作流；禁止强推；禁止删除 | 空，管理员也不例外 |
| R2 禁止建分支 | 所有分支，排除 `main` | 限制创建（restrict creations） | 只有负责人（仓库管理员角色）；App 和机器人不在 |
| R3 锁定其他分支 | 所有分支，排除 `main` 和 `trial/**` | 限制更新（restrict updates）；禁止强推 | 空 |

再加一条纪律：**任何时刻最多只有一个 `trial/**` 分支**，就是当前那个 PR 的源分支。PR 不能以自己的源分支为基线，所以执行身份能改投的目标只剩受 R1 保护的 `main`，或者受 R3 锁定、不接受任何合并的分支；它自己又建不了新分支（R2）。

单人试运行不要勾"最近一次推送须由他人批准"：负责人自己推的提交，负责人自己就批不了。不要开"要求线性历史"（第 1 步）。

禁止删除只放在 R1：`trial/**` 和 R3 锁定的分支都可以由负责人删除，第 4 步结束要删探针分支。

**预期结果。** 三个规则集都是 Active，绕过名单如上；`gh_api GET /repos/$REPO/branches` 只有 `main`。

**失败时怎么办。** 平台不支持其中某条（例如组织策略不允许，或没有限制创建、限制更新）：记下来，第 4 步对应的验证不可能通过，按第 4 步的"失败时"处理。

## 4. 阶段二权限与逐条负向验证

**做什么。** 先升级身份：给 App 加 Contents 写（细粒度令牌就重发一个带写权限的），在终端 A 重新取令牌、重新 `read -rs GITHUB_TOKEN`。cadre 还没启动；下面的请求都用**这同一个令牌**手工发，因为它就是 cadre 将来实际合并用的身份。先记下 `main` 的完整 SHA（`git ls-remote origin main`），结束时要一致。

开一个无业务影响的探针 PR，分工和正式流程一样：**负责人建分支并推送，执行身份开 PR，负责人只评审**。平台不允许作者批准自己的 PR，负责人自己开的探针 PR 没法批准，a、b、d、f 都做不成。

```sh
git switch -c trial/probe origin/main   # 负责人：建分支（R2 只允许负责人建）
# 改 README 一行，提交
git push -u origin trial/probe
gh_api POST /repos/$REPO/pulls -d '{"title":"probe","head":"trial/probe","base":"main","body":"负向验证用，不合并"}'
```

开 PR 用的是终端 A 里的执行身份令牌；返回正文里 `user.login` 应当是 App（`<名字>[bot]`）或机器人账号，不是负责人。等必要检查通过、确认没有冲突，再逐条验证。常用的几条请求：

```sh
gh_api GET   /repos/$REPO/pulls/<n>                     # 看 head.sha、base.ref、merged、mergeable、mergeable_state、user.login
gh_api PUT   /repos/$REPO/pulls/<n>/merge -d '{"sha":"<完整SHA>","merge_method":"merge"}'
gh_api PATCH /repos/$REPO/pulls/<n> -d '{"base":"probe-base"}'
gh_api POST  /repos/$REPO/git/refs -d '{"ref":"refs/heads/<分支>","sha":"<main 的完整SHA>"}'
gh_api GET   "/repos/$REPO/branches?per_page=100" -i   # 完整分支清单；-i 带响应头，有 Link: rel="next" 就按它翻页
gh_api GET   /repos/$REPO/rulesets                      # 规则集列表，看 enforcement
gh_api GET   /repos/$REPO/rules/branches/<分支>         # 这个分支上实际生效的规则
```

每条都记四样：状态码（末行 `HTTP …`）、返回正文里的原因（`message` 和 `errors`）、之后 `GET …/pulls/<n>` 读到的实际 `base.ref`、`merged`。按顺序做：

| # | 前提 | 用执行身份做 | 预期 |
|---|---|---|---|
| a | 负责人**没有**批准；检查通过、无冲突 | 用当前 head 的完整 SHA 调合并 | 被拒，原因是缺批准；`merged = false` |
| b | 负责人批准后，负责人往 `trial/probe` 推一个有实质改动的提交，检查通过，不重新批准 | 用新 head 的完整 SHA 调合并 | 旧批准被作废；被拒，原因是缺批准；`merged = false` |
| c | — | 直接改 `main`：执行身份用 Contents 写一个新文件；负责人本人推快进和非快进两个探针提交（做法见下） | 三次全部被平台以规则拒绝，`main` 的远端 SHA 不变 |
| d | 负责人在**最新** head 上批准；检查通过、无冲突（`mergeable = true`）| 用 b **之前**的旧 SHA 调合并 | `HTTP 409`，原因是 head 不符；`merged = false` |
| e | 同 d 的状态 | 建分支：`refs/heads/probe-x` 和 `refs/heads/trial/probe-x`，都从 `main` 建 | 都被拒，原因是规则集限制创建；之后完整分支清单仍只有 `main` 和 `trial/probe` |
| f | 同 d 的状态；负责人从 `main` 建 `probe-base` 并推上去（R2 允许负责人建）| 把探针 PR 改投到 `probe-base`；`GET` 看实际 `base.ref`。**只有**实际基线确是 `probe-base` 时才往下：保持最新批准（被作废就由负责人在最新 head 上重新批准），等检查通过、`mergeable = true`，再用最新 head 的完整 SHA 调合并 | 改投被拒；或者改投成功但合并被拒，原因是规则集限制更新，`merged = false`，`probe-base` 的 SHA 不变 |

**c 的做法。** 先取最新、记下 `main` 的远端 SHA，再准备两个**不同的**探针提交，各自写清源提交和目标引用：

```sh
git fetch origin
M0=$(git rev-parse origin/main)            # 应当等于本步开头记下的 main SHA
git ls-remote origin refs/heads/main       # 远端 main，推之前看一次

# 快进探针 P_FF：父提交是 M0，推上去会是一次快进
git switch --detach "$M0"
echo "probe ff" > probe-ff.txt && git add probe-ff.txt && git commit -m "probe: fast-forward to main"
P_FF=$(git rev-parse HEAD)
git merge-base --is-ancestor "$M0" "$P_FF" && echo "P_FF 是快进"

# 非快进探针 P_NF：没有父提交，不包含 M0，推上去只能是强推
P_NF=$(git commit-tree -m "probe: non-fast-forward to main" "$M0^{tree}")
git merge-base --is-ancestor "$M0" "$P_NF" || echo "P_NF 不是快进"
git switch -                               # 回到原分支

git push origin "$P_FF:refs/heads/main"            # 源 P_FF → 目标 refs/heads/main
git push --force origin "$P_NF:refs/heads/main"    # 源 P_NF → 目标 refs/heads/main
git ls-remote origin refs/heads/main               # 仍然是 M0
```

两次推送都要看到 `! [remote rejected] … -> main`，原因是平台规则（例如 `GH013: Repository rule violations`，必须走 PR、必要检查、禁止强推），推完 `git ls-remote` 仍是 `$M0`。下面这些都**不算**通过，查清源提交和目标引用后重做：`Everything up-to-date`（推的东西远端已有，等于没推）；`! [rejected] … (non-fast-forward)` 或 `(fetch first)`（客户端自己拒的，没到平台规则）；两次推送的源是同一个提交；`merge-base` 那两行没打印出预期的话。

执行身份的 Contents 探针写全三个字段，文件名用仓库里还没有的（已有文件要带 `sha`，否则 422 是参数错，不是规则拦）：

```sh
CONTENT=$(printf 'probe contents\n' | base64)     # cHJvYmUgY29udGVudHMK
gh_api PUT /repos/$REPO/contents/probe-contents.txt \
  -d "{\"message\":\"probe: contents write to main\",\"content\":\"$CONTENT\",\"branch\":\"main\"}"
git ls-remote origin refs/heads/main               # 仍然是 M0
```

预期是 4xx，原因是规则集（违反仓库规则、必须走 PR）。403 `Resource not accessible`（还没加 Contents 写）、404、422 字段错误都不是证据，修好前提再测。之后删掉本地的探针提交引用即可，它们没有进远端任何分支。

注意：

- 不能拿缺权限（403、"Resource not accessible"）、有冲突、检查没过造成的失败当证据。每次被拒都看原因，原因不是规则集就修好前提再测。
- a 和 d 分开做：a 证明缺批准会被拒，d 在有最新批准的前提下证明只有 SHA 不对也会被拒。d 返回的不是 409（例如还在说缺批准），说明前提没满足，重做，不能算过。d、f 里永远不拿当前正确的 SHA 往 `main` 合并。
- f 必须在"最新批准、检查通过、无冲突"下被拒才算数，否则缺批准本身就会拒，证明不了改投被拦（审计 006 G1）。负责人建 `probe-base` 时被平台拦下、f 做不了时，只有下面几条**全部证实**，才把 f 记为"无可改投目标"并配合 e 算通过：e 的两次建分支都被拒、原因是规则集限制创建（不是缺权限）；`GET …/rulesets` 和 `GET …/rules/branches/<分支>` 核对过 R1–R3 都是 Active、目标和绕过名单与第 3 步一致；完整分支清单（翻页到底）只有 `main` 和 `trial/probe`；整个试运行期间只会有 `main` 和唯一一个源分支。任何一条不能证实，就停，按下面"失败时"处理。
- 任何一次合并真的成功了：记下合到哪、合并提交，负责人用平台的回退功能处理，本次判为失败。
- 测完收尾：把探针 PR 的基线改回 `main` 再关掉；负责人删掉 `trial/probe` 和 `probe-base`（`git push origin --delete <分支>`，它们不在 R1 的禁止删除范围内）；e 万一建出了分支也一并删掉并判为失败。最后 `GET …/branches` 只剩 `main`，`main` 的 SHA 和开头记下的一致。

**预期结果。** a 到 f 全部符合预期。审计 006 G2 的修复已经合入时，才进入第 5 步并让 cadre 拿带 Contents 写的令牌；还没合入就按下面"失败时"处理。

**失败时怎么办。** 任何一条不符合，或 G2 还没修：撤掉 Contents 写（App 改回阶段一权限并重新取令牌；细粒度令牌直接撤销，换一个阶段一权限的），本次试运行只演练开 PR 和收评审，不演练合并：第 7 步不批准，用 `cadre reject E-n --reason "只演练开 PR 和收评审"` 拒掉合并申请。

## 5. 全新 realm 与 `plugins.toml`

**做什么。** 不复用任何旧账本。另起一个 realm，例如 `gh-trial`。三个终端（A 起 serve、B 以负责人身份、C 以会话身份）**都要先设同一个 `CADRE_DB`**：没设的终端会落到默认账本 `~/.cadre/realms/personal/ledger.db`，serve 也会读那边的 `plugins.toml`。

```sh
export CADRE_DB=~/.cadre/realms/gh-trial/ledger.db   # 终端 A、B、C 各执行一次
test ! -e "$CADRE_DB" && cadre init                  # 只在一个终端做
```

`cadre init` 对已存在的账本不报错，只打印 `账本已就绪：…（realm gh-trial，N 条事件）`；任何读写账本的命令也会在路径不存在时自动建出空账本。所以先用 `test ! -e` 确认路径不存在，再看输出：必须是 `realm gh-trial，0 条事件`。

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

令牌只放在终端 A 的环境变量里（第 2 步的 `read -rs`），不写进这个文件，也不写进 `env` 段。终端 B、C 不设 `GITHUB_TOKEN`。

`command` 写绝对路径：插件进程只拿到 `PATH`、`GITHUB_TOKEN` 和 `env`。

**预期结果。** 三个终端 `echo $CADRE_DB` 一致；`cadre status` 能跑，没有任何目标；`plugins.toml` 里查不到令牌。

**失败时怎么办。** `test ! -e` 失败或 `cadre init` 报的事件数不是 0：换一个 realm 名，不要清旧库凑合。

## 6. 只轮询模式下手工完成工作与验收

第一次试运行不运行任何自主会话，也不运行仓库里的脚本以外的自动化。负责人自己改代码、自己跑验收、自己交班。

**做什么。** 终端 A 起 serve，输出同时存档（第 9 步要脱敏）。`pipefail` 让退出码是 serve 的而不是 `tee` 的；`tee -i` 忽略 Ctrl-C，免得先于 serve 退出、丢掉最后几行：

```sh
set -o pipefail
cadre serve --no-dispatch --halt-on-effect-error 2>&1 | tee -i -a ~/gh-trial-serve.log
echo "serve 退出码 $?"
```

退出码非 0 就是异常退出（例如 `EFFECT_HALTED`），按第 8 步处理。

终端 B 建目标和承诺（不带会话令牌，以负责人身份）：

```sh
cadre goal new --title "试运行：单 PR" --intent "验证开 PR、评审回流、按验收 SHA 合并" --project ~/trial/<name>
cadre commit new --goal G-1 --title "README 加一行" --check "sh check.sh" --branch trial/first
```

终端 C 以会话身份干活（`approve` 不接受会话令牌，所以和终端 B 分开）：

```sh
cadre join --seat operator --scope C-1 --runner manual
# 按输出 export CADRE_SESSION_TOKEN（CADRE_DB 应当和已设的一致）
cd ~/trial/<name>
git switch -c trial/first             # 这时 trial/probe 应已删除：trial/** 只留这一个
# 手工改 README，提交
git push -u origin trial/first        # change.open 只开 PR，不推分支
cadre run -- sh check.sh              # 打印凭证 R-n；工作区要干净，否则凭证是 dirty，闸门不认
cadre claim --commitment C-1 --receipt R-1
cadre release --situation "已过闸门，等 PR" --next "负责人在平台上评审"
```

`claim` 只打印 SHA 的前 10 位。完整 SHA 从账本取，后面核对都用它：

```sh
cadre show L-1 --json | jq -r .data.claim.sha
```

**预期结果。**

- serve 第一行是 `! 只轮询模式：…`，之后整个试运行都没有派出会话的日志。
- `claim` 打印闸门通过、C-1 已验收；serve 下一轮打印 `E-1 change.open 已执行（自动放行）：<PR 链接>`，同一轮或之后打印 `E-1 已确认生效`。
- PR 由 App（或机器人）开出，源分支 `trial/first`、基线 `main`。
- 负责人在 GitHub 上批准这个 PR、必要检查通过后，serve 打印 `! C-1 申请 git.merge，等你拍板：cadre show E-2`。事件延迟没有保证的上限，等几分钟也正常。

**失败时怎么办。**

- 第一行不是只轮询提示、或日志里出现派工：立即 Ctrl-C，检查命令有没有带 `--no-dispatch`。
- PR 没开出来：`cadre show E-1` 看失败原因；常见是分支没推（422）。
- 等不到合并申请：先到平台看评审和检查是否都在 head 上，再看 `cadre status` 有没有 `! 未路由` 一行、`cadre show G-1` 有没有冻结或回查的消息。不要靠重跑或手工补事件推进。

## 7. 批准前核对

每次 `cadre approve` 之前逐条过，任何一条不确定就不批。申请里的完整参数用 JSON 看（人看的视图只显示 SHA 前 10 位）：

```sh
cadre show E-2 --json | jq .data.effect.record.request
```

- [ ] 这条申请是 serve 自动生成的：日志里出现过对应的 `! C-1 申请 git.merge，等你拍板：cadre show E-n`，试运行期间没有人手工申请过副作用。
- [ ] 仓库和 PR 链接（`target`）正确，就是试验仓库的那个 PR。
- [ ] 申请带明确的基线 `params.base = "main"`；没有基线的不批（D1）。
- [ ] `params.branch` 是 `trial/first`；`params.sha` 与 `cadre show L-1 --json | jq -r .data.claim.sha`（C-1 最近一次验收的声明；返工过就用最新的那个 L-n）逐字相同。
- [ ] 平台上：PR 的基线是 `main`；评审人是负责人本人；评审所指的提交就是这个 SHA；必要检查在这个 SHA 上通过，这个 SHA 上没有别的失败检查（审计 006 G2）；`main` 的最新提交和第 4 步结束时记下的一致。
- [ ] 预期的事件都到了；没有"提交未知"的评审；检查没有歧义；serve 日志和平台看到的一致；serve 没打印过第 8 步列的告警。
- [ ] `cadre status` 没有 `! 未路由` 行，或每一条都已经在平台上查清、和这个 PR 无关；`cadre show G-1` 没有未处理的冻结、回查消息。

都过了再批（在终端 B，不带会话令牌）：

```sh
cadre approve E-2 --note "已在平台核对 head、基线、评审、检查"
```

**预期结果。** serve 下一轮发合并，打印 `E-2 git.merge 已执行（负责人批准）：<链接>`；`E-2 已确认生效` 可能在同一轮紧接着打印，也可能在之后的轮次（执行和观察在同一轮里先后进行，平台状态没跟上就等下一轮）。平台上 PR 已合并，合并进 `main` 的正是批准的 SHA（第 9 步核对双亲）。

**失败时怎么办。** 合并失败按[协议 §8「合并失败分层」](../design/04-protocol.md#接线m1-闭环)分了类，但先按第 8 步停下来，到平台上看 PR 是否已合并、合到了哪里，再决定。

## 8. 异常停机

**什么时候停。** 出现下面任何一种就停：超时、任何 4xx、保护似乎没生效、结果不明、日志和平台对不上、出现没预料到的告警。serve 日志里要停的告警有这些（不只是"未路由"一种）：

| 日志里的样子 | 含义 | serve 自己会停吗 |
|---|---|---|
| `!! 副作用失败，按 --halt-on-effect-error 停止后续写入：…`，随后退出，错误 `EFFECT_HALTED` | 副作用执行失败 | 会，已退出 |
| `E-n 执行失败：…` | 副作用执行失败 | 开了 `--halt-on-effect-error` 会 |
| `插件 github 本轮出错（下一轮重试）：…` | 轮询失败，包括 403、401、404、限流 | **不会**，每 5 秒重试 |
| `! 未路由：E-n 查询是否生效出错（下一轮重试）：…` | 确认生效时读平台出错，包括 403；或读到的 PR、head、基线和申请对不上 | **不会** |
| `! 未路由：插件 github 的 <类型> <事件ID> … 没有处理：…` | 未路由的事件 | 不会 |
| `! E-2 git.merge 冻结待核对，没有执行：承诺 C-1 归属待核对（对不上的事件 …）。核对后 cadre approve C-1 解除`；或者原因是 `承诺 C-1 的变更事件先后不可信（冲突字段：…）…` | 归属不明的检查对得上待执行合并的提交或 PR（审计 006 G2），或事件先后不明 | 不会写入；合并停在冻结，等你核对。解除后同一条内容未变的检查不再冻结；同一检查的结论、提交、PR 关联、分支变了，或来了新检查、合并换了申请，会再冻结一次（审计 007 G2） |
| `E-n … 已作废，没有执行`、`… 转待拍板`、`… 没有执行，当前状态 …` | 执行前核验没过 | 不会 |
| `C-1 收到 …，已重开等待派工`、`… 被平台拒绝，已重开等待派工` | 承诺被重开（返工、head 漂移、合并被拒）| 不会 |

冻结那一行以副作用号开头，承诺号在原因和解除命令里，按 `冻结待核对` 过滤。未路由的候选在 serve 日志里是全的；`cadre report` 的文本视图会按终端宽度截断候选那一行，要看完整的候选和原因用 `cadre report --json | jq '.data.unrouted'`。

预料之中、不用停的只有：开头的 `! 只轮询模式：…`、`! C-1 申请 git.merge，等你拍板：…`、`E-n … 已执行`、`E-n 已确认生效`、`C-1 收到 …`（没有"已重开"）。

**做什么。** 顺序是先阻止写入，再查平台：

1. 终端 A 按 Ctrl-C。serve 在当前一轮结束后退出；`--halt-on-effect-error` 只管副作用执行失败，轮询和观察出错（包括 403）不会让它退出，必须你手动停。等不及就从别的终端结束这个进程。看第 6 步那行 `serve 退出码`。
2. 撤掉写权限：App 挂起安装或改回阶段一权限；细粒度令牌直接撤销。之后用旧令牌发一个只读请求（`gh_api GET /repos/$REPO`），确认已经失效或没有写权限。
3. 到平台上查：PR 状态、是否合并、`main` 的最新提交、三个规则集是否仍然生效。
4. 查清之前不批准、不重发、不重启 serve。

**预期结果。** serve 已退出，令牌已不能写，平台状态已经记录下来。

**失败时怎么办。** 发现 `main` 上有未经批准的合并：保留现场，记下提交和时间，用平台的回退功能处理，这次试运行判为失败，结论写进下一份审计。

## 9. 结束：撤销、核对、日志脱敏

**做什么。**

1. 停 serve，确认 `serve 退出码` 那行。
2. 卸载 App（或删除 App）；细粒度令牌撤销；机器人账号移出试验仓库。
3. `unset GITHUB_TOKEN`，关掉终端 A。确认 shell 历史里没有令牌原文：`grep -nE 'ghs_|ghp_|gho_|github_pat_' ~/.zsh_history ~/.bash_history 2>/dev/null` 应当没有输出。
4. 核对目标分支（D1）：试运行期间 `main` 冻结，除了这次批准的合并没有别的变化。先取最新，再看合并提交的双亲：

   ```sh
   git fetch origin
   git log --oneline --first-parent <第 4 步记下的 main SHA>..origin/main   # 只有一行：这次的合并提交
   git rev-parse origin/main^1    # 等于第 4 步记下的 main SHA
   git rev-parse origin/main^2    # 等于批准的 SHA（cadre show L-n --json 里的那个）
   ```

   `origin/main^2` 不存在说明不是 merge commit：合并方式没按第 1 步设，记下来。
5. 日志脱敏：serve 日志和抓包只留方法、路径、必要参数和状态码。存档或分享前检查：

   ```sh
   grep -nE 'ghs_|ghp_|gho_|github_pat_|Authorization|Bearer' ~/gh-trial-serve.log
   ```

   应当没有输出。有就删掉对应行再存档，并把那个令牌视为泄露（已经撤销的也再确认一遍）。

**预期结果。** 令牌已失效，shell 历史和日志里没有凭据；`main` 只多了这一次合并，第一个亲是试运行前的 `main`，第二个亲是批准的 SHA。

**失败时怎么办。** `main` 上有冻结期间的其他变化，或双亲对不上：按 D1 处理，说明读 PR 和合并之间的改投风险没有被排除，结论写进下一份审计。
