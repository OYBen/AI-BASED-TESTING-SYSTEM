# 钉钉 Stream 受理适配

适配器与协调服务同机运行。使用 [钉钉官方 Node.js Stream SDK 2.1.7-beta.1](https://github.com/open-dingtalk/dingtalk-stream-sdk-nodejs/releases/tag/v2.1.7-beta.1)。固定此预发行版以复用本版回调背压和连接清理。启动需 Node.js 22 或以上。

```powershell
npm ci
npm test
```

测试在本机临时 HTTP 端口运行，采用构造的回调和假的钉钉会话发送，不使用应用凭据。真实试点按以下配置注入环境变量，再运行 `npm start`。

| 环境变量 | 配置 |
|---|---|
| `DINGTALK_CLIENT_ID`、`DINGTALK_CLIENT_SECRET` | 已发布的企业内部 Stream 机器人应用凭据 |
| `COORDINATOR_URL` | 默认 `http://127.0.0.1:8787`，本机模式仅允许回环 HTTP origin |
| `DINGTALK_COORDINATOR_CONTAINER` | 仅在 [同机 Compose 部署](../../deploy/README.md)设为 `1`，此模式要求固定 `COORDINATOR_URL=http://coordinator:8787` |
| `COORDINATOR_INTAKE_TOKEN` | 与协调侧入口一致的令牌 |
| `COORDINATOR_DINGTALK_WORKSPACE_TOKEN` | 工作空间授权的本机试用模式。设置后使用单独的桥接凭据和工作空间入口，要求协调服务启用本机授权试用 |
| `DINGTALK_BINDINGS` | JSON 列表，包含允许发起测试的组织、会话、项目及成员。示例如下 |
| `DINGTALK_SEND_RECEIPT` | 设为 `1` 时才向已受理的新任务原会话发送一条文本回执 |

```json
[{"corpId":"fixture-corp","conversationId":"fixture-conversation","projectId":"fixture-project","senderStaffIds":["fixture-staff"],"intakeRole":"test-leader"}]
```

已绑定会话中的授权内部成员发送 `/test 测试目标`。适配器以组织、会话和业务消息 `msgId` 派生稳定 `external_id`，由协调服务按 `source=dingtalk` 去重。项目只能来自部署侧绑定。协调服务返回 `201` 或 `200` 并校验受理结果后，适配器通过本次 Stream 投递的 `headers.messageId` 回 ACK。网络或协调服务故障时保持未 ACK，以便钉钉重投。无权、无关或冲突的消息通过相应状态关闭回调，无受理成功回执。[官方回调协议](https://open-dingtalk.github.io/developerpedia/docs/learn/stream/protocol/) · [官方 SDK 示例](https://github.com/open-dingtalk/dingtalk-stream-sdk-nodejs/blob/v2.1.7-beta.1/example/index.ts)

适配器支持 `text`，也支持全部由纯文本片段组成的 `richText`。富文本片段按接收顺序拼接，再检查 `/test` 前缀和目标长度。包含附件、图片、链接或提及等非文本片段的富文本会被忽略。

`intakeRole` 默认是 `test-leader`，项目绑定可显式选择 `test-worker` 直接执行已明确的任务。对于数字任务号，技术 ACK 同时返回工作台相对路径。启用会话回执后，仅新建成功的 `201` 触发一次即时发送，`200` 重投只确认原任务。即时会话回执在发送超时、会话 URL 过期或服务重启后可能缺失。`TEST-ACCEPTANCE-PROJECT-1` 已在同一个真实机器人单聊核对客户端纯文本和 CLI 富文本的受理及回执。工作台澄清、裁决、报告外发与补发另有本机验证。

本机工作空间试用先登记机器人应用、企业、会话与交付项目的绑定，再把钉钉员工 ID 关联到平台主体，并授予该主体在对应项目创建任务的权限。机器人仍以本地会话和成员名单作为入口过滤。协调服务从桥接凭据和会话获取应用和项目，依据员工绑定和当前权限决定是否受理。获准请求由 Leader 处理。协调服务拒绝时，适配器回调确认拒绝，原会话无成功回执。此模式当前用于本机合成验证。
