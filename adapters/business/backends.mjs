export class HttpError extends Error {
  constructor(status) {
    super(`Local integration HTTP status ${status}`);
    this.status = status;
  }
}

function loopback(baseUrl) {
  const url = new URL(baseUrl);
  if (url.protocol !== 'http:' || !['127.0.0.1', '[::1]'].includes(url.hostname)
    || url.username || url.password || url.pathname !== '/' || url.search || url.hash) {
    throw new Error('Fixture service requires a plain loopback HTTP origin');
  }
  return url;
}

function authorize(token) {
  if (typeof token !== 'string' || !/^[!-~]{1,512}$/.test(token)) {
    throw new Error('A fixture coordinator token is required');
  }
  return { authorization: `Bearer ${token}` };
}

async function jsonRequest(origin, path, { headers, body } = {}) {
  const contentHeaders = body === undefined ? {} : { 'content-type': 'application/json' };
  const response = await fetch(new URL(path, origin), {
    method: body === undefined ? 'GET' : 'POST',
    headers: { accept: 'application/json', ...headers, ...contentHeaders },
    body: body === undefined ? undefined : JSON.stringify(body),
    redirect: 'error',
    signal: AbortSignal.timeout(3_000),
  });
  if (!response.ok) {
    await response.body?.cancel();
    throw new HttpError(response.status);
  }
  return response.json();
}

function pathPart(value) {
  return encodeURIComponent(String(value));
}

export function localCoordinator({ baseUrl, intakeToken, deliveryToken }) {
  const origin = loopback(baseUrl);
  const intake = authorize(intakeToken);
  const delivery = authorize(deliveryToken);
  return {
    intake: (request) => jsonRequest(origin, '/v1/tasks', { headers: intake, body: request }),
    enqueue: (eventId, request) => jsonRequest(origin, `/v1/outbox/${pathPart(eventId)}/deliveries`, { headers: intake, body: request }),
    queue: (channel, after, limit) => jsonRequest(origin, `/v1/deliveries?${new URLSearchParams({ channel, after, limit })}`, { headers: delivery }),
    claim: (id, channel) => jsonRequest(origin, `/v1/deliveries/${pathPart(id)}/claim`, { headers: delivery, body: { channel } }),
    claimedReport: (claim) => jsonRequest(origin, `/v1/outbox/${pathPart(claim.event_id)}/report?${new URLSearchParams({ delivery_id: claim.id, generation: claim.generation })}`, { headers: delivery }),
    report: (id, receipt) => jsonRequest(origin, `/v1/deliveries/${pathPart(id)}/report`, { headers: delivery, body: receipt }),
    read: (id) => jsonRequest(origin, `/v1/deliveries/${pathPart(id)}`, { headers: intake }),
    reconcile: (id, receipt) => jsonRequest(origin, `/v1/deliveries/${pathPart(id)}/reconcile`, { headers: intake, body: receipt }),
  };
}

export function localFixtureProvider({ baseUrl }) {
  const origin = loopback(baseUrl);
  return {
    readStory: (workspace, storyId) => jsonRequest(origin, `/fixture/tapd/workspaces/${pathPart(workspace)}/stories/${pathPart(storyId)}`),
    write: (kind, operationId, payload) => jsonRequest(origin, `/fixture/deliveries/${pathPart(kind)}`, {
      headers: { 'idempotency-key': operationId },
      body: { operation_id: operationId, payload },
    }),
    lookup: (kind, operationId) => jsonRequest(origin, `/fixture/deliveries/${pathPart(kind)}/${pathPart(operationId)}`),
  };
}
