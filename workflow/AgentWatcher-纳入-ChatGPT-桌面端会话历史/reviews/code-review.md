---
schema_version: "1"
protocol: "1.3.0"
artifact: "review"
artifact_id: "ar_5VWXYZV7YCEN3YA9DJG4JJ9GBC"
work_item_id: "wi_31ZXZFVB7QS7D1CY8JNAT79SG2"
created_at: "2026-12-15T06:17:16Z"
producer: "aes-review"
supersedes: null
dependencies:
  work_item_contract_digest: "sha256:ec1c45afad413e927abc57d552026c407c9a19ed86b388f2582e1d58a0adfadc"
  artifacts:
    - artifact_id: "ar_4KPXYNXWKR94N0XBZ1DCR9TKZV"
      digest: "sha256:fd2966a585d609619f6ecf8972f95965efbd785bcd6f0c87a3fe72569f8f4f37"
      locator: "implementation.md"
  subject:
    kind: "change_set"
    digest: null
    repository: "https://github.com/pb763396199/AgentWatcher.git"
    base_revision: "fda73008c6d5578764d9393d5fba17cf248219f5"
    revision: "fda73008c6d5578764d9393d5fba17cf248219f5"
    tree: "28e177b3cedcfc0ec4d80858ab93d6f1de9497f2"
    content_digest: "sha256:ae17b787f9f607a2e4cf1815f36970f3c3f795261d36003faafdb9abbc895b77"
    branch_or_pr: "feature/AgentWatcher-纳入-ChatGPT-桌面端会话历史"
    workflow_excluded: true
verdict: "changes_requested"
review_type: "code"
reviewers:
  - "独立评审员，隐私与安全，只读静态审查"
  - "独立评审员，Rust 正确性，只读静态审查"
  - "独立评审员，界面、测试、文档，只读静态审查"
blocking_findings:
  - "点云端对话卡片时挡住主线程"
  - "换了来源以后接续提示词里可能写错文件"
  - "登录档目录填到 ~/.codex 下面时程序往里写"
---

# 评审

**声明**：执行这次评审的就是这份代码的作者（同一个 agent），所以另派了三位只读的独立评审员，各看一个角度：隐私与安全、Rust 正确性、界面与测试与文档。三位都只读代码，没有运行任何东西。他们报告里的事实我逐条回到代码核对过，下面只收核实过的。

审查范围是 `3733608..fda7300`：16 个文件、14 条提交，都在分支 `feature/AgentWatcher-纳入-ChatGPT-桌面端会话历史` 上。文件清单和计划的步骤表对得上，没有范围外的改动混进来。

## 结论

`changes_requested`。有三处要修完才能交付：点卡片会挡住主线程；换了来源以后，接续提示词里可能写错文件；登录档目录填到 `~/.codex` 下面时，程序会往里写。另有一处在测试流程里，一并修。提示级的问题里，便宜的五条一起修，其余九条写明为什么不修。

## 审查中抓到的问题

前四条要修。「怎么核实的」一栏里，写「实测」的那一条是我在真实桌面壳里量的，其余是读代码。

| 严重度 | 位置 | 问题 | 后果 | 怎么核实的 | 改法 |
| --- | --- | --- | --- | --- | --- |
| 阻断 | `src-tauri/src/lib.rs` 的 `open_session`、`src-tauri/src/chatgpt_browser.rs:206` | 点云端对话卡片走 `open_session`，它是同步命令，跑在主线程；里面调 `open_chatgpt_url`，先拿 `BROWSER_LOCK` | 后台正读着时点卡片，主线程被挡到读完为止，窗口这段时间「未响应」。真实对话一次读 5 秒，网络卡住更久 | 实测：锁被占时，紧接着发出的快命令往返从 2 毫秒变成 2044 毫秒，回来时后台刚好读完 | 开窗口这一下放到后台线程，和其余会启动 Chrome 的命令一样 |
| 阻断 | `ui/index.html` 的 `prepareHandoffSourceContext` 成功分支和 `applyHandoffPayload` | 会话 A 的来源文件还在导出时右键另一张卡片 B，A 的结果回来仍能通过请求号校验，把 A 的文件路径记到 B 的会话对象上 | B 的接续提示词里「会话文件」一栏显示 A 的文件。OpenCode 和 ZCode 的导出不到一秒，这个空当很难碰上；云端对话一次读 5 秒 | 读代码：B 是不导出的提供方时没有新的请求号，A 的结果照收 | 换来源时把请求号加一，A 的结果作废 |
| 阻断 | `src-tauri/src/chatgpt_browser.rs` 的 `profile_dir_from` | 设置或环境变量给的登录档目录原样 `create_dir_all`，不拒绝落在 `~/.codex` 下的取值 | 设置指向 `~/.codex` 时程序在里面建目录，Chrome 再往里写登录档文件，违反「`~/.codex` 只读」的硬约束。默认路径不碰它，只有显式配置才会触发 | 读代码：确实没有检查 | 路径在 `~/.codex` 下就报设置无效，不建目录、不启动 Chrome |
| 建议修 | `tools/tauri-realtest/cli.mjs` 的 `runChatGptSessionFlow` | 流程把登录档设置改成临时目录，只在成功路径上改回来；中途抛错就退出 | 流程失败后，测试运行时里的设置指向一个临时登录档。自带的测试运行时每次新建浏览器数据目录，影响只在这一次；附着到正在跑的开发版时，改的是那个开发版的设置 | 读代码；今天有两次流程在中途失败 | 流程体包进 try/finally：恢复设置、删临时登录档、关记录窗口、重置筛选 |
| 提示 | `src-tauri/src/chatgpt_transcript.rs:210-225`、`253` | 导出 Markdown 的代码围栏固定三个反引号 | 代码里出现三个反引号时围栏提前闭合，导出文件的结构被内容改写 | 读代码 | 围栏比内容里最长的反引号串多一个 |
| 提示 | `src-tauri/src/chatgpt_transcript.rs:513` | `report_message` 是 null 时仍生成一个报告块 | 显示一个空报告 | 读代码 | 过滤 null |
| 提示 | `src-tauri/src/chatgpt_catalog.rs:148` | `thread_id` 为 NULL 的行变成编号只有前缀的卡片 | 点了报编号不对 | 读代码 | 过滤掉空编号的行 |
| 提示 | `ui/index.html:20047` | 面板请主窗口重读时没带会话编号，主窗口按自己当前的来源读 | 主窗口换了来源时，面板白等 60 秒 | 读代码 | 事件带上会话编号；对不上时把主窗口当前的来源发给面板 |
| 提示 | `ui/index.html:12949` | `loadChatGptRecord` 没有「同一条正在读」的去重 | 同一条对话被读两遍，多等几秒到几十秒 | 读代码 | 同一条正在读时复用那一次 |
| 提示 | `AGENTS.md` 目录结构一节 | 写完整记录窗口「权限只有事件和关窗」，实际还有隐藏和拖拽调尺寸 | 文档不准 | 对照权限文件 | 改准 |
| 提示，不修 | `src-tauri/src/chatgpt_browser.rs:873` | 无窗口 Chrome 的调试端口开在回环地址上 | 读取的几秒内，本机别的进程能连上读到对话正文。和开发版常驻的调试端口是同一个基线 | 读代码 | 换成管道要重写传输层，记进 `TODO.md` 的已知限制 |
| 提示，不修 | `src-tauri/src/chatgpt_browser.rs:240-263` | 按命令行找不到持有进程时删锁文件 | 借来的登录档如果被不带 `--user-data-dir=` 的进程开着，会被误判成没人用。启动前的占用检查用的是同一套匹配，这种进程本来就查不出来 | 读代码 | 记进已知限制；默认登录档的持有进程长什么样要另外实测 |
| 提示，不修 | `src-tauri/src/chatgpt_browser.rs:516` | 只认命令行里第一个 `--user-data-dir=` | 只会漏判，不会误杀别的 Chrome | 读代码 | 不动 |
| 提示，不修 | `src-tauri/src/chatgpt_browser.rs:891-899` | 先占住端口拿到号再放开，Chrome 启动前端口可能被抢 | 偶发降级成「网络不通」 | 读代码 | 不动 |
| 提示，不修 | `src-tauri/src/chatgpt_browser.rs:942-945` | Chrome 提前退出报「网络不通」，注释说多半是登录档被占 | 提示里给的动作是「再试一次」，不是「关掉窗口」 | 读代码 | 启动前已经查过占用，这里不动 |
| 提示，不修 | `src-tauri/src/chatgpt_browser.rs:1084`、`1162` | 非 Windows 查不到进程清单，占用检查一律报「被占」 | macOS 上读取用不了 | 读代码 | 改 `TODO.md` 的说法：不是「没写」，是「一律报被占」 |
| 提示，不修 | `src-tauri/src/chatgpt_browser.rs:174-176` | 不合法的对话编号报「接口变了」 | 文案误导 | 读代码 | 编号只来自本机清单，用户碰不到，不动 |
| 提示，不修 | `src-tauri/src/bin/agentwatcher-cli/commands.rs:300` | 自然键兜底名单没有 `chatgpt` | 裸编号查不到 | 读代码 | 计划里定了不加，用法文档写了要带前缀 |
| 提示，不修 | `ui/index.html:6833` | 面板等来源文件的 60 秒小于后端最坏耗时 | 慢网下面板先报「还没读完」，文件随后才到 | 读代码 | 和「缩短网络等待」一起处理，`TODO.md` 已记 |

## 已核实的事实

三位评审员逐条对照过代码，下面是它们确认守住了的地方。

- `~/.codex` 只读：目录库只读打开，清单模块只有 SELECT；不读 `auth.json`，不读登录档里的 Cookie 和令牌文件。
- 访问令牌只在页面脚本里用，脚本只带回状态码和正文；页面里只有两个 GET 请求；对话编号先校验再嵌进网址和脚本。
- `host_id` 不进 SELECT 的输出列，有测试断言序列化结果里没有它；命令行清单不带正文键，有契约测试。
- 正文只走事件、只在内存里；界面新增代码没有往 `localStorage` 写正文或摘要；渲染用 `textContent`。
- 「帮我关掉」只结束命令行里带着同一个登录档目录的 Chrome，路径归一化后全等比较，前缀陷阱有测试；PowerShell 查询是固定字符串，没有插值。
- 导出只落 `%TEMP%\AgentWatcher\handoff-sources\chatgpt\`，文件名经过清洗。
- 消息树解析是迭代，不走递归，环有兜底；截断在字符边界上；时间换算过滤非法值。
- WebSocket 客户端处理分片、扩展长度、帧间 ping；分配前先查 64MB 上限；调试端口的 HTTP 读取对 `Content-Length` 和分块两种正文都有测试。
- 重试循环都有界，只重复只读动作；无窗口 Chrome 不论成败都会关，有作业对象兜底。
- 三个新模块不依赖界面特性；六个界面命令都注册了，除 `open_session` 那一处，长操作都在后台线程。
- 测试没有固定端口，临时目录带唯一后缀。
- 界面新增的 42 个文案键在英、中两本词典里都有；新样式走主题变量；接续面板的改动没有改变 OpenCode 和 ZCode 以外提供方的行为。
- 文档里的命令名、参数、返回形状、事件名、窗口标签、默认登录档、流程名和别名，和代码逐项对得上。

## 没覆盖的范围

- 三位评审员都没有运行任何东西，结论全部来自静态阅读。我只在真实桌面壳里量了第一条，其余没有另做实验。
- 深色和浅色下的实际观感，读代码确认不了。
- ChatGPT 接口的服务端行为、真实桌面端库的表结构，没有实测。
- 默认登录档被谁持有、它的命令行长什么样，没有核实。
