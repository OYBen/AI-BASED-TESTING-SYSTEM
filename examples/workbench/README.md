# AI 测试工作台

在本机协调端设置 `COORDINATOR_ENABLE_WORKBENCH=1`，启动后打开协调端同源的 `/workbench`。使用属于任务项目的已登记开发凭据，以及形如 `测试任务已受理：123` 的钉钉回执或数字任务编号。也可用 `/workbench?task=123` 预填编号。凭据仅保留在当前页面内存，结束会话或重载后需重新输入。

工作台读取当前计划和工作项、冻结判定依据、执行权、尝试和证据引用、独立审核、报告和外发记录。只有在协调端记录了实际来源或结果时才展示对应字段。

在证据与缺陷页或独立审核区可打开已提交证据。协调端按当前项目、任务、尝试及摘要核对登记和原始字节。界面按文本显示证据内容。

| 办理场景 | 协调端操作 |
| --- | --- |
| 工作项暂停、接管与交还 | Leader 读取当前控制版本、尝试和代次。停跑需要独立退出回执。交还以外部副作用核对引用和按冻结清单重新派发为恢复依据。 |
| 澄清与补充依据 | Leader 按开放问题的计划版本提交材料引用和说明，或记录拒绝。 |
| 等待工作项放行 | Leader 按计划版本补充新依据。已具备条件的工作项可先执行。 |
| 独立任务验收 | 验收人预览冻结报告，按报告标识和版本选择归档或退回。归档保留原业务质量结论。 |
| 需求级验收 | 项目验收人查看各分支的独立审核和缺陷处置，按报告摘要与计划版本一次归档需求，或定向退回一项审核。 |
| 外发补发 | Leader 仅可将已知失败的原投递按当前代次重新入队。结果未知的投递等待外部核对。 |

工作台读接口为 `GET /v1/workbench/tasks/{id}`。执行控制、计划澄清、验收和补发沿用各自的服务端授权接口。

### 本机打开合成任务

启动协调端前配置 `COORDINATOR_ENABLE_WORKBENCH=1` 和独立的 `COORDINATOR_HUMAN_ADMIN_TOKEN`。以下 PowerShell 示例沿用同一终端配置的本机服务令牌，登记一个合成项目负责人，再创建一个可查看的任务。浏览器中使用 `$actorToken`。

```powershell
$coordinator = 'http://127.0.0.1:8787'
$actorToken = [guid]::NewGuid().ToString()
$tokenDigest = [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData([Text.Encoding]::UTF8.GetBytes($actorToken))).ToLowerInvariant()
Invoke-RestMethod "$coordinator/v1/human-auth/projects/local-demo/credentials" -Method Post `
  -Headers @{Authorization = "Bearer $env:COORDINATOR_HUMAN_ADMIN_TOKEN"} -ContentType 'application/json' `
  -Body (@{actor_id='local-demo-leader'; role='leader'; token_sha256=$tokenDigest} | ConvertTo-Json -Compress)
$task = Invoke-RestMethod "$coordinator/v1/tasks" -Method Post `
  -Headers @{Authorization = "Bearer $env:COORDINATOR_INTAKE_TOKEN"} -ContentType 'application/json' `
  -Body (@{project_id='local-demo'; source='local-fixture'; external_id=[guid]::NewGuid().ToString(); objective='核对合成退款回单'; role_id='test-leader'} | ConvertTo-Json -Compress)
"$coordinator/workbench?task=$($task.id)"
```

归档需求的周期页签显示各分支最近的重测周期与等待原因。证据正文依项目、任务、尝试和摘要核对后，以纯文本显示。

需求归档后的周期复测使用 `/v1/tasks/{id}/group-repeat-plans`。项目验收人提交 `report_digest`、`plan_key`、`first_due_at`（Unix 秒）、`interval_seconds` 和可选的 `overlap`。协调端按已验收报告冻结的顺序创建各分支复测账本。具备项目读取权限的身份可以在工作台的周期复测页查看各分支最近周期、等待原因、已发放任务和最近提交结果。
