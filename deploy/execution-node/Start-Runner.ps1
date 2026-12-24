#Requires -Version 7.0
param([switch]$Managed)
$ErrorActionPreference='Stop'
$homeDir=Split-Path $PSScriptRoot
$profileDir=Join-Path $homeDir 'profile'
if (!(Test-Path -LiteralPath "$profileDir/registration-receipt.json")) {throw '此安装目录尚未登记。请先使用 Install-ExecutionNode.ps1 -Action Enroll 登记并完成验证。'}
$receipt=Get-Content -LiteralPath "$profileDir/registration-receipt.json" -Raw | ConvertFrom-Json
$credentials=Get-Content -LiteralPath "$profileDir/credential-envelope.json" -Raw | ConvertFrom-Json
$cfg=Get-Content -LiteralPath "$profileDir/launch.json" -Raw | ConvertFrom-Json
if (!$receipt.node_id -or $receipt.package_sha256 -cne $credentials.package_sha256 -or $receipt.package_sha256 -cne $cfg.registrationPackage -or $credentials.origin -cne $cfg.origin -or $cfg.node -cne $receipt.node_id){throw '安装包、登记回执或平台地址不一致。请在原节点核对版本。'}
$component='Runner'
$release=Join-Path $homeDir "releases/$($cfg.version)"
if((Get-FileHash -LiteralPath "$release/release.json").Hash -ne $cfg.sha){throw '安装清单不匹配。'}
$m=Get-Content -LiteralPath "$release/release.json" -Raw|ConvertFrom-Json
foreach($entry in $m.files){if((Get-FileHash -LiteralPath "$release/$($entry.name)").Hash -ne $entry.sha256){throw '执行机文件校验未通过。'}}
# The desktop host is independent of all task jobs. Never close another user window.
$desktop=Join-Path $env:LOCALAPPDATA 'SPECUS/SessionHost'
if(Test-Path -LiteralPath "$desktop/host.json"){
    try {
        $active=$false
        if(Test-Path -LiteralPath "$desktop/owner.lock"){
            try{$probe=[IO.File]::Open("$desktop/owner.lock",'Open','ReadWrite','None');$probe.Close()}catch{$active=$true}
        }
        if(!$active){
            Start-Process -WindowStyle Hidden -FilePath "$release/runner.exe" -ArgumentList 'session-host' -WorkingDirectory $desktop -ErrorAction Stop
        }
    }catch{Write-Warning "独立桌面未接通，继续后台执行。"}
}else{Write-Host "尚未配置独立桌面，沿用原宿主。"}
$lock=[Threading.Mutex]::new($false,"Local\SPECUS-$($cfg.node)-$component")
try{$acquired=$lock.WaitOne(0)}catch [Threading.AbandonedMutexException]{$acquired=$true}
if(!$acquired){$lock.Dispose();Write-Host "$component 已在运行，请在执行机详情刷新状态。";return}
$log=Join-Path $profileDir "$component.log"
$children=@()
function Write-State([string]$message) {
 $line="$(Get-Date -Format s) $message"
 Write-Host $line
 Add-Content -LiteralPath $log -Value $line
}
function Read-LocalToken([string]$kind){
 try{$s=ConvertTo-SecureString $credentials."$($kind)_dpapi";[Net.NetworkCredential]::new('',$s).Password}
 catch {throw '凭证无法解密。请使用登记时的 Windows 账号，并在原节点核对凭证。'}
 finally{if($s){$s.Dispose()}}
}
function Start-ComponentProcess([string]$exe,[string]$mode){
 $info=[Diagnostics.ProcessStartInfo]::new("$release/$exe",$mode)
 $info.UseShellExecute=$false
 $info.WorkingDirectory=$release
 foreach($key in @($info.Environment.Keys)){if($key -match '^COORDINATOR_'){$info.Environment.Remove($key)|Out-Null}}
 foreach($pair in $environment.GetEnumerator()){$info.Environment[$pair.Key]=$pair.Value}
 [Diagnostics.Process]::Start($info)
}
try{
 $marker="$profileDir/$component.managed"
 if($Managed){[IO.File]::WriteAllText($marker,"$PID");$env:SPECUS_COMPONENT_DRAIN="$profileDir/$component.drain"}
 elseif(Test-Path $marker){Remove-Item -LiteralPath $marker}
 $environment=@{COORDINATOR_URL=$cfg.origin;RUNNER_ID=$receipt.runner_id;RUNNER_INSPECTOR_ID=$receipt.inspector_id;RUNNER_DATA_DIR=$cfg.data;COORDINATOR_INSPECTOR_TOKEN=(Read-LocalToken inspector);SPECUS_SEPARATE_WATCH='1'}
 $plan=$true
 $worker=$true
 if(!$plan -and !$worker){throw '没有支持的正式领取角色，请核对节点授权。'}
 if($plan){$environment.SPECUS_ENROLLED_PLANNER='1';$environment.RUNNER_MASTER_PLANNING_INSPECTOR='1'}
 if($worker){$environment.SPECUS_ENROLLED_WORKER='1'}
 Write-State "$($receipt.node_id) · $component · 状态日志 $log"
 if($component -eq 'Inspector'){
  Write-State '关闭本窗口将停止监督回报。正在连接平台。'

 }else{
  $environment.COORDINATOR_RUNNER_TOKEN=Read-LocalToken runner
  Write-State '关闭本窗口将停止领取。上线后符合条件的存量任务可自动领取。'
  try{
   $preview=Invoke-RestMethod "$($cfg.origin)/v1/execution-nodes/startup-preview" -Headers @{Authorization="Bearer $($environment.COORDINATOR_RUNNER_TOKEN)"} -MaximumRedirection 0 -TimeoutSec 6 -NoProxy
   Write-State "监督就绪 $($preview.inspector_ready) · 原责任 $($preview.responsibilities) · 当前可续办 $($preview.resume) · 新主任务 $($preview.new_limit) · Worker 余量 $($preview.worker_free) · 团队待执行 $($preview.team_workers) · 待审核 $($preview.team_audits)。按现有心跳估算，启动后请刷新节点详情。"
  }catch{
   if([int]$_.Exception.Response.StatusCode -in 401,403){throw '凭证失效或尚未启用，请核对原节点验证及凭证轮换。'}
   Write-State '暂无法预览，继续按授权连接。'
  }
  if($plan){
   $codexBin=$env:RUNNER_MASTER_LEADER_CODEX_BIN
   if((!$codexBin -or !(Test-Path -LiteralPath $codexBin -PathType Leaf)) -and $cfg.PSObject.Properties['codexBin']){$codexBin=$cfg.codexBin}
   if(!$codexBin -or !(Test-Path -LiteralPath $codexBin -PathType Leaf)){$codexBin=[Environment]::GetEnvironmentVariable('RUNNER_MASTER_LEADER_CODEX_BIN','User')}
   if(!$codexBin -or !(Test-Path -LiteralPath $codexBin -PathType Leaf)){
    $cand=Get-ChildItem "$env:USERPROFILE\.codex\packages\standalone\releases\*\bin\codex.exe" -ErrorAction SilentlyContinue | Sort-Object FullName -Descending | Select-Object -First 1
    if($cand){$codexBin=$cand.FullName}
   }
   if(!$codexBin -or !(Test-Path -LiteralPath $codexBin -PathType Leaf)){Write-State '规划模型未配置，执行与审核继续。请核对 RUNNER_MASTER_LEADER_CODEX_BIN。'}else{
    $environment.RUNNER_MASTER_LEADER_CODEX_BIN=$codexBin
    $children+=Start-ComponentProcess runner.exe master-planning-watch}
  }
  if($worker){$environment.SPECUS_TEAM_AUDITOR='1'}
  if($worker){$children+=Start-ComponentProcess runner.exe dispatch-watch}
 }
 $last=''
 while($true){
  if($Managed -and (Test-Path $env:SPECUS_COMPONENT_DRAIN)){
    if(!($children|Where-Object {!$_.HasExited})){break}
    Start-Sleep 1;continue
  }
  if($children|Where-Object HasExited){throw '组件已退出，请核对状态日志、平台连接与凭证，恢复后重启本组件。'}
  if($component -eq 'Inspector'){
   $probe=Start-ComponentProcess runner-inspector.exe $(if($plan){'master-retry'}else{'worker-ready'})
   try{$probe.WaitForExit()}finally{if(!$probe.HasExited){$probe.Kill()}}
   $state=if($probe.ExitCode -eq 0){'监督就绪，平台已收到回报'}else{'监督未就绪，正在重连。请检查连接、登记状态与凭证。'}
   $probe.Dispose()
  }else{$state='领取进程已启动，实际委派与等待原因见节点详情。'}
  if($last -ne $state -or (Get-Date) -ge $heartbeat){Write-State $state;$last=$state;$heartbeat=(Get-Date).AddSeconds(30)}
  Start-Sleep -Seconds 3
 }
}finally{
 foreach($child in $children){if(!$child.HasExited){$child.Kill()};$child.Dispose()}
 $lock.ReleaseMutex()
 $lock.Dispose()
}
