---
schema_version: "1"
protocol: "1.3.0"
artifact: research
artifact_id: "ar_3XPZZYQYQZGKR5GWC060TGH34Q"
work_item_id: "wi_31ZXZFVB7QS7D1CY8JNAT79SG2"
created_at: "2026-12-14T04:58:00Z"
producer: aes-research
supersedes: null
dependencies:
  work_item_contract_digest: "sha256:ec1c45afad413e927abc57d552026c407c9a19ed86b388f2582e1d58a0adfadc"
  artifacts: []
result: partial
---
# ChatGPT 桌面端的会话历史存在哪，AgentWatcher 现在漏了什么

## 问题与停止条件

问题：ChatGPT 桌面端在本机记下的会话历史，哪些是 AgentWatcher 现在看不到的；只读本机的文件和数据库，能不能把它们列出来，并判出「等回复、跑着、闲着」。

停止条件：查清数据落点和表结构，量出现有扫描的缺口，判明三档状态和点击跳转在本机数据上能走多远，给出接入做法的对照。不改代码，不读 `auth.json` 这类凭据文件，不把会话正文和账号标识抄进这份记录。

适用版本：

- 桌面端是 Windows 包 `OpenAI.Codex`，包版本 26.1209.5187.0，包清单里的显示名是 ChatGPT，程序自己记的版本是 26.1209.41427。
- 运行时（`threads.cli_version` 一列里最大的值）是 0.177.4。
- AgentWatcher 的代码看的是 `dev` 分支提交 `3733608`。实测用的命令行工具是 11 月 30 日构建的 0.1.12，没有为这次调查重新构建。

除单独注明外，数字都是 2026-12-14 12:56:27 在本机量的。这台机器上会话一直在新增，隔几分钟重测会有个位数到十位数的出入。

## 结论

1. ChatGPT 桌面端的数据目录是 `~/.codex`。家目录下没有 `.chatgpt`。
2. 桌面端在本机开的会话，AgentWatcher 现在已经几乎全看得到。全历史加归档能列出 1616 条，索引库里的顶层会话是 1688 条。两者差 72 条：49 条已经没有原始文件，22 条把工作区放在系统临时目录下、被默认黑名单挡掉，1 条是测量那两分钟里新建的。
3. 现在完全看不到的是另一类：桌面端「会话目录」里记着的 76 条 ChatGPT 云端对话，分属 4 个账号。它们在本机只有标题、时间和所属项目，正文不在本机。
4. 还有 2511 条子代理派生出来的会话看不到，代码里是有意过滤的。
5. 「跑着」和「闲着」可以从本机数据库判出来。「等回复」判不出来：本机数据里没有「正在等用户审批或输入」的记录，只有正在运行的 app-server 在内存里知道。
6. 默认 7 天窗口列出 76 条，其中 69 条是自动化会话，由别的项目用 `codex exec` 批量启动；从桌面端这类交互界面开的只有 8 条。
7. 只查索引库，列出近 7 天的未归档会话用时 0.01 秒；命令行扫文件，默认窗口用时 3.1 秒，全历史加归档用时 24.5 秒。
8. 用户说的「dot」是桌面端里叫 Dot 的功能，用户 2026-12-14 16:03 发截图确认。下面「「dot」指什么」一节是按两种读法写的，已加更正；Dot 的聊天记录在本机能读到什么，见 `research/Dot 聊天记录在本机能读到什么-research.md`。

## 「dot」指什么

更正（2026-12-14 16:35）：用户发来一张桌面端截图，标题栏是 Dot 的头像和名字，确认是下表第二种读法。下面第二行「不支持它的证据」里那句「本机没有查到任何一条 Dot 对话落在本地」，还有本节末尾那句「没有一条能认出是 Dot 对话」，都不成立：会话目录里有一条标题是「深度研究 3D世界早报」的记录，和截图对得上，我第一轮没能认出来。它的正文不在本机。详见 `research/Dot 聊天记录在本机能读到什么-research.md`。

两种读法都说得通，本机各有证据。

| 读法 | 支持它的证据 | 不支持它的证据 |
| --- | --- | --- |
| 家目录下的点目录，即 `~/.codex` | AgentWatcher 把会话叫 session，桌面端的会话记录确实都在这个目录里 | 目录名是 `.codex`，用户在 AGENTS.md 里一直写 `~/.codex` |
| 桌面端里叫 Dot 的功能 | 程序里有 `codex://dots` 深链和「personal Dot」「always-on dot」这类文案；本机在 2026-11-08 11:04 走过一次 Dot 的初始化 | Dot 的对话在程序里叫 thread 和 room；第一轮没有认出本机的 Dot 对话（更正见本节开头） |

Dot 是什么（查到的）：ChatGPT 桌面端里的常驻个人代理。程序包 `webview.asar` 里它的文案有「Hand off work to your always-on dot」「Your primary dot opens from the sidebar and receives your texts」。它能连到用户的电脑、Slack、Teams 和邮箱执行任务，有自己的浏览器，还能录会议。它在云端接口里的编号叫 `tbo_id`，对话地址是 `https://chatgpt.com/dots/<编号>`。

本机只有一处 Dot 留下的痕迹（查到的）：`state_5.sqlite` 的 `threads` 表里有 7 条会话，`thread_source` 是 `onboarding_checklist`，都创建于 2026-11-08 11:04，来源程序是 `codex_work_desktop`，工作目录是 Slack、Gmail、Notion、Google Drive 这几个插件目录。这是 Dot 初始化时留下的。

本机没有的东西（查到的）：`threads` 表里没有来自 Dot 的会话；会话目录里 76 条云端对话，第一轮没有认出哪条是 Dot 对话（更正：有一条能认出来，见本节开头）；桌面端本地缓存（17 个文件，5.7 MB）里没有 Dot 的键名。

## 看了哪些地方

| 看了什么 | 它是什么 | 怎么看的 | 时间 |
| --- | --- | --- | --- |
| `C:\Program Files\WindowsApps\OpenAI.Codex_26.1209.5187.0_x64__2p2nqsd0c76g0\AppxManifest.xml` | 桌面端的包清单 | 读显示名、登记的协议 | 12:28 |
| 注册表 `HKCU\Software\Classes` | 协议登记 | 查 `codex`、`chatgpt` 两个键 | 12:28 |
| `~/.codex` 根目录及各子目录 | 桌面端和 Codex 命令行共用的数据目录 | 列目录、数文件 | 12:30 至 12:58 |
| `~/.codex/state_5.sqlite` | 本机会话的索引库 | 用 Python 自带的 SQLite 只读打开，读表结构、迁移记录、索引定义，统计行数 | 12:33、12:56 |
| `~/.codex/thread_history_1.sqlite` | 会话内容的整理库 | 同上，另做一次全表扫描统计条目类型 | 12:40 至 12:56 |
| `~/.codex/sqlite/codex.db` | 桌面端程序自己的数据库，含会话目录 | 同上 | 12:44 至 12:56 |
| `app\resources\app.asar`、`webview.asar` | 桌面端的主程序包和界面程序包，都没有压缩 | 按字节搜关键字，读前后文 | 12:50 至 13:00 |
| `%APPDATA%\Codex\web\Codex\Default` | 桌面端的界面缓存（IndexedDB、Local Storage） | 列目录，按字节搜关键字 | 12:52 |
| `src-tauri\src\lib.rs` 等源码 | AgentWatcher 现有的 Codex 扫描 | 派只读调查定位函数和行号，关键行号我又核对了一遍 | 12:35 至 13:00 |
| `src-tauri\target\release\agentwatcher-cli.exe` | 已构建的命令行工具 | 跑 `session list`，统计返回条数和耗时 | 12:45、12:56、13:02 |
| 临时家目录里的 5 个文件副本 | 隔离实验 | 把 3 个被挡的文件和 2 个正常列出的文件的副本放进主检出的 `.tmp` 下，把 `USERPROFILE` 指过去再跑命令行。只拷贝，不动原文件 | 13:10 |

所有数据库都是用 `file:<路径>?mode=ro` 这种只读方式打开的，桌面端当时一直在运行，没有出现打不开或被锁的情况。

## 本机的会话数据落点

### 文件和数据库一览

| 落点 | 存什么 | 规模 | AgentWatcher 现在读不读 |
| --- | --- | --- | --- |
| `~/.codex/sessions/` | 本机会话的原始记录，一个片段一个 `rollout-<时间>-<编号>.jsonl`，旧的在原地压成 `.jsonl.zst` | 87 个 `.jsonl`，1178 个 `.jsonl.zst` | 读 |
| `~/.codex/archived_sessions/` | 归档会话的原始记录 | 4 个 `.jsonl`，2896 个 `.jsonl.zst` | 不隐藏归档时读 |
| `~/.codex/state_5.sqlite` | 会话索引，`threads` 表一会话一行 | 4199 行，库 55 MB | 只读 `threads.name` 一列 |
| `~/.codex/thread_history_1.sqlite` | 原始记录拆成「轮」和「条目」两张表 | 4215 MB，约 1.2 万轮，约 72 万条目 | 不读 |
| `~/.codex/sqlite/codex.db` | 桌面端程序的会话目录、自动化、收件箱等 12 张表 | 库 40 万字节，预写日志 3.9 MB | 不读 |
| `~/.codex/session_index.jsonl` | 会话的改名记录，三个字段 `id`、`thread_name`、`updated_at` | 1246 行 | 只监听不读 |
| `~/.codex/turn_metadata_1.sqlite` | `turns`、`facts` 两张表 | 14 万字节 | 不读 |
| `~/.codex/sqlite/` 下的其余库 | 6 月留下的旧索引库副本、`codex-dev.db`、`codex-thread-summaries-dev.db` | 最大的 738 MB | 不读 |

### 索引库 `state_5.sqlite`

`threads` 表是桌面端侧栏和命令行共用的会话清单。表结构由 64 条迁移逐步加出来，最新一条是 2026-11-21 的「thread listing indexes」。

和监控有关的列：

- 身份与位置：`id`、`rollout_path`、`cwd`、`project_id`、`attached_thread_parent_id`。
- 时间：`created_at_ms`、`updated_at_ms`、`recency_at_ms`、`archived_at`。
- 分类：`source`、`thread_source`、`originator`、`model_provider`、`model`、`cli_version`、`history_mode`。
- 展示：`title`、`name`、`first_user_message`、`preview`、`is_pinned`、`thread_section_id`。
- 归档：`archived`。

本机的取值分布（查到的）：

| 列 | 取值与数量 |
| --- | --- |
| `source` | `exec` 970，`vscode` 718，JSON 形式的子代理来源 2511 |
| `thread_source` | `user` 1453，`subagent` 2474，空 165，`guardian_review` 37，`agent_created_thread` 62，`onboarding_checklist` 7，`voice_chat` 1 |
| `archived` | 顶层会话里已归档 619 条 |
| `history_mode` | `paginated` 4144，`legacy` 55 |
| `has_user_event` | 4199 行全是 0 |
| `cwd` | 4187 行以 `\\?\` 开头 |
| `rollout_path` | 3618 行指向的路径在磁盘上不存在，其中未归档的顶层会话 992 行 |
| `title`、`name`、`preview` | 非空的分别是 2545、1150、2588 行 |

桌面端侧栏用哪个条件挑会话（查到的，来自三张部分索引 `idx_threads_interactive_*` 的定义）：

```sql
WHERE archived = 0 AND preview <> '' AND attached_thread_parent_id IS NULL
  AND source IN ('cli', 'vscode', '{"custom":"atlas"}', '{"custom":"chatgpt"}')
```

按这个条件，本机此刻侧栏里有 94 条。`exec` 来源的会话不在这个名单里，也就是桌面端侧栏不显示它们，而 AgentWatcher 会列出来。

### 整理库 `thread_history_1.sqlite`

它是 app-server 把原始记录拆开存下来的副本，每个线程记着读到原始文件的哪个字节（`thread_history_projection_state` 表）。表结构有 10 条迁移，最新一条是今天 2026-12-14 01:16:40 装的「thread turn client id」。

| 表 | 一行是什么 | 关键列 |
| --- | --- | --- |
| `thread_turns` | 一轮对话 | `thread_id`、`turn_id`、`status`、`started_at`、`completed_at`、`error_json` |
| `thread_items` | 一条消息或一次工具调用 | `thread_id`、`turn_id`、`item_type`、`item_json`、`created_at_ms` |
| `thread_realtime_items` | 语音实时会话的条目，本机只有 2 行 | 同上 |
| `thread_history_projection_state` | 每个线程读到原始文件的哪里 | `thread_id`、`next_rollout_byte_offset` |

`thread_items` 上有按线程取的唯一索引，还有一张只含 `userMessage` 的部分索引，按线程取最后一条用户消息不用扫全表。全表扫一遍统计条目类型用时 9.1 秒。

`thread_turns.status` 的取值（查到的）：`completed` 11333，`interrupted` 298，`failed` 243，`inProgress` 156。

`item_type` 历史上出现过 17 种（查到的）：`reasoning`、`commandExecution`、`agentMessage`、`fileChange`、`imageView`、`subAgentActivity`、`mcpToolCall`、`userMessage`、`collabAgentToolCall`、`sleep`、`webSearch`、`contextCompaction`、`functionCallOutput`、`imageGeneration`、`plan`、`hookPrompt`、`dynamicToolCall`。

覆盖范围（查到的）：`history_mode = 'paginated'` 的会话在整理库里都有记录，55 条 `legacy` 的没有。索引库里有 59 条会话在磁盘上找不到任何原始文件，抽查其中 24 条在整理库里还有轮次记录。

### 桌面端会话目录 `~/.codex/sqlite/codex.db`

这个库是桌面端程序（Electron 主进程）写的，表结构由 `codex_schema_migrations` 记着，共 43 条迁移。其中 35 条是 2026-10-30 一次装入的，之后从 11 月 6 日到 12 月 14 日又装了 8 条，涉及程序版本从 26.1027.30824 到 26.1209.41427。最新一条是 2026-12-14 09:04 装的 `20261212005100_add_local_thread_catalog_originator`，也就是测量当天早上还给会话目录加了一列。

| 表 | 行数 | 是什么 |
| --- | --- | --- |
| `local_thread_catalog_hosts` | 6 | 会话来自哪些主机：`local` 1 个，`chatgpt` 4 个，`wsl` 1 个 |
| `local_thread_catalog` | 165 | 会话目录，一会话一行 |
| `local_thread_catalog_sync_state` 等 4 张 | 0 到 6 | 每个主机同步到哪了 |
| `active_chat_turns` | 2 | 桌面端窗口此刻看得见的、正在跑的轮 |
| `thread_timeline_ledger` | 2 | 时间线事件 |
| `inbox_items`、`automations`、`automation_runs`、`live_visualization_suggestions` | 0 | 收件箱、自动化、可视化建议 |
| `local_app_server_feature_enablement` | 1 | 功能开关 |

`local_thread_catalog` 有 20 列。`host_id` 加 `thread_id` 是主键，其余是 `display_title`、`source_created_at`、`source_updated_at`、`source_recency_at`、`cwd`、`source_kind`、`thread_source`、`originator`、`model_provider`、`git_branch`、`project_id`、`conversation_origin`、`trial_conversation_type`、`chatgpt_async_status`、`source_detail`、`observation_sequence`、`missing_candidate`、`pending_observed_title`。

165 行的构成（查到的）：

| 主机类型 | 行数 | 本机有没有正文 |
| --- | --- | --- |
| `local` | 89 | 有。89 条全在索引库里，都没有归档 |
| `chatgpt` | 76，分属 4 个账号，其中 23 条的 `conversation_origin` 是 `tpp` | 没有。索引库、整理库、原始文件里都查不到这 76 个编号 |
| `wsl` | 0 | 主机登记了，还没同步 |

`chatgpt` 这 76 行的 `cwd` 全是空，`chatgpt_async_status` 此刻全是空。

`chatgpt_async_status` 的取值（查到的，来自 `webview.asar` 里的一个枚举）：`STREAMING` 是 3，`REALTIME` 是 5，`REALTIME_BUSY` 是 6，`REALTIME_BACKGROUND` 是 7，允许的取值是 1 到 7。`UNREAD` 的数值在程序里是另一个模块的常量，我没有读到它的值；建表语句里「未读」索引用的条件是 `chatgpt_async_status = 4`，据此推断它是 4。1 和 2 的含义没有查到。

## AgentWatcher 现在读了什么、漏了什么

### 现有实现

| 做什么 | 在哪 | 做法 |
| --- | --- | --- |
| 列清单 | `src-tauri/src/lib.rs:6220` 的 `scan_codex_sessions` | 先问 app-server 的 `thread/list`，条数上限夹在 40 到 120 之间（`lib.rs:6388`）；再扫 `sessions/` 和 `archived_sessions/` 的文件，按线程编号合并 |
| 读归档 | `lib.rs:6332` 的 `scan_codex_file_sessions` | 全历史列表对 `.zst` 只读开头，逐个查时才整份解压 |
| 判状态 | `lib.rs:7263` 的 `codex_status_from_thread_with_turn_status` | app-server 这一路看线程状态和最后一轮的状态；文件这一路只看内容时间和文件修改时间够不够新，10 分钟内有内容算「跑着」 |
| 过滤子代理 | `lib.rs:6430` 的 `is_codex_subagent_metadata` | `thread_source` 是 `subagent`，或 `source` 是子代理 JSON 且带父线程编号的，不出卡片 |
| 屏蔽临时目录 | `lib.rs:13107` 的 `default_workspace_path_blacklist`，在 `lib.rs:1747` 生效 | 工作区在系统临时目录下的会话默认不列。目的是挡掉 AgentWatcher 自己在临时目录里起的草稿会话 |
| 候选文件上限 | `lib.rs:11797` 的 `candidate_scan_limit` | 文件按修改时间从新到旧排，只读前「会话上限乘 4」个。默认上限 80，也就是只看最近修改的 320 个文件 |
| 读索引库 | `lib.rs:18764` 的 `codex_state_thread_name` | 只读 `threads` 的 `name` 一列，给文件这一路补标题 |
| 监听变化 | `lib.rs:1204` 的 `session_watch_roots` | 监听 `sessions/`、`archived_sessions/`、`session_index.jsonl`、`state_5.sqlite` 及其预写日志 |
| 点击跳转 | `lib.rs:9454` 的 `open_codex_session` | 打开 `codex://threads/<编号>`，失败时打开工作区 |
| 发消息 | `lib.rs:19936` 的 `send_codex_message_blocking` | 跑 `codex exec resume` |

整理库 `thread_history_1.sqlite`、会话目录 `codex.db`、`.codex-global-state.sqlite`、`turn_metadata_1.sqlite` 在全仓源码里都没有被读过。

### 实测数字

命令行工具关掉了 app-server，所以量到的是「只扫文件」这一路。

| 量什么 | 结果 |
| --- | --- |
| 默认 7 天窗口 | 76 条，29 条跑着、47 条闲着，3.1 秒 |
| 全历史，不含归档 | 1034 条，10.4 秒 |
| 全历史，含归档 | 1616 条，24.5 秒 |
| 索引库里的顶层会话 | 1688 条 |
| 两者相差 | 72 条：49 条在磁盘上找不到任何原始文件，22 条的工作区在系统临时目录下，1 条是测量期间新建的 |
| 桌面端侧栏那 94 条里没列出的 | 5 条 |
| 索引库近 7 天有更新、未归档的顶层会话 | 77 条，`vscode` 来源 8 条，`exec` 来源 69 条；命令行默认窗口列出了其中 76 条 |

我这样逐条核对差的 72 条（查到的）：13:02:53 重跑一次全历史加归档，得 1618 条，再与索引库对照；对每个没列出的会话，解出它原始文件的首行，看编号对不对得上。

| 类别 | 条数 | 怎么认出来的 |
| --- | --- | --- |
| 磁盘上找不到任何原始文件 | 49 | `sessions/` 和 `archived_sessions/` 里都没有文件名带这个编号的文件。42 条已归档、来源 `vscode`，7 条未归档、来源是 `aw-probe`、`probe4`、`probe5` 这类测试探针 |
| 工作区在系统临时目录下 | 22 | 文件在 `sessions/` 下，编号对得上，未归档。索引库记的 `cwd` 都在 `%LOCALAPPDATA%\Temp` 下，比如建议生成的草稿目录、生图草稿目录、连通性测试目录。被默认的黑名单挡掉。按编号逐个查能查到 |
| 测量期间新建 | 1 | 扫描开始后才写入的文件 |

另外，把 3 个被挡的文件和 2 个正常列出的文件拷到一个临时家目录里单独跑命令行，结果一样：只有 2 个正常文件被列出。这证明 22 条是被逐个文件挡掉的，和别的文件无关。

据此推断的：

- 本机会话没有成规模的缺口。逐个核对后，没有「文件在、编号对、不在临时目录、却被漏掉」的会话。
- 49 条「索引里有、磁盘上没文件」的会话，现有扫描开不出卡片。它们的标题、时间、工作区还在索引库里。
- 候选文件上限是一个会变大的风险。`sessions/` 下 14 天内修改过的文件已有 617 个。一旦 7 天窗口内修改过的文件超过 320 个，较早活跃的会话会从默认列表里掉出去，界面不会提示。7 天窗口内现在有多少个文件，我没有单独数。
- 子代理会话 2511 条不列，与现有设计一致。

## 三档状态怎么判

### 查到的

| 数据源 | 能判出什么 | 本机的数 |
| --- | --- | --- |
| 整理库 `thread_turns.status` | 最后一轮是 `inProgress`、`completed`、`interrupted` 还是 `failed` | 最后一轮停在 `inProgress` 的会话有 84 条，其中 74 条是 24 小时以前开始的 |
| 会话目录 `active_chat_turns` | 桌面端窗口此刻看得见的正在跑的轮 | 2 条，这两条会话在整理库里的最后一轮都是 `inProgress`，开始于测量前 30 多分钟 |
| 会话目录 `chatgpt_async_status` | 云端对话是不是在输出 | 枚举值见上，本机此刻全是空 |
| 原始记录与整理库 | 没有任何一种记录表示「正在等用户审批或输入」 | 整理库 17 种条目类型里没有这一种 |

### 据此推断的

- 「等回复」只靠本机数据判不出来。AgentWatcher 界面这一路看的是 app-server 返回的线程状态标记（`waitingOnApproval`、`waitingOnUserInput`）。这个标记只存在于正在运行的 app-server 内存里，不落盘。改成读数据库以后，「等回复」仍然得问 app-server。
- 「跑着」不能只看最后一轮是不是 `inProgress`。84 条里有 74 条是一天多以前留下的。要加上「最近有没有新内容」这个条件，索引库的 `updated_at_ms` 或整理库里最新条目的 `created_at_ms` 都能用。
- 用「开始时间够不够新」来判也不行。桌面端正在跑的那 2 条是半个多小时前开始的。要看的是最近一次写入的时间。

## 跳转和发消息

### 查到的

- 本机会话：AgentWatcher 现在打开的 `codex://threads/<编号>` 是桌面端认的深链。`app.asar` 里这个格式还接受 `hostId`、`prompt`、`view=review` 等参数。发消息走 `codex exec resume`，对索引库里的会话同样适用。
- ChatGPT 云端对话：桌面端主程序把 `https://chatgpt.com/c/<编号>` 解析成 `chatGptConversation` 这一类目标，然后在窗口里打开它。Dot 的对话是 `https://chatgpt.com/dots/<编号>`。
- 包清单登记了两样：`codex` 协议，和主机为 `chatgpt.com` 的应用链接处理（`windows.appUriHandler`）。本机注册表里只有 `codex` 一个键，没有 `chatgpt`。
- 云端对话的正文不在本机，也没有本机可用的发送通道。

### 没试的

从 AgentWatcher 打开 `https://chatgpt.com/c/<编号>`，系统是交给桌面端还是在浏览器里打开，我没有试。试的办法是在这台机器上执行一次，会在用户桌面上弹出窗口，所以留给设计阶段由用户决定何时测。

## AgentWatcher 里要动的位置

以 WorkBuddy 和 Antigravity 这两个后来加的数据源为参照，在 `src-tauri/src`、`src-tauri/tests`、`ui/index.html` 里搜它们的名字，各有 280 处上下。

| 位置 | 要动什么 |
| --- | --- |
| `lib.rs:804` `ScanOptions`、`lib.rs:823` `ResolvedScanOptions`、`lib.rs:13047` `resolve_scan_options` | 加一个开关 |
| `lib.rs:1204` `session_watch_roots` | 加要监听的文件 |
| `lib.rs:1437` `scan_sessions_blocking`、`lib.rs:1492` `lookup_session_full_history` | 接上扫描和逐个查 |
| `lib.rs:3323` `session_usage_detail`、`lib.rs:3864` `update_performance_scan_snapshot` | 用量详情和计数 |
| `lib.rs:4263` `open_session`、`lib.rs:4336` `prepare_handoff_source_context_blocking`、`lib.rs:4566` `collect_session_package_entries` | 跳转、接续导出、打包 |
| `lib.rs:1557` `open_readonly_sqlite`、`lib.rs:1577` `sqlite_table_has_column`、`lib.rs:7466` `sqlite_session_scan_limit` | 现成的只读打开、列探测、行数上限，可以直接用 |
| `src-tauri/src/bin/agentwatcher-cli/commands.rs:27`、`:306`，`cli.rs:203`，`skill.rs:50` | 命令行的开关、已知数据源名单、帮助文本 |
| `ui/index.html:5836`、`:6599`、`:6900`、`:7026`、`:7213`、`:11670`、`:11707`、`:12073`、`:12097`、`:12919`、`:13185`、`:13905`、`:15931`、`:19120` | 设置复选框、中英文案、扫描参数、性能条、数据源标签、筛选项 |
| `src-tauri/tests/cli_contract.rs:272`、`cli_taxonomy.rs` | 契约断言 |
| `lib.rs` 文件末尾 18 处手写 `ScanOptions { … }` 的测试 | 补新字段 |

只改 Codex 现有扫描的话，要动的是 `lib.rs:6220`、`:6332`、`:6388`、`:6430`、`:7263`、`:18764` 这六处，以及对应的测试。

## 还不清楚、没试、对不上的

1. 「dot」指哪一种：已确认，指 Dot 功能，见 `research/Dot 聊天记录在本机能读到什么-research.md`。
2. `chatgpt_async_status` 的 1 和 2 是什么意思，`UNREAD` 是不是 4。后者是从建表语句推断的。
3. `https://chatgpt.com/c/<编号>` 在这台机器上由谁打开，没试。
4. 界面这一路（问 app-server 的 `thread/list`）实际返回多少条，没有量。量到的只有命令行这一路。
5. 实测用的命令行工具是 11 月 30 日构建的，和 `dev` 当前提交的扫描代码是否一致，没有重新构建核对。
6. 索引库里有 59 条会话在磁盘上找不到原始文件，其中顶层会话 49 条、子代理会话 10 条。抽查 59 条，24 条在整理库里还有轮次记录，正文能不能读出来没有逐条验证。
7. `session_index.jsonl` 和 `threads.name` 是什么关系，没查。
8. Dot 的对话存在哪：清单在会话目录里（2026-12-14 更正），正文不在本机。程序里 Dot 的会话清单来自云端接口 `/tbo/{编号}/threads`。
9. 会话目录按账号分行，`host_id` 里带着账号和用户标识。AgentWatcher 列会话时不该把它们带到界面上，这一点要写进设计。
10. `active_chat_turns` 只记桌面端窗口看得见的轮。测量时它是 2 条，而整理库里 10 分钟内新开始的进行中轮有 6 条，两边不是一回事。

## 接入做法对照

| 做法 | 怎么做 | 代价 | 结论 |
| --- | --- | --- | --- |
| 什么都不做 | 保持现状 | 76 条云端对话永远看不到；全历史加归档每次 24.5 秒；49 条丢了文件的会话开不出来 | 不选 |
| 一、Codex 的清单改成查索引库，状态和预览查整理库 | 清单读 `threads`；「跑着」看最后一轮状态加最近写入时间；最后一条用户消息和模型回复读 `thread_items`；「等回复」照旧问 app-server；文件扫描留作兜底 | 表结构在变，要按实际有哪些列拼查询；`cwd` 要去掉 `\\?\` 前缀；`rollout_path` 不可信，要按编号找文件；55 条 `legacy` 会话只能走文件 | 推荐 |
| 二、新增一个数据源读会话目录，列出 ChatGPT 云端对话 | 读 `local_thread_catalog` 里主机类型是 `chatgpt` 的行；标题、时间、所属项目给卡片；状态看 `chatgpt_async_status`；点击打开 `https://chatgpt.com/c/<编号>` | 改动面等于加一个 Antigravity；没有预览、用量、接续导出和打包；账号标识不能外露；表结构一个半月里又装了 8 条迁移，要按实际有哪些列拼查询 | 用户要监控云端对话时做 |
| 三、调大 app-server `thread/list` 的上限 | 把 `lib.rs:6388` 的 120 放宽 | 云端对话能不能从这条路带出来没有查到；每个线程还要再问一轮；仍要扫文件 | 不选 |
| 四、读桌面端的界面缓存 | 解析 IndexedDB | 17 个文件里没有会话数据 | 不选 |

两种读法下的建议：

- 「dot」指点目录：先做做法一。它解决的是本机会话的完整性和速度，改动集中在六处现有代码。
- 「dot」指 Dot 功能（用户已确认）：做做法二。Dot 的对话在会话目录里有一条，做法二做了它就会出现。近 7 天更新过的云端对话只有这一条，按默认的时间窗口列出来不会多出别的。正文和附件拿不到，拿到它们的几条路见 `research/Dot 聊天记录在本机能读到什么-research.md`。

做法一和做法二可以分开做，互相不依赖。

## 怎么复算

命令行这一路，在仓库根目录执行：

```powershell
src-tauri\target\release\agentwatcher-cli.exe session list --provider codex
src-tauri\target\release\agentwatcher-cli.exe session list --provider codex --active-days 0 --no-cache --limit 20000
src-tauri\target\release\agentwatcher-cli.exe session list --provider codex --active-days 0 --no-cache --limit 20000 --include-archived
```

数据库一律用 `file:<路径>?mode=ro` 只读打开。关键查询：

```sql
-- 索引库：顶层会话总数
select count(*) from threads
where source not like '{%' and coalesce(thread_source, '') <> 'subagent';

-- 索引库：近 7 天未归档的顶层会话
select count(*) from threads
where archived = 0 and updated_at_ms > <现在毫秒数 - 604800000>
  and source in ('exec', 'vscode', 'cli');

-- 会话目录：按主机类型数行
select h.host_kind, count(*) from local_thread_catalog c
join local_thread_catalog_hosts h on h.host_id = c.host_id group by 1;

-- 整理库：每轮状态的取值
select status, count(*) from thread_turns group by 1;
```

本次用到的脚本在主检出的 `.tmp\chatgpt-desktop-research\` 下（`final_numbers.py`、`diff_cli_vs_index.py`、`catalog_dump.py`、`asar_grep.py`），这个目录不进版本库，清掉后按上面的查询重写即可。

## 下一步交给设计

设计要定三件事：

1. 「dot」是哪一种读法。
2. 做法一的边界：哪些状态和预览改读数据库，哪些情况退回扫文件。
3. 云端对话要不要做成独立的数据源，做的话叫什么名字、卡片上显示什么、点击怎么打开。
