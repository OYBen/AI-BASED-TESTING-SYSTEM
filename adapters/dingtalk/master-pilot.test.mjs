import { createHash } from "node:crypto";
import test from "node:test";
import assert from "node:assert/strict";
import { pathToFileURL } from "node:url";
import { join } from "node:path";
import { tmpdir } from "node:os";
import { execFileSync } from "node:child_process";
import { mkdtemp, readFile, rmdir, unlink, writeFile } from "node:fs/promises";
import { validatePilotProfile, masterPilotReception, delayedPilotReceipt, verifyMasterPilotContract,
  masterPilotNotificationSweep } from "./master-pilot.mjs";

const parser = await import(pathToFileURL(process.env.SPECUS_PILOT_PARSER).href);
const opensAt = 1800000000000;
const profile = Object.freeze({
  workspaceId: "system-test-ws", origin: "http://127.0.0.1:8791", releaseSha256: "a".repeat(64),
  revision: "synthetic-master-pilot", appId: "fixture-app", corpId: "fixture-corp",
  conversationId: "fixture-single", senderStaffId: "fixture-staff", chatbotUserId: "fixture-bot-id",
  robotCode: "fixture-robot", approvedCommand: "/test 核对合成回单",
  opensAt, expiresAt: opensAt + 60000, sendExpiresAt: opensAt + 240000,
  receiveEnabled: true, sendEnabled: true, masterGuardVerified: true
});
const intakeKey = "b".repeat(64);
const reply = { status: "received", intake_key: intakeKey, work_state: "received" };
const frame = (changes = {}, deliveryId = "delivery-fixture") => ({
  type: "CALLBACK", headers: { topic: parser.robotTopic, messageId: deliveryId },
  data: JSON.stringify({
    chatbotCorpId: profile.corpId, senderCorpId: profile.corpId, conversationId: profile.conversationId,
    conversationType: "1", chatbotUserId: profile.chatbotUserId, senderStaffId: profile.senderStaffId,
    msgId: "message-fixture", createAt: opensAt + 100, msgtype: "text", text: { content: profile.approvedCommand },
    sessionWebhook: "https://oapi.dingtalk.com/robot/sendBySession?session=fixture",
    sessionWebhookExpiredTime: profile.expiresAt, ...changes
  })
});
const claim = Object.freeze({
  deliveryKey: "c".repeat(64), intakeKey, generation: 2, body: "协调端已登记合成办理项。",
  appId: profile.appId, corpId: profile.corpId, conversationId: profile.conversationId,
  senderStaffId: profile.senderStaffId, robotCode: profile.robotCode, workspaceId: profile.workspaceId,
  deadline: opensAt + 180000, sessionWebhookExpiredTime: profile.expiresAt
});

function notificationFixture({ state = "pending", generation = 0, channelStatus = "accepted", notificationKind,
  readProfile = () => profile, authorizeStatus = 204, rejectClaim = false, rejectReport = false } = {}) {
  const calls = [], sends = [], reports = [];
  const caller = { corp_id: profile.corpId, conversation_id: profile.conversationId,
    sender_staff_id: profile.senderStaffId };
  let tokenRequested = false;
  const sweep = masterPilotNotificationSweep({ profile, readProfile, bridgeToken: "fixture-token",
    clock: () => opensAt + 120000,
    getAccessToken: async () => { tokenRequested = true; return "fixture-fresh-token"; },
    fetchChannel: async (url, options) => {
      assert.equal(calls.at(-1), "/v1/workspace-dingtalk/master-notifications/8/authorize-send");
      sends.push({ url, body: JSON.parse(options.body) });
      if (channelStatus === "unknown") throw new Error("fixture lost channel response");
      return Response.json({ processQueryKey: "fixture-notification-reference" });
    },
    fetchCoordinator: async (url, options) => {
      const base = "/v1/workspace-dingtalk/master-notifications";
      assert.equal(url.origin, profile.origin);
      assert.equal(options.method, "POST");
      assert.equal(options.headers.authorization, "Bearer fixture-token");
      const body = JSON.parse(options.body);
      calls.push(url.pathname);
      if (url.pathname === base) {
        assert.deepEqual(body, caller);
        const items = ["channel_accepted","failed"].includes(state)
          ? [] : [{ id: 8, state, generation, kind: notificationKind }];
        return Response.json({ items });
      }
      if (url.pathname === base + "/8/claim") {
        assert.deepEqual(body, caller);
        if (rejectClaim || !["pending","retryable"].includes(state)) return new Response(null, { status: 409 });
        state = "dispatching";
        return Response.json({ id: 8, generation: ++generation, lease_until: (opensAt + 135000) / 1000,
          body: claim.body });
      }
      if (url.pathname === base + "/8/authorize-send") {
        assert.equal(tokenRequested, true);
        assert.deepEqual(body, { caller, generation, body_sha256:createHash("sha256").update(claim.body).digest("hex") });
        assert.equal(state, "dispatching");
        if (authorizeStatus === "error") throw new Error("fixture lost authorization response");
        return new Response(null, { status: authorizeStatus });
      }
      assert.equal(url.pathname, base + "/8/report");
      assert.deepEqual(body.caller, caller);
      assert.equal(body.report.generation, generation);
      reports.push(body.report);
      if (rejectReport) return new Response(null, { status: 503 });
      state = body.report.result;
      return new Response(null, { status: 204 });
    }
  });
  return { sweep, calls, sends, reports, certifyNotSent() {
    assert.equal(state,"unknown");
    state = "retryable";
  } };
}

test("durable notification claims initial generation zero and reports one original-recipient receipt", async () => {
  const run = notificationFixture({ notificationKind: "intake_clarification" });
  assert.deepEqual(await run.sweep(), [{ id: 8, generation: 1, state: "channel_accepted", reported: true }]);
  assert.deepEqual(await run.sweep(), []);
  assert.equal(run.sends.length, 1);
  assert.deepEqual(run.sends[0].body.userIds, [profile.senderStaffId]);
  assert.equal(run.sends[0].body.robotCode, profile.robotCode);
  assert.deepEqual(run.reports, [{ generation: 1, result: "channel_accepted",
    reference: "fixture-notification-reference" }]);
});

test("durable unknown suppresses resend until a separate verified-not-sent transition enables a new generation", async () => {
  const run = notificationFixture({ channelStatus: "unknown" });
  assert.equal((await run.sweep())[0].state, "unknown");
  assert.deepEqual(await run.sweep(), []);
  assert.equal(run.sends.length, 1);
  assert.deepEqual(run.reports, [{ generation: 1, result: "unknown" }]);
  run.certifyNotSent();
  assert.equal((await run.sweep())[0].generation, 2);
  assert.equal(run.sends.length, 2);
});

test("durable sweep stays closed on revocation and a lost report does not trigger a second channel call", async () => {
  const closed = notificationFixture({ readProfile: () => ({ ...profile, sendEnabled: false }) });
  assert.deepEqual(await closed.sweep(), []);
  assert.deepEqual(closed.calls, []);
  const contested = notificationFixture({ rejectClaim: true });
  assert.deepEqual(await contested.sweep(), []);
  assert.deepEqual(contested.sends, []);
  const uncertain = notificationFixture({ rejectReport: true });
  assert.equal((await uncertain.sweep())[0].reported, false);
  assert.deepEqual(await uncertain.sweep(), []);
  assert.equal(uncertain.sends.length, 1);
});

test("send requires a 204 for the exact lease with no list fallback or final report on refusal", async () => {
  const base = "/v1/workspace-dingtalk/master-notifications";
  for (const authorizeStatus of [403, 409, 404, 200, "error"]) {
    const run = notificationFixture({ authorizeStatus });
    assert.deepEqual(await run.sweep(),
      [{ id: 8, generation: 1, state: "authorization_unconfirmed", reported: false }]);
    assert.deepEqual(run.calls, [base, base + "/8/claim", base + "/8/authorize-send"]);
    assert.deepEqual(run.sends, []);
    assert.deepEqual(run.reports, []);
    assert.deepEqual(await run.sweep(), []);
    assert.equal(run.calls.at(-1), base);
  }
});

function receiver({ current = () => profile, clock = () => opensAt + 200, acceptClarification = false,
  respond = () => Response.json(reply, { status: 202 }) } = {}) {
  const calls = [], acknowledgements = [], stop = [], issues = [];
  const callback = masterPilotReception({ profile, readProfile: current, parser, bridgeToken: "fixture-token", acceptClarification,
    fetchCoordinator: async (url, options) => { calls.push({ url: url.href, ...options }); return respond(url, options); },
    ack: (deliveryId, result) => acknowledgements.push({ deliveryId, result }), journal: value => issues.push(value),
    finish: reason => stop.push(reason), clock });
  return { callback, calls, acknowledgements, stop, issues };
}

const answerPath = "/v1/workspace-dingtalk/master-intake/answer";
const answerFrame = (changes = {}, delivery = "answer-delivery") => frame({
  msgId: "answer-original-message", text: { content: "/answer 42 refund-fixture-v1" }, ...changes
}, delivery);

test("clarification keeps the pilot open after intake and uses the same original message ID on redelivery", async () => {
  let answered = false;
  const run = receiver({ acceptClarification: true,
    respond: url => {
      if (url.pathname !== answerPath) return Response.json(reply, { status: 202 });
      const status = answered ? 200 : 202;
      answered = true;
      return Response.json({ status: "answer_recorded", notification_id: 42 }, { status });
    }
  });
  await run.callback(frame());
  assert.deepEqual(run.stop, []);
  await run.callback(answerFrame());
  await run.callback(answerFrame({}, "answer-redelivery"));
  const [test, first, duplicate] = run.calls;
  assert.equal(test.url, profile.origin + "/v1/workspace-dingtalk/master-intake");
  assert.equal(first.url, profile.origin + answerPath);
  assert.equal(duplicate.url, first.url);
  assert.equal(duplicate.body, first.body);
  assert.deepEqual(JSON.parse(first.body), {
    caller: { corp_id: profile.corpId, conversation_id: profile.conversationId, sender_staff_id: profile.senderStaffId },
    message_id: "answer-original-message", notification_id: 42, answer: "refund-fixture-v1",
    capture:{body:"/answer 42 refund-fixture-v1",sent_at:Math.floor(JSON.parse(answerFrame().data).createAt/1000),reply_enabled:false}
  });
  assert.deepEqual(run.acknowledgements.slice(1).map(entry => entry.result),
    [{ status: "answer_recorded" }, { status: "already_recorded" }]);
  assert.ok(run.stop.every(reason => reason === "clarification_answer_received"));
});

test("clarification is opt-in and requires the original private chat, member and exact synthetic answer", async () => {
  const fixtures = [
    { options: { acceptClarification: false } },
    { changes: { senderStaffId: "other" } }, { changes: { senderCorpId: "other-org" } },
    { changes: { conversationId: "other-chat" } }, { changes: { chatbotUserId: "other-bot" } },
    { changes: { conversationType: "2" } }, { changes: { createAt: opensAt - 1 } },
    { changes: { msgId: "not a valid identifier" } },
    { changes: { text: { content: "/answer 9007199254740992 refund-fixture-v1" } } },
    { changes: { text: { content: "/answer 42 refund-fixture-v2" } } },
    { changes: { text: { content: "/answer 42 refund-fixture-v1\n" } } },
    { changes: { msgtype: "richText", content: { richText: [{ text: "/answer 42 refund-fixture-v1" }, { type: "picture" }] } } },
    { options: { current: () => ({ ...profile, receiveEnabled: false }) } },
    { options: { current: () => ({ ...profile, masterGuardVerified: false }) } },
    { options: { clock: () => profile.expiresAt } }
  ];
  for (const { changes, options } of fixtures) {
    const run = receiver({ acceptClarification: true, ...options });
    await run.callback(answerFrame(changes));
    assert.deepEqual(run.calls, []);
    assert.ok(["denied", "ignored"].includes(run.acknowledgements[0].result.status));
  }
  const rich = receiver({ acceptClarification: true,
    respond: () => Response.json({ status: "answer_recorded", notification_id: 42 }, { status: 202 }) });
  await rich.callback(answerFrame({ msgtype: "richText",
    content: { richText: [{ text: "/answer " }, { text: "42 refund-fixture-v1", type: "text" }] } }));
  assert.equal(rich.calls[0].url, profile.origin + answerPath);
  assert.deepEqual(rich.acknowledgements[0].result, { status: "answer_recorded" });
});

test("clarification conflicts, denials and uncertain transport never retry or fall back", async () => {
  for (const [http, result] of [[400,"denied"], [403,"denied"], [404,"denied"], [409,"conflict"],
    [500,"unconfirmed"], ["network","unconfirmed"]]) {
    const run = receiver({ acceptClarification: true, respond: () => {
      if (http === "network") throw new Error("lost answer response");
      return new Response(null, { status: http });
    } });
    await run.callback(answerFrame());
    assert.deepEqual(run.calls.map(call => call.url), [profile.origin + answerPath]);
    assert.deepEqual(run.acknowledgements[0].result, { status: result });
    assert.deepEqual(run.stop, []);
  }
  for (const response of [
    Response.json({ status: "answer_recorded", notification_id: 43 }, { status: 202 }),
    Response.json({ status: "received", notification_id: 42 }, { status: 200 }),
    new Response(null, { status: 202 })
  ]) {
    const run = receiver({ acceptClarification: true, respond: () => response });
    await run.callback(answerFrame());
    assert.deepEqual(run.calls.map(call => call.url), [profile.origin + answerPath]);
    assert.deepEqual(run.acknowledgements[0].result, { status: "unconfirmed" });
    assert.deepEqual(run.stop, []);
  }
});

function sender({ current = () => profile, respond = () => Response.json({ processQueryKey: "fixture-receipt",
  invalidStaffIdList: [], flowControlledStaffIdList: [] }), reauthorize = async () => true,
  getAccessToken = async () => "fixture-fresh-token" } = {}) {
  const calls = [];
  const deliver = delayedPilotReceipt({ profile, readProfile: current, reauthorize, getAccessToken,
    clock: () => opensAt + 120000, fetchChannel: async (url, options) => {
      calls.push({ url: url.href, ...options });
      return respond();
    } });
  return { deliver, calls };
}

test("existing richText parser submits an exact single-chat pilot command and ACKs durable receipt only", async () => {
  const run = receiver();
  await run.callback(frame({ msgtype: "richText", content: { richText: [{ text: "/test " }, { text: "核对合成回单" }] } }));
  assert.equal(run.calls.length, 1);
  const call = run.calls[0];
  assert.equal(call.url, profile.origin + "/v1/workspace-dingtalk/master-intake");
  assert.equal(call.headers["x-specus-required-intake-mode"], "master");
  const body = JSON.parse(call.body);
  assert.equal(body.capture.body, profile.approvedCommand);
  assert.equal(body.capture.reply_enabled, false);
  assert.equal(body.capture.sent_at, opensAt / 1000);
  assert.ok(!call.body.includes("sessionWebhook"));
  assert.deepEqual(run.acknowledgements, [{ deliveryId: "delivery-fixture", result: { status: "received", intake_key: intakeKey } }]);
  assert.deepEqual(run.stop, ["one_message_received"]);
});

test("profile gate, old event, other sender, group, robot and non-text rich parts never reach coordinator", async () => {
  for (const options of [
    { changes: { senderStaffId: "other" } }, { changes: { senderCorpId: "other-org" } },
    { changes: { conversationId: "other-chat" } }, { changes: { chatbotUserId: "other-bot" } },
    { changes: { conversationType: "2" } }, { changes: { createAt: opensAt - 1 } },
    { changes: { text: { content: "/test unapproved" } } },
    { changes: { text: { content: profile.approvedCommand + " " } } },
    { changes: { msgtype: "richText", content: { richText: [{ text: "/test 核对合成回单" }, { type: "picture" }] } } },
    { current: () => ({ ...profile, receiveEnabled: false }) },
    { current: () => ({ ...profile, masterGuardVerified: false }) },
    { clock: () => profile.expiresAt }
  ]) {
    const run = receiver(options);
    await run.callback(frame(options.changes));
    assert.equal(run.calls.length, 0);
    assert.ok(["denied", "ignored"].includes(run.acknowledgements[0].result.status));
  }
  assert.throws(() => validatePilotProfile({ ...profile, workspaceId: "other-space" }));
});

test("same business message reuses receipt, second message cannot submit", async () => {
  const run = receiver();
  await run.callback(frame());
  await run.callback(frame({}, "same-business-redelivery"));
  await run.callback(frame({ msgId: "second-business-message" }, "second-delivery"));
  assert.equal(run.calls.length, 1);
  assert.deepEqual(run.acknowledgements.map(item => item.result.status), ["received", "received", "denied"]);
});

test("unexpected legacy receipt aborts the pilot without a successful ACK", async () => {
  const run = receiver({ respond: () => Response.json({ id: 8 }, { status: 201 }) });
  await run.callback(frame());
  assert.equal(run.acknowledgements.length, 0);
  assert.equal(run.calls.length, 1);
  assert.deepEqual(run.stop, ["unexpected_intake_mode"]);
});

test("already recorded remains a duplicate, and a transport fault does not ACK success", async () => {
  const old = receiver({ respond: () => Response.json({ status: "already_recorded" }) });
  await old.callback(frame());
  assert.equal(old.acknowledgements[0].result.status, "already_recorded");
  assert.equal(old.stop.length, 0);
  const failure = receiver({ respond: () => { throw Error("fixture"); } });
  await failure.callback(frame());
  assert.equal(failure.acknowledgements.length, 0);
  assert.ok(failure.issues.includes("coordinator_unavailable"));
});

test("separate Master check discriminates old/closed builds with no legacy alternate route", async () => {
  for (const [status, payload, expected] of [[200, { mode: "master", contract_version: 1 }, true],
    [200, { mode: "legacy", contract_version: 1 }, false], [404, {}, false], [409, {}, false]]) {
    const fetchCoordinator = async (url, request) => {
      assert.equal(url.href, profile.origin + "/v1/workspace-dingtalk/master-intake/check");
      assert.deepEqual(JSON.parse(request.body), { corp_id: profile.corpId, conversation_id: profile.conversationId,
        sender_staff_id: profile.senderStaffId });
      return Response.json(payload, { status });
    };
    assert.equal(await verifyMasterPilotContract({ profile, bridgeToken: "fixture-token", fetchCoordinator }), expected);
  }
  for (const status of [404,409]) {
    const run = receiver({ respond: () => Response.json({}, { status }) });
    await run.callback(frame());
    assert.deepEqual(run.calls.map(call => call.url), [profile.origin + "/v1/workspace-dingtalk/master-intake"]);
    assert.ok(["denied","conflict"].includes(run.acknowledgements[0].result.status));
  }
});

test("late receipt uses fresh token and one original recipient after the session webhook expires", async () => {
  const run = sender();
  const result = await run.deliver(claim);
  assert.equal(run.calls.length, 1);
  assert.equal(run.calls[0].url, "https://api.dingtalk.com/v1.0/robot/oToMessages/batchSend");
  assert.equal(run.calls[0].headers["x-acs-dingtalk-access-token"], "fixture-fresh-token");
  assert.equal(run.calls[0].redirect, "error");
  const outgoing = JSON.parse(run.calls[0].body);
  assert.deepEqual(outgoing.userIds, [profile.senderStaffId]);
  assert.equal(outgoing.robotCode, profile.robotCode);
  assert.equal(JSON.parse(outgoing.msgParam).content, claim.body);
  assert.deepEqual(result, { state: "channel_accepted", reference: "fixture-receipt" });
});

test("revoke, audience change and mismatched lease or tuple stop before channel transport", async () => {
  for (const values of [
    { current: () => ({ ...profile, sendEnabled: false }) },
    { current: () => ({ ...profile, senderStaffId: "other" }) },
    { reauthorize: async () => false },
    { edit: { generation: 0 } }, { edit: { conversationId: "other" } },
    { edit: { deadline: profile.expiresAt } }
  ]) {
    const run = sender(values);
    assert.equal((await run.deliver({ ...claim, ...values.edit })).state, "failed");
    assert.equal(run.calls.length, 0);
  }
  let sendEnabled = true;
  const revoked = sender({ current: () => ({ ...profile, sendEnabled }),
    getAccessToken: async () => { sendEnabled = false; return "fixture-token"; } });
  assert.equal((await revoked.deliver(claim)).state, "failed");
  assert.equal(revoked.calls.length, 0);
});

test("explicit rejection differs from timeout/unknown, with no automatic resend", async () => {
  for (const [respond, state] of [
    [() => Response.json({ code: "robot.oto.notExist" }, { status: 400 }), "failed"],
    [() => Response.json({ processQueryKey: "fixture-receipt", invalidStaffIdList: [profile.senderStaffId] }), "failed"],
    [() => Response.json({}), "unknown"],
    [() => Response.json({ code: "system.error" }, { status: 500 }), "unknown"],
    [() => { throw Error("fixture timed out"); }, "unknown"]
  ]) {
    const run = sender({ respond });
    assert.equal((await run.deliver(claim)).state, state);
    assert.equal((await run.deliver(claim)).state, state);
    assert.equal(run.calls.length, 1);
  }
});

test("offline release staging and revoke leave both gates closed without replacing history", async () => {
  const temp = await mkdtemp(join(tmpdir(), "specus-dingtalk-profile-"));
  const target = join(temp, "pilot.json");
  const scope = join(temp, "scope.json");
  const release = join(temp, "release.json");
  const history = join(temp, "history.log");
  const command = join(import.meta.dirname, "pilot-profile.mjs");
  try {
    await writeFile(scope, JSON.stringify({ ...profile, clientSecret: "must-not-copy" }));
    await writeFile(release, JSON.stringify({ binarySha256: profile.releaseSha256, revision: profile.revision }));
    await writeFile(history, "history-marker");
    const run = args => JSON.parse(execFileSync(process.execPath, [command, ...args], { encoding: "utf8" }));
    assert.equal(run(["stage", target, scope, release]).outcome, "staged_closed");
    const staged = JSON.parse(await readFile(target, "utf8"));
    assert.ok(!Object.hasOwn(staged, "clientSecret") && !staged.receiveEnabled && !staged.sendEnabled && !staged.masterGuardVerified);
    await writeFile(target, JSON.stringify({ ...staged, receiveEnabled: true, sendEnabled: true, masterGuardVerified: true }));
    assert.equal(run(["revoke", target]).outcome, "revoked");
    const revoked = JSON.parse(await readFile(target, "utf8"));
    assert.ok(!revoked.receiveEnabled && !revoked.sendEnabled && !revoked.masterGuardVerified);
    assert.equal(await readFile(history, "utf8"), "history-marker");
  } finally {
    for (const file of [target, scope, release, history]) await unlink(file).catch(error => {
      if (error.code !== "ENOENT") throw error;
    });
    await rmdir(temp);
  }
});
