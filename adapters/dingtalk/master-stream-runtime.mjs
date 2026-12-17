import {
  masterPilotNotificationSweep, masterPilotReception, validatePilotProfile, verifyMasterPilotContract
} from './master-pilot.mjs';

export const releaseSha = 'c9ed17821b8b1615beb500765c2a8aa52faa149bf556025d8e4ce3fa76cca251';
const revision = 'MA-Integration-10-Limited-Pilot-Sender70';
const origin = 'http://127.0.0.1:8791';
const portable = value => typeof value === 'string' && /^[^\s\p{C}]{1,256}$/u.test(value);
const safeEvent = value => typeof value === 'string' && /^[a-z][a-z0-9_]{0,79}$/u.test(value);

function assertIdentity(profile) {
  if (!profile || profile.origin !== origin || profile.releaseSha256 !== releaseSha ||
      profile.revision !== revision || profile.workspaceId !== 'system-test-ws') {
    throw new Error('invalid_pinned_release');
  }
}

export async function createServeRuntime(deps) {
  const { readProfile, clock = Date.now, verifyCoordinator, fetchCoordinator, fetchChannel,
    bridgeToken, parser, client, journal = () => {}, sendOnlyUntil, continuation=false } = deps;
  const profile = { ...validatePilotProfile(await readProfile()) };
  assertIdentity(profile);
  const outboundOnly = sendOnlyUntil !== undefined;
  if (continuation && !outboundOnly) throw new Error('continuation_requires_send_only');
  const inOutboundWindow = current => !outboundOnly || (
    current.receiveEnabled === false && current.sendEnabled === true &&
    current.acceptClarification === false && Number.isSafeInteger(sendOnlyUntil) &&
    current.sendExpiresAt === sendOnlyUntil
  );
  if (!inOutboundWindow(profile)) throw new Error('invalid_outbound_window');
  if (!profile.masterGuardVerified || (!profile.receiveEnabled && !profile.sendEnabled) ||
      clock() < profile.opensAt || (profile.sendExpiresAt !== null && clock() >= profile.sendExpiresAt) || !(await verifyCoordinator())) {
    throw new Error('pilot_closed_or_release_unverified');
  }
  const backend = async (url, options) => {
    if (url.origin !== origin || !url.pathname.startsWith('/v1/workspace-dingtalk/master-') ||
        !(await verifyCoordinator())) throw new Error('coordinator_identity_changed');
    return fetchCoordinator(url, { ...options, redirect: 'error' });
  };
  if (!(await verifyMasterPilotContract({ profile, bridgeToken, fetchCoordinator: backend,continuation }))) {
    throw new Error('master_contract_unverified');
  }
  const note = value => { if (safeEvent(value)) journal(value); };
  let accepting = true;
  const receive = outboundOnly ? null : masterPilotReception({
    profile, readProfile, clock, parser, fetchCoordinator: backend, bridgeToken,
    acceptClarification: profile.acceptClarification === true,
    ack: (id, state) => client.socketCallBackResponse(id, state),
    finish: () => { accepting = false; },
    journal: note,
  });
  const sweep = masterPilotNotificationSweep({
    profile, readProfile, bridgeToken, clock, fetchCoordinator: backend,
    getAccessToken: () => client.getAccessToken(), fetchChannel,continuation,
  });
  return {
    async callback(frame) {
      if (outboundOnly) return;
      if (!accepting) {
        if (portable(frame?.headers?.messageId)) {
          client.socketCallBackResponse(frame.headers.messageId, { status: 'pilot_receive_complete' });
        }
        return;
      }
      try { await receive(frame); } catch { note('pilot_callback_unconfirmed'); }
    },
    async tick() {
      let current;
      try { current = validatePilotProfile(await readProfile()); assertIdentity(current); } catch { return false; }
      if (current.opensAt !== profile.opensAt || current.expiresAt !== profile.expiresAt ||
          current.sendExpiresAt !== profile.sendExpiresAt || current.untilRevoked !== profile.untilRevoked ||
          !inOutboundWindow(current) || !current.masterGuardVerified || (profile.sendExpiresAt !== null && clock() >= profile.sendExpiresAt) ||
          (!current.receiveEnabled && !current.sendEnabled) || !(await verifyCoordinator())) return false;
      try {
        for (const delivery of await sweep()) {
          if (safeEvent(delivery.state)) note('dispatch_' + delivery.state);
        }
      } catch { note('pilot_sweep_unconfirmed'); }
      return true;
    },
  };
}

function probeText(event) {
  if (event?.msgtype === 'text') return typeof event.text?.content === 'string' ? event.text.content : null;
  const parts = event?.content?.richText;
  if (event?.msgtype !== 'richText' || !Array.isArray(parts) || !parts.length ||
      !parts.every(part => part && typeof part.text === 'string' &&
        (part.type === undefined || part.type === 'text') &&
        Object.keys(part).every(key => key === 'text' || key === 'type'))) return null;
  return parts.map(part => part.text).join('');
}
export async function createObserveRuntime({readProfile, parser, client, saveIdentity, journal = () => {}, clock = Date.now}) {
  const frozen = { ...await readProfile() };
  assertIdentity(frozen);
  if (frozen.observeEnabled !== true || frozen.receiveEnabled !== false || frozen.sendEnabled !== false ||
      !['appId','corpId','conversationId','senderStaffId','robotCode'].every(key => portable(frozen[key])) ||
      !Number.isSafeInteger(frozen.opensAt) || !Number.isSafeInteger(frozen.expiresAt) ||
      clock() < frozen.opensAt || clock() >= frozen.expiresAt ||
      typeof frozen.probeCommand !== 'string' || !/^\/probe specus-[0-9a-f]{12}$/u.test(frozen.probeCommand)) {
    throw new Error('invalid_closed_observation_scope');
  }
  const same = current => current && Object.keys(frozen).every(key => current[key] === frozen[key]);
  let done = false;
  return {
    async callback(frame) {
      const id = frame?.headers?.messageId;
      if (!portable(id) || frame?.type !== 'CALLBACK' || frame.headers.topic !== parser.robotTopic) return;
      let matched = false;
      try {
        const event = typeof frame.data === 'string' && frame.data.length < 16384 && JSON.parse(frame.data);
        const acceptable = !done && clock() < frozen.expiresAt && same(await readProfile()) &&
          event?.chatbotCorpId === frozen.corpId && event.senderCorpId === frozen.corpId &&
          event.conversationId === frozen.conversationId && event.senderStaffId === frozen.senderStaffId &&
          String(event.conversationType) === '1' && portable(event.chatbotUserId) &&
          event.robotCode === frozen.robotCode && Number.isSafeInteger(event.createAt) &&
          event.createAt >= frozen.opensAt && event.createAt < frozen.expiresAt &&
          probeText(event)?.trim() === frozen.probeCommand;
        if (acceptable) {
          done = true;
          await saveIdentity(event.chatbotUserId);
          matched = true;
          journal('pinned_callback_identity_observed');
        }
      } catch { journal('callback_observation_unconfirmed'); }
      try { client.socketCallBackResponse(id, { status: matched ? 'observed' : 'ignored' }); } catch {}
    },
    async tick() {
      try { return !done && clock() < frozen.expiresAt && same(await readProfile()); }
      catch { return false; }
    },
  };
}
