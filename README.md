# AI 赋能测试系统

一期按飞书现行 Rust 部署设计实施。本机合成退款样例覆盖规划、Chromium 与 API 执行、独立审核、验收归档、外发对账以及周期独立重测。CentOS、真实业务系统和租户仍待联调。 [现行设计](https://jcn46jf5w81h.feishu.cn/wiki/LsjFwRZF9ia4tzkTrnSckr81nBI) · [容器部署](deploy/README.md)

## 构建

需要 Rust 1.100.0。Windows 使用 MSVC C++ 构建工具和 Windows SDK。同机钉钉适配需要 Node.js 22 或以上。

如果使用当前工作区父目录下的便携 Rust 工具链，从仓库根目录为当前 PowerShell 会话设置路径。

```powershell
$toolRoot = Join-Path (Split-Path (Get-Location)) '.devtools'
$env:RUSTUP_HOME = Join-Path $toolRoot 'rustup'
$env:CARGO_HOME = Join-Path $toolRoot 'cargo'
$env:Path = "$(Join-Path $env:CARGO_HOME 'bin');$env:Path"
```

```powershell
cargo build --workspace --locked
cargo test --workspace --locked
npm --prefix adapters/dingtalk ci
npm --prefix adapters/dingtalk test
npm --prefix adapters/business test
node scripts/smoke.mjs
```

## 本机运行

平台试用使用持续运行的协调服务、项目凭据和实际入口。[平台试用与验收指南](examples/workbench/ACCEPTANCE.md)

Windows 可用 `npm run walkthrough` 启动隔离的双分支合成演练。脚本预置需求、澄清和计划，演练参与者在工作台手动归档。[本机演练说明](examples/local-walkthrough/README.md)

在仓库根目录启动 `coordinator`。从运行环境注入两枚独立的令牌 `COORDINATOR_INTAKE_TOKEN` 和 `COORDINATOR_RUNNER_TOKEN`。需要提交停跑回执时，另外配置独立的 `COORDINATOR_INSPECTOR_TOKEN`。协调服务默认监听 `127.0.0.1:8787`，使用 `coordinator.sqlite`。Runner 在另一终端运行，持 Runner 令牌及 `RUNNER_ID`。Runner 按当前尝试授权通过 HTTP 上传证据，协调服务核对字节摘要后按 `artifacts/evidence/{attempt_id}/{sha256}.json` 归档。Runner 资产目录默认为 `artifacts/assets`。

```powershell
.\target\debug\coordinator.exe
.\target\debug\runner.exe once
.\target\debug\runner.exe codex-probe
.\target\debug\runner.exe role-probe
.\target\debug\runner.exe job-probe
```

`once` 领取一条已放行任务，校验执行清单，登记检查点并提交样例证据。`codex-probe` 验证本机 Codex App Server 的 stdio 握手。`job-probe` 验证 Windows 受管进程回收。钉钉配置、fixture 及 ACK 行为见 [适配器文档](adapters/dingtalk/README.md)。

Windows `role-probe` 逐个核对五种合成角色的临时工作区、AGENTS.md 和实际识别的项目 Skill。它使用独立的临时 Codex 配置，Hook 保持禁用，过程只有发现请求。系统或用户级 Skill 元数据单独计数，角色授予只核对本项目清单。

设置 `COORDINATOR_ENABLE_WORKBENCH=1` 后，从同源 `/workbench` 使用已登记账户登录。任务回执可以直接打开有权访问的任务。回环工程环境可单独启用 `COORDINATOR_WORKBENCH_ENGINEERING=1`。 [账户部署和工作台说明](examples/workbench/README.md)

受理和放行使用入口令牌。调用 `POST /v1/tasks` 时提供 `project_id`、`source`、`external_id`、`objective`。随后用 `POST /v1/tasks/{id}/release` 提供可判定的 `expectation` 和 `manifest`。清单摘要是资产列表的紧凑 JSON 字节的 SHA-256 小写十六进制，资产字段顺序为 `id`、`version`、`digest`。空资产列表 `[]` 可用于本地协议冒烟。用 `GET /v1/tasks/{id}` 查询任务。

受理接受可选 `role_id`，领取接受可选 `role_ids`，均默认 `test-worker`。协调端按角色匹配并在尝试清单固定角色。`runner dispatch-once` 使用同一进程入口领取并运行五种角色中的一项。`RUNNER_ROLE_IDS` 可配置逗号分隔的角色列表，未设置时接受所有已实现角色。也可以用 `leader-once`、`refund-once`、`audit-once`、`asset-once` 和 `repeat-once` 单独调试。提取和重测任务由协调端依据归档结果创建。每次尝试使用独立工作目录和临时目录，工作区标识记录在装载回执与证据中。

### Leader 主动澄清

在获准的 Windows 本机合成项目中，协调端设置 `COORDINATOR_AUTOMATIC_LEADER_PROJECT` 为项目 ID。用 `role_id=test-leader` 提交自由文本。协调端与受理一起登记待领取的规划工作。Runner 同一二进制可用 `dispatch-watch` 持续领用 `RUNNER_ROLE_IDS` 配置的角色。

本机 Codex 规划需要为当前用途确认账号及用量。在已准入的 Runner 环境中，设置 `RUNNER_CODEX_MODE=local-dev`、`RUNNER_LEADER_LOCAL_DEV_PROJECT`（与协调端一致）和 `RUNNER_LEADER_TARGETS_FILE`。目标文件是 JSON 数组，每项提供唯一 `id`、供 Leader 匹配需求的 `description`、现有 Worker 可处理的 `worker_expectation` 字符串和包含 `digest`、`assets` 的冻结 `manifest`。目标由环境负责人预先授权。Leader 只能引用目标 ID，判定依据和资产取自配置。规划 turn 使用现有本机 App Server 协议，没有工具权限。缺少准入、配置或可用规划服务时，工作台显示规划阻塞。

Leader 提交可验证结果后自动登记计划版本。需要澄清的问题出现在工作台「计划与执行」。有权人补充依据后，协调端自动排队下一轮 Leader，并保留原目标和已有答复。本机工作台承担问题展示及答复。候选计划仍须由有权人采纳，采纳后才发放 Worker 任务。未启用自动规划的项目继续沿用原有的开发提案入口。

角色资产可在清单条目尾部增加 `kind`。类型化清单须有一份 `agents`，并包含 `skill`、`hook`、`rules` 和 `knowledge`。Runner 按摘要从本地资产目录读取文本，在尝试目录下的 `roles/<role_id>/` 写入并回读复核。`load_provenance` 记录版本、摘要、实际路径以及物化状态。Hook 以 `.disabled.txt` 保存并记录 `verified_disabled`。角色文本在本机冒烟中只验证物化，Codex 实际消费和启用 Hook 单独验收。

Runner 在领取时协商 v1 清单包络，校验工作任务、尝试、项目、角色、代次、策略和资产摘要，并回报包络摘要。私有监听要求项目绑定的 Runner 凭据。绑定可设 `expires_at`，过期限制租约。单独配置 `COORDINATOR_RUNNER_ADMIN_TOKEN` 后，可凭已配置凭据的 SHA-256 摘要撤销对应授权，受影响尝试需 Inspector 退出回执。 [部署配置](deploy/README.md)

协议冒烟使用临时 SQLite 数据库、回环地址和构造的钉钉回调。脚本验证重投、证据、重启、竞争领取、撤权回执和外发对账。可用入口令牌查询 `GET /v1/outbox?after=0&limit=100`。独立 Windows Inspector 故障冒烟验证在线撤权、离线后补报和本地租约到期时的实际进程树回收。

Windows 上通过 `RUNNER_CODEX_MODE=local-dev` 执行真实任务时，将同版本的 `runner-inspector.exe` 放在 Runner 旁边，并分别向协调端与 Runner 注入 `COORDINATOR_INSPECTOR_TOKEN`。Inspector 完成执行尝试和工作区绑定后才放行 App Server。缺少有效 Inspector 凭据或无法完成绑定时，任务记录启动失败或待核实。软告警使用 `app-server-turn-v1`。它允许 5 秒的模型响应等待，最后有效进展满 8 秒后采样，2 个样本至少相隔 2 秒。45 秒的 turn 硬超时和租约仍独立处理。

观测链路异常时，Inspector 将首次「观测不足」记录留在节点 outbox，收到协调端确认后清除。Windows 的 `runner dispatch-watch` 每隔 5 秒重试待补报记录，任务已经结束也可以补报。单次运行模式可在相同环境下执行 `runner-inspector retry`，同时重试停跑回执。使用原运行监督授权可从工作台查看观测发生时间、来源、尝试和代次。观测不足只记录观测链路状态。

```powershell
python crates/runner/tests/inspector_fault_smoke.py --evidence artifacts/inspector-fault-smoke.json
```

协调端后台扫描到期租约。已经开始的尝试到期时进入停跑待确认，后续仍需可核验的本地退出回执及对账。

## 可控退款样例

安装仓库内固定的 Playwright Core 依赖。若缺少该版本对应的 Chromium，再执行浏览器安装命令。

```powershell
npm ci
npx playwright-core install chromium
node scripts/smoke.mjs --refund
```

退款样例在本机回环上提供页面和独立 API。Runner 读取冻结预期并核验 Playwright 工具文件摘要，两路观测齐备且一致时比较退款回单，缺回单进入待核实。集成冒烟还核验独立重测在 v2 检出金额回归、原 v1 结论可回查，以及归档证据提取待复核候选。合成 TAPD Story 和报告回写通过本机接入适配器验证。默认冒烟使用模拟 Codex，判定依据冻结预期和两路实际观测。 [合成业务接入](adapters/business/README.md)

普通撤回使用 `POST /v1/assets/withdrawals`，字段为 `project_id`、`asset_id`、`version`、`digest`。撤回后新尝试停用该版，已签发的冻结清单依然适用。若需立即停止在途执行，使用执行权撤销流程。回环入口令牌对应当前工程样例，目标租户的项目角色和授权仍待联调。

[退款样例说明](examples/refund/README.md)
