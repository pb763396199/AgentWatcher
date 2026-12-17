---
schema_version: "1"
protocol: "1.3.0"
artifact: "summary"
artifact_id: "ar_01M663RSK00004FBCV22TRSWXA"
work_item_id: "wi_01M6620690000FWYDRRAZPYPYS"
created_at: "2026-10-30T11:22:00Z"
producer: "aes-execute"
result: "complete"
scope: round
supersedes: null
dependencies:
  work_item_contract_digest: sha256:bc84473963909cdb66ade629374be2bf13840dc14d1572a6135eda45984a0950
  artifacts: []
---
# 本轮施工总结

## 结论

app-server 发送通道建成并真机验证：对配置型 Provider 的会话，一条消息往返只要六到九秒（CLI 通道半分钟起步还常常超时）。桌面套餐会话（GLM-5.3）卡在最后一道授权墙——账号级 Provider 是桌面登录时运行时注入的，独立进程拿不到；最可能的解法是你本人在终端跑一次 CLI 登录（清单 M1，一分钟）。

## 你现在能做什么

- 等建议功能合入后，「发送」自动走新通道（旧 CLI 通道保留为降级）。
- 跑一次 M1 的 CLI 登录，大概率直接解锁桌面会话发送。

## 改了什么

| 变更 | 位置 | 锚点 |
| --- | --- | --- |
| app-server 客户端与发送链（反向请求秒答、模型回显、等模型真动） | src-tauri/src/lib.rs | S2、S3 |
| send_zcode_message 双通道调度（app-server 优先，CLI 降级） | src-tauri/src/lib.rs | S3 |
| 契约测试 + 两个真机 live 测试（默认忽略） | src-tauri/src/lib.rs | S2、S3 |

## 还欠什么

- 桌面账号 Provider 授权墙（M1 登录验证；不通则要实现注册表快照协议，另开任务）。
- 常驻连接复用、生成通道接入同一连接：优化项未做。
- 评审与逐条验收记录未写（等授权墙结论一起收）。
