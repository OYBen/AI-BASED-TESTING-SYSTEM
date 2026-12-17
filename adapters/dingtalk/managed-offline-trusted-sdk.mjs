import { appendFileSync } from "node:fs";
import { join } from "node:path";
import { DWClient as Peer, TOPIC_ROBOT } from "./managed-offline-sdk.mjs";

export { TOPIC_ROBOT };
const root = process.env.SPECUS_OFFLINE_DINGTALK_PEER;
const expected = "暂时无法处理这条测试请求。请在 SPECUS 工作台查看可用办理方式，或私聊机器人获取帮助。";
const originalFetch = globalThis.fetch;
globalThis.fetch = async (url, options) => {
  const parsed = new URL(url);
  if (parsed.protocol === "http:" && parsed.hostname === "127.0.0.1") {
    return originalFetch(url, options);
  }
  if (parsed.origin !== "https://oapi.dingtalk.com" || parsed.pathname !== "/robot/sendBySession" ||
      options.method !== "POST" || options.redirect !== "error" ||
      JSON.parse(options.body).text?.content !== expected) {
    throw new Error("offline trusted test forbids every other outbound destination or body");
  }
  appendFileSync(join(root,"stream-observed.ndjson"), JSON.stringify({event:"generic",fixed_body:true})+"\n");
  return new Response(JSON.stringify({errcode:0}));
};

export class DWClient extends Peer {
  async getAccessToken() { return "offline-memory-only"; }
}
