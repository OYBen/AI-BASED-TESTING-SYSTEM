import { createHash } from "node:crypto";
import { performance } from "node:perf_hooks";
import { callbackCommand } from "./master-pilot.mjs";

const id = value => typeof value === "string" && /^[^\s\p{C}]{1,256}$/u.test(value);
const robotTopic = "/v1.0/im/bot/messages/get";

export function managedReception({ identity = {}, workspaceManaged = false, cursor, submit, ack, genericReply, caseReply, botReply, observeTiming }) {
  const { chatbotUserId, robotCode, corpId } = identity;
  const { robot, generation, epoch } = cursor;
  if ((!workspaceManaged && ![chatbotUserId, robotCode, corpId].every(id)) ||
      ![robot, generation, epoch].every(value => Number.isSafeInteger(value) && value > 0)) {
    throw new TypeError("Verified managed Stream identity and cursor are required");
  }

  return async frame => {
    const arrivedAtMs=Date.now(), arrival=performance.now();
    const deliveryId = frame?.headers?.messageId;
    const parsed = callbackCommand(frame, robotTopic);
    if (!id(deliveryId) || !parsed) return;
    const { message, text } = parsed;
    const sender = id(message.senderStaffId) ? message.senderStaffId :
      workspaceManaged && id(message.senderId) ? "open:" + message.senderId : undefined;
    const kind = {"1":"direct","2":"group"}[message.conversationType];
    const authenticatedIdentity = workspaceManaged
      ? id(message.chatbotCorpId) && id(message.chatbotUserId) && id(kind) &&
        (message.robotCode == null || id(message.robotCode))
      : message.chatbotCorpId === corpId && message.senderCorpId === corpId &&
        message.chatbotUserId === chatbotUserId && message.robotCode === robotCode;
    if (!authenticatedIdentity || ![message.conversationId, sender, message.msgId].every(id) ||
        text.trim().length === 0 || Buffer.byteLength(text, "utf8") > 8192) return;

    const timing=observeTiming&&{
      messageSha256:createHash("sha256").update(message.msgId).digest("hex"),
      sourceAtMs:Number.isSafeInteger(message.createAt)?message.createAt:null,
      arrivedAtMs, kind
    };
    const mark=(name, value)=>{ if(timing) timing[name]=value??Math.round(performance.now()-arrival); };

    const target = workspaceManaged && (genericReply || caseReply || botReply) && sessionTarget(message);
    let receipt;
    try {
      // Submit must authenticate the worker and respond only after the durable transaction.
      receipt = await submit({
        robot, generation, epoch, corp_id: workspaceManaged ? message.chatbotCorpId : corpId,
        ...(workspaceManaged && {conversation_kind: kind, chatbot_user_id: message.chatbotUserId,
          robot_code: message.robotCode ?? null,
          sender_org_id: id(message.senderCorpId) ? message.senderCorpId : null,
          sender_account_kind: id(message.senderStaffId) ? "staff_id" : null,
          sender_account_id: id(message.senderStaffId) ? message.senderStaffId : null,
          group_mentioned_bot: kind === "group" && message.isInAtList === true &&
            id(message.robotCode), reply_destination_digest: target || null,
            ...(target && kind==="direct" && caseReply ? {session_route:[new URL(message.sessionWebhook).href,message.sessionWebhookExpiredTime]}:{})}),
        conversation_id: message.conversationId, sender_staff_id: sender,
        native_message_id: message.msgId, source_time_ms: Number.isSafeInteger(message.createAt) ? message.createAt : null,
        body: text
      });
      mark("persistedMs");
    } catch {
      mark("result","submit_failed");
      if(timing) observeTiming(timing);
      return;
    }
    mark("receipt",receipt?.status||"unconfirmed");
    mark("disposition",receipt?.command?.disposition||"unclassified");
    try {
      if (receipt?.status === "captured" || receipt?.status === "replayed") {
        await ack(deliveryId, { status: receipt.status });
        mark("ackedMs");
        if (target && caseReply && Number.isSafeInteger(receipt.case_reply_receipt_id)) {
          void caseReply(message, receipt.case_reply_receipt_id, target).catch(() => {});
        }
        if (target && botReply && Number.isSafeInteger(receipt.bot_reply_id)) {
          await botReply(message, receipt.bot_reply_id, target, mark);
        }
        if (target && genericReply && receipt.status === "captured" && Number.isSafeInteger(receipt.generic_reply_id)) {
          await genericReply(message, receipt.generic_reply_id, target);
        }
      }
    } finally {
      if(timing) observeTiming(timing);
    }
  };
}


export function sessionTarget(message) {
  try {
    const url = new URL(message.sessionWebhook);
    if (url.origin !== "https://oapi.dingtalk.com" || url.pathname !== "/robot/sendBySession" ||
      url.username || url.password || url.hash || !url.searchParams.get("session") ||
      !Number.isSafeInteger(message.sessionWebhookExpiredTime) || Date.now() >= message.sessionWebhookExpiredTime) return;
    return createHash("sha256").update(url.href).digest("hex");
  } catch { return; }
}

export function managedFixtureReception({ origin, token, ...options }) {
  const url = new URL(origin);
  if (url.protocol !== "http:" || url.hostname !== "127.0.0.1" ||
      Number(url.port) < 1024 || Number(url.port) >= 8791 && Number(url.port) <= 8796 ||
      url.pathname !== "/" || url.search || url.hash || url.username || url.password || !id(token)) {
    throw new TypeError("Managed fixture transport requires an isolated local coordinator");
  }
  return managedReception({
    ...options,
    async submit(message) {
      const response = await fetch(new URL("/v1/workspace-dingtalk/managed-fixture/messages", url), {
        method: "POST", redirect: "error", signal: AbortSignal.timeout(5000),
        headers: { "Content-Type": "application/json", Authorization: "Bearer " + token },
        body: JSON.stringify(message)
      });
      if (response.status !== 200) {
        await response.body?.cancel();
        options.observed?.(response.status, null);
        return;
      }
      const receipt = await response.json();
      options.observed?.(response.status, receipt.status);
      return receipt;
    }
  });
}

