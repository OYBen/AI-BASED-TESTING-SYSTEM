import { appendFileSync, existsSync } from "node:fs";
import { join } from "node:path";
import { setTimeout as sleep } from "node:timers/promises";
import { DatabaseSync } from "node:sqlite";
import { DWClient as Peer, TOPIC_ROBOT } from "./managed-offline-sdk.mjs";
export { TOPIC_ROBOT };

const root = process.env.SPECUS_OFFLINE_DINGTALK_PEER;
const events = join(root, "stream-observed.ndjson");
const incoming = new Map();
const originalFetch = globalThis.fetch;
globalThis.fetch = async (raw, options) => {
  const url = new URL(raw);
  if (url.protocol === "http:" && url.hostname === "127.0.0.1") {
    const data = JSON.parse(options.body);
    if (url.pathname.endsWith("/messages")) {
      incoming.set(data.native_message_id, data);
    }
    if (url.pathname.endsWith("/bot-reply") && !data.result && existsSync(join(root,"block-send"))) {
      appendFileSync(events, JSON.stringify({event:"before_authorize"}) + "\n");
      for (let i=0; existsSync(join(root,"block-send")) && i<200; i++) await sleep(20);
    }
    return originalFetch(raw, options);
  }
  if (url.origin !== "https://oapi.dingtalk.com" || url.pathname !== "/robot/sendBySession" ||
      options.method !== "POST" || options.redirect !== "error" ||
      !url.searchParams.get("session")?.startsWith("fixture-")) {
    throw new Error("external transport is disabled");
  }
  const native = url.searchParams.get("session").slice(8);
  const body = JSON.parse(options.body).text.content;
  appendFileSync(events, JSON.stringify({event:"transport_received",native,body}) + "\n");
  if (native === "unknown") throw new Error("reply lost after synthetic receipt");
  return new Response(JSON.stringify({errcode:0}));
};

export class DWClient extends Peer {
  async getAccessToken() { return "offline-memory-only"; }
  socketCallBackResponse(id,payload) {
    const native = id.replace(/^ack-/, "").split("--")[0];
    if (incoming.has(native)) {
      const db = new DatabaseSync(join(root, "..", "test.sqlite"), {readOnly:true});
      try {
        const row = db.prepare(
          "SELECT b.version,b.command_id,b.disposition,b.delivery FROM master_bot_command_receipts b " +
          "JOIN dingtalk_integration_receipts r ON r.id=b.receipt_id WHERE r.source_message_id=?"
        ).get(native);
        appendFileSync(events, JSON.stringify({event:"durable_before_ack",id,native,row:row??null}) + "\n");
      } finally { db.close(); }
    }
    super.socketCallBackResponse(id,payload);
  }
}

