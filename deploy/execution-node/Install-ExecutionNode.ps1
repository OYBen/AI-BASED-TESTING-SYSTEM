#Requires -Version 7.0
[CmdletBinding()]
param(
    [ValidateSet('Inspect','Install','Enroll','CheckValidation','ValidateOnce','StageRotation','CompleteRotation','RegisterManager')][string]$Action = 'Inspect',
    [string]$PackageZip,
    [ValidatePattern('^[0-9a-fA-F]{64}$')][string]$ExpectedPackageSha256,
    [string]$ReleaseCatalog,
    [string]$InstallRoot = (Join-Path $env:LOCALAPPDATA 'SPECUS/ExecutionNode'),
    [string]$WorkRoot = (Join-Path $env:LOCALAPPDATA 'SPECUS/ExecutionNode/work'),
    [uri]$CoordinatorUrl,
    [securestring]$RegistrationCode,
    [ValidateSet('runner','inspector')][string]$Component,
    [string]$ScriptRoot,
    [string]$NodeExecutable,
    [string]$BrowserExecutable,
    [string]$CodexExecutable
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
if (!$IsWindows -or [Runtime.InteropServices.RuntimeInformation]::OSArchitecture -ne 'X64') {
    throw '此发行版仅支持 Windows x64。'
}

function Get-OrdinaryFile([string]$Path) {
    $file = Get-Item -LiteralPath $Path
    if ($file.PSIsContainer -or $file.Attributes.HasFlag([IO.FileAttributes]::ReparsePoint)) {
        throw "发行文件必须为普通文件 ($($file.Name))"
    }
    $file
}

function Get-Sha256([string]$Path) {
    (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash.ToLowerInvariant()
}

function Get-TextSha256([string]$Value) {
    [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData([Text.Encoding]::UTF8.GetBytes($Value))).ToLowerInvariant()
}

function Read-Payload([string]$Root) {
    $file = Get-OrdinaryFile (Join-Path $Root 'release.json')
    $manifest = Get-Content -LiteralPath $file.FullName -Raw | ConvertFrom-Json -AsHashtable
    if ($manifest.schemaVersion -ne 1 -or $manifest.os -cne 'windows' -or $manifest.architecture -cne 'x64' -or
        $manifest.version -cnotmatch '^[0-9][A-Za-z0-9._-]{0,63}$' -or
        $manifest.installer -cne 'Install-ExecutionNode.ps1' -or $manifest.releaseNotes -cne 'RELEASE-NOTES.md') {
        throw '无法识别执行机发行清单。'
    }
    $names = [Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
    foreach ($entry in $manifest.files) {
        if ($entry.name -cnotmatch '^[A-Za-z0-9][A-Za-z0-9._-]{0,95}\.(exe|ps1|psm1|md)$' -or
            !$names.Add($entry.name) -or $entry.sha256 -notmatch '^[0-9a-f]{64}$' -or $entry.sizeBytes -lt 1) {
            throw '发行清单含无效或重复的文件。'
        }
        $payload = Get-OrdinaryFile (Join-Path $Root $entry.name)
        if ($payload.Length -ne $entry.sizeBytes -or (Get-Sha256 $payload.FullName) -ne $entry.sha256) {
            throw "发行文件校验失败 ($($entry.name))"
        }
    }
    foreach ($required in 'runner.exe','runner-inspector.exe','Install-ExecutionNode.ps1','RELEASE-NOTES.md') {
        if (!$names.Contains($required)) { throw "发行清单缺少 $required" }
    }
    $manifest
}

function Confirm-OriginalPackage($Manifest) {
    if (!$PackageZip -or (!$ExpectedPackageSha256 -and !$ReleaseCatalog)) {
        throw '请选择原下载 ZIP，并提供网页 SHA-256 或下载时的外部 JSON 清单。'
    }
    $zip = Get-OrdinaryFile $PackageZip
    $hash = Get-Sha256 $zip.FullName
    if ($ExpectedPackageSha256 -and $hash -ne $ExpectedPackageSha256) { throw '下载 ZIP 的 SHA-256 与网页展示值不一致。' }
    if ($ReleaseCatalog) {
        $catalog = Get-Content -LiteralPath (Get-OrdinaryFile $ReleaseCatalog).FullName -Raw | ConvertFrom-Json -AsHashtable
        if ($catalog.package -cne $zip.Name -or $catalog.sizeBytes -ne $zip.Length -or $catalog.sha256 -ne $hash) {
            throw '下载 ZIP 与外部发行清单不一致。'
        }
    }
    $archive = [IO.Compression.ZipFile]::OpenRead($zip.FullName)
    try {
        $names = @($Manifest.files | ForEach-Object { $_.name }) + 'release.json'
        if ($archive.Entries.Count -ne $names.Count) { throw '下载 ZIP 的文件清单不完整。' }
        foreach ($name in $names) {
            $entries = @($archive.Entries | Where-Object { $_.FullName -ceq $name })
            if ($entries.Count -ne 1) { throw "下载 ZIP 文件不唯一 ($name)" }
            $entryStream = $entries[0].Open()
            try {
                $entryHash = [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($entryStream)).ToLowerInvariant()
                if ($entryHash -cne (Get-Sha256 (Join-Path $PSScriptRoot $name))) {
                    throw "解包文件与下载 ZIP 不一致 ($name)"
                }
            } finally { $entryStream.Dispose() }
        }
    } finally { $archive.Dispose() }
    $hash
}

function Install-Release($Manifest) {
    $releaseRoot = [IO.Path]::GetFullPath((Join-Path $InstallRoot 'releases'))
    $destination = Join-Path $releaseRoot $Manifest.version
    if (Test-Path -LiteralPath $destination) {
        $null = Read-Payload $destination
        if ((Get-Sha256 (Join-Path $destination 'release.json')) -cne (Get-Sha256 (Join-Path $PSScriptRoot 'release.json'))) {
            throw '该版本已安装，但安装目录的发行清单与当前包不同。'
        }
        return $destination
    }
    [void][IO.Directory]::CreateDirectory($releaseRoot)
    $staging = Join-Path $releaseRoot ('.install-' + [guid]::NewGuid().ToString('N'))
    [void][IO.Directory]::CreateDirectory($staging)
    try {
        foreach ($name in (@($Manifest.files | ForEach-Object { $_.name }) + 'release.json')) {
            Copy-Item -LiteralPath (Join-Path $PSScriptRoot $name) -Destination $staging
        }
        $null = Read-Payload $staging
        [IO.Directory]::Move($staging,$destination)
    } finally {
        if ([IO.Path]::GetDirectoryName($staging) -ceq $releaseRoot -and
            [IO.Path]::GetFileName($staging) -cmatch '^\.install-[0-9a-f]{32}$' -and
            (Test-Path -LiteralPath $staging)) {
            Remove-Item -LiteralPath $staging -Recurse -Force
        }
    }
    $destination
}

function New-NodeSecret {
    [Convert]::ToHexString([Security.Cryptography.RandomNumberGenerator]::GetBytes(32)).ToLowerInvariant()
}

function Get-CoordinatorOrigin {
    if (!$CoordinatorUrl -or !$CoordinatorUrl.IsAbsoluteUri -or $CoordinatorUrl.UserInfo -or
        $CoordinatorUrl.Query -or $CoordinatorUrl.Fragment -or $CoordinatorUrl.AbsolutePath -ne '/' -or
        ($CoordinatorUrl.Scheme -ne 'https' -and !($CoordinatorUrl.Scheme -eq 'http' -and
            $CoordinatorUrl.Host -in '127.0.0.1','[::1]'))) {
        throw '请输入可信平台地址。HTTP 仅限本机回环地址。'
    }
    $CoordinatorUrl.GetLeftPart([UriPartial]::Authority)
}

function Write-NewState([string]$Path,$State) {
    $temporary = $Path + '.' + [guid]::NewGuid().ToString('N')
    try {
        [IO.File]::WriteAllText($temporary,($State | ConvertTo-Json -Depth 8 -Compress))
        [IO.File]::Move($temporary,$Path)
    } finally {
        if (Test-Path -LiteralPath $temporary) { Remove-Item -LiteralPath $temporary -Force }
    }
}

function Register-ExecutionNode([string]$Origin,[string]$PackageHash) {
    $originKey = Get-TextSha256 $Origin
    $profileRoot = Join-Path $InstallRoot 'profile'
    [void][IO.Directory]::CreateDirectory($profileRoot)
    $credentialPath = Join-Path $profileRoot 'credential-envelope.json'
    $receiptPath = Join-Path $profileRoot 'registration-receipt.json'
    $lock = [IO.File]::Open((Join-Path $profileRoot '.registration.lock'),'OpenOrCreate','ReadWrite','None')
    $runner = $null
    $inspector = $null
    try {
        if (Test-Path -LiteralPath $receiptPath) {
            $known = Get-Content -LiteralPath (Get-OrdinaryFile $receiptPath).FullName -Raw | ConvertFrom-Json -AsHashtable
            if ($known.package_sha256 -ne $PackageHash) { throw '本机已有同平台登记，请在原节点中办理版本更新。' }
            if (!(Test-Path -LiteralPath $credentialPath)) { throw '本机缺少原登记凭证，请联系经办人核对节点后处理。' }
            return $known
        }
        if (!(Test-Path -LiteralPath $credentialPath)) {
            $runner = ConvertTo-SecureString (New-NodeSecret) -AsPlainText -Force
            $inspector = ConvertTo-SecureString (New-NodeSecret) -AsPlainText -Force
            Write-NewState $credentialPath @{
                origin = $Origin
                package_sha256 = $PackageHash
                installation_id = New-NodeSecret
                runner_dpapi = ConvertFrom-SecureString $runner
                inspector_dpapi = ConvertFrom-SecureString $inspector
            }
        }
        $state = Get-Content -LiteralPath (Get-OrdinaryFile $credentialPath).FullName -Raw | ConvertFrom-Json -AsHashtable
        if ($state.origin -cne $Origin -or $state.package_sha256 -cne $PackageHash -or
            $state.installation_id -cnotmatch '^[0-9a-f]{64}$') {
            throw '本机存在针对不同包的未完成登记，请先与经办人核对。'
        }
        if ($runner) { $runner.Dispose() }
        if ($inspector) { $inspector.Dispose() }
        $runner = ConvertTo-SecureString $state.runner_dpapi
        $inspector = ConvertTo-SecureString $state.inspector_dpapi
        if (!$RegistrationCode) { $RegistrationCode = Read-Host '请输入工作台的一次性登记码' -AsSecureString }
        $plainCode = [Net.NetworkCredential]::new('registration',$RegistrationCode).Password.Trim()
        if (!$plainCode -or $plainCode.Length -gt 256) { throw '一次性登记码无效。' }
        $runnerHash = Get-TextSha256 ([Net.NetworkCredential]::new('runner',$runner).Password)
        $inspectorHash = Get-TextSha256 ([Net.NetworkCredential]::new('inspector',$inspector).Password)
        if ($runnerHash -ceq $inspectorHash) { throw '独立凭证验证失败，请联系经办人处理。' }
        $parameters = @{
            Uri = "$Origin/v1/execution-node-enrollment/exchange"
            Method = 'Post'
            ContentType = 'application/json'
            MaximumRedirection = 0
            TimeoutSec = 15
            SkipHttpErrorCheck = $true
            StatusCodeVariable = 'exchangeStatus'
            Body = (@{code=$plainCode;installation_id=$state.installation_id;runner_sha256=$runnerHash
                inspector_sha256=$inspectorHash;package_sha256=$PackageHash} | ConvertTo-Json -Compress)
        }
        try { $node = Invoke-RestMethod @parameters } catch {
            throw '平台暂未确认登记。保留原下载包及登记码，待网络恢复后可按同一登记重试。'
        }
        switch ([int]$exchangeStatus) {
            200 {}
            201 {}
            400 { throw '登记参数或登记码格式无效，请核对工作台登记步骤。' }
            401 { throw '登记码无效或过期，请返回工作台核对授权。' }
            403 { throw '平台拒绝此登记，请让经办人核对节点范围和授权状态。' }
            409 { throw '登记码、节点或发行包状态冲突，请先在工作台回查登记。' }
            default { throw "平台未确认登记 (HTTP $exchangeStatus)。可用原包和原登记码重试。" }
        }
        if (!$node.node_id -or !$node.runner_id -or !$node.inspector_id -or $node.runner_id -ceq $node.inspector_id -or
            $node.package_sha256 -cne $PackageHash -or $node.state -cne 'pending_validation') {
            throw '平台返回的登记回执未通过核验，请先在工作台回查。'
        }
        $receipt = [ordered]@{}
        foreach ($key in 'node_id','runner_id','inspector_id','workspace_id','project_id','roles','capabilities',
            'package_sha256','state','version','registered_at','validation_generation') {
            $receipt[$key] = $node.PSObject.Properties[$key]?.Value
        }
        Write-NewState $receiptPath $receipt
        $receipt
    } finally {
        if ($runner) { $runner.Dispose() }
        if ($inspector) { $inspector.Dispose() }
        $lock.Dispose()
    }
}

function Get-RegisteredComponent([string]$Origin) {
    if (!$Component) { throw '请指定 runner 或 inspector 进行独立验证连接检查。' }
    $profileRoot = Join-Path $InstallRoot 'profile'
    $credentialFile = Get-OrdinaryFile (Join-Path $profileRoot 'credential-envelope.json')
    $receiptFile = Get-OrdinaryFile (Join-Path $profileRoot 'registration-receipt.json')
    $envelope = Get-Content -LiteralPath $credentialFile.FullName -Raw | ConvertFrom-Json -AsHashtable
    $receipt = Get-Content -LiteralPath $receiptFile.FullName -Raw | ConvertFrom-Json -AsHashtable
    if ($envelope.origin -cne $Origin -or $envelope.package_sha256 -cne $receipt.package_sha256 -or !$receipt.node_id) {
        throw '本机登记回执和凭证不一致，请在工作台核对。'
    }
    @{
        Root = $profileRoot
        Receipt = $receipt
        Credential = ConvertTo-SecureString $envelope[$Component + '_dpapi']
    }
}

function Invoke-ComponentRotation([string]$Origin,[bool]$Complete) {
    $registered = Get-RegisteredComponent $Origin
    $registered.Credential.Dispose()
    $root = $registered.Root
    $receipt = $registered.Receipt
    $envelopePath = Join-Path $root 'credential-envelope.json'
    $pendingPath = Join-Path $root ('rotation-'+$Component+'.json')
    $lock = [IO.File]::Open((Join-Path $root '.registration.lock'),'OpenOrCreate','ReadWrite','None')
    $newCredential = $null
    try {
        if (!(Test-Path -LiteralPath $pendingPath)) {
            if ($Complete) { throw '此组件没有待确认的本机换证。' }
            $newCredential = ConvertTo-SecureString (New-NodeSecret) -AsPlainText -Force
            Write-NewState $pendingPath @{node_id=$receipt.node_id;component=$Component;encrypted=ConvertFrom-SecureString $newCredential}
        }
        $pending = Get-Content -LiteralPath (Get-OrdinaryFile $pendingPath).FullName -Raw | ConvertFrom-Json -AsHashtable
        if ($pending.node_id -cne $receipt.node_id -or $pending.component -cne $Component) {
            throw '待确认的换证与当前组件不一致，请在工作台核对。'
        }
        if (!$newCredential) { $newCredential = ConvertTo-SecureString $pending.encrypted }
        $digest = Get-TextSha256 ([Net.NetworkCredential]::new('rotation',$newCredential).Password)
        if (!$Complete) {
            return [pscustomobject]@{State='pending_authorized_rotation';NodeId=$receipt.node_id;Component=$Component;ReplacementSha256=$digest}
        }
        $request = @{
            Uri="$Origin/v1/execution-node-validation/$Component"; Method='Get'; Authentication='Bearer'; Token=$newCredential
            MaximumRedirection=0; TimeoutSec=15; SkipHttpErrorCheck=$true; StatusCodeVariable='rotationStatus'
        }
        $rotated = Invoke-RestMethod @request
        if (($rotationStatus -ne 204) -and ($rotationStatus -ne 200 -or $rotated.node_id -cne $receipt.node_id -or
            $rotated.component -cne $Component)) {
            throw '平台尚未接受新凭证。本机继续保留原凭证，请完成工作台换证后重试。'
        }
        $envelope = Get-Content -LiteralPath (Get-OrdinaryFile $envelopePath).FullName -Raw | ConvertFrom-Json -AsHashtable
        if ($envelope.origin -cne $Origin -or $envelope.package_sha256 -cne $receipt.package_sha256) {
            throw '本机登记状态在换证期间发生变化，请在工作台核对。'
        }
        $envelope[$Component+'_dpapi'] = $pending.encrypted
        $temporary = $envelopePath+'.'+[guid]::NewGuid().ToString('N')
        try {
            [IO.File]::WriteAllText($temporary,($envelope|ConvertTo-Json -Depth 8 -Compress))
            [IO.File]::Move($temporary,$envelopePath,$true)
        } finally {
            if(Test-Path -LiteralPath $temporary){Remove-Item -LiteralPath $temporary -Force}
        }
        Remove-Item -LiteralPath $pendingPath -Force
        [pscustomobject]@{State='rotated_pending_validation';NodeId=$receipt.node_id;Component=$Component}
    } finally {
        if($newCredential){$newCredential.Dispose()}
        $lock.Dispose()
    }
}

function Read-ValidationRound([string]$Origin) {
    $registered = Get-RegisteredComponent $Origin
    $receipt = $registered.Receipt
    $credential = $registered.Credential
    try {
        $parameters = @{
            Uri = "$Origin/v1/execution-node-validation/$Component"
            Method = 'Get'
            Authentication = 'Bearer'
            Token = $credential
            MaximumRedirection = 0
            TimeoutSec = 15
            SkipHttpErrorCheck = $true
            StatusCodeVariable = 'validationStatus'
        }
        $response = Invoke-RestMethod @parameters
        if ($validationStatus -eq 204) {
            return [pscustomobject]@{ Component=$Component; State='waiting_for_validation'; NodeId=$receipt.node_id }
        }
        if ($validationStatus -eq 401) { throw '组件凭证无效或已撤销，请在工作台检查该节点。' }
        if ($validationStatus -ne 200 -or $response.node_id -cne $receipt.node_id -or
            $response.component -cne $Component -or $response.generation -lt 1) {
            throw '本轮验证回执未通过核验。'
        }
        [pscustomobject]@{
            Component = $Component
            State = 'validation_round_read'
            NodeId = $response.node_id
            Generation = $response.generation
            ExpiresAt = $response.expires_at
        }
    } finally { $credential.Dispose() }
}

function Invoke-ComponentValidation([string]$Origin,$Manifest) {
    if ($Manifest.supportedModes -cnotcontains 'enrollment-validation') {
        throw '此发行包只支持安装和登记。请从工作台取得声明支持执行验证的版本。'
    }
    $registered = Get-RegisteredComponent $Origin
    $receipt = $registered.Receipt
    $credential = $registered.Credential
    try {
        $binary = if($Component -eq 'runner') { 'runner.exe' } else { 'runner-inspector.exe' }
        $binaryPath = (Get-OrdinaryFile (Join-Path $PSScriptRoot $binary)).FullName
        $command = [Diagnostics.ProcessStartInfo]::new($binaryPath)
        $command.ArgumentList.Add('enrollment-validate-once')
        $command.UseShellExecute = $false
        $command.CreateNoWindow = $true
        $command.RedirectStandardOutput = $true
        $command.RedirectStandardError = $true
        $command.WorkingDirectory = $PSScriptRoot
        foreach ($key in @($command.Environment.Keys)) {
            if ($key -match '^(COORDINATOR_|RUNNER_|DINGTALK_|SPECUS_ENROLLMENT_|SPECUS_VALIDATION_)' -or $key -eq 'CODEX_BIN') {
                [void]$command.Environment.Remove($key)
            }
        }
        $command.Environment['COORDINATOR_URL'] = $Origin
        $processVariable = if($Component -eq 'runner') {
            if ($receipt.capabilities -contains 'browser') {
                if (!$ScriptRoot -or ![IO.Path]::IsPathFullyQualified($ScriptRoot)) {
                    throw '浏览器验证需要指定含受信 playwright-core 的样本根目录绝对路径。'
                }
                $sampleRoot = Get-Item -LiteralPath $ScriptRoot
                if (!$sampleRoot.PSIsContainer -or $sampleRoot.Attributes.HasFlag([IO.FileAttributes]::ReparsePoint)) {
                    throw '请选择可信样本目录。'
                }
                $command.Environment['SPECUS_VALIDATION_SCRIPT_ROOT'] = $sampleRoot.FullName
                foreach ($pair in @(@{name='SPECUS_VALIDATION_NODE';path=$NodeExecutable},
                    @{name='SPECUS_VALIDATION_BROWSER';path=$BrowserExecutable})) {
                    if (!$pair.path) { continue }
                    if (![IO.Path]::IsPathFullyQualified($pair.path)) { throw '请指定本机工具的绝对路径。' }
                    $command.Environment[$pair.name] = (Get-OrdinaryFile $pair.path).FullName
                }
            }
            if ($receipt.capabilities -contains 'codex') {
                if (!$CodexExecutable -or ![IO.Path]::IsPathFullyQualified($CodexExecutable)) {
                    throw 'Codex 验证需要指定已检查的 Codex 可执行文件绝对路径。'
                }
                $command.Environment['CODEX_BIN'] = (Get-OrdinaryFile $CodexExecutable).FullName
            }
            'SPECUS_ENROLLMENT_RUNNER_TOKEN'
        } else { 'SPECUS_ENROLLMENT_INSPECTOR_TOKEN' }
        try {
            $command.Environment[$processVariable] = [Net.NetworkCredential]::new('component',$credential).Password
            $process = [Diagnostics.Process]::Start($command)
        } finally { [void]$command.Environment.Remove($processVariable) }
        if (!$process) { throw '无法启动组件验证进程。' }
        try {
            $discardOutput = $process.StandardOutput.BaseStream.CopyToAsync([IO.Stream]::Null)
            $discardError = $process.StandardError.BaseStream.CopyToAsync([IO.Stream]::Null)
            if (!$process.WaitForExit(150000)) {
                if (!$process.HasExited) { $process.Kill($true) }
                [void]$process.WaitForExit(5000)
                throw '本机组件验证超时。请回工作台检查本轮回执，修复后从原节点重试。'
            }
            if ($process.ExitCode -ne 0) {
                throw "组件验证命令失败（退出码 $($process.ExitCode)）。请回工作台核对本轮状态后重试。"
            }
            [pscustomobject]@{
                Component=$Component
                NodeId=$receipt.node_id
                State='component_command_completed'
                Verification='check_workbench_receipt'
            }
        } finally { $process.Dispose() }
    } finally { $credential.Dispose() }
}

$manifest = if ($Action -ne 'RegisterManager') { Read-Payload $PSScriptRoot } else { $null }
$packageHash = if ($manifest -and ($PackageZip -or $Action -in 'Install','Enroll')) { Confirm-OriginalPackage $manifest }
$installPath = $null
$enrollment = $null
$validation = $null
$rotation = $null
$managerTask = $null
$origin = if ($Action -in 'Enroll','CheckValidation','ValidateOnce','StageRotation','CompleteRotation') { Get-CoordinatorOrigin }
if ($Action -in 'Install','Enroll') {
    $installPath = Install-Release $manifest
    [void][IO.Directory]::CreateDirectory([IO.Path]::GetFullPath($WorkRoot))
}
$bin = [IO.Path]::GetFullPath((Join-Path $InstallRoot 'bin'))
if ($Action -eq 'RegisterManager') {
    $launchFile = Join-Path $InstallRoot 'profile/launch.json'
    $managerScript = Join-Path $bin 'Manage-Node.ps1'
    if (!(Test-Path -LiteralPath $launchFile) -or !(Test-Path -LiteralPath $managerScript)) {
        throw '节点尚未安装或登记，无法注册本机管理进程自启。'
    }
    $cfg = Get-Content -LiteralPath $launchFile -Raw | ConvertFrom-Json -AsHashtable
    if ($CodexExecutable -and (Test-Path -LiteralPath $CodexExecutable -PathType Leaf)) {
        $cfg.codexBin = [IO.Path]::GetFullPath($CodexExecutable)
        $tmp = $launchFile + '.' + [guid]::NewGuid()
        Write-NewState $tmp $cfg
        [IO.File]::Move($tmp, $launchFile, $true)
    }
    $nodeShort = ($cfg.node -replace '[^A-Za-z0-9_-]','')
    if ($nodeShort.Length -gt 24) { $nodeShort = $nodeShort.Substring(0, 24) }
    $taskName = "SPECUS-ExecutionNode-Manager-$nodeShort"
    $pwshExe = (Get-Process -Id $PID).Path
    $taskAction = New-ScheduledTaskAction -Execute $pwshExe -Argument ('-NoProfile -NonInteractive -WindowStyle Hidden -File "{0}"' -f $managerScript) -WorkingDirectory $bin
    $taskTrigger = New-ScheduledTaskTrigger -AtLogOn -User "$env:USERDOMAIN\$env:USERNAME"
    $taskPrincipal = New-ScheduledTaskPrincipal -UserId "$env:USERDOMAIN\$env:USERNAME" -LogonType Interactive -RunLevel Limited
    $taskSettings = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -ExecutionTimeLimit ([TimeSpan]::Zero) -RestartCount 3 -RestartInterval (New-TimeSpan -Minutes 1) -MultipleInstances IgnoreNew
    Register-ScheduledTask -TaskName $taskName -Action $taskAction -Trigger $taskTrigger -Principal $taskPrincipal -Settings $taskSettings -Description "SPECUS MA-41 Execution Node Manager ($($cfg.node))" -Force | Out-Null
    $managerTask = [pscustomobject]@{ TaskName = $taskName; User = "$env:USERDOMAIN\$env:USERNAME"; Script = $managerScript; RunLevel = 'Limited' }
    Write-Host "已以当前登记账号注册本机管理进程登录自启：$taskName"
}
if ($Action -eq 'Enroll') {
    $enrollment = Register-ExecutionNode $origin $packageHash
    $configuration=Join-Path $InstallRoot 'profile/launch.json'
    if(!(Test-Path -LiteralPath $configuration)){
        Write-NewState $configuration @{origin=$origin;package=$packageHash;registrationPackage=$packageHash;node=$enrollment.node_id;version=$manifest.version;sha=(Get-Sha256 "$installPath/release.json");data=(Join-Path ([IO.Path]::GetFullPath($WorkRoot)) $enrollment.node_id)}
    }
}
if($installPath -and $Action -eq 'Install' -and (Test-Path -LiteralPath "$InstallRoot/profile/launch.json")){
    $file=Join-Path $InstallRoot 'profile/launch.json'
    $cfg=Get-Content -LiteralPath $file -Raw|ConvertFrom-Json -AsHashtable
    $receipt=Get-Content -LiteralPath "$InstallRoot/profile/registration-receipt.json" -Raw|ConvertFrom-Json
    if($cfg.node -cne $receipt.node_id -or ($cfg.registrationPackage ?? $cfg.package) -cne $receipt.package_sha256){throw '原登记信息不一致'}
    $cfg.registrationPackage=$receipt.package_sha256
    $cfg.package=$packageHash
    $cfg.version=$manifest.version
    $cfg.sha=Get-Sha256 "$installPath/release.json"
    $tmp=$file+'.'+[guid]::NewGuid()
    Write-NewState $tmp $cfg
    [IO.File]::Move($tmp,$file,$true)
    Write-Host "保留原节点 $($cfg.node)。待在途工作结束后按顺序重启组件。"
}
if($installPath){
    [void][IO.Directory]::CreateDirectory($bin)
    foreach($name in 'Start-Inspector.ps1','Start-Runner.ps1','Manage-Node.ps1'){
        Copy-Item -LiteralPath (Join-Path $installPath $name) -Destination (Join-Path $bin $name) -Force
    }
}
if ($Action -in 'Install','Enroll','CheckValidation','ValidateOnce') {
    Write-Host "节点目录 $InstallRoot · 推荐以当前登记账号启动本机托管进程 Manage-Node.ps1（或分别启动 Inspector 与 Runner）："
    Write-Host ("& '"+(Join-Path $bin 'Manage-Node.ps1').Replace("'","''")+"'")
    foreach($name in 'Start-Inspector.ps1','Start-Runner.ps1'){
        Write-Host ("& '"+(Join-Path $bin $name).Replace("'","''")+"'")
    }
    Write-Host ("打开目录：Invoke-Item -LiteralPath '"+$bin.Replace("'","''")+"'")
    Write-Host "启动后原任务可能继续，新任务可能被领取。请在执行机详情核对上线影响。"
}
if ($Action -eq 'CheckValidation') { $validation = Read-ValidationRound $origin }
if ($Action -eq 'ValidateOnce') { $validation = Invoke-ComponentValidation $origin $manifest }
if ($Action -in 'StageRotation','CompleteRotation') {
    $rotation = Invoke-ComponentRotation $origin ($Action -eq 'CompleteRotation')
}
[pscustomobject]@{
    Action = $Action
    Version = if ($manifest) { $manifest.version } else { $null }
    Platform = 'Windows x64'
    PackageSha256 = $packageHash
    Runner = if ($manifest) { ($manifest.files | Where-Object { $_.name -ceq 'runner.exe' }) } else { $null }
    Inspector = if ($manifest) { ($manifest.files | Where-Object { $_.name -ceq 'runner-inspector.exe' }) } else { $null }
    InstalledTo = $installPath
    InspectorStart = (Join-Path $bin 'Start-Inspector.ps1')
    RunnerStart = (Join-Path $bin 'Start-Runner.ps1')
    ManagerStart = (Join-Path $bin 'Manage-Node.ps1')
    ManagerTask = $managerTask
    WorkDirectory = if ($installPath) { [IO.Path]::GetFullPath($WorkRoot) }
    Enrollment = $enrollment
    ValidationRound = $validation
    Rotation = $rotation
}
