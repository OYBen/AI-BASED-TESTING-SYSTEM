import { appendFileSync } from "node:fs";
import { join } from "node:path";
import { DWClient as Peer, TOPIC_ROBOT } from "./managed-offline-sdk.mjs";

export { TOPIC_ROBOT };
export class DWClient extends Peer {
  async fixtureCaseReceipt(message, key, body) {
    if (!/^[a-f0-9]{64}$/.test(key) || !/^已受理 #[0-9]+｜/.test(body)
      || !message.msgId.startsWith("case-unknown")) {
      throw new Error("offline case peer rejected a request outside its exact fixture");
    }
    appendFileSync(join(process.env.SPECUS_OFFLINE_DINGTALK_PEER,"stream-observed.ndjson"),
      JSON.stringify({event:"case_transport_accepted",key})+"\n");
    // The provider accepted the message, but the response is still outstanding when the test stops SPECUS.
    await new Promise(resolve=>setTimeout(resolve,25000));
    throw new Error("case transport response lost");
  }
}
