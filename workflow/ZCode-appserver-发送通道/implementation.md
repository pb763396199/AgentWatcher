---
schema_version: "1"
protocol: "1.3.0"
artifact: "implementation"
artifact_id: "ar_4KQPQBZZHZVYTN1XY2W0MFAE0C"
work_item_id: "wi_01M6620690000FWYDRRAZPYPYS"
created_at: "2026-10-30T09:54:59Z"
producer: "aes-execute"
supersedes: null
dependencies:
  work_item_contract_digest: sha256:bc84473963909cdb66ade629374be2bf13840dc14d1572a6135eda45984a0950
  artifacts:
    - artifact_id: "ar_0FP6FVZVZ76PACRTH5EEFP79N7"
      digest: sha256:7e68bc90b75bc7038d6d39f5f070531a811ff16fba7e166f231662bc10516415
      locator: "change-note.md"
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
result: "partial"
---
# 实现记录

## 做了什么与每步结果

1. S1 分支重置到 899b948 ✓。
2. S2 契约测试：先红（分类器不认字符串 id 的反向请求，修好转绿）。
3. S3 客户端：编译过、全量 147 绿；live 试点会话（anthropic/claude-fable-5-1）真机往返从失败到全通——三处真缺陷都是 live 测出来的：
   - modelSelection 缺 options.reasoningLevel → invalid_model_request（model_usage 的 variant 列就是它，回显解决）；
   - 客户端用完即杀 → 回合死在 app-server 进程里（改为等 model_usage 出现新行才退出，模型六秒动起来）；
   - 桌面账号会话 provider_not_found：spawn 的 app-server 没有账号级 Provider。
4. 桌面账号 Provider 授权墙（S5 未竟）：凭据在 ~/.zcode/v2/credentials.json 但值全部 enc:v1 加密；provider/updateAccountConfig 是整套注册表快照协议（要 revision/basedOnZCodeBuiltinRevision/记录集）；refreshRegistry 无效。桌面是登录后在运行时把账号 Provider 注入自己的 app-server 的，刻意不落明文。最有希望的下一步：用户在 CLI 侧跑一次 zcode login（浏览器授权一次），让独立 app-server 拿到自己的账号授权——需要人，列入人工清单第一项。

## 哪里没按计划走

成功判据从「回合启动事件」改为「model_usage 出现新行」（回合启动不等于回合活着）；requestedDelivery:startNow 试过被 session/send 拒绝（那是 host 包装层的参数），已回退。

## 跑过哪些检查

cargo test 全量 147 通过 0 失败 3 忽略（两个 live + 一个既有）；live 试点往返通过（8.93 秒，回复「RUST通道OK」落库）；live 桌面测试因授权墙失败（快速失败 3.8 秒报 provider_not_found）。

## 还剩什么风险

- 账号 Provider 授权墙未破：桌面套餐会话（全部 GLM-5.3）走 app-server 仍不可用，CLI login 是否解锁待人工验证；不解锁则需实现注册表快照协议（大工程，另议）。
- 每次发送起一个 app-server 进程（秒级），常驻连接是后续优化。
- live 测试消耗真实模型调用，保持 ignored 默认不跑。
