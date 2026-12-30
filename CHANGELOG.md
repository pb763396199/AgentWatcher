# Changelog

## v0.1.14 - 2026-12-30

- **新增 Google Flow 零拷贝创意工作室 CLI 管线（`agentwatcher-cli flow`）**：抽出共享底盘 `src-tauri/src/web_chrome/` 并新增独立模块 `src-tauri/src/web_flow/`（纯 Rust、零 GUI / Antigravity / MCP / Node 依赖），经共享本机 Chrome CDP 转发层直接驱动已登录的 Google Flow（Ultra 独立点数池）：
  - `flow connect` / `disconnect`：与 `gemini connect` 共用同一条已授权 Chrome WebSocket 连接。
  - `flow status [--account <n>]`：只读探测多账号 `/u/<n>/`、登录态、默认复用项目、官方精确剩余点数与重置时间（0 点数）。
  - `flow image`：直连 `/image` 模式（跳过对话智能体），支持 Nano Banana 3 / 2.1 / 2 Lite、最多 14 张 `--ref` 零拷贝参考图直传（含首次版权弹窗自动确认与选择器逐项挂载）、1K / 2K / 4K（含详情页 4K 下载菜单回退）、trusted CDP 点击提交与原生 `Browser.setDownloadBehavior` 二进制零拷贝落盘。
  - `flow video`：支持 `/video`（Omni 1.2 Flash / Veo 3.1 Lite / `--ref`）与首尾帧自动切换 `/animate`（`--first-frame` / `--last-frame`）；默认 `--count 1` 防双倍扣点，内置 `--dry-run`（0 点数预检）与 `--max-credits <n>` 预算护栏，扣费命令绝不自动重试。
- **根治 Chrome 反复弹「允许远程调试」与跨宿主桥接隔离**：
  - 将 `web_chrome/bridge.rs` 重构为纯无状态原始 CDP 帧中继协议 v2（`op: "cdp.session"`，剥离全部 Gemini / Flow 业务逻辑），后续升级或重编译 CLI 无需重启已授权连接；独立 CLI 桥接启动时加文件锁防并发重复弹窗、复制到 `web-chrome\runtime\<sha>\` 不可变路径避免 Windows 锁文件，并优先 `CREATE_BREAKAWAY_FROM_JOB` 脱离父终端 Job Object。
  - **跨宿主共享与按需自启**：`bridge.json` 统一迁至 `%LOCALAPPDATA%\AgentWatcher\web-chrome\bridge.json`（向后兼容旧 `%TEMP%`），修复 Orca 等覆写 `%TEMP%` 的隔离宿主读不到桥接的问题；桌面端未启动时，`agentwatcher-cli` 执行 `gemini` / `flow` 命令会自动按需拉起独立常驻 CLI 桥接，彻底不依赖桌面端运行。
  - 将该纯中继守护内置进 `AgentWatcher.exe` 桌面端（启动自动挂载、退出自动清理），内置防打扰退避（用户拒绝/超时或显式 `disconnect` 后不再对同一 Chrome 实例反复弹框）；通过 `AGENTWATCHER_DISABLE_EMBEDDED_CHROME_RELAY=1` 供隔离自动化测试静默运行。
- **根治连续调用多开新页签与垃圾项目堆积**：
  - 新增持久化状态 `src-tauri/src/web_chrome/state.rs`（`%LOCALAPPDATA%\AgentWatcher\web-chrome\state.json`），固定复用单个工作页签 ID 与默认 Google Flow 项目（首次自动命名为 `AgentWatcher Studio`）。
  - Google Flow 优先接管已开页签或原地复用固定工作页签；Gemini 非 `--temporary` 调用原地复用固定后台页签（`Page.navigate`），`--temporary` 隐私对话仍保持用完即关。
- **网页端开销账本 & 额度观测（CLI + 桌面端 UI）**：
  - 新增 `src-tauri/src/web_chrome/ledger.rs`（`%LOCALAPPDATA%\AgentWatcher\web-usage\ledger.jsonl` 与 `quota-snapshot.json`）：Google Flow 精确记录官方剩余点数、重置时间与生成前后实测净扣 `creditsDelta`；Gemini 网页端诚实记录真实请求计数、按模型/模式分布、估算输入/输出与替主控省下的本地 Token，以及捕获到的页面限额提醒。
  - 新增只读 CLI 命令 `agentwatcher-cli gemini usage [--days <n>]` 与 `agentwatcher-cli flow usage [--days <n>]`，内嵌用法技能升至 **v12**（明确不依赖桌面端，按需自启独立 CLI 桥接）。
  - 桌面端 UI（[ui/index.html](ui/index.html)）新增主窗口底栏 Chrome 桥接状态胶囊、设置面板「Chrome Web 桥接」状态与一键重连，以及性能诊断窗口「Web 额度池（近 7 天）」卡片（中英双语、明暗双主题），接入后端 Tauri 命令 `get_chrome_bridge_status`、`reconnect_chrome_bridge`、`get_web_usage_summary`。
- **扩展真实桌面壳与 Mock-CDP 测试工具**：
  - 新增 `src-tauri/tests/web_flow_integration.rs` 及真实二进制跨 `%TEMP%` 自动起桥接契约测试 `json_gemini_status_auto_starts_cli_bridge_and_reuses_across_different_temp_dirs`，并在 `web_gemini_integration.rs` 中补充纯 CDP 中继 v2、零多开页签复用与账本落盘验证。
  - `tools/tauri-realtest/cli.mjs` 新增 `web-quota`（`额度池` / `chrome-bridge`）真实 Tauri WebView2 交互流程，并在 `performance` 流程中校验 `#perfWebQuotaCard` 渲染与零页面报错。

发布包：`AgentWatcher-v0.1.14-windows-x64.zip`

SHA256：`DAD6BD4DCD2A4FDF7CC1C12CC701CB8A1C3E6706245B3F50A9281308AD99CFF9`

验证：`cargo check --no-default-features --bin agentwatcher-cli` 通过；`cargo check --bin agentwatcher` 通过；`cargo test --no-default-features --lib`（213 通过、2 ignored）与 `--test web_gemini_integration --test web_flow_integration --test cli_taxonomy --test cli_contract`（4 + 3 + 24 + 20 全绿，含跨 `%TEMP%` 自动拉起常驻桥接契约测试）通过；`node --check vscode-agentwatcher-bridge\extension.js` 与 `node .tmp\bridge-handoff-routing-test.cjs` 通过；`npm run test:tauri:flow -- smoke web-quota --isolated-runtime` 与 `performance web-quota --isolated-runtime`（真实 Tauri WebView2 壳，0 页面错误，并目视核验主窗口、设置面板与性能诊断窗口截图）通过；`npm run package:exe` 打包通过，随包 `agentwatcher-cli.exe` 实测 `0.1.14` 且内嵌 `docVersion 12`（7 个已装 AI 宿主全部升级完成）；真机 Chrome 实测覆写 `%TEMP%` 模拟 Orca 隔离环境仍命中 `bridge(...)` 零弹窗，Google Flow `/image` 零参考图与 3 张 `--ref` 实图生成 2K（`2720×1530`）0 点数落盘通过。已知限制：Bridge 版本保持独立 `0.1.12`。

## v0.1.13 - 2026-12-28

- **新增零双倍 Token 的 Chrome 网页端 Gemini CLI 管线（`agentwatcher-cli gemini`）**：纯 Rust 独立模块 `src-tauri/src/web_gemini/`（基于开源 `tungstenite` 0.30，无 GUI / Antigravity / MCP / Node 依赖），任何终端或 AI 助手（Codex / Claude Code / OpenCode / ZCode / WorkBuddy / Antigravity）均可直接调用本机已登录 Chrome 的网页端 Gemini（如 Google AI Ultra 独立网页额度）：
  - `gemini connect` / `disconnect`：常驻复用单条已授权 Chrome DevTools WebSocket 连接（25s 心跳保活、回环随机 token 常量时间鉴权、有界帧读取、Chrome 关闭自动退出）；首次在 `DevToolsActivePort` 握手等待 >350 ms 时自动按进程名 `chrome.exe` 将 Chrome 恢复并拉至前台（macOS 走 `osascript`；可通过 `AGENTWATCHER_CHROME_NO_FOCUS=1` 关闭），全天只需点一次「允许」，后续调用零弹窗、零抢焦点。
  - `gemini status`：只读探测本机 Chrome 远程调试连通性、登录状态与已打开的 Gemini 标签页，不消耗额度。
  - `gemini pack --dir <目录>`：纯本地源码分卷打包与凭据泄露预检（Git 仓库复用 `git ls-files --exclude-standard`、跳过二进制与构建目录、单卷 100 MB 硬上限、默认拦截疑似 API Key / 私钥 / 会话 Cookie，`--allow-secrets` 可显式放行）。
  - `gemini ask`：支持位置提示词或 `--prompt-file -`（stdin）、`--file`（≤10 个附件，含图片与文档）与 `--dir` 自动打包经原生 CDP `DOM.setFileInputFiles` 零拷贝直传（自动打包临时目录用完即删）；支持 `--model carbon|neon|helium|auto`、`--think low|medium|high`、`--mode chat|canvas|deep-research`、`--temporary`、`--conversation <链接或ID>` 续聊复用标签页；内置 `--stall-timeout` 假死看门狗与页面错误横幅/上传拒绝快失败，检测登录页或 CAPTCHA 立即中止绝不绕过；通过页内拦截 `navigator.clipboard.write` 抓取 100% 原始 Markdown 直接写盘 `--out`（零污染系统剪贴板），stdout 默认仅输出精简元信息与标题目录信封（零双倍 Token，需内联正文时显式传 `--stdout-content`）。
- **内嵌用法技能升至 v9**：[SKILL.md](src-tauri/src/bin/agentwatcher-cli/skill/SKILL.md) 与 [README.md](README.md) 同步补齐 `gemini connect/disconnect/status/pack/ask` 命令表、零双倍 Token 协作流程与失败码；`agentwatcher-cli skill install` 可一键刷新本机全部已安装 AI 宿主。
- **包含自 `v0.1.12` 标签以来的增量提交**：会话卡片右键「复制会话 ID」、跨机器读取指南、技能文档 v8 与 clap→文档反向契约门禁（此前曾作为 v0.1.12 原地热修发布，本次正式并入 `v0.1.13` 独立版本标签）。
- **新增进程内 Mock Chrome CDP 集成测试套件**（`src-tauri/tests/web_gemini_integration.rs`）：真实本地 TCP + RFC 6455 WebSocket 覆盖 Ping/Pong、HTTP `/json/version` 发现、桥接鉴权/生命周期/零拷贝落盘/临时包回收，以及 `not_logged_in` / `captcha_blocked` / `error_banner` / `stream_stalled` / `generation_timeout` 跨桥接错误码保真与自动点停止。

发布包：`AgentWatcher-v0.1.13-windows-x64.zip`

SHA256：`8C0E38A47553367AE0432CE785477A09DB01B887C4EAAFA864D881774CF72711`

验证：`cargo check --no-default-features --bin agentwatcher-cli` 通过；`cargo test --manifest-path src-tauri/Cargo.toml`（lib 207 + CLI 分类学 23 + CLI 契约 17 + web_gemini Mock CDP 集成 4 + workflow 契约 12 + workflow_git 1 全绿；`workflow_codex` 真实模型用例未重跑——本版本未动工作流引擎代码）；`npm run test:tauri:smoke`（附着真实桌面 dev CDP 9223）通过；Bridge 语法检查与 handoff 路由测试通过；`git diff --check` 通过；`npm run package:exe` 打包通过；最终 VSIX 重复安装两次仅稳定 ID `agentwatcher.agentwatcher-vscode-session-bridge@0.1.12`（无任何 `safe*`）；发布目录 `AgentWatcher.exe` 独立启动实证通过；随包 `agentwatcher-cli.exe` 实测 `0.1.13` 且内嵌 `docVersion 9`；真机 Chrome 端到端实测 `gemini connect`（含自动拉起前台）→ `gemini status`（零弹窗）→ `gemini ask --dir --model carbon --out`（零拷贝源码直传与原始 Markdown 落盘）通过。已知限制：Bridge 版本保持独立 `0.1.12`；四组合（中英文×明暗）人工目视验收本版未重跑（前端 UI 未改动）。

## v0.1.12 - 2026-11-23

- 【2026-11-30 热修，原地覆盖本 zip】session 卡片右键新增「复制会话 ID」：复制 `provider:自然键` 完整会话 ID 到剪贴板，中英文案齐全（复制会话 ID / 已复制会话 ID），剪贴板失败时 toast 兜底显示完整 ID；右键菜单高度随新增菜单项自适应（160→194）。技能文档升 v8：补上 imagegen 生成图片章节（`imagegen generate` 命令 2026-11-10 就上线，但技能文档任何版本都没记载过，宿主 agent 只能靠 `--help` 自行发现——真实踩坑：一个会话按旧文档绕了两条弯路才找到命令）；同时补齐 `service status/start/stop`、`workflow plugin/restore`、`skill status/print/remove` 等有命令没文档的条目；新增 clap→文档反向契约测试（公开子命令必须写进技能文档，防再腐烂）。README 的 CLI 命令表同步补齐 suggest/imagegen/workflow/service/install-cli。随包 `agentwatcher-cli.exe` 实测内嵌 docVersion 8。
- 【2026-11-24 热修，原地覆盖本 zip】修 CLI 裸自然键查不到非 Codex 会话的问题（用户拍板：裸 UUID 也要能查）：`session show/usage`、`handoff export`、`suggest` 等按 ID 查询的命令，在 provider 前缀精确查与 Codex 归一化解释都落空后，按自然键兜底——先复用默认窗口扫描（近 7 天，零额外扫描），再对 zcode/opencode/workbuddy/antigravity/codex 逐个走定向全历史查找（索引直查）。典型场景：Antigravity 会话 `ffc7544b-…` 裸查原先报 session_not_found，现在命中并返回 `antigravity:ffc7544b-…`；release 构建实测 5.5 秒（即默认窗口扫描本身的成本）。copilot/claude 的窗口外裸键不在兜底档，not_found 文案同步提示前缀形态。
- 新增第 8 个会话 provider `antigravity`（徽标 AG）：接入 Google Antigravity 桌面端本机数据（`~/.gemini/antigravity`：`conversation_summaries.db` 会话清单 + `conversations/<会话id>.db` 正文）。正文 `steps.step_payload` 是无 schema 的 protobuf，宿主用自研裸 wire-format 遍历器按字段号取值（不引 schema 依赖，字段错位时该项降级为 null 不崩）：状态卡片（waiting=尾部 `ask_question` 未闭合、running=清单 `CASCADE_RUN_STATUS_RUNNING/BUSY/CANCELING` 且内容时间戳 10 分钟内——状态列会滞留，429 停掉的会话实测仍标 RUNNING，超窗按 idle）、悬浮预览（用户/AI 正文）、用量（轮次/模型调用/工具调用全量计数 + token 桶累加 + topTools）、`get_session_usage_detail` 懒加载。官方无会话级深链（`antigravity://` 只用于登录回调），点击返回明确提示（ZCode 同款口径）；接续照 ZCode 强口径导出可读 Markdown 到 `handoff-sources\antigravity\`（正文库是 protobuf 二进制不能直读）；打包带 conversations 库原件与清单行 JSON。CLI：`session list/show/usage` 同步支持（`--provider antigravity`、`antigravity:<会话id>`），技能分发宿主表新增 `~/.gemini/config/skills`。跳过 `killed=1` 与 `parent_conversation_id` 非空的子会话；未装 Antigravity 的机器零工作。
- 下线 GUI 的工作流总控入口（用户拍板：本阶段以 CLI 跑通闭环为主线，UI 不再做工作流迭代）：移除标题栏「工作流总控」按钮、只读诊断窗（`ui/index.html`）与 `workflow_snapshot` / `workflow_human_action` 两个 tauri command 及其注册；`test:tauri:flow -- workflow` 真实桌面流程同步删除。workflow 服务与全部 CLI 命令不受影响，需要 UI 时从 git 历史恢复。
- 持久工作流服务：SQLite 作为路线、执行、交付与授权的事实源（`src-tauri/src/workflow/`），CLI 新增 `workflow apply/snapshot/guide/next/watch` 与 `service status|start|stop`，技能文档升 v5，GUI 增只读工作流窗；通用实现零插件可运行，具体业务归独立插件。
- 新增 `install-cli` 子命令，修 macOS 上 CLI 不在 PATH、技能裸命令调不到的问题（实测用户交互 PATH 常不含 `~/.local/bin`，曾需手动写 PATH 兜底）：默认复制自身到 `~/.agentwatcher/bin` 并**自动幂等写 shell rc**（`~/.zshrc → ~/.zprofile → ~/.bashrc → ~/.profile`，已含该目录则跳过；`AGENTWATCHER_CLI_BIN` 可覆盖目录；Windows 不动注册表给系统设置指引）。`skill install` 收尾检测 PATH 无 CLI 时输出 install-cli 提示；技能文档升 v6：定位指引补 Unix 候选路径与 install-cli 建议。Mac 实测：装后新开 shell 裸命令直达 `~/.agentwatcher/bin`，重跑不重复写 rc。
- 修 macOS 会话卡片不显示 Codex 会话名称、按名称搜索搜不到的问题：会话名称（Codex 桌面端生成的 thread name，Windows GUI 经 app-server `/name` 获取）持久化在 `~/.codex/state_5.sqlite` 的 `threads.name` 列；文件扫描分支此前不读这个库，标题全落到 prompt 兜底。现在文件扫描按 thread id 融合 `threads.name` 作为标题（与 app-server 分支同源同口径，无名称时退回 prompt 标题），带 10s 进程内缓存避免逐文件重开库；无 CLI 平台（macOS）的卡片标题与搜索恢复官方命名，Windows 的 CLI 文件扫描同样受益。
- 修 macOS 会话标题全是原始 prompt 的问题（两个叠加根因）：
  - Mac 上没有独立 codex CLI，GUI/CLI 全走 rollout 文件扫描；文件扫描的注入过滤器只认 4 种旧形态，Codex 桌面端新版塞进 user 轮的 `<external_browser_tabs>`、`<codex_internal_context>`、`<skills_instructions>`、`<multi_agent_*>` 等命名空间注入块全部漏过、顶成了标题。过滤器名单按 2026-11 双端 rollout 实测频次扩充到 18 项（`CODEX_CONTEXT_INJECTION_PREFIXES`），标题/首条消息/最新预览共用同一过滤。
  - 超长 prompt 兜底标题被 80 字硬截成半句话。新规则：超过 40 字符的标题在第一个不早于 12 字的句读（中英文标点，不含空格）处收口并剥掉尾部标点；无句读的长串（URL 等）保持原样。
  - 单测覆盖：注入名单正/反例（真实用户贴的 `<html>`/`<class` 代码不误杀）与句读收口；lib 179 全绿，CLI 分类 19 + 契约 13 与真实 Tauri smoke 通过。
- GUI（Tauri 桌面壳）移植 macOS：`cargo check --features gui` 在 macOS 零错误零警告，`npm run dev` 起真窗口，`tauri build` 产出未签名 `AgentWatcher.app` 与 aarch64 `.dmg`（本机侧载可用，未做签名/公证）。
  - 运行时等价：URL scheme 深链（vscode://、workbuddy://、codex thread）macOS 走 `open`（原 rundll32）；opencode-cli handoff 的可见终端走 osascript `tell application "Terminal" do script`；会话打包的文件剪贴板走 osascript `POSIX file`（Finder 可 Cmd+V，失败仍回退 reveal）。Windows 行为不变。
  - 透明无边框窗口在 macOS 启用 `macos-private-api`（tauri.conf.json `app.macOSPrivateApi` + Cargo feature 对齐声明）。
  - 图标：`generate-icons` 同一 GDI+ 路径追加输出 1024 PNG 源图，`tauri icon` 生成 `icon.icns`，`bundle.icon` 补全（Windows 手绘 15 尺寸 ico 保持不变）。
  - 性能诊断面板 macOS v1 空列表降级（进程采样维持 Windows 专属）；`windows-sys` 显式声明 `Win32_Security` feature（不再依赖传递 feature union）。
  - 验证：macOS（M1 Pro）dev 窗口与 .app 启动均经 CGWindowList 确认在屏；Windows 侧 lib 177 + CLI 分类 19 + 契约 13 + 真实 Tauri smoke 全绿。macOS 无 CDP，像素级效果留人工验收。
- AgentWatcher 技能装入 Mac 上的 ChatGPT：ChatGPT 桌面版（26.x）内嵌 Codex Framework，读 `~/.codex/skills/`（并参考 `~/.agents/skills`）；`agentwatcher-cli skill install` 已把 SKILL.md v3 装入 Mac 的 `~/.codex`、`~/.agents`、`~/.workbuddy` 三处宿主目录。
- agentwatcher-cli 移植 macOS（第一步，GUI 仍为 Windows 专属）：
  - Cargo 结构跨平台化：`winreg` / `windows-sys` / `junction` 移入 `cfg(windows)` 目标依赖，新增 Unix 侧 `libc`；Tauri GUI 壳挂到 `gui` feature（默认开启，Windows 发布链路不变）。macOS 用 `cargo build --manifest-path src-tauri/Cargo.toml --no-default-features --bin agentwatcher-cli` 构建 headless CLI，不要求 ui-dist 前端产物；`cargo check --no-default-features` 同时成为「CLI 永不依赖 GUI」的回归门。
  - 数据源路径跨平台：`USERPROFILE` → `$HOME`、`APPDATA` → `~/Library/Application Support`（VS Code 用户数据、AgentWatcher 自身状态共用该根）；`.codex` / `.claude` / `.local/share/opencode` / `.zcode` / `.workbuddy` 相对布局各平台一致。Windows 侧路径解析优先级不变，返回值与历史版本逐字节一致。
  - Unix 真实现替换桩：CLI 全历史扫描的跨进程缓存锁用 `flock(LOCK_EX|LOCK_NB)` 对齐 Windows `LockFileEx` 语义；app-server / codex exec 子进程树用独立进程组（`process_group(0)` + `kill(-pgid)`）对齐 Job Object kill-on-close；opencode server 端口探测用 `lsof` + `pgrep`（Windows 保持 `netstat.exe` + ToolHelp）。
  - CLI 发现层补 macOS 候选：codex / opencode / node / VS Code code 的 `/opt/homebrew`、`/usr/local`、`~/.npm-global`、`/Applications/Visual Studio Code.app` 包内 bin，沿用「逐个 `--version` 实测才认」。
  - OpenCode `session` 表 schema 容忍层：1.2.x → 1.19.x 陆续加的 `path` / `cost` / `tokens_*` 列按实际列集构造 SELECT，老库（或装了新版但尚未启动迁移的库）缺列用 NULL / 0 占位，扫描不再整体失败；sqlite 打开 / prepare / 行读取失败输出分类 stderr 日志（此前静默返回空列表无处排查）。
  - 验证：Windows `cargo test` 全量（lib 177 + cli 分类 19 + 契约 13）与 `npm run test:tauri:smoke` 通过；macOS（arm64, 27.2）`cargo test --no-default-features` 全绿（lib 171 + CLI 40，另有 6 个 Windows 专属测试按平台门控），真实数据源冒烟覆盖 codex / opencode / workbuddy 的 list / show / usage / handoff export，flock 并发合并经时间戳实证生效。
- 新增「自动回复」：会话停止工作后，程序自动生成一条回复并发回会话。
  - 与 ZCode 的「自动作答」是两件独立的事——自动作答只在 AskUserQuestion 的结构化选项里挑一个（限 ZCode），自动回复是把生成的建议原文发回会话，适用于所有有发送通道的 agent。
  - 开关按会话（卡片右键「自动回复此会话」，`set_auto_reply` / `get_auto_reply`），只有用户显式开启的会话才生效，默认全关。
  - 触发条件是「会话真的停过工」：`running` 或 `waiting` 转 `idle`。冷启动首见的 idle 不算——那不是刚干完活，是程序刚开机。
  - 链路：扫描识别状态转换 → 后台线程用**会话自己的 agent** 生成建议（不跨引擎，回复风格不能跑偏）→ 复核指纹仍然新鲜（会话可能又前进了）→ 按 provider 路由到 codex / zcode / opencode 的发送通道 → 审计写 `%TEMP%\AgentWatcher\auto-replies\audit.jsonl`（含引擎、原文、结果）。
  - 护栏与自动作答同构：每小时 6 次、会话冷却 2 分钟、连续两次同回复熔断且需用户手动发过一条才解除。冷却未满不算拒绝，而是延后到点再发，避免用户刚开开关就错过窗口。
  - provider 覆盖 `codex / zcode / opencode`：workbuddy 能生成建议但没有发送通道，claude/copilot 两者都没有。因此状态跟踪扩展到所有支持发送的 provider，但「建议的自动生成」仍然只对 zcode/codex 生效，避免对全部 opencode 会话刷模型。
- 补齐此前遗漏入库的文件：三份工作流文档（ZCode app-server 发送通道、ZCode 会话 AI 建议回复与自动作答、AgentWatcher 支持 WorkBuddy Provider）、`docs/insights` 下的 ChatGPT 桌面端 imagegen 生图进度条逆向报告。
- 清理未跟踪文件：`.gitignore` 排除 `.workbuddy/`（agent 私有记忆）与 `.aes-workflow/`（嵌套 git worktree 副本，二者都不是项目源码）；删除 `src-tauri/src/bin/agentwatcher_dev_launcher.rs`——这是 7 月的旧副本，Cargo 自动发现机制把它当成 bin target 一直在编译，但无人引用，现行版本是已跟踪的 `tools/agentwatcher-dev-launcher.rs`。
- OpenCode 补齐三条链路：跟随会话生成、跨引擎生成、发送回复。此前只有「能扫到会话、能导出接续上下文」，建议与发送两个能力对 OpenCode 一律关闭——理由是「会话存在 sqlite 里，没有可读的 JSONL 转写」。这个结论是错的：`message` + `part` 两张表本来就能还原完整对话，handoff 导出的 `read_opencode_transcript_messages` 早就在读同一份数据。
  - 上下文抽取 `opencode_suggestion_context`：从 `~/.local/share/opencode/opencode.db` 读 `message` + `part`，只取 `type == "text"` 的部件（滤掉 tool / reasoning / step-*，否则工具调用噪声会把用户意图带偏），取尾部 4 轮并保证至少含一条 user 轮。OpenCode 的 agent 会连发几十条 assistant 消息，用户的原始意图早被挤出尾部窗口，因此额外用 `json_extract(data,'$.role')` 单独捞最近一条 user 轮补进来。
  - 跟随会话生成 `generate_opencode_suggestion`：走 `opencode run --format json --dir <scratch>`。`--dir` 指向空 scratch 目录，避免模型在原工作区里动文件；**不能用 `--session/--fork`**，那会往真实会话写消息。解析器 `parse_opencode_run_output` 先试 JSON 信封、再拼事件流里的 text 部件、最后兜底宽松取行。
  - 跨引擎生成：`--via codex` 现在支持 OpenCode 源会话（此前因为读不到上下文而明确失败）。
  - 发送 `send_opencode_message`：优先 POST 运行中 opencode server 的 `/session/<id>/prompt_async`（204 立即返回，不等模型跑完），无 server 时退回 CLI `opencode run --session <id>`。实测 server 端点返回 204、消息落进会话、模型正常应答。
  - 前端：会话卡片右键对 OpenCode 开放「生成 AI 建议回复」与「用 Codex 生成」，发送按钮走 `send_opencode_message`。
- 修 codex CLI 路径发现：`codex_cli_path()` 原来只认 `%APPDATA%\npm\node_modules\@openai\codex\bin\codex.js` 一个位置，但 npm 的全局前缀不唯一（装 npm 本体的 prefix、WorkBuddy 自带 node 的 prefix、用户自定义 prefix 都可能是落点）。现在 AppData 与 `~/.workbuddy/binaries/node/versions/*` 下的 prefix 全部探测，取第一个命中的。
- 修 CLI 全历史扫描缓存的跨进程并发合并：`FileLock::acquire` 原来用 `open(...).ok()?`，而 Windows 上文件被独占锁定时再次 open 会直接返回「拒绝访问」，于是竞争进程把「打不开文件」误判成「等锁超时」而放弃合并、各自真实扫描一遍（`test_concurrent_full_history_scan_merges` 长期失败，counter 为 3~4 而非 1）。现在 open 失败与锁冲突一样按「锁被占」轮询重试，超过等待上限才降级为直接扫描。4 进程并发回归通过。
- 修 opencode CLI 发现：npm 全局装的 `opencode-ai` 常因跳过 postinstall 而损坏（`bin/opencode.exe` 是占位脚本），且平台包二进制可能下载截断（PE 节表声明 88MB 而文件只有 62MB，Windows 报「不是有效的 Win32 应用程序」）。`find_opencode_cli_path` 增加旁路目录探测（`~/.workbuddy/binaries/opencode/...`、`~/.local/bin`、`~/.opencode/bin`），逐个候选实测 `--version` 才认；缺失时错误提示直接给出 postinstall 修法。
- WorkBuddy playground 会话默认纳入卡片：`workbuddy_candidate_rows` 里 `is_playground` 从写死排除改为受第 4 个绑定参数控制（默认 true）；GUI 设置新增「WorkBuddy playground sessions」复选框（默认勾选），CLI `session list` 新增 `--exclude-playground` 回到旧视图，全历史扫描缓存键带上该开关。无工作区、软删、活跃窗口、路径黑名单、每源配额五层过滤不变；本机 11 条 playground 会话里 6 条有工作区可见，另外 5 条空工作区旧行仍排除。
- 顺手删掉 `workbuddy_package_entries_use_session_path_as_raw_jsonl` 重复的 `#[test]` 标注：两个实例并发写同一临时文件会让全量测试偶发权限错误。
- 同步文档口径：`skill/SKILL.md`（内嵌用法技能）、`README.md`、`AGENTS.md`；升级后重跑一次 `agentwatcher-cli skill install` 可刷新宿主里的技能副本。
- 技能分发补 WorkBuddy 宿主：`skill.rs` 的候选目录表加入 `~/.workbuddy/skills`，此前只覆盖 ZCode / Claude Code / Codex / 通用 agents / OpenCode，WorkBuddy 的全局技能目录一直没被写入过。内嵌技能文档的 provider 清单与归档口径同时补上 WorkBuddy（`deleted_at` 软删即其归档口径），`--include-archived` 帮助文本同步。

验证：`cargo test --manifest-path src-tauri/Cargo.toml`（lib 148 + CLI 分类 11 + 契约 10）、`npm run test:tauri:flow -- workbuddy-session`、`npx tauri build --no-bundle` 均通过。发布包名与 SHA256 待发版时补。


发布包：`AgentWatcher-v0.1.12-windows-x64.zip`

SHA256：`6A2D9787E1B6B27577A87C6E0B629C2B052D5281A7B89964CBB254A6FF119437`

验证：`cargo test --manifest-path src-tauri/Cargo.toml`（lib 196 + CLI 单元 8 + 契约 14 + 分类学 21 全通过，含 Antigravity 16 项单测与 lookup 列序回归锁）、`npm run test:tauri:flow -- antigravity-session`（真实 Tauri 壳：真实卡片/徽标 AG/点击明确提示，合入 dev 后复跑通过）、`npm run test:tauri:smoke`、Bridge 语法与 handoff 路由测试、`git diff --check`、`npm run package:exe`；最终 VSIX 重复安装两次仅稳定 ID `agentwatcher.agentwatcher-vscode-session-bridge@0.1.12`（无任何 safe*）；发布目录 EXE 独立启动实证；CLI `session show antigravity:<id>` 真实数据端到端通过。热修追加：lib 196 / taxonomy 21 / contract 14 复跑全绿，发布包内 CLI 裸 UUID `ffc7544b-…` 实测命中 `antigravity:ffc7544b-…`，发布目录 EXE 独立启动复验。已知限制：Antigravity 的 token 桶语义按字段位置推断（f9 四桶），模型名透出内部枚举原值；等回复（waiting）判定按 protobuf 结构推断，真实 ask_question 样本待日常使用观察；四组合（中英文×明暗）人工界面核验经用户授权跳过（自动流程覆盖中文+默认主题）。

## v0.1.11 - 2026-11-06

- 新增 ZCode 会话 AI 建议与自动作答：ZCode 会话新进入等待时，后端用 ZCode 自身无头会话（`zcode.cjs -p`，零配置，模型与账号沿用现有配置）生成一条不超过 120 字的建议回复；建议显示在悬浮预览窗顶部常驻回复框（可手打字、可 AI 填充、可一键发送），检测到结构化 AskUserQuestion 时升级为选项芯片。发送走 `send_zcode_message`（注册表反解 ZCode.exe，`ELECTRON_RUN_AS_NODE=1` 运行 `zcode.cjs --resume`，实测桌面版 3.16.3 可用）。全自动作答按会话开关（卡片右键），仅限选项域，护栏内置：每小时 6 次、同答案熔断、审计写 `%TEMP%\AgentWatcheruto-answersudit.jsonl`。设置面板新增 AI 建议区与全局热键；建议正文只走事件不进 localStorage。
- 新增 Codex 会话 AI 建议回复：与 ZCode 同构的建议管线覆盖 Codex 会话（真实交互流程 `test:tauri:flow` 断言随任务合入）。
- CLI `session list` 全历史扫描跨进程合并缓存：带全历史参数（`--active-days 0` 或 `--include-archived`）时走 `%TEMP%\AgentWatcher\cli-scan-cache\` 的独占文件锁 + 120 秒 TTL 缓存，同参数并发/紧随调用只真实扫描一次（本机 17297 会话实测：冷扫描 59.5s、命中 0.76s、四进程并发总耗时 66s 且结果一致），修复多 agent 并发全历史查询把磁盘 I/O 成倍叠加卡死机器的问题；`--no-cache` 绕过，默认 7 天窗口不缓存，缓存损坏静默降级直扫。
- 依赖钉回 v0.1.10 基线：Cargo.lock 中 tauri 系 crate 曾被顺带升到 2.12.x，与 npm `@tauri-apps/api` 2.11 不匹配导致打包失败；本次发布把 tauri 系锁回 2.11.2（tauri-build 2.6.2、runtime 2.11.2、utils 2.9.2）。

发布包：`AgentWatcher-v0.1.11-windows-x64.zip`

SHA256：`E089EC9A2DCA795DC863D630A00C8415091F9492C3CF3101481240F0DFABF602`

验证：`cargo test --manifest-path src-tauri/Cargo.toml`（lib 146 + CLI 单元 4 + 契约 9 + 分类学 10 全通过）、`npm run test:tauri:flow -- zcode-session`（真实 Tauri 壳：切中文、点真实 ZCode 卡片通过）、`npm run build:ui`、Bridge 语法与 handoff 路由测试、`git diff --check`、`npm run package:exe`；最终 VSIX 重复安装两次仅稳定 ID `agentwatcher.agentwatcher-vscode-session-bridge@0.1.12`（无任何 safe*）；发布目录 EXE 独立启动实证；CLI 并发合并/缓存命中/故障回退以单元测试与真实二进制计时锁定。已知限制：ZCode 建议生成的模型档位取决于用户现有 ZCode 配置；缓存命中与真实扫描的输出在 f64 字段（如 costUsd）末位存在 1 ulp 十进制表示差，语义等价。

## v0.1.10 - 2026-10-30

- 新增 WorkBuddy 桌面端会话来源（第 7 个 provider，徽标 WB）：只读扫描本机 `~/.workbuddy/workbuddy.db`（SQLite，跳过已删除、playground、无工作区的行）与 `projects\<工作区>\<会话 id>.jsonl` 正文，按待回复/运行中/闲置出卡片；悬浮预览带最后用户输入与 AI 正文（过滤身份注入块）；用量带 token 求和、上下文占用、credits（数据源没有的项为 null）。
- WorkBuddy 点击跳转走其注册的 `workbuddy://chat/<会话 id>` 会话级深链（会话 ID 百分号编码）；右键打包交接同样可用（正文 JSONL 原样进包）；文件监听挂 `projects` 与 `workbuddy.db/-wal`（不挂根目录，根下秒级心跳文件会刷爆防抖）；CLI `--provider workbuddy` 同步可用，显式查询绕开共享用量预算直读。
- 新增逐轮降智审计：会话分析面板与悬浮预览可见每一轮是谁在回答、什么档位、花了多少、有没有换模型或重试（四类信号），用量时间轴上模型切换与异常轮有标记；右键打包的交接包新增 `audit/turns.ndjson`，接手方无需 AgentWatcher 即可核对。
- 新增真实交互流程 `npm run test:tauri:flow -- workbuddy-session`；WorkBuddy provider 单测 14 条、逐轮审计单测随任务合入。

发布包：`AgentWatcher-v0.1.10-windows-x64.zip`

SHA256：`714FFA1C5E05BB07CE89CCDDF7AD1025AC1AEF3804C2C80D65EA9BDA09D47098`

验证：`cargo test --manifest-path src-tauri/Cargo.toml`（140 lib + CLI 分类 9 + 契约 8 全通过）、`npm run test:tauri:flow -- workbuddy-session`（真实 Tauri 壳：卡片渲染、深链点击 toast 实证）、Bridge 语法与 handoff 路由测试、`git diff --check`、`npm run package:exe`；本机 9 条真实 WorkBuddy 会话卡片与 CLI 查询实证（含中文工作区路径）。已知限制：WorkBuddy 的 waiting 判定（AskUserQuestion 类工具未闭合）本机暂无真实样本，以合成事件流单测锁定；深链落点、浅色主题徽标等 4 项人工核对进行中。

## v0.1.9 - 2026-10-27

- 新增「打包会话用于跨电脑交接」：右键会话卡片把整个会话打成单个 zip 交接包——`manifest.json`（逐文件 SHA256；工作区是 git 仓库时附 repo/分支/HEAD/未提交数/未推送提交数锚点）、`HANDOFF.md`（纯定位块，含一行代码锚点与隐私提醒，不带正文）、`README.md`（数据格式说明）与 `raw/` 原始内容全量。落 `%TEMP%\AgentWatcher\session-packages\` 并把 zip 文件本身写入系统剪贴板（CF_HDROP），在 IM/资源管理器 Ctrl+V 直接粘贴出发送；剪贴板被占用时退回显示完整路径并揭示所在文件夹。
- raw 全量口径：Claude/Copilot 原样 JSONL（Copilot 另带 transcripts 覆盖文件；路径缺失时按会话 id 在各自目录重定位）；Codex 带同 thread 的全部 rollout 片段，`archived_sessions` 的 `.jsonl.zst` 解压进包（app-server 侧无本地转录的 `aw-` 线程如实报错）；Copilot CLI/OpenCode/ZCode 从 SQLite 全量导出 session/message/part（或 turns）行为 NDJSON。
- temp 产物 7 天清理：打包与接续源导出收尾时顺手删除 `%TEMP%\AgentWatcher` 下 `session-packages\` 与 `handoff-sources\` 中超期旧文件（只删文件不删目录，失败忽略）。
- 新增真实交互流程 `npm run test:tauri:flow -- 打包`（跳过静态占位卡、无本地转录的 Codex 卡自动回退）；新增 5 条单元测试覆盖六 provider 收集、manifest/SHA256 一致性、git 锚点、清理与错误路径。

发布包：`AgentWatcher-v0.1.9-windows-x64.zip`

SHA256：`C5B5CB783DB277B2F24C8FA881FACEC20C0F40FBC36677FE47F776D50C760614`

验证：`cargo test --manifest-path src-tauri/Cargo.toml`（117 lib + CLI 分类 9 + 契约 8 全通过）、`npm run test:tauri:flow -- 打包`（真实打包 Codex 会话，剪贴板写入实证）、`npm run test:tauri:smoke`、`npm run build:ui`、Bridge 语法与 handoff 路由测试、`git diff --check`、`npm run package:exe`；真实归档 `.jsonl.zst` 打包实证；VSIX 重复安装两次仅稳定 ID；用户实测右键打包、IM 粘贴发送、外包内容（外部 agent 对真实包核验"对话层 100% 还原"）。已知限制：英文界面与浅色主题下的新菜单样式未逐项目视（文案与样式类已双语言同构）；黑窗修复以未复报计。

## v0.1.8 - 2026-10-24

- 新增「会话分析」面板（悬浮预览用量区块或卡片右键进入）：单会话全生命周期视图——七个总指标、按模型分色的用量时间轴（自动粒度按会话跨度选桶宽，短会话分钟级、长会话到天）、上下文占用曲线（压缩回落自动标注，Codex 附窗口上限参考线）、活动节奏条（用户轮次菱形 + 工具密度）、按类型/按模型/高频工具三组分解；六源逐调用采集（Claude 按 message.id 去重、Codex 沿 rollout 链、ZCode 走 model_usage 观测表、OpenCode 走消息 tokens，Copilot CLI 数据源无用量如实降级）。
- 多智能体会话新增轨迹泳道：每个子代理一条泳道（颜色 = 模型），主代理泳道带 spawn/send/wait 编排标记与等待区间（估算标注），并行度随时间曲线，子代理开销排行含效率列（输出/毛输入）；Codex 子代理按 `thread_spawn.parent_thread_id` 精确归属、guardian 审查者按工作区 + 时间窗估算；任一泳道点击展开该代理自己的用量与上下文合并明细。
- CLI `session list` 支持全历史与归档会话搜索（`--active-days 0`、归档源），补 `updatedMs` 绝对时间戳。
- 分析面板交互经 12 轮实测打磨：两入口结果统一、窗口缩放只出整体竖向滚动（主体块级流布局，任何子面板不再被压缩裁切）、关闭按钮与拖拽互不干扰、悬停详情跟随光标、滚动条与主窗口同款；窄窗断点适配。

发布包：`AgentWatcher-v0.1.8-windows-x64.zip`

SHA256：`B3019EB71E01B468132A51DC057DB3E5E62C8E84A8A3D57649C6E05F121CBFEC`

验证：`cargo test --manifest-path src-tauri/Cargo.toml`（128 通过，含本任务 9 条新增单测；CLI 分类 8 + 契约 8）、Bridge 语法与 handoff 路由测试、`git diff --check`、`npm run package:exe`；真实 Tauri 运行时 CDP 走查多轮（含真实会话对数：Claude 24MB 样本 808 次模型调用与调研独立核算一致、ZCode 53.7M/234 次、多智能体会话 16 worker + 10 guardian 归属精确）；入口统一性、窄窗四档尺寸几何扫描零塌缩。已知限制：125%/150% DPI 与 8 小时长跑未测；guardian 归属为时间窗估算；跨会话聚合面板（阶段 B）未实施。

## v0.1.7 - 2026-09-18

- 新增 AI 操作 CLI `agentwatcher-cli.exe`（随发布包分发）：`session list/show/usage`、`handoff export`、`skill install/list/remove` 六个命令大类，JSON 信封输出契约（`{command, ok, data, error, messages}`，退出码 0/1/2），内容分级与 GUI 隐私边界一致（list 无正文，show 默认悬浮预览级，`--content` 才给正文）；无副作用扫描（不拉起 Codex app-server、清理 stdio 句柄继承），用法技能可一键装进本机 AI 宿主。
- 修复 Codex resume 后的重复会话卡片：resume 会在 `~/.codex/sessions` 另开一个文件名带 `_<新uuid>` 后缀的 rollout 片段（`session_meta` 仍写原 thread id），app-server `thread/list` 对同 id 各返回一条；现在按 id 去重保留 updatedAt 最新的一条，消除「同一会话两张卡」。
- 用量沿 rollout 片段链聚合：轮次/工具/模型调用/时长跨片段求和，token 等累计口径取最新片段——resume 后的会话不再丢失或重复计用量。
- 会话用量新增活跃时长（`activeDurationMs`，预览显示「X 活跃 · Y 跨度」）：Codex/Claude/Copilot Chat 按内容时间戳以 5 分钟空闲阈值聚类；OpenCode 走 message 表 SQL 同口径；ZCode 用 `model_usage` 调用区间并集（并行调用不重复计墙钟，保证活跃 ≤ 跨度）；Copilot CLI 数据源无用量如实标注。

发布包：`AgentWatcher-v0.1.7-windows-x64.zip`

SHA256：`D862A17B56BE07A8B9358B3A274459FD0292F9B35287ABA57DB6ED4921F2BF36`

验证：`cargo test --manifest-path src-tauri/Cargo.toml`（98 通过、1 项外部插件握手按设计忽略；CLI 分类 8 + 契约 8）、`cargo clippy --all-targets -- -D warnings`、Bridge 语法与 handoff 路由测试、`git diff --check`、真实 Tauri 冒烟通过；CLI 30 天全量 133 会话与 GUI 当前 79 会话断言「活跃 ≤ 跨度」零违规；`npm run package:exe`、zip 内容与 15 尺寸图标检查、最终 VSIX 重复安装两次（仅稳定 ID `agentwatcher.agentwatcher-vscode-session-bridge@0.1.12`）、发布目录 EXE 与 CLI 独立启动均通过。已知限制：OpenCode 的活跃时长已在明细数据中计算但预览界面暂不合并显示（维持「跨度 only」）；本机 7 天窗口内无 OpenCode/Copilot 用量样本，二者用量口径以单测与 SQL 直查验证。


## v0.1.6 - 2026-09-15

- 会话用量展示（全部 provider）：悬浮预览新增「用量」区块——累计毛输入（带缓存占比）、累计输出、当前上下文（含窗口上限）、对话轮次、工具调用（含 top 工具排行）、模型调用、模型名、时长；数据源没有的指标显示 — 而不是 0（ZCode 订阅制成本、Copilot CLI 全部用量字段均如实标注）。
- 卡片新增紧凑用量行（轮次 · 工具 · token），compact 及更小密度随分支名一起隐藏，中英文与明暗主题全量适配。
- 采集实现：Claude 按 distinct `message.id` 去重聚合（不去重会虚高约 2.75 倍），Codex 读最后一条 `total_token_usage`（毛口径，cached 为子集；上下文跳过压缩后的全零事件），Copilot Chat 聚合补丁日志最终状态；三者带（路径、大小、修改时间）增量缓存与每扫描 10 文件的渐进预算。
- ZCode 走 `model_usage`/`tool_usage` 观测表批量聚合（毛输入已含缓存读取，用户轮次按 `semantics.origin=real_user` 排除合成消息）；OpenCode 读 `session` 表汇总列（真实美元成本）并新增懒加载命令 `get_session_usage_detail` 查询上下文/轮次/工具明细，避免大库逐扫描聚合。
- JSONL 累计值与调研期独立脚本交叉核对一致（Claude 808 次调用/1302 工具/1.88M 输出；ZCode sess_743d9fde 221.5M 毛输入/693 工具）。

发布包：`AgentWatcher-v0.1.6-windows-x64.zip`

SHA256：`43DD43B08BE7884DA836E927538C29E333297386A79134D2947CC3BA9D5A3E97`

验证：`cargo test --manifest-path src-tauri/Cargo.toml`（91 通过、1 项外部插件握手按设计忽略）、`cargo clippy --all-targets -- -D warnings`、Bridge 语法与 handoff 路由测试、`npm run build:ui`、`git diff --check`、真实 Tauri 冒烟与 zcode-session 流程、真实壳端到端核验（68/68 会话带用量、预览懒加载合并 top 工具）、中英文×dark/light 人工核对、`npm run package:exe`、zip/manifest/15 尺寸图标检查、最终 VSIX 重复安装两次、发布目录 EXE 独立启动均通过。已知限制：`opencode-session` 流程在本机因 7 天活跃窗口内无 OpenCode 会话无法运行（环境性，SQL 直查证实扫描管线正常）。


## v0.1.5 - 2026-09-14

- 接入 ZCode 作为第 6 个会话 provider（徽标 ZC）：从本机 `~\.zcode\cli\db\db.sqlite` 只读扫描，状态机（waiting=AskUserQuestion pending、running=内容时间戳新鲜度）、provider 筛选、设置开关、性能计数与悬浮预览全部可用；子 agent 会话（`task_type=subagent_child`）默认过滤。
- ZCode 接续上下文导出：右键 zcode 卡片可将全量转录导出为 Markdown 落盘 `%TEMP%\AgentWatcher\handoff-sources\zcode\`，作为跨 provider 接续来源（含可移植摘要与 parser hint）。
- ZCode 点击跳转暂不实现（官方无会话级深链 zai-org/feedback#465、桌面发行版 3.11.2/3.12.1 均不含 `@zcode/tui`、独立 CLI 未公开分发），点击返回明确提示；上游能力就绪后可恢复。
- 修复接续面板上下文串号（跨 provider 通用缺陷）：来源会话切换后不再复用上一次导出的 sourceContext，`handoffContextMatchesSource` 不变量在发布/复用/渲染全链路校验归属，OpenCode/ZCode handoff flow 增加导出文件归属断言。
- 抽取 OpenCode 专有的状态 hint 与 handoff transcript 结构为共享 helper（`agent_part_status_hint` 等），ZCode 复用而非复制。
- 新增 `zcode-session` / `zcode-handoff-context` 真实 Tauri 流程；性能面板 provider 计数含 ZC。

发布包：`AgentWatcher-v0.1.5-windows-x64.zip`

SHA256：`EC356AF8FABAECE38FA8E1C75DB1B1D19C43BDC902C17C76E324AF22EF653DE7`

验证：`cargo test --manifest-path src-tauri/Cargo.toml`（81 通过、1 项外部插件握手按设计忽略）、`cargo clippy --all-targets -- -D warnings`、Bridge 语法与路由测试、UI 构建、真实 Tauri 冒烟及 zcode-session/zcode-handoff-context 流程、ZCode 悬浮预览与接续导出逐项对照 db 审计、中英文×dark/light 四组合徽标程序化核验、`git diff --check`、`npm run package:exe`、zip/manifest/15 尺寸图标检查、最终 VSIX 重复安装两次、发布目录 EXE 独立启动均通过。

## v0.1.4 - 2026-08-07

- 将 OpenCode、Copilot CLI 作为独立 provider 接入统一会话列表，补齐扫描、状态、跳转与真实 Tauri 流程验证。
- 会话数量上限改为按 provider 分别计算，避免单一来源占满全局配额。
- 新增工作区路径黑名单，默认过滤 `%TEMP%`，支持用户按行配置目录且不删除任何原始会话数据。
- 修复 Session Preview、Handoff、Todo、Performance 等悬浮面板的窗口层级与多显示器可见性，预览仍只由卡片右下角入口触发。
- 改进 Copilot CLI provider 的独立筛选、标识与卡片图标，避免与 VS Code Copilot 或其他 CLI 混淆。
- 将 AgentWatcher 收敛为零插件也可完整启动、构建和测试的通用插件宿主；具体插件通过独立 `*.awplugin` 描述文件与受控 stdio 协议接入。
- 完善静默开发入口、WebView2 CDP 真实 Tauri 自动化、OpenCode 会话流程与多窗口验收基础设施。

发布包：`AgentWatcher-v0.1.4-windows-x64.zip`

SHA256：`7E80FBF07C6E1C8395315971402873D51C89F4A72D94FA089330C56E453D7103`

验证：`cargo test --manifest-path src-tauri/Cargo.toml`（75 通过、1 项外部插件握手按设计忽略）、`cargo clippy --all-targets -- -D warnings`、Bridge 语法与路由测试、UI 构建、真实 Tauri 冒烟及任务/性能/接续/OpenCode 流程、`git diff --check`、`npm run package:exe`、zip/manifest/15 尺寸图标检查、最终 VSIX 重复安装两次、发布目录 EXE 独立启动均通过。

## v0.1.3 - 2026-06-09

- 接入 Codex 桌面会话扫描，主列表与 AgentTask / Todo 流程并入统一会话模型，支持状态筛选与跳转。
- 新增 Codex 会话来源的 handoff 目标入口，与 Copilot/Claude 一致走 session 跳转与承接链路。
- 新增主窗口整页缩放（Ctrl+/-/0 与 Ctrl+滚轮）与持久化缩放状态，支持 25%~500%。
- 新增 AgentTask 与 Todo 面板窗口（含可缩放手柄）以及性能诊断面板（CPU/进程采样与快照）。
- 修复 Claude 会话卡片打开路径，支持直接在 Claude editor 打开目标会话。

发布包：`AgentWatcher-v0.1.3-windows-x64.zip`

SHA256：`85A69EDB914DA8A342FC87800A8FC36EF9D2C959D4286F7CAB7592023673660C`

验证：`cargo test --manifest-path src-tauri\Cargo.toml`、`node --check vscode-agentwatcher-bridge\extension.js`、`node .tmp\bridge-handoff-routing-test.cjs`、`npm run build:ui`、`git diff --check`、`npm run package:exe`、zip/manifest/SHA256 检查、重复安装最终 VSIX 后只保留稳定 Bridge ID。

## v0.1.2 - 2026-06-01

- 新增 full-path workspace grouping：同名 workspace 使用完整路径区分，减少跨目录 session 混淆。
- 新增卡片右键接续能力，可从当前 session 发起跨 provider handoff。
- 热修替换现有 v0.1.2 release asset，不新增 app/release 版本号，避免用户看到新增版本。
- 修复 Bridge 唯一扩展身份：唯一支持 ID 固定为 `agentwatcher.agentwatcher-vscode-session-bridge`。
- Bridge VSIX package name 稳定为 `agentwatcher-vscode-session-bridge`，Bridge 自身版本更新为 `0.1.11`。
- Bridge command namespace 稳定为 `agentwatcherSessionBridge.*`。
- Bridge install/update 会在安装稳定 VSIX 前 best-effort 清理历史 `safe1` / `safe2` / `safe3` / `safe4` 扩展。
- Bridge 安装后会校验稳定 ID 已安装且 legacy 临时 ID 不再残留，避免重复生成新的临时扩展身份。
- 新增 Copilot、Copilot CLI、Claude 目标路由，handoff 可按目标 provider 打开新会话并插入 prompt。
- 修复点击 Claude session card 时没有打开 Claude Code editor 的问题。
- 修复 Session Preview 在副屏、多 DPI 或靠近屏幕边界时可能显示到屏幕外的问题。
- `launch_handoff` 改为后台执行，等待 Bridge ack 时不阻塞主 UI。
- 修正子窗口设置同步：language/theme/layout/always-on-top 会同步到 `session-preview` 和 `handoff-panel`。
- 发布打包脚本会清理旧 release zip / 解压目录，清理 Bridge 输出目录旧 VSIX，并生成当前版本 Windows zip。
- 明确 clipboard bridge 真实口径：当前 prompt 插入仍依赖 clipboard，非剪贴板通道列入 Future。

发布包：`AgentWatcher-v0.1.2-windows-x64.zip`

SHA256：`93DAFE31A9CC95085226797BEE534E8C0C81624580E5C7CF29DA306313F647C1`

验证：`cargo test --manifest-path src-tauri\Cargo.toml`、`node --check vscode-agentwatcher-bridge\extension.js`、`node .tmp\bridge-handoff-routing-test.cjs`、`npm run build:ui`、`git diff --check`、`npm run package:exe`、zip/manifest/SHA256 检查、重复安装最终 VSIX 后只保留稳定 Bridge ID。

## v0.1.1 - 2026-05-29

- 新增设置面板 always-on-top 开关，并统一以 [ui/index.html](ui/index.html) 作为唯一 UI 源。
- 新增横版 / 竖版布局切换，可在设置面板中实时切换并持久化偏好。
- 修复浅色主题下滚动条、segment、toggle、标题栏按钮、session card、rail 等控件的视觉不一致。
- 修正 Copilot / Claude session 的用户输入、交互式回答和 AI 正文摘要提取，过滤工具、terminal、thinking、模型错误等噪声。
- 修复 skipped / skip / 跳过回答被误采集为用户输入的问题。
- 修复 Copilot 已完成请求残留 questionCarousel 时误判 waiting 的问题。
- 新增并优化 Session Preview：通过卡片展开按钮悬停触发，Tauri 运行态使用 frameless tooltip webview，避免被 Watcher 主窗口裁剪。
- 优化 Session Preview 性能和隐私：复用隐藏的 preview webview，ready 后显示避免首帧闪窗，预览正文通过事件传递而不写入 localStorage。
- 拆分 `session-preview` capability，收敛预览窗口权限范围。

发布包：`AgentWatcher-v0.1.1-windows-x64.zip`

SHA256：`0D8A9B96336D91BCA692BDC8C1ACBB12825C443619FD37801CD3DB5C63C32EF8`

验证：`git diff --check`、`npm run build:ui`、`cargo test --manifest-path src-tauri/Cargo.toml`、`npm run package:exe`。

## v0.1.0 - 2026-05-28

- 初始 Windows 发布版。
- 新增 Tauri Windows 桌面应用外壳。
- 扫描 Copilot 和 Claude Code session 日志，并按待回复、运行中、闲置分组展示。
- 新增 VS Code Bridge，用于从 AgentWatcher 跳转到对应 workspace/session。
- 首次启动时自动安装或更新随包附带的 VS Code Bridge 扩展。
- 发布物整理为 Windows zip 包，包含 `AgentWatcher.exe` 和 `vscode-agentwatcher-bridge/`。
