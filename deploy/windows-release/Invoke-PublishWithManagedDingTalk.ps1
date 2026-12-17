
[CmdletBinding()]
param(
 [Parameter(Mandatory)][string]$Manifest,
 [Parameter(Mandatory)][string]$Publisher,
 [Parameter(Mandatory)][string]$OutputDirectory,
 [string]$AccountCredential,
 [string]$OpsTokenFile,
 [ValidateSet('Observe','Publish')][string]$Mode='Observe',
 [switch]$ExecuteDingTalkInterruption,
 [string]$RequestId,
 [string]$ExpectedCurrentDigest,
 [string]$InterruptedWindowReceipt,
 [switch]$EnableCompatibleRecovery
)
$ErrorActionPreference='Stop'
if([string]::IsNullOrWhiteSpace($OpsTokenFile) -and [string]::IsNullOrWhiteSpace($AccountCredential)){
 throw 'Either -OpsTokenFile (recommended dedicated ops channel) or -AccountCredential is required'
}
$useOpsChannel = ![string]::IsNullOrWhiteSpace($OpsTokenFile)
$plan=Get-Content -LiteralPath $Manifest -Raw | ConvertFrom-Json -AsHashtable
$origin='http://127.0.0.1:8791'
$headers=@{Origin=$origin;'X-Workbench-Request'='1'}
function Owner {
 $rows=@(netstat -ano -p tcp | Select-String '^\s*TCP\s+(\S+:8791)\s+\S+\s+LISTENING\s+(\d+)\s*$')
 if($rows.Count -ne 1 -or $rows[0].Matches[0].Groups[1].Value -ne '127.0.0.1:8791'){throw '8791 listener changed'}
 $proc=Get-Process -Id ([int]$rows[0].Matches[0].Groups[2].Value)
 @{pid=$proc.Id;sha256=(Get-FileHash -LiteralPath $proc.Path).Hash.ToLowerInvariant()}
}
function Owners($Database=$plan.live.database) {
 $query="import json,sqlite3,sys; from pathlib import Path; db=sqlite3.connect(Path(sys.argv[1]).resolve().as_uri()+'?mode=ro',uri=True); print(json.dumps([r[0] for r in db.execute('SELECT workspace_id FROM dingtalk_integration_owners ORDER BY workspace_id')]))"
 $result=python -c $query $Database
 if($LASTEXITCODE){throw 'Cannot inspect managed ownership'}
 $result | ConvertFrom-Json
}
function Test-ManagedCredentialReady($Status) {
 if($plan.candidate.schema -lt 96){return $true}
 if($plan.source.schema -ge 96){
   return ($Status.secret_configured -eq $true -and $Status.credential_storage_unavailable -eq $false)
 }
 # Older workbenches reported a reference as configured even if the encrypted file was gone.
 $query="import sqlite3,sys; from pathlib import Path; db=sqlite3.connect(Path(sys.argv[1]).resolve().as_uri()+'?mode=ro',uri=True); row=db.execute('SELECT credential_ref FROM dingtalk_workspace_credentials WHERE workspace_id=? AND revision=?',(sys.argv[2],int(sys.argv[3]))).fetchone(); print(row[0] if row else '')"
 $ref=python -c $query $plan.live.database $owners[0] $Status.revision
 if($LASTEXITCODE -or $ref -cnotmatch '^dpapi-v1:([0-9a-f]{32})$'){return $false}
 $path=Join-Path $plan.managedDingTalkRuntime.vaultDirectory ($Matches[1]+'.bin')
 if(!(Test-Path -LiteralPath $path -PathType Leaf)){return $false}
 $entry=Get-Item -LiteralPath $path
 if(($entry.Attributes -band [IO.FileAttributes]::ReparsePoint) -or $entry.Length -gt 16384){return $false}
 try{
   $bytes=[Security.Cryptography.ProtectedData]::Unprotect([IO.File]::ReadAllBytes($path),$null,[Security.Cryptography.DataProtectionScope]::CurrentUser)
   return ($bytes.Length -gt 0 -and $bytes.Length -le 4096)
 }catch{return $false}finally{if($bytes){[Array]::Clear($bytes,0,$bytes.Length)}}
}
function Read-OpsToken {
 $raw=(Get-Content -LiteralPath $OpsTokenFile -Raw).Trim()
 if($OpsTokenFile -like '*.dpapi'){
   $seal=ConvertTo-SecureString $raw
   try{[Net.NetworkCredential]::new('',$seal).Password}finally{$seal.Dispose()}
 }else{
   $raw
 }
}
function Login {
 if($useOpsChannel){
   return @{opsHeaders=@{Authorization="Bearer $(Read-OpsToken)"}}
 }
 $seal=ConvertTo-SecureString ((Get-Content -LiteralPath $AccountCredential -Raw).Trim())
 try{
   $body=@{username='superadmin';password=[Net.NetworkCredential]::new('',$seal).Password}|ConvertTo-Json -Compress
   $null=Invoke-WebRequest "$origin/v1/workbench/auth/login" -Method Post -Headers $headers -Body $body -ContentType 'application/json' -NoProxy -SessionVariable wb -TimeoutSec 8
   $wb
 }finally{$seal.Dispose()}
}
function Read-Status($Session) {
 if($useOpsChannel){
   return Invoke-RestMethod $integration -Headers $Session.opsHeaders -NoProxy -TimeoutSec 8
 }
 Invoke-RestMethod $integration -WebSession $Session -NoProxy -TimeoutSec 8
}
function Send-Operation($Session,$Data) {
 if($useOpsChannel){
   return Invoke-RestMethod "$integration/operations" -Method Post -Headers $Session.opsHeaders -Body ($Data|ConvertTo-Json -Compress) -ContentType 'application/json' -NoProxy -TimeoutSec 10
 }
 Invoke-RestMethod "$integration/operations" -Method Post -Headers $headers -Body ($Data|ConvertTo-Json -Compress) -ContentType 'application/json' -WebSession $Session -NoProxy -TimeoutSec 10
}
function Safe-Status($s) {
 [ordered]@{enabled=[bool]$s.enabled;state=$s.connection_status;revision=$s.revision;generation=$s.binding_generation;epoch=$s.connection_epoch}
}
function Wait-Status($Session,[scriptblock]$accept,[int]$seconds) {
 $deadline=[DateTime]::UtcNow.AddSeconds($seconds)
 do{
   $value=Read-Status $Session
   if(& $accept $value){return $value}
   Start-Sleep -Milliseconds 500
 }while([DateTime]::UtcNow -lt $deadline)
 throw 'Timed out waiting for the managed receiver'
}
# Durable correlation for the existing, explicitly authorized operator invocation.
if($RequestId){
 if($Mode -ne 'Publish' -or !$ExecuteDingTalkInterruption -or $InterruptedWindowReceipt -or $ExpectedCurrentDigest -ne $plan.source.sha256){throw 'Invalid request or expected source digest'}
 $id=[guid]::ParseExact($RequestId,'D').ToString()
 $ledger=Join-Path (Split-Path $plan.live.database -Parent) 'release-requests'
 $null=[IO.Directory]::CreateDirectory($ledger)
 $file=Join-Path $ledger "$id.json"
 $body=[ordered]@{target='8791';request=$id;operator=[Security.Principal.WindowsIdentity]::GetCurrent().User.Value;expected=$ExpectedCurrentDigest;manifest=(Get-FileHash -LiteralPath $Manifest).Hash;candidate=$plan.candidate.sha256;receipt=[IO.Path]::GetFullPath((Join-Path $OutputDirectory 'managed-receiver-window.json'))}
 $intent=$body|ConvertTo-Json -Compress
 if(Test-Path -LiteralPath $file){
   if([IO.File]::ReadAllText($file) -cne $intent){throw 'Conflicting release request'}
   $status='unconfirmed'
   if(Test-Path -LiteralPath $body.receipt){$status=(Get-Content -LiteralPath $body.receipt -Raw|ConvertFrom-Json).outcome}
   @{operationId=$id;outcome=$status;duplicate=$true}|ConvertTo-Json -Compress
   return
 }
 if((Owner).sha256 -ne $ExpectedCurrentDigest){throw 'Unexpected source listener'}
 $stream=[IO.File]::Open($file,'CreateNew','Write','None')
 try{$stream.Write([Text.Encoding]::UTF8.GetBytes($intent));$stream.Flush($true)}finally{$stream.Dispose()}
}
$previous=$null
if($InterruptedWindowReceipt){
 if($Mode -ne 'Publish' -or !$ExecuteDingTalkInterruption){throw 'Resuming the window requires Publish and explicit execution'}
 $previous=Get-Content -LiteralPath $InterruptedWindowReceipt -Raw | ConvertFrom-Json -AsHashtable
 $previousStop=Get-Content -LiteralPath $InterruptedWindowReceipt -Raw |
   Select-String -Pattern '"stopRequestedAtUtc"\s*:\s*"([^"]+)"'
 if(!$previousStop){throw 'Interrupted receiver window lacks a stop timestamp'}
 $previousStarted=[DateTimeOffset]::Parse($previousStop.Matches[0].Groups[1].Value).UtcDateTime
 if($previous.outcome -ne 'publish_failed_receiver_unconfirmed' -or $previous.closed.state -ne 'closed' -or
    $previous.before.state -ne 'connected' -or $previous.closed.revision -ne $previous.before.revision -or
    @(Owners).Count -ne 0){throw 'The interrupted receiver window is not closed'}
 $old=$previous.baseline
 $backup=Get-Content -LiteralPath $plan.backupReceipt -Raw | ConvertFrom-Json
 if((Get-FileHash -LiteralPath $backup.database).Hash -ne $backup.backupSha256){throw 'Release backup changed'}
 $owners=@(Owners $backup.database)
 $before=$previous.before
}else{
 $old=Owner
 $owners=@(Owners)
}
if($old.sha256 -ne $plan.source.sha256){throw 'Live baseline SHA changed'}
if($owners.Count -ne 1){throw 'Expected one existing managed integration'}
$workspace=[uri]::EscapeDataString($owners[0])
$integration=if($useOpsChannel){"$origin/v1/ops/dingtalk/$workspace"}else{"$origin/v1/workbench/workspaces/$workspace/service-integrations/dingtalk"}
if(!$previous){
 $session=Login
 $before=Read-Status $session
 if(!$before.enabled -or $before.connection_status -ne 'connected' -or $null -eq $before.binding_generation -or $null -eq $before.connection_epoch){throw 'Original receiver is not confirmed connected'}
}
if($Mode -eq 'Observe'){
 @{listener=$old;managedOwners=1;integration=(Safe-Status $before);disableAvailable=$before.disable_available;consoleEnableAvailable=$before.stream_enable_available;credentialReadyForRestart=(Test-ManagedCredentialReady $before);configurationWrites=0;channelWrites=0}|ConvertTo-Json -Depth 4
 return
}
if(!$ExecuteDingTalkInterruption -or !$plan['operationEnabled'] -or !$plan['sourceManagedDingTalkRuntime'] -or !$plan['sourceNormalManagedDingTalk']){
 throw 'Requires execution authorization and the preserved source runtime in the release manifest'
}
$run=(New-Item -ItemType Directory -Path $OutputDirectory).FullName
if(!$previous -and $plan.source.schema -lt 115){& $Publisher -Mode Validate -Manifest $Manifest -OutputDirectory "$run/validate" -EnableCompatibleRecovery:$EnableCompatibleRecovery | Out-Null}
if(!$previous -and !(Test-ManagedCredentialReady $before)){throw 'Managed app credential unavailable for restart. Existing receiver left connected.'}
$record=[ordered]@{outcome='started';baseline=$old;before=if($previous){$before}else{Safe-Status $before}}
$started=if($previous){$previousStarted}else{[DateTime]::UtcNow}
if($RequestId){$record.operationId=$id}
$record.stopRequestedAtUtc=$started.ToString('o')
$pauseOperation=''
if($previous -and $plan.source.schema -ge 115){
 $pauseOperation=[guid]::ParseExact($previous.pauseOperation,'D').ToString()
 python "$PSScriptRoot/target_gate.py" check $plan.live.database $pauseOperation | Out-Null
 if($LASTEXITCODE){throw 'Unconfirmed interrupted dispatch fence'}
 $record.pauseOperation=$pauseOperation
}
if(!$previous -and $plan.source.schema -ge 115){
 $pauseOperation=[guid]::NewGuid().ToString()
 $record.pauseOperation=$pauseOperation
 $record|ConvertTo-Json -Depth 10|Set-Content "$run/window-intent.json"
 python "$PSScriptRoot/target_gate.py" drain $plan.live.database $pauseOperation|Out-Null
 if($LASTEXITCODE){throw 'No safe point. Original listener and receiver unchanged.'}
 try {
   & $Publisher -Mode Validate -PauseOperation $pauseOperation -Manifest $Manifest -OutputDirectory "$run/validate" -EnableCompatibleRecovery:$EnableCompatibleRecovery | Out-Null
 } catch {
   python "$PSScriptRoot/target_gate.py" resume $plan.live.database $pauseOperation | Out-Null
   if($LASTEXITCODE){throw 'Preflight failed and dispatch fence requires reconciliation'}
   throw
 }
 $started=[DateTime]::UtcNow
 $record.stopRequestedAtUtc=$started.ToString('o')
}
$publishError=$null
$restoreError=$null
try{
 if($previous){
   $record.closed=$previous.closed
   $record.releasedAtUtc=$previous.releasedAtUtc
   $record.interruptedWindowReceipt=$InterruptedWindowReceipt
   $priorCutover=Join-Path (Split-Path -Parent $InterruptedWindowReceipt) 'cutover/release.json'
   & $Publisher -Mode Publish -Execute -Manifest $Manifest -OutputDirectory "$run/cutover" -PauseOperation $pauseOperation -InterruptedPublicationReceipt $priorCutover -EnableCompatibleRecovery:$EnableCompatibleRecovery | Out-Null
 }else{
 try{
   $null=Send-Operation $session @{operation='disable';expected_generation=$before.binding_generation;expected_epoch=$before.connection_epoch}
 }catch{
   $observed=Read-Status $session
   if($observed.enabled -and $observed.connection_status -notin @('stopping','closed')){throw}
 }
 $closed=Wait-Status $session {param($s) !$s.enabled -and $s.connection_status -eq 'closed' -and $null -eq $s.connection_epoch -and @(Owners).Count -eq 0} 25
 if($closed.revision -ne $before.revision){throw 'Stored configuration changed'}
 $record.closed=Safe-Status $closed
 $record.releasedAtUtc=[DateTime]::UtcNow.ToString('o')
 & $Publisher -Mode Publish -Execute -Manifest $Manifest -OutputDirectory "$run/cutover" -PauseOperation $pauseOperation -EnableCompatibleRecovery:$EnableCompatibleRecovery | Out-Null
 }
 $record.outcome='published'
}catch{
 $publishError=$_.Exception
 $record.outcome='publish_failed'
}finally{
 try{
   $currentOwner=Owner
   $knownOwners=@($plan.source.sha256,$plan.candidate.sha256)
   if($EnableCompatibleRecovery){$knownOwners+=$plan.recovery.sha256}
   if($currentOwner.sha256 -notin $knownOwners){throw 'Unexpected service identity during receiver restoration'}
   if((Invoke-WebRequest "$origin/healthz" -NoProxy -TimeoutSec 8).StatusCode -ne 204){throw 'Service health not confirmed'}
   $afterSession=Login
   $after=Read-Status $afterSession
   if($after.revision -ne $before.revision){throw 'Stored configuration changed before restoration'}
   if(!$after.enabled){
     if($after.connection_status -eq 'stopping'){
       $after=Wait-Status $afterSession {param($s) !$s.enabled -and $s.connection_status -eq 'closed' -and @(Owners).Count -eq 0} 15
     }
     if($after.connection_status -ne 'closed' -or @(Owners).Count -ne 0){throw 'Previous consumer ownership is not settled'}
     try{
       $null=Send-Operation $afterSession @{operation='enable';expected_revision=$before.revision}
     }catch{
       if(!(Read-Status $afterSession).enabled){throw}
     }
   }
   $restored=Wait-Status $afterSession {param($s) $s.enabled -and $s.connection_status -eq 'connected' -and $null -ne $s.connection_epoch} 30
   $record.after=Safe-Status $restored
   $record.receiverConnectedAtUtc=[DateTime]::UtcNow.ToString('o')
   $record.finalListener=$currentOwner
   $record.outcome+='_receiver_connected'
   if($pauseOperation){
     python "$PSScriptRoot/target_gate.py" resume $plan.live.database $pauseOperation|Out-Null
     if($LASTEXITCODE){throw 'Check dispatch fence: stale or missing operation'}
     $record.dispatchResumed=$true
   }
 }catch{
   $restoreError=$_.Exception
   $record.outcome+='_receiver_unconfirmed'
 }
 $record.windowSeconds=[Math]::Round(([DateTime]::UtcNow-$started).TotalSeconds,2)
 if($publishError){$record.publishError=$publishError.Message}
 if($restoreError){$record.restoreError=$restoreError.Message}
 $record|ConvertTo-Json -Depth 8 | Set-Content -LiteralPath "$run/managed-receiver-window.json" -Encoding utf8NoBOM
}
if($publishError){throw $publishError}
if($restoreError){throw $restoreError}

