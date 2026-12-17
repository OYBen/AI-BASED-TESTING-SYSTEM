import { appendFileSync, readFileSync } from "node:fs";
import { join } from "node:path";
export const TOPIC_ROBOT="/v1.0/im/bot/messages/get";
const root=process.env.SPECUS_OFFLINE_DINGTALK_PEER;
if (!root) throw new Error("test peer directory required");
const record = value => appendFileSync(join(root,"stream-observed.ndjson"),JSON.stringify(value)+"\n");
export class DWClient {
  #handlers = new Map();
  #timer;
  #processed = 0;
  constructor(input) {
    if (!input.clientId || !input.clientSecret || input.autoReconnect !== false) throw new Error("incomplete connection");
    this.connected=false;
  }
  registerCallbackListener(topic, handler) {
    this.#handlers.set(topic,handler);
  }
  async connect() {
    this.connected=true;
    record({event:"connected",pid:process.pid});
    this.#timer=setInterval(()=>{
      const frames=readFileSync(join(root,"stream-input.ndjson"),"utf8").split("\n").filter(Boolean);
      while(this.#processed < frames.length) {
        const envelope=JSON.parse(frames[this.#processed++]);
        if (envelope.close === true) {this.disconnect();return;}
        void Promise.resolve(this.#handlers.get(envelope.headers.topic)?.(envelope));
      }
    },150);
  }
  disconnect() {
    if (this.connected) record({event:"disconnected",pid:process.pid});
    clearInterval(this.#timer);
    this.connected=false;
  }
  socketCallBackResponse(id,payload) {
    record({event:"ack",id,status:payload.status,card:payload.cardData?.cardParamMap});
  }
}


const online=globalThis.fetch;
globalThis.fetch=async (address,options)=>{
  const url=new URL(address);
  if (url.origin.startsWith("http://127.0.0.1:")) return online(address,options);
  const body=JSON.parse(options.body);
  if (url.origin==="https://api.dingtalk.com" && url.pathname==="/v1.0/card/instances/createAndDeliver" &&
      body.cardTemplateId==="fixture-contract-v1" && body.openSpaceId==="dtv1.card//IM_ROBOT.fixture-staff" &&
      body.callbackType==="STREAM" && body.imRobotOpenSpaceModel.supportForward===false) {
    record({event:"card",track:body.outTrackId,body:body.cardData.cardParamMap.message});
    return new Response(JSON.stringify({success:true}));
  }
  if (url.origin==="https://oapi.dingtalk.com" && url.pathname==="/robot/sendBySession" &&
      url.searchParams.get("session")?.startsWith("fixture-")) {
    record({event:"case_received",name:url.searchParams.get("session"),body:body.text.content});
    return new Response(JSON.stringify({errcode:0}));
  }
  throw new Error("fixture denies external request");
};
DWClient.prototype.getAccessToken=async()=> {
  if (readFileSync(join(root,"revoke-on-token"),"utf8")==="yes") {
    const { writeFileSync }=await import("node:fs");
    writeFileSync(join(root,"..","vault","master-case-card-templates.json"),"[]");
    writeFileSync(join(root,"revoke-on-token"),"no");
  }
  return "local-card-fixture";
};
