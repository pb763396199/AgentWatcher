---
schema_version: "1"
protocol: "1.3.0"
artifact: "plan"
artifact_id: "ar_2KNDTMYYQTDTJRBRAEZSAJ9CW2"
work_item_id: "wi_31ZXZFVB7QS7D1CY8JNAT79SG2"
created_at: "2026-12-14T11:27:03Z"
producer: "aes-plan"
supersedes: null
dependencies:
  work_item_contract_digest: "sha256:ec1c45afad413e927abc57d552026c407c9a19ed86b388f2582e1d58a0adfadc"
  artifacts:
    - artifact_id: "ar_25XBY3FZ6752TRBB5GM60KEDKG"
      digest: "sha256:ffe2b269842db9cc2d2a13e6e963750a0f135507866848b4ae2bd66b04c7f508"
      locator: "design.md"
result: "ready"
---
# 计划：把 ChatGPT 云端对话接进 AgentWatcher

目标一句话：用户在 AgentWatcher 里能看到 ChatGPT 桌面端的云端对话清单，点开一条能读到完整记录，读之前没登录会被主动提醒。

依据是已认可的设计，记录编号 `ar_25XBY3FZ6752TRBB5GM60KEDKG`，文件是同目录的 `design.md`。第 2 步的解析规则另据调查记录 `ar_2VXBT5Y5ZZA889G3FKPAA3GSE8`（《云端对话消息树的形状》，`research/云端对话消息树的形状-research.md`），那份记录量过真实对话里每类消息的字段。

实现写在任务工作区 `F:\AiProject\AgentWatcher\.aes-workflow\worktrees\AgentWatcher-纳入-ChatGPT-桌面端会话历史`，分支 `feature/AgentWatcher-纳入-ChatGPT-桌面端会话历史`。下文的行号都是改动前的行号。

## 开工前定下的事

设计留了十处实现上的选择，这里定死。

| 事情 | 定成什么 | 为什么 |
| --- | --- | --- |
| 登录档和 Chrome 的路径怎么传给后端 | 不进 `ScanOptions`。列清单只读本机数据库，用不到登录档。涉及浏览器的命令各自带两个可选参数 `profileDir`、`chromePath`，界面把设置里的值传进去。命令行读环境变量 `AGENTWATCHER_CHATGPT_PROFILE`、`AGENTWATCHER_CHATGPT_CHROME`。两处都没给时按设计里的顺序找：`%USERPROFILE%\.oracle\browser-profile` 存在就用它，都没有就在 `%APPDATA%\com.agentwatcher.desktop\chatgpt-profile` 新建 | 设计的代码位置表里写的是「给 `ScanOptions` 加开关和登录档路径」。只加开关，少动二十多处测试里的结构体字面量 |
| 代码放哪 | 三个新文件，都在 `src-tauri/src/` 下，不带 `gui` 特性：`chatgpt_transcript.rs` 解析消息树和生成 Markdown，`chatgpt_catalog.rs` 读会话目录，`chatgpt_browser.rs` 管 Chrome 和调试协议。`lib.rs` 里只加接线 | 设计要求命令行也能用，命令行不依赖界面 |
| 读调试协议的大消息 | 发送函数原样用 `lib.rs:10366` 的 `websocket_send_text`。握手加一个路径参数。读取另写一个会拼续帧的函数，放在 `chatgpt_browser.rs`，`lib.rs:10401` 现有的读取函数一行不动 | 现有的读取函数遇到续帧会丢掉（第 10451 行的兜底分支）。对话接口一次返回 1.46 MB，Chrome 会不会分帧送没有量过。不动它，Codex 那边不受影响 |
| 「登录档被占」怎么判 | `lockfile` 不在，算没被占。`lockfile` 在，就查有没有进程带着 `--user-data-dir=<登录档>` 这个启动参数：有，算被占；没有，算 Chrome 异常退出留下的空锁文件，照常启动。查询本身失败，按被占处理 | 设计只看 `lockfile` 在不在。多查一步进程，Chrome 异常退出后不会一直提醒 |
| 卡片状态怎么译 | `chatgpt_async_status` 是 3、5、6、7 算「跑着」，4 算「等回复」，其余（含空值）算「闲着」。不加时间窗 | 取值来自调查记录《桌面端会话历史落点与接入做法》。4 是未读，那一条是推断。状态列是桌面端收到事件就写的，加时间窗会把跑了一半的长任务误判成闲着 |
| 导出 Markdown 里的时间 | 写 UTC，格式 `YYYY-MM-DD HH:MM:SS UTC`。完整记录窗口里显示本地时间 | 仓库依赖里没有时间库，不为此加依赖。窗口里用浏览器自带的本地时间 |
| 右键菜单 | ChatGPT 卡片上隐藏「打包会话」和「会话分析」两项 | 后端对 chatgpt 打包明确报不支持，会话分析没有本地正文可用 |
| 完整记录窗口的按钮怎么调后端 | 窗口权限只有事件。按钮点了发事件 `agentwatcher-record-action` 给主窗口，主窗口调后端命令，再把结果用事件 `agentwatcher-record-data` 送回去 | 设计定的权限划分 |
| 「导出 Markdown」要不要重新读 | 不重新读。主窗口把已经拿到的 Markdown 交给命令 `save_chatgpt_record_markdown` 落盘。命令行 `handoff export chatgpt:<编号>` 走读取那条路 | 重新读要再启动一次 Chrome，还要 5 秒 |
| 命令行的裸编号兜底 | 不加 chatgpt。ChatGPT 对话在命令行里要写成 `chatgpt:<编号>` | 2026-11-24 用户拍板的兜底名单不含它，验收条件也没要求 |

## 步骤

| 步 | 做什么 | 改哪些文件 | 怎么验证 |
| --- | --- | --- | --- |
| S1 | 工作区装依赖、生成前端产物，跑现有测试记基线 | 不改代码 | 三条测试命令都以 `test result: ok` 结束 |
| S2 | 解析消息树、生成 Markdown。先写测试 | `src-tauri/src/chatgpt_transcript.rs`（新）、`src-tauri/src/lib.rs` 第 30 行后加一行 | `cargo test --manifest-path src-tauri/Cargo.toml --lib chatgpt_transcript`，8 个通过 |
| S3 | 读会话目录列清单，接上扫描开关。先写测试 | `src-tauri/src/chatgpt_catalog.rs`（新）、`lib.rs`、`src-tauri/src/bin/agentwatcher-cli/commands.rs` | `cargo test --manifest-path src-tauri/Cargo.toml --lib chatgpt_catalog`，7 个通过 |
| S4 | Chrome 和调试协议：登录状态、读对话、登录窗口、结束进程。先用本机假服务器写测试 | `src-tauri/src/chatgpt_browser.rs`（新）、`lib.rs` 的 `websocket_handshake` | `cargo test --manifest-path src-tauri/Cargo.toml --lib chatgpt_browser`，11 个通过 |
| S5 | 导出：接续来源和 Markdown 落盘。先写测试 | `lib.rs`、`chatgpt_browser.rs` | `cargo test --manifest-path src-tauri/Cargo.toml --lib chatgpt_export`，3 个通过 |
| S6 | 命令行：已知数据源、`--content`、用法文档。先改契约测试 | `commands.rs`、`src-tauri/src/bin/agentwatcher-cli/cli.rs`、`skill/SKILL.md`、`src-tauri/tests/cli_taxonomy.rs`、`src-tauri/tests/cli_contract.rs` | 契约测试通过；用真实命令行读一次 Dot 对话，`messageCount` 是 122 |
| S7 | 界面第一批：后端命令、权限文件、设置项、卡片徽标、筛选、计数、菜单项、全部文案 | `lib.rs`、`ui/index.html`、`src-tauri/capabilities/chatgpt-record.json`（新） | `npm run test:tauri:smoke` 通过，没有页面报错 |
| S8 | 界面第二批：横幅和登录动作。先写流程测试 | `ui/index.html`、`tools/tauri-realtest/cli.mjs` | `npm run test:tauri:flow -- chatgpt-session`，横幅三种状态都走到 |
| S9 | 界面第三批：完整记录窗口、悬浮预览。先扩流程测试 | `ui/index.html`、`tools/tauri-realtest/cli.mjs` | `npm run test:tauri:flow -- chatgpt-session`，记录窗口断言通过 |
| S10 | 文档同步 | `AGENTS.md`、`README.md`、`TODO.md`、`CHANGELOG.md` | 契约测试和 `git diff --check` |
| S11 | 全量回归，写实现回执 | `workflow/AgentWatcher-纳入-ChatGPT-桌面端会话历史/implementation.md`（新） | 测试总数比基线多 29 个，界面冒烟通过 |

步骤之间的依赖：

```mermaid
flowchart TD
    S1[第 1 步 基线] --> S2[第 2 步 解析消息树]
    S1 --> S3[第 3 步 读会话目录]
    S1 --> S4[第 4 步 Chrome 和调试协议]
    S2 --> S5[第 5 步 导出]
    S4 --> S5
    S2 --> S6[第 6 步 命令行]
    S3 --> S6
    S4 --> S6
    S5 --> S7[第 7 步 界面第一批]
    S3 --> S7
    S4 --> S7
    S7 --> S8[第 8 步 横幅和登录动作]
    S8 --> S9[第 9 步 完整记录窗口]
    S5 --> S9
    S9 --> S10[第 10 步 文档]
    S6 --> S10
    S10 --> S11[第 11 步 全量回归]
```

第 2、3、4 步之间没有依赖，但都要往 `lib.rs` 第 30 行后面加一行 `pub mod`，第 3、4 步还各改 `lib.rs` 的别处。所以由一个执行者按 2、3、4 的顺序做，不并行。

提交由用户决定，本计划不替用户提交。没提交时某一步要退回去，办法是：新文件直接删，`lib.rs`、`ui/index.html`、`commands.rs` 这三个共用文件按每步列出的函数名和字段名删回去。提交之后每步一个提交，可以单独撤销。

验收条件 AC-008 和 AC-009 的核对方式是人工。实现和自动化测试做完后，由用户本人在界面上走一遍，实现回执里只写自动化跑过的结果。

### 第 1 步：基线

在任务工作区根目录执行，命令用 PowerShell 跑：

```powershell
git status --short --untracked-files=all
npm install
npm run build:ui
cargo test --manifest-path src-tauri/Cargo.toml
cargo test --manifest-path src-tauri/Cargo.toml --test cli_taxonomy --test cli_contract
cargo check --manifest-path src-tauri/Cargo.toml --no-default-features --bin agentwatcher-cli
```

工作区里现在没有 `node_modules`、`ui-dist`、`src-tauri/target`，带界面特性的测试要嵌入 `ui-dist`，所以先装依赖、先生成前端产物。第一次编译从零编，耗时长。

预期：`git status` 只列出 `workflow/` 下的记录文件；`npm run build:ui` 生成 `ui-dist/` 目录；两条 `cargo test` 以 `test result: ok` 结束，`cargo check` 以 `Finished` 结束。

完成后记下 `lib` 那一行的测试个数，第 11 步要和它比。`node_modules/`、`ui-dist/`、`src-tauri/target/`、`src-tauri/gen/` 都在忽略清单里，不会进提交。

### 第 2 步：解析消息树、生成 Markdown

新文件 `src-tauri/src/chatgpt_transcript.rs`。`lib.rs` 第 30 行 `pub mod workflow;` 前面加一行 `pub mod chatgpt_transcript;`。

**先写测试。** 测试放在这个文件末尾的 `mod tests`，样本全部是照真实结构手写的短数据，不放用户的对话正文。

| 测试名 | 样本 | 断言 |
| --- | --- | --- |
| `parse_keeps_only_current_branch` | `mapping` 里 7 个节点从根连成一条链，`current_node` 指向链尾；另有一个节点挂在链外 | 显示块 7 个，顺序是用户、思考、代码、报告、回复、用户、被拦；`message_count` 是 7，`report_count` 是 1，`left_out_count` 是 1 |
| `parse_turns_widget_state_into_report` | 工具消息的 `metadata.chatgpt_sdk.widget_state` 是 JSON 字符串，含 2 步计划（每步有 `text`）、2 段正文、1 组里 3 条来源 | 块类型是 `report`，正文是两段用空行拼接，`source_count` 是 3，`plan_steps` 是两步的 `text` |
| `parse_marks_blocked_reply` | 顶层 `moderation_results` 里一条 `blocked: true`，`message_id` 指向一条 `parts` 只有一个空字符串的模型回复 | 块类型是 `blocked` |
| `parse_folds_plain_tool_results_and_recaps` | 一条没有 `widget_state` 的工具消息；一条 `content_type` 是 `reasoning_recap`、`content.content` 是字符串的模型消息；一条 `content_type` 是 `thoughts`、`thoughts[0].summary` 有字的模型消息 | 工具消息是 `other`；两条模型消息都是 `thought`，`summary` 分别等于那个字符串和那条 `summary` |
| `parse_rejects_tree_without_mapping` | 没有 `mapping` 字段 | 返回错误 `UnexpectedShape` |
| `markdown_lists_every_block_in_order` | 第一个测试的样本 | Markdown 里二级标题依次是 `## 1 用户` 到 `## 7 回复`，被拦那条后面跟着占位句「这条被 ChatGPT 的安全审核拦截，正文读不到。」 |
| `summary_takes_last_message_and_report_head` | 第一个测试的样本 | `last_message` 取倒数第一个 `assistant_final` 块的末尾 800 字以内，`last_report_head` 取报告的开头 400 字以内 |
| `format_utc_renders_epoch_seconds` | 秒数 `1792988163` | 字符串 `2026-10-26 04:16:03 UTC` |

**再实现。** 对外提供四样东西：

- 显示块枚举 `TranscriptBlock`，序列化时字段名 `kind`，取值 `user`、`assistant_final`、`blocked`、`report`、`thought`、`code_call`、`other`。每块带毫秒时间 `at_ms`，可能为空。`report` 另带 `title`、`plan_steps`、`text`、`source_count`、`sources`（每条来源带 `title`、`url`）。`code_call` 另带 `language`、`code`。
- `Transcript { title, model, blocks, message_count, report_count, left_out_count }`。
- `parse_conversation(&serde_json::Value) -> Result<Transcript, TranscriptError>`。
- `transcript_markdown(&Transcript) -> String`、`transcript_summary(&Transcript) -> TranscriptSummary`、`format_utc(f64) -> String`。

解析规则：

1. 从 `current_node` 沿每个节点的 `parent` 走到根，翻转得到当前分支，从早到晚。`mapping` 里其余带 `message` 的节点计入 `left_out_count`，不显示。
2. 当前分支上每个带 `message` 的节点生成一个显示块，按角色和 `message.content.content_type` 定类型：

| 节点 | 显示块 | 取什么 |
| --- | --- | --- |
| 角色是 `user` | `user` | `content.parts` 里的字符串拼接 |
| 角色是 `assistant`，类型 `text` | `assistant_final`；它的 `message.id` 出现在 `moderation_results` 里且 `blocked` 为真时改用 `blocked` | `content.parts` 里的字符串拼接 |
| 角色是 `assistant`，类型 `thoughts` | `thought` | `content.thoughts[]` 每一项的 `summary`，空的那项取 `content`，各项换行拼接 |
| 角色是 `assistant`，类型 `reasoning_recap` | `thought` | `content.content`。是字符串就用它，是数组就把里面的字符串换行拼接 |
| 角色是 `assistant`，类型 `code` | `code_call` | `language` 取 `content.language`，转小写并去掉末尾的版本数字（`python3` 变 `python`），没有就写 `python`；`code` 是 `content.text` |
| 角色是 `tool`，`metadata.chatgpt_sdk.widget_state` 能解析成 JSON 且有 `report_message` | `report` | 正文取 `report_message.content.parts` 的字符串；计划每步取 `plan.steps[]` 的 `text`；来源取 `report_message.metadata.search_result_groups[].entries[]` 的 `title`、`url`；标题取 `plan.title`，没有就写「报告」 |
| 其余节点，含 `widget_state` 解析不了的 | `other` | 不取正文 |

3. `message_count` 是当前分支上显示块的个数，`report_count` 是 `report` 块的个数。`title` 取顶层 `title`，`model` 取顶层 `default_model_slug`。

Markdown 的写法：第一行 `# <标题>`，第二行引用块写对话编号和「共 N 条消息、M 份报告。时间一律 UTC」。每个显示块一个二级标题，编号从 1 起，格式 `## <编号> <名称> · <UTC 时间>`，没有时间就省掉点和时间。名称对照：用户、回复、回复（被拦的也写「回复」，下面跟占位句）、思考过程、运行了一段 Python、`<报告标题>（报告）`、其他内容。报告块的正文依次是「研究计划：」加编号列表、报告正文、「来源 N 条：」加编号列表（每条是标题加网址）。

验证命令和预期：`cargo test --manifest-path src-tauri/Cargo.toml --lib chatgpt_transcript` 输出 `test result: ok. 8 passed`。

退路：删掉 `chatgpt_transcript.rs` 和 `lib.rs` 里那一行 `pub mod`。

### 第 3 步：读会话目录列清单

新文件 `src-tauri/src/chatgpt_catalog.rs`，`lib.rs` 再加一行 `pub mod chatgpt_catalog;`。

**先写测试。** 放在 `chatgpt_catalog.rs` 末尾，数据库用 `rusqlite` 在 `std::env::temp_dir()` 下新建的子目录里现建，测试结束删目录。

| 测试名 | 断言 |
| --- | --- |
| `scan_lists_only_chatgpt_rows_in_window` | 表结构和本机一致。插入 5 行：云端对话 3 行在 7 天内（状态列分别是 3、4、空），云端对话 1 行在 30 天前，本机对话 1 行在 7 天内。7 天窗口下返回 3 条，状态依次是 `running`、`waiting`、`idle`，编号形如 `chatgpt:<thread_id>`，不含 `host_id` 的值；按更新时间从新到旧；`message_count` 是 0，`usage` 是空；3 条的 `workspace_key` 相同，`workspace_label` 是 `ChatGPT` |
| `scan_without_source_kind_column_joins_hosts_table` | 目录表没有 `source_kind` 列时的返回和上一个测试一样 |
| `scan_with_missing_table_returns_empty` | 库里没有这两张表，返回空数组，不崩 |
| `lookup_finds_row_outside_active_window` | 30 天前那一行按 `thread_id` 查得到 |
| `async_status_maps_to_three_states` | 3、5、6、7 是 `running`，4 是 `waiting`，1、2、空、99 是 `idle` |
| `resolved_options_enable_chatgpt_by_default` | `resolve_scan_options(None)` 的 `include_chatgpt` 是真；传 `include_chatgpt: Some(false)` 时是假 |
| `scan_applies_session_limit` | 和第一个测试同一批数据，`max_sessions` 给 2 | 只返回最新的 2 条 |

**再实现。** `chatgpt_catalog.rs` 对外提供：

- `chatgpt_catalog_db_path() -> Option<PathBuf>`：`user_home()` 下的 `.codex\sqlite\codex.db`，文件存在才返回。
- `scan_chatgpt_catalog(db_path, scan_time_ms, &ResolvedScanOptions) -> Vec<AgentSession>`。
- `lookup_chatgpt_session_by_thread(db_path, scan_time_ms, thread_id) -> Option<AgentSession>`：不看活跃窗口。

查询按实际有的列拼，沿用 `lib.rs:1577` 的 `sqlite_table_has_column`。必需列是 `thread_id`、`display_title`、`source_updated_at`，缺任何一列就返回空。筛选条件：有 `source_kind` 列时用 `source_kind = 'chatgpt'`；没有时，`local_thread_catalog_hosts` 表存在且有 `host_kind` 列就用关联查询 `h.host_kind = 'chatgpt'`；都没有返回空。状态列 `chatgpt_async_status` 不在时取空。只读打开用 `lib.rs:1557` 的 `open_readonly_sqlite`。

一行变成一条会话，字段这样填：

| 字段 | 值 |
| --- | --- |
| `id` | `chatgpt:` 加 `thread_id` |
| `provider`、`provider_label` | `chatgpt`、`CG` |
| `title` | `display_title`，空时取 `thread_id` 前 8 位 |
| `status` | `chatgpt_async_status` 按上一步的表换算 |
| `updated_ms` | `source_updated_at` 乘 1000 取整，负数按 0 |
| `time_label` | `time_label(updated_ms, scan_time_ms)` |
| 工作区五个字段 | `build_workspace_identity("chatgpt", &id, "ChatGPT", None, None, None)` 的结果，然后把 `workspace_key` 改写成固定值 `chatgpt-cloud`，让所有云端对话归在同一个分组 |
| `session_path`、`session_resource`、`branch`、最后输入、最后回复 | 空 |
| `message_count` | 0 |
| `todo_ids`、`plugin_workflow`、`usage` | 空 |

扫描时用 `is_active_session` 过滤活跃窗口，按更新时间倒序，取前 `max_sessions` 条。

**接进 `lib.rs` 和命令行：**

- `lib.rs:806` `ScanOptions` 加字段 `pub include_chatgpt: Option<bool>`；`lib.rs:823` `ResolvedScanOptions` 加 `include_chatgpt: bool`。
- `resolve_scan_options`（13048 起的字面量加 `include_chatgpt: None`，13075 起的加 `include_chatgpt: options.include_chatgpt.unwrap_or(true)`）。
- `full_history_scan_options`（1514）、`lookup_session_via_wide_scan`（1543 到 1549 加一行 `options.include_chatgpt = Some(provider == "chatgpt");`）。
- 测试里的 21 处 `ScanOptions { … }` 字面量各加一行 `include_chatgpt: None`，行号是 21075、21096、21244、21266、21289、21328、21921、22009、22232、22506、22592、22681、22738、22774、22883、22948、22997、23735、25019、26749、27088。27088 那一处写 `Some(false)`，那是在测别的数据源的扫描。
- `scan_sessions_blocking` 在 1469 后面加 `if options.include_chatgpt { sessions.extend(scan_chatgpt_sessions(scan_time_ms, &options)); }`，新函数 `scan_chatgpt_sessions` 取到数据库路径就调 `scan_chatgpt_catalog`，取不到返回空。
- `lookup_session_full_history`（1495 的数组加 `"chatgpt"`，1501 的匹配加一支调 `lookup_chatgpt_session_by_thread`）。
- `PerformanceProviderCounts`（841）加 `chatgpt: usize`；`update_performance_scan_snapshot`（3867）加 `"chatgpt" => provider_counts.chatgpt += 1,`。
- `session_watch_roots` 的数组（1250）加两项 `codex_home.join("sqlite").join("codex.db")` 和同路径的 `codex.db-wal`。
- `commands.rs:34` 的字面量加 `include_chatgpt: None`，62 行后加 `options.include_chatgpt = picks("chatgpt");`，246 行的字面量加 `include_chatgpt: Some(provider == "chatgpt")`。

验证命令和预期：`cargo test --manifest-path src-tauri/Cargo.toml --lib chatgpt` 输出 `chatgpt_catalog` 7 个、`chatgpt_transcript` 8 个全过，其余测试不因这一步变红。

退路：删掉 `chatgpt_catalog.rs` 和那一行 `pub mod`；`lib.rs` 和 `commands.rs` 里按上面列的函数名删掉带 `chatgpt` 的行。

### 第 4 步：Chrome 和调试协议

新文件 `src-tauri/src/chatgpt_browser.rs`，`lib.rs` 再加一行 `pub mod chatgpt_browser;`。`lib.rs:10329` 的 `websocket_handshake(stream, port)` 拆成两个：新的 `websocket_handshake_at(stream, port, path)` 把请求行里的 `GET /` 换成 `GET <path>`，原来的 `websocket_handshake` 只剩一句、用 `/` 调它。Codex 的调用处不用改。

**先写测试。** 假服务器用 `std::net::TcpListener` 在线程里现起，全部在本机回环地址上跑，不启动真的 Chrome。

| 测试名 | 假服务器做什么 | 断言 |
| --- | --- | --- |
| `devtools_http_reads_content_length_body` | 回一行 200 状态、`Content-Length: 5`、正文 `hello` | 得到 `hello` |
| `devtools_http_reads_chunked_body` | 回分块传输的 `hello` | 得到 `hello`；回 404 时得到错误 |
| `devtools_http_sends_method_and_path` | 把收到的请求行原样回出来 | 收到的第一行是 `PUT /json/new?about:blank HTTP/1.1` |
| `websocket_handshake_at_sends_path` | 读到空行后回 101 | 服务器读到的请求行是 `GET /devtools/page/abc HTTP/1.1` |
| `websocket_read_message_joins_fragmented_text` | 连发三帧：文本帧未完 `hello`、续帧未完 ` wo`、续帧完了 `rld` | 读到 `hello world` |
| `websocket_read_message_answers_ping` | 先发一帧 ping，再发文本帧 | 服务器先收到一帧 pong，客户端读到文本 |
| `command_line_uses_profile_matches_only_same_dir` | 不起服务器，直接喂启动命令行字符串 | 大小写和斜杠方向不同、带引号的同一目录算匹配；别的目录、没带这个参数的算不匹配 |
| `resolve_paths_prefers_arguments_then_oracle_then_own` | 在临时目录里造 oracle 目录 | 两个参数都给时用参数；都不给且 oracle 目录在时用 oracle；都不给且 oracle 目录不在时用应用数据目录下的 `chatgpt-profile`，并建出目录 |
| `conversation_id_is_validated` | 不起服务器 | 36 位的 Dot 对话编号算合法；带引号、分号、斜杠、空白的算不合法 |
| `login_state_from_session_probe` | 不起服务器，喂探测结果 | 没有访问令牌是 `NotLoggedIn`；状态码 0 是 `Network`；有令牌是已登录 |
| `read_error_from_http_status` | 不起服务器，喂状态码 | 401 和 403 是 `Expired`，404 是 `OtherAccount`，其余非 200 是 `ApiChanged` |

**再实现。** `chatgpt_browser.rs` 对外提供：

- `ChatgptBrowserPaths { profile_dir, chrome_path }` 和 `resolve_chatgpt_paths(profile_dir: Option<&str>, chrome_path: Option<&str>) -> Result<ChatgptBrowserPaths, ChatgptAccessError>`。登录档：参数非空就用参数（目录不在就建）；否则 `%USERPROFILE%\.oracle\browser-profile` 在就用它；否则 `app_data_root()` 下的 `chatgpt-profile`（建出来）。Chrome：参数非空就用参数；否则依次找 `%PROGRAMFILES%\Google\Chrome\Application\chrome.exe`、`%PROGRAMFILES(X86)%` 下的同路径、`%LOCALAPPDATA%\Google\Chrome\Application\chrome.exe`，都没有返回 `ChromeMissing`。
- `ChatgptAccessError`，取值 `ChromeMissing`、`ProfileBusy`、`NotLoggedIn`、`Expired`、`OtherAccount`、`ApiChanged`、`Network`。
- `chatgpt_profile_lock_state(profile_dir) -> Result<bool, String>`：`lockfile` 在不在。
- `check_chatgpt_login(&paths) -> Result<(), ChatgptAccessError>`。
- `read_chatgpt_conversation(&paths, conversation_id) -> Result<String, ChatgptAccessError>`，返回接口给的原始 JSON 文本。
- `open_chatgpt_url(&paths, url) -> Result<(), String>`、`open_chatgpt_login_window(&paths) -> Result<(), String>`。
- `close_chatgpt_profile_browsers(profile_dir) -> Result<usize, String>`，返回结束掉的进程个数。

读对话和检查登录是同一套动作，前七步相同：

1. 用 `TcpListener` 绑 `127.0.0.1:0` 取一个空闲端口，随即释放。
2. 判占用（规则见上面的表）。被占就返回 `ProfileBusy`，不启动。
3. 启动 Chrome，参数是 `--remote-debugging-port=<端口>`、`--user-data-dir=<登录档>`、`--headless=new`、`--no-first-run`、`--no-default-browser-check`、`about:blank`。走 `lib.rs:14262` 的 `spawn_in_kill_on_close_job`，作业对象留到这次操作结束才放，Chrome 没退也会被它结束。
4. 每 200 毫秒请求一次 `GET /json/version`，最多等 20 秒，等不到返回 `Network`。
5. `PUT /json/new?about:blank` 开一个标签页，从返回里取 `webSocketDebuggerUrl`。
6. 连上标签页的 WebSocket，发 `Page.navigate` 到 `https://chatgpt.com/robots.txt`，每 200 毫秒问一次 `document.readyState`，最多 30 秒，等到 `complete`，等不到返回 `Network`。
7. 在网页里请求 `/api/auth/session`，只把「有没有访问令牌」和状态码带出来。令牌留在网页里，不回传、不打印、不落盘。状态码 0 返回 `Network`，没有令牌返回 `NotLoggedIn`。

读对话多做一步：在网页里带令牌请求 `/backend-api/conversation/<编号>`，只把状态码和正文带出来。401 和 403 是 `Expired`，404 是 `OtherAccount`，其余非 200 是 `ApiChanged`。对话编号嵌进网页脚本之前先过校验函数 `valid_conversation_id`，规则是只许字母、数字、连字符，长度 8 到 64。

收尾：断开标签页连接，连 `/json/version` 给的浏览器地址，发 `Browser.close`，等进程退出最多 10 秒，没退就 `kill`。

读写超时：小请求 15 秒，取对话 90 秒。所有会启动 Chrome 的函数共用一把全局互斥锁，一次只跑一个。

访问调试端口的两个普通请求写在 `devtools_http(port, method, path)` 里，照 `lib.rs:19987` 只连 `127.0.0.1` 的写法，支持 `Content-Length` 和分块两种正文。拼续帧的读取函数 `websocket_read_message` 上限 64 MB，遇到 ping 就回 pong（用 `lib.rs` 现成的 `websocket_send_pong`）。

查进程（只在 Windows 上实现，别的平台返回错误）：跑 `%SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe -NoProfile -NonInteractive -Command "Get-CimInstance Win32_Process | Select-Object ProcessId,CommandLine | ConvertTo-Json -Compress"`，结果用 `serde_json` 解析。匹配函数 `command_line_uses_profile(command_line, profile_dir)` 取 `--user-data-dir=` 后面的值，去掉两头引号，不分大小写、斜杠统一、去掉末尾斜杠再比。结束进程用 `%SystemRoot%\System32\taskkill.exe /PID <编号> /T /F`，只对匹配到的编号用。

登录窗口和点卡片打开网页这两处用普通 `spawn` 启动，不带调试端口、不带无窗口参数、不挂作业对象。登录窗口不挂作业对象是因为用户要在里面登录，AgentWatcher 退出后窗口留着，用户登录完自己关。

验证命令和预期：`cargo test --manifest-path src-tauri/Cargo.toml --lib chatgpt_browser` 输出 `test result: ok. 11 passed`。真的 Chrome 要到第 6 步才碰。

退路：删掉 `chatgpt_browser.rs` 和那一行 `pub mod`；`websocket_handshake_at` 并回 `websocket_handshake`。

### 第 5 步：导出

**先写测试。** 放在 `lib.rs` 的 `mod tests` 里，名字都以 `chatgpt_export` 开头。

| 测试名 | 断言 |
| --- | --- |
| `chatgpt_export_saves_markdown_under_handoff_sources` | 用 `chatgpt:<一个 uuid>` 和 `# 标题` 两行正文调 `save_chatgpt_markdown`，返回的路径在 `handoff-sources\chatgpt\` 下，文件内容和写进去的一样。测完删文件 |
| `chatgpt_export_error_text_names_the_cause` | 七种错误各对应一句互不相同的中文 |
| `chatgpt_export_thread_id_from_session_id` | `chatgpt:abc` 得到 `abc`；`chatgpt:` 和别的开头得到空 |

**再实现：**

- `chatgpt_browser.rs` 加 `export_chatgpt_conversation(&paths, conversation_id) -> Result<(Transcript, PathBuf), ChatgptAccessError>`：读对话、`parse_conversation`、`transcript_markdown`，再用 `lib.rs:8182` 的 `write_handoff_source_markdown("chatgpt", <thread_id>, current_time_ms(), &markdown)` 落到 `%TEMP%\AgentWatcher\handoff-sources\chatgpt\`。
- `lib.rs` 加 `pub fn save_chatgpt_markdown(id: &str, markdown: &str) -> Result<PathBuf, String>`、`chatgpt_access_error_text(&ChatgptAccessError) -> String`、`chatgpt_thread_id_from_session_id(&str) -> Option<&str>`。
- `prepare_handoff_source_context_blocking`（4339）加一支 `provider == "chatgpt"`，调 `export_chatgpt_conversation`，成功时 `primary_source_file` 是导出路径、`message_count` 是当前分支的消息数；失败时返回错误，文字用 `chatgpt_access_error_text`。

错误文字，横幅和命令行共用：

| 错误 | 文字 |
| --- | --- |
| `ChromeMissing` | 没找到 Chrome。请在设置里填 `chrome.exe` 的位置。 |
| `ProfileBusy` | 有一个 Chrome 窗口正开着这个登录档，读不了。请先把它关掉。 |
| `NotLoggedIn` | 读取 ChatGPT 云端对话要先登录 ChatGPT。登录只在 AgentWatcher 借用的那个 Chrome 登录档里做，不碰你平时用的浏览器。 |
| `Expired` | ChatGPT 的登录过期了，要重新登录。登录只在 AgentWatcher 借用的那个 Chrome 登录档里做。 |
| `OtherAccount` | 这条对话不在登录档当前登录的账号下。请在那个 Chrome 登录档里切换账号。 |
| `ApiChanged` | ChatGPT 没有按预期返回数据。可能改了接口，也可能网络不通，稍后再试。 |
| `Network` | 同 `ApiChanged` 那句 |

验证命令和预期：`cargo test --manifest-path src-tauri/Cargo.toml --lib chatgpt_export` 输出 `test result: ok. 3 passed`。

退路：按函数名删掉上面三个函数和那一支 `provider == "chatgpt"`。

### 第 6 步：命令行

**先改测试。**

- `src-tauri/tests/cli_taxonomy.rs` 加 `session_list_help_names_chatgpt`：`Cli::command().find_subcommand_mut("session")` 再找 `list`，`render_help()` 的文本里有 `chatgpt`。
- `src-tauri/tests/cli_contract.rs` 加两个，照文件里 `run_cli` 的写法：
  - `json_session_list_chatgpt_has_no_body_and_no_account`：跑 `--format json session list --provider chatgpt --active-days 0`，退出码 0；每条会话的 `provider` 是 `chatgpt`，`id` 以 `chatgpt:` 开头且只有一个冒号，没有 `lastUserMessage`、`lastAiMessage` 两个键，`workspacePath` 是空。没有装桌面端的机器上列表是空的，测试照样过。
  - `json_session_show_unknown_chatgpt_id_fails_in_envelope`：跑 `session show chatgpt:00000000-0000-4000-8000-000000000000`，退出码 1，`error.code` 是 `session_not_found`。

**再实现：**

- `commands.rs:306` 的 `KNOWN_PROVIDERS` 加 `"chatgpt"`。
- `cli.rs:203` 的说明文字加 `chatgpt`。
- `commands.rs:370` 的条件加上 `provider == "chatgpt"`，让 `session show chatgpt:<编号> --content` 走接续导出那支，返回导出文件的路径。
- `skill/SKILL.md`：第 4 行 `version: 8` 改成 `9`；第 80 行那段后面加一句「ChatGPT 云端对话的编号形如 `chatgpt:<uuid>`，裸 UUID 不按它兜底」；第 159 行「内容分级」加「ChatGPT 给导出的 Markdown 文件路径，里面有全部消息和报告」；第 168 行「写盘命令」加「`session show chatgpt:<编号> --content` 和 `handoff export chatgpt:<编号>` 会启动一次无窗口的 Chrome、带着登录档访问一次 ChatGPT、往 `handoff-sources\chatgpt\` 写一个 Markdown 文件。登录档和 Chrome 的位置可以用环境变量 `AGENTWATCHER_CHATGPT_PROFILE`、`AGENTWATCHER_CHATGPT_CHROME` 指定」。

验证，按顺序：

```powershell
cargo test --manifest-path src-tauri/Cargo.toml --test cli_taxonomy --test cli_contract
cargo check --manifest-path src-tauri/Cargo.toml --no-default-features --bin agentwatcher-cli
cargo build --manifest-path src-tauri/Cargo.toml --bin agentwatcher-cli
src-tauri\target\debug\agentwatcher-cli.exe --format human session list --provider chatgpt --active-days 0
src-tauri\target\debug\agentwatcher-cli.exe --format json session show chatgpt:6b064c8a-e870-83ec-8941-29458d11b5fc --content
```

预期：

1. 两个测试文件全过，`cli_contract` 比原来多 2 个，`cli_taxonomy` 多 1 个。
2. `cargo check` 以 `Finished` 结束。
3. 清单里每行编号以 `chatgpt:` 开头，行数和本机 `select count(*) from local_thread_catalog where source_kind = 'chatgpt'` 的结果一样（写计划时是 76），输出里没有任何账号标识。
4. `session show` 的 `data.content.primarySourceFile` 指向 `%TEMP%\AgentWatcher\handoff-sources\chatgpt\` 下一个 `.md` 文件，`messageCount` 是 122。小于 122 说明解析漏了当前分支上的节点，要回第 2 步修。整次命令 5 秒上下。

第 4 条要读真的 ChatGPT，前提是借用的登录档里登录有效、没有别的 Chrome 窗口开着它。命令报的原因是登录档被占时，停下来问用户能不能关那个窗口，不自己关。

退路：按函数名和行号删掉这几处；`SKILL.md` 用 `git checkout -- src-tauri/src/bin/agentwatcher-cli/skill/SKILL.md` 退回。

### 第 7 步：界面第一批

**后端命令。** `lib.rs` 里加六个，都带 `#[cfg(feature = "gui")]` 和 `#[tauri::command]`，注册进 6508 行的 `generate_handler!`：

| 命令 | 参数 | 返回 |
| --- | --- | --- |
| `check_chatgpt_login` | `profileDir`、`chromePath`，都可省 | `ChatgptLoginStatus { state, message }`。`state` 取 `logged_in`、`not_logged_in`、`expired`、`profile_busy`、`chrome_missing`、`api_changed` |
| `chatgpt_profile_lock_state` | `profileDir` | 布尔 |
| `open_chatgpt_login_window` | `profileDir`、`chromePath` | 出错时返回文字 |
| `close_chatgpt_profile_browsers` | `profileDir` | `ChatgptProfileCloseResult { closed }` |
| `save_chatgpt_record_markdown` | `id`、`markdown` | 导出文件的路径 |
| `read_chatgpt_record` | `id`、`profileDir`、`chromePath` | `ChatgptRecord { sessionId, title, blocks, markdown, messageCount, reportCount, leftOutCount, readMs }` |

会启动 Chrome 的三个（检查登录、读记录、开登录窗口）照 `prepare_handoff_source_context` 的写法放进 `spawn_blocking`。`open_session`（4263）加一支 `chatgpt`，用同一个登录档打开 `https://chatgpt.com/c/<thread_id>`。

**权限文件。** 新建 `src-tauri/capabilities/chatgpt-record.json`，照 `session-preview.json`：`windows` 写 `["chatgpt-record"]`，权限是 `core:event:default`、`core:window:allow-close`、`core:window:allow-destroy`、`core:window:allow-hide`、`core:window:allow-start-resize-dragging`。

**文案一次加齐。** `ui/index.html` 的英文表（6919 起）和中文表（6965 起）各加下面这些键，两种语言一起写：

| 键 | 中文 | English |
| --- | --- | --- |
| `handoffProviderChatgpt` | ChatGPT 云端对话 | ChatGPT cloud conversations |
| `includeChatgpt` | ChatGPT 云端对话 | ChatGPT cloud conversations |
| `chatgptProfileDir` | Chrome 登录档目录 | Chrome profile folder |
| `chatgptProfileDirPlaceholder` | 留空时用 %USERPROFILE%\.oracle\browser-profile，没有就新建 | Leave empty to use %USERPROFILE%\.oracle\browser-profile, or create one |
| `chatgptChromePath` | chrome.exe 的位置 | Path to chrome.exe |
| `chatgptChromePathPlaceholder` | 留空时用默认安装位置 | Leave empty to use the default install location |
| `chatgptOpened` | 已在 Chrome 里打开 | Opened in Chrome |
| `chatgptViewRecord` | 查看完整记录 | View full record |
| `handoffParserHintChatgpt` | 来源是导出的 Markdown，里面有全部消息和报告 | The source is an exported Markdown file with every message and report |
| `chatgptBannerNotLoggedIn` | 读取 ChatGPT 云端对话要先登录 ChatGPT。登录只在 AgentWatcher 借用的那个 Chrome 登录档里做，不碰你平时用的浏览器。 | Reading ChatGPT cloud conversations requires signing in to ChatGPT. Sign-in happens only in the Chrome profile AgentWatcher borrows; your everyday browser is untouched. |
| `chatgptBannerBusy` | 有一个 Chrome 窗口正开着这个登录档，读不了。请先把它关掉。 | A Chrome window is using this profile, so it cannot be read. Close it first. |
| `chatgptBannerChromeMissing` | 没找到 Chrome。请在设置里填 chrome.exe 的位置。 | Chrome was not found. Set the path to chrome.exe in Settings. |
| `chatgptBannerApiChanged` | ChatGPT 没有按预期返回数据。可能改了接口，也可能网络不通，稍后再试。 | ChatGPT did not return the expected data. The API may have changed or the network is down; try again later. |
| `chatgptBannerOtherAccount` | 这条对话不在登录档当前登录的账号下。请在那个 Chrome 登录档里切换账号。 | This conversation belongs to a different account than the one signed in on this profile. Switch accounts in that Chrome profile. |
| `chatgptBannerLoggedIn` | 已登录 | Signed in |
| `chatgptActionLogin` | 打开登录窗口 | Open sign-in window |
| `chatgptActionRetryBusy` | 我关了，再试一次 | I closed it, try again |
| `chatgptActionRetryShort` | 再试一次 | Try again |
| `chatgptActionClose` | 帮我关掉 | Close it for me |
| `chatgptActionConfirmClose` | 确认关闭 | Confirm close |
| `chatgptActionSettings` | 打开设置 | Open Settings |
| `chatgptCloseNone` | 没有找到开着这个登录档的 Chrome 窗口 | No Chrome window was found using this profile |
| `chatgptRecordTitle` | 完整记录 | Full record |
| `chatgptRecordLoading` | 正在读取，约 5 秒 | Reading, about 5 seconds |
| `chatgptRecordCount` | 当前分支 {messages} 条消息，{reports} 份报告 | {messages} messages and {reports} reports on the current branch |
| `chatgptRecordLeftOut` | 另有 {count} 条不在当前分支，没有显示 | {count} more are off the current branch and not shown |
| `chatgptRecordOpen` | 在 ChatGPT 中打开 | Open in ChatGPT |
| `chatgptRecordExport` | 导出 Markdown | Export Markdown |
| `chatgptRecordReload` | 再读一次 | Read again |
| `chatgptRecordExported` | 已导出：{path} | Exported: {path} |
| `chatgptRecordReadFailed` | 没有读到完整记录 | Could not read the full record |
| `chatgptBlockUser` | 用户 | User |
| `chatgptBlockReply` | 回复 | Reply |
| `chatgptBlockBlocked` | 这条被 ChatGPT 的安全审核拦截，正文读不到。 | ChatGPT's safety review blocked this message; its text cannot be read. |
| `chatgptBlockThought` | 思考过程 | Thinking |
| `chatgptBlockCode` | 运行了一段 {language} | Ran some {language} |
| `chatgptBlockOther` | 其他内容 | Other content |
| `chatgptReportPlan` | 研究计划 | Research plan |
| `chatgptReportSources` | 来源 {count} 条 | {count} sources |
| `chatgptPreviewHint` | 点开读取完整记录 | Open to read the full record |

带 `{…}` 的键用现有的占位替换写法（照 `suggestionMenuRegenHint` 的 `.replace`）。

**界面接线：**

| 位置 | 改什么 |
| --- | --- |
| 启动参数（8 到 19 行） | 加一支 `record === '1'`，给根元素加类 `is-record-window-pending` |
| 6498 行后 | 加 `const isRecordWindow = runtimeParams.get('record') === '1';`；6551 行后加一句给 `body` 加 `is-record-window`；11757 行 `isChildWindow()` 的判断里加上 `isRecordWindow` |
| `providerMeta`（13164） | 在 `claude` 那支前面加 `chatgpt`：`{ provider: 'chatgpt', label: 'CG', className: 'cg', nameKey: 'handoffProviderChatgpt' }` |
| 配色（1472 行 `.provider.agy` 旁边、218 行浅色主题那条旁边） | 各加一条 `.provider.cg`，颜色照相邻规则取一个没被占用的色值 |
| `providerFilterItems`（15931） | 数组里加 `'chatgpt'` |
| `ANALYTICS_PROVIDER_LABELS`（13905） | 加 `chatgpt: 'ChatGPT'` |
| 性能计数两行（12919、12923） | 各加一段 `CG` 的计数 |
| `buildSourceAccessGuide`（13377 起的连串判断） | 加一支 `chatgpt` 用 `handoffParserHintChatgpt` |
| 设置面板（5838 行后） | 加三行：复选框 `includeChatgpt`，照 5836 两行的写法；文本框 `chatgptProfileDir` 和 `chatgptChromePath`，照 5881 行那个文本框的写法 |
| 元素引用（6599 行后） | 加三个 `getElementById` |
| `defaultSettings`（6900 行后） | 加 `includeChatgpt: true, chatgptProfileDir: '', chatgptChromePath: ''` |
| `loadSettings`（11670 行后） | 读这三个键。路径两个是去掉两头空白的字符串，复选框照相邻行的 `!== false` 写法 |
| `settingRequiresSessionRefresh`（11707 行后） | 加 `'includeChatgpt'` |
| `scanOptions()`（12073 行后） | 加 `includeChatgpt: settings.includeChatgpt` |
| `applySettingsControls`（12097 行后） | 三个控件的值跟着设置走 |
| 设置变更监听（19120 行后） | 三个控件各加一句 `updateSetting` |
| 右键菜单标记（6129 行后） | 加一项 `id="handoffViewRecord"`，默认 `hidden`，文字键 `chatgptViewRecord` |
| `openHandoffMenu`（13614） | 调一个新函数 `updateChatGptMenuItems(card)`：卡片的 `data-provider` 是 `chatgpt` 时显示 `handoffViewRecord`、隐藏 `handoffPackageSession` 和 `handoffAnalyze`，别的卡片三项恢复原状 |
| `openCard`（16951） | 云端对话打开成功后的提示用 `chatgptOpened` |

设置存在 `localStorage` 的 `agentwatcher.settings` 里，只是路径和开关，没有正文。

验证：`cargo check --manifest-path src-tauri/Cargo.toml` 以 `Finished` 结束；`npm run test:tauri:smoke` 在 `.tmp/tauri-realtest/latest-result.json` 里 `ok` 为真，没有页面报错。

退路：删掉权限文件；`ui/index.html` 用 `git checkout -- ui/index.html` 退回（前提是第 8、9 步还没动它）；`lib.rs` 里删掉六个命令、`generate_handler!` 里的六项和 `open_session` 那一支。

### 第 8 步：横幅和登录动作

**先写流程测试。** `tools/tauri-realtest/cli.mjs`：

- 别名表（50 到 77 行那一串）加 `['chatgpt-session', 'chatgpt-session']`、`['chatgpt', 'chatgpt-session']`、`['chatgpt会话', 'chatgpt-session']`、`['chatgpt卡片', 'chatgpt-session']`。
- `flowDisplay`（95 行起）加 `'chatgpt-session': 'ChatGPT 云端对话卡片流程'`。
- 199 行起的分发里加一支，调新函数 `runChatGptSessionFlow()`。
- 新函数前半段照 `runAntigravitySessionFlow`（1237）的写法，做这些断言：
  1. 打开设置，把 `#includeChatgpt` 勾上。
  2. 等到 `.lane .session-card[data-provider="chatgpt"]` 出现，徽标文字是 `CG`。
  3. 等 `#chatgptBanner` 有 `data-state`。不是 `ok` 就停，报错里写上状态和横幅文字。是 `profile_busy` 时单独写明「登录档被占，先关掉那个 Chrome 窗口再跑」，不去关别人的窗口。
  4. 没登录这一档：记下 `#chatgptProfileDir` 原来的值，改成工作区下 `.tmp\chatgpt-fresh-profile`，触发一次检查。等 `data-state` 变成 `not_logged_in`，横幅可见，文字含「要先登录」，有「打开登录窗口」按钮。截图 `chatgpt-banner-not-logged-in.png`。把设置改回原值，等 `data-state` 回到 `ok`，删掉那个临时登录档目录。
  5. 被占这一档：用 `chatgptChromePath` 的值，没填就用 `C:\Program Files\Google\Chrome\Application\chrome.exe`，启动一个看得见的 Chrome，参数只有 `--user-data-dir=<登录档>` 和 `about:blank`，记下进程号。登录档取 `chatgptProfileDir` 的值，没填就用 `%USERPROFILE%\.oracle\browser-profile`。再触发检查，等 `data-state` 变成 `profile_busy`，有「帮我关掉」按钮。点一下，按钮文字变成「确认关闭」，再点一下，等 `data-state` 回到 `ok`，并确认刚才记下的进程已经退出。截图 `chatgpt-banner-busy.png` 和 `chatgpt-banner-closed.png`。
  6. 结果里记下走到的状态、两张截图的路径。

**再实现。** `ui/index.html`：

- 横幅标记插在 5949 行 `<section class="queue-shell">` 开头、`queue-meta` 那行前面：`<div class="chatgpt-banner" id="chatgptBanner" role="status" hidden>`，里面一个文字元素和一个按钮容器。配色只用现有的 CSS 变量，深浅两个主题都读得清。
- 状态存在内存变量 `chatGptLogin = { state: 'unknown', message: '' }`，不进 `localStorage`。
- `renderChatGptBanner()` 按 `chatGptLogin.state` 决定显示什么。`settings.includeChatgpt` 为假、或状态是 `unknown`、`ok` 时隐藏。

| 状态 | 文字键 | 按钮 |
| --- | --- | --- |
| `not_logged_in`、`expired` | `chatgptBannerNotLoggedIn` | 「打开登录窗口」 |
| `profile_busy` | `chatgptBannerBusy` | 「我关了，再试一次」、「帮我关掉」 |
| `chrome_missing` | `chatgptBannerChromeMissing` | 「打开设置」 |
| `api_changed` | `chatgptBannerApiChanged` | 「再试一次」 |
| `other_account` | `chatgptBannerOtherAccount` | 「打开登录窗口」 |
| `ok`，且之前显示过别的状态 | `chatgptBannerLoggedIn` | 无。2 秒后隐藏 |

- `checkChatGptLogin()` 调 `check_chatgpt_login`，把返回写进 `chatGptLogin` 再刷新横幅。三个时机调它：开关从关变开时立刻调；启动后第一次扫描结束、开关本来就开着时调一次，一次启动只调一次；读完整记录失败时按失败原因直接写状态。
- 「打开登录窗口」调 `open_chatgpt_login_window`，然后每秒调一次 `chatgpt_profile_lock_state`。等到返回假，停轮询，调 `checkChatGptLogin()`。开关关掉时也停轮询。
- 「我关了，再试一次」和「再试一次」都调 `checkChatGptLogin()`。
- 「帮我关掉」第一下只把按钮文字换成「确认关闭」，第二下才调 `close_chatgpt_profile_browsers`。返回 0 个时提示 `chatgptCloseNone`，否则调 `checkChatGptLogin()`。
- 「打开设置」点一下 `#settingsToggle`。

验证：`npm run test:tauri:flow -- chatgpt-session`，结果里第 4、5 条的状态和截图都在，`ok` 为真。这条流程会自己开一个 Chrome 窗口几秒钟，再用产品的「帮我关掉」关掉它。用户自己的 Chrome 开着这个登录档时，流程停在第 3 条。

退路：删掉横幅标记，再按函数名删掉 `renderChatGptBanner`、`checkChatGptLogin` 和四个按钮的处理函数；`cli.mjs` 用 `git checkout -- tools/tauri-realtest/cli.mjs` 退回（前提是第 9 步还没扩它）。

### 第 9 步：完整记录窗口和悬浮预览

**先扩流程测试。** `runChatGptSessionFlow()` 后半段加这些断言：

1. 右键卡片，`#handoffViewRecord` 可见，`#handoffPackageSession` 不可见。
2. 点「查看完整记录」。等到一个页面的 `document.body.classList` 含 `is-record-window`。
3. 等 `#chatGptRecord` 的 `data-state` 变成 `ready`，最多 60 秒。`#chatGptRecordCount` 的文字含「122 条消息」和「20 份报告」，`.record-block[data-kind="report"]` 有 20 个，最后一个带 `open` 属性。
4. 主窗口切到英文、切到浅色主题（点设置里的 `[data-setting-lang="en"]`、`[data-setting-theme="light"]`），等 500 毫秒，完整记录窗口的计数行变成以 `122 messages` 开头。截图。四种组合各截一张：中深、中浅、英深、英浅。测完切回中文和原来的主题。
5. 点完整记录窗口里的「导出 Markdown」。主窗口的提示含「已导出：」，路径指向的文件存在，文件第一行以 `# ` 开头。
6. 悬停卡片的展开按钮，悬浮窗的回复一栏不是「点开读取完整记录」那句，有「查看完整记录」按钮。截图 `chatgpt-preview.png`。

**再实现。** `ui/index.html`：

- 标记：`<section class="chatgpt-record" id="chatgptRecord" hidden>`，里面是标题、计数行 `#chatGptRecordCount`、提示区 `#chatGptRecordNotice`、四个按钮（在 ChatGPT 中打开、导出 Markdown、再读一次、关闭）、正文容器 `#chatGptRecordBody`。
- 样式：照 1741 行起悬浮窗那组规则，`body.is-record-window` 下把主界面的几块都藏掉，记录区占满窗口、可滚动。颜色只用现有的 CSS 变量。
- 主窗口 `openChatGptRecord(sessionId)`：照 `createNativeHandoffWindow`（15610）的写法开窗口 `chatgpt-record`，地址 `childWindowUrl('?record=1')`，标题 `AgentWatcher ChatGPT`，宽 880、高 720，最小 520 乘 360，可缩放，有系统边框。先发一条 `loading` 的数据，再调 `read_chatgpt_record`，成功发 `ready` 的数据，失败发 `error` 的数据并把原因写进横幅状态。
- 事件 `agentwatcher-record-data` 的内容：`{ sessionId, state, title, blocks, messageCount, reportCount, leftOutCount, message }`。正文只走这个事件，不写 `localStorage`。
- 完整记录窗口收到数据后按 `kind` 渲染。`user` 和 `assistant_final` 直接显示；`blocked` 显示占位句；`thought`、`code_call`、`other` 放进默认收起的折叠块；`report` 放进折叠块，里面再套一个收起的「研究计划」，末尾是「来源 N 条」的清单。一份对话里报告多于一份时，只有最后一个默认展开。
- 语言和主题跟主窗口走，照现有子窗口的做法。
- 窗口里的按钮发事件 `agentwatcher-record-action` 给主窗口，带的动作名是 `open`、`export`、`reload`。主窗口收到后分别调 `open_session`、`save_chatgpt_record_markdown`、重新读。
- 内存里留一个最多 8 条的缓存，编号到「最后一条回复的末尾、最后一份报告的开头」。悬浮预览的 `sessionPreviewData`（17089）遇到 `chatgpt` 时，缓存里有就用缓存的内容，没有就用 `chatgptPreviewHint`；悬浮窗里给一个「查看完整记录」按钮，点了发 `agentwatcher-record-action`，动作名 `open`。

验证：`npm run test:tauri:flow -- chatgpt-session` 全部断言通过，`ok` 为真，结果目录里有六张截图。

退路：按函数名删掉；这一步动的是同一个文件，没提交时整个文件用 `git checkout -- ui/index.html` 退回到第 6 步的状态，第 7、8 步在里面的改动也一起没了。

### 第 10 步：文档同步

| 文件 | 改什么 |
| --- | --- |
| `AGENTS.md` | 第 3 行的数据源清单加 ChatGPT 云端对话；「Tauri 命令」里 `ScanOptions` 字段列表加 `includeChatgpt`，加一段讲六个新命令、两个事件和五条登录提醒；「目录结构」里五个窗口改六个，加 `chatgpt-record`；「怎么跑起来」和「怎么测」的流程清单加 `chatgpt-session`；「AI 操作 CLI」加 `chatgpt` 数据源，在「无副作用」里写上两个会启动 Chrome 的命令和两个环境变量；「Session 数据源」加一条，写清两张表、`source_kind` 列和状态列；「状态机」加 ChatGPT 一条；「隐私和契约约束」加完整记录正文只走事件 |
| `README.md` | 第 11、55、59 行的来源清单加 ChatGPT 云端对话；第 69 行后加一条功能说明，写明要先登录、默认借用哪个登录档 |
| `TODO.md` | 加「已知限制」四条：macOS 上读取没测；被安全审核拦掉的消息事后读是空的；状态列的取值没见过有值的样子，4 是推断；用到的接口没有文档 |
| `CHANGELOG.md` | 顶部加一个「未发布」小节，写这次新增的数据源、完整记录窗口、登录提醒、命令行的变化。不改版本号，不发版 |

验证：`cargo test --manifest-path src-tauri/Cargo.toml --test cli_taxonomy --test cli_contract` 通过（技能文档的反向覆盖测试会读 `SKILL.md`）；`git diff --check` 没有输出。

退路：四个文件各自 `git checkout -- <文件>`。

### 第 11 步：全量回归和实现回执

```powershell
cargo test --manifest-path src-tauri/Cargo.toml
cargo test --manifest-path src-tauri/Cargo.toml --test cli_taxonomy --test cli_contract
cargo check --manifest-path src-tauri/Cargo.toml --no-default-features --bin agentwatcher-cli
git diff --check
npm run test:tauri:smoke
npm run test:tauri:flow -- chatgpt-session
npm run test:tauri:flow -- handoff
```

预期：`lib` 的测试个数比第 1 步记下的多 29 个（8 加 7 加 11 加 3），全过；`cli_contract` 多 2 个、`cli_taxonomy` 多 1 个；界面冒烟和两条流程的 `ok` 都为真。`handoff` 那条要跑，因为右键菜单改了。

这次不动 Bridge，`node .tmp\bridge-handoff-routing-test.cjs` 不在必跑之列；它的工作区里也没有 `.tmp` 下那份脚本。

然后生成实现回执并写完七节：

```powershell
awf record assemble --work-item wi_31ZXZFVB7QS7D1CY8JNAT79SG2 --type implementation --result complete
```

「哪里没按计划走」按实际填，一步没偏就写「没有」。做完告诉用户两条人工核对的验收条件怎么走：点开「深度研究 3D世界早报」看消息条数；拿一个没登录的登录档打开开关看提醒。

## 风险

| 风险 | 出事时看到什么 | 怎么防 |
| --- | --- | --- |
| Chrome 把大消息分帧送过来 | 读对话报「没有按预期返回数据」 | 读取函数会拼续帧，有假服务器测试；第 6 步用真的对话读一次 |
| 用到的接口没有文档，ChatGPT 改版 | 解析报错，完整记录窗口显示提醒 | 清单来自本机数据库，卡片照常可用；提醒里给了「再试一次」 |
| 状态列的取值没见过有值的样子，4 是推断 | 卡片状态和桌面端显示不一致 | 状态只影响排序，不影响读取；写进已知限制 |
| 桌面端异常退出后状态列滞留 | 卡片一直显示「跑着」 | 7 天活跃窗口之后不再列出；发现了再加时间窗 |
| Chrome 运行时会写自己的登录档 | 界面上看不到 | 强约束管的是 AgentWatcher 不读不复制，这一点不变；借用登录档的代价写进 README |
| 桌面端升级改了表结构 | 清单变空 | 按实际列拼查询，缺列缺表返回空，三种表结构都有测试 |
| Chrome 异常退出留下 `lockfile` | 本该能读却提示被占 | 查不到带这个登录档的进程就照常启动 |
| PowerShell 被策略禁用 | 提示被占，「帮我关掉」报找不到 | 查询失败按被占处理，提醒照常出现 |
| 两处同时读 | 后一次启动 Chrome 失败 | 全局互斥锁，一次只跑一个 |
| 对话超过 64 MB | 报「没有按预期返回数据」 | 读取上限 64 MB，超过就报 |
| 真实窗口测试依赖登录态和桌面端数据 | 流程失败 | 流程开头先判断状态，失败信息点名缺什么；只关自己开的那一个 Chrome |
| `ui/index.html` 一次动二十多处 | 改坏现有功能 | 每批改完跑冒烟；文案表、设置读写、变更监听三处成对改 |
| 工作区从零编译 | 每步等待时间长 | 第 1 步一次编完，之后增量 |
