#Requires -Version 7.0
$ErrorActionPreference='Stop'
$d=Join-Path (Split-Path $PSScriptRoot) profile
$cfg=Get-Content "$d/launch.json" -Raw|ConvertFrom-Json
$x=Get-Content "$d/credential-envelope.json" -Raw|ConvertFrom-Json
if(!$cfg.node -or $cfg.origin -ne $x.origin -or $cfg.registrationPackage -ne $x.package_sha256){throw '登记不匹配'}
$lock=[Threading.Mutex]::new($false,"Local\SPECUS-$($cfg.node)-Manager")
try{$ok=$lock.WaitOne(0)}catch [Threading.AbandonedMutexException]{$ok=$true}
if(!$ok){return}
$token=ConvertTo-SecureString $x.runner_dpapi
$body=@{package=$cfg.registrationPackage};$states=@{}
foreach($k in 'Inspector','Runner'){
 $v=if(Test-Path "$d/$k.desired"){Get-Content "$d/$k.desired" -Raw|ConvertFrom-Json -AsHashtable}else{@{run=$false;applied=0}}
 $body[$k]=@{actual='stopped';applied=$v.applied}
 $states[$k]=@{desired=$v;fail=0;next=0}
}
try{
 while($true){
  try{
   $r=Invoke-RestMethod "$($cfg.origin)/v1/execution-nodes/component-status" -Authentication Bearer -Token $token -AllowUnencryptedAuthentication -MaximumRedirection 0 -Method Post -Body ($body|ConvertTo-Json) -ContentType application/json -NoProxy -TimeoutSec 8
  }catch{
   if([int]$_.Exception.Response.StatusCode -in 401,403){throw '授权不可用，自动恢复已停止'}
   Start-Sleep 6;continue
  }
  foreach($k in 'Inspector','Runner'){
   $s=$states[$k];$v=$s.desired;$remote=$r.$k;$flag="$d/$k.drain"
   $now=[DateTimeOffset]::UtcNow.ToUnixTimeSeconds()
   $m=[Threading.Mutex]::new($false,"Local\SPECUS-$($cfg.node)-$k")
   try{$free=$m.WaitOne(0)}catch [Threading.AbandonedMutexException]{$free=$true}
   if($free){$m.ReleaseMutex()};$m.Dispose()
   if(!$free -and !(Test-Path "$d/$k.managed")){$body[$k].actual='manual';continue}
   if($s.child -and !$s.child.HasExited -and $free){continue}
   if($s.child -and $s.child.HasExited){
    if(!(Test-Path $flag)){$s.fail++;$s.next=$now+[Math]::Pow(2,$s.fail)+(Get-Random -Maximum 4)}
    $s.child.Dispose();$s.child=$null
   }
   if($remote.generation -gt $v.applied){
    if($remote.operation -in 'stop','restart' -and !$free){
     if($k -eq 'Runner' -or $r.occupied -eq 0){[IO.File]::WriteAllText($flag,'drain')}
     $body[$k].actual='draining';continue
    }
    if($remote.operation -ne 'cancelled'){$v.run=$remote.operation -ne 'stop';$s.fail=0;$s.next=0}
    $v.applied=$remote.generation
    $v|ConvertTo-Json|Set-Content "$d/$k.tmp"
    [IO.File]::Move("$d/$k.tmp","$d/$k.desired",$true)
   }
   $body[$k].applied=$v.applied
   $body[$k].actual=if(!$free){'running'}elseif(!$v.run){'stopped'}elseif($s.fail -ge 6){'failed'}else{'backoff'}
   if($free -and $v.run -and $now -ge $s.next -and $s.fail -lt 6){
    if(Test-Path $flag){Remove-Item -LiteralPath $flag}
    $s.child=Start-Process "$PSHOME/pwsh.exe" -WindowStyle Hidden -PassThru -ArgumentList ('-NoProfile -File "{0}/Start-{1}.ps1" -Managed' -f $PSScriptRoot,$k)
   }
  }
  Start-Sleep 3
 }
}finally{$token.Dispose();$lock.ReleaseMutex();$lock.Dispose()}
