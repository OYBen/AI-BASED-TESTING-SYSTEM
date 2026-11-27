# 合成业务接入适配器

该适配器以 Node.js 22 标准库运行。它实现 TAPD 合成 Story 到协调端任务的映射，以及已归档报告到文档、共享面板和 TAPD 写回的投递。本机 HTTP 假提供方用于验证时序、映射和对账。尚待接入真实厂商合约并在取得授权后联调。

## 工程入口

`backends.mjs` 提供 `localCoordinator({ baseUrl, intakeToken, deliveryToken })` 和 `localFixtureProvider({ baseUrl })`，两者仅接受字面量回环 HTTP origin。协调端入口、投递令牌只发给对应本机协调 API。外部厂商凭据和服务路径无需配置。

从 `integration.mjs` 创建 `BusinessFixtureAdapter({ binding, coordinator, provider })`。调用方构造固定的项目绑定：

```json
{
  "project_id": "fixture-refunds",
  "tapd_workspace_id": "demo-workspace",
  "document_folder_id": "demo-docs",
  "panel_id": "demo-panel",
  "namespace": "one-local-coordinator-installation"
}
```

`namespace` 在同一持久库及其恢复副本间保持一致。独立部署使用不同命名空间。

1. `importStory(storyId)` 从绑定的 TAPD 工作区读取标有 `synthetic: true` 的 Story，按 `tapd-synthetic` 来源和 `tapd:story:<workspace>:<story_id>` 稳定身份受理。同源重投走协调端去重。Story 内容变更导致当前身份的目标不一致时，由协调端给出冲突，现有任务仍可回查。
2. `registerReport(snapshot)` 由有权生产者读取审核归档后的冻结报告后调用。校验绑定项目、来源和 Story，再通过协调端外发队列登记文档、面板和 TAPD 三项。重复登记复用同一投递记录。
3. `dispatchQueue(channel, page)` 从协调端领取 `pending` 或 `failed` 记录，凭当前 `delivery_id` 和 `generation` 读取该领用对应的冻结报告，再核对项目、来源、原任务和目的地。文档回执先于面板和 TAPD 写回。分页游标仅用于当前扫队列的一轮。下一轮从头扫描，便于复查先前等待文档的条目。
4. `reconcileDelivery(id)` 以稳定操作号向本机假提供方只读核对 `unknown` 记录。无权威回执、缺失或超时均保持 `unknown`。只有回执明确存在或明确未执行时，才通过协调端记录 `delivered` 或 `failed`。已确认失败的重试复用原操作号。

文档写回携带报告摘要和 Worker、Auditor 尝试编号。需求聚合报告按分支携带独立的尝试编号，并以需求任务和计划版本确定面板行。TAPD 按绑定工作区与 Story 写回报告摘要和文档引用。写回状态与冻结的业务结论分别记录。

## 本机验证

```powershell
npm --prefix adapters/business test
```

测试使用两个仅回环监听的临时 HTTP 服务。假提供方模拟文档已写入但回包丢失，另模拟面板明确未写入再重试。测试核对未知时没有再次写入、对账后恢复下游投递、稳定操作号和来源隔离。真实项目和外部凭据未参与。
