---
schema_version: "1"
protocol: "1.3.0"
artifact: "plan"
artifact_id: "ar_01M6629P8V00006TQCJ3TCF7H5"
work_item_id: "wi_01M6620690000FWYDRRAZPYPYS"
created_at: "2026-10-30T10:05:00Z"
producer: "aes-plan"
supersedes: null
dependencies:
  work_item_contract_digest: sha256:bc84473963909cdb66ade629374be2bf13840dc14d1572a6135eda45984a0950
  artifacts:
    - artifact_id: "ar_01M6629P6P0005EWW5EKJ4B2RK"
      digest: sha256:296150a131c57510cb393abb66d7d4764cdcfc4246621ca4d1ed5e63bf468173
      locator: "design/design.md"
result: "ready"
---
# 施工计划

## S1 分支重置与骨架

- 任务分支重置到建议分支顶端 899b948（`git reset --hard`，分支尚无提交）。验证：`git log --oneline -1` 为 899b948。

## S2 帧层与应答策略（先测后写实体）

- lib.rs 测试区新增 `zcode_appserver_client_contract`：帧序列化/解析、runtime preferences 应答 JSON（两 scope 同体）、modelSelection 回显构造（含缺行省略）、未知反向请求的 error 应答帧。先红后绿。

## S3 客户端实现

- `ZcodeAppserverClient`：spawn（CREATE_NO_WINDOW、ELECTRON_RUN_AS_NODE）、读线程三分派、请求等待通道、用后即杀。`zcode_appserver_send(session_key, content) -> Result<(), String>` 按设计流程实现，90 秒总超时。验证：cargo test 全绿 + 手工对试点会话（sess_fd04c208）真机发送一轮。

## S4 双通道调度

- `send_zcode_message`：先 app-server，失败降级 CLI，错误文案注明通道；单元测试锁调度顺序与降级路径（可用假失败注入：app-server 分支用不可用端口注入不易，改为把调度逻辑提为可测纯函数 `choose_send_channel(appserver_ok: bool)` 或直接测错误拼接）。验证：cargo test。

## S5 真机验收与文档

- 对桌面 GLM-5.3 会话（45ec）真机发送：消息落库 + 模型回合完成判定（事件流或 model_usage 新行）+ 卡片流转。定位"模型回合未完成"根因，必要时按设计未决问题处理。
- AGENTS.md 更新通道口径；全量回归（cargo test、node --check、git diff --check、build:ui、zcode-session 流程）。

## S6 记录

- implementation、code-review、validation、manual-test、summary 按协议落盘，评审验收最后写。
