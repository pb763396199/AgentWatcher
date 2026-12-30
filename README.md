# AgentWatcher

AgentWatcher 是一个 Windows 桌面悬浮小工具，目标是像输入法候选窗一样常驻在屏幕任意位置，监控以下来源在所有 workspace 的会话状态，并把 waiting / running / idle 会话以可跳转的卡片展示出来：
- VS Code Copilot 会话
- Copilot CLI 会话
- VS Code Claude Code 会话
- Codex 桌面会话
- OpenCode 会话
- ZCode 会话
- WorkBuddy 桌面会话
- Antigravity 桌面会话
- 会话用量展示（实验）：卡片紧凑用量行与悬浮预览「用量」区块，token/轮次/工具/模型/时长随扫描源能力而定，缺项显示 —。

当前发布版本：v0.1.14。仓库使用 Tauri 2 作为桌面应用壳，前端入口 [ui/index.html](ui/index.html) 是唯一 UI 源文件。AgentWatcher 主仓库保持零插件可启动、构建和测试，外部插件通过独立 `*.awplugin` 描述文件发现和启用。

**平台支持**：Windows 与 macOS 双平台。GUI 悬浮窗在 macOS 上以未签名侧载构建运行（`npm run dev` 开发、`npx tauri build` 产出 `AgentWatcher.app`；性能诊断面板的进程采样在 macOS 暂为空列表）；`agentwatcher-cli`（AI/终端用的 headless 查询入口）在 macOS 用 `cargo build --manifest-path src-tauri/Cargo.toml --no-default-features --bin agentwatcher-cli` 构建，session 列表/详情/用量/接续导出/技能分发等只读能力与 Windows 同口径（数据源按平台解析：VS Code 走 `~/Library/Application Support/Code`，`.codex` / `.claude` / `.local/share/opencode` 等家目录布局两平台一致）。Mac 上的 ChatGPT 桌面版（内嵌 Codex）与 Codex CLI 共享 `~/.codex/skills/`，`agentwatcher-cli skill install` 一次装好。

## 当前 UI 入口

- Tauri 前端入口：[ui/index.html](ui/index.html)
- 设计说明：[DESIGN.md](DESIGN.md)
- 开发清单：[TODO.md](TODO.md)

## 已验证的界面能力

- Windows 悬浮应用窗口外观，贴近 VS Code 视觉语言。
- 四角 resize，窗口可任意方向缩放；Tauri 运行态通过 window API 接管。
- 左侧 AW 折叠面板贴着主窗口左侧同步移动。
- session 卡片按“每排数量”自适应填满卡片区域。
- 超量 session 使用优先级滚动队列展示。
- workspace 过滤、状态过滤、中英切换、明暗主题切换。
- 同名 workspace 会按 full path 分组和区分，避免不同目录显示为同一个 workspace。
- 永远置顶可在设置面板中实时开关，并持久化偏好。
- 设置面板支持横版 / 竖版布局切换，并持久化布局偏好。
- Session Preview 通过卡片右下角展开按钮悬停触发，显示最近用户输入和 AI 正文摘要。
- Tauri 运行态使用无标题栏、无任务栏的悬浮 preview webview，避免预览被 Watcher 主窗口裁剪。
- Session Preview 支持独立滚动、四角 resize 和尺寸持久化；预览正文只通过运行时事件传递，不写入 localStorage。
- Handoff Panel 会同步主窗口 language/theme/layout/always-on-top 设置。
- 右键 session 卡片可发起 handoff，并按目标路由到 Copilot、Copilot CLI 或 Claude。
- VS Code 连接组件会通过 ack 文件回报 handoff 成功或失败，`launch_handoff` 等待确认时不阻塞主 UI。
- 运行态页面移除了 VS Code 背景 mock 和 Windows taskbar mock，只保留透明悬浮工具 UI。
- 支持主窗口整页缩放（Ctrl + / - / 0、Ctrl+滚轮），并持久化缩放比例（25%~500%）。
- 新增 AgentTask / Todo 面板入口，任务流与会话卡片联动；任务状态变化可驱动会话归档策略。
- 新增 performance-panel，支持 AgentWatcher、VS Code、Codex 进程采样、CPU 历史、列宽记忆和快照复制。
- 接入 Codex 桌面会话扫描，支持与 Copilot / Claude 一起纳入 Watcher 和任务链路。
- 接入 OpenCode 和 Copilot CLI 独立会话来源，provider 筛选、状态卡片和数量配额彼此独立。
- 接入 ZCode 会话来源（本机 `~/.zcode/cli/db/db.sqlite`）：状态卡片、悬浮预览、接续上下文导出可用；点击跳转暂不实现（ZCode 官方无会话级深链，桌面发行版不含 TUI 运行时，点击返回明确提示）。
- 接入 WorkBuddy 桌面会话来源（本机 `~/.workbuddy`：`workbuddy.db` 元数据 + `projects` 正文 JSONL）：状态卡片、悬浮预览、用量（token/上下文占用/credits）可用；点击经 `workbuddy://chat/<会话id>` 深链跳回 WorkBuddy 对应会话。playground 会话默认纳入，可在设置里关闭。
- 接入 Antigravity（Google 智能体开发平台）会话来源（本机 `~/.gemini/antigravity`：`conversation_summaries.db` 清单 + `conversations/<会话id>.db` 正文，protobuf payload 裸解析）：状态卡片、悬浮预览、用量（轮次/工具调用/token 桶）可用；官方无会话级深链，点击返回明确提示，接续导出与打包可用。
- 扫描上限按 provider 分别计算，避免高数量来源挤掉其他 provider。
- 支持工作区路径黑名单，默认过滤 `%TEMP%` 下的临时测试会话。

## 技术方向

使用 Tauri 2 实现轻量桌面壳，前端由 [ui/index.html](ui/index.html) 提供。宿主统一聚合 Copilot、Copilot CLI、Claude Code、Codex、OpenCode、ZCode、WorkBuddy 和 Antigravity 会话；VS Code 内会话通过 Bridge 精确跳转，ZCode 会话支持扫描、预览与接续上下文导出（跳转暂不实现），WorkBuddy 会话经其注册的 `workbuddy://` 协议跳转，外部插件通过描述文件贡献工作流和设置动作。

## 功能特性

- **实时监控**：自动扫描 Copilot、Copilot CLI、Claude Code、Codex、OpenCode、ZCode、WorkBuddy 和 Antigravity 的 workspace sessions
- **状态分类**：按 waiting（待回复）、running（运行中）、idle（闲置）分类显示
- **一键跳转**：点击卡片直接打开对应的 VS Code session
- **悬浮预览**：悬停卡片右下角展开按钮显示最近用户输入和 AI 正文摘要，预览窗口可 resize 并记忆尺寸
- **Handoff**：右键 session 卡片可携带上下文接续到 Copilot、Copilot CLI 或 Claude，新会话由目标 provider 负责承接
- **会话打包跨电脑交接**：右键卡片把整个会话打成单个 zip 交接包（manifest 逐文件 SHA256 + 定位块 HANDOFF + 全量原始内容；工作区为 git 仓库时附 repo/分支/HEAD/未提交/未推送锚点），落系统临时目录并把文件本身写入剪贴板，Ctrl+V 直接粘贴发送；打包与接续导出会顺手清理 7 天前的临时产物
- **Codex 会话接入**：接入 Codex 桌面会话，支持与 Copilot、Claude 一起显示状态与跳转
- **OpenCode 会话接入**：读取本机 OpenCode 数据库，支持状态、预览、打开和 handoff
- **ZCode 会话接入**：读取本机 ZCode 会话库，支持状态、预览和作为接续来源导出上下文（跳转暂不实现）
- **WorkBuddy 会话接入**：读取本机 WorkBuddy 桌面端数据（SQLite 元数据 + 正文 JSONL），支持状态卡片、悬浮预览、用量展示（token 求和、上下文占用、credits）、深链跳转和会话打包交接，也可作为接续来源（不作接续目标）
- **Antigravity 会话接入**：读取本机 Antigravity 桌面端数据（SQLite 清单 + conversations 库 protobuf 正文），支持状态卡片、悬浮预览、用量展示（轮次/工具调用/token）、接续来源导出（Markdown）和会话打包交接；官方无会话级深链，点击返回明确提示
- **AI 命令行**：随发布包附带 `agentwatcher-cli.exe`，AI 助手和终端用户不启动 GUI 即可查询会话、用量并导出接续上下文，输出机器可解析的 JSON 信封（详见下文「AI 命令行」一节）
- **独立 Copilot CLI provider**：独立筛选、配额和标识，不与 VS Code Copilot 合并
- **VS Code 连接组件**：首次启动自动安装连接组件，实现精确 session 跳转、handoff 路由和 ack 成功确认
- **AgentTask / Todo**：新增 AgentTask 与 Todo 面板入口，任务状态与会话状态联动
- **悬浮窗口**：Windows 悬浮应用，四角 resize，可任意方向缩放
- **置顶控制**：设置面板内可实时打开或关闭 always-on-top
- **布局切换**：设置面板内支持 Horizontal / Vertical 两种窗口布局，并记忆偏好
- **智能过滤**：workspace 过滤、状态过滤、full-path workspace grouping、自动隐藏归档 sessions、可配置路径黑名单
- **多语言**：中英文切换
- **明暗主题**：支持 Dark / Light 主题切换
- **窗口缩放**：支持 Ctrl + / - / 0 与 Ctrl+滚轮缩放主窗口，并可在设置中配置缩放比例（默认 100%）
- **性能诊断 & Web 额度池**：性能诊断面板支持进程树采样、CPU 历史（含 AgentWatcher / VS Code / Codex）、Chrome Web 桥接状态灯与一键重连，以及「Web 额度池（近 7 天）」卡片（Google Flow 官方精确剩余点数与重置时间 + Gemini 网页端零拷贝替主控省下的本地 Token 估算）

## 快速开始

### 开发运行

当前机器已安装 Rust/Cargo，可以运行完整 Tauri 桌面壳：

```powershell
npm install
npm run dev
```

`npm run dev` 默认会给 Windows WebView2 打开本地 CDP 调试端口，并把端口信息写到 `.tmp/tauri-dev-runtime.json`；真实交互测试会优先附着这条 dev 运行时。

### 打包发布版本

构建 release 版本并打包为可分发的 exe：

```powershell
npm run package:exe
```

打包完成后，可分发的文件位于：

```
artifacts/AgentWatcher/
  AgentWatcher.exe
  agentwatcher-cli.exe
  vscode-agentwatcher-bridge/
    package.json
    agentwatcher-bridge-0.1.12.vsix
```

用户只需将整个 `artifacts/AgentWatcher/` 文件夹复制到目标机器即可使用。发布目录会包含预打包的 VS Code 连接组件，正常情况下目标机器不需要安装 Node.js 或 `npx`。

GitHub Release 使用 zip 分发，命名格式为：

```
artifacts/AgentWatcher-v<version>-windows-x64.zip
```

打包脚本生成当前版本 zip 前，会清理 `artifacts/` 根目录下旧的 `AgentWatcher-v*-windows-x64.zip` 和 `AgentWatcher-v*-windows-x64` 目录，但会保留 `artifacts/AgentWatcher/` 作为当前输出目录。

### 验证前端设计稿

只验证前端设计稿时可以运行：

```powershell
npm run dev:ui
```

然后访问 `http://127.0.0.1:1420`。

## AI 命令行（agentwatcher-cli）

`agentwatcher-cli.exe` 是给 AI 助手（以及终端用户）的无界面查询入口：不启动 GUI 桌面进程，直接读取本机会话数据源，输出机器可解析的结构化文档。发布包自带，开发时用 `cargo build --manifest-path src-tauri/Cargo.toml --bin agentwatcher-cli` 构建。

### 命令一览

| 命令 | 做什么 |
| --- | --- |
| `agentwatcher-cli session list [--provider <名>...] [--status waiting\|running\|idle] [--workspace <路径>] [--limit <n>] [--active-days <n>] [--include-archived] [--exclude-playground] [--no-cache]` | 列出会话元数据：状态、标题、工作区、provider、时间、用量。筛选参数与 GUI 设置一致；`--exclude-playground` 排除 WorkBuddy playground 会话（默认纳入）；`--active-days 0` 全历史（配合 `--include-archived` 连归档一起列） |
| `agentwatcher-cli session show <id> [--content]` | 查看单个会话详情（同悬浮预览级）；`--content` 才带正文内容 |
| `agentwatcher-cli session usage <id>` | 查看用量明细：token、上下文、轮次、工具调用、模型、成本、topTools |
| `agentwatcher-cli handoff export <id>` | 导出源会话上下文 Markdown，落盘位置与 GUI 接续面板一致 |
| `agentwatcher-cli suggest prompt <id>` | 只组装建议上下文与提示词，不调模型、不写盘，用来核对建议依据 |
| `agentwatcher-cli suggest generate <id> [--avoid <上一条>] [--model <模型名>] [--effort <档>] [--timeout <秒>] [--engine auto\|sample\|exec] [--via session\|codex] [--session-path <路径>]` | 真实调该会话所属 agent 的模型生成一条建议回复（≤120 字）；`--via codex` 跨引擎用 Codex 生成。会产生 token 用量 |
| `agentwatcher-cli imagegen generate <提示词> [--out <路径>] [--timeout <秒>]` | 经 Codex 内置 image_gen 工具生成一张图片，所有 agent 通用、无需 `OPENAI_API_KEY`；生图模型由 Codex 云端自动选择（无 `--model`）。`--out` 缺省落系统临时目录 `AgentWatcher\imagegen\`。会产生编排 token 用量 |
| `agentwatcher-cli gemini connect [--timeout <秒>]` / `disconnect` / `status` / `usage [--days <n>]` / `pack --dir <目录>` / `ask [提示词] [--dir <目录>] [--file <路径>...] [--model carbon\|neon\|helium\|auto] [--think low\|medium\|high] [--mode chat\|canvas\|deep-research] [--conversation <链接或ID>] [--out <路径>]` | 经本机已登录 Chrome CDP 驱动网页端 Gemini（不依赖 Antigravity 或 MCP，所有 agent/终端通用）：桌面端启动自动托管纯 CDP 帧转发层，或用 `connect` 一次授权常驻复用；固定后台工作页签原地复用不多开新页签；`usage` 只读查看调用计数、估算吞吐与省下本地 Token；`pack` 复用 `git ls-files` 分卷并拦截疑似密钥；`ask` 零拷贝直传附件并将完整原始 Markdown 直接落盘 `--out` |
| `agentwatcher-cli flow connect [--timeout <秒>]` / `disconnect` / `status [--account <n>]` / `usage [--days <n>]` / `image [提示词] [--ref <图片>...] [--model nano-banana-3\|nano-banana-2.1\|nano-banana-2-lite] [--aspect 16:9] [--resolution 1k\|2k\|4k] [--count 1..4] [--max-credits <n>] [--dry-run] [--out <路径>]` / `video [提示词] [--first-frame <图片>] [--last-frame <图片>] [--ref <素材>...] [--model omni\|veo-lite\|veo-lite-low] [--aspect 16:9\|9:16] [--resolution 360p\|720p\|1080p\|4k] [--count 1..4] [--max-credits <n>] [--dry-run] [--out <路径>]` | 经共享 Chrome CDP 转发层驱动 Google Flow 创意工作室：多账号自动定位 + 固定单工作页签与默认项目（`AgentWatcher Studio`）持久化复用；支持 Nano Banana 3 生图（最多 14 张 `--ref`）与 Omni 1.2 Flash / Veo 3.1 Lite 生视频及首尾帧 `/animate`，原生 CDP 下载零拷贝落盘；`status` / `usage` 零点数查看官方精确剩余点数、重置时间与本地生成账本 |
| `agentwatcher-cli skill install [--dir <目录>]` | 把 AgentWatcher 用法技能装进本机 AI 宿主（ZCode / Claude Code / Codex / 通用 agents 目录 / OpenCode / WorkBuddy / Antigravity，只装已安装的宿主），AI 装完即会使用本 CLI；重复执行覆盖升级 |
| `agentwatcher-cli skill list [--dir <目录>]` | 查看各宿主技能目录的安装状态 |
| `agentwatcher-cli skill status [--dir <目录>]` | 自检安装状态：逐宿主给出下一步动作（none / skill install / skip）与汇总 |
| `agentwatcher-cli skill print` | 打印内嵌技能正文，供宿主自行写盘或与已装副本比对 |
| `agentwatcher-cli skill remove [--dir <目录>]` | 移除已装的用法技能 |
| `agentwatcher-cli install-cli [--dir <目录>]` | 把 CLI 自身复制进 PATH 可达目录（默认 `~/.agentwatcher/bin`，macOS/Linux 自动幂等写 shell rc），重开终端后裸命令稳定可用 |
| `agentwatcher-cli service status` / `start` / `stop` | 持久工作流服务：读健康状态（不启动服务）/ 启动或复用 / 请求停止调度 |
| `agentwatcher-cli workflow apply --file <JSON或->` / `snapshot [--project <ID>]` / `next --project <ID>` / `watch --project <ID> --after <游标>` / `guide` | 按固定 JSON 请求收发任务、查询路线状态与通知、读取动作收件箱、按游标读事件增量、输出 agent 使用指南（按需唤起后台服务；`workflow plugin` / `restore` 见 `workflow guide`） |

会话 ID 来自 `session list` 的输出，形如 `opencode:abc123`，跨次调用稳定。

### 输出契约

全局参数 `--format json|human`（默认 json）。json 模式下一条命令只向 stdout 输出一个信封文档，失败也走信封：

```json
{
  "command": "session list",
  "ok": true,
  "data": { "sessions": [], "total": 0 },
  "error": null,
  "messages": []
}
```

- 字段名 camelCase；`error` 形如 `{ "code": "session_not_found", "message": "..." }`。
- 退出码：成功 0；命令失败（含 ID 不存在）1；用法错误 2。
- 空结果和未安装的 provider 都不是失败（`ok: true`、零会话）。

### 内容分级（隐私边界）

`session list` 只给卡片级元数据，不含对话文本。`session show` 默认到悬浮预览级（摘要、最后用户输入）。`--content` 给到 AgentWatcher 已有的最深内容视图：OpenCode / ZCode 返回完整 transcript Markdown 的导出路径（复用接续导出链路），其余 provider 返回最后输入输出节选加原始会话文件路径。

### 无副作用承诺

CLI 进程默认不启动常驻后台服务：Codex 会话走本地会话文件扫描（`~/.codex/sessions`），不拉起 Codex app-server；执行结束进程即退出，不驻留（仅执行 `gemini` / `flow` 网页命令或 `workflow` 任务命令且未检测到运行中服务时，会自动按需拉起独立 CLI 常驻桥接/服务，可用 `gemini disconnect` / `flow disconnect` / `service stop` 关闭；若 AgentWatcher 桌面端正在运行则自动复用桌面端托管的 Chrome CDP 转发层）。会写盘的只有声明过的几类：`skill install / remove` 只写指定技能目录；`handoff export` 与 `.jsonl.zst` 解压副本写系统临时目录 `AgentWatcher\handoff-sources\`；全历史 `session list` 写 `AgentWatcher\cli-scan-cache\` 跨进程缓存（120 秒有效）；`imagegen generate` 写 `--out` 路径或缺省的 `AgentWatcher\imagegen\`；`gemini pack / ask` 写 `--out-dir` / `--out` 或 `AgentWatcher\web-gemini\`（`ask --dir` 自动临时分卷用完即删）；`flow image / video` 写 `--out` 或 `AgentWatcher\web-flow\outputs\`；网页端桥接凭证、固定页签状态与账本统一写用户本地数据目录 `AgentWatcher\web-chrome\`（含 `bridge.json` / `state.json`）与 `AgentWatcher\web-usage\`（跨 Orca / Codex / Claude 等隔离宿主共享）；工作流命令按需写工作流服务数据目录。

### 给 AI 宿主装用法技能

技能文档内嵌在 `agentwatcher-cli.exe` 里，`skill install` 会把它写到本机已安装宿主的技能目录（`~/.zcode/skills`、`~/.claude/skills`、`~/.agents/skills`、`~/.codex/skills`、`~/.config/opencode/skill`、`~/.workbuddy/skills`、`~/.gemini/config/skills`（Antigravity），目录存在才装）。装完后 ZCode、Claude Code、WorkBuddy 等宿主里的 AI 助手会自动知道怎么用这套 CLI。升级 AgentWatcher 后重跑一次 `skill install` 即可更新技能内容；`--dir <目录>` 可装到任意位置。

## VS Code 连接组件

AgentWatcher 使用自带的 VS Code 连接组件实现精确 session 跳转和 handoff 路由。组件由 AgentWatcher 自动安装、更新和校验；安装失败时会在设置面板给出可操作提示。

### 自动安装行为

- **首次启动**：AgentWatcher 启动后会在后台自动检查 VS Code 连接组件状态。
- **自动安装条件**：
  - VS Code 连接组件未安装。
  - 或本地组件比已安装组件更新。
  - 或检测到历史测试组件残留，需要清理。
- **安装过程**：
  - 安装前先通过 VS Code CLI 尝试清理历史测试组件。
  - 优先安装随发布包一起提供的预打包连接组件。
  - 开发目录中没有预打包组件时，才回退到现场打包。
  - 安装后校验稳定组件已安装，且历史测试组件不再残留。
  - 安装在后台线程进行，不阻塞主界面使用。

### 手动管理

在设置面板中，可以查看 VS Code 连接组件状态并手动安装或更新。

### 故障排查

**连接组件安装失败**：

1. **检查 VS Code CLI**：
   ```powershell
   code --version
   ```
   如果提示找不到命令，需要将 VS Code bin 目录添加到 PATH，或从 VS Code 内部运行 "Shell Command: Install 'code' command in PATH"。

2. **检查随包组件**：
   确认发布目录下存在 VS Code 连接组件。源码目录缺少预打包组件时，才需要 Node.js 和 `npx` 现场打包。

3. **检查 Node.js 和 npx（仅源码回退打包需要）**：
   ```powershell
   npx --version
   ```

4. **手动安装连接组件**：
   ```powershell
   code --install-extension <连接组件 VSIX> --force
   ```

5. **确认当前组件唯一**：
   ```powershell
   code --list-extensions | findstr agentwatcher
   ```
   预期只看到当前稳定连接组件，不应再出现旧的 AgentWatcher 测试组件。

**Session 跳转失败**：

- 确保 VS Code 连接组件已启用。
- 重启 VS Code：有时需要重启 VS Code 使组件生效。
- 检查 session 路径：确保 session JSONL 文件存在且可访问。

## Known Issues

- Prompt handoff 的提示词插入目前整体仍依赖 clipboard 通道：Copilot、Copilot CLI 和 Claude 都由 VS Code 连接组件读取 clipboard 后，再通过各自的目标命令填入。非剪贴板 prompt 通道列入 Future，不作为发布阻断。
- 未来如果引入 prompt 临时文件，禁止写入项目目录，只允许写入 AgentWatcher 自身运行时临时目录或系统临时目录，例如 `%TEMP%\AgentWatcher\...`，并需要 token、TTL 和读取后清理。
- 历史 VS Code 连接组件测试扩展可能残留在开发机上；当前发布只以稳定组件为准，install/update 会尝试清理旧 ID。

## Post-v0.1.x Roadmap

- 设计并验证非剪贴板 prompt handoff 通道，优先评估 VS Code command arg、AgentWatcher runtime temp file + token、localhost bridge、named pipe。
- 增加窗口位置记忆、系统托盘入口和全局快捷键。
- 补充状态变化去抖、workspace 静音、quiet mode 和系统 toast。
- 引入本地缓存，减少长时间运行时重复解析 session 文件的成本。
- 扩展干净机器发布验证矩阵，覆盖 VS Code Stable/Insiders、100%/125%/150% DPI 和长时间运行。

## 发布验证清单

- [ ] 从发布目录启动 `AgentWatcher.exe`，确认不依赖源码目录。
- [ ] 未安装 VS Code 连接组件时自动安装成功；旧版本连接组件时可更新；失败时 UI 有可操作提示。
- [ ] 手动 `code --install-extension <连接组件 VSIX> --force` 可重装 VS Code 连接组件。
- [ ] 点击 Copilot / Claude session 卡片可打开目标 workspace/session；失败时显示错误。
- [ ] 右键 session 卡片可 handoff 到 Copilot、Copilot CLI 和 Claude，成功后 UI 收到连接组件 ack。
- [ ] 中英切换、dark/light 切换能同步到主窗口、Session Preview 和 Handoff Panel。
- [ ] Session Preview 内容只通过运行时事件传递，不写入 localStorage 或项目目录临时文件。
- [ ] 发布包包含 `AgentWatcher.exe` 和 VS Code 连接组件。

## 数据来源

### Copilot Sessions

扫描路径：`%APPDATA%\Code\User\workspaceStorage\*\chatSessions\*.jsonl`

- 从 `workspace.json` 读取 workspace 路径
- 从 JSONL 文件头尾采样读取 session 元数据
- 支持缓存机制：基于文件长度和修改时间判断是否需要重新解析

### Claude Code Sessions

扫描路径：`%USERPROFILE%\.claude\projects\*\*.jsonl` 和 `sessions-index.json`

- 支持 JSONL 文件直接解析
- 支持从 `sessions-index.json` 读取预索引的 session 信息
- 自动提取 workspace 路径、分支名、消息计数等元数据

### Session 状态判断

- **waiting**：只认显式等待用户输入的工具状态。Copilot 需要当前有效响应仍停在 `vscode_askQuestions` 对应的 `questionCarousel`，或 `vscode_askQuestions` 尚未完成；Claude Code 需要存在未被同 `tool_use_id` 的 `tool_result` 关闭的 `AskUserQuestion`。历史上出现过这些字段但后续已继续运行，不算 waiting。
- **running**：检测到最近的 assistant 活动，或当前最新有效响应仍在运行。
- **idle**：超过近期活跃窗口后没有新的内容时间戳或文件修改。
- 已完成的 Copilot 请求会通过 `result`、`followups`、`elapsedMs`、`modelState.completedAt` 等结束信号清理旧 waiting，skipped / skip / 跳过等回答不会被当作用户输入。

### Codex Sessions

- 通过 Codex app-server 获取当前桌面会话摘要与状态，并按会话时间与活跃度接入统一状态模型。
- Codex 会话在主列表与 AgentTask 流程中与 Copilot/Claude 表现一致：支持筛选、跳转与 handoff 流程对齐。

### Session Preview

- 卡片本身点击仍然用于跳转 session；右下角展开按钮只负责预览。
- 浏览器预览模式使用 DOM fixed overlay；Tauri 运行态使用单独的 frameless `session-preview` webview，解决主窗口边界裁剪。
- preview webview 默认隐藏，收到 ready 信号后再显示，避免首次弹出时闪出完整 Watcher 页面。
- preview webview 会复用并 hide / show，避免 hover 时频繁创建和销毁窗口。
- 最近用户输入和 AI 正文摘要只保存在当前 JS 运行时并通过 Tauri event 传递；localStorage 只保存 preview 尺寸。

### 扫描配置

在设置面板可配置：

- **Layout**：横版 / 竖版窗口布局，适配侧边停靠或窄窗贴边使用
- **Active window (days)**：活跃窗口天数，默认 7 天
- **Sessions per provider**：每个 provider 最多保留的 session 数，默认 80
- **Refresh interval (sec)**：刷新间隔秒数，默认 15 秒
- **Hide archived**：隐藏已归档的 sessions
- **Copilot sessions** / **Copilot CLI sessions** / **Claude sessions**：是否包含对应 provider 的 sessions
- **Codex sessions**：是否包含 Codex 会话来源
- **OpenCode sessions**：是否包含 OpenCode 会话来源
- **Workspace path blacklist**：每行一个目录；默认 `%TEMP%`，命中目录及子目录的会话不参与展示和统计

## 架构说明

### Rust Backend (src-tauri/src/lib.rs)

- `scan_sessions`：扫描并返回所有符合条件的 sessions
- Codex app-server、OpenCode SQLite、Copilot CLI store 和本地 JSONL 扫描结果合并入统一会话列表
- `open_session`：通过 VS Code CLI 或 deep link 打开指定 session
- `get_bridge_status`：检查 bridge extension 状态
- `install_bridge`：打包并安装 bridge extension
- 自动安装机制：`auto_install_bridge_on_startup` 在后台线程检查并安装

### Frontend (ui/index.html)

- 单文件 HTML + CSS + JS：无需构建即可在浏览器预览
- 使用 Tauri invoke API 与 Rust backend 通信
- 支持 browser prototype 模式：无 Tauri 时显示 mock 数据
- 实时刷新：按配置间隔自动扫描和更新 sessions
- 管理横版 / 竖版窗口布局切换和设置持久化
- 管理 Session Preview 的 DOM fallback 和 Tauri `session-preview` tooltip webview
- 管理 Handoff Panel、跨 provider handoff 目标和连接组件 ack 状态提示
- 管理 AgentTask / Todo / Performance 面板的子窗口事件、同步和持久化交互

### VS Code 连接组件

- 监听 AgentWatcher 的 VS Code 跳转 URI
- 解析 session resource 并打开对应的 chat session
- 支持 Copilot、Copilot CLI 和 Claude Code handoff 目标
- 通过 AgentWatcher 临时目录 ack 文件回传 handoff 成功或失败

### 插件宿主

- 插件放在 AgentWatcher 仓库之外，通过与插件同名的 `*.awplugin` 描述文件发现。
- 挂载仅表示可发现，只有显式启用且握手成功后才暴露插件贡献。
- 插件命令只能通过 `AgentWatcherPluginStdio/1` 受控协议执行；宿主不接收任意 program、args 或 shell。
- 零插件状态必须保持完整启动、构建和测试能力。

## 持久任务服务（首版）

AgentWatcher 新增通用 SQLite 工作流服务。普通会话查询保持原方式；工作流写请求与快照查询会按需启动后台服务。

推荐通过技能开始，用户不需要手写 CLI 请求：在新的 Codex 会话中调用 `$agentwatcher`，给出工作区和目标，例如“使用隔离目录测试任务流程，提交 handoff 后等待我确认，不启动下游”。技能负责核对 CLI 能力、复用或登记任务、调用 `next/watch/apply`，并交付可读证据。已安装技能须经 `skill install` 更新；PATH 中的 CLI 也必须支持 `workflow` 命令。

```powershell
agentwatcher-cli service status
agentwatcher-cli service start
agentwatcher-cli workflow guide
agentwatcher-cli workflow apply --file request.json
agentwatcher-cli workflow snapshot --project my-project
agentwatcher-cli workflow next --project my-project
agentwatcher-cli workflow watch --project my-project --after 0 --wait-ms 30000
agentwatcher-cli service stop
```

可用 `--workflow-home <绝对目录>` 隔离服务与测试数据。`service status` 和 `workflow guide` 不启动服务。
`workflow next` 返回当前按紧急程度排序的待处理动作；`workflow watch` 按事件游标返回增量，适合 AI 长轮询。
桌面工作流窗口只读显示状态，人工确认、暂停、退回、恢复和下游授权统一由 AI 通过 CLI 提交。
复杂请求支持 `--file -` 从 stdin 读取，JSON 信封仍是五键，失败退出码为 1。服务不接收任意 shell、program 或 args。

| 固定命令 | 用途 |
| --- | --- |
| project.create / roadmap.publish | 登记项目和经人确认的路线版本。 |
| node.prepare / node.claim / node.launch | 准备代码工作区、绑定手工会话或启动独立 Codex 会话。 |
| execution.progress / execution.handoff | 记录进展或提交包含验证和产物摘要的施工交付。 |
| review.launch / review.submit | 启动只读 Codex 评审或登记独立评审结果。 |
| handoff.accept / handoff.reject | 接受或退回当前交付；continueNodes 可授权选定下游。 |
| roadmap.propose / execution.pause_ack | 提出改线、冻结依赖范围并登记安全停止回执。 |
| control.set / execution.resume / execution.release | 暂停项目、恢复或在安全停止后释放原施工归属。 |
| node.integrate / integration.publish | 隔离生成整合候选，检查并比较原目标提交后发布。 |
| milestone.check / milestone.land | 核对跨仓库版本集合并尝试受控快进合入，部分成功不自动回滚。 |
| storage.backup / storage.check | 一致性备份数据库和引用产物，检查数据库及产物摘要。 |
| legacy.preview / legacy.import | 只读预览并选择导入旧任务，不把历史验收自动当作当前验收。 |

请求形状如下；此例只登记项目，不启动模型：

```json
{"schemaVersion":1,"requestId":"create-project-1","command":"project.create","payload":{"id":"my-project","title":"My project"}}
```

路线发布包含 id、projectId、title、expectedRevision、humanConfirmed 和 nodes；每个节点包含 id、title、goal、acceptance，可带 dependencies、code、requiresReview。首次 expectedRevision 为 0。改版先提交 roadmap.propose，并取得安全停止回执。

主窗口右上角 ◇ 打开只读工作流诊断窗，可查看交付、通知、运行器和路线状态。人工确认、暂停、接受或退回交付，以及选择下游后继续，统一由 AI 通过 CLI 提交。关闭主窗口收起到托盘；托盘菜单可重新打开或明确退出。任务服务和 Codex 运行器分别管理，服务退出不终止已启动施工。后台唤起保留暂停与授权状态。

恢复命令为 `agentwatcher-cli workflow restore --file <备份.zip> --confirm`，要求先停止服务。旧数据库保留，恢复项目全部暂停，在途执行等待核对。代码仓库不进入备份，提交仍须在对应仓库可达。

当前命令适配器优先 Codex；手工绑定的外部会话可主动通过 CLI 收件，不会从另一个 app-server 争抢会话写锁。需要人工审批的 Codex 请求会记录为待人处理；原生客户端的自动接管不作为已支持能力。

测试：`cargo test --manifest-path src-tauri/Cargo.toml --no-default-features --test workflow_contract --test workflow_git`。
真实桌面入口验收：`npm run test:tauri:flow -- workflow`。

## 许可证

UNLICENSED（私有项目）

## Tauri 开发

此部分说明已整合到"快速开始"章节。
