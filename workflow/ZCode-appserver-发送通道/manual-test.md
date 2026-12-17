---
schema_version: "1"
protocol: "1.3.0"
artifact: "manual-test"
artifact_id: "ar_01M663RSGW000BSV37MA2NKG9E"
work_item_id: "wi_01M6620690000FWYDRRAZPYPYS"
created_at: "2026-10-30T11:20:00Z"
producer: "aes-validate"
result: "pending"
supersedes: null
dependencies:
  work_item_contract_digest: sha256:bc84473963909cdb66ade629374be2bf13840dc14d1572a6135eda45984a0950
  artifacts: []
---
# 人工核对清单

按顺序做，改这个文件就是反馈：`[ ]` 没测，`[x]` 过了，`[!]` 没过并写现象。

- [ ] M1：在终端跑一次 CLI 登录（浏览器点一次授权）：`ELECTRON_RUN_AS_NODE=1 "C:\Program Files\ZCode\ZCode.exe" "C:\Program Files\ZCode\resources\glm\zcode.cjs" login`，登录你在桌面端用的同一个账号
- [ ] M2：登录后告诉我，我重跑桌面 live 测试；或你自己在 AgentWatcher 里对任意等待中的 ZCode 会话点「发送」，看消息进会话且 agent 接着跑（现在应该是几秒级，不再半分钟）
- [ ] M3：把 AgentWatcher dev 跑起来（我来拉也行），对桌面会话发一条建议，确认卡片状态从待回复流转走
- [ ] M4：关掉 ZCode 桌面端只留 AgentWatcher，再发一条——确认独立 app-server 通道不依赖桌面进程活着
