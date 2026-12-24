[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Manifest,
    [Parameter(Mandatory)][string]$OutputDirectory,
    [ValidateSet('Validate','Publish','Recover','ResumePublished')][string]$Mode='Validate',
    [string]$PauseOperation,
    [string]$PublicationReceipt,
    [string]$InterruptedPublicationReceipt,
    [switch]$Execute,
    [switch]$EnableCompatibleRecovery
)
$ErrorActionPreference='Stop'
Set-StrictMode -Version 3
$base='http://127.0.0.1:8791'
$stateTool=Join-Path $PSScriptRoot 'cutover-state.py'
$plan=Get-Content -Raw -LiteralPath $Manifest|ConvertFrom-Json -AsHashtable
$useCompatibleRecovery=$Mode -eq 'Recover' -or $EnableCompatibleRecovery
$artifacts=@('candidate','runner','inspector')
if($useCompatibleRecovery){$artifacts+='recovery'}

function Sha([string]$Path) {
    (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash.ToLowerInvariant()
}
function Verify-File($Artifact) {
    if($Artifact.sha256 -cnotmatch '^[0-9a-f]{64}$' -or !(Test-Path -LiteralPath $Artifact.path -PathType Leaf) -or
        (Sha $Artifact.path) -cne $Artifact.sha256){throw 'Artifact missing or SHA mismatch'}
}
function Verify-CompiledAssets($Candidate) {
    @'
from hashlib import sha256
from mmap import ACCESS_READ, mmap
from pathlib import Path
import sys
coordinator, asset_root, js_hash, css_hash, schema = sys.argv[1:]
with Path(coordinator).open("rb") as source, mmap(source.fileno(), 0, access=ACCESS_READ) as binary:
    for name, expected in (("platform.js", js_hash), ("platform.css", css_hash)):
        content = (Path(asset_root) / name).read_bytes()
        assert sha256(content).hexdigest() == expected and binary.find(content) >= 0, name
    if int(schema) >= 129:
        for name in ("insight.py", "observer.py", "adoption.py", "evidence_trace.py", "improvements.py"):
            data = (Path(coordinator).parent / name).read_bytes()
            if not data or binary.find(data) < 0:
                raise ValueError(f"Runtime companion missing or mismatched: {name}")
'@ | python - $Candidate.path $Candidate.assetRoot $Candidate.workbenchAssets['platform.js'] $Candidate.workbenchAssets['platform.css'] $Candidate.schema
    if($LASTEXITCODE){throw 'Frozen workbench assets do not match the executable and manifest'}
}
function State([string[]]$Arguments) {
    $result=python $stateTool @Arguments
    if($LASTEXITCODE){throw "SQLite state check failed: $($Arguments[0])"}
    if($result){$result|ConvertFrom-Json -AsHashtable}
}
function Verify-Fence([string]$Database,[string]$Fence) {
    if((Resolve-Path -LiteralPath $Database).Path -eq (Resolve-Path -LiteralPath $Fence).Path){throw 'Independent fence required'}
    @'
from pathlib import Path
import sqlite3, sys
sql = "SELECT family,watermark FROM conversation_recovery_state WHERE singleton=1"
def read(path):
    with sqlite3.connect(Path(path).resolve().as_uri()+"?mode=ro", uri=True) as db:
        assert db.execute("PRAGMA quick_check").fetchone() == ("ok",)
        return db.execute(sql).fetchone()
business, fence = map(read, sys.argv[1:])
assert business is not None and business == fence
'@ | python - $Database $Fence
    if($LASTEXITCODE){throw 'Business database and independent fence do not match'}
}
function Same($Left,$Right) {
    ($Left|ConvertTo-Json -Compress -Depth 25) -ceq ($Right|ConvertTo-Json -Compress -Depth 25)
}
function Listener {
    $rows=@(netstat -ano -p tcp | Select-String '^\s*TCP\s+(\S+:8791)\s+\S+\s+LISTENING\s+(\d+)\s*$')
    if($LASTEXITCODE){throw 'Could not enumerate 8791 listeners'}
    if(!$rows.Count){return}
    $entry=$rows[0].Matches[0].Groups
    if($rows.Count -ne 1 -or $entry[1].Value -cne '127.0.0.1:8791'){throw 'Unexpected 8791 listener'}
    Get-Process -Id ([int]$entry[2].Value)
}
function Confirm-Owner($Process,$Artifact) {
    $owner=Listener
    if(!$owner -or $owner.Id -ne $Process.Id -or (Sha $owner.Path) -cne $Artifact.sha256){
        throw 'The 8791 listener identity changed'
    }
}
function New-Token {
    [Convert]::ToHexString([Security.Cryptography.RandomNumberGenerator]::GetBytes(32))
}
function Confirm-SourceReceipt([switch]$RequireHistoricalIdentity) {
    $liveRelease=Get-Content -LiteralPath $plan.live.releaseReceipt -Raw|ConvertFrom-Json -AsHashtable
    $previousCandidate=$null
    if($plan.live['sourceManifest']){
        Verify-File @{path=$plan.live.sourceManifest;sha256=$liveRelease.manifestSha256}
        $previousManifest=Get-Content -LiteralPath $plan.live.sourceManifest -Raw|ConvertFrom-Json -AsHashtable
        $previousCandidate=$previousManifest.candidate
        if($liveRelease.outcome -notin @('published_master_closed','resumed_published_master_closed') -or
            $previousManifest.candidate.sha256 -cne $plan.source.sha256 -or $liveRelease.launch.schema -ne $plan.source.schema -or
            $liveRelease.launch.httpRevision -cne $plan.source.httpRevision){
            throw 'Source release receipt does not match its previous manifest'
        }
        $previousPaths=$previousManifest.live
    }else{
        $previousPaths=@{database=$liveRelease.db;evidence=$liveRelease.evidence;fence=$liveRelease.launch.conversationFence}
    }
    if($previousPaths.database -ne $plan.live.database -or $previousPaths.evidence -ne $plan.live.evidence -or
        $previousPaths.fence -ne $plan.live.fence -or $liveRelease.launch.sha256 -cne $plan.source.sha256){
        throw 'Live paths do not match the last approved publication'
    }
    if($RequireHistoricalIdentity){
        if($liveRelease.outcome -notin @('published_master_closed','resumed_published_master_closed') -or
            $liveRelease.launch.schema -ne $plan.source.schema -or
            $liveRelease.launch.httpRevision -cne $plan.source.httpRevision -or
            ($previousCandidate -and ($previousCandidate.schema -ne $plan.source.schema -or
                $previousCandidate.httpRevision -cne $plan.source.httpRevision))){
            throw 'Historical source version does not match the publication metadata'
        }
        if(!$plan.source['path']){
            if(!$previousCandidate -or !$previousCandidate['path']){throw 'Offline validation requires the historical source executable'}
            Verify-File $previousCandidate
        }
    }
    $liveRelease
}
function Check-Drivers([int]$ValidationOwner=0) {
    $pre=$ValidationOwner -gt 0
    if($PauseOperation -or ($pre -and $plan.source.schema -ge 115)){
        if($pre -and !$PauseOperation){
            $state=python "$PSScriptRoot/target_gate.py" inspect $plan.live.database '-' | ConvertFrom-Json
            if($LASTEXITCODE -or !$state -or $state.paused){throw 'Target unavailable for publication'}
        }else{
            python "$PSScriptRoot/target_gate.py" check $plan.live.database $PauseOperation | Out-Null
            if($LASTEXITCODE){throw 'Target gate or safe point lost'}
        }
    }
    $drivers=@(Get-CimInstance Win32_Process|Where-Object {
        $_.ProcessId -ne $PID -and ($_.Name -match '^runner(-inspector)?\.exe$' -or
        ($_.Name -match '^(node|python|pwsh|powershell)\.exe$' -and
        $_.CommandLine -match '(adapters[\\/]dingtalk[\\/](?:master-)?stream\.mjs|managed-stream-host\.mjs|v52-workflow-service\.(ps1|mjs)|leader-once|runner-once)'))
    })
    foreach($p in $drivers){
        if(!$p.ExecutablePath -or !$p.CommandLine){
            if(!(Get-Process -Id $p.ProcessId -ErrorAction SilentlyContinue)){continue}
            throw 'Unidentified driver'
        }
        if($pre -and $p.Name -eq 'node.exe' -and $p.ParentProcessId -eq $ValidationOwner -and
           $p.ExecutablePath -eq $plan.sourceManagedDingTalkRuntime.node.path -and
           $p.CommandLine.Replace('\','/').Contains($plan.sourceManagedDingTalkRuntime.stream.path.Replace('\','/'))){continue}
        if(!$PauseOperation -and !$pre){throw 'Active driver requires managed target coordination'}
        if($p.Name -notmatch '^runner(-inspector)?\.exe$'){throw 'Conflicting channel or workflow driver'}
        $component=if($p.Name -eq 'runner.exe'){'runner'}else{'inspector'}
        $verb=if($component -eq 'runner'){'dispatch-watch|worker-once|team-once|master-planning-watch'}else{'worker-ready|master-retry|master-watch'}
        # A resident desktop host owns no task lease. Validate the same node, origin,
        # installation and published binary chain even across a node update.
        $isSessionHost=$component -eq 'runner' -and $p.CommandLine -cmatch '^(?:"[^"]+"|\S+)\s+session-host\s*$'
        if(!$isSessionHost -and $p.CommandLine -notmatch ('^(?:"[^"]+"|\S+)\s+('+ $verb +')(\s|$)')){throw 'Driver command not eligible for online publication'}
        $dir=Split-Path $p.ExecutablePath -Parent
        $homeDir=Split-Path (Split-Path $dir -Parent) -Parent
        if(!(Test-Path "$homeDir/profile/launch.json") -or $dir -notlike "$env:LOCALAPPDATA\SPECUS\*\node\releases\*"){throw 'Unrecognized installation'}
        $profileData=Get-Content -Raw "$homeDir/profile/launch.json"|ConvertFrom-Json
        if((!$isSessionHost -and $dir -ne "$homeDir\releases\$($profileData.version)") -or $profileData.origin -ne $base){throw 'Unknown installation target'}
        $digest=(Get-FileHash -LiteralPath $p.ExecutablePath).Hash
        $known=Get-Content -Raw $plan.live.sourceManifest|ConvertFrom-Json -AsHashtable
        $compatible=$false
        for($i=0;$i -lt 12 -and $known.candidate.schema -ge 115;$i++){
            if((($isSessionHost -and $known.executionNodeRelease.zipFile -eq "specus-execution-node-$(Split-Path $dir -Leaf)-windows-x64.zip") -or
                ($known.executionNodeRelease.zipSha256 -eq $profileData.package -and $dir -eq "$homeDir\releases\$($profileData.version)")) -and $known[$component].sha256 -eq $digest){$compatible=$true;break}
            if(!$known.live['sourceManifest'] -or !(Test-Path $known.live.sourceManifest)){break}
            $prior=Get-Content -Raw $known.live.sourceManifest|ConvertFrom-Json -AsHashtable
            if($prior.candidate.sha256 -ne $known.source.sha256){break}
            $known=$prior
        }
        if(!$compatible -or $p.ExecutablePath -in @($plan.runner.path,$plan.inspector.path)){throw 'Conflicting release or incompatible driver'}
        # Installed build was checked against the release chain above. Enrollment
        # remains bound to the original receipt across in-place binary updates.
        $registration=Get-Content -Raw -LiteralPath "$homeDir/profile/registration-receipt.json"|ConvertFrom-Json -AsHashtable
        $registered=($profileData.registrationPackage ?? $profileData.package)
        if($registration.node_id -cne $profileData.node -or $registration.package_sha256 -cne $registered){throw 'Installation receipt mismatch'}
        python "$PSScriptRoot/target_gate.py" node $plan.live.database "$($profileData.node):$registered" | Out-Null
        if($LASTEXITCODE){throw 'Node binding not confirmed'}
        $same=Get-CimInstance Win32_Process -Filter "ProcessId=$($p.ProcessId)"
        if($same -and ($same.CreationDate -ne $p.CreationDate -or $same.ExecutablePath -ne $p.ExecutablePath)){throw 'Driver identity changed'}
    }
}
function Check-QuietState($State) {
    foreach($key in 'claimed','loaded','running','stop_pending'){
        if($State.attemptStates[$key]){throw 'An attempt is active'}
    }
    foreach($key in 'dispatching','unknown'){
        if($State.deliveryStates[$key]){throw 'A delivery is active or needs reconciliation'}
    }
}
function Confirm-RecoveryAllowed([int]$Schema,[switch]$BeforeManagedRelease,[switch]$ResumeManagedOwners) {
    if($Schema -lt 65){return}
    @'
from pathlib import Path
import sqlite3, sys
db_version=sys.argv[2]
before_managed_release=sys.argv[3]=="True"
resume_managed_owners=sys.argv[4]=="True"
with sqlite3.connect(Path(sys.argv[1]).resolve().as_uri()+"?mode=ro",uri=True) as db:
    active = db.execute("""SELECT EXISTS(
        SELECT 1 FROM master_dingtalk_route_windows w
        LEFT JOIN workspace_dingtalk_conversations c
            ON c.app_id=w.app_id AND c.corp_id=w.corp_id AND c.conversation_id=w.conversation_id
        LEFT JOIN workspace_dingtalk_bridges b ON b.token_sha256=w.token_sha256
        LEFT JOIN conversation_segments s ON s.id=w.segment_id
        WHERE w.closed_at IS NULL OR c.active IS NOT 0 OR b.active IS NOT 0 OR s.deactivated_at IS NULL
            OR EXISTS(SELECT 1 FROM conversation_audience a WHERE a.segment_id=w.segment_id AND a.revoked_at IS NULL)
    )""").fetchone()[0]
    if int(db_version) >= 70:
        active = active or db.execute("SELECT EXISTS(SELECT 1 FROM master_pilot_sender_restorations WHERE sealed_at IS NULL)").fetchone()[0]
    if int(db_version) >= 71:
        active = active or db.execute("""SELECT EXISTS(
            SELECT 1 FROM master_case_resumes c LEFT JOIN master_notification_outbox n ON n.id=c.notification_id
            WHERE (c.revoked_at IS NULL AND (c.execution_until>unixepoch() OR c.delivery_until>unixepoch()))
               OR (c.authorized_at IS NOT NULL AND n.status IN ('dispatching','unknown'))
        )""").fetchone()[0]
    if int(db_version) >= 76:
        if db.execute("SELECT EXISTS (SELECT 1 FROM runtime_fixture_links l JOIN tool_operations o ON o.task_id=l.task_id AND o.operation_id=l.operation_id WHERE o.state NOT IN ('succeeded','denied'))").fetchone()[0]:
            raise SystemExit(3)
    if int(db_version) >= 77 and not before_managed_release:
        owner_filter = "WHERE workspace_managed<>1 OR state='stopping'" if resume_managed_owners and int(db_version) >= 79 else ""
        if db.execute(f"SELECT EXISTS (SELECT 1 FROM dingtalk_integration_owners {owner_filter})").fetchone()[0]:
            raise SystemExit(4)
if active:
    raise SystemExit(2)
'@ | python - $plan.live.database $Schema ([string]$BeforeManagedRelease.IsPresent) ([string]$ResumeManagedOwners.IsPresent)
    if($LASTEXITCODE -eq 4){throw 'Finish stopping each managed DingTalk integration before recovery'}
    if($LASTEXITCODE -eq 3){throw 'Resolve linked runtime tool operations before stopping for recovery'}
    if($LASTEXITCODE){throw 'Close each managed DingTalk window through the audited live API before stopping for recovery'}
}
function Check-LiveState($Before,[int]$Schema,[switch]$RequireCandidateRetention) {
    if($Before.schema -eq 86 -and $Schema -eq 87){
        # Hash the pre-migration columns so the new deletion timestamp does not hide changes to existing accounts.
        $projection=Join-Path $run 'schema86-protected-state.json'
        $Before | ConvertTo-Json -Depth 30 | Set-Content -LiteralPath $projection
        $after=State @('inspect',$plan.live.database,$plan.live.evidence,$projection)
    }else{
        $after=State @('inspect',$plan.live.database,$plan.live.evidence)
    }
    if($after.schema -ne $Schema -or $after.foreignKeys -or !(Same $Before.tables $after.tables) -or
        !(Same $Before.evidence $after.evidence)){throw 'Live schema, protected records or evidence changed unexpectedly'}
    Verify-Fence $plan.live.database $plan.live.fence
    $afterMaster=Master-Fingerprint $plan.live.database -ExecutionNodePlannerMigration:($Before.schema -eq 88 -and $Schema -eq 89) -Nodes114Migration:($Before.schema -eq 113 -and $Schema -eq 114) -Sender104Migration:($Before.schema -eq 103 -and $Schema -eq 104)
    foreach($table in $Before.masterTables.Keys){
        if(!(Same $Before.masterTables[$table] $afterMaster.tables[$table])){throw "Master data changed: $table"}
    }
    if($RequireCandidateRetention -and $plan['conversationRetentionSeconds'] -eq 15552000){
        if($afterMaster.non180DaySegments -ne 0){throw 'Conversation retention was not normalized to 180 days'}
        $record.conversationRetentionSeconds=15552000
    }
    $after
}
function Master-Fingerprint([string]$Database,[switch]$ExecutionNodePlannerMigration,[switch]$Sender104Migration,[switch]$Nodes114Migration) {
    $comparison=@()
    if($plan['conversationRetentionSeconds'] -eq 15552000){$comparison+= '--conversation-retention-update'}
    if($Nodes114Migration){$comparison+= '--nodes-114-migration'}
    if($Sender104Migration){$comparison+= '--sender-104-migration'}
    if($ExecutionNodePlannerMigration){$comparison+= '--execution-node-planner-migration'}
    $result=python (Join-Path $PSScriptRoot 'Inspect-MasterState.py') $Database @comparison
    if($LASTEXITCODE){throw 'Master state fingerprint failed'}
    $result|ConvertFrom-Json -AsHashtable
}
function Confirm-ManagedRuntime($Runtime) {
    foreach($item in 'node','verification','stream','sdk','reception','pilotAdapter','applicationVerifier','closedBinding','driverToken'){
        Verify-File $Runtime[$item]
    }
    if(!(Test-Path -LiteralPath $Runtime.vaultDirectory -PathType Container) -or
       ![IO.Path]::IsPathFullyQualified($Runtime.vaultDirectory)){throw 'Managed credential storage is unavailable'}
    $profile=Get-Content -LiteralPath $Runtime.closedBinding.path -Raw|ConvertFrom-Json -AsHashtable
    if($profile.approved_until_ms -ne 1 -or @($profile.workspaces).Count -ne 1 -or
       $profile.workspaces[0] -cne 'system-test-ws' -or $profile.project_id -cne 'cr-client-pilot-0cc193ac' -or
       $profile.principal -cne 'cr-dingtalk-sender-0cc193ac' -or $profile.token_sha256 -cnotmatch '^[0-9a-f]{64}$' -or
       ![IO.Path]::IsPathFullyQualified($Runtime.bindingPath)){
        throw 'Managed DingTalk release must start with the original scope closed'
    }
    if(Test-Path -LiteralPath $Runtime.bindingPath){
        if((Sha $Runtime.bindingPath) -cne $Runtime.closedBinding.sha256){
            throw 'Close the previous managed DingTalk profile before starting this release'
        }
    }
    $protected=ConvertTo-SecureString (Get-Content -LiteralPath $Runtime.driverToken.path -Raw).Trim()
    $token=[Net.NetworkCredential]::new('',$protected).Password
    $digest=[Convert]::ToHexString([Security.Cryptography.SHA256]::HashData([Text.Encoding]::UTF8.GetBytes($token))).ToLowerInvariant()
    if($token -cnotmatch '^[0-9a-f]{64}$' -or $digest -cne $profile.token_sha256){throw 'Managed DingTalk driver credential does not match its closed binding'}
    $token
}
function Start-Target($Artifact,[string]$Stage,$Before,[int]$Schema) {
    Verify-File $Artifact
    if(Listener){throw '8791 is occupied'}
    $scoped=@(Get-ChildItem Env:|Where-Object Name -Match '^(COORDINATOR|RUNNER|DINGTALK)_')
    $process=$null
    try {
        foreach($setting in $scoped){[Environment]::SetEnvironmentVariable($setting.Name,$null,'Process')}
        $env:COORDINATOR_ADDR='127.0.0.1:8791'
        $env:COORDINATOR_LISTEN_SCOPE='loopback'
        $env:COORDINATOR_DB=$plan.live.database
        $env:COORDINATOR_EVIDENCE_DIR=$plan.live.evidence
        $env:COORDINATOR_ENABLE_WORKBENCH='1'
        $env:COORDINATOR_ENABLE_WORKSPACE_DIRECT='1'
        $env:COORDINATOR_HUMAN_AUTH_MODE='local-fixture'
        $env:COORDINATOR_RUNNER_AUTH_MODE='local-fixture'
        $env:COORDINATOR_WORKSPACE_AUTH_ADMIN_TOKEN=New-Token
        $env:COORDINATOR_RUNNER_TOKEN=New-Token
        $env:COORDINATOR_INTAKE_TOKEN=New-Token
        $env:COORDINATOR_CONVERSATION_FENCE_PATH=$plan.live.fence
        $env:COORDINATOR_INITIALIZE_CONVERSATION_FENCE='0'
        $env:COORDINATOR_CONVERSATION_BODY_MODE='synthetic-fixture'
        if($Stage -eq 'candidate' -and $plan['continuationRuntime']){
            $continuation=$plan.continuationRuntime
            Verify-File $continuation
            if($continuation.expiresAt -le [DateTimeOffset]::UtcNow.ToUnixTimeSeconds()){throw 'Continuation runner configuration expired.'}
            $safe=ConvertTo-SecureString (Get-Content -LiteralPath $continuation.path -Raw).Trim()
            $runtime=[Net.NetworkCredential]::new('',$safe).Password|ConvertFrom-Json
            $env:COORDINATOR_RUNNER_AUTH_MODE='project-required'
            Remove-Item Env:COORDINATOR_RUNNER_TOKEN -ErrorAction SilentlyContinue
            $env:COORDINATOR_RUNNER_BINDINGS=ConvertTo-Json -InputObject @($runtime.bindings) -Depth 7 -Compress
            $env:COORDINATOR_INSPECTOR_TOKEN=$runtime.tokens.inspector
            $env:COORDINATOR_PILOT_REFUND_FIXTURE='1'
        }
        $managed=$null
        $normal=$false
        if($Stage -eq 'source' -and $plan['sourceManagedDingTalkRuntime']){
            $managed=$plan.sourceManagedDingTalkRuntime
            $normal=$plan['sourceNormalManagedDingTalk']
        }elseif($plan['managedDingTalkRuntime'] -and ($Stage -eq 'candidate' -or ($Stage -eq 'recovery' -and ($Artifact.sha256 -ceq $plan.source.sha256 -or $plan['closedRecoveryManagedRuntime'] -eq $true)))){
            $managed=if($Stage -eq 'recovery' -and $plan['recoveryManagedDingTalkRuntime']){$plan.recoveryManagedDingTalkRuntime}else{$plan.managedDingTalkRuntime}
            $normal=if($Stage -eq 'recovery'){$plan['recoveryNormalManagedDingTalk']}else{$plan['normalManagedDingTalk']}
        }
        if($managed){
            $env:COORDINATOR_MANAGED_DINGTALK_DRIVER_TOKEN=Confirm-ManagedRuntime $managed
            if(!$normal){
                if(!(Test-Path -LiteralPath $managed.bindingPath)){
                    Copy-Item -LiteralPath $managed.closedBinding.path -Destination $managed.bindingPath
                }
                $env:COORDINATOR_MANAGED_DINGTALK_BINDING_PATH=$managed.bindingPath
            }
            $env:COORDINATOR_MANAGED_DINGTALK_NODE=$managed.node.path
            $env:COORDINATOR_MANAGED_DINGTALK_VERIFY_SCRIPT=$managed.verification.path
            $env:COORDINATOR_MANAGED_DINGTALK_STREAM_SCRIPT=$managed.stream.path
            $env:COORDINATOR_MANAGED_DINGTALK_STREAM_SDK=$managed.sdk.path
            $env:COORDINATOR_MANAGED_DINGTALK_VAULT_DIR=$managed.vaultDirectory
            if($Stage -eq 'candidate' -and $plan['measureManagedDingTalkLatency'] -eq $true){
                $env:COORDINATOR_MANAGED_DINGTALK_TIMING_PATH=Join-Path $run 'managed-dingtalk-timing.jsonl'
            }
        }
        $master=if($Stage -eq 'candidate'){$plan['managedMasterRuntime']}
        if($master){
            Verify-File $master.runner
            Verify-File $master.codex
            Verify-File $master.trustedDirectory
            $env:COORDINATOR_MANAGED_MASTER_RUNNER=$master.runner.path
            $env:COORDINATOR_MANAGED_MASTER_CODEX_BIN=$master.codex.path
            $env:COORDINATOR_TRUSTED_DINGTALK_DIRECTORY_PATH=$master.trustedDirectory.path
        }
        if($plan['executionNodeRelease']){
            $env:COORDINATOR_EXECUTION_NODE_RELEASE_DIR=$plan.executionNodeRelease.directory
            $env:COORDINATOR_EXECUTION_NODE_RELEASE_MANIFEST=$plan.executionNodeRelease.catalogFile
        }
        $process=Start-Process -FilePath $Artifact.path -WorkingDirectory $run -PassThru -WindowStyle Hidden `
            -RedirectStandardOutput "$run/$Stage.stdout.log" -RedirectStandardError "$run/$Stage.stderr.log"
        $ready=$false
        $deadline=[DateTime]::UtcNow.AddSeconds(20)
        while([DateTime]::UtcNow -lt $deadline){
            if($process.HasExited){throw "$Stage exited during startup"}
            $owner=Listener
            if($owner){
                Confirm-Owner $process $Artifact
                try {
                    $health=Invoke-WebRequest "$base/healthz" -NoProxy -MaximumRedirection 0 -TimeoutSec 2
                    $page=Invoke-WebRequest "$base/workbench" -NoProxy -MaximumRedirection 0 -TimeoutSec 2
                    $ready=$health.StatusCode -eq 204 -and $page.StatusCode -eq 200 -and
                        ($page.Headers['x-workbench-revision'] -join '') -ceq $Artifact.httpRevision
                }catch{$ready=$false}
                if($ready){break}
            }
            Start-Sleep -Milliseconds 200
        }
        if(!$ready){throw "$Stage did not report the expected health and HTTP revision"}
        if($master -and !(Select-String -LiteralPath "$run/$Stage.stderr.log" -SimpleMatch 'managed Master: running' -Quiet)){
            throw 'Managed Master startup status was not confirmed'
        }
        if($Artifact['workbenchAssets']){
            foreach($asset in 'platform.js','platform.css'){
                $resource=Invoke-WebRequest "$base/workbench/$asset" -NoProxy -MaximumRedirection 0 -TimeoutSec 5
                if($resource.RawContentStream.CanSeek){$resource.RawContentStream.Position=0}
                $measured=(Get-FileHash -InputStream $resource.RawContentStream -Algorithm SHA256).Hash.ToLowerInvariant()
                if($resource.StatusCode -ne 200 -or $measured -cne $Artifact.workbenchAssets[$asset]){
                    throw "Live workbench asset SHA mismatch: $asset"
                }
            }
        }
        $checked=Check-LiveState $Before $Schema -RequireCandidateRetention:($Stage -eq 'candidate')
        Confirm-Owner $process $Artifact
        @{pid=$process.Id;sha256=$Artifact.sha256;httpRevision=$Artifact.httpRevision;health=204;schema=$Schema;
            evidence=$checked.evidence;managedMasterRunning=[bool]$master}
    }catch{
        if($process -and !$process.HasExited){
            Stop-Process -InputObject $process
            if(!$process.WaitForExit(7000)){throw 'Started process did not stop'}
        }
        throw
    }finally{
        Get-ChildItem Env:|Where-Object Name -Match '^(COORDINATOR|RUNNER|DINGTALK)_'|ForEach-Object {
            [Environment]::SetEnvironmentVariable($_.Name,$null,'Process')
        }
        foreach($setting in $scoped){[Environment]::SetEnvironmentVariable($setting.Name,$setting.Value,'Process')}
    }
}
function Save-Checkpoint([string]$Name,$Expected) {
    $database=Join-Path $run "$Name.sqlite"
    $fence=Join-Path $run "$Name-fence.sqlite"
    $evidence=Join-Path $run "$Name-evidence"
    $dbCopy=State @('backup',$plan.live.database,$database)
    $fenceCopy=State @('backup',$plan.live.fence,$fence)
    State @('clone-evidence',$plan.live.evidence,$evidence)
    Verify-Fence $database $fence
    $checked=State @('inspect',$database,$evidence)
    if($checked.foreignKeys -or $checked.schema -ne $Expected.schema -or
        !(Same $checked.tables $Expected.tables) -or !(Same $checked.evidence $Expected.evidence)){
        throw 'Checkpoint diverged from the inspected live database'
    }
    @{database=$database;databaseSha256=$dbCopy.sha256;fence=$fence;fenceSha256=$fenceCopy.sha256;
        evidence=$evidence;schema=$checked.schema}
}

if(($Mode -eq 'Validate' -and $Execute) -or ($Mode -ne 'Validate' -and !$Execute)){
    throw 'Changing 8791 requires an explicit Publish, Recover or ResumePublished mode and -Execute'
}
if($Mode -ne 'Validate' -and ($plan['operationEnabled'] -isnot [bool] -or !$plan['operationEnabled'])){
    throw 'This manifest is restricted to offline validation'
}
$run=(New-Item -ItemType Directory -Path $OutputDirectory).FullName
$record=[ordered]@{outcome='failed';mode=$Mode;endpoint=$base;manifestSha256=Sha $Manifest;
    packageRevision=$plan.packageRevision;candidate=$plan.candidate.sha256;
    compatibleRecoveryEnabled=$useCompatibleRecovery;
    masterTrial='closed';externalDrivers='disabled'}
$lock=$null
$stopping=$false
$publishingFromOffline=$false
$resumeManagedOwners=$false
try {
    if($useCompatibleRecovery){
        if(!$plan['recovery']){throw 'Explicit compatible recovery requires a recovery artifact'}
        $record.recovery=$plan.recovery.sha256
    }
    foreach($role in $artifacts){Verify-File $plan[$role]}
    if($plan.source['path']){Verify-File $plan.source}
    $releaseIdentities=@('source','candidate')
    if($useCompatibleRecovery){$releaseIdentities+='recovery'}
    foreach($role in $releaseIdentities){
        if($plan[$role].sha256 -cnotmatch '^[0-9a-f]{64}$' -or
            $plan[$role].httpRevision -cnotmatch '^[a-zA-Z0-9._-]{1,100}$'){throw "Invalid release identity: $role"}
    }
    if($plan.packageRevision -cnotmatch '^[a-zA-Z0-9._-]{1,100}$' -or $plan.source.schema -lt 1 -or
        $plan.candidate.schema -lt $plan.source.schema -or
        ($useCompatibleRecovery -and $plan.recovery.schema -ne $plan.candidate.schema)){throw 'Inconsistent schema contract'}
    foreach($asset in 'platform.js','platform.css'){
        if($plan.candidate.workbenchAssets[$asset] -cnotmatch '^[0-9a-f]{64}$'){throw "Missing compiled asset manifest: $asset"}
    }
    if($plan['executionNodeRelease']){
        $package=$plan.executionNodeRelease
        if($package.catalogFile -cnotmatch '^specus-[a-z0-9.\-]+\.json$' -or
           $package.zipFile -cnotmatch '^specus-[a-z0-9.\-]+\.zip$'){throw 'Release file name rejected'}
        Verify-File @{path=(Join-Path $package.directory $package.catalogFile);sha256=$package.catalogSha256}
        Verify-File @{path=(Join-Path $package.directory $package.zipFile);sha256=$package.zipSha256}
        $entry=Get-Content -LiteralPath (Join-Path $package.directory $package.catalogFile) -Raw | ConvertFrom-Json -AsHashtable
        $modes=@($entry.manifest.supportedModes)
        $validModes=@('enrollment-validation','enrolled-supervised-worker','enrolled-supervised-planner','isolated-worker-pair')
        if(($modes -ccontains 'isolated-worker-pair') -and ($modes -cnotcontains 'enrolled-supervised-worker')){
            throw 'Concurrent execution requires supervised Worker mode'
        }
        if($entry.package -cne $package.zipFile -or $entry.sha256 -cne $package.zipSha256 -or
           !($modes -ccontains 'enrollment-validation') -or @($modes|Select-Object -Unique).Count -ne $modes.Count -or
           @($modes | Where-Object {$validModes -cnotcontains $_}).Count){
            throw 'Unsafe or mismatched execution node catalog'
        }
        if($modes.Count -gt 1){
            foreach($role in 'runner','inspector'){
                $binary=if($role -eq 'runner'){'runner.exe'}else{'runner-inspector.exe'}
                $file=@($entry.manifest.files|Where-Object {$_.name -ceq $binary})
                if($file.Count -ne 1 -or $file[0].sha256 -cne $plan[$role].sha256){
                    throw "Production package component does not match the approved $role"
                }
            }
            $zip=[IO.Compression.ZipFile]::OpenRead((Join-Path $package.directory $package.zipFile))
            try {
                $inner=@($zip.Entries|Where-Object {$_.FullName -ceq 'release.json'})
                if($inner.Count -ne 1 -or $inner[0].Length -gt 65536){throw 'Invalid production ZIP release manifest'}
                $reader=[IO.StreamReader]::new($inner[0].Open())
                try {$innerManifest=$reader.ReadToEnd()|ConvertFrom-Json -AsHashtable}
                finally {$reader.Dispose()}
                if(!(Same $innerManifest $entry.manifest)){throw 'Production ZIP manifest differs from the approved catalog'}
                $executables=@($zip.Entries|Where-Object {$_.FullName -match '\.(exe|ps1|psm1)$'})
                foreach($member in $executables){
                    if($member.FullName -cnotmatch '^[a-zA-Z0-9._-]+$' -or $member.Length -gt 134217728){
                        throw 'Invalid executable path in production ZIP'
                    }
                    if(@($executables|Where-Object {$_.FullName -ieq $member.FullName}).Count -ne 1){
                        throw 'Duplicate production ZIP executable'
                    }
                }
                foreach($role in 'runner','inspector'){
                    $binary=if($role -eq 'runner'){'runner.exe'}else{'runner-inspector.exe'}
                    $members=@($executables|Where-Object {$_.FullName -ceq $binary})
                    if($members.Count -ne 1){throw "Production package missing its exact $role"}
                    $bytes=$members[0].Open()
                    try {
                        $measured=(Get-FileHash -InputStream $bytes -Algorithm SHA256).Hash.ToLowerInvariant()
                        if($measured -cne $plan[$role].sha256){throw "ZIP $role differs from the staged component"}
                    } finally {$bytes.Dispose()}
                }
                $nodeInstaller=@($executables|Where-Object {$_.FullName -ceq $entry.manifest.installer})
                if($nodeInstaller.Count -ne 1){throw 'Production ZIP installer missing'}
                $componentChecks=(New-Item -ItemType Directory -Path (Join-Path $run 'node-scripts')).FullName
                foreach($member in $executables|Where-Object {$_.FullName -cnotin @('runner.exe','runner-inspector.exe')}){
                    $target=Join-Path $componentChecks $member.FullName
                    [IO.Compression.ZipFileExtensions]::ExtractToFile($member,$target)
                    $catalogFile=@($entry.manifest.files|Where-Object {$_.name -ceq $member.FullName})
                    if($catalogFile.Count -ne 1 -or (Sha $target) -cne $catalogFile[0].sha256){
                        throw "Production ZIP script or component digest failed ($($member.FullName))"
                    }
                }
            } finally {$zip.Dispose()}
        }
        $record.executionNodeRelease=@{zipSha256=$package.zipSha256;mode=$modes -join ','}
    }
    if($plan['managedDingTalkRuntime']){
        $null=Confirm-ManagedRuntime $plan.managedDingTalkRuntime
        if($useCompatibleRecovery -and $plan['recoveryManagedDingTalkRuntime']){$null=Confirm-ManagedRuntime $plan.recoveryManagedDingTalkRuntime}
        $record.managedDingTalk='closed_at_launch'
    }
    if($plan['sourceManagedDingTalkRuntime']){$null=Confirm-ManagedRuntime $plan.sourceManagedDingTalkRuntime}
    if($plan['managedMasterRuntime']){
        foreach($item in 'runner','codex','trustedDirectory'){Verify-File $plan.managedMasterRuntime[$item]}
        if($plan.managedMasterRuntime.runner.sha256 -cne $plan.runner.sha256){
            throw 'Managed Master Runner differs from the release Runner'
        }
    }
    Verify-CompiledAssets $plan.candidate
    $record.workbenchAssets=$plan.candidate.workbenchAssets
    $backup=Get-Content -LiteralPath $plan.backupReceipt -Raw|ConvertFrom-Json -AsHashtable
    if($backup.outcome -ne 'verified_baseline' -or $backup.sha256 -cne $plan.source.sha256 -or
        $backup.revision -cne $plan.source.httpRevision -or $backup.health -ne 204){throw 'Backup receipt belongs to another source'}
    Verify-File @{path=$backup.database;sha256=$backup.backupSha256}
    Verify-File @{path=$backup.fence;sha256=$backup.fenceSha256}
    Verify-Fence $backup.database $backup.fence
    $backedUp=State @('inspect',$backup.database,$backup.evidence)
    if($backedUp.schema -ne $plan.source.schema -or $backedUp.foreignKeys -or
        !(Same $backup.inspection.tables $backedUp.tables) -or !(Same $backup.inspection.evidence $backedUp.evidence)){
        throw 'Backup contents do not match the receipt'
    }
    $record.backup=@{databaseSha256=$backup.backupSha256;fenceSha256=$backup.fenceSha256;schema=$backedUp.schema}
    $record.verifiedArtifacts=[ordered]@{}
    foreach($role in $artifacts){$record.verifiedArtifacts[$role]=$plan[$role].sha256}
    if($Mode -eq 'Validate'){
        $verifiedListener=Listener
        $verifiedSource=Confirm-SourceReceipt -RequireHistoricalIdentity:(!$verifiedListener)
        $sourceMode='offline'
        $sourcePid=$null
        if($verifiedListener){
            if($verifiedListener.Id -ne $verifiedSource.launch.pid){throw 'Verified source listener no longer matches its release receipt'}
            Confirm-Owner $verifiedListener $plan.source
            $sourceMode='online'
            $sourcePid=$verifiedListener.Id
        }
        $validationState=State @('inspect',$plan.live.database,$plan.live.evidence)
        if($validationState.schema -ne $plan.source.schema -or $validationState.foreignKeys){throw 'Unexpected source schema or foreign-key state'}
        if($verifiedListener -and $plan.source.schema -ge 115){Check-Drivers $verifiedListener.Id}
        Check-QuietState $validationState
        Confirm-RecoveryAllowed $validationState.schema -BeforeManagedRelease
        Verify-Fence $plan.live.database $plan.live.fence
        $validationMaster=Master-Fingerprint $plan.live.database
        if(!$verifiedListener -and (Listener)){throw '8791 started listening during offline validation'}
        $record.sourceReceipt=@{path=$plan.live.releaseReceipt;manifest=$plan.live['sourceManifest'];mode=$sourceMode;
            pid=$sourcePid;sha256=$plan.source.sha256;schema=$validationState.schema;httpRevision=$plan.source.httpRevision}
        $record.liveValidation=@{masterFingerprintChecked=$true;quietState=$true;fenceMatched=$true;managedReleaseStillRequired=$true}
        $record.outcome='offline_validated'
        return
    }

    if($Mode -eq 'Publish' -and $plan.source.schema -ge 115 -and !$PauseOperation -and (Listener)){throw 'Online publication requires the managed dispatch fence'}
    $lock=[IO.File]::Open((Join-Path (Split-Path $plan.live.database -Parent) 'release.lock'),'OpenOrCreate','ReadWrite','None')
    Check-Drivers
    $current=Listener
    $publishingFromOffline=$Mode -eq 'Publish' -and !$current
    $liveRelease=Confirm-SourceReceipt -RequireHistoricalIdentity:$publishingFromOffline
    if($Mode -eq 'Publish'){
        $record.sourceMode=if($publishingFromOffline){'offline'}else{'online'}
    }
    $resumeManagedOwners=$publishingFromOffline -and $plan['sourceNormalManagedDingTalk'] -eq $true -and
        $plan['normalManagedDingTalk'] -eq $true -and
        $plan['sourceManagedDingTalkRuntime'] -and $plan['managedDingTalkRuntime']
    if($resumeManagedOwners -and $useCompatibleRecovery){
        $resumeManagedOwners=$plan['recoveryNormalManagedDingTalk'] -eq $true -and
            $plan['closedRecoveryManagedRuntime'] -eq $true -and $plan['recoveryManagedDingTalkRuntime']
    }
    if($InterruptedPublicationReceipt){
        $heartbeatResume=$PauseOperation -and $plan.source.schema -eq 115 -and $plan.candidate.schema -eq 115 -and !$useCompatibleRecovery
        $interruptionError=if($heartbeatResume){
            'Master data changed: master_planning_nodes'
        }elseif($plan.source.schema -eq 86 -and $plan.candidate.schema -eq 87){
            'Live schema, protected records or evidence changed unexpectedly'
        }elseif(($plan.source.schema -eq 88 -and $plan.candidate.schema -eq 89) -or
                ($plan.source.schema -eq 113 -and $plan.candidate.schema -eq 114 -and !$useCompatibleRecovery)){
            'Master data changed: execution_nodes'
        }elseif($plan.source.schema -eq 103 -and $plan.candidate.schema -eq 104 -and !$useCompatibleRecovery){
            'Master data changed: master_pilot_sender_restorations'
        }
        if(!$publishingFromOffline -or !$interruptionError){
            throw 'Interrupted publication requires offline Publish of a supported migration'
        }
        $failed=Get-Content -LiteralPath $InterruptedPublicationReceipt -Raw | ConvertFrom-Json -AsHashtable
        $expectedFailure=if($heartbeatResume -or $plan.candidate.schema -in @(104,114)){'publication_failed_no_recovery'}else{'recovery_needs_attention'}
        if($failed.outcome -ne $expectedFailure -or $failed.manifestSha256 -cne $record.manifestSha256 -or
           $failed.error -ne $interruptionError -or
           ($plan.candidate.schema -eq 89 -and $failed.recoveryError -ne $interruptionError)){
            throw 'Interrupted publication receipt does not match this migration'
        }
        $checkpoint=$failed.lastWriter
        Verify-File @{path=$checkpoint.database;sha256=$checkpoint.databaseSha256}
        Verify-File @{path=$checkpoint.fence;sha256=$checkpoint.fenceSha256}
        Verify-Fence $checkpoint.database $checkpoint.fence
        $prior=State @('inspect',$checkpoint.database,$checkpoint.evidence)
        if($prior.schema -ne $plan.source.schema -or $prior.foreignKeys){throw 'Invalid interrupted publication checkpoint'}
        $prior.masterTables=(Master-Fingerprint $checkpoint.database).tables
        $null=Check-LiveState $prior $plan.candidate.schema
        $before=State @('inspect',$plan.live.database,$plan.live.evidence)
        Check-QuietState $before
        Confirm-RecoveryAllowed $plan.candidate.schema
        $before.masterTables=(Master-Fingerprint $plan.live.database).tables
        $record.interruptedCheckpoint=$checkpoint
        $record.lastWriter=Save-Checkpoint 'interrupted-before-start' $before
        $last=$before
        $stopping=$true
        $record.launch=Start-Target $plan.candidate 'candidate' $before $plan.candidate.schema
        $record.outcome='published_master_closed'
        return
    }
    if($Mode -eq 'ResumePublished'){
        if($current -or !$PublicationReceipt){throw 'Resume requires empty 8791 and its verified publication receipt'}
        $published=Get-Content -LiteralPath $PublicationReceipt -Raw|ConvertFrom-Json -AsHashtable
        if($published.outcome -ne 'published_master_closed' -or $published.manifestSha256 -cne $record.manifestSha256 -or
            $published.launch.sha256 -cne $plan.candidate.sha256 -or $published.launch.schema -ne $plan.candidate.schema -or
            $published.launch.httpRevision -cne $plan.candidate.httpRevision){throw 'Publication receipt does not match candidate'}
        $before=State @('inspect',$plan.live.database,$plan.live.evidence)
        if($before.schema -ne $plan.candidate.schema -or $before.foreignKeys){throw 'Unexpected existing published database'}
        Verify-Fence $plan.live.database $plan.live.fence
        $before.masterTables=(Master-Fingerprint $plan.live.database).tables
        $record.resumeCheckpoint=Save-Checkpoint 'resume-before-start' $before
        $record.launch=Start-Target $plan.candidate 'candidate' $before $plan.candidate.schema
        $record.outcome='resumed_published_master_closed'
        return
    }
    $expected=if($Mode -eq 'Publish'){$plan.source}else{$plan.candidate}
    if($current){
        Confirm-Owner $current $expected
        if($Mode -eq 'Publish' -and $current.Id -ne $liveRelease.launch.pid){throw 'Baseline PID changed'}
    }elseif(!$publishingFromOffline){
        if($Mode -ne 'Recover' -or !$PublicationReceipt){throw 'Empty 8791 requires a matching prior publication receipt to recover'}
        $published=Get-Content -LiteralPath $PublicationReceipt -Raw|ConvertFrom-Json -AsHashtable
        if($published.outcome -ne 'published_master_closed' -or $published.manifestSha256 -cne $record.manifestSha256 -or
            $published.launch.sha256 -cne $plan.candidate.sha256){throw 'Prior publication receipt does not identify this candidate'}
    }
    $before=State @('inspect',$plan.live.database,$plan.live.evidence)
    if($before.schema -ne $expected.schema -or $before.foreignKeys){throw 'Unexpected live schema or foreign-key state'}
    $before.masterTables=(Master-Fingerprint $plan.live.database).tables
    Check-QuietState $before
    Confirm-RecoveryAllowed $before.schema -ResumeManagedOwners:$resumeManagedOwners
    $record.online=Save-Checkpoint 'online' $before
    Check-Drivers
    Confirm-RecoveryAllowed $before.schema -ResumeManagedOwners:$resumeManagedOwners
    if($current){
        Confirm-Owner $current $expected
        Stop-Process -InputObject $current
        $stopping=$true
        if(!$current.WaitForExit(7000) -or (Listener)){throw 'Old 8791 listener did not exit'}
    }elseif(Listener){throw '8791 was acquired after the source was checked'}
    $last=State @('inspect',$plan.live.database,$plan.live.evidence)
    $last.masterTables=(Master-Fingerprint $plan.live.database).tables
    Check-QuietState $last
    $record.lastWriter=Save-Checkpoint 'last-writer' $last
    if($Mode -eq 'Publish'){
        if($publishingFromOffline){$stopping=$true}
        $record.launch=Start-Target $plan.candidate 'candidate' $last $plan.candidate.schema
        $record.outcome='published_master_closed'
    }else{
        $record.launch=Start-Target $plan.recovery 'recovery' $last $plan.recovery.schema
        $record.outcome='recovered'
    }
}catch{
    $record.error=$_.Exception.Message
    if($stopping -and $Mode -eq 'Publish' -and !$useCompatibleRecovery){
        $record.outcome='publication_failed_no_recovery'
    }
    if($stopping -and $Mode -eq 'Publish' -and $useCompatibleRecovery){
        try{
            if(Listener){throw '8791 occupied; automatic recovery did not stop an unverified process'}
            $recoveryState=State @('inspect',$plan.live.database,$plan.live.evidence)
            if($recoveryState.schema -notin @($plan.source.schema,$plan.recovery.schema)){throw 'Unsupported recovery database schema'}
            $boundary=if($record.Contains('lastWriter')){$last}else{$before}
            Confirm-RecoveryAllowed $recoveryState.schema -ResumeManagedOwners:$resumeManagedOwners
            if($publishingFromOffline -and $recoveryState.schema -eq $plan.source.schema -and
                $plan.source.schema -ne $plan.recovery.schema){
                $null=Check-LiveState $boundary $recoveryState.schema
                $record.outcome='failed_offline_source_unchanged'
            }elseif($recoveryState.schema -eq $plan.source.schema -and $plan.source['path']){
                $record.recoveryLaunch=Start-Target $plan.source 'source' $boundary $recoveryState.schema
            }else{
                $record.recoveryLaunch=Start-Target $plan.recovery 'recovery' $boundary $recoveryState.schema
            }
            if($record['recoveryLaunch']){$record.outcome='recovered_after_failed_publication'}
        }catch{
            $record.recoveryError=$_.Exception.Message
            $record.outcome='recovery_needs_attention'
        }
    }
    throw
}finally{
    if($lock){$lock.Dispose()}
    $receipt=Join-Path $run 'release.json'
    $record|ConvertTo-Json -Depth 25|Set-Content -LiteralPath $receipt -Encoding utf8
    Write-Output $receipt
}


