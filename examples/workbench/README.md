# AI 测试工作台

协调端启用 `COORDINATOR_ENABLE_WORKBENCH=1` 后，在获准的入口访问 `/workbench`，用账号和密码登录。页面刷新会恢复有效会话，退出会注销服务端会话。工作台始终按当前平台身份及对象权限加载数据。

### 账号开通、登录与找回

- 由系统登记，或由账户管理员登记人员并发放邀请。收到一次性开通码后，在登录页点「接受邀请」设置密码。尚未开通的账号可以重发邀请。
- 已开通账号忘记密码时，选择「找回密码」并输入已验证邮箱。邮件中的链接 15 分钟内可使用一次。已验证邮箱通过登录后的「账户邮箱」绑定或更换，需要确认当前密码及点击发往该邮箱的验证链接。找回请求给出统一提示。
- 无可用邮箱时，请管理员核验身份后办理「重置密码」。系统立即注销旧登录、废止旧密码并生成 30 分钟内可用的一次性临时密码。管理员在授权页面本次查看，交给本人。使用临时密码首次登录只能设置新密码，再以新密码登录。

工作台从同一站点加载官方 Tabler Core 1.7.4 CSS。登录、找回和接受邀请页面使用 Tabler 的页面、卡片、表单和按钮组件。登录后的八页共用 Tabler Vertical 布局。任务列表采用 Task List 分组与 Tables 的响应式表格，平台管理采用 Settings 的分组导航、内容区与操作区。静态资源和 MIT 许可随协调端打包。

### 产品部署与内置超级管理员

1. 启用工作台后，协调端会幂等预留唯一的 `superadmin`。该账号启动时没有密码。部署人员从密钥库生成每个部署独立的高熵密码，经后端回环端口向 `POST /v1/workbench/account-admin/superadmin/initialize` 提交 `{"password":"<部署随机密码>"}`。请求使用部署的 `COORDINATOR_WORKSPACE_AUTH_ADMIN_TOKEN`，成功返回 204，已初始化后重复调用返回 409。
2. 部署时用 HTTPS 反向代理访问工作台，`COORDINATOR_WORKBENCH_ORIGIN` 填准确的站点来源，不含末尾斜杠。基础设施接口只开放给部署人员。对外代理在 `/v1/workbench/account-admin/` 清除外部客户端的 Authorization，保留浏览器 Cookie、Origin 和 X-Workbench-Request。
3. 浏览器用 `superadmin` 登录后从右上角进入「平台管理」。可邀请与管理账号、授予或撤销平台管理员角色，以及按工作空间、项目和对象办理业务授权。内置超管可以直接跨空间查看运行监督和接入交互，不需要单独分配查看权限。普通管理员负责普通账户。审核、验收、接管和补发仍由获准角色办理，业务授权记录实际办理人及原因。
4. 内置账号不能停用、降级或经普通账户恢复渠道重置。如部署了邮件服务，可在登录后验证专用邮箱，用它恢复内置账号。升级前如已有同名账户，v35 保留它的原主体、密码和已发邀请，将其登录名移至 `legacy-superadmin-…` 并写入审计。管理员可根据主体识别原账户并通过核验后的联络方式通知持有人。

邀请开通码有效 24 小时，用后失效。v36 数据库升级清除旧恢复密钥字段，并保留已设密码、账号与有效会话。默认会话空闲 30 分钟失效，最长 8 小时。可通过 `COORDINATOR_WORKBENCH_IDLE_SECONDS`、`COORDINATOR_WORKBENCH_MAX_SECONDS` 配置。密码使用独立随机盐和 PBKDF2-HMAC-SHA256。HTTPS 入口使用 Secure、HttpOnly、SameSite=Strict Cookie，写操作核对同源与工作台请求头。

### 邮件中继

协调端向部署环境的本地邮件中继发送邮件。配置 COORDINATOR_WORKBENCH_MAIL_RELAY 为本机回环 HTTP 完整路径，另以独立随机密钥设置 COORDINATOR_WORKBENCH_MAIL_RELAY_TOKEN。中继接收 POST，使用 Bearer 校验并接收 to、subject、text 三个 JSON 字段，接收后返回 2xx。真实环境由中继处理企业邮件网关认证、投递及运行监控。需将 COORDINATOR_WORKBENCH_ORIGIN 设为用户能访问的正式来源。链接令牌留在 URL 片段并由浏览器提交，服务端只存其摘要。中继与应用日志应排除链接和邮件正文。邮件未配置时页面提示管理员处理。当前本机集成验证采用只接受合成邮箱的隔离中继。

有权查询项目资产目录的成员登录后可直接读取。项目范围的目录查询、适用性登记和选版分别由 `asset.catalog.read`、`asset.catalog.verify` 和 `asset.catalog.select` 授权。验收继续校验绑定对象、验收版本和职责分离。钉钉与 MCP 各自验证所用身份或委托。

| 页面 | 可办理或查阅的内容 |
| --- | --- |
| 工作空间 | 按当前授权读取任务、项目和待处理事项，点击任务进入详情。 |
| 迭代项目 | 查看排期映射、交付清单及获准读取的报告引用，保留原构建和目标构建。 |
| 任务工作台 | 按当前计划版本提交澄清，查阅放行清单、实际装载和独立审核意见，办理归档及归档后重测。 |
| 知识与资产 | 在登录会话中按权限读取目录、登记适用性和选版。工作空间资产撤回按独立授权办理。 |
| 成员与角色 | 查看当前身份和有效授权。拥有项目成员查看权时可查看该项目其他成员的授权。 |
| MCP 授权 | 查看自己的委托与历史，缩减为原有查询权限或撤销。获准确认时可查看动作及输入摘要后办理。 |
| 运行监督 | 选择任务或工作项，从实际尝试查看租约、检查点、告警和独立退出回执，办理暂停、接管及交还。 |
| 接入与交付 | 回查受理、关联澄清和投递。外部结果未知时，项目有权人从外部查证，再登记证据和结论。确认未送达后可补发原投递。 |

钉钉和 TAPD 的真实送达事实由接入端或有权人查证后登记。文档、共享表格和远程身份服务需要相应的真实连接配置。

### 工作空间直挂和热修复

用隔离数据库启动回环协调端，设置 `COORDINATOR_ENABLE_WORKSPACE_DIRECT=1`、`COORDINATOR_ENABLE_WORKBENCH=1` 和独立的 `COORDINATOR_WORKSPACE_AUTH_ADMIN_TOKEN`。给登记账户的主体分配工作空间任务发起权，以及所需的读取、放行、证据、审核或验收权。目标迭代先确认映射。转入操作人同时需要源任务转出权和目标迭代接收权。

1. 在「工作空间」发起直挂任务，在「任务工作台」填目标构建、环境和判定依据后放行。当前本机直挂入口创建 Worker，审核独立派给 Auditor。
2. 对在途直挂任务申请「转入迭代」。等待独立 Inspector 停跑回执，再登记外部副作用核对引用。确认转入后复用原任务编号，并以目标迭代的新基线重新放行。
3. 已完成的独立热修复先按冻结证据验收。在「迭代项目」建立目标构建的报告，用原任务和审核编号引用归档快照。只有同时获准查看原快照的人能查阅源引用和证据。

本机复跑用 `node scripts/workspace-direct-smoke.mjs`。Windows 实际进程树停跑用 `python crates/runner/tests/inspector_fault_smoke.py --workspace-transfer --binaries <本机构建目录>`。SQLite 升级保持原任务编号及旧项目授权，未确认映射的历史任务继续按旧项目路径读取。

在仓库根目录执行 `node scripts/smoke.mjs --workbench --refund` 可用隔离数据库重跑浏览器和合成退款流程。先构建协调端与 Runner，通过 `ABTS_SMOKE_BIN_DIR` 指定二进制目录，通过 `ABTS_WORKBENCH_EVIDENCE` 指定截图保存位置。

通过共享平台提交需求、回答澄清及归档的试用步骤和证据要求见[平台试用与验收指南](ACCEPTANCE.md)。

工程演练需在回环协调端加设 `COORDINATOR_WORKBENCH_ENGINEERING=1` 才会显示开发凭据入口。可用形如 `测试任务已受理：123` 的回执打开任务，也可用 `/workbench?task=123` 预填编号。工程凭据保留在当前页内存。

工作台读取当前计划和工作项、冻结判定依据、执行权、尝试和证据引用、独立审核、报告和外发记录。只有在协调端记录了实际来源或结果时才展示对应字段。

在证据与缺陷页或独立审核区可打开已提交证据。协调端按当前项目、任务、尝试及摘要核对登记和原始字节。界面按文本显示证据内容。

| 办理场景 | 协调端操作 |
| --- | --- |
| 工作项暂停、接管与交还 | Leader 读取当前控制版本、尝试和代次。停跑需要独立退出回执。交还以外部副作用核对引用和按冻结清单重新派发为恢复依据。 |
| 澄清与补充依据 | Leader 按开放问题的计划版本提交材料引用和说明，或记录拒绝。 |
| 等待工作项放行 | Leader 按计划版本补充新依据。已具备条件的工作项可先执行。 |
| 独立任务验收 | 验收人预览冻结报告，按报告标识和版本选择归档或退回。归档保留原业务质量结论。 |
| 需求级验收 | 工作台在主状态区列出归档阻塞。项目验收人可预览并定向退回已审核的工作项，归档条件齐备后才能确认归档。报告收录的测试结论、修复验证和影响回归分别展示。 |
| 外发补发 | Leader 仅可将已知失败的原投递按当前代次重新入队。结果未知的投递等待外部核对。 |

工作台读接口为 `GET /v1/workbench/tasks/{id}`。执行控制、计划澄清、验收和补发沿用各自的服务端授权接口。

### 本机试用工作空间身份

仅本机协调端可启用工作空间授权试用。启动前设置一个独立的 `COORDINATOR_WORKSPACE_AUTH_ADMIN_TOKEN`。维护者先通过 `POST /v1/workspace-admin/legacy-mappings` 确认旧项目映射，再通过 `POST /v1/workspace-auth/local-enrollment` 登记合成身份与对象权限。管理凭据仅用于配置，成员各自使用已登记的个人试用凭据。

在原工作台输入任务编号和个人试用凭据，可查看获准任务的目标、工作空间、交付项目、归属版本和状态。当前试用视图提供摘要查询。计划、接管和验收的个人身份切换仍按迁移顺序推进。

### 本机打开合成任务

完整双分支演练见[本机合成演练](../local-walkthrough/README.md)。发起、放行和独立审核完成后，由演练参与者在工作台使用验收凭据归档。

在工程模式配置 `COORDINATOR_ENABLE_WORKBENCH=1`、`COORDINATOR_WORKBENCH_ENGINEERING=1` 和独立的 `COORDINATOR_HUMAN_ADMIN_TOKEN`。以下 PowerShell 示例用本机服务令牌登记合成项目负责人，再创建可查看的任务。工程模式浏览器中使用 `$actorToken`。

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
