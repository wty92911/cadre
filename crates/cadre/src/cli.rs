//! 命令行参数定义（clap derive）。

use std::path::PathBuf;

use cadre_types::{Confidence, GoalMode, Risk, Seat};
use clap::{Args, Parser, Subcommand, ValueEnum};

#[derive(Parser, Debug)]
#[command(
    name = "cadre",
    version,
    about = "Cadre：agent 组织内核的命令行（CLI、serve 调度器、MCP 服务）"
)]
pub struct Cli {
    /// 账本路径（SQLite 文件）。默认 ~/.cadre/realms/personal/ledger.db
    #[arg(long, global = true, env = "CADRE_DB", value_name = "路径")]
    pub db: Option<PathBuf>,

    /// 输出 JSON envelope：{"ok","data","next","notices"} 或 {"ok":false,"error":{"code","message","fix"}}
    #[arg(long, global = true)]
    pub json: bool,

    /// 写入的幂等键：重试同一次写入时复用，内核不会重复写
    #[arg(long, global = true, env = "CADRE_IDEMPOTENCY_KEY", value_name = "KEY")]
    pub idempotency_key: Option<String>,

    #[command(subcommand)]
    pub cmd: Cmd,
}

#[derive(Subcommand, Debug)]
pub enum Cmd {
    /// 建库
    Init,
    /// 协议版本、当前令牌对应的会话与范围、命令清单
    Describe,
    /// 目标（Principal）
    Goal {
        #[command(subcommand)]
        action: GoalCmd,
    },
    /// 目标、承诺、租约、运行中的会话（默认隐藏已关闭的目标）
    Status(StatusArgs),
    /// 承诺
    Commit {
        #[command(subcommand)]
        action: CommitCmd,
    },
    /// 开会话并取得租约，打印令牌（给任意 ADE 里的 agent 用）
    Join(JoinArgs),
    /// 当前会话的交接包
    Brief(BriefArgs),
    /// 写检查点并续租
    Checkpoint(CheckpointFlags),
    /// 执行命令并记录凭证：cadre run -- <命令…>
    Run {
        /// 要执行的命令。只有一个参数时按 shell 命令原样执行
        #[arg(
            required = true,
            num_args = 1..,
            trailing_var_arg = true,
            allow_hyphen_values = true,
            value_name = "命令"
        )]
        cmd: Vec<String>,
    },
    /// 外部证据凭证：执行只读查询并记录数据源、时间窗、结果哈希和片段
    Evidence(EvidenceArgs),
    /// 提交完成声明并过闸门（不通过时退出码 2）
    Claim(ClaimArgs),
    /// 记录授权内的决定
    Decide(DecideArgs),
    /// 给目标或承诺发消息
    Message(MessageArgs),
    /// 结束班次：写最后一个检查点、释放租约
    Release(CheckpointFlags),
    /// 查看任意对象（G-/C-/S-/K-/R-/L-/M-/D-）
    Show(ShowArgs),
    /// 负责人简报：进展、花费、待拍板（同一账本同一时间窗输出不变）
    Report(ReportArgs),
    /// 手动 tick：收回过期租约、检测打转
    Tick,
    /// 校验账本哈希链
    Verify,
    /// 调度循环：给可派工的承诺开班次
    Serve(ServeArgs),
    /// 负责人批准一个待拍板的副作用（例如 git.merge），批准后由 serve 执行；
    /// 给承诺（C-n）用时解除它的归属待核对，冻结的合并恢复
    Approve(ResolveArgs),
    /// 负责人拒绝一个待拍板的副作用，不执行
    Reject(RejectArgs),
    /// stdio MCP 服务（令牌来自环境变量 CADRE_SESSION_TOKEN）
    Mcp,
}

#[derive(Args, Debug)]
pub struct ReportArgs {
    /// 时间窗起点：7d、24h、30m（相对终点），或 UTC 时间 2026-12-10[T08:00:00Z]
    #[arg(long, default_value = "7d")]
    pub since: String,
    /// 时间窗终点（UTC 时间，不含）；缺省为现在
    #[arg(long)]
    pub until: Option<String>,
    /// 输出自包含单文件 HTML（不给路径则写到账本旁 views/report.html；给 - 输出到 stdout）
    #[arg(long, num_args = 0..=1, default_missing_value = "", value_name = "文件")]
    pub html: Option<PathBuf>,
    /// 生成单文件 HTML 并用默认浏览器打开
    #[arg(long)]
    pub open: bool,
}

#[derive(Args, Debug)]
pub struct StatusArgs {
    /// 连已关闭的目标一起显示
    #[arg(long)]
    pub all: bool,
    /// 只看绑定到指定仓库路径的目标（例如 --project .）
    #[arg(long, value_name = "仓库路径")]
    pub project: Option<PathBuf>,
    /// 输出自包含单文件 HTML（不给路径则写到账本旁 views/status.html；给 - 输出到 stdout）
    #[arg(long, num_args = 0..=1, default_missing_value = "", value_name = "文件")]
    pub html: Option<PathBuf>,
    /// 生成单文件 HTML 并用默认浏览器打开
    #[arg(long)]
    pub open: bool,
}

#[derive(Args, Debug)]
pub struct GoalListArgs {
    /// 连已关闭的目标一起显示
    #[arg(long)]
    pub all: bool,
}

#[derive(Subcommand, Debug)]
pub enum GoalCmd {
    /// 新建目标
    New(GoalNewArgs),
    /// 列出目标与承诺（默认隐藏已关闭的目标）
    List(GoalListArgs),
    /// 关闭目标（Principal）；有会话持有租约或有未完结承诺时默认拒绝
    Close(GoalCloseArgs),
}

#[derive(Args, Debug)]
pub struct GoalCloseArgs {
    #[arg(value_name = "G-n")]
    pub goal: String,
    /// 关闭原因，作为一条 fyi 消息记在目标上
    #[arg(long)]
    pub reason: Option<String>,
    /// 明知有会话持有租约或有未完结承诺，仍然关闭
    #[arg(long)]
    pub force: bool,
}

#[derive(Subcommand, Debug)]
pub enum CommitCmd {
    /// 新建承诺：有令牌时以会话身份，否则以 Principal
    New(CommitNewArgs),
}

#[derive(Args, Debug)]
pub struct GoalNewArgs {
    #[arg(long)]
    pub title: String,
    /// 意图原文（交接包里逐字引用）
    #[arg(long)]
    pub intent: String,
    /// 契约全文（markdown 文件）；缺省用标题加意图
    #[arg(long, value_name = "文件")]
    pub charter_file: Option<PathBuf>,
    #[arg(long, value_enum, default_value_t = ModeArg::Deliver)]
    pub mode: ModeArg,
    /// 项目的 git 仓库根目录，承诺的班次在它的 worktree 里跑
    #[arg(long, value_name = "仓库路径")]
    pub project: Option<PathBuf>,
}

#[derive(Args, Debug)]
pub struct CommitNewArgs {
    #[arg(long, value_name = "G-n")]
    pub goal: String,
    #[arg(long)]
    pub title: String,
    /// 验收检查：在提交上跑、退出码要为 0 的命令（可重复）
    #[arg(long, value_name = "命令")]
    pub check: Vec<String>,
    /// 需要判断的验收标准（可重复）
    #[arg(long)]
    pub criterion: Vec<String>,
    #[arg(long, value_enum)]
    pub risk: Option<RiskArg>,
    /// 追溯到契约条款，例如 charter#终态-2（可重复）
    #[arg(long)]
    pub traces: Vec<String>,
    /// 工作分支，缺省为 cadre/<目标>/<承诺>
    #[arg(long)]
    pub branch: Option<String>,
}

#[derive(Args, Debug)]
pub struct JoinArgs {
    #[arg(long, value_enum)]
    pub seat: SeatArg,
    /// 目标或承诺 ID
    #[arg(long, value_name = "ID")]
    pub scope: String,
    #[arg(long, default_value = "manual")]
    pub runner: String,
    #[arg(long, default_value = "unknown")]
    pub model: String,
}

#[derive(Args, Debug)]
pub struct BriefArgs {
    /// 估算 token 上限
    #[arg(long, default_value_t = 8000)]
    pub budget: usize,
    /// 把编进交接包的待处理消息标为已消费
    #[arg(long)]
    pub consume: bool,
}

#[derive(Args, Debug)]
pub struct CheckpointFlags {
    /// 现状
    #[arg(long)]
    pub situation: Option<String>,
    /// 下一步：接手的人能直接照做的具体动作
    #[arg(long)]
    pub next: Option<String>,
    #[arg(long)]
    pub background: Vec<String>,
    /// 已确认的事实（可重复）
    #[arg(long)]
    pub known: Vec<String>,
    /// 已排除的路线（可重复）
    #[arg(long)]
    pub ruled_out: Vec<String>,
    /// 风险（可重复）
    #[arg(long)]
    pub risk: Vec<String>,
    /// 未解决的问题（可重复）
    #[arg(long)]
    pub question: Vec<String>,
    /// 产物：branch@sha 或 blob 哈希（可重复）
    #[arg(long)]
    pub artifact: Vec<String>,
    #[arg(long, value_enum)]
    pub confidence: Option<ConfidenceArg>,
    /// 引用的凭证或检查点 ID（可重复）
    #[arg(long)]
    pub cite: Vec<String>,
    /// 从 JSON 读取全部字段：文件路径，或 - 表示标准输入
    #[arg(long, value_name = "文件|-")]
    pub from_json: Option<String>,
}

#[derive(Args, Debug)]
pub struct EvidenceArgs {
    /// 数据源标识，例如 prod-metrics、issue-tracker
    #[arg(long)]
    pub source: String,
    /// 查询覆盖的时间窗，例如 2026-12-01..2026-12-17；不给表示执行时刻的快照
    #[arg(long)]
    pub window: Option<String>,
    /// 只读查询命令。只有一个参数时按 shell 命令原样执行
    #[arg(
        required = true,
        num_args = 1..,
        trailing_var_arg = true,
        allow_hyphen_values = true,
        value_name = "命令"
    )]
    pub cmd: Vec<String>,
}

#[derive(Args, Debug)]
pub struct ClaimArgs {
    #[arg(long, value_name = "C-n")]
    pub commitment: String,
    /// 声明对应的提交，缺省为当前目录的 HEAD
    #[arg(long)]
    pub sha: Option<String>,
    /// 引用的凭证 ID（可重复，或逗号分隔）
    #[arg(long, value_name = "R-n", value_delimiter = ',')]
    pub receipt: Vec<String>,
    /// 反证检查的基线 sha：验收里有 [fails_on_base] 的检查时必填
    #[arg(long)]
    pub base: Option<String>,
    #[arg(long)]
    pub notes: Option<String>,
}

#[derive(Args, Debug)]
pub struct DecideArgs {
    #[arg(long)]
    pub question: String,
    #[arg(long)]
    pub choice: String,
    #[arg(long)]
    pub rationale: String,
    /// 选错的代价
    #[arg(long)]
    pub cost: String,
    /// 单向门：不可逆的决定
    #[arg(long)]
    pub one_way: bool,
}

#[derive(Args, Debug)]
pub struct MessageArgs {
    /// 目标或承诺 ID
    pub scope: String,
    /// 正文
    pub body: String,
    /// 只是告知，不要求对方处理
    #[arg(long)]
    pub fyi: bool,
    /// 正文来自不可信来源（网页、Issue 等），填来源；接收方会把它当数据
    #[arg(long, value_name = "来源")]
    pub untrusted: Option<String>,
}

#[derive(Args, Debug)]
pub struct ShowArgs {
    pub id: String,
    /// 列出该流的事件
    #[arg(long)]
    pub events: bool,
    /// 列出该范围的全部检查点
    #[arg(long)]
    pub checkpoints: bool,
}

#[derive(Args, Debug)]
pub struct ServeArgs {
    #[arg(long, default_value = "claude-code")]
    pub runner: String,
    #[arg(long)]
    pub model: Option<String>,
    #[arg(long, default_value_t = 2)]
    pub max_concurrency: usize,
    /// 班次时长上限（分钟）
    #[arg(long, default_value_t = 45)]
    pub shift_minutes: u64,
    /// worktree 与会话日志目录，缺省为账本旁的 work/
    #[arg(long, value_name = "目录")]
    pub work_root: Option<PathBuf>,
    /// 只跑一轮就退出
    #[arg(long)]
    pub once: bool,
    /// 插件配置文件；默认账本旁的 plugins.toml，不存在就不启插件
    #[arg(long, value_name = "文件")]
    pub plugins: Option<PathBuf>,
    /// 只轮询模式：只跑插件（轮询、开变更请求、执行已批准的副作用、观察），不派任何会话、不启动运行器
    #[arg(long)]
    pub no_dispatch: bool,
    /// 任一副作用执行失败就停止后续写入并退出（关闭自动重试），供有人值守的试运行使用
    #[arg(long)]
    pub halt_on_effect_error: bool,
}

#[derive(Args, Debug)]
pub struct ResolveArgs {
    #[arg(value_name = "E-n|C-n")]
    pub effect: String,
    /// 备注
    #[arg(long)]
    pub note: Option<String>,
}

#[derive(Args, Debug)]
pub struct RejectArgs {
    #[arg(value_name = "E-n")]
    pub effect: String,
    /// 拒绝理由
    #[arg(long)]
    pub reason: Option<String>,
}

#[derive(ValueEnum, Debug, Clone, Copy)]
pub enum ModeArg {
    Deliver,
    Improve,
    Explore,
    Maintain,
}

impl From<ModeArg> for GoalMode {
    fn from(m: ModeArg) -> Self {
        match m {
            ModeArg::Deliver => GoalMode::Deliver,
            ModeArg::Improve => GoalMode::Improve,
            ModeArg::Explore => GoalMode::Explore,
            ModeArg::Maintain => GoalMode::Maintain,
        }
    }
}

#[derive(ValueEnum, Debug, Clone, Copy)]
pub enum RiskArg {
    Low,
    Medium,
    High,
}

impl From<RiskArg> for Risk {
    fn from(r: RiskArg) -> Self {
        match r {
            RiskArg::Low => Risk::Low,
            RiskArg::Medium => Risk::Medium,
            RiskArg::High => Risk::High,
        }
    }
}

#[derive(ValueEnum, Debug, Clone, Copy)]
pub enum ConfidenceArg {
    Low,
    Medium,
    High,
}

impl From<ConfidenceArg> for Confidence {
    fn from(c: ConfidenceArg) -> Self {
        match c {
            ConfidenceArg::Low => Confidence::Low,
            ConfidenceArg::Medium => Confidence::Medium,
            ConfidenceArg::High => Confidence::High,
        }
    }
}

#[derive(ValueEnum, Debug, Clone, Copy)]
pub enum SeatArg {
    Steward,
    Operator,
    Auditor,
    Challenger,
    Curator,
    Chief,
}

impl From<SeatArg> for Seat {
    fn from(s: SeatArg) -> Self {
        match s {
            SeatArg::Steward => Seat::Steward,
            SeatArg::Operator => Seat::Operator,
            SeatArg::Auditor => Seat::Auditor,
            SeatArg::Challenger => Seat::Challenger,
            SeatArg::Curator => Seat::Curator,
            SeatArg::Chief => Seat::Chief,
        }
    }
}
