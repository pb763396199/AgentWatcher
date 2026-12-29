// 命令定义层：只放 clap 结构，不依赖其他模块，测试用 #[path] 直接引入。
// 顶层按「副作用等级」分组，而不是按功能多少：
//   session  只读查询
//   handoff  写临时目录（导出交接文件）
//   suggest  调外部模型、产生用量（计费类别，宿主可单独收紧授权）
//   imagegen 调外部模型生图、产生用量（与 suggest 同级计费类别）
//   gemini   经本机 Chrome CDP 驱动网页端 Gemini，零拷贝传源码与落盘、消耗网页端独立额度
//   flow     经本机 Chrome CDP 驱动 Google Flow 创意工作室，零拷贝生成图片/视频并落盘、消耗 Flow 点数池
//   skill    写宿主技能目录（技能分发）
// 同一动词在不同组里保持同一语义。

use clap::{Parser, Subcommand};

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum OutputFormat {
    Json,
    Human,
}

#[derive(Debug, Parser)]
#[command(
    name = "agentwatcher-cli",
    about = "AgentWatcher 的会话查询命令行，给 AI 助手和终端使用",
    version
)]
pub struct Cli {
    /// 输出格式：json 只输出一个信封文档，human 输出人读的表格
    #[arg(long, global = true, default_value = "json")]
    pub format: OutputFormat,

    /// 工作流服务数据目录（默认用户应用目录；用于隔离项目服务与测试）
    #[arg(long, global = true)]
    pub workflow_home: Option<String>,

    #[command(subcommand)]
    pub command: Commands,
}

#[derive(Debug, Subcommand)]
pub enum Commands {
    /// 查询或管理本机任务服务；status 不会启动服务
    Service {
        #[command(subcommand)]
        action: ServiceAction,
    },
    /// 经受控服务管理路线、节点、执行与交付
    Workflow {
        #[command(subcommand)]
        action: WorkflowAction,
    },
    /// 查询被监控的会话
    Session {
        #[command(subcommand)]
        action: SessionAction,
    },
    /// 导出接续用的源会话上下文
    Handoff {
        #[command(subcommand)]
        action: HandoffAction,
    },
    /// 管理 AgentWatcher 用法技能在各 AI 宿主的安装
    Skill {
        #[command(subcommand)]
        action: SkillAction,
    },
    /// 把 agentwatcher-cli 自身复制进 PATH 可达目录，技能文档的裸命令即可稳定调用
    InstallCli {
        /// 安装到指定目录（默认按候选链自动选择）
        #[arg(long = "dir")]
        dir: Option<String>,
    },
    /// 为某个会话生成一条 AI 建议回复（按会话所属 agent 路由生成器）
    Suggest {
        #[command(subcommand)]
        action: SuggestAction,
    },
    /// 经 Codex 原生通道生成图片（所有 agent 通用；会真实调用模型、产生用量）
    Imagegen {
        #[command(subcommand)]
        action: ImagegenAction,
    },
    /// 经本机已登录 Chrome 驱动 Gemini 网页端（零双倍 Token 传文件与落盘；所有 agent 通用）
    Gemini {
        #[command(subcommand)]
        action: GeminiAction,
    },
    /// 经本机已登录 Chrome 驱动 Google Flow 创意工作室（Nano Banana 3 生图 / Omni & Veo 生视频，零拷贝落盘）
    Flow {
        #[command(subcommand)]
        action: FlowAction,
    },
}

#[derive(Debug, Clone, clap::Args)]
pub struct ChromeTargetArgs {
    /// 显式指定 Chrome DevTools WebSocket 端点（覆盖自动发现与环境变量）
    #[arg(long = "ws-endpoint")]
    pub ws_endpoint: Option<String>,
    /// 显式指定本机 Chrome 调试地址（如 http://127.0.0.1:9222）
    #[arg(long = "browser-url")]
    pub browser_url: Option<String>,
    /// 显式指定 Chrome User Data 目录（用于读取 DevToolsActivePort）
    #[arg(long = "user-data-dir")]
    pub user_data_dir: Option<String>,
    /// 自动发现时的 Chrome 渠道：stable（默认）/ beta / dev / canary
    #[arg(long = "channel")]
    pub channel: Option<String>,
}

#[derive(Debug, Subcommand)]
pub enum GeminiAction {
    /// 建立并常驻复用本机 Chrome CDP 连接（只需在 Chrome 点一次「允许」，后续所有 agent 无感免弹窗调用）
    Connect {
        /// 等待 Chrome 授权与就绪的超时秒数（默认 60）
        #[arg(long = "timeout")]
        timeout: Option<u64>,
        #[command(flatten)]
        chrome: ChromeTargetArgs,
    },
    /// 断开并关闭常驻 Chrome CDP 复用桥接进程
    Disconnect,
    #[command(hide = true)]
    /// Internal persistent Chrome CDP bridge daemon entry; not part of the public agent contract
    Bridge {
        #[arg(long = "ready-file")]
        ready_file: Option<String>,
        #[arg(long = "timeout")]
        timeout: Option<u64>,
        #[command(flatten)]
        chrome: ChromeTargetArgs,
    },
    /// 只读检查本机 Chrome 远程调试连通性、登录状态与已打开的 Gemini 标签页（不消耗额度）
    Status {
        #[command(flatten)]
        chrome: ChromeTargetArgs,
    },
    /// 查看网页端 Gemini 本地调用账本：按模型/模式计数、估算吞吐与替主控省下的本地 Token（只读，不消耗额度）
    Usage {
        /// 统计最近多少天（默认 7；传 0 查看全历史）
        #[arg(long = "days", default_value_t = 7)]
        days: u64,
    },
    /// 纯本地打包目录为 Gemini 可上传的代码分卷包并做凭据泄露预检（不连网、不消耗额度）
    Pack {
        /// 要打包的本地项目或源码目录
        #[arg(long = "dir")]
        dir: String,
        /// 打包产物输出目录（不给则落到系统临时目录 AgentWatcher/web-gemini/bundles/）
        #[arg(long = "out-dir")]
        out_dir: Option<String>,
        /// 单卷体积上限（MB，默认 4）
        #[arg(long = "max-mb")]
        max_mb: Option<usize>,
        /// 允许包含命中凭据扫描规则的文件（默认拦截防误传密钥）
        #[arg(long = "allow-secrets", default_value_t = false)]
        allow_secrets: bool,
    },
    /// 向 Chrome 网页端 Gemini 发任务并零拷贝落盘完整 Markdown 回复（会消耗网页端独立额度）
    Ask {
        /// 提示词正文；也可改用 --prompt-file（传 - 从 stdin 读取）
        prompt: Option<String>,
        /// 从文件读取提示词（传 - 表示从 stdin 读取，适合超长提示词）
        #[arg(long = "prompt-file")]
        prompt_file: Option<String>,
        /// 附带上传的本地文件（可重复，总附件上限 10 个，经 CDP 直传零调用方 Token）
        #[arg(long = "file")]
        file: Vec<String>,
        /// 自动打包并直传指定目录的源码（复用 git ls-files 过滤并做凭据预检）
        #[arg(long = "dir")]
        dir: Option<String>,
        /// 网页端模型：carbon（默认，代码与复杂工作）/ neon / helium / auto
        #[arg(long = "model", default_value = "carbon")]
        model: String,
        /// 思考等级（carbon / neon 可用）：low / medium / high
        #[arg(long = "think")]
        think: Option<String>,
        /// 网页端工具模式：chat（默认）/ canvas / deep-research
        #[arg(long = "mode", default_value = "chat")]
        mode: String,
        /// 开启临时对话（不写入 Gemini 侧边栏历史）
        #[arg(long = "temporary", default_value_t = false)]
        temporary: bool,
        /// 续聊既有对话：传完整 URL 或对话 ID（自动复用已打开的对应标签页）
        #[arg(long = "conversation")]
        conversation: Option<String>,
        /// 完整 Markdown 回复的落盘路径（默认落系统临时目录 AgentWatcher/web-gemini/）
        #[arg(long = "out")]
        out: Option<String>,
        /// 在 JSON 信封 data.content 中内联完整正文（默认关闭以保持零双倍 Token）
        #[arg(long = "stdout-content", default_value_t = false)]
        stdout_content: bool,
        /// 总超时秒数（默认 chat/canvas 180 秒，deep-research 600 秒）
        #[arg(long = "timeout")]
        timeout: Option<u64>,
        /// 静默假死看门狗秒数（默认 90 秒无任何新增输出自动停止并返回 stream_stalled）
        #[arg(long = "stall-timeout")]
        stall_timeout: Option<u64>,
        /// 任务结束后保留新创建的 Chrome 标签页（默认自动关闭后台临时标签页）
        #[arg(long = "keep-tab", default_value_t = false)]
        keep_tab: bool,
        /// 放行命中凭据预检的文件（默认拦截，慎用）
        #[arg(long = "allow-secrets", default_value_t = false)]
        allow_secrets: bool,
        #[command(flatten)]
        chrome: ChromeTargetArgs,
    },
}

#[derive(Debug, Subcommand)]
pub enum ServiceAction {
    /// 读取服务健康状态，不启动服务
    Status,
    /// 启动或复用本机任务服务
    Start,
    /// 请求服务停止调度
    Stop,
    #[command(hide = true)]
    /// Internal service process entry; not part of the public agent contract
    Run,
}

#[derive(Debug, Subcommand)]
pub enum WorkflowAction {
    /// 仅调用已挂载启用插件描述文件声明的命令
    Plugin {
        #[arg(long)]
        name: String,
        #[arg(long)]
        command: String,
        #[arg(long)]
        file: String,
    },
    /// 在服务停止后恢复数据库；保留旧库并暂停恢复的项目
    Restore {
        #[arg(long)]
        file: String,
        #[arg(long)]
        confirm: bool,
    },
    #[command(hide = true)]
    /// Internal runner entry; not part of the public agent contract
    Worker {
        #[arg(long)]
        operation: String,
    },
    /// 提交一个固定命令的 JSON 请求；- 从 stdin 读取
    Apply {
        #[arg(long)]
        file: String,
    },
    /// 查询正式状态与通知，可按项目过滤
    Snapshot {
        #[arg(long)]
        project: Option<String>,
    },
    /// 从事件游标读取增量；--wait-ms 可等待新事件，适合 AI 长轮询
    Watch {
        #[arg(long)]
        project: Option<String>,
        #[arg(long, default_value_t = 0)]
        after: u64,
        #[arg(long, default_value_t = 100)]
        limit: usize,
        #[arg(long, default_value_t = 0)]
        wait_ms: u64,
    },
    /// 返回当前按紧急程度排序的下一步动作，不改变状态
    Next {
        #[arg(long)]
        project: Option<String>,
    },
    /// 打印 agent 的服务使用指南，不启动服务
    Guide,
}

#[derive(Debug, Subcommand)]
pub enum ImagegenAction {
    /// 生成一张图片并落到指定路径；生图模型由 Codex 云端自动选择，不随本命令版本绑定
    Generate {
        /// 图片提示词（建议按 imagegen skill 的结构化写法给全要素）
        prompt: String,
        /// 产物落盘路径；不给则落到 %TEMP%\AgentWatcher\imagegen\image-<id>.png
        #[arg(long = "out")]
        out: Option<String>,
        /// 生图超时秒数（默认 240）
        #[arg(long = "timeout")]
        timeout: Option<u64>,
    },
}

#[derive(Debug, Subcommand)]
pub enum SuggestAction {
    /// 生成建议并输出结构化结果；会真实调用该 agent 的模型
    Generate {
        /// 会话 ID，支持 codex:<uuid>、codex://threads/<uuid>、zcode:<id>、workbuddy:<id>、opencode:<id>
        id: String,
        /// 带着上一条建议要求避开，用于「换一个」
        #[arg(long = "avoid")]
        avoid: Option<String>,
        /// 覆盖生成模型（如 gpt-6.1-sol）；不给则沿用本机 Codex 配置
        #[arg(long = "model")]
        model: Option<String>,
        /// 覆盖推理档：minimal / low / medium / high；不给则沿用本机配置
        #[arg(long = "effort")]
        effort: Option<String>,
        /// 引擎超时秒数（默认 45）；high 档本地通常要更久，按需调大
        #[arg(long = "timeout")]
        timeout: Option<u64>,
        /// 生成引擎：auto（默认，先试 sample 再回落 exec）/ sample / exec
        #[arg(long = "engine")]
        engine: Option<String>,
        /// 引擎归属：session（默认，跟随会话所属 agent）/ codex（跨引擎，用 Codex 生成）
        #[arg(long = "via")]
        via: Option<String>,
        /// 源会话转写路径；跨引擎且后端无法按 id 自行定位时手动指定
        #[arg(long = "session-path")]
        session_path: Option<String>,
    },
    /// 只组装上下文与提示词，不调用模型、不写盘，用于核对 v5 prompt
    Prompt {
        /// 会话 ID，支持 codex:<uuid>、codex://threads/<uuid>、zcode:<id>、workbuddy:<id>、opencode:<id>
        id: String,
    },
}

#[derive(Debug, Subcommand)]
pub enum FlowAction {
    /// 建立或复用共享常驻 Chrome CDP 连接（与 gemini connect 共用同一桥接，全机仅需点一次 Chrome「允许」）
    Connect {
        /// 等待 Chrome 授权与就绪的超时秒数（默认 60）
        #[arg(long = "timeout")]
        timeout: Option<u64>,
        #[command(flatten)]
        chrome: ChromeTargetArgs,
    },
    /// 断开并关闭共享常驻 Chrome CDP 桥接进程
    Disconnect,
    /// 只读检查 Chrome 连通性、Google Flow 登录态、账号索引与剩余点数（不消耗点数）
    Status {
        /// 指定 Google 多账号索引（如 1 对应 flow.google.com/u/1/；不给则自动检测已开标签页或读环境变量）
        #[arg(long = "account")]
        account: Option<u32>,
        #[command(flatten)]
        chrome: ChromeTargetArgs,
    },
    /// 查看 Google Flow 官方点数池快照与本地生成账本（只读，不消耗点数）
    Usage {
        /// 统计最近多少天（默认 7；传 0 查看全历史）
        #[arg(long = "days", default_value_t = 7)]
        days: u64,
    },
    /// 经 Google Flow `/image` 生成图片并零拷贝下载到磁盘（支持 Nano Banana 3、最多 14 张参考图、1K/2K/4K）
    Image {
        /// 提示词正文；也可改用 --prompt-file（传 - 从 stdin 读取）
        prompt: Option<String>,
        /// 从文件读取提示词（传 - 表示从 stdin 读取）
        #[arg(long = "prompt-file")]
        prompt_file: Option<String>,
        /// 参考图（可重复，最多 14 张，经 CDP 零拷贝直传）
        #[arg(long = "ref")]
        ref_files: Vec<String>,
        /// 生图模型：nano-banana-3（默认）/ nano-banana-2.1 / nano-banana-2-lite
        #[arg(long = "model", default_value = "nano-banana-3")]
        model: String,
        /// 宽高比：16:9（默认）/ 9:16 / 1:1 / 3:2 / 4:3 / 5:4 / 2:3 / 3:4 / 4:5 / 21:9 / 4:1 / 8:1 / 1:4 / 1:8
        #[arg(long = "aspect", default_value = "16:9")]
        aspect: String,
        /// 分辨率：1k / 2k（默认）/ 4k（下载时高清重塑）
        #[arg(long = "resolution", default_value = "2k")]
        resolution: String,
        /// 思考等级（可选）：low / medium / high
        #[arg(long = "think")]
        think: Option<String>,
        /// 输出张数（1-4，默认 1，节省点数与时间）
        #[arg(long = "count", default_value_t = 1)]
        count: u8,
        /// 复用既有 Flow 项目 URL 或项目 UUID（不给则新建项目）
        #[arg(long = "project")]
        project: Option<String>,
        /// 指定 Google 多账号索引（如 1 或 2；默认复用已开 Flow 标签页或 AGENTWATCHER_FLOW_ACCOUNT）
        #[arg(long = "account")]
        account: Option<u32>,
        /// 产物落盘路径或目录（多张时自动追加 -1/-2 后缀；缺省落到 %TEMP%/AgentWatcher/web-flow/outputs/）
        #[arg(long = "out")]
        out: Option<String>,
        /// 预估消耗超过此点数时自动中止提交，防止误烧点数
        #[arg(long = "max-credits")]
        max_credits: Option<u32>,
        /// 只预检参数、打开模式并读取预估点数，不真正点击生成（消耗 0 点数）
        #[arg(long = "dry-run", default_value_t = false)]
        dry_run: bool,
        /// 生成总超时秒数（默认 180）
        #[arg(long = "timeout")]
        timeout: Option<u64>,
        /// 结束后保留新建的后台标签页，方便浏览器内继续编辑
        #[arg(long = "keep-tab", default_value_t = false)]
        keep_tab: bool,
        #[command(flatten)]
        chrome: ChromeTargetArgs,
    },
    /// 经 Google Flow `/video` 或 `/animate`（带首尾帧时）生成视频并零拷贝下载 MP4 到磁盘
    Video {
        /// 提示词正文；也可改用 --prompt-file（传 - 从 stdin 读取）
        prompt: Option<String>,
        /// 从文件读取提示词（传 - 表示从 stdin 读取）
        #[arg(long = "prompt-file")]
        prompt_file: Option<String>,
        /// 首帧图片路径（设置后自动切到 `/animate` 首尾帧模式）
        #[arg(long = "first-frame")]
        first_frame: Option<String>,
        /// 尾帧图片路径（设置后自动切到 `/animate` 首尾帧模式）
        #[arg(long = "last-frame")]
        last_frame: Option<String>,
        /// 参考素材（可重复，用于 `/video` Ingredients 模式，不可与首尾帧同用）
        #[arg(long = "ref")]
        ref_files: Vec<String>,
        /// 视频模型：omni（默认 Omni 1.2 Flash）/ veo-lite（Veo 3.1 - Lite）/ veo-lite-low
        #[arg(long = "model", default_value = "omni")]
        model: String,
        /// 宽高比：16:9（默认）/ 9:16
        #[arg(long = "aspect", default_value = "16:9")]
        aspect: String,
        /// 分辨率：360p / 720p（默认）/ 1080p / 4k
        #[arg(long = "resolution", default_value = "720p")]
        resolution: String,
        /// 输出条数（1-4，默认 1，避免 Flow 默认 x2 双倍扣点数）
        #[arg(long = "count", default_value_t = 1)]
        count: u8,
        /// 复用既有 Flow 项目 URL 或项目 UUID（不给则新建项目）
        #[arg(long = "project")]
        project: Option<String>,
        /// 指定 Google 多账号索引（如 1 或 2；默认复用已开 Flow 标签页或 AGENTWATCHER_FLOW_ACCOUNT）
        #[arg(long = "account")]
        account: Option<u32>,
        /// 产物落盘路径或目录（缺省落到 %TEMP%/AgentWatcher/web-flow/outputs/）
        #[arg(long = "out")]
        out: Option<String>,
        /// 预估消耗超过此点数时自动中止提交，防止误烧点数
        #[arg(long = "max-credits")]
        max_credits: Option<u32>,
        /// 只预检参数、打开模式并读取预估点数，不真正点击生成（消耗 0 点数）
        #[arg(long = "dry-run", default_value_t = false)]
        dry_run: bool,
        /// 生成总超时秒数（默认 420）
        #[arg(long = "timeout")]
        timeout: Option<u64>,
        /// 结束后保留新建的后台标签页，方便浏览器内继续编辑
        #[arg(long = "keep-tab", default_value_t = false)]
        keep_tab: bool,
        #[command(flatten)]
        chrome: ChromeTargetArgs,
    },
}

#[derive(Debug, Subcommand)]
pub enum SessionAction {
    /// 列出会话元数据：状态、标题、工作区、provider、时间
    List {
        /// 只看这些 provider：copilot、copilot-cli、claude、codex、opencode、zcode、workbuddy、antigravity，可重复给
        #[arg(long = "provider")]
        provider: Vec<String>,
        /// 只看这个状态：waiting、running、idle
        #[arg(long = "status")]
        status: Option<String>,
        /// 只看这个工作区路径（整串相等，忽略大小写）
        #[arg(long = "workspace")]
        workspace: Option<String>,
        /// 最多返回多少个会话，默认 80；--active-days 0 时最高 20000
        #[arg(long = "limit")]
        limit: Option<usize>,
        /// 活跃窗口天数，非 0 值夹在 1 到 30，默认 7；0 表示不限时间（全历史）
        #[arg(long = "active-days")]
        active_days: Option<u64>,
        /// 连归档会话一起列出：Codex archived_sessions 目录、OpenCode/ZCode time_archived、JSONL 归档标记、WorkBuddy deleted_at 软删
        #[arg(long = "include-archived", default_value_t = false)]
        include_archived: bool,
        /// 排除 WorkBuddy playground 会话（默认纳入）
        #[arg(long = "exclude-playground", default_value_t = false)]
        exclude_playground: bool,
        /// 绕过全历史扫描缓存：不读不写缓存，直接真实扫描
        #[arg(long = "no-cache", default_value_t = false)]
        no_cache: bool,
    },
    /// 查看单个会话的详情，默认只到悬浮预览级，--content 才带正文内容
    Show {
        /// 会话 ID，形如 opencode:abc123，来自 session list
        id: String,
        /// 请求正文内容：OpenCode/Zcode 给导出文件路径，其余给原始会话文件路径
        #[arg(long = "content", default_value_t = false)]
        content: bool,
    },
    /// 查看单个会话的用量明细：token、轮次、工具调用、模型
    Usage {
        /// 会话 ID，形如 opencode:abc123
        id: String,
    },
}

#[derive(Debug, Subcommand)]
pub enum HandoffAction {
    /// 把源会话上下文导出成 Markdown，落盘位置与 GUI 接续面板一致
    Export {
        /// 会话 ID，形如 zcode:abc123
        id: String,
    },
}

#[derive(Debug, Subcommand)]
pub enum SkillAction {
    /// 把 AgentWatcher 用法技能装进 AI 宿主技能目录，重复执行覆盖升级
    Install {
        /// 只装进这个目录（默认探测全部已安装宿主）
        #[arg(long = "dir")]
        dir: Option<String>,
    },
    /// 查看各宿主技能目录的安装状态
    List {
        /// 只看这个目录
        #[arg(long = "dir")]
        dir: Option<String>,
    },
    /// 自检安装状态：逐宿主给出下一步动作与汇总，供 agent 判断要不要重装
    Status {
        /// 只看这个目录
        #[arg(long = "dir")]
        dir: Option<String>,
    },
    /// 打印内嵌的用法技能正文，可用于自行写盘或与已装副本比对
    Print,
    /// 从宿主技能目录移除 AgentWatcher 用法技能
    Remove {
        /// 只从这个目录移除
        #[arg(long = "dir")]
        dir: Option<String>,
    },
}
