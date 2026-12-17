import { createHash } from 'node:crypto';
import { execFile, spawn } from 'node:child_process';
import { once } from 'node:events';
import { mkdir, open, readFile, unlink, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { isAbsolute, join } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { pathToFileURL } from 'node:url';
import { promisify } from 'node:util';
import * as parser from './intake.mjs';
import { createObserveRuntime, createServeRuntime, releaseSha } from './master-stream-runtime.mjs';

const run = promisify(execFile);
const env = process.env;
const get = key => {
  const value = env[key];
  if (!value || value.length > 4096 || /[\r\n]/u.test(value)) throw new Error('missing_launch_configuration');
  return value;
};
const absolute = value => {
  if (!isAbsolute(value)) throw new Error('configuration_path_must_be_absolute');
  return value;
};
const journal = event => process.stdout.write(JSON.stringify({event,at:new Date().toISOString()})+'\n');

const guardScript = [
  "$ErrorActionPreference='Stop'",
  "$rows=@(Get-NetTCPConnection -State Listen -LocalPort 8791)",
  "if($rows.Count -ne 1 -or $rows[0].LocalAddress -ne '127.0.0.1'){exit 1}",
  "$p=Get-Process -Id $rows[0].OwningProcess",
  "$sha=(Get-FileHash -LiteralPath $p.Path).Hash.ToLowerInvariant()",
  "$p.Id.ToString() + ' ' + $sha",
].join('\n');
const powershell = 'pwsh.exe';

async function runningRelease() {
  const { stdout } = await run(powershell,['-NoLogo','-NoProfile','-NonInteractive','-Command',guardScript],
    { timeout:3500,windowsHide:true,maxBuffer:4096 });
  const match = /^([1-9]\d*) ([a-f0-9]{64})$/u.exec(stdout.trim());
  if (!match || match[2] !== releaseSha) throw new Error('wrong_listener');
  return match[1];
}

async function sealIdentity(identity) {
  const output = absolute(get('SPECUS_MASTER_OBSERVATION_OUT'));
  const script = "$ErrorActionPreference='Stop';$x=[Console]::In.ReadToEnd();ConvertFrom-SecureString (ConvertTo-SecureString -String $x -AsPlainText -Force)";
  const child = spawn(powershell,['-NoLogo','-NoProfile','-NonInteractive','-Command',script],
    {windowsHide:true,stdio:['pipe','pipe','ignore']});
  let ciphertext='';
  child.stdout.setEncoding('utf8');
  child.stdout.on('data',buffer=>{ciphertext+=buffer;});
  const done=once(child,'close');
  child.stdin.end(identity);
  const [code]=await done;
  if(code!==0 || !/^[a-fA-F0-9]{100,16000}$/u.test(ciphertext.trim()))throw new Error('identity_sealing_failed');
  await writeFile(output,ciphertext.trim()+'\n',{encoding:'utf8',flag:'wx',mode:0o600});
}

let startupPhase = "argument";

async function main() {
  if (process.platform !== 'win32') throw new Error('windows_only');
  const [mode, profilePath, ...more] = process.argv.slice(2);
  if (more.length || !['serve','observe','send-only'].includes(mode) || !profilePath) throw new Error('invalid_command');
  const sendOnly = mode === 'send-only';
  const continuation = process.env.SPECUS_MASTER_ARCHIVE_CONTINUATION === '1';
  if (continuation && !sendOnly) throw new Error('continuation_requires_send_only');
  const verifiedServe = mode === 'serve' || sendOnly;
  const path=absolute(profilePath);
  startupPhase = 'profile';
  let sendOnlyUntil;
  if (sendOnly) {
    const cutoff = get('SPECUS_MASTER_SEND_UNTIL_UNIX');
    if (!/^\d{10}$/u.test(cutoff)) throw new Error('invalid_send_cutoff');
    sendOnlyUntil = Number(cutoff) * 1000;
  }
  const readProfile=async()=>JSON.parse((await readFile(path,'utf8')).replace(/^\uFEFF/u,''));
  const profile=await readProfile();
  if (profile.appId !== get('SPECUS_MASTER_VERIFIED_APP_ID')) throw new Error('profile_application_unverified');
  let pid;
  startupPhase = 'release_pin';
  if (verifiedServe) pid=await runningRelease();
  const verifyCoordinator=async()=>{try{return pid===await runningRelease();}catch{return false;}};
  startupPhase = 'application_lock';
  const lockRoot=join(tmpdir(),'specus-master-stream-locks');
  await mkdir(lockRoot,{recursive:true,mode:0o700});
  const key=createHash('sha256').update(profile.appId).digest('hex');
  const lockPath=join(lockRoot,key+'.lock');
  const lock=await open(lockPath,'wx',0o600);
  let client;
  const aborted=new AbortController();
  const stop=()=>aborted.abort();
  process.once('SIGINT',stop);
  process.once('SIGTERM',stop);
  try {
    await lock.writeFile(String(process.pid));
    for (const method of ["debug","info","warn","error","log"]) console[method]=()=>{};
    startupPhase = 'sdk';
    const sdk = await import(pathToFileURL(absolute(get('SPECUS_DINGTALK_SDK'))).href);
    if (sdk.TOPIC_ROBOT !== parser.robotTopic) throw new Error('sdk_robot_topic_mismatch');
    client = new sdk.DWClient({clientId:get('DINGTALK_CLIENT_ID'),clientSecret:get('DINGTALK_CLIENT_SECRET'),
      subscriptions:[],maxPendingCallbackHandlers:8,dump:false,debug:false,autoReconnect:false});
    startupPhase = 'coordinator_contract';
    const runtime = verifiedServe
      ? await createServeRuntime({ readProfile,parser,client,journal,verifyCoordinator,fetchCoordinator:fetch,fetchChannel:fetch,
          bridgeToken:get('COORDINATOR_DINGTALK_WORKSPACE_TOKEN'),sendOnlyUntil,continuation })
      : await createObserveRuntime({readProfile,parser,client,journal,saveIdentity:sealIdentity});
    if (sendOnly) {
      startupPhase = 'send_only';
      journal('send_only_ready');
      while (!aborted.signal.aborted && await runtime.tick()) {
        await delay(900,undefined,{signal:aborted.signal}).catch(()=>{});
      }
      journal('send_only_closed');
      return;
    }
    startupPhase = 'stream_connect';
    client.registerCallbackListener(sdk.TOPIC_ROBOT,runtime.callback);
    await Promise.race([client.connect(),delay(20_000,undefined,{ref:false}).then(()=>{throw new Error('stream_connect_timed_out');})]);
    journal(mode==='serve'?'pilot_connected':'observation_connected');
    while (!aborted.signal.aborted && client.connected && await runtime.tick()) {
      await delay(900,undefined,{signal:aborted.signal}).catch(()=>{});
    }
    journal('stream_closed');
  } finally {
    process.off('SIGINT',stop);
    process.off('SIGTERM',stop);
    try { if(client && !sendOnly)client.disconnect(); } finally {
      await lock.close();
      await unlink(lockPath);
    }
  }
}

try { await main(); }
catch {
  journal('pilot_stopped_' + startupPhase);
  journal('stream_stopped_or_configuration_rejected');
  process.exitCode=1;
}

