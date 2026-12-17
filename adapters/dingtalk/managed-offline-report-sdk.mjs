import { appendFileSync } from "node:fs";
import { join } from "node:path";
import { DWClient as Peer, TOPIC_ROBOT } from "./managed-offline-sdk.mjs";
export { TOPIC_ROBOT };

const events=join(process.env.SPECUS_OFFLINE_DINGTALK_PEER,"stream-observed.ndjson");
const fetchOriginal=globalThis.fetch;
globalThis.fetch=async (address,options)=>{
  const url=new URL(address);
  if (url.origin.startsWith("http://127.0.0.1:")) return fetchOriginal(address,options);
  if(url.href==="https://api.dingtalk.com/v1.0/robot/oToMessages/batchSend"){
    const data=JSON.parse(options.body);
    if(data.userIds.length!==1 || data.userIds[0]!=="fixture-staff")throw Error("wrong recipient");
    appendFileSync(events,JSON.stringify({event:"case_received",name:"fixture-complete",body:JSON.parse(data.msgParam).content})+"\n");
    return new Response(JSON.stringify({processQueryKey:"fixture-query"}));
  }
  const name=url.searchParams.get("session");
  if (url.origin!=="https://oapi.dingtalk.com" || url.pathname!=="/robot/sendBySession" ||
      !name?.startsWith("fixture-") || options.method!=="POST") throw new Error("fixture denies external request");
  const body=JSON.parse(options.body).text.content;
  appendFileSync(events,JSON.stringify({event:"case_received",name,body})+"\n");
  if (name==="fixture-material") throw new Error("synthetic receipt was lost after delivery");
  return new Response(JSON.stringify({errcode:0}));
};
export class DWClient extends Peer {
  async getAccessToken() {return "local-fixture";}
}
