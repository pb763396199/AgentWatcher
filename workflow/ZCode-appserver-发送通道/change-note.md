---
schema_version: "1"
protocol: "1.3.0"
artifact: "change-note"
artifact_id: "ar_0FP6FVZVZ76PACRTH5EEFP79N7"
work_item_id: "wi_01M6620690000FWYDRRAZPYPYS"
created_at: "2026-10-30T09:54:59Z"
producer: "aes-execute"
supersedes: null
dependencies:
  work_item_contract_digest: sha256:bc84473963909cdb66ade629374be2bf13840dc14d1572a6135eda45984a0950
  artifacts:
    - artifact_id: "ar_01M6629P8V00006TQCJ3TCF7H5"
      digest: "sha256:44e79eaff9247a04fa5279f8d6725451d9d6b30a7a594059f25da21a688ea92a"
      locator: "plan/plan.md"
  subject:
    kind: "change_set"
    digest: null
    repository: "https://github.com/pb763396199/AgentWatcher.git"
    base_revision: "5a5d7c6200fe2cbb9ced7412f84f18f5f47e80da"
    revision: "5a5d7c6200fe2cbb9ced7412f84f18f5f47e80da"
    tree: "9e0bfd7a5039b2b6394f364f56d22c1e32d184e2"
    content_digest: "sha256:2801918983080f0f00c60b2d0c0f8068ba59ba5b8cd60caf4fca69f699f0fc2e"
    branch_or_pr: "feature/ZCode-appserver-发送通道"
    workflow_excluded: true
result: "complete"
---
# 修改说明

## 覆盖账本

- dedb375 test(zcode-appserver): 帧层与反向请求应答的契约测试
- 5a5d7c6 feat(zcode-appserver): app-server 发送客户端与双通道调度

## 修改理由

调查记录（appserver-protocol-research）实测出的协议决定了实现形状：换行 JSON、反向请求必须秒答、模型在 send 参数里、回合住在 app-server 进程里。契约测试先锁帧层与应答策略（测试先抓到反向请求 id 为字符串的分类缺陷）；客户端实现后经两个 ignored live 测试真机验证（试点会话全通，桌面账号会话卡授权）。

## 代码范围

src-tauri/src/lib.rs：新增 ZCodeAppserverClient 与发送链约三百行、dispatch_zcode_message 双通道调度接入 send_zcode_message、三个测试（契约一个 + live 两个，live 标 ignore）。无新依赖。

## 未解释或例外改动

provider/refreshRegistry 调用在账号 Provider 上无效（保留，对配置型 Provider 无害）；设计里"成功判据=回合启动"改为"等模型真动"——回合启动事件不保证回合活着，客户端退出会连坐杀回合。
