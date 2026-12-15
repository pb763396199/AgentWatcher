# AGENTS.md

AgentWatcher 是一个 Windows 桌面小工具，用 Tauri 2 写的。它盯着多个 AI 助手（VS Code Copilot / Copilot CLI、Claude Code、Codex、OpenCode、ZCode、WorkBuddy、Antigravity、ChatGPT 云端对话）在工作区里的 session 状态，按"等回复 / 跑着 / 闲着"分类，显示成一个个小卡片。点卡片就能跳到对应的 session（ZCode 例外：跳转暂不实现，点击返回明确提示，扫描/预览/接续导出可用），悬停还能看摘要。WorkBuddy 点击经 `workbuddy://chat/<会话id>` 深链跳回对应会话。Antigravity 同样只监控不跳转（官方无会话级深链，点击返回明确提示），扫描/预览/接续导出可用。ChatGPT 云端对话是 ChatGPT 桌面端 Dot 的对话：清单读本机数据库，正文经用户自己登录的 Chrome 登录档读取；点卡片用同一个登录档在 Chrome 里打开这条对话，右键「查看完整记录」另开窗口看全部消息，只读，不往对话里发消息。

这个仓库没有 OpenCode 或 Cursor 的配置文件，AGENTS.md 是唯一的指令文件。改东西请在 `dev` 分支上，动手前先跑 `git status --short --untracked-files=all` 看清楚当前工作区。

## 插件宿主硬规则

- AgentWatcher 必须能在零插件状态下完整启动、构建和测试。
- AgentWatcher 仓库不得跟踪任何具体插件源码、业务模块、知识库内容或插件构建产物。
- 插件必须是独立目录或独立仓库，并由与插件名一致的 `*.awplugin` 描述文件发现。
- 挂载和启用是两个状态：挂载只表示可发现，未启用时不得暴露插件工作流或执行插件命令。
- 插件业务只能通过 `AgentWatcherPluginStdio/1` 受控进程协议调用；宿主不得硬编码插件可执行文件路径、内部命令行或来源工程名。
- 宿主只执行描述文件声明的命令 ID，禁止从 UI 接收任意 program、args 或 shell。
- 插件工作流、设置动作和公开模块来自描述文件贡献；宿主不得把某个具体插件设成默认工作流。
- 历史工作流 ID 只能由插件描述文件的 `LegacyIds` 迁移，宿主不得内置具体插件迁移表。
- 开发插件通过用户目录下的挂载配置接入，不能通过 AgentWatcher 源码树内的 Junction、submodule 或 worktree 假装解耦。
- 通用插件实现位于 `src-tauri/src/plugin_catalog.rs`；具体插件不得向这个模块加入专有分支。

## 怎么跑起来

所有命令都在仓库根目录跑；Windows 用 PowerShell。GUI 与 CLI 都支持 macOS（GUI 为未签名侧载构建，性能面板进程采样暂为空列表降级）。

- `npm install` —— 装依赖，只跑一次。
- `npm run dev` —— 唯一标准开发入口。会给 WebView2 自动打开 CDP 调试端口（默认从 `9222` 找可用端口），写入 `.tmp/tauri-dev-runtime.json`，再执行 `tauri dev`：起 Vite `http://127.0.0.1:1420`，并拉起真实 Tauri 桌面壳。后续 agent 不要让用户区分 dev/debug；`target/debug/agentwatcher.exe` 只是 Tauri dev 内部产物名。
- `npm run dev:ui` —— 只起 Vite，纯浏览器预览在 `:1420`，没有 Tauri 接口。做纯 UI 时用这个。当 `window.__TAURI_INTERNALS__` 不存在时，页面会自动用 mock 数据兜底。
- `npm run build:ui` —— 用 Vite 把 `ui/` 打到 `ui-dist/` 目录（这个目录是 git 忽略的）。
- `npm run test:tauri:smoke` —— 真实 Tauri 桌面壳冒烟测试。脚本优先附着 `.tmp/tauri-dev-runtime.json` 里的 `npm run dev` CDP 运行时；如果没有可用 dev，才自己启动测试用真实 Tauri 壳。它会确认 `window.__TAURI_INTERNALS__ === true`，再做真实点击、窗口发现、console/pageerror 采集和截图。改 UI/窗口/交互时优先跑这个，不要用 `dev:ui` 的浏览器 mock 当验收。
- `npm run test:tauri:flow -- 任务面板` / `性能面板` / `接续面板` / `opencode-session` / `zcode-session` / `workbuddy-session` / `antigravity-session` / `chatgpt-session` / `打包` —— 只跑指定真实交互流程。也接受英文别名 `agent-task`、`performance`、`handoff`、`opencode`、`zcode`、`workbuddy`（或 `wb`）、`antigravity`（或 `agy`）、`chatgpt`、`package-session`。默认优先测当前 `npm run dev`；需要隔离临时窗口时才加 `--isolated-runtime`。`chatgpt-session` 会用默认登录档真的读一条云端对话，并自己开一个 Chrome 窗口几秒钟、再用产品的「帮我关掉」关掉；默认登录档被别的窗口占着时流程在开头就停，不去关别人的窗口。
- `npm run build` —— `tauri build`，跑 Rust + 打包。生成的 exe 在 `src-tauri/target/release/agentwatcher.exe`。
- `cargo build --manifest-path src-tauri/Cargo.toml --bin agentwatcher-cli` —— 单独构建 AI 命令行二进制（见「AI 操作 CLI」一节）。
- `cargo build --manifest-path src-tauri/Cargo.toml --no-default-features --bin agentwatcher-cli` —— headless 构建（macOS 等非 Windows 平台用这条）：`gui` feature 关掉后不编译 Tauri 壳、不要求 ui-dist 前端产物。`cargo check --no-default-features --bin agentwatcher-cli` 是「CLI 永不依赖 GUI」的回归门，动了 lib.rs 的 feature 门控或依赖划分必须跑。
- macOS GUI：`npm install && npm run dev`（dev 启动器已有非 win32 分支）；打包 `npx tauri build`，产物在 `src-tauri/target/release/bundle/macos/AgentWatcher.app` 与 `bundle/dmg/`（未签名，侧载首次需右键打开过 Gatekeeper）。macOS 无 WebView2 CDP，验收用进程存活 + CGWindowList 窗口枚举 + 人工看屏；SSH 里的 `screencapture` 受 TCC 屏幕录制权限限制。
- `npm run generate:icons` —— 重新生成 `src-tauri/icons/icon.ico` 和 `icon-runtime-256.rgba`。**只能在 Windows 上跑**，里面调了 `pwsh` 用 .NET 的 `System.Drawing` 画 Segoe UI 字体。其他系统会报错。
- `npm run package:exe` —— 完整发布流水线：编译、用 `rcedit` 把图标塞进 exe、增量构建并复制 `agentwatcher-cli.exe`、复制 `vscode-agentwatcher-bridge/`、用 `npx @vscode/vsce` 打 VSIX、最后输出 `artifacts/AgentWatcher/AgentWatcher.exe` + `agentwatcher-cli.exe` + `vscode-agentwatcher-bridge/agentwatcher-bridge-0.1.12.vsix`，再压成 `artifacts/AgentWatcher-v<版本>-windows-x64.zip`。跑这个前会先把老的 `artifacts/AgentWatcher-v*-windows-x64{,.zip}` 清掉。
- Rust 单元测试：`cargo test --manifest-path src-tauri/Cargo.toml`（测试代码就在 `src-tauri/src/lib.rs` 文件最末尾，CLI 相关的还有 `src-tauri/tests/cli_taxonomy.rs` 和 `src-tauri/tests/cli_contract.rs`）。
- Bridge 语法检查：`node --check vscode-agentwatcher-bridge\extension.js`。
- Bridge 路由测试：`node .tmp\bridge-handoff-routing-test.cjs`。

## 目录结构

- `src-tauri/src/lib.rs` —— GUI 宿主的主 Rust 文件（一万三千行级别，行数会持续变化，别写死口径）。`pub fn run()` 是 Tauri 的入口，所有 `#[tauri::command]` 都注册在文件里。所有 session 解析、状态机、bridge 版本管理、handoff 确认逻辑全在这里。另有三个供 CLI 复用的 pub 入口：`scan_sessions_blocking`、`session_usage_detail`、`prepare_handoff_source_context_blocking`。
- `src-tauri/src/chatgpt_transcript.rs` / `chatgpt_catalog.rs` / `chatgpt_browser.rs` —— ChatGPT 云端对话的三块（解析消息树并生成 Markdown、桌面端会话目录、借 Chrome 登录档读取与登录状态），都不带 `gui` 特性，命令行也用。
- `src-tauri/src/bin/agentwatcher-cli/` —— AI 命令行二进制（`main.rs` 分发、`cli.rs` 纯 clap 定义、`commands.rs` 命令编排、`output.rs` 信封输出）。改这里要跑 `cargo test --manifest-path src-tauri/Cargo.toml --test cli_taxonomy --test cli_contract`。
- `src-tauri/src/main.rs` —— 几行，就一句 `agentwatcher_lib::run()`。
- `src-tauri/capabilities/{default,session-preview,handoff-panel,performance-panel,todo-panel,chatgpt-record}.json` —— Tauri 2 的权限文件，对应六个窗口：`main`（主窗口）、`session-preview`（悬浮预览）、`handoff-panel`（接续对话框）、`performance-panel`（性能诊断窗口）、`todo-panel`（todo 面板）、`chatgpt-record`（ChatGPT 完整记录窗口，权限只有事件和关窗）。
- `ui/index.html` —— 整个前端就这一个文件，5280 行左右，纯 HTML+CSS+JS，没有任何框架。Tauri 接口是动态 import 的，只有检测到 `window.__TAURI_INTERNALS__` 才加载。
- `vscode-agentwatcher-bridge/` —— VS Code 扩展本体。`extension.js` 是 CommonJS 模块，用 `require('vscode')`，没有 TypeScript。Bridge 自己有个版本号（`0.1.12`），跟 App 版本号没关系，最后会打成 VSIX 跟 `AgentWatcher.exe` 放一起发布。
- `scripts/{package-exe,generate-icons}.mjs` —— 发布相关的脚本。
- `ui-dist/`、`src-tauri/target/`、`src-tauri/gen/`、`artifacts/`、`.tmp/`、`.history/`、`vscode-agentwatcher-bridge/*.vsix` —— 都是 git 忽略的构建产物。
- `docs/{plans,retrospectives,insights}/` —— 没被 git 跟踪的规划笔记，要不要进 git 要先问用户。

## Tauri 命令（前端 → Rust）

命令都注册在 `src-tauri/src/lib.rs`（generate_handler 列表）。前端用 `@tauri-apps/api/core` 里的 `invoke('name', { ... })` 调。事件名：`agentwatcher-sessions-changed`（被监控的 JSONL 文件变了之后 250 ms 防抖发一次，被监控的目录在 `session_watch_roots()` 里）。

- `scan_sessions({ options?: ScanOptions })` → `AgentSession[]`。`ScanOptions` 字段：`maxSessions`、`activeWindowDays`（非 0 值夹在 1 到 30 之间；显式传 `0` 是全历史模式，不限时间、`maxSessions` 上限放宽到 20000、解除 SQLite 240 行扫描上限——GUI 滑条最低 1 天不会传 0，这是给 CLI 显式参数用的）、`hideArchived`、`includeCopilot`、`includeCopilotCli`、`includeClaude`、`includeCodex`、`includeOpenCode`、`includeZcode`、`includeWorkbuddy`、`includeAntigravity`、`includeChatgpt`、`workspacePathBlacklist`。默认最大 80 个（按 provider 各自配额）、活跃窗口 7 天、include 全部默认 `true`。每个会话带 `usage` 字段（可选，`null` 时整体省略）：累计毛输入/缓存读取/输出 token、当前上下文（含窗口上限）、用户轮次、工具调用数、模型调用数、模型名、总跨度时长与活跃时长，OpenCode 另有美元成本、Copilot Chat 另有 credits（WorkBuddy 的 credits 复用同一个 `copilotCredits` 字段，UI 显示通用 credits 标签）；数据源没有的项为 `null`。活跃时长口径：Codex/Claude/Copilot Chat/OpenCode 按内容时间戳聚类、相邻间隔超过 `USAGE_ACTIVE_GAP_THRESHOLD_MS`（5 分钟）的空闲不计入（`active_duration_ms_from_timestamps`，OpenCode 走 message 表 SQL）；ZCode 取 `model_usage.duration_ms` 求和（模型真实生成时长）；WorkBuddy 的 token/轮次/工具数按正文全量聚合（走 JSONL 用量缓存预算），上下文占用与 credits 取 `workbuddy.db` 的 `session_usage` 表；Antigravity 的轮次/模型调用/工具调用数与 token 桶从 conversations 库 steps 表全量顺序读（payload 是 protobuf，字段号口径见 lib.rs 注释），模型名透出内部枚举原值、无上下文占用与 credits；Copilot CLI 和 ChatGPT 云端对话的数据源无用量（云端对话的清单不带正文，也不带账号标识）。另有一个懒加载命令 `get_session_usage_detail({ id })` 返回 `{ usage, topTools }`（OpenCode/ZCode/Antigravity 走 SQL，其余源取聚合缓存）。
- `open_session({ id?, provider?, workspacePath?, sessionResource? })` → 先试 bridge 的 `vscode://…/open?resource=…&target=editor`，不行再试 `vscode://file<path>?session=…` 深链接，最后兜底用 `code --agents <path>`。每一步失败都会降级。provider 为 `codex` / `opencode` / `zcode` / `workbuddy` / `antigravity` / `chatgpt` 时走各自专属分支不走 bridge。ChatGPT 分支用设置里的 Chrome 登录档开一个普通 Chrome 窗口打开 `https://chatgpt.com/c/<编号>`（参数 `chatgptProfileDir`、`chatgptChromePath`，留空在后端按默认顺序解析）；后台正在读对话时先等它读完再开窗口，不然网址会被交给那个无窗口的实例。Antigravity 分支：官方无会话级深链（`antigravity://` 只用于登录回调），返回明确的「not supported yet」提示；扫描、悬浮预览、接续导出不受影响。WorkBuddy 分支用 `rundll32 url.dll,FileProtocolHandler` 打开 `workbuddy://chat/<会话id>`（WorkBuddy 注册的 URL 协议，正式包内 `navigateToSession` 即此格式，会话 ID 按路径段百分号编码）；rundll32 拉起失败返回明确报错，协议未注册时由系统弹窗提示。**ZCode 分支：跳转暂不实现（用户拍板）**，但 2026-10-30 起新增「AI 建议回复」：ZCode 会话新进入 waiting 或 turn 完成转 idle 时由后端用 ZCode 自身无头会话生成建议（`zcode.cjs -p` 于 `%TEMP%\AgentWatcher\suggestion-scratch`，零配置，模型与账号沿用用户 ZCode 现有配置；提示词改造自 ChatGPT Composer Predictions v5，一条 ≤120 字），经 `agentwatcher-suggestions-updated` 事件显示为卡片幽灵行；检测到结构化 AskUserQuestion 时升级为选项芯片。发送走 `send_zcode_message`：注册表 `HKCR\zcode\shell\open\command` 反解 ZCode.exe，`ELECTRON_RUN_AS_NODE=1` 运行 `resources\glm\zcode.cjs --resume <会话ID> --cwd <工作区> -p <文本> --json`（桌面版 3.16.3 实测可用；旧结论「无 CLI」基于 3.11/3.12，已过时）。全自动作答按会话开关（卡片右键「自动作答此会话的选项」，`set_zcode_auto_answer`），仅限 AskUserQuestion 选项域，护栏常量内置（每小时 6 次、同答案熔断、审计 `%TEMP%\AgentWatcheruto-answersudit.jsonl`）；设置面板零参数。建议正文只走事件不进 localStorage。跳转（点击卡片打开会话）仍不实现——官方无会话级深链（feedback#465 待响应）、桌面发行版不含 `@zcode/tui`（3.11.2 与 3.12.1 均已解包验证）、独立 CLI 未公开分发（npm/npmmirror/CDN 均无）。点击卡片返回明确的「not supported yet」提示；扫描、悬浮预览、接续上下文导出不受影响。上游能力就绪后按 git 历史里的 TUI 实现恢复即可。
- `regenerate_suggestion({ id })` / 建议管线（2026-11-09 对齐官方 Composer Predictions 后重做）：触发语义从「仅等待审批」改为**turn 完成转 idle 也触发**——`waiting`（等审批/等选项）不采样，`running|waiting → idle` 走 live（采样 1.0），会话消失后重新出现走 catch_up（采样 0.5），冷启动首见或 `updated_ms` 超过 `SUGGESTION_LIVE_RECENCY_MS` 的 idle 一律不触发（避免对全部历史会话刷模型）；每会话有冷却窗口与 in-flight 去重。生成器按 **session 所属 agent 路由**（`generate_suggestion_for_session`）：Codex 优先走 app-server 隐藏的 `thread/sample`（`thread/read` 只读 → `thread/fork` 持久副本 → `thread/sample` → `thread/archive`；`initialize` 必须带 `capabilities.experimentalApi: true`，桌面端独占 `thread-writer-locks` 故不能用 `thread/resume`；`thread/prediction/request` 仍是 stub。采样复用**建议专用常驻 app-server**（`service_tier=priority` + `mcp_servers={}`，与扫描/handoff 的 server 分开，避免 priority 档波及普通 turn 计费；job object 兜住退出清理；实测同一 server 连续采样 sample 阶段 priority 均值 7.0s / default 8.4s（各 6 样本，方向一致但差异在噪声内），fork 阶段 0.2–6.7s 波动最大（写 rollout 副本），server 启动 0.3s（关 MCP；带 MCP 时 5–7s，那个成本在扫描 server 上已付过）；`--model`/`--effort` 对采样无效，模型与档位继承父线程，审计记 inherited；`AGENTWATCHER_SERVICE_TIER=default` 可退回默认档），rollout 超过 1MB（sample 会把整段历史 prefill，实测 622KB≈12.5s、4.3MB≈27s）或采样失败时回落 `codex exec`——`codex exec --json --ephemeral --skip-git-repo-check -s read-only -C <scratch> -o <out> -`，**prompt 走 stdin**（不走 argv，免转义与长度问题），解析优先读 `-o` 文件、兜底扫 JSONL 里最后一条 `item.completed` 且 `item.type == "agent_message"` 的 `text`——**不能**复用 ZCode 的 `{"response":…}` 信封解析（`codex exec --json` 输出的是多行事件流，旧实现整段 `JSON.parse` 必失败并静默丢建议）；ZCode 仍走 `zcode.cjs -p`；未接线的 provider 明确返回 unsupported，不误用别家引擎。Codex 会话 ID 统一归一化：`codex:<uuid>`、`codex://threads/<uuid>` 与裸 uuid 都收敛到同一个 UUID（`codex_session_key`）。上下文取 JSONL 尾部 4 轮 × 300 字并**保证至少含一条 user 轮**，`workspace` 取 `session_meta.payload.cwd`，`fingerprint` 取 `payload.id`（顶层没有 id）；生成后用 `expectedTurnId`（fingerprint）做防陈旧复核。护栏：`suggestion_eligibility`（plan 模式 / 非 openai provider / `SUGGESTION_UNSUPPORTED_MODELS` 黑名单直接放弃）、Codex 侧 45 秒超时（官方 30 秒量级）、确定性采样 `suggestion_sample_allowed`（FNV 哈希，不引随机依赖）。建议正文只走事件，不进 localStorage。

- **引擎归属（2026-11-10）**：默认 `via=Session`，即跟随会话所属 agent；`--via codex` / 界面「用 Codex 生成」是**跨引擎**覆盖，只换「谁在想」，不换建议归属与发送通道。`SuggestionVia` 只有 `Session` / `Codex` 两档——ZCode 依赖自己的 sqlite、WorkBuddy 本身就是「读转写 + codex exec」，都脱离不了原会话存储，所以不是任意 agent 两两互换。跨引擎读源会话尾部（`cross_agent_suggestion_context`：claude 用 `claude_clean_user_text`/`claude_assistant_text` 滤掉 isMeta 与注入轮，copilot/copilot-cli 读 `user.message`/`assistant.message` 且跳过空 content 的工具轮；opencode 用 sqlite 专门抽取器 `opencode_suggestion_context`，读 `message` + `part` 两表拼尾部轮次，只取 `type=="text"` 的部件、滤掉 tool/reasoning/step-*），再走 `codex exec`，**不走 `thread/sample`**（源不是 Codex thread）。`codex_exec_suggestion` 抽出后由 codex / workbuddy / 跨引擎三条路径共用。`SessionSuggestion.engineLabel` 标出真实引擎（`codex/sample` / `codex/exec` / `codex/cross` / `zcode` / `opencode/run`），`regenerate_suggestion` 生成失败时 emit `agentwatcher-suggestion-failed`，避免 fire-and-forget 让用户觉得「点了没反应」。
- **CLI 路径发现（2026-11-10 修）**：`codex_cli_path()` / `find_opencode_cli_path()` 都不能只认一个固定位置——npm 的全局前缀不唯一（装 npm 本体的 prefix、WorkBuddy 自带 node 的 prefix、用户自定义 prefix 都可能是落点），且包可能因跳过 postinstall 而损坏、平台二进制可能下载截断。两个函数都改成「多候选 + 逐个实测 `--version` 才认」，失败时给出可执行的修法提示（codex：换 prefix 重装；opencode：`node postinstall.mjs`）。
- **OpenCode 接线（2026-11-10）**：OpenCode 的会话存在 `~/.local/share/opencode/opencode.db`（sqlite），不是 JSONL——「通用 JSONL reader 不适用」不等于「读不了」，因为 handoff 导出的 `read_opencode_transcript_messages` 早就在读同一份 `message` + `part` 表。三条链路因此全部打通：① 上下文抽取 `opencode_suggestion_context`（只取 `type=="text"` 部件，滤掉 tool/reasoning/step-*，取尾部 4 轮且保证含一条 user 轮）；② 跟随会话生成 `generate_opencode_suggestion` 走 `opencode run --format json --dir <scratch>`（scratch 是空目录，避免模型在原工作区动文件；**不能用 `--session/--fork`**，那会往真实会话写消息），解析器 `parse_opencode_run_output` 先试 JSON 信封、再拼事件流里的 text 部件、最后兜底宽松取行；③ 发送 `send_opencode_message` 优先 POST 运行中 opencode server 的 `/session/<id>/prompt_async`（204 立即返回，不等模型跑完），无 server 时退回 CLI `opencode run --session <id>`。跨引擎（`--via codex`）也支持 OpenCode 源会话，读的就是上面那个抽取器。

- **界面适配（2026-11-10）**：session card 右键按 provider 决定显示哪些项——`codex/zcode/workbuddy/opencode` 显示「生成 AI 建议回复」（跟随会话），非 codex 且转写可读的 provider 显示「用 Codex 生成建议」，ZCode 另显示「自动作答」，有发送通道的 provider（`codex/zcode/opencode`）显示「自动回复此会话」。卡片建议区放开到所有 provider（原来硬编码只允许 zcode），头部标引擎并带「丢弃」按钮；发送按 provider 路由 `send_codex_message` / `send_zcode_message` / `send_opencode_message`，其余 provider 隐藏发送、点选即复制并提示。`createSessionCard` 里回填 `suggestionBySession`，修掉扫描重渲染后建议消失的问题；`suggestionViaBySession` 记住每条建议的引擎路径，「换一个」不会悄悄退回跟随会话。预览窗回复框同样放开到任意会话，无发送通道时只保留生成/复制。

- **自动回复（2026-11-10 新增）**：与 ZCode 的「自动作答」是两件独立的事——自动作答只在 AskUserQuestion 的结构化选项里挑一个（限 ZCode），自动回复是把生成出来的建议原文发回会话。开关按会话（卡片右键「自动回复此会话」，`set_auto_reply` / `get_auto_reply`），只有用户显式开启的会话才生效。触发条件是**会话真的停过工**：`running` 或 `waiting` 转 `idle`（`auto_reply_trigger_for`）——冷启动首见的 idle 不算，那不是「刚干完活」。链路：`maybe_run_suggestion_pipeline` 识别状态转换 → `spawn_auto_reply` 后台线程用**会话自己的 agent** 生成建议（不跨引擎，回复风格不能跑偏）→ 复核指纹仍然新鲜（会话可能又前进了）→ `auto_reply_send` 按 provider 路由到 codex / zcode / opencode 的 blocking 发送 → 审计写 `%TEMP%\AgentWatcher\auto-replies\audit.jsonl`（含引擎、原文、结果）。护栏与自动作答同构：每小时 6 次（`AUTO_REPLY_HOURLY_LIMIT`）、会话冷却 2 分钟（`AUTO_REPLY_COOLDOWN_MS`）、连续两次同回复熔断且需用户手动发过一条才解除。冷却未满**不算拒绝**，而是延后到点再发（`spawn_auto_reply_delayed`），避免用户刚开开关就错过窗口。provider 覆盖：`auto_reply_supported_provider` 只放行 `codex/zcode/opencode`——workbuddy 能生成建议但没有发送通道，claude/copilot 两者都没有。状态跟踪因此扩展到所有支持发送的 provider，但「建议的自动生成」仍然只对 zcode/codex 生效（避免对全部 opencode 会话刷模型）。用户手动发过一条会同时复位两个熔断标记。
- `launch_handoff({ mode, workspacePath })` → 先开新窗口，再发 `vscode://…/handoff?command=…&insertPrompt=1&ackPath=…&ackToken=…`。`mode`：`agents` → `workbench.action.chat.openNewSessionEditor.local`，`code-chat` → `…openNewSessionEditor.copilotcli`，`claude-panel` → `claude-vscode.editor.open`（这三个等 Bridge 写 ack 文件，最多 20 秒）；`codex-app` / `opencode-cli` 不等 ack，直接拉起目标客户端。ZCode 只能作为接续**来源**（prompt 里带 `handoff-sources\zcode\` 导出文件），不作为接续目标（跳转/TUI 暂不实现）。WorkBuddy 同样只作为接续**来源**（通用分支给 projects 下的原始 jsonl 路径，无导出步骤），不作为接续目标。Antigravity 只作为接续**来源**（正文库是 protobuf 二进制不能直读，照 ZCode 口径导出可读 Markdown 到 `handoff-sources\antigravity\`），不作为接续目标。ChatGPT 云端对话同样只作为接续**来源**，不作为接续目标。和 ZCode 不同，它的来源文件在**打开接续面板时**由主窗口导出，右键选中卡片时不导出（读一次要启动无窗口的 Chrome 访问一次 ChatGPT，约 5 秒，不该每右键一次读一遍）；面板照常打开，读完由主窗口补发 `agentwatcher-handoff-data`。
- `get_bridge_status()` → 返回 `{ installed, needsUpdate, localVersion, installedVersion, codePath, message }`。`needsUpdate` 为真的条件：装的版本比本地的旧 *或者* 任何历史 safe ID 还在。
- `install_bridge()` → 先卸掉历史 safe ID，找目录里的 `agentwatcher-bridge-<版本>.vsix`，找不到就用 `npx --yes @vscode/vsce package` 打到 `%TEMP%\AgentWatcher\` 兜底，然后跑 `code --install-extension … --force`，最后再验一遍：稳定 ID 必须装上了、历史 safe ID 一个都不准剩。任何一个没满足都报错。
- `set_window_always_on_top({ alwaysOnTop })` → 调 `window.setAlways_on_top`，Windows 下还会再调一次 `SetWindowPos(HWND_TOPMOST|HWND_NOTOPMOST)` 作用到根窗口上。光靠 Tauri 2 的 flag 在无边框小窗上不靠谱，必须多这一步。
- `export_session_package({ request: HandoffSourceContextRequest })` → 右键「打包会话用于跨电脑交接」的后端。把整个会话打成单个 zip 落到 `%TEMP%\AgentWatcher\session-packages\`（先写 `.tmp` 再原子替换，失败不产出半截文件），包内固定 `manifest.json`（含逐文件 SHA256；工作区是 git 仓库时带 repo/branch/head/未提交数/未推送数锚点，只记元数据，代码不进包）+ `HANDOFF.md`（短定位块含一行代码锚点，无正文）+ `README.md`（数据格式说明）+ `raw/`。各 provider 的 raw 口径：Claude/Copilot 原样 JSONL（Copilot 另带 transcripts 覆盖文件；路径缺失时按 `<会话id>.jsonl` 在各自目录下重定位）；Codex 带同 thread 的全部 rollout 片段，`archived_sessions` 里的 `.jsonl.zst` 解压后进包；Copilot CLI / OpenCode / ZCode 从 SQLite 全量导出 session/message/part（或 turns）行为 NDJSON；WorkBuddy 原样 JSONL（projects 下的正文单文件落 `raw/workbuddy/`，sessionPath 缺失时按 `<会话id>.jsonl` 文件名在 projects 下重定位）；Antigravity 带 conversations 库原件加清单行 JSON（落 `raw/antigravity/`）。ChatGPT 云端对话不打包（右键菜单里没有这一项）。打包后把 zip 文件本身用 Win32 CF_HDROP 写进系统剪贴板（IM/资源管理器可直接 Ctrl+V 粘贴出发送），写入失败则用 opener 揭示文件位置并让 toast 显示完整路径。打包与接续源导出（`write_handoff_source_markdown` / `export_codex_zst_transcript`）收尾时顺手清理 `%TEMP%\AgentWatcher\session-packages\` 与 `handoff-sources\` 下超过 7 天的旧产物（只删文件不删目录，删除失败忽略）。
- **ChatGPT 云端对话（2026-12 新增）**：清单读本机数据库，正文要带着用户的 ChatGPT 登录去读。实现在 `chatgpt_transcript.rs`（解析消息树、生成 Markdown）、`chatgpt_catalog.rs`（桌面端会话目录）、`chatgpt_browser.rs`（借 Chrome 登录档读取、登录状态），三块都不带 `gui` 特性，命令行也用。
  - 六个界面命令：`check_chatgpt_login({ profileDir?, chromePath? })` → `{ state, message }`，`state` 取 `logged_in` / `not_logged_in` / `expired` / `profile_busy` / `chrome_missing` / `api_changed` / `other_account`；`chatgpt_profile_lock_state({ profileDir? })` → 布尔（登录档目录下有没有 `lockfile`）；`open_chatgpt_login_window({ profileDir?, chromePath? })`（开一个不带自动化标记的普通 Chrome 窗口停在 ChatGPT 首页，窗口不挂在作业对象上，AgentWatcher 退出后留着）；`close_chatgpt_profile_browsers({ profileDir? })` → `{ closed }`（只结束命令行里带着这个登录档的 Chrome，强制结束后清掉没人用的空 `lockfile`）；`read_chatgpt_record({ id, profileDir?, chromePath? })` → `ChatgptRecord { sessionId, title, blocks, markdown, messageCount, reportCount, leftOutCount, summary, readMs }`，读不了时把 `ChatgptLoginStatus` 当错误返回；`save_chatgpt_record_markdown({ id, markdown })` → 导出文件路径（落 `handoff-sources\chatgpt\`）。三个路径参数留空时在后端解析：设置里的目录 → `%USERPROFILE%\.oracle\browser-profile` → 应用数据目录下新建。会启动 Chrome 的操作共用一把进程内的锁（`BROWSER_LOCK`），一个登录档一次只让一个操作用。
  - 接续来源导出走共用的 `prepare_handoff_source_context({ request, profileDir?, chromePath? })`：`provider` 是 `chatgpt` 时读一次对话、落 `handoff-sources\chatgpt\`。两个可选参数是界面传的设置里的登录档目录和 Chrome 位置，命令行不传、按环境变量 `AGENTWATCHER_CHATGPT_PROFILE` / `AGENTWATCHER_CHATGPT_CHROME` 找。面板窗口不自己调这条命令，只看 `sourceContext`：`primarySourceFile` 为空又没有 `warning` 是正在读，有 `warning` 是读失败了。读失败时面板提示原因，「复制」「启动」「存为 Todo」不放行；在面板里再点一次会发 `agentwatcher-handoff-export-source` 请主窗口重读。同一次接续里主窗口补发数据时，面板里已经写下的任务保留。
  - 登录提醒横幅：主窗口启动后第一次扫描结束查一次登录，开关从关变开时再查，读完整记录失败时按失败原因更新。五种读不了的情况各有一句常驻提醒和一个动作：没登录、过期、别的账号 → 「打开登录窗口」；登录档被占 → 「我关了，再试一次」「帮我关掉」（点一下变「确认关闭」，再点才关）；找不到 Chrome → 「打开设置」；接口变了或网络不通 → 「再试一次」。「打开登录窗口」后每秒查一次登录档的锁文件，窗口关掉后自动重查，恢复时横幅报两秒「已登录」再收起。登录状态只在内存里，不进 `localStorage`。
  - 完整记录窗口 `chatgpt-record`：右键卡片「查看完整记录」打开，带系统边框，880×720、最小 520×360。正文由主窗口经事件 `agentwatcher-record-data` 送进去（`{ sessionId, state, title, blocks, messageCount, reportCount, leftOutCount }`，读不了时是 `{ state: 'error', textKey, detail, loginState, closeArmed }`，`state` 取 `loading` / `ready` / `error`）。窗口里的按钮发 `agentwatcher-record-action` 给主窗口，动作名 `hello` / `open` / `reload` / `export` / `open-in-chatgpt` / `closed`；读不了时的提醒按钮复用横幅的动作名（`login` / `retry` / `close` / `settings`）。窗口加载完先发 `hello`，主窗口收到后把设置和最近一条数据再发一遍（监听挂上之前发的事件收不到）。读不了时窗口里显示和横幅同一句提醒、同一组按钮，登录恢复后自己接着读。
  - 悬浮预览只放摘要：主窗口内存里最多留 8 条最近读过的记录的「最后一条回复的末尾、最后一份报告的开头」，没读过时显示一句「点开读取完整记录」；入口按钮在头部下面。云端对话只读：悬浮预览不给回复框，右键菜单不给「打包会话」「会话分析」，也不参与「生成建议」「自动回复」。

VS Code CLI 查找顺序（在 `find_code_cli_path` 里）：先 PATH 里的 `code` / `code.cmd` / `code.exe`，然后 `%LOCALAPPDATA%\Programs\Microsoft VS Code\bin\code.cmd` → `…\Code.exe` → `C:\Program Files\Microsoft VS Code\bin\code.cmd` → `…\Code.exe` → x86 版本。

## AI 操作 CLI（agentwatcher-cli）

独立 headless 二进制（`src-tauri/src/bin/agentwatcher-cli/`），给 AI 助手和终端用的查询入口。不启动 GUI、不连 GUI 进程，直接复用 lib crate 的扫描逻辑读数据源。**跨平台**：Windows 默认构建即可；macOS / Linux 用 `--no-default-features` 构建（GUI 壳的 `gui` feature 不参与编译）。Unix 侧差异：跨进程缓存锁是 `flock`，子进程清理靠进程组 `kill(-pgid)`（Windows 是 Job Object），opencode server 端口探测走 `lsof`/`pgrep`（Windows 是 `netstat.exe`/ToolHelp 快照）；suggest 发送通道中 ZCode 依赖注册表反解，macOS 上返回明确错误。

- 命令面三个大类：`session list`（元数据列表，筛选参数同 GUI）、`session show <id>`（详情，默认悬浮预览级）、`session usage <id>`（用量明细）、`handoff export <id>`（导出接续上下文，落盘同 GUI）、`skill install / list / status / print / remove`（用法技能分发，2026-09-16 补充拍板，2026-11-09 补 status / print）、`suggest generate <id> [--model <名>] [--effort <档>] [--timeout <秒>] [--engine auto|sample|exec] [--via session|codex] [--session-path <路径>]` / `suggest prompt <id>`（建议链路可观测入口，2026-11-09 补；codex / zcode / workbuddy / opencode 四种会话都接线，workbuddy 复用 codex exec 引擎，codex 小会话走 sample 引擎，opencode 走 `opencode run`）、`imagegen generate <提示词> [--out <路径>] [--timeout <秒>]`（2026-11-10 补：经 codex exec 触发内置 image_gen 工具生图，所有 agent 通用，无需 `OPENAI_API_KEY`；生图模型由 Codex 云端自动选择，命令面与实现不绑定任何 gpt-image 版本、无 `--model` 参数；提示词双来源——系统 `%USERPROFILE%\.codex\skills\.system\imagegen\SKILL.md`（尊重 `CODEX_HOME`）在场时由 Codex 自读最新版，缺失时注入 CLI 内嵌固化副本 `src-tauri/src/imagegen_skill/SKILL.md`；产物从 `%USERPROFILE%\.codex\generated_images\<thread_id>\` 复制到 `--out`（默认 `%TEMP%\AgentWatcher\imagegen\`），原件保留；信封透出编排 token 用量 tokenUsage；失败分类 `codex_unavailable` / `codex_timeout` / `codex_auth_failed` / `generation_failed`，未登录有时表现为静默挂起归超时）。会话 ID 是 `provider:自然键` 的确定性拼接，跨次调用稳定。所有按 ID 查询的命令（`session show` / `session usage` / `handoff export` / `suggest`）对 Codex 会话额外接受深链形态 `codex://threads/<uuid>` 与裸 UUID——CLI 命令入口经 `codex_session_key` 统一归一化成 `codex:<uuid>`（2026-11-11 修，此前深链/裸形态会被误报 `session_not_found`），裸 UUID 先按 Codex 解释，查不到时按自然键跨 provider 兜底（2026-11-24 用户拍板：默认窗口扫描复用 + zcode/opencode/workbuddy/antigravity/codex 定向全历史逐个直查；copilot/claude 的窗口外裸键不兜底，用带前缀 ID 或 --active-days 0），返回会话的 id 自带真实 provider 前缀。ChatGPT 云端对话的编号形如 `chatgpt:<uuid>`（`--provider chatgpt`），裸 UUID 不按它兜底，要带前缀写：`session list` 只读本机清单、不联网；`session show chatgpt:<编号> --content` 和 `handoff export chatgpt:<编号>` 会启动一次无窗口的 Chrome、访问一次 ChatGPT，往 `handoff-sources\chatgpt\` 写一个有全部消息和报告的 Markdown，读不了时 `content` 里给 `warning`。
- `suggest` 与 GUI 走同一套生成逻辑（`generate_suggestion_for_session` 按 agent 路由）：`generate` 真实调用该会话所属 agent 的模型并输出 `SessionSuggestion`（`--avoid` 用于「换一个」）；`prompt` 只组装上下文与 v5 提示词，不调模型、不写盘，用来核对 prompt。ID 接受 `codex:<uuid>`、`codex://threads/<uuid>`、裸 uuid 与 `zcode:<id>`；未接线的 provider 返回 `unsupported_provider`，生成失败返回 `generation_failed`（stderr 有分类日志：文件缺失 / 资格校验 / 超时 / 输出无法解析）。`generate` 是**少数会真实产生模型用量的 CLI 命令**，其余命令只读本地数据。
- 全历史扫描并发合并缓存（2026-11-06）：`session list` 带全历史参数（`--active-days 0` 或 `--include-archived`）时走跨进程缓存——同参数调用在 120 秒窗口内只真实扫描一次（`%TEMP%\AgentWatcher\cli-scan-cache\`，独占文件锁 + 原子替换，首个进程扫描、后到进程等锁后直接读缓存；锁等待超 15 分钟或缓存损坏一律降级直扫）。多 agent 并发跑相同全历史查询不会再成倍叠加磁盘 I/O。需要最新数据加 `--no-cache`。默认活跃窗口扫描不走缓存。**锁实现注意（2026-11-10 修）**：Windows 上文件被独占锁定时，再次 `open` 会返回「拒绝访问」——`FileLock::acquire` 若用 `open(...).ok()?` 会把「打不开文件」误判成「等锁超时」而放弃合并，导致竞争进程各自真实扫描。open 失败必须与锁冲突一样按「锁被占」轮询重试。
- 输出契约：全局 `--format json|human`（默认 json）。json 模式一条命令只往 stdout 写一个信封 `{ command, ok, data, error, messages }`（camelCase），失败也走信封；退出码 0 成功 / 1 命令失败（含 ID 不存在）/ 2 用法错误。空结果、未安装 provider 都不是失败。
- 内容分级（隐私边界，任务 agent-cli 拍板）：list 只给卡片级元数据，不含对话文本；show 默认到悬浮预览级；`--content` 才给正文——OpenCode/ZCode 给 transcript 导出路径，ChatGPT 云端对话给导出的 Markdown 路径，其余给最后输入输出节选加原始文件路径。改这条分级必须同步改契约测试里「列表不得含 lastUserMessage/lastAiMessage」的断言。
- 无副作用：CLI 进程启动时调 `set_codex_app_server_disabled(true)`，Codex 会话走本地文件扫描（`~/.codex/sessions`），不拉起常驻 app-server；并清掉自身 stdio 句柄的继承标志（Windows `SetHandleInformation`），防止任何子进程攥住 stdout 管道导致调用方读不到 EOF——这是扫描拉起 codex app-server 时踩过的真实坑（cmd.exe→node→codex 链继承管道写端）。写盘的大类是 `skill install / remove`（只写声明过的技能目录），以及 `show --content` / `handoff export` 碰到 Codex `.jsonl.zst` 归档时往 `<临时目录>\AgentWatcher\handoff-sources\codex\` 写解压副本。读 ChatGPT 云端对话正文的两个命令（`session show chatgpt:<编号> --content`、`handoff export chatgpt:<编号>`）不是纯读：会启动一次无窗口的 Chrome、访问一次 ChatGPT、往 `handoff-sources\chatgpt\` 写一个 Markdown。登录档和 Chrome 的位置可以用环境变量 `AGENTWATCHER_CHATGPT_PROFILE`、`AGENTWATCHER_CHATGPT_CHROME` 指定，没给就按默认顺序找。
- skill 分发：用法文档 `skill/SKILL.md` 以 `include_str!` 内嵌进二进制（`skill.rs`），宿主候选目录表也在这两处（当前 zcode / claude-code / agents / codex / workbuddy / copilot / opencode / antigravity（`~/.gemini/config/skills`，可能与 Gemini CLI 共享）；`~/.workbuddy/skills` 由 dev 的「技能分发覆盖 WorkBuddy 宿主」补齐，2026-11-09 另补了 workbuddy 与 copilot，此前已装在 `~/.workbuddy/skills` 的副本不归 CLI 管）。子命令五个：`install` 覆盖升级、`list` 看状态、`status` 逐宿主给下一步动作并汇总（`none` / `skill install` / `skip`）、`print` 吐出内嵌正文供宿主自行写盘或 diff、`remove` 清理。文档版本号取自 frontmatter 的 `version:` 行（`doc_version()`），`list` / `status` / `print` 都回 `docVersion` + `docBytes`，不要在代码里另写一份版本常量。`skills_doc_commands_resolve_in_clap` 会把文档里出现的每条 `agentwatcher-cli <动词> [<子命令>]` 拿去和 clap 命令树比对；改文档或候选表还要同步 `cli_contract.rs` 的宿主状态断言。自动化测试只经 `--dir` 打临时目录，装真实宿主目录走人工清单。
- 测试：`src-tauri/tests/cli_taxonomy.rs` 锁命令解析（动词、必填参数、全局参数、帮助文本），`src-tauri/tests/cli_contract.rs` 起真实二进制锁信封契约（五键、错误码、退出码、human 不吐信封、列表无正文键）。改 CLI 必跑这两个。

## 持久工作流服务

- 通用实现位于 `src-tauri/src/workflow/`；SQLite 是路线、执行、交付与授权的事实源。具体业务仍归独立插件，零插件应能完整运行。
- `agentwatcher-cli service status|start|stop` 管理本机服务；`workflow apply --file <JSON或->` 收发任务；`workflow snapshot [--project <ID>]` 查询；`workflow guide` 输出内嵌指南。`--workflow-home` 只能用于明确选择独立数据目录，测试必须使用临时目录。
- `service status` 不创建数据、不启动服务；工作流请求按需唤起。普通 session 查询保持只读，不唤起此服务。关闭主窗口收起到托盘，显式退出停止调度，外部施工继续。
- 请求 `schemaVersion/requestId/command/payload`，重复 ID 只能重放完全相同内容。不要绕过服务直接改正式数据库，不要编造 `humanConfirmed`。
- 新测试：`cargo test --manifest-path src-tauri/Cargo.toml --no-default-features --test workflow_contract --test workflow_git --test workflow_codex --test cli_taxonomy --test cli_contract`。运行器真实模型测试会产生用量，只能在隔离仓库中执行。
- AI 主流程使用 `workflow next` 取得动作收件箱、`workflow watch --after <cursor>` 取得事件增量、`workflow apply` 提交状态变化。批准、暂停、退回与下游授权全部走 CLI，UI 不参与。
- **GUI 入口已下线（2026-11-16 用户拍板）**：本阶段以 CLI 跑通闭环为主线，AgentWatcher UI 不再做工作流迭代——标题栏「工作流总控」按钮、只读诊断窗与 `workflow_snapshot` / `workflow_human_action` 两个 tauri command 均已移除（`test:tauri:flow -- workflow` 同步删除），需要时从 git 历史恢复；不要在 UI 上重新加回工作流入口。
- 运行器独立持有 Codex thread；结果不明先核对，禁止盲目重复建会话。`runner.recover` 需要人确认、已知 thread 和已释放的旧运行器锁。备份恢复默认暂停，活动施工未安全停止时拒绝覆盖。

## 不能随便改的标识符

这些是发布合同的一部分，改了的话，已经装了的 Bridge、已经发布的 VSIX 全部会坏。

- Bridge 扩展 ID：`agentwatcher.agentwatcher-vscode-session-bridge`（唯一支持的 ID）。
- Bridge 包名：`agentwatcher-vscode-session-bridge`。
- Bridge 版本：`0.1.12`（与 App 版本独立，只有 Bridge 合同或实现变化时才升级）。
- Bridge 命令命名空间：`agentwatcherSessionBridge.openSession` / `.runCommand` / `.runHandoffCommand`。
- Bridge URI 授权段：`agentwatcher.agentwatcher-vscode-session-bridge`（用在 `vscode://…/open|command|handoff` 里）。
- 历史 ID `safe1`/`safe2`/`safe3`/`safe4`（完整字符串在 `LEGACY_BRIDGE_EXTENSION_IDS`）必须继续被检测和卸载，**不要新增任何 "safe" ID**。
- App 标识符：`com.agentwatcher.desktop`。

## Session 数据源（GUI 仅 Windows；CLI 自 2026-11 起支持 macOS）

扫描逻辑在 `session_watch_roots()` 和各 provider 的 `scan_*_sessions` 里（Copilot / Copilot CLI / Claude / Codex / OpenCode / ZCode / WorkBuddy / Antigravity / ChatGPT 云端对话）。路径经 `user_home()` / `app_data_root()` 两个平台助手解析：Windows 读 `USERPROFILE` / `APPDATA`（返回值与历史版本逐字节一致），macOS 落到 `$HOME` / `~/Library/Application Support`；家目录下 `.codex` / `.claude` / `.local/share/opencode` / `.zcode` / `.workbuddy` / `.gemini/antigravity` 的相对布局两平台一致（macOS 上 Antigravity 一般不存在 → 扫描为空不算错）（opencode 在 macOS 同样用 `~/.local/share/opencode`）。macOS 上 ZCode 一般不存在 → 扫描为空不算错。OpenCode 的 `session` 表 schema 随版本演进（1.2.x 无 `path`/`cost`/`tokens_*` 列），扫描与定向查找按 `pragma_table_info` 探测实际列集构造 SELECT，缺列用 NULL/0 占位（`opencode_session_scan_select`），不要把列名写死回 SQL。

- Copilot Chat：`%APPDATA%\Code\User\workspaceStorage\*\chatSessions\*.jsonl`（也扫 `Code - Insiders`）。
- Copilot 转录覆盖文件（用来判断 waiting/running 状态）：`<workspaceStorage>\<hash>\GitHub.copilot-chat\transcripts\<sessionId>.jsonl`。
- Claude Code：`%USERPROFILE%\.claude\projects\*\*.jsonl`，加上每个项目里的 `sessions-index.json` 拿预索引的 session。Insiders 路径走扩展目录，不是 projects 目录。
- ZCode：`%USERPROFILE%\.zcode\cli\db\db.sqlite`（SQLite，桌面版和 CLI 共用；只读打开，`session` 表的 `directory` 列就是明文 workspace 路径，`message`/`part` 表的 `data` 列是 JSON，schema 与 OpenCode 的 db 同构）。扫描时会过滤 `task_type = 'subagent_child'` 的子会话。
- WorkBuddy：`%USERPROFILE%\.workbuddy\workbuddy.db`（SQLite + WAL，只读打开）出会话清单（跳过 `deleted_at` 非空与 `cwd` 为空的行；`is_playground=1` 的会话默认纳入，可在设置里关闭，CLI 用 `--exclude-playground` 排除）；正文在 `projects\<工作区 slug>\<会话 id>.jsonl`（CodeBuddy 系事件流：message/function_call/function_call_result/reasoning 等，文件名即会话 ID，按文件名通配定位不推导 slug）。文件监听只挂 `projects` 子目录——`~/.workbuddy` 根下有秒级心跳文件，挂根会刷爆防抖。
- Antigravity（Google 的智能体开发平台）：数据根 `%USERPROFILE%\.gemini\antigravity`（注意不是 `%APPDATA%\Antigravity`，那只是 Electron 壳的浏览器缓存）。清单在 `conversation_summaries.db` 的 `conversation_summaries` 表（`conversation_id`/`title`/`workspace_uris`（JSON 数组 file:// URI，解码取第一项做工作区）/`status`（`CASCADE_RUN_STATUS_*`）/`killed`/`last_modified_time`/`parent_conversation_id`；跳过 `killed=1` 与 `parent_conversation_id` 非空的子会话行）；正文在 `conversations\<conversation_id>.db` 的 `steps` 表，`step_payload` 是无 schema 的 protobuf，用裸 wire-format 遍历器按字段号取值（14=用户轮正文 f19.f2、15=模型轮正文 f20.f3 与工具调用 f20.f7 与用量 f9、132=工具调用加结果、17=模型报错、时间戳 f5 秒+纳秒）。文件监听挂 `conversations` 目录与清单库/-wal，不挂根——`daemon`/`presence` 下有秒级状态文件。
- ChatGPT 云端对话（ChatGPT 桌面端 Dot 的对话）：清单在 `~/.codex/sqlite/codex.db` 的 `local_thread_catalog` 表，只存标题和时间，正文在 ChatGPT 那边。这一筛选取行上的 `source_kind = 'chatgpt'`，没有这一列时退到 `local_thread_catalog_hosts.host_kind` 的关联查询；`host_id` 里带着账号和用户标识，一律不往外带。表结构一个半月里装过 8 条迁移，所以按实际有的列拼查询；只读打开，桌面端在写的时候最多等 2 秒。卡片状态取自 `chatgpt_async_status`。文件监听挂 `codex.db` 和它的预写日志。读正文的做法：用登录档无窗口启动 Chrome，开一个标签页停在 `https://chatgpt.com/robots.txt`，让网页自己带着登录请求 `/backend-api/conversation/<编号>`，拿到就关；读不到时分五种情况提醒登录（见「Tauri 命令」）。
- Codex resume/fork 会在 `~/.codex/sessions` 另开一个文件名带 `_<新uuid>` 后缀的 rollout 片段（`session_meta` 仍写原 thread id，ordinal 接续原文件），app-server 的 `thread/list` 会把同一 id 的每个片段各返回一条。`scan_codex_sessions` 对 thread/list 结果按 id 去重、保留 updatedAt 最新的一条；usage 沿片段文件链聚合：事件计数（轮次/工具/模型调用/时长）跨片段求和，token 等累计口径取最新片段。归档会话在 `~/.codex/archived_sessions`（`.jsonl` 与 `.jsonl.zst` 混存，zst 用 ruzstd 解压）；只有 `hideArchived=false` 时才扫这个目录，且全历史列表扫描对 zst 只取头部（尾部解压留给定向查找）。

采样大小（都是 `lib.rs` 里的常量）：JSONL 头读 128 KB，尾读 256 KB，标题采样 240 行，Copilot prompt 扫 16 MB，Claude prompt 扫 8 MB，transcript 扫 2 MB。SQLite provider（OpenCode/ZCode）只采样最近 N 行 message/part（24/32 条），**不读全文**。WorkBuddy 的 db 只取元数据行；正文按尾部 256 KB 采样出状态与预览，token 等用量走全量正文聚合但受 `cached_jsonl_usage_for_path` 的预算与缓存控制（首轮 15 秒、后续每轮 800 毫秒）。Antigravity 的清单库整表读（行数上限 `ANTIGRAVITY_SESSION_SCAN_LIMIT_MAX`=240）；conversations 库顺序读 steps 表（预览文本只取最后 `ANTIGRAVITY_TAIL_STEP_ROWS`=24 步，计数与 token 走全表——payload 是行内小 blob，与 WorkBuddy 全量读 JSONL 同口径）。ChatGPT 云端对话只读会话目录里的元数据行，不读正文。

## 状态机

状态固定三档：`waiting` > `running` > `idle`（用 `status_rank` 排序）。Waiting 不是看文件最后修改时间认的，**必须**是显式的"在问用户问题"才算：

- Copilot `waiting`：当前响应里有没解决的 `questionCarousel`，或者 `vscode_askQuestions` 工具调用还 `!isComplete && !isUsed && !isSkipped`。一旦出现 `modelState.completedAt`、`result`、`followups`、`elapsedMs`，就清掉之前的 waiting 标记。
- Claude `waiting`：`AskUserQuestion` 的 `tool_use` 进到了 `pending_ask_user_question_ids`（还没被同 `tool_use_id` 的 `tool_result` 关掉）。`toolUseResult.answers == []` 或者 `isSkipped` 都会把它清掉。
- ZCode `waiting`：`part` 表里 `tool = "AskUserQuestion"` 且 `state.status = "pending"`（未完成）；`running`：assistant message 没有 `time.completed/finish/error`，或 tool part 的 `state.status` 是 `pending/running`。**状态机的新鲜度用 message/part 内容时间戳，不用 `session.time_updated`**——那个字段是亚秒级心跳，空闲时可能空刷，用它会把空闲会话误判成 running。
- WorkBuddy `waiting`：尾部采样里问题类工具（`AskUserQuestion`/`ask_user_question`/`ask_followup_question`/`pick_location`，名单来自正式包 app.asar 的交互工具集合）的 `function_call` 没有同 `callId` 的 `function_call_result`；`running`：最后一条 assistant message 没有 `completed`/`incomplete` 终态，或普通工具 `function_call` 未闭合。新鲜度用正文事件时间戳（毫秒，数字或数字字符串）。
- Antigravity `waiting`：尾部采样里最后一个模型轮调用了 `ask_question` 工具且其后没有新用户轮（与 Claude/ZCode 的 AskUserQuestion 同构；判定按 protobuf 结构推断，真实样本待人工核对）。`running`：清单 `status` 列是 `CASCADE_RUN_STATUS_RUNNING/BUSY/CANCELING` 且尾部内容时间戳在 10 分钟新鲜窗口内；**状态列会滞留**（实测 429 配额停掉的会话仍标 RUNNING），超窗一律按 idle。新鲜度用 steps 内容时间戳。
- ChatGPT 云端对话：状态直接取清单里的 `chatgpt_async_status`（3、5、6、7 → `running`，4 → `waiting`，其余 `idle`），没有内容时间戳可看，不走下面的新鲜度窗口；列会滞留，过了活跃窗口不再列出。
- `running`：10 分钟内有内容时间戳（`STATUS_RECENT_CONTENT_WINDOW_MS`），或者 3 分钟内有文件修改（`STATUS_RECENT_FILE_WINDOW_MS`），或者 2 小时内有 Running 标记（`STATUS_RUNNING_HINT_WINDOW_MS`）。
- 跳过的回答（`skip` / `skipped` / `跳过` / `no_answer` 等等，定义在 `is_skip_sentinel`）和 AI 模型的废话（`is_ai_model_noise_text`）一律在生成预览时过滤掉，也永远不会让状态机误判。

## 前端怎么和 Rust 配合

`ui/index.html` 是单文件 SPA。`window.__TAURI_INTERNALS__` 不存在时走 mock 模式，存在就动态 `import('@tauri-apps/api/...')`。运行时它会通过 `WebviewWindow` 新建多个 Tauri webview 窗口（`session-preview`、`handoff-panel`、`performance-panel`、`todo-panel`、`chatgpt-record`），并给这些窗口发事件（`agentwatcher-preview-data`、`agentwatcher-handoff-data`、`agentwatcher-runtime-settings`、`agentwatcher-record-data`）。URL 上加 `?preview=1`、`?handoff=1` 或 `?record=1` 会让同一个 HTML 文件直接以预览、接续或完整记录模式启动（body 加 `is-preview-window` / `is-handoff-window` / `is-record-window` class）。

## AgentTask / Watcher UI 约束

- 改 AgentTask 或 Watcher 的按钮、状态卡片、详情面板时，必须同时检查中文/英文、dark/light；按钮配色按功能角色和当前状态主题色统一分配，不能只给当前截图里的一种语言或主题打补丁。
- 改任何 Tauri 窗口、真实点击、悬浮预览、handoff、性能面板、todo 面板、AgentTask/Watcher 切换、OpenCode/ZCode/WorkBuddy/ChatGPT 会话卡片、窗口尺寸或主题/语言交互时，必须跑 `npm run test:tauri:smoke`，或者至少跑对应的 `npm run test:tauri:flow -- <流程名>`。
- `npm run dev:ui` 只能做浏览器预览，不算真实交互验收。真实验收必须通过 WebView2 CDP 连接到 Tauri dev 版，并确认 `window.__TAURI_INTERNALS__ === true`。
- 不要问用户“要 dev 还是 debug”。本项目里对 agent 的默认动作是：先用 `npm run dev`，再跑 `npm run test:tauri:*`；测试脚本会自动附着当前 dev 的 CDP，或者在没有 dev 时拉起自己的真实 Tauri 壳。
- 不要优先使用 Windows UI Automation、坐标点击或截图猜测。只有 WebView2 CDP 不可用时，才把这些当人工兜底，并在结果里写清楚。
- 真实交互测试的输出在 `.tmp/tauri-realtest/<时间>/result.json`，最近一次结果在 `.tmp/tauri-realtest/latest-result.json`，截图也在同一目录。测试 CLI 的控制台输出和 JSON 字段面向本项目默认使用中文。

## 隐私和契约约束（代码里强制）

- Session Preview 的正文**只能**通过 Tauri 事件传，绝不能写 `localStorage`（localStorage 里只准存尺寸，对应 key 是 `agentwatcher.sessionPreviewSize`）。
- ChatGPT 完整记录的正文和悬浮预览里的摘要同样**只能**经 Tauri 事件传、只留在内存里，绝不能写 `localStorage`（设置里只存开关、登录档目录和 Chrome 的位置）。读云端对话只走用户自己登录的 Chrome 登录档：不读、不复制登录档里的 Cookie 和令牌，令牌只在网页内部用；只读，不往任何对话里发消息。清单里的 `host_id` 带账号和用户标识，不进卡片、命令行输出和日志。
- Handoff ack 文件**只接受**写在 `<系统临时目录>\AgentWatcher\handoff-acks\` 下面。Bridge 那边硬性校验 `path.resolve(ackPath).startsWith(path.resolve(os.tmpdir()) + 'AgentWatcher' + sep)`。
- 接续 prompt 现在是走剪贴板的（Bridge 用 `vscode.env.clipboard.readText()` 读）。不走剪贴板的通道是 Future，不阻塞发版。

## 怎么测

- Rust 单元测试在 `lib.rs` 文件末尾，覆盖了 Bridge 版本管理、状态转换、transcript 覆盖、工作区身份（UGA 分支、通用插件根、路径归一化）和预览文本提取。ChatGPT 云端对话的测试在 `chatgpt_transcript.rs`、`chatgpt_catalog.rs`、`chatgpt_browser.rs` 三个文件各自的 `tests` 模块里。跑：`cargo test --manifest-path src-tauri/Cargo.toml`。
- CLI 分类学与契约测试：`cargo test --manifest-path src-tauri/Cargo.toml --test cli_taxonomy --test cli_contract`。改 `src-tauri/src/bin/agentwatcher-cli/` 或三个 pub 扫描入口时必跑。
- 真实 Tauri UI 冒烟测试：`npm run test:tauri:smoke`。它会优先附着 `npm run dev` 写出的 `.tmp/tauri-dev-runtime.json`，用 Playwright 通过 WebView2 CDP 操作真实桌面窗口，覆盖主窗口、AgentTask 切换、性能诊断窗口和接续面板识别；如果没有 dev，脚本会自己启动真实 Tauri 壳。
- 指定真实 UI 流程：`npm run test:tauri:flow -- 任务面板`、`npm run test:tauri:flow -- 性能面板`、`npm run test:tauri:flow -- 接续面板`、`npm run test:tauri:flow -- opencode-session`、`npm run test:tauri:flow -- zcode-session`、`npm run test:tauri:flow -- workbuddy-session`、`npm run test:tauri:flow -- antigravity-session`、`npm run test:tauri:flow -- chatgpt-session`、`npm run test:tauri:flow -- 打包`。改 OpenCode/ZCode/WorkBuddy/Antigravity/ChatGPT provider、卡片打开、handoff/AgentTask 派发目标时，必须跑对应 provider 的 session 流程，不能退回“手动点一下”。
- `.tmp/bridge-handoff-routing-test.cjs` 是 Node 写的测试，伪造 `vscode` 模块，验证 Bridge 命令路由（`agents` / `code-chat` / `claude-panel` 三种），包括 `claude-vscode.editor.open` 走剪贴板那条路径和 `safe1` 风格的兜底。它还顺带测了 `AGENTWATCHER_TARGET_BOUND_SENTINEL` 这个 Copilot 目标的正常路径。
- 人工验收清单在 `docs/retrospectives/`：VSIX 必须叫 `agentwatcher-bridge-0.1.12.vsix`；`code --list-extensions | findstr agentwatcher` 应该只显示稳定 ID，不准出现 `safe1..4`；每次发版的 SHA256 要写进 `CHANGELOG.md`。

## 打包时容易踩的坑

- Tauri 编出来的 exe 叫 `agentwatcher.exe`（小写），`scripts/package-exe.mjs` 会拷一份重命名为 `AgentWatcher.exe`，这个过程会先用 `rcedit` 把图标塞进 exe。
- 最终的 exe 里必须嵌全 15 个图标尺寸（`scripts/package-exe.mjs` 会重新解析 PE 资源目录，少任何一个尺寸就报错）：16、20、24、30、32、36、40、48、60、64、72、80、96、128、256。
- `rcedit` 是 `package.json` 里的 devDependency（`package-exe.mjs` 会用）。
- 发布 zip 名字用根目录 `package.json` 里的 version，把不合规字符 `[^a-zA-Z0-9._-]` 替换成 `_`。
- `npm run package:exe` 会删掉 `artifacts/` 下面所有老的 `AgentWatcher-v*-windows-x64{,.zip}`，只留当前版本的 `artifacts/AgentWatcher/` 暂存目录。

## 版本号规则

- App 版本和 Bridge 版本**完全独立**。v0.1.x 的热修发布会直接覆盖上一个同 minor 的 `AgentWatcher-v<minor>-windows-x64.zip`，不会让用户看到 App 版本号往前跳。
- `CHANGELOG.md` 里要写发布的 zip 名字和对应的 SHA256。每次 `npm run package:exe` 跑完产物变了，要顺手同步过去。

## 发布规范

按这个顺序走，不要只打个包就说发布好了。

- 发布起点边界要求：验收范围必须从上一次发布 commit（本仓库用 `git tag` 指向的最近发布 tag）到当前 `HEAD`，所有 `git diff --name-only <tag>..HEAD` 涉及文件都要逐项复核。

1. 先定范围和版本。
	- 先说清楚这次是“新版本”还是“原地热修”。没明确要新版本，就别随手把 `0.1.2` 改成 `0.1.3`。
	- 对齐 App 版本、Bridge 版本、Git tag、zip 名、CHANGELOG。App 版本看 `package.json`、`src-tauri/Cargo.toml`、`src-tauri/tauri.conf.json`；Bridge 版本看 `vscode-agentwatcher-bridge/package.json`。
	- Bridge ID 不能拿来破缓存。`agentwatcher.agentwatcher-vscode-session-bridge` 是唯一发布 ID；`safe1` 到 `safe4` 只准当历史垃圾清理，不准再打进发布包。

2. 先清文档和旧口径。
	- 发布前同步 `README.md`、`CHANGELOG.md`、`vscode-agentwatcher-bridge/README.md`、`TODO.md`，必要时看 `DESIGN.md` 和 `AGENTS.md`。
	- 搜旧版本号、旧 Bridge ID、`safe*`、旧命令名、旧路径、过时注释。对应 `README/TODO/AGENTS/CHANGELOG/Bridge README` 与实现注释要保持口径一致。能改准就改准，不能闭环就写到 Future / Known Issues，别装作完成。
	- `CHANGELOG.md` 必须写最终 zip 名和 SHA256；每次重打包，SHA 都要重算。

3. 让“专家组”按角色过一遍。
	- Release 看版本、tag、zip、SHA、Release Note。
	- Bridge 看 VSIX、extension ID、package name、command namespace、安装/清理/重复安装。
	- UI 看中文/英文、dark/light、横版/竖版、always-on-top、主窗口、Session Preview、Handoff Panel。
	- Docs 看 README/CHANGELOG/TODO/Bridge README 有没有互相打架。
	- Privacy/Security 看 preview 正文、剪贴板、临时文件、Bridge command whitelist。
	- QA 看从发布目录启动、点击 session、右键 handoff、失败提示。

4. 做 code review 和 code simplify。
	- 专门看发布风险：Bridge 安装清理、session 跳转、handoff ack、i18n/theme 同步、隐私边界、错误提示。
	- 删临时调试、硬编码本机路径、废弃 fallback、重复状态判断、过时注释。临发布前不要做大重构。
	- 构建通过不等于 review 通过，最终 zip 正确也不等于用户流程正确。

5. 做 UI 人工验收。
	- 中文和英文都点一遍；dark 和 light 都点一遍；横版和竖版都点一遍。
	- 主窗口、Session Preview、Handoff Panel 都要看语言、主题、布局、置顶设置是否同步。
	- 看长 workspace 名、长错误、长按钮文案、滚动、右键菜单、preview/handoff 是否重叠或溢出。
	- DPI 100% / 125% / 150% 能测就测；8 小时长跑没测就写“未测”，别写成已完成。

6. 跑自动化并打包。
	- 至少跑：`cargo test --manifest-path src-tauri/Cargo.toml`、`node --check vscode-agentwatcher-bridge\extension.js`、`node .tmp\bridge-handoff-routing-test.cjs`、`git diff --check`、`npm run package:exe`。
	- UI 变动明显时再跑 `npm run build:ui`；发布包必须用 `npm run package:exe` 生成。

7. 只认最终 artifact，不只认源码。
	- 检查 `artifacts/AgentWatcher/AgentWatcher.exe`、最终 zip、zip 里的 `vscode-agentwatcher-bridge/package.json`、VSIX 文件名和 SHA256。
	- VSIX 要重复安装两次：`code --install-extension artifacts\AgentWatcher\vscode-agentwatcher-bridge\agentwatcher-bridge-0.1.12.vsix --force`。
	- 装完 `code --list-extensions --show-versions | findstr agentwatcher` 只能看到 `agentwatcher.agentwatcher-vscode-session-bridge@0.1.12`，不能有任何 `safe*`。
	- 从 `artifacts/AgentWatcher/AgentWatcher.exe` 启动，确认不依赖源码目录。

8. 发布和 Release Note。
	- Release Note 跟旧版本格式一致：标题用 `AgentWatcher vX Windows 发布版`，正文用中文，保留 `主要更新`、`发布包`、`压缩包内容`、`验证记录`。
	- 如果是原地替换 GitHub Release，先确认旧 asset 下载量很低或为 0；替换后用 `gh release view` 核对 asset digest 和本地 SHA256 一样。

9. 发布后回看。
	- 再看 GitHub 页面、远端 tag、release asset、下载包 digest、本地 `git status`。
	- `artifacts/`、`ui-dist/`、`target/`、VSIX、`.tmp/` 不能混进提交。
	- 没测过的东西不要写成“已完成”。`docs/` 和 AGENTS 这种辅助文档默认不跟代码一起提交；用户明确要加再加。

## 分支和提交

- 当前分支是 `dev`。最近的提交都是 Conventional Commits（`fix(bridge): …`、`feat(handoff): …`、`chore(release): …`）。
- `node_modules/`、`ui-dist/`、`src-tauri/target/`、`src-tauri/gen/`、`artifacts/`、`vscode-agentwatcher-bridge/*.vsix`、`.tmp/` 都不能提交，都在 git 忽略里。`docs/` 目录也没被跟踪，要加进去得先问用户。
