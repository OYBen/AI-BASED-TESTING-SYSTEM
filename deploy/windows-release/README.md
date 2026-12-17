# Windows 本地打包和发布

在仓库根目录用 PowerShell 7 执行以下命令。8791 发布器还需要 `python`。冻结制品、发布清单、数据库备份和凭据文件按原环境存放，脚本目录仅包含代码和说明。

## 按用途选择入口

| 需要的产物或操作 | 脚本 |
| --- | --- |
| 协调端、Runner 和 Inspector 同版本地 ZIP | [New-WindowsReleaseBundle.ps1](./New-WindowsReleaseBundle.ps1) |
| 执行机下载 ZIP 和工作台下载目录 JSON | [Build-ExecutionNodePackage.ps1](../execution-node/Build-ExecutionNodePackage.ps1) |
| 执行机环境检查、包校验和安装 | [Test-ExecutionNodeEnvironment.ps1](../execution-node/Test-ExecutionNodeEnvironment.ps1)、[Install-ExecutionNode.ps1](../execution-node/Install-ExecutionNode.ps1) |
| 8791 发布前检查、切换和兼容恢复 | [Publish-Master8791.ps1](./Publish-Master8791.ps1)，与两个同目录 Python helper 一同使用 |
| 8791 当前有在线钉钉消费者 | [Invoke-PublishWithManagedDingTalk.ps1](./Invoke-PublishWithManagedDingTalk.ps1) |

## 1. 整理冻结制品

三件来自同一候选。Runner 和 Inspector 都由 Rust 的 `runner` 包构建，二进制分别为 `runner.exe` 和 `runner-inspector.exe`。若需要从源码重新构建，先切到本轮确认的源码快照，并使用该快照对应的工具链和锁文件。

```powershell
cargo build --locked --release --target x86_64-pc-windows-msvc `
    -p coordinator -p runner --bin coordinator --bin runner --bin runner-inspector
```

发布打包以候选冻结清单为准。全套 ZIP 收录三件二进制、发行说明和 `components.json`。执行机 ZIP 单独生成，只包含 Runner、Inspector、安装脚本、发行说明和 `release.json`。用户明确要求同库兼容恢复时，由 8791 发布清单单独引用恢复件。

```powershell
$frozen = 'C:/path/to/frozen-candidate'
$out = 'C:/path/to/release-output'
./deploy/windows-release/New-WindowsReleaseBundle.ps1 `
    -Revision 'candidate-revision' -FrozenManifest "$frozen/components.json" `
    -ArtifactDirectory $frozen -ReleaseNotesPath "$frozen/RELEASE-NOTES.md" `
    -OutputDirectory $out
```

`-FrozenManifest` 可读 `components.json` 的 `components.<文件名>.sha256`，也可读 `joint-manifest.json` 的 `artifacts.<文件名>` 摘要。脚本核验源文件及 ZIP 内的 SHA-256，已有同名包时停下。ZIP 摘要随命令结果返回。

## 2. 生成并校验执行机包

以下以现有登记验证包为例，版本、依赖、摘要和模式取自本轮候选。`enrollment-validation` 对应执行机登记验证，现役下载目录使用该模式。需要验证 Authenticode 签名的候选可给打包脚本传 `-RequireAuthenticode`。

```powershell
$lock = Get-Content -LiteralPath "$frozen/components.json" -Raw | ConvertFrom-Json -AsHashtable
$node = ./deploy/execution-node/Build-ExecutionNodePackage.ps1 `
    -Version '0.1.0-validation.example' `
    -RunnerVersion '0.1.0' -RunnerPath "$frozen/runner.exe" `
    -RunnerSha256 $lock.components['runner.exe'].sha256 `
    -InspectorVersion '0.1.0' -InspectorPath "$frozen/runner-inspector.exe" `
    -InspectorSha256 $lock.components['runner-inspector.exe'].sha256 `
    -InstallerPath './deploy/execution-node/Install-ExecutionNode.ps1' `
    -ReleaseNotesPath "$frozen/RELEASE-NOTES.md" `
    -SupportedModes 'enrollment-validation' `
    -Prerequisites 'Windows x64', 'PowerShell 7', 'Codex CLI', 'Node.js', 'Chromium' `
    -OutputDirectory $out
Expand-Archive -LiteralPath $node.package -DestinationPath "$out/inspect-node"
& "$out/inspect-node/Install-ExecutionNode.ps1" -Action Inspect `
    -PackageZip $node.package -ExpectedPackageSha256 $node.sha256 -ReleaseCatalog $node.catalog
```

`Inspect` 用于核验包。需要安装时，使用同一已校验的 ZIP 和目录 JSON，将安装动作切到 `Install` 并指定该执行机的 `InstallRoot` 和 `WorkRoot`。登记、验证和换钥使用安装脚本的相应动作。8791 下载目录应使用该次输出的 ZIP 与配套 JSON，发布清单记录两者的摘要。

## 3. 8791 检查、发布与恢复

`release-8791.json` 按现有发布清单合同准备。每次发布重新核对当前监听、上次发布回执、业务库、独立会话清除围栏及证据的配对备份，跨 schema 变更基于一致副本验证候选迁移。清单绑定候选协调端、Runner、Inspector、编译内置的工作台 JS/CSS 和执行机包。已执行发布的旧清单用于追溯。

先运行默认 `Validate`，指定新的回执目录。8791 在线时核对监听 PID 和制品哈希；停机时依据历史发布回执、原制品哈希和发布元数据核对来源。两种情况均检查当前数据库 schema、围栏和证据。回执的 `sourceReceipt.mode` 区分 `online` 和 `offline`。预检不会启动或切换服务。停机发布使用同一个发布器的 `Publish -Execute`，保存检查点后直接启动候选，回执的 `sourceMode` 标为 `offline`。

```powershell
$manifest = 'C:/path/to/current-candidate/release-8791.json'
./deploy/windows-release/Publish-Master8791.ps1 `
    -Manifest $manifest -OutputDirectory "$out/validate"
```

用 `Publish -Execute` 切换。测试环境默认无需同库兼容恢复件，也不会在启动失败后自动切回。发布检查点照常保存。只有用户明确要求时才准备、核验同库兼容恢复件，使用 `Recover -Execute` 手动恢复，或为本次预检及发布显式加 `-EnableCompatibleRecovery` 以核验恢复件并启用失败后的自动恢复。已发布进程在同一制品上重新启动使用 `ResumePublished -Execute -PublicationReceipt <对应发布回执>`。变更模式使用新的输出目录，且要求清单开启 `operationEnabled`。原受管钉钉接收在线时以包装脚本的 `Observe` 核对，授权窗口内用 `Publish -ExecuteDingTalkInterruption` 办理切换及接收恢复。`AccountCredential` 使用现有受控加密凭据文件路径。

```powershell
./deploy/windows-release/Invoke-PublishWithManagedDingTalk.ps1 `
    -Manifest $manifest -Publisher './deploy/windows-release/Publish-Master8791.ps1' `
    -OutputDirectory "$out/managed-cutover" -AccountCredential $credentialPath -Mode Observe
```

发布回执核对监听归属、HTTP 204、工作台版本及资源摘要、同库状态和证据；在线钉钉的发布另核对消费者恢复回执。包构建和 `Inspect` 校验可以独立于 8791 发布运行。

## 整理依据

发布器、状态检查 helper 和受管钉钉包装脚本收录自项目本地同版发布入口。执行机安装器来自 schema 81 已验证下载包，其原文件 SHA-256 与配套目录清单一致。schema 81 的版本专用 `prepare-release.py` 依赖旧 schema 和该轮工作台回执，保留在该次发布目录作为过程记录。
