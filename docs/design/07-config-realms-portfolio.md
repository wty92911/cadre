# 配置、领域与跨项目

> 机制编号见[机制注册表](../rationale/mechanisms.md)。

## 1. 分层与合并语义（ORG-2）

```
defaults      仓库内置，中性
  < profile   偏好包：默认是作者风格，可以换成你自己的
  < realm     work / personal：运行器白名单、通知渠道、数据位置
  < project   项目细则：不变量、受保护路径、检查命令、沙箱规格
  < goal      契约里的约束
```

| 类别 | 合并方式 | 理由 |
|---|---|---|
| 偏好（taste）| 下层覆盖上层 | 口味随场景变 |
| 红线、宪法条款 | 只能收紧（取并集）| 下层不能放松上层的底线 |
| 授权策略 | 叠加，forbid 优先 | Cedar 本身的语义 |
| 放权 | 下层只能在上层范围内细化 | 授权只减不增（ALN-3）|
| 数值参数 | 下层覆盖，但受上层给的上下限约束 | 例如租约时长、抽检率下限 |
| 教训 | 不合并，按 scope 检索 | 见[进化](06-evolution.md)|

收紧可以自动生效，放松要你批准。这一条在每一层都成立（ADR-009）。

## 2. 公开仓库和个人配置解耦

| 放在哪 | 放什么 |
|---|---|
| 公开仓库 `cadre` | 内核代码、中性 `defaults/`、`profiles/default/`（作者风格的去敏版本，作为默认倾向）、模板、文档 |
| 私有偏好包（例如一个私有 git 仓库）| 你自己的偏好覆盖、追加的宪法条款和策略、已去敏的跨项目教训 |
| `~/.cadre/`（本机或常驻服务器）| 各 realm 的账本、判例、教训、凭据引用、运行时配置 |

- 判例、教训和账本永远不进公开仓库。偏好包里只放可以公开的偏好陈述。
- 别人用 cadre：用默认包，或者换成自己的包。
- 挂载：`cadre profile use <git-url | path>`，可以叠多个，后挂载的覆盖先挂载的，规则同上表。

### 偏好包结构

```
profile/
  profile.toml        # 偏好：沟通、工程、风险、口味、注意力；每条标 principle 或 taste
  constitution.md     # 可选：追加的宪法条款（只能收紧）
  policies/*.cedar    # 可选：追加的授权策略
  seats.toml          # 可选：席位参数覆盖，例如审计抽检率下限
  lessons/*.md        # 可选：跨项目通用、已去敏的教训
```

示例见 [profiles/default/profile.toml](../../profiles/default/profile.toml)。

## 3. 领域 realm（ORG-1）

realm 是数据和权限的硬边界。工作用一个，个人用一个，也可以更多。

```toml
# ~/.cadre/realms/work/realm.toml
[realm]
name = "work"
location = "local"                 # local | remote:<url>

[runners]
allow = ["codex", "claude-code"]   # 只列公司允许的运行器、模型和网关

[notify]
channels = ["work-im"]             # 私有插件

[promotion]
export = "deny"                    # 本 realm 的知识默认不外流

[sandbox]
default = "worktree"
```

```toml
# ~/.cadre/realms/personal/realm.toml
[realm]
name = "personal"
location = "remote:https://cadre.home.example"   # 常驻服务器

[runners]
allow = ["claude-code", "codex", "gemini", "acp:*"]

[notify]
channels = ["ntfy"]

[promotion]
export = "ask"

[sandbox]
default = "oci"
```

隔离靠结构，不靠提示：

- 每个 realm 有独立的账本、对象存储、凭据、运行器白名单和通知渠道；
- 会话令牌绑定 realm，内核 API 在结构上就读不到别的 realm；
- 跨 realm 的唯一通道是 `knowledge.promote`。它是单向门，内容要先改写成不含具体信息的表述，再经你批准；
- 组合层跨 realm 时只看汇总数字（花费、打断次数、完成数），不看内容。

## 4. 项目绑定

- `cadre project add <path | git-url> --realm work`：绑定关系存在 realm 账本里，**不往业务仓库写任何文件**。
- 你自己的仓库，也可以选择提交一份 `.cadre/project.toml`，让细则跟着代码一起版本化。

```toml
[project]
id = "notes"
realm = "personal"
forge = "github"
default_branch = "main"

[checks]                           # 承诺的验收默认继承这些检查
build = "cargo build --workspace"
test = "cargo test --workspace"

[invariants]
protected_paths = ["tests/**", ".github/workflows/**", ".cadre/**"]
test_count_non_decreasing = true

[sandbox]
provider = "oci"
image = "rust:1-bookworm"
network = ["crates.io", "static.crates.io", "github.com"]

[shift]                            # 编译慢的项目可以放宽班次上限
operator_max_minutes = 120
```

- forge 接入走插件：GitHub 是首批；公司内部的代码平台写成私有插件，不进公开仓库。

## 5. 跨项目

### 组合

- 一个目标可以跨同一 realm 内的多个项目，例如同时改库和调用方。
- Chief 在 realm 内的多个目标之间分配预算、并发和你的注意力，处理目标之间的冲突：争同一份资源，或者改同一批文件。

### 什么能跨项目沉淀

| 能沉淀 | 不沉淀 |
|---|---|
| 过程经验：怎么验证、怎么排查 CI、怎么拆变更 | 领域事实、具体代码细节 |
| 偏好（偏好包）| 某个项目特有的约束 |
| 按任务类别记的战绩（换项目照样适用）| 项目内的判例细节 |
| 机制参数（按目标模式在基准上验证过的）| |

### 怎么判断沉淀有没有用

- 教训带标签（语言、领域、活动类型、目标模式），适用条件决定它会不会进某个交接包。
- 曝光、引用、效果的统计决定它是留下、晋升还是退役。只在原项目起作用的教训，就留在项目层。
- 晋升到 realm 层，需要在至少 2 个项目里被证明有用。
- 不同项目做的事差别很大，所以默认不晋升。宁可少沉淀，也不要把只在某个项目成立的经验推给所有项目。

## 6. 审计与清理

- `cadre lint` 检查：
  - 条目之间互相矛盾、重复；
  - 长期没被命中；
  - 超过数量上限；
  - 缺出处；
  - 下层放松了上层红线（违反 ORG-2）。
- 每月的日落审计覆盖所有层：策略、偏好、教训、机制参数（EVO-10）。
- 所有配置都版本化：`cadre profile diff` 查看变化，随时可以回滚。
