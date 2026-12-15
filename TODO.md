# AgentWatcher TODO

## Phase 0 - 仓库与设计冻结

- [x] 保存当前 HTML 设计稿。
- [x] 编写设计说明。
- [x] 编写完整开发 TODO。
- [x] 初始化本地 git 仓库并完成首次提交。

## Phase 1 - Tauri 2 应用壳

- [x] 创建 Tauri 2 项目骨架。
- [x] 复用 HTML 设计稿作为前端入口。
- [x] 安装 Rust/Cargo 工具链。
- [x] 安装 npm 依赖。
- [x] 验证前端构建。
- [x] 验证 Tauri release exe 构建。
- [x] 验证 MSI / NSIS 安装包打包。
- [x] 实现无边框 / 透明 / always-on-top 窗口配置。
- [x] 用 Tauri window API 接管真实窗口拖动和 resize。
- [ ] 实现窗口位置记忆。
- [ ] 实现主窗口大小记忆。
- [ ] 实现系统托盘图标和显示 / 隐藏入口。
- [ ] 实现全局快捷键显隐窗口。
- [x] 实现启动时恢复主题、语言、布局和扫描设置。

## Phase 2 - UI 组件落地

- [x] 实现 waiting / running / idle 状态筛选。
- [x] 实现 workspace 下拉过滤。
- [x] 实现每排列数控制，支持 1 到 6 列。
- [x] 实现卡片按窗口宽度自适应填满。
- [x] 实现 compact card / micro card 信息密度切换。
- [x] 实现滚动队列和底部分布条。
- [x] 实现中英双语切换。
- [x] 实现 dark / light 主题切换。
- [x] 实现横版 / 竖版布局切换并持久化。
- [x] 实现卡片 hover Session Preview。
- [ ] 实现右键菜单：复制 session id、打开 workspace、静音、隐藏 workspace。

## Phase 3 - 本机数据扫描 PoC

- [x] 扫描 VS Code `workspaceStorage`。
- [x] 解析 `workspace.json`，建立 workspace hash 到路径的映射。
- [x] 探测 Copilot Chat `chatSessions` 文件。
- [x] 只读取 metadata、mtime、文件大小和必要头尾片段，不读取完整正文。
- [x] 扫描 Claude Code projects / sessions index。
- [x] 输出 provider、workspace、session id、mtime、state 给前端模型。
- [x] 验证多 workspace session 扫描。
- [x] 建立解析失败时的 fallback 状态。

## Phase 4 - 状态机

- [x] 定义 unified session model。
- [x] 定义 waiting / running / idle 状态。
- [x] 基于 mtime 和文件增长推断 running。
- [x] 基于显式 AskQuestion / questionCarousel 推断 waiting。
- [x] 基于 idle threshold 推断 idle。
- [x] 为 Claude Code AskUserQuestion / tool_result 建立闭环判定。
- [x] 为 Copilot Chat parser 添加状态结束信号保护。
- [ ] 添加状态变化去抖，避免 UI 闪烁。

## Phase 5 - 本地缓存与设置

- [ ] 引入 SQLite 本地缓存。
- [x] 缓存 workspace alias 和设置状态。
- [ ] 缓存 session 最新状态和最后活动时间。
- [x] 设置扫描频率。
- [x] 设置 idle threshold。
- [ ] 设置是否显示系统通知。
- [ ] 设置隐私模式和路径隐藏。

## Phase 6 - 跳转能力

- [x] MVP 使用 `code --reuse-window <workspace>` 打开 workspace。
- [ ] 枚举 VS Code 进程和窗口标题，尽量聚焦已打开窗口。
- [x] 点击卡片触发 workspace / session 跳转。
- [x] 跳转失败时显示可操作错误提示。
- [x] 研究 VS Code bridge extension 可行性。
- [x] 实现 VS Code bridge extension，尝试聚焦具体 chat/session。

## Phase 7 - 通知策略

- [ ] 只在状态进入 waiting 时提醒。
- [ ] 支持 quiet mode。
- [ ] 支持 workspace 静音。
- [ ] 支持系统 toast。
- [x] 支持 rail badge 数量变化。
- [ ] 避免 running / idle 大量刷屏。

## Phase 8 - 验证与质量

- [x] 为 parser 添加单元测试。
- [x] 为状态机添加单元测试。
- [ ] 为 workspace resolver 添加样本测试。
- [ ] 做 8 小时运行内存观察。
- [ ] 验证 100%、125%、150% DPI。
- [ ] 验证窗口贴边、resize、恢复位置。
- [x] 验证无真实 session 时的空状态。
- [x] 验证大量 session 时的滚动与 preview 基础性能。

## Phase 9 - 打包发布

- [x] 准备 Windows 应用图标。
- [x] 准备 self-contained publish。
- [x] 准备 Windows zip 发行。
- [x] 添加版本号和 changelog。
- [x] 添加首次启动 Bridge 自动安装和隐私说明。

## 当前优先级

1. 完成 v0.1.5 新版本发布：ZCode provider（扫描/预览/接续导出，跳转暂不实现）、接续上下文归属守卫与最终 artifact 核对。（已完成，v0.1.5 已发布）
2. 测试基建：真实会话超量时（如 119 张卡触发滚动队列轮换，目标卡被 `hidden` 挤出可视区）zcode-session / zcode-handoff-context flow 点击不稳定；改进方向：flow 内先切 provider 筛选保证目标卡可见，或用固定 fixture 数据代替真实会话，并加「定位-取数-点击」原子重试。2026-09-14 曾尝试修复未收敛，改动已撤销，需单独立任务。
3. 验证长时间运行时的扫描和 UI 刷新稳定性。
4. 补充窗口位置记忆、托盘入口和全局快捷键。
5. 扩展 VS Code Stable/Insiders 与 100%/125%/150% DPI 验证矩阵。

## v0.1.5 发布检查清单

- [x] App 版本在 `package.json`、`Cargo.toml`、`tauri.conf.json` 中一致为 `0.1.5`；Bridge 保持 `0.1.12`。
- [x] Rust 全量测试（81 通过）、Bridge 语法检查、Bridge 路由测试、UI 构建和 `git diff --check` 通过。
- [x] 真实 Tauri 流程覆盖 zcode-session（点击返回「暂不支持」提示）与 zcode-handoff-context（导出归属断言）。
- [x] ZCode 悬浮预览与接续上下文导出逐项对照 db 审计通过；接续上下文归属守卫（防串号）已回归固化。
- [ ] 主窗口、Session Preview、Handoff、Todo、Performance 的中文/英文、dark/light、横版/竖版与窗口层级可用（ZCode 徽标四组合已程序化核验）。
- [x] `AgentWatcher-v0.1.5-windows-x64.zip` 包含 `AgentWatcher.exe` 与 `agentwatcher-bridge-0.1.12.vsix`。
- [x] 最终 VSIX 重复安装两次后只保留 `agentwatcher.agentwatcher-vscode-session-bridge@0.1.12`，无 `safe1`~`safe4`。
- [x] 从 `artifacts/AgentWatcher/AgentWatcher.exe` 启动成功且不依赖源码目录。
- [x] 最终 zip SHA256 已同步到 `CHANGELOG.md`，本地与 GitHub Release asset digest 一致。

## v0.1.3 发布检查清单

- [x] 从 `artifacts/AgentWatcher/AgentWatcher.exe` 启动验证（可执行、可退出）。
- [x] 自动安装/更新 Bridge 后，`code --list-extensions --show-versions | findstr agentwatcher` 只出现 `agentwatcher.agentwatcher-vscode-session-bridge@0.1.11`，不出现 `safe1`~`safe4`（重复安装最终 VSIX 验证通过）。
- [ ] 点击 Copilot / Claude / Codex session 卡片可打开目标 workspace/session；失败时可见可操作错误。
- [ ] 右键 session 卡片可 handoff 到 Copilot、Copilot CLI 和 Claude，并在 UI 呈现确认 ack（失败给出可读错误）。
- [ ] 主窗口、中英切换、dark/light、横版/竖版、always-on-top 与 Session Preview、Handoff Panel、Todo Panel、Performance Panel 同步一致（手动验收）。
- [ ] 验证长 workspace 名、长按钮文案、滚动、窗口重叠/溢出在高 DPI（125%）下表现可用。
- [x] 包含 `AgentWatcher.exe`、`vscode-agentwatcher-bridge/`、`agentwatcher-bridge-0.1.11.vsix` 的发布产物完整写入 `artifacts/AgentWatcher-v0.1.3-windows-x64.zip` 并记录 SHA。
- [x] 将发布 SHA 更新到 `CHANGELOG.md` 与本文件。

## v0.1.2 热修验证清单

- [ ] 从发布目录启动 `AgentWatcher.exe`，确认不依赖源码目录。
- [ ] 未安装 Bridge 时自动安装成功；旧版本 Bridge 时可更新；失败时 UI 有可操作提示。
- [ ] 手动重装 `agentwatcher.agentwatcher-vscode-session-bridge` 后，session 跳转仍可用。
- [x] `code --list-extensions | findstr agentwatcher` 只显示 `agentwatcher.agentwatcher-vscode-session-bridge`，不显示 `safe1` / `safe2` / `safe3` / `safe4`。
- [x] 发布 artifact manifest 检查：`artifacts/AgentWatcher/vscode-agentwatcher-bridge/package.json` 的 `name` 必须是 `agentwatcher-vscode-session-bridge`。
- [x] 发布 artifact manifest 检查：VSIX 文件名应是 `agentwatcher-bridge-0.1.11.vsix`。
- [ ] 点击 Copilot / Claude session 卡片可打开目标 workspace/session；失败时显示错误。
- [ ] 右键 session 卡片可 handoff 到 Copilot、Copilot CLI 和 Claude，并收到 Bridge ack 成功确认。
- [ ] 中英切换、dark/light 切换同步到主窗口、Session Preview 和 Handoff Panel。
- [ ] Session Preview 正文只通过运行时事件传递，不写入 localStorage 或项目目录临时文件。
- [x] `npm run package:exe` 会清理旧 release zip / 解压目录，并重新生成 `AgentWatcher-v0.1.2-windows-x64.zip`。
- [x] CHANGELOG 已更新 v0.1.2 热修发布包和 SHA256：`93DAFE31A9CC95085226797BEE534E8C0C81624580E5C7CF29DA306313F647C1`。
- [x] 发布包包含 `AgentWatcher.exe`、`vscode-agentwatcher-bridge/`、`agentwatcher-bridge-<version>.vsix`。
- [ ] docs 是否进入 git 由用户在发布前确认，不作为当前实现默认假设。

## Future / Post-v0.1.x

- [ ] 设计 prompt 非剪贴板通道；本次 v0.1.2 热修不实现，也不作为发布阻断。
- [ ] 评估 VS Code command arg、AgentWatcher runtime temp file + token、localhost bridge、named pipe 等方案。
- [ ] 如果未来使用临时文件，禁止写入项目目录；只能写入 AgentWatcher 自身运行时临时目录或系统临时目录，例如 `%TEMP%\AgentWatcher\...`。
- [ ] 为 prompt 临时文件方案补 token 防复用、TTL 过期删除、成功读取后删除、启动时清理陈旧文件。
- [ ] 扩展发布验证到 VS Code Stable/Insiders、100%/125%/150% DPI、8 小时长时间运行。
- [ ] ChatGPT 云端对话：网络卡住时缩短等待（页面里的请求加超时）。现在页面里的请求发不出去时要试三次，约 45 秒才报「网络不通」；接续面板里点「复制」也要跟着等到那时候。

## 已知限制

- ChatGPT 云端对话：macOS 上读取那一段代码能编译，但没有在 Mac 上测过；锁文件在 Mac 上叫别的名字，判断「登录档被占」那一段没写。
- ChatGPT 云端对话：被安全审核拦掉的消息，事后读是空的，记录里只显示一句占位。
- ChatGPT 云端对话：卡片状态取自桌面端的 `chatgpt_async_status` 列，取值含义来自调查记录，实测时全是空值（4 算「等回复」是推断）。
- ChatGPT 云端对话：用到的 ChatGPT 接口没有文档。对方改版时完整记录窗口显示「没有按预期返回数据」，卡片和清单照常可用。

## Phase 1b - Tauri 2 主应用壳

- [x] 创建 Tauri 2 项目骨架。
- [x] 复制 HTML 设计稿为 Tauri 前端入口。
- [x] 安装 Rust/Cargo 工具链。
- [x] 运行 `npm install`。
- [x] 验证 `npm run dev:ui`。
- [x] 验证 `npm run build`。
- [x] 将 HTML 中的桌面背景 mock 拆分为真实窗口 UI。
- [x] 用 Tauri window API 接管四角 resize、拖动、最小化、最大化、关闭。
- [x] 建立 JS 与 Rust backend 的 command/event 通信。

## 已放弃路线

- WPF 纯控件复刻 HTML UI：视觉对齐成本过高，已删除未提交的 WPF 临时项目。

## v0.1.6 发布检查清单

- [x] App 版本在 `package.json`、`Cargo.toml`、`tauri.conf.json` 中一致为 `0.1.6`；Bridge 保持 `0.1.12`。
- [x] 会话用量展示功能随 agent-usage-metrics 任务合入 dev（cd03bed），评审/验收/人工核对记录齐全。
- [x] CHANGELOG 与 README/AGENTS 口径同步，最终 zip SHA256 回填。
- [x] 自动化全过（cargo test、clippy、Bridge 检查、路由测试、git diff --check）并完成 `npm run package:exe`。
- [x] `AgentWatcher-v0.1.6-windows-x64.zip` 包含 `AgentWatcher.exe` 与 `agentwatcher-bridge-0.1.12.vsix`；VSIX 重复安装两次验证。
- [x] GitHub Release 发布并回看 digest。

## v0.1.8 发布检查清单

- [x] App 版本三处一致 0.1.8；Bridge 保持 0.1.12。
- [x] 范围 = 会话分析统计面板（feature/会话分析统计面板，14 笔提交合入 dev）：单会话全生命周期分析（六源逐调用时序、上下文曲线、活动节奏、结构分解）+ 多智能体轨迹泳道（子代理发现、编排标记、并行度、开销排行）+ 分析面板交互 12 轮实测修复（入口统一/关闭/缩放/粒度自适应/块级流布局）。
- [x] cargo test 128+8+8 全过（rebase 后复跑）、build:ui、Bridge 语法与路由、git diff --check、CDP 真实运行时走查（含真会话对数：Claude 808 调用、ZCode 53.7M）。
- [x] `npm run package:exe` 产物核对（exe + cli + vsix 0.1.12）与 SHA256 入 CHANGELOG（B3019EB7…CBFEC）。

## v0.1.7 发布检查清单

- [x] App 版本在 `package.json`、`Cargo.toml`、`tauri.conf.json` 中一致为 `0.1.7`；Bridge 保持 `0.1.12`。
- [x] v0.1.7 范围 = agent-cli 相关已合入 commit（cc9aa64..0536266）+ Codex resume 去重与活跃时长（0bcbc20）。
- [x] CHANGELOG 与 README/AGENTS 口径同步，最终 zip SHA256 回填。
- [x] 自动化全过（cargo test 98+8+8、clippy -D warnings、Bridge 检查、路由测试、git diff --check、真实 Tauri 冒烟）并完成 `npm run package:exe`。
- [x] CLI 30 天全量 133 会话与 GUI 当前 79 会话断言「活跃 <= 跨度」无违规。
- [x] `AgentWatcher-v0.1.7-windows-x64.zip` 包含 `AgentWatcher.exe`、`agentwatcher-cli.exe` 与 `agentwatcher-bridge-0.1.12.vsix`。
- [x] GitHub Release 发布并回看 digest。
