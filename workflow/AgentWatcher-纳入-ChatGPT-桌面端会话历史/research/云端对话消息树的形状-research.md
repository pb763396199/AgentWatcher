---
schema_version: "1"
protocol: "1.3.0"
artifact: research
artifact_id: "ar_2VXBT5Y5ZZA889G3FKPAA3GSE8"
work_item_id: "wi_31ZXZFVB7QS7D1CY8JNAT79SG2"
created_at: "2026-12-14T11:40:56Z"
producer: "aes-research"
supersedes: null
dependencies:
  work_item_contract_digest: "sha256:ec1c45afad413e927abc57d552026c407c9a19ed86b388f2582e1d58a0adfadc"
  artifacts: []
result: "complete"
---
# 调查：云端对话消息树的形状

## 问题与停止条件

问题：设计里定了一条显示规则，只显示从 `current_node` 沿父节点回到根这一条链上的消息，链外的不显示。这条规则是按 ChatGPT 消息树的通常形状写的，没有在真实数据上量过。要查清四件事：那条 Dot 对话的 122 条消息是不是都在这条链上；一轮里的思考摘要、代码调用、工具结果是首尾相接还是并列的兄弟节点；每类消息的正文放在哪个字段；被审核拦掉的那条在数据里长什么样。

停止条件：用只数条数、只看字段名的探针读一次真实对话，四个问题都有数字。不改 AgentWatcher 的代码。

边界和《借浏览器登录档读 Dot 对话全文》那份调查记录一样：只发读取请求，访问令牌只在网页内部用，不回传、不打印、不落盘。两个探针都不输出正文、标题和账号标识。

适用版本：本机 Chrome 是 159.0.8154.58。时间是 2026-12-14 19:38 和 19:40，两次探针各读了一次同一条对话。

## 结论

1. 122 条带消息的节点全部在当前分支上。链外是 0 条，有不止一个子节点的节点是 0 个。设计的显示规则对这条对话一条不落。
2. 一轮里的思考摘要、推理概要、代码调用、工具结果、最终回复是首尾相接的，每条消息的父节点就是上一条。
3. 每类消息的正文位置量清了，见下面的表。计划里原先按「取条目里所有字符串值」写的通用规则，可以换成确定的字段名。
4. 被审核拦掉的那条回复，正文是一个空字符串，顶层 `moderation_results` 用 `message_id` 指着它。

## 量到的

| 东西 | 数字 |
| --- | --- |
| `mapping` 里的节点 | 123 个，其中 122 个带 `message`，1 个是根节点 |
| 角色 | 用户 21，模型 81，工具 20 |
| 从 `current_node` 走到根 | 123 个节点，全表都在这条链上 |
| 链上按类型 | 用户文本 21，模型思考摘要 20，模型推理概要 20，模型代码 20，工具代码 20，模型最终回复 21 |
| 带 `widget_state` 的消息 | 20 条，都是工具消息，都在链上 |

每类消息的正文放在哪，查到的：

| 消息 | 字段 | 形状 |
| --- | --- | --- |
| 用户消息 | `message.content.parts` | 1 个字符串，250 到 1951 字 |
| 模型最终回复 | `message.content.parts`，`message.channel` 是 `final` | 1 个字符串，有 1 条是空字符串 |
| 思考摘要 | `message.content.thoughts[]` 每一项的 `summary` | 每条消息 1 项，`summary` 13 到 55 字，`content` 是空字符串，`finished` 都是真 |
| 推理概要 | `message.content.content` | 字符串，13 到 14 字。没有 `recaps` 数组 |
| 模型的代码消息 | `message.content.language`、`message.content.text` | `language` 是 `python3`。`text` 是 JSON 字符串，键是 `args`（里面只有 `user_query`）和 `path`，长 1117 到 5197 字 |
| 工具结果 | `message.content.language`、`message.content.text`、`message.metadata.chatgpt_sdk.widget_state` | `language` 是 `json`，`text` 只有 2 个字符。早报正文在 `widget_state` 里，和 `text` 不是同一个东西 |
| `widget_state` | 一段 JSON 字符串 | 顶层有 `plan`、`report_message`、`status`。`plan.steps[]` 每步有 `id`、`text`、`status`、`reason`，每份 4 到 5 步，20 份都有 `plan.title`。`report_message.content.parts` 是 1 个字符串，20 份合计 113,660 字。来源在 `report_message.metadata.search_result_groups[].entries[]`，每条带 `title`、`url`、`snippet`，一份 0 到 82 条 |
| 时间 | `message.create_time` | 数字，秒，带小数 |
| 消息的编号 | `message.id` | 每条消息都有 |
| 审核 | 顶层 `moderation_results[]` | 1 条，键是 `blocked`、`flagged`、`message_id`、`should_disable_conversation` 等。`blocked` 为真，另两个为假。`message_id` 在 `mapping` 里找得到，是一条模型最终回复，正文 0 字 |

## 据此推断的

1. 别的云端对话也是这个形状。依据是消息树由 ChatGPT 统一生成，这条对话没有用编辑或重新生成。没有逐条量。
2. 编辑过或重新生成过的对话会有分叉，被换掉的那一支挂在同一个父节点下。设计的规则对这种对话只显示保留的那一支。没有拿真实样本试过。

## 还不清楚、没试的

1. 有分叉的对话长什么样，链外节点怎么排，`current_node` 指向哪一支。
2. 图片和附件类内容在 `parts` 里是不是对象。这条对话的 `parts` 全是字符串。
3. 研究做到一半的 `widget_state` 长什么样。这条对话 20 份的状态都是 `completed`。

## 怎么复算

前提和《借浏览器登录档读 Dot 对话全文》相同：`C:\Users\YUMEI\.oracle\browser-profile` 里的 ChatGPT 登录有效，没有 Chrome 窗口开着它。两个脚本只用 Node 自带的功能，不开可见窗口，各读一次，几秒结束：

```powershell
node "<任务目录>\mockups\inspect-chatgpt-branch-chain.mjs" 6b064c8a-e870-83ec-8941-29458d11b5fc
node "<任务目录>\mockups\inspect-chatgpt-field-shapes.mjs" 6b064c8a-e870-83ec-8941-29458d11b5fc
```
