import { appendFileSync, readFileSync } from "node:fs";
import { join } from "node:path";
export const TOPIC_ROBOT="/v1.0/im/bot/messages/get";
const root=process.env.SPECUS_OFFLINE_DINGTALK_PEER;
if (!root) throw new Error("test peer directory required");
const record = value => appendFileSync(join(root,"stream-observed.ndjson"),JSON.stringify(value)+"\n");
export class DWClient {
  #handler;
  #timer;
  #processed = 0;
  constructor(input) {
    if (!input.clientId || !input.clientSecret || input.autoReconnect !== false) throw new Error("incomplete connection");
    this.connected=false;
  }
  registerCallbackListener(topic, handler) {
    if (topic!==TOPIC_ROBOT) throw new Error("wrong topic");
    this.#handler=handler;
  }
  async connect() {
    this.connected=true;
    record({event:"connected",pid:process.pid});
    this.#timer=setInterval(()=>{
      const frames=readFileSync(join(root,"stream-input.ndjson"),"utf8").split("\n").filter(Boolean);
      while(this.#processed < frames.length) {
        const envelope=JSON.parse(frames[this.#processed++]);
        if (envelope.close === true) {this.disconnect();return;}
        void Promise.resolve(this.#handler(envelope));
      }
    },150);
  }
  disconnect() {
    if (this.connected) record({event:"disconnected",pid:process.pid});
    clearInterval(this.#timer);
    this.connected=false;
  }
  socketCallBackResponse(id,payload) {
    record({event:"ack",id,status:payload.status});
  }
}

