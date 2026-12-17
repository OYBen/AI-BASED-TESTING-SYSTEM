<#
.SYNOPSIS
W4-05: Pre-release Schema Immutability & Backup Upgrade Smoke Gate.
1. Verifies that previously committed historical migration SQL files (`*[0-9].sql`) are not modified in place.
2. Copies a real backup SQLite DB to an isolated temp directory, boots the candidate coordinator on a loopback port
   to execute all migrations, and verifies PRAGMA user_version, quick_check, foreign_key_check, and core views.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$RepoRoot,
    [string]$BackupDatabase,
    [string]$BackupFence,
    [string]$CandidateExecutable,
    [int]$ExpectedSchema = 124,
    [int]$SmokePort = 18796,
    [switch]$AllowSchemaEdit
)

$ErrorActionPreference = 'Stop'

# 1. Historical migration SQL immutability check
if (-not $AllowSchemaEdit) {
    Push-Location $RepoRoot
    try {
        $modifiedSql = @(git diff --name-only HEAD -- 'crates/coordinator/src/store/*[0-9].sql' 2>$null)
        if ($modifiedSql.Count -gt 0) {
            throw ("Historical migration SQL modified in-place (create a new schema version instead): " + ($modifiedSql -join ', '))
        }
        Write-Output 'MIGRATION_IMMUTABILITY_OK'
    } finally {
        Pop-Location
    }
}

# 2. Optional real backup DB upgrade smoke
if (-not [string]::IsNullOrWhiteSpace($BackupDatabase) -and -not [string]::IsNullOrWhiteSpace($CandidateExecutable)) {
    if (-not (Test-Path -LiteralPath $BackupDatabase -PathType Leaf)) {
        throw "BackupDatabase not found: $BackupDatabase"
    }
    if (-not (Test-Path -LiteralPath $CandidateExecutable -PathType Leaf)) {
        throw "CandidateExecutable not found: $CandidateExecutable"
    }
    $tmp = Join-Path $env:TEMP ('specus-mig-gate-' + [guid]::NewGuid().ToString('N').Substring(0, 8))
    $evDir = Join-Path $tmp 'evidence'
    $errLog = Join-Path $tmp 'stderr.log'
    New-Item -ItemType Directory -Path $evDir -Force | Out-Null
    $testDb = Join-Path $tmp 'upgrade.sqlite'
    Copy-Item -LiteralPath $BackupDatabase -Destination $testDb -Force
    $fenceSrc = if (-not [string]::IsNullOrWhiteSpace($BackupFence)) {
        $BackupFence
    } else {
        $sibling = Join-Path (Split-Path $BackupDatabase -Parent) 'fence.sqlite'
        if (Test-Path -LiteralPath $sibling -PathType Leaf) { $sibling } else { '' }
    }
    $testFence = Join-Path $tmp 'upgrade.conversation-fence.sqlite'
    if ($fenceSrc -and (Test-Path -LiteralPath $fenceSrc -PathType Leaf)) {
        Copy-Item -LiteralPath $fenceSrc -Destination $testFence -Force
    }

    $prevEnv = @{}
    $overrides = @{
        COORDINATOR_ADDR = "127.0.0.1:$SmokePort"
        COORDINATOR_DB = $testDb
        COORDINATOR_CONVERSATION_FENCE_PATH = $testFence
        COORDINATOR_EVIDENCE_DIR = $evDir
        COORDINATOR_INITIALIZE_CONVERSATION_FENCE = if ($fenceSrc) { '0' } else { '1' }
        COORDINATOR_INTAKE_TOKEN = 'mig-gate-intake-0123456789abcdef0123456789'
        COORDINATOR_RUNNER_TOKEN = 'mig-gate-runner-0123456789abcdef0123456789'
        COORDINATOR_WORKSPACE_AUTH_ADMIN_TOKEN = 'mig-gate-wsadmin-0123456789abcdef0123456789'
        COORDINATOR_ENABLE_WORKBENCH = '1'
    }
    foreach ($k in $overrides.Keys) {
        $prevEnv[$k] = [Environment]::GetEnvironmentVariable($k, 'Process')
        [Environment]::SetEnvironmentVariable($k, $overrides[$k], 'Process')
    }

    $proc = $null
    try {
        $proc = Start-Process -FilePath $CandidateExecutable -PassThru -WindowStyle Hidden -RedirectStandardError $errLog
        $ready = $false
        for ($i = 0; $i -lt 30; $i++) {
            if ($proc.HasExited) { break }
            try {
                $h = Invoke-WebRequest "http://127.0.0.1:$SmokePort/healthz" -NoProxy -TimeoutSec 2
                if ($h.StatusCode -eq 204) { $ready = $true; break }
            } catch { Start-Sleep -Milliseconds 250 }
        }
        if (-not $ready) {
            $errText = if (Test-Path $errLog) { Get-Content $errLog -Raw } else { '' }
            throw "Candidate failed to boot during backup upgrade smoke. stderr=$errText"
        }
    } finally {
        if ($proc -and -not $proc.HasExited) { Stop-Process -Id $proc.Id -Force }
        foreach ($k in $overrides.Keys) {
            [Environment]::SetEnvironmentVariable($k, $prevEnv[$k], 'Process')
        }
    }

    # Verify migrated DB schema, integrity, FK check, and core views
    $py = @'
import json, sqlite3, sys
from pathlib import Path
db = sqlite3.connect(Path(sys.argv[1]).resolve().as_uri() + '?mode=ro', uri=True)
expected = int(sys.argv[2])
ver = db.execute("PRAGMA user_version").fetchone()[0]
qc = db.execute("PRAGMA quick_check").fetchone()[0]
fk = db.execute("PRAGMA foreign_key_check").fetchall()
assert ver == expected, f"Expected schema {expected}, got {ver}"
assert qc == "ok", f"quick_check failed: {qc}"
assert len(fk) == 0, f"foreign_key_check failed: {fk[:3]}"
counts = {}
for tbl in (
    "task_effective_projection",
    "runtime_assist_requests",
    "task_lifecycle_offline_reconciliations",
    "external_inspector_alerts",
    "master_planning_unreconciled_leases",
):
    counts[tbl] = db.execute(f"SELECT COUNT(*) FROM {tbl}").fetchone()[0]
print(json.dumps({"schema": ver, "quick_check": qc, "fk_errors": 0, "counts": counts}))
'@
    try {
        $out = $py | python - $testDb $ExpectedSchema
        if ($LASTEXITCODE -ne 0) { throw "Migration verification Python check failed" }
        Write-Output ("MIGRATION_SMOKE_OK " + $out)
    } finally {
        Start-Sleep -Milliseconds 200
        Remove-Item -LiteralPath $tmp -Recurse -Force -ErrorAction SilentlyContinue
    }
}
