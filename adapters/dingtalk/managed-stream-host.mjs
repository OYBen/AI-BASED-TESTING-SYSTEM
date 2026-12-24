import { createInterface } from "node:readline";
import { appendFile } from "node:fs/promises";
import { setTimeout as sleep } from "node:timers/promises";
import { pathToFileURL } from "node:url";
import { sessionReceipt } from "./intake.mjs";
import { managedReception,sessionTarget } from "./managed-reception.mjs";

const lines = createInterface({ input: process.stdin, crlfDelay: Infinity });
const input = lines[Symbol.asyncIterator]();
let client;
let shouldStop = false;
try {
  const first = await input.next();
  if (first.done) process.exit(12);
  const config = JSON.parse(first.value);
  const continuing = config.workspaceManaged === true ||
    (config.untilRevoked === true && config.deadline_ms === null);
  const permitted = () => continuing || (config.untilRevoked !== true &&
    Number.isSafeInteger(config.deadline_ms) && Date.now() < config.deadline_ms);
  if (!permitted()) process.exit(12);
  const origin = new URL(config.origin);
  if (origin.protocol !== "http:" || !["127.0.0.1","[::1]"].includes(origin.hostname) ||
      origin.pathname !== "/" || origin.search || origin.hash || origin.username || origin.password) {
    process.exit(12);
  }
  for (const method of ["debug","info","warn","error","log"]) console[method]=()=>{};
  const sdk = await import(pathToFileURL(config.sdk).href);
  if (sdk.TOPIC_ROBOT !== "/v1.0/im/bot/messages/get") process.exit(12);
  const send = async (route, body) => {
    const response = await fetch(new URL("/v1/workspace-dingtalk/managed/" + route,origin),{
      method:"POST",redirect:"error",signal:AbortSignal.timeout(12000),
      headers:{"Content-Type":"application/json",Authorization:"Bearer " + config.token},
      body:JSON.stringify(body)
    });
    if (response.status!==200) { await response.body?.cancel(); throw new Error("managed request rejected"); }
    return response.json();
  };
  client = new sdk.DWClient({clientId:config.clientId,clientSecret:config.secret,
    subscriptions:[],maxPendingCallbackHandlers:8,dump:false,debug:false,autoReconnect:false});
  let ready = false;
  const reply = sessionReceipt({getAccessToken:()=>client.getAccessToken()});
  const timingPath=process.env.SPECUS_DINGTALK_TIMING_PATH;
  let timingCount=0;
  const observeTiming=timingPath? trace=>{
    if(timingCount++<64) void appendFile(timingPath,JSON.stringify(trace)+"\n").catch(()=>{});
  }:undefined;
  const genericReply = async (message,receipt_id,destination_digest) => {
    if (!ready || shouldStop) return;
    const request={cursor:config.cursor,receipt_id,destination_digest};
    let approval;
    try { approval=await send("generic-reply",request); } catch { return; }
    if (approval?.body!=="暂时无法处理这条测试请求。请在 SPECUS 工作台查看可用办理方式，或私聊机器人获取帮助。") return;
    let result="failed";
    if (!shouldStop && ready) {
      try { await reply(message,null,null,approval.body); result="channel_accepted"; }
      catch { result="unknown"; }
    }
    try { await send("generic-reply",{...request,result}); } catch {}
  };
  const botReply = async (message, receipt_id, destination_digest, mark) => {
    const request = { cursor: config.cursor, receipt_id, destination_digest };
    if (!ready || shouldStop || message.sessionWebhookExpiredTime <= Date.now()) return;
    let grant;
    for (const delayMs of [0, 400, 1000]) {
      if (delayMs > 0) {
        await sleep(delayMs);
        if (!ready || shouldStop || message.sessionWebhookExpiredTime <= Date.now()) return;
      }
      try {
        grant = await send("bot-reply", {...request,card_supported:config.cardCallbacks===true});
        break;
      } catch {
        grant = undefined;
      }
    }
    if (!grant) { mark("result","claim_failed"); return; }
    mark("claimedMs");
    let result = "failed";
    if (typeof grant?.body === "string" && grant.body && ready && !shouldStop &&
        message.sessionWebhookExpiredTime > Date.now()) {
      const tracedReply=observeTiming?sessionReceipt({getAccessToken:async()=>{
        mark("tokenStartedMs");
        try { return await client.getAccessToken(); } finally { mark("tokenFinishedMs"); }
      }}):reply;
      try {
        if (grant.card && config.cardCallbacks) {
          let token, permission;
          try {
            if (message.conversationType==="1" && message.senderStaffId===grant.card.staff_id) {
              token=await client.getAccessToken();
              permission=await send("case-card-authorize",{...request,out_track_id:grant.card.track_id});
            }
          } catch {}
          if (!token || permission?.state!=="authorized" || !ready || shouldStop ||
              message.sessionWebhookExpiredTime<=Date.now()) {
            await send("bot-reply",{...request,result:"failed"}).catch(()=>{});
            return;
          }
          const response=await fetch("https://api.dingtalk.com/v1.0/card/instances/createAndDeliver",{
            method:"POST",headers:{"x-acs-dingtalk-access-token":token,"content-type":"application/json"},
            redirect:"error",signal:AbortSignal.timeout(4000),
            body:JSON.stringify({cardTemplateId:grant.card.template_id,outTrackId:grant.card.track_id,
              callbackType:"STREAM",userIdType:1,openSpaceId:"dtv1.card//IM_ROBOT."+grant.card.staff_id,
              cardData:{cardParamMap:{message:grant.card.message}},
              imRobotOpenSpaceModel:{supportForward:false},imRobotOpenDeliverModel:{spaceType:"IM_ROBOT"}}),
          });
          if (!response.ok) throw new Error("card delivery unconfirmed");
          const data=await response.json();
          if (data.success!==true && data.errcode!==0) throw new Error("card delivery unconfirmed");
        } else if (!grant.card) {
          await tracedReply(message,null,null,grant.body);
        } else {
          await send("bot-reply",{...request,result:"failed"});
          return;
        }
        result="channel_accepted";
        mark("channelAcceptedMs");
      } catch { result = "unknown"; }
    }
    mark("result",result);
    try { await send("bot-reply", { ...request, result }); mark("recordedReplyMs"); } catch {}
  };
  const caseReplies = new Set();
  const caseReply = async (message, receipt_id, destination_digest) => {
    if (caseReplies.has(receipt_id) || caseReplies.size >= 8) return;
    caseReplies.add(receipt_id);
    try {
      const request = { cursor:config.cursor, receipt_id, destination_digest };
      const deadline = message.sessionWebhookExpiredTime;
      const delivered = new Set();
      while (ready && !shouldStop && Date.now()<deadline) {
        let grant;
        try { grant=await send("case-reply",request); } catch { return; }
        if (grant?.key && grant?.body) {
          if (delivered.has(grant.key)) return;
          let result="failed";
          try {
            const knownFixture = typeof client.fixtureCaseReceipt === "function";
            if (knownFixture) {
              result="unknown";
              await client.fixtureCaseReceipt(message,grant.key,grant.body);
            } else {
              const guardedReply=sessionReceipt({getAccessToken:async()=>{
                const token=await client.getAccessToken();
                const permission=await send("case-reply",{...request,authorize:grant.key});
                if (permission?.state!=="authorized" || !ready || shouldStop ||
                    Date.now()>=deadline) throw new Error("case delivery permission expired");
                result="unknown";
                return token;
              }});
              await guardedReply(message,null,null,grant.body);
            }
            result="channel_accepted";
          } catch {}
          try {
            const saved=await send("case-reply",{...request,result:[grant.key,result]});
            if (result!=="channel_accepted" || saved?.state!==result) return;
            delivered.add(grant.key);
            // One intake can atomically create both the case and its task.
            // Fetch a distinct intent and reauthorize it using the original destination.
            continue;
          } catch { return; }
        }
        if (grant?.state==="feedback") {
          await botReply(message,receipt_id,destination_digest,()=>{});
          return;
        }
        if (grant?.state!=="idle") return;
        await sleep(500);
      }
    } finally {
      caseReplies.delete(receipt_id);
    }
  };
  const receive = managedReception({identity:config.identity,workspaceManaged:config.workspaceManaged,cursor:config.cursor,
    submit:body=>send("messages",body), genericReply, caseReply, botReply, observeTiming,
    ack:(id,status)=>ready && !shouldStop && client.socketCallBackResponse(id,status)});
  client.registerCallbackListener(sdk.TOPIC_ROBOT, frame => ready && !shouldStop ? receive(frame) : undefined);
  const cardTopic="/v1.0/card/instances/callback";
  if (config.workspaceManaged && config.cardCallbacks) client.registerCallbackListener(cardTopic,async frame=>{
    if (!ready || shouldStop || frame?.type!=="CALLBACK" || frame.headers?.topic!==cardTopic ||
        typeof frame.headers?.messageId!=="string" || typeof frame.data!=="string" || frame.data.length>8192) return;
    try {
      const envelope=JSON.parse(frame.data);
      const content=JSON.parse(envelope.content);
      const options=content?.cardPrivateData?.actionIds;
      if (envelope.type!=="actionCallback" || !Array.isArray(options) || options.length!==1 ||
          !["use_existing","other_project","new_project","later"].includes(options[0])) return;
      const result=await send("case-card-action",{cursor:config.cursor,event_id:frame.headers.messageId,
        out_track_id:envelope.outTrackId,corp_id:envelope.corpId,user_id:envelope.userId,action:options[0]});
      if (ready && !shouldStop && typeof result.message==="string") {
        await client.socketCallBackResponse(frame.headers.messageId,{
          cardData:{cardParamMap:{message:result.message,state:result.state}}
        });
      }
    } catch {}
  });
  const done = (async () => {
    await input.next(); // The supervisor closes stdin to request stop, including on parent death.
    shouldStop=true;
    try { client.disconnect(); } catch {}
  })();
  await Promise.race([
    client.connect(),
    done,
    sleep(14000, undefined, {ref:false}).then(()=>{throw new Error("connect timeout");})
  ]);
  if (!shouldStop && client.connected) {
    await send("connection",{cursor:config.cursor,command:"connected"});
    ready=true;
    if(config.workspaceManaged) {
      // Reclaim only an unsent intent, then use the ordinary claim and final authorization.
      void (async()=>{
        for(let n=0;n<3 && ready && !shouldStop;n++){
          try{
            const saved=await send("pending-routes",config.cursor);
            if(!Array.isArray(saved))return;
            for(const route of saved){
              if(!ready||shouldStop)return;
              if(sessionTarget(route)===route.digest && route.digest && Number.isSafeInteger(route.id))
                await caseReply(route,route.id,route.digest);
            }
            if(saved.length<64)return;
          }catch{}
          await sleep(500);
        }
      })().catch(()=>{});
    }
    if(config.workspaceManaged) void (async()=>{
      while(!shouldStop && client.connected && permitted()){
        try{
          const cursor=config.cursor;
          const item=await send("completion",{cursor});
          if(Number.isSafeInteger(item?.task) && item.task>0){
            const token=await client.getAccessToken();
            if(!token||shouldStop||!client.connected)return;
            const grant=await send("completion",{cursor,take:item.task});
            if(grant?.app===config.clientId && grant.task===item.task && grant.recipient && grant.body && !shouldStop){
              let state="unknown",reference=null;
              try{
                const resp=await fetch("https://api.dingtalk.com/v1.0/robot/oToMessages/batchSend",{
                  method:"POST",redirect:"error",signal:AbortSignal.timeout(8000),
                  headers:{"content-type":"application/json","x-acs-dingtalk-access-token":token},
                  body:JSON.stringify({robotCode:grant.app,userIds:[grant.recipient],msgKey:"sampleText",msgParam:JSON.stringify({content:grant.body})})
                });
                const data=await resp.json();
                if(data.invalidStaffIdList?.includes(grant.recipient)||data.flowControlledStaffIdList?.includes(grant.recipient)
                   || [400,401,403].includes(resp.status))state="failed";
                else if(resp.ok && typeof data.processQueryKey==="string" && data.processQueryKey.length>0){
                  reference=data.processQueryKey;state="channel_accepted";
                }
              }catch{}
              await send("completion",{cursor,outcome:[grant.task,state,reference]});
            }
          }
          // Master v1.2 Gap D: proactively notify original direct-chat user of pending/interrupted runtime assists
          const assist=await send("assist-notify",{cursor});
          if(typeof assist?.assist_id==="string" && assist.assist_id.length>0 && Number.isSafeInteger(assist?.assist_version)){
            const token=await client.getAccessToken();
            if(!token||shouldStop||!client.connected)return;
            const grant=await send("assist-notify",{cursor,take:[assist.assist_id,assist.assist_version]});
            if(grant?.app===config.clientId && grant.assist_id===assist.assist_id && grant.assist_version===assist.assist_version && grant.recipient && grant.body && !shouldStop){
              let state="unknown",reference=null;
              try{
                const resp=await fetch("https://api.dingtalk.com/v1.0/robot/oToMessages/batchSend",{
                  method:"POST",redirect:"error",signal:AbortSignal.timeout(8000),
                  headers:{"content-type":"application/json","x-acs-dingtalk-access-token":token},
                  body:JSON.stringify({robotCode:grant.app,userIds:[grant.recipient],msgKey:"sampleText",msgParam:JSON.stringify({content:grant.body})})
                });
                const data=await resp.json();
                if(data.invalidStaffIdList?.includes(grant.recipient)||data.flowControlledStaffIdList?.includes(grant.recipient)
                   || [400,401,403].includes(resp.status))state="failed";
                else if(resp.ok && typeof data.processQueryKey==="string" && data.processQueryKey.length>0){
                  reference=data.processQueryKey;state="channel_accepted";
                }
              }catch{}
              await send("assist-notify",{cursor,outcome:[grant.assist_id,grant.assist_version,state,reference]});
            }
          }
        }catch{}
        await sleep(5000,undefined,{ref:false});
      }
    })().catch(()=>{});
    while (!shouldStop && client.connected && permitted()) {
      await sleep(200);
    }
  }
} catch { process.exitCode = 12; }
finally {
  shouldStop = true;
  try { client?.disconnect(); } catch {}
  lines.close();
  process.stdin.destroy();
}

