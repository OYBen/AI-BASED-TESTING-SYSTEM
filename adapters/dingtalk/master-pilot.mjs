import { createHash } from "node:crypto";
const masterEndpoint = "/v1/workspace-dingtalk/master-intake";
const notificationsEndpoint = "/v1/workspace-dingtalk/master-notifications";
const oneToOneEndpoint = "https://api.dingtalk.com/v1.0/robot/oToMessages/batchSend";
const identifier = value => typeof value === "string" && /^[^\s\p{C}]{1,256}$/u.test(value);
const credential = value => typeof value === "string" && /^[!-~]{1,4096}$/.test(value);
const digest = value => typeof value === "string" && /^[0-9a-f]{64}$/.test(value);
const positiveInteger = value => Number.isSafeInteger(value) && value > 0;
const fields = ["appId", "corpId", "conversationId", "senderStaffId", "chatbotUserId", "robotCode"];

export function callbackCommand(frame, topic) {
  if (frame?.type !== "CALLBACK" || frame.headers?.topic !== topic ||
      typeof frame.data !== "string" || frame.data.length > 32768) return null;
  let message;
  try { message = JSON.parse(frame.data); } catch { return null; }
  if (message?.msgtype === "text" && typeof message.text?.content === "string") {
    return { message, text: message.text.content };
  }
  const parts = message?.content?.richText;
  if (message?.msgtype !== "richText" || !Array.isArray(parts) || !parts.length || !parts.every(part =>
    part && typeof part === "object" && typeof part.text === "string" &&
    (part.type === undefined || part.type === "text") && Object.keys(part).every(key => key === "text" || key === "type"))) {
    return null;
  }
  return { message, text: parts.map(part => part.text).join("") };
}

// Only an explicitly persistent grant may omit both cutoffs. Never infer
// persistence from missing fields on a legacy or partially written profile.
function validDuration(profile) {
  if (profile.untilRevoked === true) {
    return profile.expiresAt === null && profile.sendExpiresAt === null;
  }
  return (profile.untilRevoked === undefined || profile.untilRevoked === false) &&
    Number.isSafeInteger(profile.expiresAt) && profile.expiresAt > profile.opensAt &&
    Number.isSafeInteger(profile.sendExpiresAt) && profile.sendExpiresAt >= profile.expiresAt;
}

export function validatePilotProfile(profile) {
  if (!profile || profile.workspaceId !== "system-test-ws" || profile.origin !== "http://127.0.0.1:8791" ||
      !digest(profile.releaseSha256) || !identifier(profile.revision) || !fields.every(key => identifier(profile[key])) ||
      !Number.isSafeInteger(profile.opensAt) || !validDuration(profile) ||
      typeof profile.approvedCommand !== "string" || !/^\/test \S/u.test(profile.approvedCommand) ||
      Buffer.byteLength(profile.approvedCommand, "utf8") > 2048 ||
      ["receiveEnabled", "sendEnabled", "masterGuardVerified"].some(key => typeof profile[key] !== "boolean")) {
    throw new TypeError("Invalid single-chat Master pilot profile");
  }
  return profile;
}

function stillInScope(frozen, current) {
  return current && ["workspaceId", "origin", "releaseSha256", "revision", "approvedCommand",
    "opensAt", "expiresAt", "sendExpiresAt", "untilRevoked", ...fields].every(key => current[key] === frozen[key]);
}

function canReceive(frozen, current, now) {
  return stillInScope(frozen, current) && current.receiveEnabled && current.masterGuardVerified &&
    now >= current.opensAt && (current.expiresAt === null || now < current.expiresAt);
}

export async function verifyMasterPilotContract({ profile, bridgeToken, fetchCoordinator, continuation=false }) {
  const frozen = validatePilotProfile(profile);
  if (!credential(bridgeToken)) throw new TypeError("Missing isolated bridge credential");
  const caller = { corp_id: frozen.corpId, conversation_id: frozen.conversationId, sender_staff_id: frozen.senderStaffId };
  const endpoint=continuation?"/v1/workspace-dingtalk/master-case-delivery":masterEndpoint + "/check";
  const request=continuation?{caller,action:{operation:"list"}}:caller;
  const response = await fetchCoordinator(new URL(endpoint, frozen.origin), {
    method: "POST", redirect: "error", signal: AbortSignal.timeout(2500),
    headers: { authorization: "Bearer " + bridgeToken, "content-type": "application/json" }, body: JSON.stringify(request)
  });
  if (response.status !== 200) { await response.body?.cancel(); return false; }
  const proof = await response.json();
  return continuation ? Array.isArray(proof?.items) && typeof proof.state==="string" : proof?.mode === "master" && proof.contract_version === 1;
}

export function masterPilotReception({ profile, readProfile, parser, fetchCoordinator, bridgeToken, ack,
  clock = Date.now, journal = () => {}, finish = () => {}, acceptClarification = false }) {
  const frozen = { ...validatePilotProfile(profile) };
  if (!credential(bridgeToken)) throw new TypeError("Missing isolated bridge credential");
  const clarificationEnabled = acceptClarification === true;
  const caller = { corp_id: frozen.corpId, conversation_id: frozen.conversationId, sender_staff_id: frozen.senderStaffId };
  const routes = parser.parseBindings(JSON.stringify([{ corpId: frozen.corpId, conversationId: frozen.conversationId,
    projectId: "master-pilot", senderStaffIds: [frozen.senderStaffId] }]));
  let chosenMessage;
  let settled;
  let busy = false;
  async function receiveClarification(deliveryId, { message, text }) {
    if (!identifier(deliveryId)) { journal("missing_delivery_id"); return; }
    const match = /^\/answer[ \t]+([1-9]\d*)[ \t]+(refund-fixture-v1)$/u.exec(text);
    const id = Number(match?.[1]);
    const denied = () => ack(deliveryId, { status: "denied" });
    if (match?.[0] !== text || !positiveInteger(id) ||
        message.chatbotCorpId !== frozen.corpId || message.senderCorpId !== frozen.corpId ||
        message.conversationId !== frozen.conversationId || message.senderStaffId !== frozen.senderStaffId ||
        message.chatbotUserId !== frozen.chatbotUserId || String(message.conversationType) !== "1" ||
        !identifier(message.msgId) || !Number.isSafeInteger(message.createAt) ||
        message.createAt < frozen.opensAt || (frozen.expiresAt !== null && message.createAt >= frozen.expiresAt) ||
        !canReceive(frozen, await readProfile(), clock())) return denied();
    let status, receipt;
    try {
      const response = await fetchCoordinator(new URL(masterEndpoint + "/answer", frozen.origin), {
        method: "POST", redirect: "error", signal: AbortSignal.timeout(2500),
        headers: { authorization: "Bearer " + bridgeToken, "content-type": "application/json",
          "x-specus-required-intake-mode": "master" },
        body: JSON.stringify({ caller, message_id: message.msgId, notification_id: id, answer: match[2],
          capture: {body:text,sent_at:Math.floor(message.createAt/1000),reply_enabled:false} })
      });
      status = response.status;
      if (status === 202 || status === 200) receipt = await response.json();
      else await response.body?.cancel();
    } catch {}
    if ((status === 202 || status === 200) && receipt?.status === "answer_recorded" && receipt.notification_id === id) {
      ack(deliveryId, { status: status === 202 ? "answer_recorded" : "already_recorded" });
      journal("master_answer_recorded");
      finish("clarification_answer_received");
      return;
    }
    if (status === 409) { ack(deliveryId, { status: "conflict" }); return; }
    if ([400,403,404].includes(status)) return denied();
    journal("master_answer_unconfirmed");
    ack(deliveryId, { status: "unconfirmed" });
  }
  return async frame => {
    if (clarificationEnabled) {
      const command = callbackCommand(frame, parser.robotTopic);
      if (/^\/answer(?:\s|$)/u.test(command?.text ?? "")) {
        return receiveClarification(frame.headers.messageId, command);
      }
    }
    // Reuse the real callback parser, its text/richText filters and Stream ACK ID handling.
    let accepted;
    return parser.streamCallback({
      bindings: routes,
      submit: async (request, message) => {
        const now = clock();
        const original = message.msgtype === "text" ? message.text.content : message.content.richText.map(part => part.text).join("");
        if (!canReceive(frozen, await readProfile(), now) ||
            String(message.conversationType) !== "1" || message.chatbotUserId !== frozen.chatbotUserId ||
            !Number.isSafeInteger(message.createAt) || message.createAt < frozen.opensAt || (frozen.expiresAt !== null && message.createAt >= frozen.expiresAt) ||
            original !== frozen.approvedCommand || busy ||
            (chosenMessage && message.msgId !== chosenMessage)) return { denied: true };
        if (settled) {
          accepted = settled;
          return { alreadyRecorded: true };
        }
        chosenMessage = message.msgId;
        busy = true;
        try {
          const current = await readProfile();
          if (!canReceive(frozen, current, clock())) return { denied: true };
          const response = await fetchCoordinator(new URL(masterEndpoint, frozen.origin), {
            method: "POST", redirect: "error", signal: AbortSignal.timeout(2500),
            headers: { authorization: "Bearer " + bridgeToken, "content-type": "application/json",
              "x-specus-required-intake-mode": "master" },
            body: JSON.stringify({ caller, message_id: chosenMessage, objective: request.objective,
              capture: { body: original, sent_at: Math.floor(message.createAt / 1000), reply_enabled: false } })
          });
          if (response.status === 404) {
            await response.body?.cancel();
            journal("master_intake_unavailable");
            finish("master_intake_unavailable");
            return { denied: true };
          }
          if (response.status === 409 || response.status === 403) {
            await response.body?.cancel();
            return response.status === 409 ? { conflict: true } : { denied: true };
          }
          if (response.status === 201) {
            await response.body?.cancel();
            journal("unexpected_intake_mode");
            finish("unexpected_intake_mode");
            throw new Error("Unconfirmed Master intake");
          }
          if (![200,202].includes(response.status)) throw new Error("Unconfirmed Master intake");
          const receipt = await response.json();
          if (response.status === 200 && receipt?.status === "already_recorded") return { alreadyRecorded: true };
          if (receipt?.status !== "received" || !digest(receipt.intake_key)) {
            journal("unexpected_intake_mode");
            finish("unexpected_intake_mode");
            throw new Error("Master intake guard or receipt mismatch");
          }
          accepted = settled = { status: "received", intake_key: receipt.intake_key };
          return { alreadyRecorded: true };
        } finally { busy = false; }
      },
      ack(id, response) {
        ack(id, accepted ?? response);
        if (accepted) {
          journal("master_received");
          if (!clarificationEnabled) finish("one_message_received");
        }
      },
      onIssue: issue => journal(issue)
    })(frame);
  };
}

function canSend(frozen, latest, now) {
  return stillInScope(frozen, latest) && latest.sendEnabled && latest.masterGuardVerified &&
    now >= latest.opensAt && (latest.sendExpiresAt === null || now < latest.sendExpiresAt);
}

const confirmedChannelRejection = new Set(["chatbotId.notAllow.sendOTO", "robot.oto.notExist",
  "staffId.notExisted", "send.forbidden", "invalidParameter.token.invalid", "token.notExisted"]);

export function delayedPilotReceipt({ profile, readProfile, reauthorize, getAccessToken,
  fetchChannel, clock = Date.now }) {
  const frozen = { ...validatePilotProfile(profile) };
  const attempts = new Map();
  function matches(claim) {
    return (positiveInteger(claim?.notificationId) || (digest(claim?.deliveryKey) && digest(claim.intakeKey))) &&
      positiveInteger(claim.generation) &&
      ["appId", "corpId", "conversationId", "senderStaffId", "robotCode"].every(key => claim[key] === frozen[key]) &&
      claim.workspaceId === frozen.workspaceId && typeof claim.body === "string" && claim.body.trim().length > 0 &&
      Buffer.byteLength(claim.body, "utf8") <= 2048 && Number.isSafeInteger(claim.deadline) && clock() < claim.deadline;
  }
  const refused = { state: "failed", reason: "current_delivery_authority_required" };
  async function transmit(claim) {
    if (!matches(claim) || !canSend(frozen, await readProfile(), clock())) return refused;
    let token;
    try { token = await getAccessToken(frozen.appId); } catch {}
    if (!credential(token)) return { state: "failed", reason: "channel_token_unavailable" };
    if (await reauthorize(claim) !== true || !canSend(frozen, await readProfile(), clock()) || !matches(claim)) return refused;
    let response;
    try {
      response = await fetchChannel(new URL(oneToOneEndpoint), { method: "POST", redirect: "error",
        headers: { "x-acs-dingtalk-access-token": token, "content-type": "application/json" },
        body: JSON.stringify({ robotCode: frozen.robotCode, userIds: [frozen.senderStaffId],
          msgKey: "sampleText", msgParam: JSON.stringify({ content: claim.body }) }),
        signal: AbortSignal.timeout(Math.min(4000, Math.max(1, claim.deadline - clock())))
      });
      const result = await response.json();
      if (response.ok && (result.invalidStaffIdList?.includes(frozen.senderStaffId) ||
          result.flowControlledStaffIdList?.includes(frozen.senderStaffId))) {
        return { state: "failed", reason: "recipient_not_accepted" };
      }
      if (!response.ok && confirmedChannelRejection.has(result.code)) {
        return { state: "failed", reason: "channel_explicitly_rejected" };
      }
      if (response.ok && identifier(result.processQueryKey) &&
          (result.invalidStaffIdList === undefined || Array.isArray(result.invalidStaffIdList)) &&
          (result.flowControlledStaffIdList === undefined || Array.isArray(result.flowControlledStaffIdList))) {
        return { state: "channel_accepted", reference: result.processQueryKey };
      }
    } catch {}
    return { state: "unknown", reason: "channel_outcome_unconfirmed" };
  }
  return async claim => {
    if (!matches(claim)) return refused;
    const key = (claim.notificationId ?? claim.deliveryKey) + ":" + claim.generation;
    if (!attempts.has(key)) attempts.set(key, transmit({ ...claim }));
    return attempts.get(key);
  };
}

export function masterPilotNotificationSweep({ profile, readProfile, bridgeToken, fetchCoordinator,
  getAccessToken, fetchChannel, clock = Date.now, continuation=false }) {
  const frozen = { ...validatePilotProfile(profile) };
  if (!credential(bridgeToken)) throw new TypeError("Missing isolated bridge credential");
  const caller = { corp_id: frozen.corpId, conversation_id: frozen.conversationId,
    sender_staff_id: frozen.senderStaffId };
  const enabled = async () => canSend(frozen, await readProfile(), clock());
  const post = (path, body) => {
    let target=notificationsEndpoint+path;
    let payload=body;
    if (continuation) {
      const route=/^\/(\d+)\/(claim|authorize-send|report)$/u.exec(path);
      if (path && !route) throw new Error("invalid case delivery route");
      const notification_id=route?Number(route[1]):undefined;
      let action={operation:"list"};
      if (route?.[2]==="claim") action={operation:"claim",notification_id};
      if (route?.[2]==="authorize-send") action={operation:"authorize",notification_id,generation:body.generation,body_sha256:body.body_sha256};
      if (route?.[2]==="report") action={operation:"report",notification_id,...body.report};
      target="/v1/workspace-dingtalk/master-case-delivery";
      payload={caller,action};
    }
    return fetchCoordinator(new URL(target, frozen.origin), {
      method: "POST", redirect: "error", signal: AbortSignal.timeout(2500),
      headers: { authorization: "Bearer " + bridgeToken, "content-type": "application/json" },
      body: JSON.stringify(payload)
    });
  };
  async function list() {
    const response = await post("", caller);
    if (response.status !== 200) {
      await response.body?.cancel();
      if ([403,404,409].includes(response.status)) return [];
      throw new Error("Master notification list unavailable");
    }
    const page = await response.json();
    if (!Array.isArray(page?.items)) throw new Error("Invalid Master notification list");
    return page.items;
  }
  const deliver = delayedPilotReceipt({ profile: frozen, readProfile, getAccessToken, fetchChannel, clock,
    async reauthorize(claim) {
      if (!await enabled()) return false;
      try {
        const response = await post("/" + claim.notificationId + "/authorize-send", {
          caller, generation: claim.generation, body_sha256:createHash("sha256").update(claim.body).digest("hex")
        });
        await response.body?.cancel();
        return response.status === 204;
      } catch { return false; }
    }
  });
  return async () => {
    if (!await enabled()) return [];
    const outcomes = [];
    for (const item of await list()) {
      if (!(positiveInteger(item?.id) && Number.isSafeInteger(item.generation) && item.generation >= 0 &&
            ["pending","retryable"].includes(item.state))) continue;
      if (!await enabled()) break;
      const path = "/" + item.id;
      const response = await post(path + "/claim", caller);
      if (response.status !== 200) {
        await response.body?.cancel();
        if ([403,404,409].includes(response.status)) continue;
        throw new Error("Master notification claim unconfirmed");
      }
      const lease = await response.json();
      const deadline = Math.min(lease?.lease_until * 1000, frozen.sendExpiresAt ?? Infinity);
      if (lease?.id !== item.id || !positiveInteger(lease.generation) || lease.generation <= item.generation ||
          !positiveInteger(lease.lease_until) || !positiveInteger(deadline) || deadline <= clock()) {
        outcomes.push({ id: item.id, state: "lease_unusable", reported: false });
        continue;
      }
      const outcome = await deliver({ ...frozen, notificationId: item.id, generation: lease.generation,
        deadline, body: lease.body });
      if (outcome.reason === "current_delivery_authority_required") {
        outcomes.push({ id: item.id, generation: lease.generation, state: "authorization_unconfirmed", reported: false });
        continue;
      }
      const report = { generation: lease.generation, result: outcome.state };
      if (outcome.reference) report.reference = outcome.reference;
      let reported = false;
      // A report failure leaves the durable lease for server reconciliation.
      try {
        const receipt = await post(path + "/report", { caller, report });
        reported = receipt.status === 204;
        await receipt.body?.cancel();
      } catch {}
      outcomes.push({ id: item.id, generation: lease.generation, state: outcome.state, reported });
    }
    return outcomes;
  };
}
