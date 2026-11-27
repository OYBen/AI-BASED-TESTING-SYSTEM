import { coordinatorOrigin } from './intake.mjs';

const channel = 'dingtalk';

export function dingTalkDelivery({ baseUrl, token, containerMode = false, resolveDestination, send, fetchImpl = fetch }) {
  const origin = coordinatorOrigin(baseUrl, containerMode);
  if (!token || !/^[!-~]+$/.test(token)) {
    throw new Error('COORDINATOR_DELIVERY_TOKEN must be configured');
  }

  async function request(path, body) {
    return fetchImpl(new URL(path, origin), {
      method: body === undefined ? 'GET' : 'POST',
      headers: { authorization: `Bearer ${token}`, 'content-type': 'application/json' },
      body: body === undefined ? undefined : JSON.stringify(body),
      redirect: 'error',
      signal: AbortSignal.timeout(3_000),
    });
  }

  return async function deliverPage() {
    const page = await request('/v1/deliveries?channel=dingtalk');
    if (!page.ok) throw new Error('Coordinator did not return the delivery queue');
    const queued = await page.json();
    const results = [];
    for (const entry of queued) {
      if (!Number.isSafeInteger(entry.id) || entry.id < 1 || entry.channel !== channel) {
        throw new Error('Coordinator returned an invalid delivery entry');
      }
      const path = `/v1/deliveries/${entry.id}`;
      const response = await request(path + '/claim', { channel });
      if (response.status === 409) {
        await response.body?.cancel();
        continue;
      }
      if (!response.ok) throw new Error('Coordinator rejected delivery claim');
      const claim = await response.json();
      if (claim.id !== entry.id || claim.channel !== channel || claim.state !== 'dispatching'
        || !Number.isSafeInteger(claim.generation) || claim.generation < 1) {
        throw new Error('Coordinator returned an invalid delivery claim');
      }
      const disposition = await sendToBoundDestination(claim, resolveDestination, send);
      const saved = await request(path + '/report', {
        channel, generation: claim.generation, ...disposition,
      });
      if (!saved.ok) {
        // The operation may have gone through; the lease expires to unknown.
        throw new Error('Could not persist delivery receipt');
      }
      results.push(await saved.json());
    }
    return results;
  };
}

async function sendToBoundDestination(claim, resolveDestination, send) {
  try {
    const destination = resolveDestination(claim.project_id, claim.destination_ref);
    if (!destination) return { state: 'failed', detail: 'no authorized destination binding' };
    const remainingMs = claim.deadline * 1000 - Date.now();
    if (!Number.isSafeInteger(remainingMs) || remainingMs < 1) {
      return { state: 'failed', detail: 'dispatch lease elapsed before transport opened' };
    }
    const result = await send(destination, {
      operationId: `dingtalk-delivery-${claim.id}`,
      eventId: claim.event_id,
      taskId: claim.task_id,
      signal: AbortSignal.timeout(Math.min(remainingMs, 10_000)),
    });
    if (typeof result?.reference === 'string' && result.reference.trim() && result.reference.length <= 512) {
      return { state: 'delivered', external_reference: result.reference, detail: 'transport returned a receipt' };
    }
    if (result?.definitelyRejected === true) {
      return { state: 'failed', detail: 'transport confirmed the message was rejected' };
    }
  } catch {
    // Without a reliable receipt or a definitive rejection, retry could duplicate a message.
  }
  return { state: 'unknown', detail: 'transport outcome could not be confirmed' };
}
