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

本机可设 `COORDINATOR_ENABLE_WORKBENCH=1`，从任务回执打开同源 `/workbench`。工作台使用已登记的项目凭据，支持计划、尝试、独立审核和同步状态查询，以及版本化澄清、暂停、接管、交还和验收。 [工作台使用说明](examples/workbench/README.md)

受理和放行使用入口令牌。调用 `POST /v1/tasks` 时提供 `project_id`、`source`、`external_id`、`objective`。随后用 `POST /v1/tasks/{id}/release` 提供可判定的 `expectation` 和 `manifest`。清单摘要是资产列表的紧凑 JSON 字节的 SHA-256 小写十六进制，资产字段顺序为 `id`、`version`、`digest`。空资产列表 `[]` 可用于本地协议冒烟。用 `GET /v1/tasks/{id}` 查询任务。

受理接受可选 `role_id`，领取接受可选 `role_ids`，均默认 `test-worker`。协调端按角色匹配并在尝试清单固定角色。`runner dispatch-once` 使用同一进程入口领取并运行五种角色中的一项。`RUNNER_ROLE_IDS` 可配置逗号分隔的角色列表，未设置时接受所有已实现角色。也可以用 `leader-once`、`refund-once`、`audit-once`、`asset-once` 和 `repeat-once` 单独调试。提取和重测任务由协调端依据归档结果创建。每次尝试使用独立工作目录和临时目录，工作区标识记录在装载回执与证据中。

角色资产可在清单条目尾部增加 `kind`。类型化清单须有一份 `agents`，并包含 `skill`、`hook`、`rules` 和 `knowledge`。Runner 按摘要从本地资产目录读取文本，在尝试目录下的 `roles/<role_id>/` 写入并回读复核。`load_provenance` 记录版本、摘要、实际路径以及物化状态。Hook 以 `.disabled.txt` 保存并记录 `verified_disabled`。角色文本在本机冒烟中只验证物化，Codex 实际消费和启用 Hook 单独验收。

Runner 在领取时协商 v1 清单包络，校验工作任务、尝试、项目、角色、代次、策略和资产摘要，并回报包络摘要。私有监听要求项目绑定的 Runner 凭据。绑定可设 `expires_at`，过期限制租约。单独配置 `COORDINATOR_RUNNER_ADMIN_TOKEN` 后，可凭已配置凭据的 SHA-256 摘要撤销对应授权，受影响尝试需 Inspector 退出回执。 [部署配置](deploy/README.md)

协议冒烟使用临时 SQLite 数据库、回环地址和构造的钉钉回调。脚本验证重投、证据、重启、竞争领取、撤权回执和外发对账。可用入口令牌查询 `GET /v1/outbox?after=0&limit=100`。独立 Windows Inspector 故障冒烟验证在线撤权、离线后补报和本地租约到期时的实际进程树回收。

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
