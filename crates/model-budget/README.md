# 模型用量硬预算核心

`model-budget` 将授权、预留、请求去重和结算保存在 SQLite。每个授权绑定一个项目、用途和模型，有效期使用 Unix 秒，起点包含、终点排除。每次调用先同时预留一次请求额度和本次所有可计费 token 的可信上界，再决定能否调用。请求上界须包含供应商可能计费的输入、输出及其他 token 份额。

| 接口 | 行为 |
|---|---|
| `BudgetStore::open(path)` | 打开可持久化账本，启用 SQLite WAL 和完全同步。并发调用方可分别打开连接。 |
| `create_grant(&Grant)` | 保存已获授权的配置。同 ID 同配置重投幂等。 |
| `reserve(grant_id, &Scope, request_key, maximum_tokens, now_unix_seconds)` | 有效授权、两种额度均充足时原子预留。只有 `Created` 允许传输层发送一次。`Existing` 表示已有预留，传输层查询或对账。项目、用途和模型相同的请求键在授权更新后也不能重新提交。 |
| `reconcile(grant_id, &Scope, request_key, Usage)` | `Unknown` 保留预留。可信 `Measured` 只退回未使用 token，请求数量始终计入。重复相同计量幂等。上报超过上界时保留实测值、冻结该授权，并通过 `OverLimit` 触发上游停止。 |
| `status(grant_id, &Scope)` | 查授权、计费中的请求次数、预留与已结算 token 合计和冻结状态。冻结时超出预留的用量单独保存在预留记录中。 |

传输层须使用可信项目授权、时间与用量来源，并将去重键绑定到同一次提供方请求。调度或数据库等待可能跨过授权截止时间，发送前应再核对授权仍有效且未冻结。重试可能重新计费的请求需要全新的授权范围内请求键与额度预留。发送结果未知时保留原预留，也不能根据同一请求键的重复投递再次发送。只有在可信渠道明确确认用量后，才可用 `Measured` 对账。

## 回环运输验证

`fixture::FixtureTransport::new(address, grant_id, scope)` 只接受有端口的字面量回环地址及固定的 `budget-fixture-v1` 模型。地址、授权和作用域由测试启动者绑定。`call(&mut store, request_key, trusted_clock)` 仅接受去重键和可信时钟，固定向 `/v1/budget-fixture` 发送一次 POST。没有代理、跳转和自动重试。该测试协议的 `max_billable_tokens` 固定为 12，响应必须回显原请求键和模型，并携带 `usage.total_tokens`。不完整响应或 HTTP 失败保留全部预留额度。

`cargo test -p model-budget` 同时验证 SQLite 账本和真实回环 HTTP 假供应商。测试协议仅为确定性验证。真实模型运输在本模块中无默认出站路径，供应商硬上限、有权人的审批和远端对账仍由独立准入验证。
