#Requires -Version 7.0
[CmdletBinding()]
param(
    [Parameter(Mandatory)][ValidatePattern('^[A-Za-z0-9][A-Za-z0-9._-]{0,99}$')][string]$Revision,
    [Parameter(Mandatory)][string]$FrozenManifest,
    [Parameter(Mandatory)][string]$ArtifactDirectory,
    [Parameter(Mandatory)][string]$ReleaseNotesPath,
    [Parameter(Mandatory)][string]$OutputDirectory
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

$frozen = Get-Content -LiteralPath $FrozenManifest -Raw | ConvertFrom-Json -AsHashtable
$hashes = $frozen['artifacts']
if ($null -eq $hashes) { $hashes = $frozen['components'] }
if ($hashes -isnot [System.Collections.IDictionary]) { throw '冻结清单缺少 artifacts 或 components' }

$names = 'coordinator.exe', 'runner.exe', 'runner-inspector.exe'
$paths = [ordered]@{}
$components = [ordered]@{}
foreach ($name in $names) {
    $expected = $hashes[$name]
    if ($expected -is [System.Collections.IDictionary]) { $expected = $expected['sha256'] }
    if ($expected -isnot [string] -or $expected -notmatch '^[a-f0-9]{64}$') {
        throw "冻结清单缺少有效 SHA-256 ($name)"
    }
    $file = Get-Item -LiteralPath (Join-Path $ArtifactDirectory $name)
    if ($file.PSIsContainer -or $file.Attributes.HasFlag([IO.FileAttributes]::ReparsePoint) -or $file.Length -eq 0) {
        throw "制品不是普通非空文件 ($name)"
    }
    if ((Get-FileHash -LiteralPath $file.FullName).Hash -ne $expected) { throw "冻结制品 SHA-256 不匹配 ($name)" }
    $paths[$name] = $file.FullName
    $components[$name] = [ordered]@{ sha256 = $expected.ToLowerInvariant() }
}
if (@($components.Values | ForEach-Object { $_.sha256 } | Select-Object -Unique).Count -ne $names.Count) {
    throw '协调端、Runner 和 Inspector 必须为不同制品'
}

$notes = Get-Item -LiteralPath $ReleaseNotesPath
if ($notes.PSIsContainer -or $notes.Attributes.HasFlag([IO.FileAttributes]::ReparsePoint) -or
    $notes.Extension -ne '.md' -or $notes.Length -eq 0) {
    throw '发行说明必须为普通非空 Markdown 文件'
}
$paths['RELEASE-NOTES.md'] = $notes.FullName
$manifest = [ordered]@{ revision = $Revision; components = $components }
if ($frozen.Contains('schema')) { $manifest['schema'] = $frozen['schema'] }

$destination = [IO.Path]::GetFullPath($OutputDirectory)
[void][IO.Directory]::CreateDirectory($destination)
$archivePath = Join-Path $destination "specus-$Revision-windows-x64.zip"
if (Test-Path -LiteralPath $archivePath) { throw '该版本的发行包已存在' }
$temporary = Join-Path $destination ('.specus-' + [guid]::NewGuid().ToString('N') + '.zip')
try {
    $archive = [IO.Compression.ZipFile]::Open($temporary, [IO.Compression.ZipArchiveMode]::Create)
    try {
        foreach ($pair in $paths.GetEnumerator()) {
            $null = [IO.Compression.ZipFileExtensions]::CreateEntryFromFile($archive, $pair.Value, $pair.Key)
        }
        $writer = [IO.StreamWriter]::new($archive.CreateEntry('components.json').Open())
        try { $writer.Write(($manifest | ConvertTo-Json -Depth 6)) } finally { $writer.Dispose() }
    } finally { $archive.Dispose() }

    $archive = [IO.Compression.ZipFile]::OpenRead($temporary)
    try {
        foreach ($name in $names) {
            $stream = $archive.GetEntry($name).Open()
            try { $actual = (Get-FileHash -InputStream $stream).Hash } finally { $stream.Dispose() }
            if ($actual -ne $components[$name].sha256) { throw "ZIP 内制品 SHA-256 不匹配 ($name)" }
        }
    } finally { $archive.Dispose() }
    $digest = (Get-FileHash -LiteralPath $temporary).Hash.ToLowerInvariant()
    [IO.File]::Move($temporary, $archivePath)
} finally {
    if ([IO.File]::Exists($temporary)) { [IO.File]::Delete($temporary) }
}

[pscustomobject]@{ package = $archivePath; sha256 = $digest; components = $components }
