
import { readFileSync } from "node:fs";
import { managedFixtureReception } from "./managed-reception.mjs";

const { origin, token, cursor, nativeId, sourceTime, body, mode, dropAck } = JSON.parse(readFileSync(0, "utf8"));
const identity = { chatbotUserId: "fixture-robot-account", robotCode: "fixture-robot", corpId: "fixture-corp" };
const evidence = { response: null, ack: null };
const receive = managedFixtureReception({
  origin, token, cursor, identity,
  observed: (code, receipt) => { evidence.response = { code, receipt }; },
  ack: (id, receipt) => {
    if (dropAck) return;
    evidence.ack = { id, status: receipt.status };
  }
});
const rich = mode === "richText";
await receive({
  type: "CALLBACK", headers: { topic: "/v1.0/im/bot/messages/get", messageId: "delivery-" + nativeId },
  data: JSON.stringify({
    msgId: nativeId, createAt: sourceTime, msgtype: rich ? "richText" : "text",
    ...(rich ? { content: { richText: [{ text: body }] } } : { text: { content: body } }),
    chatbotUserId: identity.chatbotUserId, robotCode: identity.robotCode,
    chatbotCorpId: identity.corpId, senderCorpId: identity.corpId,
    conversationId: "fixture-conversation", senderStaffId: "fixture-sender-staff"
  })
});
console.log(JSON.stringify(evidence));

