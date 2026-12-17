---
schema_version: "1"
protocol: "1.3.0"
artifact: research
artifact_id: "ar_5FNVSXQZVZBEQJMKYXYQPMXHJC"
work_item_id: "wi_31ZXZFVB7QS7D1CY8JNAT79SG2"
created_at: "2026-12-14T09:03:18Z"
producer: "aes-research"
supersedes: null
dependencies:
  work_item_contract_digest: "sha256:ec1c45afad413e927abc57d552026c407c9a19ed86b388f2582e1d58a0adfadc"
  artifacts: []
result: "complete"
---
# 借浏览器登录档读 Dot 对话全文

## 问题与停止条件

问题：用户要看 Dot 对话的完整记录，提出借用「让 agent 通过网页端 ChatGPT 干活」的那个技能的路子。要查清三件事：那个技能是哪个，它怎么连到 ChatGPT 的登录态，同一条路能不能把 Dot 的对话全文读出来。

停止条件：找到技能并读懂它的连接方式；在本机实测一次，量出能读到什么；遇到要用户动手的阻碍，写清楚要用户做什么。不改 AgentWatcher 的代码，探针脚本放在任务目录的 `mockups/` 下。

和前两份调查记录不同的一点：这一轮按用户的要求用浏览器去读 ChatGPT。守住的边界写在了任务的强约束里：只走用户自己登录的浏览器，不读 `~/.codex/auth.json`，不读、不复制登录档里的 Cookie，登录令牌只在网页内部用，脚本不回传、不打印、不落盘；全程只发读取请求，不往任何对话里发消息。

适用版本：本机 Chrome 是 159.0.8154.58；浏览器自动化用的是仓库里已有的 `playwright-core` 1.60.0。时间是 2026-12-14 16:40 至 17:55，实测数字量于 17:40 之后，那时登录已经有效。

## 结论

1. 用户说的技能是 `oracle`，一个开源命令行工具，本机装过。它的路子是：一个专门登录过 ChatGPT 的 Chrome 登录档，加上 Chrome 的调试协议。
2. 借这条路能读到 Dot 对话的完整记录。实测在登录有效的网页内部请求对话接口，一次拿回约 1.46 MB、122 条消息，用时 3.5 秒。
3. 每天的早报正文也在，挂在 20 条工具结果上，合计约 11.4 万字，另带研究计划和来源清单。
4. 读不到的有两样。一样是被安全审核拦掉的消息：今天那条回复的正文是空的，当天的早报也不在数据里。另一样是成品 HTML 文件：它没有存成文件，是 ChatGPT 小组件现画的。
5. `oracle` 没有「导出一条已有对话」的命令，命令本身现在也跑不起来，npm 里对应的包目录没有了。这次借用的只有它的登录档。
6. 这条路要用户先登录。登录档里的旧登录过期了，用户 17:04 重新登录，会话到 2027-03-14 过期。给人登录的窗口不能带自动化标记，所以探针之前先用普通窗口开了一次。
7. 用到的接口都没有文档，ChatGPT 一改版就可能失效。

## 那个技能是什么

查到的：

| 东西 | 在哪 | 状态 |
| --- | --- | --- |
| 技能说明 | `C:\Users\YUMEI\.zcode\skills\oracle\SKILL.md`，`C:\Users\YUMEI\.codex\skills\oracle\SKILL.md` | 两处一样，96 行，改于 2026-09-14 |
| 源码副本 | `C:\Users\YUMEI\Documents\Codex\2026-09-14\https-mp-weixin-qq-com-s-2\work\oracle-source\` | 包名 `@steipete/oracle`，版本 0.20.2 |
| 命令 | `%APPDATA%\npm\oracle.cmd` | 入口脚本在；包目录 `%APPDATA%\npm\node_modules\@steipete\oracle` 不在，执行报找不到模块 |
| 设置 | `C:\Users\YUMEI\.oracle\config.json` | 引擎 browser，模型 gpt-5.5，人工登录模式，登录档在 `C:\Users\YUMEI\.oracle\browser-profile` |
| 登录档 | `C:\Users\YUMEI\.oracle\browser-profile` | 2026-09-14 建，今天重新登录后仍在用 |
| 它存下的运行记录 | `C:\Users\YUMEI\.oracle\sessions` | 24 项，2026-09-14 至 2026-11-09 14:21，其中一项名字带 `gpt6pro` |
| Codex 里的登记 | `~/.codex/config.toml` 的 `[mcp_servers.oracle]` | 命令 `oracle-mcp`，引擎 browser |

技能说明里写的用法：把它当「第二个模型的评审」。给它一个问题和最小的文件集合，它在 ChatGPT 网页上提问，等回答出来，把回答读回来当建议，代码改动仍由原来的 agent 做。

## 它怎么连到 ChatGPT 的登录态

查到的，来自源码副本的 `docs/browser-mode.md` 和 `src/browser/`：

- 人工登录模式下，它启动一个看得见的 Chrome 窗口，用户数据目录指向 `~/.oracle/browser-profile`。用户在这个窗口里登录 ChatGPT 一次，之后的运行都用这个登录档。
- 它通过 Chrome 的调试协议操作这个窗口。
- 它靠网页上的标记找对话：一轮对话是 `article[data-testid^="conversation-turn"]`，角色写在 `data-message-author-role` 里；对话编号从网址的 `/c/<编号>` 里取。
- 它的「续聊」功能会重新打开一条已有对话的网址，核对之前的轮次，再提交新的提问。

没有的：它的文档和源码里没有「把一条已有对话完整导出」的命令。它存的 `transcript.md` 只有自己发起的那次提问、最后一条回答和对话网址。

## 实测读到了什么

查到的，探针是任务目录 `mockups/` 下的脚本，只发读取请求：

| 东西 | 读没读到 | 怎么读的 | 数量 |
| --- | --- | --- | --- |
| 这个登录当前用的账号 | 读到 | `/backend-api/accounts/check/v4-2023-04-27` 的 `account_ordering` | 1 个，就是这条 Dot 对话所属的账号 |
| 登录有效期 | 读到 | `/api/auth/session` 的 `expires` | 2027-03-14 |
| 账号下的 Dot | 读到 | `GET /backend-api/tbo` | 1 个，主 Dot，状态 active |
| 对话清单 | 读到 | `GET /backend-api/conversations?offset=0&limit=28&order=updated` | 7 条，带标题、时间、状态 |
| 单条对话 | 读到 | `GET /backend-api/conversation/<编号>` | 200，1,457,484 字节，3.5 秒 |
| 消息 | 读到 | 返回数据的 `mapping` | 122 条：用户 21，模型 81，工具 20 |
| 每天的早报正文 | 读到 | 工具结果的 `metadata.chatgpt_sdk.widget_state` | 20 份，一份 336 到 9120 字，合计 113,660 字 |
| 研究计划和来源 | 读到 | 同上 | 计划一份 4 到 5 步，来源一份 0 到 82 条 |
| 思考摘要、代码调用 | 读到 | 模型消息里 `content_type` 是 `thoughts`、`code` 的 | 各 20 条 |
| 模型的最终回复 | 读到，有 1 条是空的 | 模型消息里 `content_type` 是 `text` 的 | 21 条，共 2,523 字 |
| 网页打开这条对话 | 能 | `https://chatgpt.com/c/<编号>` | 标题对得上，消息逐条渲染 |
| 被安全审核拦掉的消息 | 读不到 | 顶层 `moderation_results` 标了 1 条 | 2026-12-14 的那条回复，正文 0 字 |
| 成品 HTML 文件 | 读不到 | 指针是固定名字 `internal://deep-research` | 网页现取模板，再按小组件状态画出来 |
| 这条对话属于哪个 Dot | 读不到 | `GET /backend-api/tbo/by-thread/<编号>` | 404 |

编号层面对上了：接口返回的创建时间 2026-11-25 10:48:43 和更新时间 2026-12-14 09:22:08，和会话目录里那条记录一模一样。上一份调查记录里「凭标题和时间认的，没有第二处编号可以核对」这一条可以放下了。

这条对话是怎么组成的，查到的：一天一轮，20 天一个形态。一轮是：一条很长的用户消息（21 条合计 25,057 字），模型一段思考摘要，一次 Python 代码调用，一个工具结果，一句简短的最终回复。早报挂在那个工具结果上。

早报的存放形式，查到的：工具结果的 `metadata.chatgpt_sdk` 里有一个 `widget_state`，是一段 JSON 字符串，一份 2 万到 10 万字符。顶层字段有 `plan`、`report_message`、`status`、`step_statuses_by_plan`。`report_message` 里有报告正文（`content.parts`）和来源清单（`metadata.search_result_groups`，每条来源带标题、网址、摘录）。20 份的状态都是 `completed`。

产品里怎么读，查到的（18:20，原型 `mockups/read-chatgpt-conversation-cdp.mjs`）：不借任何自动化库也读得到。启动 Chrome 时带上登录档、调试端口和「无窗口」参数，通过调试协议开一个标签页停在 ChatGPT 首页，让网页自己带着登录去请求对话接口。无窗口时各步用时：调试端口就绪 0.4 秒，首页加载完 3.9 秒，对话读完 8.2 秒，其中接口本身 3.4 秒。读到的条数和上面一样。

两个实现上要注意的点，查到的：

- 读完要主动发关闭命令。原型里只断开连接时，Chrome 过了 10 秒还没有退出，是原型结束进程才退的。改成向浏览器本身发关闭命令后，0.3 秒就退了，整次读取含收尾共 4.9 秒。
- 登录档被别的 Chrome 窗口开着时读不了。Chrome 一个用户数据目录同时只让一个进程用。

可以更快，查到的（18:30，同一个原型换了落地页）：标签页不停在 ChatGPT 首页，停在同一个域名下一个很轻的页面上，网页照样带着登录去请求。这样读到对话是 4.2 秒，其中接口 2.5 秒；停在首页时量到过 8.2 秒和 16.2 秒两次。

检查登录要多久，查到的（18:30）：同一个办法对一个全新的、没登录过的登录档跑，1.0 秒就返回「没登录」。判断依据是网页里的会话接口给不给访问令牌。登录过期是另一种样子：第一次实测时有过期的情况，会话接口还给用户，但带令牌的请求回 401。

## 据此推断的

1. 这些用户消息像定时任务发的。依据是网页上看到的一条开头是「深度研究 启动独立《可交互 3D 世界早报｜2026-12-12》原生 Deep Research…」，每天的条数和时间都整齐。是哪个定时任务发的，没有查。
2. 网页版和桌面端对被拦的那条显示不一样。依据是两张截图：网页显示「出于安全原因，无法显示此内容」，桌面端显示的是带 HTML 的卡片。桌面端大概是赶在拦截之前显示的。
3. 早报的 HTML 能从小组件状态重新生成。依据是 ChatGPT 自己也是拿这份状态画的。没有试。
4. 别的云端对话能用同样的办法读。依据是清单接口和单条对话接口都是按账号和编号走的，不带这条对话专用的东西。没有逐条试。

## 还不清楚、没试的

1. 特别长的对话，接口会不会分批给。这条 1.46 MB 是一次给全的。
2. 另外的账号。这个登录档登的是 Dot 所在的账号。会话目录里另外 3 个账号的云端对话要读，得在登录档里切换账号或换账号登录，没试。
3. 登录多久失效一次。这次拿到的是 3 个月。上一次从 9 月 14 日撑到至少 11 月 9 日，之后哪天失效的没有记录。
4. 请求多密会被挡。探针前后请求了十来次，没有被挡。
5. 图片和别的文件怎么取。网页取文件用的是 `/backend-api/estuary/content?id=…`，没有试。
6. 今天（2026-12-14）的早报拿不回来。它和被拦的那条回复是同一轮，数据里没有这一天的工具结果。

## 交给设计的事

1. AgentWatcher 要有一个登录过 ChatGPT 的浏览器环境。实测用的是外部 Chrome 加 oracle 的登录档；换成 AgentWatcher 自带的网页窗口加专用登录档行不行，要在设计里比。
2. 读一条对话只要一次请求，数据量在 1.5 MB 上下，适合等用户点开再读，不适合每条会话轮询。
3. 预览要自己解析消息：文字、思考摘要、代码调用、小组件状态各在不同的字段里。
4. 被安全审核拦掉的消息，事后读是空的。要想留全，得在它生成后不久就读一次。

## 怎么复算

前提：`C:\Users\YUMEI\.oracle\browser-profile` 这个登录档里的 ChatGPT 登录有效，并且没有 Chrome 窗口正开着它。登录过期时先跑第一条，在弹出的窗口里登录，登完关掉窗口再跑后面几条。

```powershell
node "<任务目录>\mockups\read-chatgpt-conversation.mjs --open-login"
node "<任务目录>\mockups\read-chatgpt-conversation.mjs" 6b064c8a-e870-83ec-8941-29458d11b5fc
node "<任务目录>\mockups\inspect-chatgpt-conversation.mjs" 6b064c8a-e870-83ec-8941-29458d11b5fc
node "<任务目录>\mockups\inspect-chatgpt-conversation-deep.mjs" 6b064c8a-e870-83ec-8941-29458d11b5fc
node "<任务目录>\mockups\inspect-chatgpt-conversation-files.mjs" 6b064c8a-e870-83ec-8941-29458d11b5fc
node "<任务目录>\mockups\inspect-chatgpt-widget-data.mjs" 6b064c8a-e870-83ec-8941-29458d11b5fc
```

前五个脚本要在装了 `playwright-core` 的仓库里跑，脚本里写的是主检出 `F:\AiProject\AgentWatcher\node_modules` 的路径。每个会开一个 Chrome 窗口，几十秒后自己关。最后一个只用 Node 自带的功能，不开窗口：

```powershell
node "<任务目录>\mockups\read-chatgpt-conversation-cdp.mjs" 6b064c8a-e870-83ec-8941-29458d11b5fc
```