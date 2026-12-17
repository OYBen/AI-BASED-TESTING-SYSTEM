#Requires -Version 7.0
[CmdletBinding()]
param(
    [Parameter(Mandatory)][ValidatePattern('^[0-9][A-Za-z0-9._-]{0,63}$')][string]$Version,
    [Parameter(Mandatory)][ValidatePattern('^[0-9][A-Za-z0-9._-]{0,63}$')][string]$RunnerVersion,
    [Parameter(Mandatory)][string]$RunnerPath,
    [Parameter(Mandatory)][ValidatePattern('^[0-9a-fA-F]{64}$')][string]$RunnerSha256,
    [Parameter(Mandatory)][ValidatePattern('^[0-9][A-Za-z0-9._-]{0,63}$')][string]$InspectorVersion,
    [Parameter(Mandatory)][string]$InspectorPath,
    [Parameter(Mandatory)][ValidatePattern('^[0-9a-fA-F]{64}$')][string]$InspectorSha256,
    [Parameter(Mandatory)][string]$InstallerPath,
    [string[]]$InstallerSupportFile = @(),
    [Parameter(Mandatory)][string]$ReleaseNotesPath,
    [Parameter(Mandatory)][string[]]$SupportedModes,
    [Parameter(Mandatory)][string[]]$Prerequisites,
    [Parameter(Mandatory)][string]$OutputDirectory
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

function Get-Payload([string]$Path, [string]$Name) {
    $file = Get-Item -LiteralPath $Path
    if ($file.PSIsContainer -or $file.Attributes.HasFlag([IO.FileAttributes]::ReparsePoint)) {
        throw "发行包只接受普通源文件 ($Name)"
    }
    [byte[]]$bytes = [IO.File]::ReadAllBytes($file.FullName)
    if ($bytes.Length -eq 0) { throw "源文件为空 ($Name)" }
    [pscustomobject]@{
        name = $Name
        path = $file.FullName
        bytes = $bytes
        sha256 = [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($bytes)).ToLowerInvariant()
    }
}

function Get-WindowsComponent([string]$Path, [string]$Name, [string]$ExpectedSha256) {
    $item = Get-Payload $Path $Name
    if ($item.sha256 -ne $ExpectedSha256) { throw "冻结组件 SHA-256 不匹配 ($Name)" }
    $b = $item.bytes
    if ($b.Length -lt 64 -or [BitConverter]::ToUInt16($b, 0) -ne 0x5A4D) {
        throw "组件不是 Windows PE 程序 ($Name)"
    }
    $header = [BitConverter]::ToInt32($b, 60)
    if ($header -lt 64 -or $header -gt $b.Length - 26 -or
        [BitConverter]::ToUInt32($b, $header) -ne 0x4550 -or
        [BitConverter]::ToUInt16($b, $header + 4) -ne 0x8664 -or
        [BitConverter]::ToUInt16($b, $header + 24) -ne 0x20B) {
        throw "组件必须为 Windows x64 ($Name)"
    }
    return $item
}

function Add-ArchiveEntry($Archive, [string]$Name, [byte[]]$Bytes) {
    $entry = $Archive.CreateEntry($Name, [IO.Compression.CompressionLevel]::Optimal)
    $stream = $entry.Open()
    try { $stream.Write($Bytes, 0, $Bytes.Length) } finally { $stream.Dispose() }
}

if ([IO.Path]::GetExtension($InstallerPath) -ne '.ps1') { throw '安装入口必须为 PowerShell 脚本' }
if ([IO.Path]::GetExtension($ReleaseNotesPath) -ne '.md') { throw '发行说明必须为 Markdown 文件' }
$payloads = @(
    Get-WindowsComponent $RunnerPath 'runner.exe' $RunnerSha256
    Get-WindowsComponent $InspectorPath 'runner-inspector.exe' $InspectorSha256
    Get-Payload $InstallerPath 'Install-ExecutionNode.ps1'
    Get-Payload $ReleaseNotesPath 'RELEASE-NOTES.md'
)
foreach ($path in $InstallerSupportFile) {
    $name = [IO.Path]::GetFileName($path)
    if ($name -notmatch '^[A-Za-z0-9][A-Za-z0-9._-]{0,95}\.(ps1|psm1|md)$') {
        throw "不支持的安装附属文件 ($name)"
    }
    if ($name -in $payloads.name) { throw "发行包文件重复 ($name)" }
    $payloads += Get-Payload $path $name
}

if ($payloads[0].sha256 -eq $payloads[1].sha256) { throw 'Runner 与 Inspector 必须为不同的冻结组件' }

$manifest = [ordered]@{
    schemaVersion = 1
    version = $Version
    os = 'windows'
    architecture = 'x64'
    supportedModes = @($SupportedModes)
    prerequisites = @($Prerequisites)
    installer = 'Install-ExecutionNode.ps1'
    releaseNotes = 'RELEASE-NOTES.md'
    components = @(
        [ordered]@{ name = 'Runner'; file = 'runner.exe'; version = $RunnerVersion }
        [ordered]@{ name = 'Inspector'; file = 'runner-inspector.exe'; version = $InspectorVersion }
    )
    files = @($payloads | ForEach-Object { [ordered]@{
        name = $_.name
        sizeBytes = $_.bytes.Length
        sha256 = $_.sha256
    } })
}

$destination = [IO.Path]::GetFullPath($OutputDirectory)
[void][IO.Directory]::CreateDirectory($destination)
$baseName = "specus-execution-node-$Version-windows-x64"
$archivePath = Join-Path $destination "$baseName.zip"
$catalogPath = Join-Path $destination "$baseName.json"
if ((Test-Path -LiteralPath $archivePath) -or (Test-Path -LiteralPath $catalogPath)) {
    throw '该版本的发行文件已存在'
}
$archiveCreated = $false
$catalogCreated = $false
try {
    $fileStream = [IO.File]::Open($archivePath, [IO.FileMode]::CreateNew)
    $archiveCreated = $true
    try {
        $archive = [IO.Compression.ZipArchive]::new($fileStream, [IO.Compression.ZipArchiveMode]::Create, $true)
        try {
            foreach ($item in $payloads) { Add-ArchiveEntry $archive $item.name $item.bytes }
            $manifestBytes = [Text.Encoding]::UTF8.GetBytes(($manifest | ConvertTo-Json -Depth 5))
            Add-ArchiveEntry $archive 'release.json' $manifestBytes
        } finally { $archive.Dispose() }
    } finally { $fileStream.Dispose() }

    $catalog = [ordered]@{
        package = "$baseName.zip"
        sizeBytes = (Get-Item -LiteralPath $archivePath).Length
        sha256 = (Get-FileHash -LiteralPath $archivePath -Algorithm SHA256).Hash.ToLowerInvariant()
        manifest = $manifest
    }
    $catalogStream = [IO.File]::Open($catalogPath, [IO.FileMode]::CreateNew)
    $catalogCreated = $true
    try {
        $catalogBytes = [Text.Encoding]::UTF8.GetBytes(($catalog | ConvertTo-Json -Depth 8))
        $catalogStream.Write($catalogBytes, 0, $catalogBytes.Length)
    } finally { $catalogStream.Dispose() }
} catch {
    if ($catalogCreated) { [IO.File]::Delete($catalogPath) }
    if ($archiveCreated) { [IO.File]::Delete($archivePath) }
    throw
}

[pscustomobject]@{ package = $archivePath; catalog = $catalogPath; sha256 = $catalog.sha256 }
