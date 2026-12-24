import assert from "node:assert/strict";
import { managedReception } from "./managed-reception.mjs";
const identity = { chatbotUserId: "bot-account", robotCode: "robot", corpId: "company" };
const native = { chatbotCorpId: "company", senderCorpId: "company", chatbotUserId: "bot-account",
  robotCode: "robot", conversationId: "conversation", senderStaffId: "sender", msgId: "native",
  createAt: 12345, msgtype: "text", text: { content: "ordinary text" } };
const frame = (patch = {}) => ({ type: "CALLBACK",
  headers: { topic: "/v1.0/im/bot/messages/get", messageId: "frame-only" },
  data: JSON.stringify({ ...native, ...patch }) });
const acknowledgments = [];
const accepted = [];
const receive = (submit) => managedReception({ identity, cursor: { robot: 1, generation: 2, epoch: 3 }, submit,
  ack: (deliveryId, payload) => acknowledgments.push({ deliveryId, ...payload }) });
let resolve;
const pending = receive(payload => {
  accepted.push(payload);
  return new Promise(r => { resolve = r; });
})(frame());
assert.equal(acknowledgments.length, 0);
assert.equal(accepted[0].native_message_id, "native");
assert.equal(accepted[0].body, "ordinary text");
assert.equal(accepted[0].generation, 2);
resolve({ status: "captured" });
await pending;
assert.deepEqual(acknowledgments, [{ deliveryId: "frame-only", status: "captured" }]);
await receive(async payload => {
  assert.equal(payload.body, "/test synthetic");
  return { status: "replayed" };
})(frame({ msgtype: "richText", text: null, content: { richText: [{ text: "/test " }, { text: "synthetic" }] } }));
assert.equal(acknowledgments[1].status, "replayed");
await receive(async () => { throw Error("commit result lost"); })(frame());
await receive(async () => ({ status: "conflict" }))(frame());
await receive(async () => ({ status: "unattributed" }))(frame());
await receive(async () => { assert.fail("wrong robot reached submit"); })(frame({ robotCode: "other" }));
assert.equal(acknowledgments.length, 2);
console.log("Managed receive: text and richText, durable result before ACK, replay, no positive ACK on failure or scope mismatch");


// Run the actual managed host with a synthetic SDK and no network. Advance time
// while waiting for the case; never assume that a valid webhook was renewed.
import test from "node:test";
import { spawn } from "node:child_process";
import { once } from "node:events";
import { mkdtemp, writeFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

test("managed ACK survives 175 s but is refused on provider expiry or revocation", async () => {
  const dir=await mkdtemp(join(tmpdir(),"managed-clock-"));
  const sdk=join(dir,"sdk.mjs");
  try {
    await writeFile(sdk, `
      export const TOPIC_ROBOT="/v1.0/im/bot/messages/get";
      let now=1800000000000, polls=0;
      Date.now=()=>now;
      const emit=text=>process.stdout.write(text+"\\n");
      globalThis.fetch=async (url,options)=>{
        const body=JSON.parse(options.body);
        if(url.hostname==="oapi.dingtalk.com"){ emit("sent"); return Response.json({errcode:0}); }
        if(url.pathname.endsWith("/connection"))return Response.json({});
        if(url.pathname.endsWith("/messages"))return Response.json({status:"captured",case_reply_receipt_id:1});
        if(!url.pathname.endsWith("/case-reply")) throw Error("unrecognized transport");
        if(body.result){emit(body.result[1]);return Response.json({state:body.result[1]});}
        if(body.authorize){emit("checked");return Response.json({state:process.env.SCENARIO==="revoked"?"denied":"authorized"});}
        if(!polls++){now+=180000;return Response.json({state:"idle"});}
        if(polls>3)return Response.json({state:"settled"});
        return Response.json({key:polls===2?"ack":"numbered",body:"ok"});
      };
      export class DWClient {
        registerCallbackListener(_,fn){this.fn=fn}
        async connect(){
          this.connected=true;
          const msg={...${JSON.stringify(native)},createAt:now,conversationType:"1",
            sessionWebhook:"https://oapi.dingtalk.com/robot/sendBySession?session=fixture",
            sessionWebhookExpiredTime:now+240000};
          setImmediate(()=>this.fn({type:"CALLBACK",headers:{topic:TOPIC_ROBOT,messageId:"one"},data:JSON.stringify(msg)}));
        }
        socketCallBackResponse(){emit("ack")}
        async getAccessToken(){if(process.env.SCENARIO==="expired")now+=60000;return "fixture"}
        disconnect(){this.connected=false}
      }`);
    for(const mode of ["valid","expired","revoked"]){
      const child=spawn(process.execPath,[fileURLToPath(new URL("./managed-stream-host.mjs",import.meta.url))],
        {env:{...process.env,SCENARIO:mode},windowsHide:true,timeout:5000});
      const exited=once(child,"exit");
      let log="";
      child.stdout.on("data",buf=>{
        log+=buf;
        if((log.match(/channel_accepted/g)||[]).length===2 || /failed/.test(log))child.stdin.end();
      });
      child.stdin.write(JSON.stringify({origin:"http://127.0.0.1:12345",sdk,token:"fixture",
        workspaceManaged:true,cursor:{robot:1,generation:1,epoch:1}})+"\n");
      assert.equal((await exited)[0],0,mode+log);
      assert.deepEqual(log.trim().split("\n"),mode==="valid"?["ack","checked","sent","channel_accepted","checked","sent","channel_accepted"]:["ack","checked","failed"]);
    }
  } finally { await rm(sdk,{force:true}); await rm(dir,{recursive:true,force:true}); }
});
