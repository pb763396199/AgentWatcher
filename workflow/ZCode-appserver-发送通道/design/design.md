---
schema_version: "1"
protocol: "1.3.0"
artifact: "design"
artifact_id: "ar_01M6629P6P0005EWW5EKJ4B2RK"
work_item_id: "wi_01M6620690000FWYDRRAZPYPYS"
created_at: "2026-10-30T10:00:00Z"
producer: "aes-brainstorm"
supersedes: null
dependencies:
  work_item_contract_digest: sha256:bc84473963909cdb66ade629374be2bf13840dc14d1572a6135eda45984a0950
  artifacts:
    - artifact_id: "ar_15WFYK1EZY2Z6AMNPRJJ8Z388Z"
      digest: sha256:f07aeed1fb177c97e31bd9879574b1b127fdb22687d819d031f2dcaa5f534253
      locator: "research/appserver-protocol-research.md"
result: "accepted"
---
# 设计：ZCode app-server 发送通道

对着调查记录（appserver-protocol-research，协议全实测）做。用户已拍板方向，设计直接 accepted。

## 定了什么

1. **分支叠放**：本任务要改造的 `send_zcode_message` 在建议任务（38rcwjdf）的分支上，还没合入 dev。任务分支起点从 dev 重置到建议分支顶端（899b948），合并顺序定为建议任务先合、本任务随后 rebase 合入。两个任务同一文件的时间线由此明确。
2. **客户端形态**：lib.rs 里一个阻塞式 stdio 客户端。读线程逐行分派三类入站——响应（按 id 唤醒等待者）、通知（只记最后一个 turn 事件）、服务器反向请求（必须应答，否则 -32003 连坐）。
   - `session/requestRuntimePreferences` 两个 scope 按实测 schema 自动应答（toolSearchMode:"off"、memoryEnabled:false、nativeSearchEnhancementsEnabled:false、askUserQuestionAutoResolutionEnabled:false、modelContextBudgetStrategy:"legacy"）。
   - `interaction/requestOfficialMcpAuthHeaders` 等鉴权交互：以 JSON-RPC error 应答（unsupported），探测中它不阻塞 resume，若阻塞模型回合则由错误路径暴露。
   - 其余未知反向请求一律 error 应答，日志记录方法名。
3. **发送流程**：spawn → `session/resume`（拿历史确认会话活着）→ `session/subscribe`（desktop-continuous）→ `session/send {sessionId, content, modelSelection}`。modelSelection 从 model_usage 表读该会话最近一行的 provider_id/model_id/variant 回显，缺行时省略该字段（交给会话默认）。
4. **成功判据与超时**：`accepted:true` 加收到 turn 启动事件即算发送成功并返回；模型整轮不在命令里等（一轮可达数分钟），状态流转交给既有扫描。全程 90 秒超时，进程用后即杀。
5. **通道选择**：`send_zcode_message` 默认 app-server；spawn 或 resume 失败时降级 CLI resume 通道，错误信息注明实际所用通道。建议生成的 scratch 会话维持 CLI（无阻塞，不引入连接复用复杂度，调查记录已记评估）。

## 边界与失败场景

| 场景 | 行为 |
| --- | --- |
| ZCode 未装（无 zcode:// 协议） | 直接走不到 spawn，报既有「未找到 ZCode 桌面版」 |
| resume 报 Session is not active 重试仍失败 | 降级 CLI 通道 |
| 反向请求 15 秒未答（-32003 连坐） | 读线程秒级自动应答，正常不触达 |
| send 后无 turn 事件 | 90 秒超时报错，进程清理 |
| model_usage 无该会话行 | send 不带 modelSelection，行为交会话默认，日志记录 |

## 影响面

- `src-tauri/src/lib.rs`：新增 app-server 客户端约三百行（含测试）；`send_zcode_message` 改为双通道调度约三十行。其他代码零接触。
- 无新依赖（进程与 JSON 已有设施齐备）。
- 复算：`grep -c "fn send_zcode_message" src-tauri/src/lib.rs`（1 处）；`grep -c "appserver" src-tauri/src/lib.rs`（新增前 0）。

## 未决问题

模型回合未跑完的根因（疑 MCP 鉴权交互）——实现后真机验证时用事件流定位，若确需应答鉴权头，加一个显式应答策略再议。
