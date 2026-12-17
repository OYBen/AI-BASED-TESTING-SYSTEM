#Requires -Version 7.0
[CmdletBinding()]
param(
    [Parameter(Mandatory)][uri]$CoordinatorUrl,
    [Parameter(Mandatory)][string]$WorkRoot,
    [ValidateSet('codex','script','browser')][string[]]$Capabilities = @(),
    [string]$ScriptRoot,
    [string]$CodexPath,
    [string]$ExpectedCodexVersion,
    [string]$NodePath
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

function New-Check([string]$Step, [bool]$Passed, [string]$Details, [string]$RetryHint) {
    [pscustomobject]@{ step = $Step; passed = $Passed; details = $Details; retryHint = $RetryHint }
}

function Resolve-Application([string]$Path, [string]$Name) {
    if ($Path) {
        $file = Get-Item -LiteralPath $Path -ErrorAction SilentlyContinue
        if ($file -and !$file.PSIsContainer -and $file.Extension -eq '.exe') { return $file.FullName }
        return $null
    }
    $application = Get-Command $Name -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($application) { return $application.Source }
}

function Invoke-ProbeProcess([string]$Path, [string[]]$Arguments, [string]$Directory, [int]$TimeoutMs = 15000) {
    $start = [Diagnostics.ProcessStartInfo]::new($Path)
    $start.WorkingDirectory = $Directory
    $start.UseShellExecute = $false
    $start.CreateNoWindow = $true
    $start.RedirectStandardOutput = $true
    $start.RedirectStandardError = $true
    foreach ($argument in $Arguments) { $start.ArgumentList.Add($argument) }
    $process = [Diagnostics.Process]::Start($start)
    try {
        $stdout = $process.StandardOutput.ReadToEndAsync()
        $stderr = $process.StandardError.ReadToEndAsync()
        if (!$process.WaitForExit($TimeoutMs)) {
            $process.Kill($true)
            return [pscustomobject]@{ exitCode = -1; stdout = '' }
        }
        if (!$stdout.Wait(1000) -or !$stderr.Wait(1000)) { return [pscustomobject]@{ exitCode = -1; stdout = '' } }
        return [pscustomobject]@{ exitCode = $process.ExitCode; stdout = $stdout.Result.Trim() }
    } finally { $process.Dispose() }
}

function Test-WorkDirectory([string]$Path) {
    try {
        $directory = Get-Item -LiteralPath $Path
        if (!$directory.PSIsContainer) { throw '工作目录不是目录' }
        $probe = Join-Path $directory.FullName ('.specus-write-check-' + [guid]::NewGuid())
        $stream = [IO.File]::Open($probe, [IO.FileMode]::CreateNew)
        try { $stream.WriteByte(1) } finally { $stream.Dispose() }
        [IO.File]::Delete($probe)
        return New-Check 'work_directory' $true '已实际试写并删除探测文件。' ''
    } catch {
        return New-Check 'work_directory' $false '当前运行账号无法完成目录写入检查。' '在向导核对工作目录、写权限和磁盘空间，然后重新检查。'
    }
}

function Test-Coordinator([uri]$Origin) {
    $trusted = $Origin.IsAbsoluteUri -and !$Origin.UserInfo -and !$Origin.Query -and !$Origin.Fragment -and
        $Origin.AbsolutePath -eq '/' -and ($Origin.Scheme -eq 'https' -or ($Origin.Scheme -eq 'http' -and $Origin.IsLoopback))
    if (!$trusted) { return New-Check 'coordinator' $false '平台地址必须为可信 HTTPS 或本机 HTTP 的根地址。' '从经办人处核对平台地址。' }
    try {
        $url = [uri]::new($Origin, '/healthz')
        $response = Invoke-WebRequest -Uri $url -Method Get -MaximumRedirection 0 -TimeoutSec 6 -SkipHttpErrorCheck
        if ([int]$response.StatusCode -eq 204) { return New-Check 'coordinator' $true '平台健康接口返回 HTTP 204。' '' }
        return New-Check 'coordinator' $false "平台返回 HTTP $([int]$response.StatusCode)。" '核对平台地址和服务状态后重查。'
    } catch { return New-Check 'coordinator' $false '无法连接平台健康接口。' '核对网络、平台地址和证书后重查。' }
}

function Test-Codex([string]$Executable, [string]$Expected, [string]$Directory) {
    if (!$Executable) { return New-Check 'codex' $false '未找到 Codex CLI。' '从工作台确认支持的版本后安装 Codex，并在向导重查。' }
    try {
        $version = Invoke-ProbeProcess $Executable @('--version') $Directory
        if ($version.exitCode -ne 0 -or $version.stdout -notmatch '^codex-cli (\S+)$') { throw '无法读取 Codex 版本' }
        if ($Expected -and $Matches[1] -ne $Expected) {
            return New-Check 'codex' $false "已启动 $($version.stdout)，与所需版本 $Expected 不符。" '在向导确认复用或安装发行清单中的版本。'
        }
        $auth = Invoke-ProbeProcess $Executable @('login','status') $Directory
        if ($auth.exitCode -ne 0) {
            return New-Check 'codex' $false "已启动 $($version.stdout)，认证检查未通过。" '用实际执行机运行账号完成 Codex 登录后重查。'
        }
        return New-Check 'codex' $true "已启动 $($version.stdout) 并检查本地登录状态。" ''
    } catch { return New-Check 'codex' $false '无法启动 Codex 或读取本地认证状态。' '核对运行账号和 Codex 路径后重查。' }
}

$checks = @((Test-WorkDirectory $WorkRoot), (Test-Coordinator $CoordinatorUrl))
$currentDirectory = (Get-Location).Path
if ('codex' -in $Capabilities) { $checks += Test-Codex (Resolve-Application $CodexPath 'codex.exe') $ExpectedCodexVersion $currentDirectory }

if ('script' -in $Capabilities -or 'browser' -in $Capabilities) {
    $node = Resolve-Application $NodePath 'node.exe'
    $nodeReady = $false
    try {
        if ($node) {
            $nodeResult = Invoke-ProbeProcess $node @('--version') $currentDirectory
            $nodeReady = $nodeResult.exitCode -eq 0 -and $nodeResult.stdout -match '^v[0-9]+\.'
        }
    } catch { $nodeReady = $false }
    if ($nodeReady) { $checks += New-Check 'node' $true "已启动 Node.js $($nodeResult.stdout)。" '' }
    else { $checks += New-Check 'node' $false 'Node.js 未就绪。' '按发行说明准备样本所需的 Node.js 后重查。' }
}

if ('browser' -in $Capabilities) {
    $sample = if ($ScriptRoot) { Get-Item -LiteralPath $ScriptRoot -ErrorAction SilentlyContinue }
    $browserReady = $false
    if ($nodeReady -and $sample -and $sample.PSIsContainer) {
        $source = @'
const fs = require('node:fs');
const { chromium } = require('playwright-core');
(async () => {
  const browser = await chromium.launch({
    headless: true,
    ...(fs.existsSync(chromium.executablePath()) ? {} : { channel: 'chrome' }),
  });
  try {
    const page = await browser.newPage();
    await page.setContent('<title>SPECUS browser readiness</title>');
    if ((await page.title()) !== 'SPECUS browser readiness') process.exitCode = 1;
  } finally { await browser.close(); }
})().catch(() => { process.exitCode = 1; });
'@
        try { $browserReady = (Invoke-ProbeProcess $node @('-e',$source) $sample.FullName 25000).exitCode -eq 0 }
        catch { $browserReady = $false }
    }
    if ($browserReady) { $checks += New-Check 'browser' $true '样本依赖已启动 Chromium 并读取本地合成页面。' '' }
    else { $checks += New-Check 'browser' $false '无法使用样本依赖启动 Chromium。' '核对受信样本目录、Playwright 依赖和 Chromium 或 Chrome 安装后重查。' }
}

[pscustomobject]@{ ready = @($checks | Where-Object { !$_.passed }).Count -eq 0; checks = @($checks) }
