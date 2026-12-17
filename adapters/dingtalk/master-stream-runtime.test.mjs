import test from 'node:test';
import assert from 'node:assert/strict';
import * as parser from './intake.mjs';
import { createObserveRuntime, createServeRuntime, releaseSha } from './master-stream-runtime.mjs';

const now=1800000001000;
const profile = {
  origin:'http://127.0.0.1:8791',revision:'MA-Integration-10-Limited-Pilot-Sender70',releaseSha256:releaseSha,workspaceId:'system-test-ws',
  appId:'fixture-app',corpId:'fixture-corp',conversationId:'fixture-dm',senderStaffId:'fixture-person',
  robotCode:'fixture-robot',chatbotUserId:'fixture-chatbot',approvedCommand:'/test 合成观测',
  opensAt:now-500,expiresAt:now+10000,sendExpiresAt:now+50000,masterGuardVerified:true,
  receiveEnabled:true,sendEnabled:true,acceptClarification:true
};
const frame=(text=profile.approvedCommand,overrides={})=>({
  type:'CALLBACK',headers:{topic:parser.robotTopic,messageId:'fixture-ack'},
  data:JSON.stringify({chatbotCorpId:profile.corpId,senderCorpId:profile.corpId,
    conversationId:profile.conversationId,senderStaffId:profile.senderStaffId,chatbotUserId:profile.chatbotUserId,
    robotCode:profile.robotCode,conversationType:'1',createAt:now,msgId:'fixture-original',msgtype:'text',
    text:{content:text},...overrides})
});
const reply=(status,body)=>new Response(body===undefined?null:JSON.stringify(body),{status,headers:{'content-type':'application/json'}});

function fixture(overrides={}){
  let current={...profile};
  let live=true, channelOutcome='success', want='pending';
  const traces=[], sends=[], ack=[], journal=[];
  const deps={readProfile:async()=>current,clock:()=>now,parser,bridgeToken:'fixture-key',
    client:{
      getAccessToken:async()=>{traces.push('fresh-token');return 'fixture-channel-token';},
      socketCallBackResponse:(id,payload)=>ack.push({id,payload})
    },
    verifyCoordinator:async()=>live,
    fetchCoordinator:async(url,options)=>{
      assert.equal(url.origin,profile.origin);
      assert.equal(options.redirect,'error');
      traces.push(url.pathname.split('/').at(-1));
      const parts=url.pathname.split('/');
      const last=parts.at(-1);
      if(last==='check')return reply(200,{mode:'master',contract_version:1});
      if(last==='master-intake')return reply(202,{status:'received',intake_key:'a'.repeat(64),work_state:'received'});
      if(last==='answer')return reply(202,{status:'answer_recorded',notification_id:11});
      if(last==='master-notifications')return reply(200,{items:[{id:11,kind:'intake_clarification',state:want,generation:0}]});
      if(last==='claim')return reply(200,{id:11,generation:1,lease_until:Math.floor(deps.clock()/1000)+12,body:'合成澄清问题'});
      if(last==='authorize-send')return reply(204);
      if(last==='report'){want=JSON.parse(options.body).report.result;return reply(204);}
      assert.fail('unexpected route');
    },
    fetchChannel:async(url,options)=>{
      assert.equal(url.origin,'https://api.dingtalk.com');
      assert.equal(options.redirect,'error');
      sends.push(JSON.parse(options.body));
      if(channelOutcome==='unknown')throw new Error('synthetic timeout');
      return reply(200,{processQueryKey:'fixture-delivery'});
    },
    journal:value=>journal.push(value),
    ...overrides,
  };
  return {deps,traces,sends,ack,journal,update:value=>{current={...current,...value};},
    gate:value=>{live=value;},channel:value=>{channelOutcome=value;}};
}

test('sole allowed callback and exact reply; outbox authorizes again before a single original-chat send',async()=>{
  const f=fixture(), runtime=await createServeRuntime(f.deps);
  await runtime.callback(frame(profile.approvedCommand,{chatbotUserId:'another-bot'}));
  assert.equal(f.traces.filter(x=>x==='master-intake').length,0);
  await runtime.callback(frame());
  assert.equal(f.traces.filter(x=>x==='master-intake').length,1);
  assert.equal(await runtime.tick(),true);
  assert.deepEqual(f.traces.slice(-5),['master-notifications','claim','fresh-token','authorize-send','report']);
  assert.deepEqual(f.sends[0].userIds,[profile.senderStaffId]);
  await runtime.callback(frame('/answer 11 refund-fixture-v1',{msgId:'fixture-answer',senderStaffId:'other'}));
  assert.equal(f.traces.filter(x=>x==='answer').length,0);
  await runtime.callback(frame('/answer 11 refund-fixture-v1',{msgId:'fixture-answer'}));
  assert.equal(f.traces.filter(x=>x==='answer').length,1);
  await runtime.callback(frame('/answer 11 refund-fixture-v1',{msgId:'fixture-answer'}));
  assert.equal(f.traces.filter(x=>x==='answer').length,1);
  await runtime.tick();
  assert.equal(f.sends.length,1);
  assert.ok(f.journal.includes('master_answer_recorded'));
});

test('closed profile, wrong release or changed live coordinator causes zero submission or outbound transmission',async()=>{
  for(const config of [{receiveEnabled:false,sendEnabled:false},{releaseSha256:'a1c13a88e5a31bae4853e6b6a74fb91401f88dbfaeae1ed03357c243667bba58'},{expiresAt:now-1,sendExpiresAt:now-1}]){
    const f=fixture();f.update(config);
    await assert.rejects(createServeRuntime(f.deps));
    assert.deepEqual(f.traces,[]);
  }
  const f=fixture(), runtime=await createServeRuntime(f.deps);
  f.gate(false);
  await runtime.callback(frame());
  assert.equal(await runtime.tick(),false);
  assert.deepEqual(f.traces,['check']);
  assert.equal(f.sends.length,0);
  const another=fixture();const rt=await createServeRuntime(another.deps);
  another.update({receiveEnabled:false,sendEnabled:false,masterGuardVerified:false});
  assert.equal(await rt.tick(),false);
  assert.deepEqual(another.sends,[]);
});

test('uncertain OTO result stays unknown and is not retried by the next sweep',async()=>{
  const f=fixture(), runtime=await createServeRuntime(f.deps);
  f.channel('unknown');
  assert.equal(await runtime.tick(),true);
  assert.equal(await runtime.tick(),true);
  assert.equal(f.sends.length,1);
  assert.ok(f.journal.includes('dispatch_unknown'));
  assert.equal(f.traces.filter(x=>x==='claim').length,1);
});

test('observation uses only exact scoped callback metadata; no forwarding or external reply',async()=>{
  const observed={...profile,receiveEnabled:false,sendEnabled:false,observeEnabled:true,probeCommand:'/probe specus-abcd1234ef56'};
  let saved;
  const ack=[],events=[];
  const runtime=await createObserveRuntime({readProfile:async()=>observed,parser,clock:()=>now,
    client:{socketCallBackResponse:(_,state)=>ack.push(state.status)},journal:x=>events.push(x),
    saveIdentity:async value=>{saved=value;}});
  await runtime.callback(frame(observed.probeCommand,{robotCode:'other-robot'}));
  await runtime.callback(frame(observed.probeCommand,{senderStaffId:'other-person'}));
  assert.equal(saved,undefined);
  assert.equal(await runtime.tick(),true);
  await runtime.callback(frame(observed.probeCommand,{msgtype:'richText',content:{richText:[{type:'at',text:observed.probeCommand}]}}));
  assert.equal(saved,undefined);
  await runtime.callback(frame(observed.probeCommand,{msgtype:'richText',content:{richText:[{type:'text',text:observed.probeCommand}]}}));
  assert.equal(saved,profile.chatbotUserId);
  assert.deepEqual(ack,['ignored','ignored','ignored','observed']);
  assert.deepEqual(events,['pinned_callback_identity_observed']);
  assert.equal(await runtime.tick(),false);
});


test('Windows CLI observation seals the fixture identity and exits its sole fake listener',async()=>{
  if(process.platform!=='win32')return;
  const {execFile}=await import('node:child_process');
  const {mkdtemp,readFile,writeFile,rm}=await import('node:fs/promises');
  const {tmpdir}=await import('node:os');
  const {join,resolve,dirname}=await import('node:path');
  const {fileURLToPath}=await import('node:url');
  const {promisify}=await import('node:util');
  const {randomUUID}=await import('node:crypto');
  const scratch=await mkdtemp(join(tmpdir(),'specus-stream-fixture-'));
  try {
    const fixtureIdentity='synthetic-dpapi-identity';
    const clock=Date.now();
    const config={...profile,appId:'fixture-'+randomUUID(),receiveEnabled:false,sendEnabled:false,observeEnabled:true,
      opensAt:clock-2000,expiresAt:clock+60000,probeCommand:'/probe specus-abcd1234ef56'};
    const relative=dirname(fileURLToPath(import.meta.url));
    const fakeSdk=join(scratch,'fake-sdk.mjs');
    const profilePath=join(scratch,'profile.json');
    const sealed=join(scratch,'sealed.txt');
    const observedFrame=frame(config.probeCommand,{chatbotUserId:fixtureIdentity,createAt:clock});
    await writeFile(profilePath,JSON.stringify(config));
    const mock='export const TOPIC_ROBOT='+JSON.stringify(parser.robotTopic)+
      ';export class DWClient{registerCallbackListener(_,f){this.callback=f;}socketCallBackResponse(){}'+
      'async connect(){this.connected=true;await this.callback('+JSON.stringify(observedFrame)+');}disconnect(){this.connected=false;}}';
    await writeFile(fakeSdk,mock);
    const {stdout,stderr}=await promisify(execFile)(process.execPath,[resolve(relative,'master-stream.mjs'),'observe',profilePath],{
      windowsHide:true,timeout:20000,env:{...process.env,SPECUS_MASTER_VERIFIED_APP_ID:config.appId,SPECUS_DINGTALK_SDK:fakeSdk,
        SPECUS_MASTER_OBSERVATION_OUT:sealed,DINGTALK_CLIENT_ID:'synthetic-client',DINGTALK_CLIENT_SECRET:'synthetic-only'}});
    assert.match(stdout,/pinned_callback_identity_observed/);
    assert.match(stdout,/stream_closed/);
    assert.equal(stderr,'');
    assert.ok(!stdout.includes(fixtureIdentity));
    const encrypted=await readFile(sealed,'utf8');
    assert.match(encrypted.trim(),/^[a-f0-9]{100,}$/i);
    assert.ok(!encrypted.includes(fixtureIdentity));
  } finally {await rm(scratch,{recursive:true,force:true});}
});

test('outbound-only restart preserves caller and cutoff and never receives or resends', async()=>{
  let clock=now;
  const deadline=profile.sendExpiresAt;
  const f=fixture({clock:()=>clock,sendOnlyUntil:deadline});
  f.update({receiveEnabled:false,sendEnabled:true,acceptClarification:false});
  let runtime=await createServeRuntime(f.deps);
  await runtime.callback(frame());
  await runtime.callback(frame('/answer 11 refund-fixture-v1',{msgId:'fixture-old-answer'}));
  assert.deepEqual(f.ack,[]);
  assert.deepEqual(f.traces,['check']);
  f.channel('unknown');
  assert.equal(await runtime.tick(),true);
  assert.deepEqual(f.traces.slice(-5),['master-notifications','claim','fresh-token','authorize-send','report']);
  assert.deepEqual(f.sends.map(s=>s.userIds),[[profile.senderStaffId]]);

  runtime=await createServeRuntime(f.deps);
  assert.equal(await runtime.tick(),true);
  assert.equal(f.sends.length,1);
  assert.equal(f.traces.filter(value=>value==='claim').length,1);
  assert.ok(f.journal.includes('dispatch_unknown'));
  clock=deadline;
  assert.equal(await runtime.tick(),false);
  await assert.rejects(createServeRuntime(f.deps),/pilot_closed/);
  assert.equal(f.sends.length,1);
});

test('outbound-only startup or refresh refuses adjusted cutoff and reopened receive',async()=>{
  const deadline=profile.sendExpiresAt;
  const f=fixture({sendOnlyUntil:deadline});
  f.update({receiveEnabled:false,sendEnabled:true,acceptClarification:false,sendExpiresAt:deadline+1000});
  await assert.rejects(createServeRuntime(f.deps),/invalid_outbound_window/);
  assert.deepEqual(f.traces,[]);
  f.update({sendExpiresAt:deadline});
  const runtime=await createServeRuntime(f.deps);
  f.update({receiveEnabled:true,acceptClarification:true});
  assert.equal(await runtime.tick(),false);
  await runtime.callback(frame());
  assert.deepEqual(f.traces,['check']);
});

test('outbound-only restart retains the pinned coordinator and bridge contract',async()=>{
  const untrusted=fixture({sendOnlyUntil:profile.sendExpiresAt});
  untrusted.update({receiveEnabled:false,sendEnabled:true,acceptClarification:false});
  untrusted.gate(false);
  await assert.rejects(createServeRuntime(untrusted.deps),/pilot_closed_or_release_unverified/);

  const revoked=fixture({
    sendOnlyUntil:profile.sendExpiresAt,
    fetchCoordinator:async ()=>reply(403),
  });
  revoked.update({receiveEnabled:false,sendEnabled:true,acceptClarification:false});
  await assert.rejects(createServeRuntime(revoked.deps),/master_contract_unverified/);
  assert.deepEqual(revoked.sends,[]);
});


test('closed case driver uses only dedicated case routes and pinned original recipient',async()=>{
  const requests=[];
  let state='pending';
  let authorize=0;
  const f=fixture({
    sendOnlyUntil:profile.sendExpiresAt,continuation:true,
    fetchCoordinator:async(url,opts)=>{
      assert.equal(url.pathname,'/v1/workspace-dingtalk/master-case-delivery');
      const {caller,action}=JSON.parse(opts.body);
      assert.deepEqual(caller,{corp_id:profile.corpId,conversation_id:profile.conversationId,sender_staff_id:profile.senderStaffId});
      requests.push(action);
      if(action.operation==='list')return reply(200,{state,items:state==='pending'?[{id:55,kind:'archive',state,generation:0}]:[]});
      assert.equal(action.notification_id,55);
      if(action.operation==='claim')return reply(200,{id:55,generation:1,lease_until:Math.floor(now/1000)+12,body:'synthetic frozen case result'});
      if(action.operation==='authorize'){authorize++;assert.equal(action.generation,1);return reply(204);}
      if(action.operation==='report'){state=action.result;return reply(204);}
      assert.fail('unexpected case action');
    },
  });
  f.update({receiveEnabled:false,sendEnabled:true,acceptClarification:false});
  const runtime=await createServeRuntime(f.deps);
  await runtime.callback(frame());
  assert.deepEqual(requests.map(x=>x.operation),['list']);
  f.channel('unknown');
  assert.equal(await runtime.tick(),true);
  assert.deepEqual(requests.map(x=>x.operation),['list','list','claim','authorize','report']);
  assert.equal(state,'unknown');
  assert.equal(f.sends.length,1);
  assert.equal(authorize,1);
  const restarted=await createServeRuntime(f.deps);
  await restarted.tick();
  assert.equal(f.sends.length,1);
});


test('explicit until-revoked grants survive long operation and restart, while disable still stops both paths',async()=>{
  let time=now+48*3600_000;
  const f=fixture({clock:()=>time});
  f.update({untilRevoked:true,expiresAt:null,sendExpiresAt:null});
  const runtime=await createServeRuntime(f.deps);
  await runtime.callback(frame(profile.approvedCommand,{createAt:time}));
  assert.ok(f.traces.includes('master-intake'));
  assert.equal(await runtime.tick(),true);
  assert.equal(f.sends.length,1);
  time+=3600_000;
  const restarted=await createServeRuntime(f.deps);
  assert.equal(await restarted.tick(),true);
  assert.equal(f.sends.length,1);
  f.update({receiveEnabled:false,sendEnabled:false});
  await restarted.callback(frame(profile.approvedCommand,{createAt:time,msgId:'new-id'}));
  assert.equal(await restarted.tick(),false);
  assert.equal(f.traces.filter(x=>x==='master-intake').length,1);
  await assert.rejects(createServeRuntime(f.deps));
});

test('no implicit renewal on expiry, malformed dates or change of grant, including send-only',async()=>{
  let time=now+2*3600_000;
  const f=fixture({clock:()=>time});
  f.update({expiresAt:time+2000,sendExpiresAt:time+4000});
  const runtime=await createServeRuntime(f.deps);
  await runtime.callback(frame(profile.approvedCommand,{createAt:time}));
  assert.ok(f.traces.includes('master-intake'));
  time+=4000;
  assert.equal(await runtime.tick(),false);
  await assert.rejects(createServeRuntime(f.deps));
  f.update({untilRevoked:true});
  await assert.rejects(createServeRuntime(f.deps));
  f.update({expiresAt:null,sendExpiresAt:null,untilRevoked:undefined});
  await assert.rejects(createServeRuntime(f.deps));
  f.update({untilRevoked:true});
  assert.equal(await runtime.tick(),false);
  await assert.rejects(createServeRuntime({...f.deps,sendOnlyUntil:time+1}));
});
