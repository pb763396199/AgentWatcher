---
schema_version: "1"
protocol: "1.3.0"
artifact: "research"
artifact_id: "ar_59NDSYHFVNYMFB94TYRCNG8EXQ"
work_item_id: "wi_31ZXZFVB7QS7D1CY8JNAT79SG2"
created_at: "2026-12-14T08:25:58Z"
producer: "aes-research"
supersedes: null
dependencies:
  work_item_contract_digest: "sha256:ec1c45afad413e927abc57d552026c407c9a19ed86b388f2582e1d58a0adfadc"
  artifacts: []
result: "partial"
---
# Dot 的聊天记录在本机能读到什么

## 问题与停止条件

问题：用户截图里 Dot 发来的「可交互 3D 世界早报」这类聊天记录，AgentWatcher 只读本机的文件和数据库，能读到哪一步：清单、状态、正文、附件各在不在本机；不在本机的，有几条路能拿到。

停止条件：在本机把截图里那条对话认出来，量清它在每个落点留了什么，排除「正文其实在本机、只是没找到」的几种可能，列出拿到正文的做法并给出推荐。不改代码，不读 `~/.codex/auth.json`，不请求 ChatGPT 的云端接口，不把会话正文和账号标识抄进这份记录。

适用版本和上一份调查记录相同：桌面端是 Windows 包 `OpenAI.Codex`，版本 26.1209.5187.0。除单独注明外，数字是 2026-12-14 16:03 至 16:28 在本机量的，桌面端当时一直在运行。

## 结论

更正（2026-12-14 18:00）：用户看完这份记录后明确，要的是完整对话，下面第 9 条的建议作废。正文确实不在本机，但能用一个登录过 ChatGPT 的浏览器从网页内部读出来，编号也已经核对上。做法、读到了什么、读不到什么，见 `research/借浏览器登录档读 Dot 对话全文-research.md`。

1. 用户说的「dot」是桌面端里叫 Dot 的功能，依据是他发来的截图，标题栏是 Dot 的头像和名字。上一份调查记录里「「dot」指什么」一节是按点目录 `~/.codex` 写的，那一节已经加了更正。
2. 截图里那条对话在本机留了一条记录，在桌面端的会话目录里：`~/.codex/sqlite/codex.db` 的 `local_thread_catalog` 表，标题是「深度研究 3D世界早报」，2026-11-25 10:48 创建，2026-12-14 09:22 最后更新。我是凭标题和时间认的，没有第二处编号可以核对。
3. 这条记录只有标题、两个时间、编号、所属账号和一个状态字段。本机数据里没有哪一列写着「它属于 Dot」。
4. 正文和 HTML 附件不在本机。界面层的数据目录有 11298 个读得了的文件、共 973 MB，按会话编号和正文片段搜，两种编码各搜一遍，一处都没有。
5. 本机只有一份早报文件，是用户 11 月 30 日 09:23 自己点下载按钮存下的。
6. 这篇早报没有在这台电脑上跑过：线程索引里没有 Dot 发起的本机会话。
7. 只靠本机数据，AgentWatcher 能列出云端对话、知道每条什么时候更新过。桌面端还给每条对话记了一列状态，此刻 76 条全是空值，没见过它有值的样子。AgentWatcher 拿不到的是悬浮预览里的正文和接续导出里的正文。
8. 「分不出哪些云端对话是 Dot 的」在默认设置下不构成问题：近 7 天更新过的云端对话只有截图里这一条。
9. 要拿正文有几条路，见「拿到正文的做法」一节。我建议这一轮不拿正文，把清单和状态接进来，正文由用户点卡片跳回桌面端去看。

## 看了哪些地方

| 看了什么 | 它是什么 | 怎么看的 | 时间 |
| --- | --- | --- | --- |
| `~/.codex/sqlite/codex.db` | 桌面端的会话目录 | 用 Python 自带的 SQLite 只读打开，按标题找记录、逐列看值，数云端对话和状态字段 | 16:03、16:17、16:27 |
| `%APPDATA%\Codex` 整个目录 | 桌面端的界面层数据：缓存、本地存储、下载记录、诊断日志 | 按字节搜会话编号和正文片段，UTF-8 和 UTF-16 两种编码各搜一遍 | 16:05 至 16:12 |
| `%APPDATA%\Codex\web\Codex\Default\Cache\Cache_Data` | 界面层的网页缓存 | 数文件，对读得了的条目文件逐个偏移试解压 | 16:24、16:27 |
| `%LOCALAPPDATA%\Packages\OpenAI.Codex_2p2nqsd0c76g0` 等四个包目录 | 安装包自己的数据目录 | 列目录和大小 | 16:07 |
| `%LOCALAPPDATA%\Codex\Logs` | 桌面端的运行日志 | 搜会话编号、标题、Dot 的内部代号 | 16:21 |
| `~/.codex/.codex-global-state.json` | 桌面端主进程的状态文件 | 列键名、条数、时间范围，拿里面的编号和会话目录比 | 16:09 至 16:14 |
| `~/.codex/state_5.sqlite` | 本机会话的索引库 | 查有没有 Dot 发起、在本机跑的会话 | 16:16 |
| `app\resources\app.asar`、`webview.asar` | 桌面端的主程序包和界面程序包 | 按字节搜关键字，读前后文 | 16:10、16:11 |
| `C:\Users\YUMEI\Downloads` | 用户的下载目录 | 按文件名列名字、大小、时间，没有打开文件 | 16:14 |

没有看的：`~/.codex/auth.json`（凭据，任务约束不许读）；`%LOCALAPPDATA%\OpenAI\Codex`（773 MB，里面是 `bin` 和 `runtimes` 两个程序文件目录）。

数据库都是用 `file:<路径>?mode=ro` 只读打开的，桌面端一直在运行，没有出现被锁的情况。按字节搜用的脚本放在主检出的 `.tmp\chatgpt-desktop-research\`，那个目录不进 Git，搜法写在「怎么复算」里。

## 截图里那条对话在本机留下了什么

### 会话目录里的那条记录

查到的，16:03：

| 列 | 值 |
| --- | --- |
| `thread_id` | `6b064c8a-e870-83ec-8941-29458d11b5fc` |
| `display_title` | 深度研究 3D世界早报 |
| `source_created_at` | 2026-11-25 10:48:43 |
| `source_recency_at` | 2026-12-14 09:22:08 |
| 账号类型（`local_thread_catalog_hosts.host_kind`） | `chatgpt` |
| `conversation_origin`、`project_id`、`thread_source`、`source_detail`、`cwd` | 空 |
| `chatgpt_async_status` | 空 |

认出它的依据：标题和截图里的「可交互 3d世界早报」说的是同一件事；更新时间 09:22 在截图里那条「今天 9:18」的消息之后 4 分钟。

没有第二处编号可以核对。状态文件里 Dot 档案的消息房间编号是 32 位的另一种写法，所属账号也和这条记录不同（16:13）。诊断日志里桌面端在 16:18:35 调过一次「按线程编号查它属于哪个 Dot」，查的是另一条本机会话（16:22）。

会话目录里云端对话的整体情况，查到的，16:17 和 16:27：

| 量什么 | 数量 |
| --- | --- |
| 表里全部行 | 167 |
| 其中账号类型是 `chatgpt` 的行 | 76，分属 4 个账号 |
| 这些行里 `chatgpt_async_status` 有值的 | 0 |
| 近 1 天、7 天、14 天、30 天更新过的 | 1、1、6、15 |
| 标题是空的 | 0 |

同一个账号下另有 5 条标题带「深度研究」和「尽调」的记录，在 2026-12-01 12:10:23 至 12:12:23 之间先后创建，各自持续 3 到 5 分钟。

### 清单、状态、正文、附件各在不在本机

| 东西 | 在不在本机 | 出处 |
| --- | --- | --- |
| 清单：标题、创建和更新时间、编号 | 在 | 会话目录的 `local_thread_catalog` 表 |
| 状态：是不是在生成、有没有未读 | 有一列，此刻全是空值 | `chatgpt_async_status`，取值含义见上一份调查记录 |
| 「这条属于 Dot」的标记 | 没有 | 这条记录的 20 列逐列看过 |
| 聊天正文 | 不在 | 下面「怎么排除正文在本机的」 |
| HTML 附件 | 只有一份 | `C:\Users\YUMEI\Downloads\可交互3D世界早报-2026-11-30.html`，190 KB，2026-11-30 09:23 |
| 这篇早报在本机的执行记录 | 没有 | 线程索引里 `source` 或 `thread_source` 含 chatgpt、aeon、dot、tbo 的行是 0（16:16） |

### 怎么排除正文在本机的

查到的，逐处：

1. 界面层数据目录 `%APPDATA%\Codex`。会话编号 0 处；`/dots/`、`messaging-room`、`backend-api/conversation` 这三个地址片段 0 处；截图里早报正文的一句英文「Point Tracks」0 处。标题「3D世界早报」有 19 处，都在下载记录里（`web\Codex\Default\History` 6 处，`web\Codex\Default\shared_proto_db\000003.log` 13 处），记的是用户下载过的三个文件名。
2. 网页缓存 `Default\Cache\Cache_Data`。缓存索引和四个数据块文件共约 6 MB，被桌面端占着读不了。单个条目另存的文件有 6 个、共 0.37 MB，都读了：原样没有命中，逐个偏移试 gzip 和 zlib 解压，都解不出东西。
3. 上一份调查记录量过：76 条云端对话的编号，在线程索引、整理库、原始记录文件里都是 0 条。
4. 状态文件 `~/.codex/.codex-global-state.json`。里面有 Dot 的档案和产出记录，都不属于这条对话：三份档案的账号和它不同，最晚一份改于 2026-11-16；两份产出记录共 199 条，时间从 2026-09-30 到 2026-11-15，文件名里没有「早报」。未读表只记了本机会话的 38 个编号。
5. 运行日志 `%LOCALAPPDATA%\Codex\Logs`。38 个文件、59.1 MB，从 2026-11-30 到今天。会话编号 0 行，标题 0 行。带 Dot 内部代号的有 22 行，抽看的 4 行都是「Your dot was not found」这类请求失败的告警。
6. 安装包自己的数据目录 `%LOCALAPPDATA%\Packages\OpenAI.Codex_2p2nqsd0c76g0`。除了设置文件没有别的数据。

## 桌面端自己怎么拿到这些数据

查到的，来自两个程序包和诊断日志：

- 界面程序打开和 Dot 的对话时，先请求云端接口 `POST /tbo/{tbo_id}/messaging-room`，拿到消息房间的编号（`webview.asar`，16:11）。
- 一条对话是不是在生成、有没有未读，是云端推给界面程序的事件，事件名 `conversation_async_status`（`webview.asar`，16:11）。
- 主进程把它收到的消息里的 `thread_id`、`project_id`、`conversation_origin`、`chatgpt_async_status` 逐项写进会话目录的行里（`app.asar`，16:11）。
- 主进程自己带着用户的登录请求云端。今天 16:11 至 16:18 的诊断日志 `web\Codex\sentry\scope_v3.json` 里记着它调过 `/backend-api/tbo`（Dot 的清单）、`/backend-api/tbo/by-thread/<线程编号>`（某条对话属于哪个 Dot）和 `/backend-api/messaging/rooms/<房间编号>/live`（16:20）。

## 据此推断的

1. 截图里那条对话就是会话目录里那条记录。依据是标题和时间两处对得上，没有别的记录和截图相符。编号没有核对，留一成把握给「它们是两条不同的对话」。
2. 它可能是 Dot 派生出来的一条任务线程，和 Dot 聊天的那个窗口本身可能是另一条记录。依据是同一个账号下那 5 条在两分钟里并行创建、各跑几分钟的「深度研究」记录，看着像一次任务派生出来的几个子任务。本机数据分不出这两种。
3. 正文每次都是桌面端现取的，取完不落盘。依据是本机每一处都没有正文，而桌面端能把它显示出来。
4. 读不了的那 6 MB 缓存文件里不会有一篇早报。依据是 Chromium 这套缓存格式规定，单个条目超过 4 KB 就另存成单独的文件，这种文件只有 6 个，都读过。格式规定来自我对 Chromium 的了解，没有在本机核对。
5. 桌面端关着时会话目录不更新。依据是这个库只有桌面端主进程在写。没有试。

## 还不清楚、没试的

1. `chatgpt_async_status` 没见过有值的样子。Dot 生成早报的那几分钟里它会不会变成「生成中」，Dot 发完、用户没看时会不会变成「有未读」，要等一次真实的发生再量。上一份调查记录里的取值含义是从程序包读的，「有未读」对应 4 那一条是推断。
2. 跳转地址没试。`https://chatgpt.com/c/<编号>` 和 `https://chatgpt.com/dots/<编号>` 在这台机器上由桌面端还是浏览器打开，试的时候会抢走用户正开着的窗口，所以留给用户决定何时试。
3. 缓存里那 6 个条目文件只试了 gzip 和 zlib 两种压缩，没有试 br。按上面推断的第 4 条，这件事不影响结论。
4. 状态文件能不能当 Dot 的活动信号。它里面每个 Dot 有一个「最近活动时间」，但只覆盖别的账号，最晚停在 2026-11-16。换账号登录桌面端后它会不会更新，没试。

## 拿到正文的做法

| 做法 | 怎么做 | 代价 | 结论 |
| --- | --- | --- | --- |
| 什么都不做 | 保持现状 | Dot 发了新东西，要自己打开桌面端才看得到 | 不选。用户点名要把 Dot 的记录纳入监控 |
| 只读会话目录 | 按上一份调查记录的做法二：读 `local_thread_catalog` 里账号类型是 `chatgpt` 的行，标题和时间给卡片，状态看 `chatgpt_async_status` | 没有正文预览、用量和接续导出；桌面端关着时不更新；账号标识不能外露 | 推荐。改动和加一个 Antigravity 相当，只读本机文件就能做，不碰用户的登录 |
| 用登录凭据调 ChatGPT 的接口 | 读 `~/.codex/auth.json` 里的访问令牌，请求 `/backend-api/tbo`、`/backend-api/tbo/by-thread/<编号>` 和对话正文的接口 | 要读用户的凭据；接口没有文档，桌面端一升级就可能失效；请求都记在用户账号上；和本任务「不读 `auth.json`」冲突 | 不选，除非用户明确要悬浮预览里有正文 |
| 读 Dot 的归档 | 截图里 Dot 自己说「图文早报已归档到飞书」。经飞书开放平台读归档后的文档 | 只对有归档的产出成立；要用户授权一个飞书应用；拿到的是产出物，聊天记录拿不到 | 用户要的是早报文件本身时再考虑 |
| 用户手动导出 | 在桌面端点附件的下载按钮，或用 ChatGPT 的数据导出 | 每次都要人动手 | 兜底，不进 AgentWatcher |

推荐「只读会话目录」的理由：用户要的是知道 Dot 什么时候发了东西，清单和更新时间够用。拿正文的三条路都要用户交出凭据或授权，换来的只有悬浮预览里的几段文字。

## 怎么复算

在会话目录里找出这条记录。库是 `~/.codex/sqlite/codex.db`，用只读方式打开：

```sql
select display_title, source_recency_at, chatgpt_async_status, conversation_origin
from local_thread_catalog
where thread_id = '6b064c8a-e870-83ec-8941-29458d11b5fc';
```

列出全部云端对话，按更新时间倒排：

```sql
select c.display_title,
       datetime(c.source_recency_at, 'unixepoch', 'localtime') as updated,
       c.chatgpt_async_status
from local_thread_catalog c
join local_thread_catalog_hosts h on h.host_id = c.host_id
where h.host_kind = 'chatgpt'
order by c.source_recency_at desc;
```

在界面层数据目录里搜：对 `%APPDATA%\Codex` 下每个文件按字节找会话编号、`/dots/`、`messaging-room` 和标题里的字，UTF-8 和 UTF-16 各找一遍。上一份调查记录用的搜法相同，只是关键字不同。
