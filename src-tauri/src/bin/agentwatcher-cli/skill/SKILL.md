---
name: agentwatcher
description: 通过 AgentWatcher CLI 开启、接续和测试持久任务：登记已讨论的 roadmap、领取节点、提交 handoff、读取通知并等待人工确认；也可查询本机 AI 会话、用量、导出接续上下文、生成建议回复、生成图片，以及经本机 Chrome 零拷贝调用网页端 Gemini 与 Google Flow（生图/生视频）。用户说用 AgentWatcher 开任务、沿路线施工、测试工作流、查看会话、生成图片或调用网页端 Gemini / Google Flow 时使用。
version: 12
---

# AgentWatcher 任务执行与会话查询

## 调技能开任务

用户调用 `$agentwatcher` 并给出任务目标后，由你操作 CLI，用户不需要编写 JSON、手动建测试数据库或点击界面。

1. 先定位 `agentwatcher-cli`，检查 `workflow --help` 含 `next/watch/apply`，再读 `workflow guide`。仅 `--version` 不能证明支持工作流；旧程序报 unknown subcommand 时不能继续套新协议。可用用户指定的安装目录或当前 AgentWatcher 仓库的实际构建产物；不要凭空猜其他仓库路径。裸命令不在 PATH 时按候选路径找：`~/.agentwatcher/bin/agentwatcher-cli`、`~/.local/bin/agentwatcher-cli`（macOS/Linux）或安装目录里的 `agentwatcher-cli.exe`（Windows 发布包，与 AgentWatcher.exe 同目录）；找到后建议用户执行一次 `agentwatcher-cli install-cli`（默认装进 `~/.agentwatcher/bin` 并自动把该目录写进 shell rc），重开终端后后续会话直接用裸命令。
2. 确定真实 workspace、项目和 roadmap 身份。先读 `workflow snapshot` 找已有任务；继续任务必须复用现有身份，不因新会话重复创建。
3. 新目标先讨论目标、依赖、节点写入范围、验收证据和人应判断什么。用户指定 WayFinder/grilling/brainstorm 时读取它们并完成讨论；缺少关键决策时先讨论，已有明确认可的设计直接沿用。任务拆分应能在一个正常会话完成，不设置施工上下文截止条件。
4. 将确认后的目标写入 `project.create` 与 `roadmap.publish`。用户明确说启动当前节点后，代码节点先 `node.prepare` 再 `node.launch`；已有手工会话用 `node.claim` 绑定。非代码节点需要实际 `workspace`。请求形态与字段从 `workflow guide` 获取，不自造命令。
5. 用 `workflow next --project <id>` 看待处理事项，用 `workflow watch --project <id> --after <cursor>` 按游标收事件；没有动作不代表任务完成，应结合节点和执行状态判断。收到原作者 handoff 后向人交付可读结论、实际证据、风险和需要决定的事项。
6. 默认停在人工确认。人同意接受后才 `handoff.accept`；只有明确授权选定下游时才带 `continueNodes` 或 `authorization.grant`。需要改线时使用 propose、停止回执和新版本发布，不能改写其他会话的施工结论。

### 调技能做验收

用户说“用技能测试”时，由你在独立绝对 `--workflow-home` 和测试 workspace 中建立最小项目、路线、节点，实际领取并完成一个小任务。提交原作者 handoff，核对 `next`、事件游标和服务重启后身份一致；默认保留为 submitted，向用户给出交付与待确认事项。测试授权只覆盖测试项目，不能据此接受真实业务交付或启动下游。说明这是当前会话绑定测试还是另一个真实 Codex 的启动测试，不能把脚本伪造 handoff 说成模型施工。

返回测试数据目录、项目/路线/执行 ID、证据路径、当前状态，以及一条可直接再次调用本技能的接续提示。测试结束后停止测试服务，保留数据；下次 CLI 会按需唤起。

## 持久任务服务

当用户要沿 roadmap 执行节点、更新进度或提交 handoff 时，先读取 `agentwatcher-cli workflow guide`。
用 `agentwatcher-cli workflow snapshot` 查询路线版本、节点归属和通知；用
`agentwatcher-cli workflow apply --file <请求文件>` 提交固定命令的 JSON 请求。
用 `agentwatcher-cli workflow next --project <id>` 读取当前待处理动作，用
`agentwatcher-cli workflow watch --project <id> --after <cursor> --wait-ms 30000` 读取增量事件。
Tauri 工作流窗口只读，不要把按钮或窗口状态当作控制面；所有批准、暂停、退回、恢复和下游授权都走 `apply`。
工作流命令会按需唤起后台服务；原有 session 查询继续只读本地数据。
服务健康与启停单独走 `agentwatcher-cli service status` / `agentwatcher-cli service start` / `agentwatcher-cli service stop`：status 不创建数据、不启动服务；工作流请求会按需唤起，日常不需要手动 start。

每次写请求使用新的 requestId；仅重试同一请求时复用原 ID 和完全相同内容。
保管 node.claim 返回的执行 token，开工、修改范围和交付前查询通知。
收到暂停请求后在安全位置停止新增修改并提交 execution.pause_ack；不要因为会话失联就另开重复施工。
原施工会话提交 handoff，人工接受与启动下游默认分开。只有用户明确授权时才允许自动启动下游。
两次无进展触发“反思一下，方向对了还是错了，继续深挖还是换个思路”，第三次仍无进展转人。
上下文规模用于规划，不是施工中断条件。`humanConfirmed:true` 只记录用户在当前会话中已明确给出的授权：可以代为写入已获授权的动作，不能编造授权或扩大路线。用户要求启动隔离测试时可以发布测试路线，但不能默认接受测试 handoff 或启动下游。

先确认命令可用：执行 `agentwatcher-cli --version`。提示找不到命令时按候选找：`~/.agentwatcher/bin/agentwatcher-cli`、`~/.local/bin/agentwatcher-cli`（macOS/Linux），或向用户询问 AgentWatcher 的安装目录（Windows 发布包里可执行文件与 AgentWatcher.exe 同目录）。macOS/Linux 可让用户执行一次 `agentwatcher-cli install-cli` 自动安装并写 shell rc；此后裸命令稳定可用，未安装前后续命令带完整路径执行。

## 什么时候用

- 想知道本机有哪些 AI 会话、哪些在等人回复（waiting）、哪些在跑（running）、哪些闲着（idle）。
- 想找更早或已归档的历史会话（默认列表只看最近 7 天、隐藏归档）。
- 想看某个会话聊了什么、花了多少 token、调了多少次工具。
- 要把某个会话的上下文导出来，交给新的会话接续。
- 想读另一台电脑上的 AI 会话：先 SSH 到那台机器，在远端跑同一套 CLI（见「跨机器读取」）。
- 想替某个会话拟一条下一句话（建议回复），由用户决定发不发送。
- 想生成一张图片（UI 稿、示意图、素材），而当前 agent 自己没有生图通道。
- 想把大仓源码/长调研交给本机 Chrome 登录的网页端 Gemini（如 Google AI Ultra 独立网页额度），让它直接零拷贝落盘成可执行方案 `.md`，避免当前 agent 双倍消耗 Token。
- 想用本机 Chrome 登录的 Google Flow（Ultra 独立 Flow 点数池）生成 Nano Banana 3 图片（1K/2K/4K、最多 14 张参考图）或 Omni 1.2 Flash / Veo 3.1 Lite 视频（文生视频或首尾帧动画）并零拷贝下载到磁盘。
- 想通过调技能开启或接续持久任务、按已确认路线施工，或在隔离目录验收任务流程。

## 命令

| 命令 | 做什么 |
| --- | --- |
| `agentwatcher-cli session list [--provider <名>...] [--status waiting\|running\|idle] [--workspace <路径>] [--limit <n>] [--active-days <n>] [--include-archived] [--exclude-playground]` | 会话元数据列表，不含对话文本 |
| `agentwatcher-cli session show <id> [--content]` | 单会话详情（预览级）；`--content` 取正文视图 |
| `agentwatcher-cli session usage <id>` | 用量明细：token、轮次、工具调用、成本、topTools |
| `agentwatcher-cli handoff export <id>` | 导出接续上下文 Markdown |
| `agentwatcher-cli suggest prompt <id>` | 只组装上下文与提示词，不调模型、不写盘，用来核对建议依据 |
| `agentwatcher-cli suggest generate <id> [--avoid <上一条>] [--model <模型名>] [--effort <档>] [--timeout <秒>] [--engine auto\|sample\|exec] [--via session\|codex] [--session-path <路径>]` | 真实调模型生成一条建议，会产生 token 用量 |
| `agentwatcher-cli imagegen generate <提示词> [--out <路径>] [--timeout <秒>]` | 经 Codex 内置 image_gen 生成一张图片；真实调用模型、产生用量，见「生成图片」 |
| `agentwatcher-cli gemini connect [--timeout <秒>] [--channel <渠道>] [--user-data-dir <目录>] [--browser-url <地址>] [--ws-endpoint <地址>]` | 启动或复用常驻 Chrome CDP 桥接（在 Chrome 点一次「允许」后，所有 agent 无限次无感调用） |
| `agentwatcher-cli gemini disconnect` | 停止常驻 Chrome CDP 桥接进程并清理本地状态 |
| `agentwatcher-cli gemini status [--channel <渠道>] [--user-data-dir <目录>] [--browser-url <地址>] [--ws-endpoint <地址>]` | 只读检查本机 Chrome 远程调试连通性、登录状态与已开 Gemini 标签页，不消耗额度 |
| `agentwatcher-cli gemini usage [--days <n>]` | 查看网页端 Gemini 本地调用账本（模型/模式计数、估算吞吐、替主控省下的本地 Token 与限额提醒），只读不消耗额度 |
| `agentwatcher-cli gemini pack --dir <目录> [--out-dir <目录>] [--max-mb <n>] [--allow-secrets]` | 纯本地打包源码目录为分卷 Markdown 并做凭据泄露预检，不连网、不消耗额度 |
| `agentwatcher-cli gemini ask [提示词] [--prompt-file <文件或->] [--file <路径>...] [--dir <目录>] [--model carbon\|neon\|helium\|auto] [--think low\|medium\|high] [--mode chat\|canvas\|deep-research] [--temporary] [--conversation <链接或ID>] [--out <路径>] [--stdout-content] [--timeout <秒>] [--stall-timeout <秒>] [--keep-tab] [--allow-secrets]` | 经本机 Chrome CDP 驱动网页端 Gemini 零拷贝上传源码并将完整 Markdown 直接落盘，stdout 仅回元信息与目录，见「调用网页端 Gemini」 |
| `agentwatcher-cli flow connect [--timeout <秒>] [--channel <渠道>] [--user-data-dir <目录>] [--browser-url <地址>] [--ws-endpoint <地址>]` | 启动或复用共享常驻 Chrome CDP 桥接（与 `gemini connect` 共用同一进程，全机只需点一次 Chrome「允许」） |
| `agentwatcher-cli flow disconnect` | 停止共享常驻 Chrome CDP 桥接进程并清理本地状态 |
| `agentwatcher-cli flow status [--account <n>] [--channel <渠道>] [--user-data-dir <目录>] [--browser-url <地址>] [--ws-endpoint <地址>]` | 只读检查 Chrome 连通性、Google Flow 登录态、账号索引与剩余点数（不消耗点数） |
| `agentwatcher-cli flow usage [--days <n>]` | 查看 Google Flow 官方点数池快照（精确剩余点数、重置时间）与本地生成账本，只读不消耗点数 |
| `agentwatcher-cli flow image [提示词] [--prompt-file <文件或->] [--ref <图片>...] [--model nano-banana-3\|nano-banana-2.1\|nano-banana-2-lite] [--aspect 16:9] [--resolution 1k\|2k\|4k] [--think low\|medium\|high] [--count 1..4] [--project <链接或ID>] [--account <n>] [--out <路径或目录>] [--max-credits <n>] [--dry-run] [--timeout <秒>] [--keep-tab]` | 经 Google Flow `/image` 零拷贝生成并下载图片到本地，见「调用 Google Flow」 |
| `agentwatcher-cli flow video [提示词] [--prompt-file <文件或->] [--first-frame <图片>] [--last-frame <图片>] [--ref <素材>...] [--model omni\|veo-lite\|veo-lite-low] [--aspect 16:9\|9:16] [--resolution 360p\|720p\|1080p\|4k] [--count 1..4] [--project <链接或ID>] [--account <n>] [--out <路径或目录>] [--max-credits <n>] [--dry-run] [--timeout <秒>] [--keep-tab]` | 经 Google Flow `/video` 或 `/animate`（首尾帧）零拷贝生成并下载 MP4 视频到本地，见「调用 Google Flow」 |
| `agentwatcher-cli skill list [--dir <路径>]` | 看各宿主技能目录的安装状态 |
| `agentwatcher-cli skill install [--dir <路径>]` | 把这份技能装进宿主目录，重复执行即覆盖升级 |
| `agentwatcher-cli skill status [--dir <路径>]` | 自检安装状态：逐宿主给出下一步动作（none / skill install / skip）与汇总 |
| `agentwatcher-cli skill print` | 打印内嵌技能正文，供宿主自行写盘或与已装副本比对 |
| `agentwatcher-cli skill remove [--dir <路径>]` | 从宿主技能目录移除这份技能 |
| `agentwatcher-cli install-cli [--dir <路径>]` | 把 CLI 自身复制进 PATH 可达目录（默认 `~/.agentwatcher/bin`，macOS/Linux 自动幂等写 shell rc），重开终端后裸命令稳定可用 |
| `agentwatcher-cli service status` | 读服务健康状态，不创建数据、不启动服务 |
| `agentwatcher-cli service start` | 启动或复用本机任务服务 |
| `agentwatcher-cli service stop` | 请求服务停止调度；关闭主窗口只是收起到托盘，外部施工继续 |
| `agentwatcher-cli workflow plugin --name <插件名> --command <命令ID> --file <JSON或->` | 调用已挂载且启用的插件描述文件声明的命令 ID；只执行声明过的 ID，不接收任意 program/args |
| `agentwatcher-cli workflow restore --file <备份包> --confirm` | 服务停止后从备份恢复数据库；保留旧库并暂停恢复的项目，需显式 confirm |

会话 ID 形如 `opencode:abc123`，从 `session list` 的输出里拿，跨次调用稳定。所有按 ID 查询的命令（show / usage / handoff export / suggest）对 Codex 会话额外接受深链形态 `codex://threads/<uuid>` 与裸 UUID，会自动换算成 `codex:<uuid>`；裸 UUID 一律按 Codex 解释。

`session list` 的 `data` 形如 `{ "sessions": [...], "total": <条数> }`。每个条目的时间有两份口径：`timeLabel` 是相对天数（如 `140d`，给人看的），`updatedMs` 是最后更新的毫秒时间戳（给程序用的）。要按日期范围搜会话（比如某个月），用 `updatedMs` 过滤，别拿 `timeLabel` 换算。

## 状态口径

- `waiting`：在等用户审批或选选项，会话本身停在一个问题上。
- `running`：近期有内容活动，还在干活。
- `idle`：跑完一轮在等下一条指令。

建议回复针对的是「跑完一轮」的场景，也就是 `idle`。`waiting` 的会话通常应该直接回答它提出的问题，而不是推测用户下一句想问什么。

## 生成建议

1. 先 `suggest prompt <id>` 看依据：返回 `prompt`（完整提示词）、`turns`（进上下文的角色序列）、`fingerprint`、`workspacePath`。这一步不花钱，怀疑建议跑偏时先看它。
2. 再 `suggest generate <id>`。它会按会话所属 agent 选生成通道：Codex 会话优先走 app-server 的 `thread/sample`（直接继承真实会话历史，小会话更快），会话文件超过 1MB 或采样不可用时自动回落 `codex exec`；ZCode 走无头 `zcode.cjs`；OpenCode 走 `opencode run`（上下文从它的 sqlite 会话库里读）；WorkBuddy 复用 `codex exec` 但上下文取自它的转录。一次大约 5 到 15 秒。要指定模型或推理档就加 `--model gpt-6.1-sol --effort high`；不加则沿用本机 Codex 配置（当前是 `gpt-6.1-sol` / `medium`）。`high` 档本地实测约 30 秒以上，超过默认 45 秒上限时用 `--timeout 180` 放宽。
   - `--engine sample` 强制走采样、忽略体积门控；长会话会把整段历史送进模型，30 万 token 的会话要 25 秒以上，一般不要用。**采样的模型与档位继承会话本身，`--model` / `--effort` 对它无效**；要指定档位请用 `--engine exec`。
   - `--engine exec` 强制走单轮 `codex exec`（只带最近 4 轮上下文），长会话或不希望产生 fork 副本时用。
   - `--via codex` 是**跨引擎**：让 Codex 给非 Codex 会话出建议，用于 copilot / copilot-cli / claude 这类自身没接生成引擎的会话，也可让 ZCode / WorkBuddy / OpenCode 临时换脑。它会读该会话的尾部几轮拼成 prompt，再走 `codex exec`（永远不走 `thread/sample`，因为源会话不是 Codex thread）。建议仍标记为原会话的 provider，但 `engineLabel` 是 `codex/cross`。转写读不到就明确失败——OpenCode 的会话在 sqlite 里，走专门的 `message` + `part` 抽取器，同样支持跨引擎。
   - `--session-path <路径>`：跨引擎时手动指定转写文件。后端会按会话 id 里的 uuid 自行找（`~/.claude/projects/*/<uuid>.jsonl`、`~/.copilot/session-state/<uuid>/events.jsonl`），找不到时再用这个参数兜底；界面会直接把扫描到的 sessionPath 带过来。
   - 采样默认用 `service_tier=priority`（与官方预测同档，更快但费率更高）。想退回默认档就设环境变量 `AGENTWATCHER_SERVICE_TIER=default`。
   - 采样通道会为每次生成 fork 一份只读副本并在结束后归档，不会留在会话列表里；它要求该会话存在且至少有 1 轮对话。
3. 返回 `data` 形如 `{ "sessionId", "provider", "text", "question", "options", "fingerprint", "engineLabel", "createdAtMs" }`。`text` 就是那条建议，最多 120 字；`engineLabel` 标出实际生成引擎（`codex/sample` / `codex/exec` / `codex/cross` / `zcode` / `opencode/run`）。
4. 建议只生成文本，**这个命令不会自动发送**。发不发由用户决定；本命令没有发送能力。
   - 但桌面端有「自动回复」开关（会话卡片右键「自动回复此会话」）：开启后，该会话从 `running`/`waiting` 转 `idle` 时，AgentWatcher 会自动用**会话自己的 agent** 生成一条建议并发回会话。护栏：每小时 6 次、会话冷却 2 分钟、连续两次同回复熔断（需用户手动发过一条才解除）。审计写在 `%TEMP%\AgentWatcher\auto-replies\audit.jsonl`。仅 `codex` / `zcode` / `opencode` 支持（要有发送通道），默认全关。
   - 这与 ZCode 的「自动作答」不同：自动作答只在 AskUserQuestion 的结构化选项里挑一个，自动回复是把生成的原文发回会话。

失败码：

- `unsupported_provider`：这个 agent 还没接生成通道；改用 `--via codex` 或只能用查询命令。
- `suggestion_generation_failed`：跨引擎时读不到会话转写（文件不存在、格式不认、没有有效的 user 轮）。加 `--session-path` 指定文件再试。
- `generation_failed`：会话文件缺失、资格校验未过（plan 模式 / 非 openai provider / 模型在黑名单）、引擎超时或输出无法解析。真实原因在 stderr，stdout 只有信封。

生成前后会各取一次会话指纹做比对：如果生成期间源会话又前进了，这条建议会作废（`generation_failed`），重跑一次即可。

## 生成图片

`agentwatcher-cli imagegen generate "<提示词>"` 经 Codex 的 `codex exec` 触发其内置 image_gen 工具生图，跟当前会话属于哪个 agent 无关，所有宿主都能用，也不需要 `OPENAI_API_KEY`。生图模型由 Codex 云端自动选择，命令面没有 `--model`、不随本命令版本绑定。提示词把画面要素写全（内容、构图、风格、要出现的文字），一次生成一张；默认 240 秒超时，慢任务用 `--timeout 300` 放宽。

成功时 `data` 带：`outputPath`（产物落盘路径）、`sourcePath`（Codex 侧原件）、`promptSource`（提示词来自系统 imagegen skill 还是内置副本）、`threadId`、`elapsedMs`、`tokenUsage`（编排 token 用量，取不到时为 null）。`--out` 不给时落到系统临时目录 `AgentWatcher\imagegen\`；Codex 家目录 `generated_images/<thread>/` 下的原件始终保留。

失败码：

- `codex_unavailable`：找不到 codex CLI 或 node；装好 Codex 并登录后重试。
- `codex_timeout`：超时。未登录有时表现为静默挂起后被归入超时；反复超时先在终端跑一次 `codex` 确认登录态与网络。
- `codex_auth_failed`：登录态失效，先重新登录 Codex。
- `generation_failed`：编排模型没调起 image_gen、产物缺失或服务端错误；stderr 有分类日志。

## 调用网页端 Gemini

`agentwatcher-cli gemini` 直接通过本机 Chrome DevTools Protocol（CDP）连接用户已登录的 Chrome（在 Chrome 地址栏打开 `chrome://inspect/#remote-debugging` 开启远程调试，或传 `--browser-url http://127.0.0.1:9222` / `--ws-endpoint`），**不依赖 Antigravity 或任何 MCP 服务器**，Codex / Claude Code / OpenCode / ZCode / 任意终端脚本均可直接调用。

设计核心是**零双倍 Token** + **一次授权全天免弹窗** + **不依赖桌面端，按需自启 CLI 桥接** + **单工作标签页复用**：
1. **绝不要求启动 AgentWatcher 桌面端**：如果桌面端已在运行，会自动复用桌面端托管的纯 CDP 帧转发层；如果桌面端未运行，直接跑 `gemini status` / `gemini ask` / `flow status` / `flow image` 会**自动按需拉起独立常驻 CLI 桥接**（也可显式执行 `agentwatcher-cli gemini connect`），桥接凭证保存在 `%LOCALAPPDATA%\AgentWatcher\web-chrome\bridge.json`（全机跨宿主共享，包括 Orca / Codex / Claude / Antigravity）。只需在 Chrome 顶部点一次「允许」，之后所有 agent 无限次免弹窗复用且升级 CLI 不必重授权。不再需要时可跑 `agentwatcher-cli gemini disconnect`。
2. 遇到 `chrome_connect_timeout` 时，原因只是 Chrome 顶部弹出的「允许远程调试」无人点击——此时可直接跑 `agentwatcher-cli gemini connect` 拉起 Chrome 前台并提示用户点一次「允许」，**切勿向用户误报“必须启动 AgentWatcher 桌面端才能使用”**。
3. 连续非临时调用会原地复用同一个固定的后台 Gemini 工作标签页（不堆积新标签页），每次调用的真实轮次、估算吞吐与替主控省下的本地 Token 会自动记入本地账本，可随时跑 `agentwatcher-cli gemini usage` 查看。
4. 可先跑 `agentwatcher-cli gemini status` 确认连通与登录状态（不消耗模型额度）。
5. 需要传整个项目源码时，可先 `agentwatcher-cli gemini pack --dir <目录>` 预检文件数与凭据扫描结果，或直接在 `gemini ask` 上带 `--dir <目录>` / `--file <路径>`（走原生 CDP `DOM.setFileInputFiles` 直传，调用方 agent 无需自己读源码转述）。默认开启凭据扫描，发现疑似 API Key/私钥会拒绝上传，防止泄露。
6. 跑 `agentwatcher-cli gemini ask "<任务>" --dir <目录> --model carbon --think low --out <方案.md>`：
   - 完整原始 Markdown 通过页内复制事件拦截直接写盘到 `--out`（不污染系统剪贴板）；
   - 默认 JSON 信封**不含全文正文**，只返回 `outputPath`、`conversationUrl`、`headings`、`charCount`、`preview`、`elapsedMs`（几十个 Token），调用方按需只读落盘文件的对应章节即可开始施工；需要内联全文时显式加 `--stdout-content`。
   - 支持 `--conversation <链接或ID>` 续聊既有会话、`--temporary` 开临时对话、`--mode canvas` / `deep-research` 切工具模式；内置 `--stall-timeout` 看门狗（默认 90 秒无新增输出自动停止，避免深度思考假死）。

失败码：
- `chrome_unavailable` / `chrome_connect_timeout` / `permission_denied`：Chrome 未开远程调试、授权确认超时或目录无读权限。
- `not_logged_in` / `captcha_blocked`：需要用户在 Chrome 手动登录或完成人机验证（CLI 绝不绕过）。
- `secrets_detected`：源码/附件命中疑似密钥或凭据，已阻断上传；脱敏后重试或确认占位符后显式传 `--allow-secrets`。
- `stream_stalled` / `generation_timeout` / `empty_response`：网页端流式假死、超时或正文为空；建议换 `--model carbon --think low` 或精简提示词。

## 调用 Google Flow

`agentwatcher-cli flow` 与 `gemini` 共用同一个全机常驻 Chrome CDP 转发层，**同样不要求启动 AgentWatcher 桌面端**（桌面端开着则自动复用，未开则 `flow status` / `flow image` / `flow video` 或 `flow connect` 自动按需拉起独立 CLI 常驻桥接，全机只需在 Chrome 点一次「允许」）。

工作模式与零拷贝保障：
1. **多账号自动定位 + 单工作标签页与默认项目复用**：优先使用 `--project <含 /u/n/ 的链接>` → 持久化的默认复用项目（首次自动创建并命名为 `AgentWatcher Studio`）→ `--account <n>` → 环境变量 `AGENTWATCHER_FLOW_ACCOUNT` → 自动复用 Chrome 中已打开的 `flow.google.com/u/<n>/` 标签页（回退 `gemini.google.com/u/<n>/`）。全程复用单个固定工作标签页，连续调用绝不多开新页签或堆砌垃圾项目。先跑 `agentwatcher-cli flow status`（0 点数）或 `agentwatcher-cli flow usage` 核对官方精确剩余点数与重置时间。
2. **直连生成命令（跳过对话智能体）**：`flow image` 自动走 Flow 项目的 `/image` 直接模式（支持 Nano Banana 3、1K/2K/4K、最多 14 张 `--ref` 参考图）；`flow video` 默认走 `/video`（支持 Omni 1.2 Flash / Veo 3.1 Lite / `--ref`），传入 `--first-frame` 或 `--last-frame` 时自动切到 `/animate` 首尾帧模式。
3. **二进制零拷贝落盘**：通过 CDP `Browser.setDownloadBehavior` 拦截浏览器原生下载流直落 `--out` 路径（不经过 JSON Base64 膨胀）；stdout 仅返回 `outputPaths`、`byteSizes`、`projectUrl`、`estimatedCredits`、`elapsedMs` 等极简元信息。
4. **点数护栏**：`--count` 默认 `1`（避免 Flow 页面默认 x2 双倍扣费）；支持 `--dry-run`（读取预估点数后中止，消耗 0 点数）和 `--max-credits <n>`（预估超限自动中止）；扣费命令绝不自动重试。

失败码：
- `flow_insufficient_credits`：账户点数不足，或预估消耗超过 `--max-credits` 被护栏拦截。
- `flow_policy_blocked` / `flow_rate_limited`：触发内容安全策略或频率限制。
- `download_failed`：生成完成但浏览器下载未成功落盘（可复用返回的 `projectUrl` 在浏览器取回）。

## 时间窗口与归档

默认只列最近 7 天的活跃会话，归档会话不出现。要搜全历史：

- `--active-days 0` 不限时间（非 0 值夹在 1 到 30）。全历史模式下 `--limit` 上限 20000，默认仍是 80。
- `--include-archived` 连归档会话一起列：Codex 的 `archived_sessions` 目录（含 `.jsonl.zst` 压缩档）、OpenCode/ZCode 的 `time_archived`、Claude/Copilot 的归档标记、WorkBuddy 的 `deleted_at` 软删行（WorkBuddy 没有归档目录，软删就是它的归档口径）。
- 找归档或窗口外的会话推荐组合：`session list --active-days 0 --include-archived --limit 20000`。万级会话库（如 OpenCode）这一条命令数秒返回。
- WorkBuddy 的 playground 会话（`is_playground=1`）默认纳入列表；只要普通会话时加 `--exclude-playground`。没有工作区的 playground 行仍照默认规则排除。
- `session show` / `session usage` / `handoff export` 对归档、窗口外的会话 ID 同样可用（内部会做定向兜底查找），不用先改 list 参数。
- 子代理会话（Codex subagent 线程、ZCode `subagent_child`）和临时目录工作区的会话照默认规则排除。

## 输出格式

默认输出 JSON 信封，一条命令只输出一个文档：

```json
{
  "command": "session list",
  "ok": true,
  "data": {},
  "error": null,
  "messages": []
}
```

- 退出码：0 成功；1 命令失败（含 `session_not_found`、`generation_failed`）；2 用法错误。
- 空列表、某个 provider 未安装都不是失败。
- 只解析 json 模式的 stdout；`--format human` 是给人看的，不要解析它。

## 内容分级

`session list` 只有元数据（状态、标题、工作区、时间、用量）。`session show` 默认到预览级（标题、状态、最后用户输入、AI 摘要）。`--content` 才有正文：OpenCode / ZCode 给完整 transcript 的导出文件路径（Markdown，可直接读文件），其他 provider 给原始会话文件路径（JSONL，需要自己解析）；Codex 的 `.jsonl.zst` 归档会先解压出一份 JSONL 副本再给路径（同时保留 `rawSessionArchive` 指向原始压缩档）。

## 跨机器读取

CLI 不联网、不监听端口，只读本机数据源；AgentWatcher 没有可供远程直连的服务，也没有计划开。要读另一台电脑上的会话，经你既有的 SSH 通道登录那台机器，在远端跑同一套 CLI：`agentwatcher-cli session list` 找 id，`agentwatcher-cli session show <id> --content` 看正文，`agentwatcher-cli handoff export <id>` 导出完整上下文文件，再用 scp / sftp 取回本机。远端没装 CLI 时，先在那台机器的 AgentWatcher 仓库构建并执行 `agentwatcher-cli install-cli`。SSH 通道、端口映射与连接包是用户环境的事实，不归本技能管；不要因此发明新的远程访问协议或端口。

## 守则

- 只读命令：`session list` / `session show` / `session usage` / `suggest prompt` / `skill list` / `skill status` / `skill print` / `service status` / `gemini status` / `gemini usage` / `flow status` / `flow usage`（不启动服务、不调用模型、不消耗点数）。
- 写盘命令：`handoff export` 写系统临时目录的 `AgentWatcher\handoff-sources\`（每次导出生成新文件），对 `.jsonl.zst` 归档取正文时在同目录写解压副本；全历史 `session list`（`--active-days 0` 或 `--include-archived`）写 `AgentWatcher\cli-scan-cache\` 下的跨进程扫描缓存（120 秒有效）；`skill install` / `skill remove` 只动宿主的 `agentwatcher` 技能目录；`imagegen generate` 写 `--out` 指定路径，缺省写系统临时目录 `AgentWatcher\imagegen\`；`gemini pack` 写 `--out-dir` 或系统临时目录 `AgentWatcher\web-gemini\bundles\`；`gemini ask` 写 `--out` 或系统临时目录 `AgentWatcher\web-gemini\`；`flow image` / `flow video` 写 `--out` 或系统临时目录 `AgentWatcher\web-flow\outputs\`。
- 计费命令：`suggest generate` 不写盘，但会真实调用外部模型、消耗该 agent 账号的用量。不要在一个循环里反复调用；同一条会话要换一条建议时加 `--avoid <上一条>`，而不是重试。两条通道的 token 口径不同：采样送整段历史，exec 只送尾部 4 轮，长会话用 exec 更省。`--via codex` 走的是 Codex 账号，即使源会话属于别的 agent。`imagegen generate` 与它同级计费：走 Codex 账号、产生编排 token 用量，批量出图逐张调用即可。`gemini ask` 消耗 Chrome 登录账号的网页端 Gemini 独立额度，适合低频重脑力/大上下文任务，禁止高并发猛刷。`flow image` / `flow video` 消耗 Chrome 登录账号的独立 Google Flow 点数池（Ultra 下 Nano Banana 3 常规出图可能为 0 点数，视频生成会实扣点数），提交前可用 `--dry-run` / `--max-credits` 把关，禁止并发猛刷。
- 要最新状态就重新执行 `session list`。全历史模式的同参数查询 120 秒内可能读到缓存快照，需要确保重新扫描时加 `--no-cache`；默认 7 天窗口的查询不缓存。
- 原有会话查询不启动后台服务；`workflow` 任务命令与 `gemini` / `flow` 网页命令均支持**不依赖 AgentWatcher 桌面端运行**，未检测到运行中的对应服务时会自动按需拉起独立 CLI 常驻后台进程（可用 `service stop` / `gemini disconnect` 关闭）。`node.launch` 和 `review.launch` 会真实调用 Codex 并产生用量。
- 宿主里装的技能副本可能落后于当前程序版本：`skill list` 报 `outdated` 时用 `skill install` 覆盖升级，装完再按新版命令用。
