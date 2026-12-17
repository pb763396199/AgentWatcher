---
schema_version: "1"
protocol: "1.3.0"
artifact: "research"
artifact_id: "ar_15WFYK1EZY2Z6AMNPRJJ8Z388Z"
work_item_id: "wi_01M6620690000FWYDRRAZPYPYS"
created_at: "2026-10-30T09:24:44Z"
producer: "aes-research"
supersedes: null
dependencies:
  work_item_contract_digest: sha256:bc84473963909cdb66ade629374be2bf13840dc14d1572a6135eda45984a0950
  artifacts: []
result: "complete"
---
# 调查：ZCode app-server 协议（桌面通道）

2026-10-30 实测。调查方式：解包桌面端 app.asar（.tmp/zcode-asar/，341MB，含 out/host 的客户端协议实现）、反查 zcode.cjs 的方法注册表、用换行 JSON 直接对 app-server --stdio 做了七轮真机探测（.tmp/appserver-probe*.cjs，探针脚本保留可复跑）。结论已全部实测，除标注外。

## 传输层

- `ELECTRON_RUN_AS_NODE=1 ZCode.exe zcode.cjs app-server --stdio --surface desktop` 起进程，stdin/stdout 换行分隔 JSON。
- 请求 `{id:number, method:string, params:object}`；响应 `{id, result}` 或 `{id, error:{code,message,data}}`；通知 `{method, params}`（无 id）。
- 标准错误码：-32601 方法不存在、-32602 参数错误（data 是完整 Zod 报错，逐字段报，可当 schema 探针用）、-32004 会话未激活、-32003 服务器反向请求超时。
- 无 initialize 握手：连接即用，服务器启动时自发 `startup/storageState` 通知。

## 方法表（服务器注册，共 54 个，zode.cjs 反查）

session/create、session/resume、session/list、session/read、session/messages、session/events、session/subscribe、session/send、session/stop、session/fork、session/compact、session/goal、session/setMode、session/setModel、session/setThoughtLevel、session/subagents、session/usage、session/debug、session/cancelBackgroundTask、session/event（通知）；workspace/generateText、workspace/cancelGenerateText、workspace/hooks/trustGrant、workspace/readPresentation、workspace/updateDynamicWorkflowPolicy、workspace/updateInteractionPreferences、workspace/updateModelIoPreferences、workspace/updateOffPeakToolPolicy；interaction/requestPermission、interaction/requestUserInput、interaction/browserExecute、interaction/browserList、interaction/providerRuntimeHeadersCancelled、interaction/requestOfficialMcpAuthHeaders、interaction/requestProviderRuntimeHeaders；automation/*；provider/refreshRegistry、provider/testModelConnectivity、provider/updateAccountConfig。

## 发送一条消息的完整流程（实测走通）

1. `session/list {}` → 全部会话（含状态、工作区）。
2. `session/resume {sessionId}` → 触发两个服务器反向请求，全部应答后返回该会话完整消息历史（含每条消息的 model 三元组）。
3. 反向请求一：`session/requestRuntimePreferences {sessionId, scope:"runtime-materialization"}`，应答 schema（实测，字段全必填）：
   `{askUserQuestionAutoResolutionEnabled:boolean, nativeSearchEnhancementsEnabled:boolean, toolSearchMode:"off"|…, memoryEnabled:boolean, modelContextBudgetStrategy:"legacy"|"preflight-v1"}`
   注意：此 scope 的应答**不接受** modelSelection（报 unrecognized key）。
4. 反向请求二（send 时）：同方法 `scope:"user-execution"`，同样 schema（host 源码另允许 integratedTerminalShell 可选）。也不含模型——模型在 send 参数里。
5. 中途还会来 `interaction/requestOfficialMcpAuthHeaders {mcpKey:"image_search",…}`（图片搜索插件鉴权），不答不阻塞 resume。
6. `session/subscribe {sessionId, deliveryKind:"desktop-continuous"|"web-remote-replayable"}` → `{eventSeq, events}`。
7. `session/send {sessionId, content:string, modelSelection:{providerId,modelId}}` → `{accepted:true, stateRevision}`，随后 `session/event` 通知推送 turn 开始等事件流。
   - content 不是 text（实测 Zod 报错教出来的）。
   - modelSelection 从 `~/.zcode/cli/db/db.sqlite` 的 `model_usage` 表按该会话最近一行取 `provider_id/model_id/variant` 回显（本次：account:bigmodel-individual-coding-plan + GLM-5.3）。

## 实测结果

- 消息三次成功落入桌面创建的 GLM-5.3 会话（用户此前指定实测的 session_45ec…，09:00/09:04/09:18 三条「桌面通道OK」在库）——CLI 通道做不到的事，此通道做到了。
- 模型回合未观察到跑完：send 带 modelSelection 后 turn 46 启动（session/event executionStarted + pendingInput 事件），但一轮后无 assistant 消息、model_usage 无新行。未定位，两个候选：未应答的 officialMcpAuthHeaders 交互挂住了队列；或还需应答其他交互（permission/userInput）。下一轮实现时抓全事件流即可判定。
- 测试副作用：用户真实会话里多了三条探测消息，无法按消息删（协议只有 session/deleteSession 整会话删），已向用户说明。

## 对实现的直接指引

- 帧循环要处理三类入站：响应（id 匹配）、通知（session/event）、服务器请求（必须应答，否则 -32003 超时连坐）。
- runtime preferences 两 scope 同 schema；modelSelection 只进 send。
- 模型三元组读 model_usage 回显，凭据零接触。
- 探针脚本在旧任务工作区 .tmp/appserver-probe1-7.cjs，可复跑。
