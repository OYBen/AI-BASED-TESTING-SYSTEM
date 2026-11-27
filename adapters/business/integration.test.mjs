import assert from 'node:assert/strict';
import { once } from 'node:events';
import { createServer } from 'node:http';
import { test } from 'node:test';

import { localCoordinator, localFixtureProvider } from './backends.mjs';
import { BusinessFixtureAdapter, fixtureSource } from './integration.mjs';

const binding = {
  project_id: 'fixture-refunds', tapd_workspace_id: 'demo-workspace', document_folder_id: 'demo-docs',
  panel_id: 'demo-panel', namespace: 'local-fixtures',
};
const storyId = 'DEMO-42';
const intakeToken = 'coordinator-local-intake';
const deliveryToken = 'coordinator-local-delivery';

async function listener(t, handler) {
  const server = createServer(async (request, response) => {
    const url = new URL(request.url, 'http://127.0.0.1');
    const body = [];
    for await (const chunk of request) body.push(chunk);
    const send = (status, result) => {
      response.writeHead(status, { 'content-type': 'application/json' });
      response.end(JSON.stringify(result));
    };
    await handler({ request, response, url, send, body: body.length ? JSON.parse(Buffer.concat(body)) : null });
  });
  server.listen(0, '127.0.0.1');
  await once(server, 'listening');
  t.after(() => new Promise((resolve) => server.close(resolve)));
  return `http://127.0.0.1:${server.address().port}`;
}

async function fixtureCoordinator(t) {
  const tasks = new Map();
  const deliveries = new Map();
  const reports = new Map();
  const events = [];
  const baseUrl = await listener(t, ({ request, url, body, send }) => {
    const parts = url.pathname.split('/').slice(1);
    const needsDelivery = url.pathname === '/v1/deliveries'
      || ['claim', 'report'].includes(parts[3]);
    assert.equal(request.headers.authorization, `Bearer ${needsDelivery ? deliveryToken : intakeToken}`);

    if (url.pathname === '/v1/tasks') {
      assert.equal(request.method, 'POST');
      assert.equal(body.external_id, `tapd:story:${binding.tapd_workspace_id}:${storyId}`);
      const prior = tasks.get(body.external_id);
      if (prior) return send(200, prior);
      const task = { id: tasks.size + 1, status: 'received', ...body };
      tasks.set(body.external_id, task);
      return send(201, task);
    }
    if (parts[1] === 'outbox') {
      const event = Number(parts[2]);
      const snapshot = reports.get(event);
      if (!snapshot) return send(404, { error: 'missing report' });
      if (parts[3] === 'report') {
        const entry = deliveries.get(Number(url.searchParams.get('delivery_id')));
        if (entry?.event_id !== event || entry.state !== 'dispatching'
          || entry.generation !== Number(url.searchParams.get('generation'))) {
          return send(409, { error: 'invalid claim' });
        }
        events.push(['report-read', entry.id]);
        return send(200, snapshot);
      }
      const prior = [...deliveries.values()].find((entry) => entry.event_id === event
        && entry.channel === body.channel && entry.destination_ref === body.destination_ref);
      if (prior) return send(200, prior);
      const entry = {
        id: deliveries.size + 1, event_id: event, project_id: snapshot.project_id, task_id: snapshot.source_task_id,
        state: 'pending', generation: 0, external_reference: null, ...body,
      };
      deliveries.set(entry.id, entry);
      return send(201, entry);
    }
    if (parts[1] === 'deliveries') {
      if (!parts[2]) {
        const rows = [...deliveries.values()].filter((entry) => entry.channel === url.searchParams.get('channel')
          && entry.id > Number(url.searchParams.get('after')) && ['pending', 'failed'].includes(entry.state));
        return send(200, rows.slice(0, Number(url.searchParams.get('limit'))));
      }
      const entry = deliveries.get(Number(parts[2]));
      if (!entry) return send(404, { error: 'missing delivery' });
      if (parts[3] === 'claim') {
        if (!['pending', 'failed'].includes(entry.state) || entry.channel !== body.channel) return send(409, {});
        entry.state = 'dispatching';
        entry.generation += 1;
        entry.deadline = 160;
        events.push(['claim', entry.id]);
      } else if (parts[3] === 'report' || parts[3] === 'reconcile') {
        assert.equal(entry.generation, body.generation);
        assert.equal(entry.channel, body.channel);
        assert.equal(entry.state, parts[3] === 'report' ? 'dispatching' : 'unknown');
        entry.state = body.state;
        entry.external_reference = body.external_reference;
      }
      return send(200, entry);
    }
    send(404, { error: 'missing route' });
  });
  return { tasks, reports, deliveries, events, client: localCoordinator({ baseUrl, intakeToken, deliveryToken }) };
}

async function fixtureProvider(t) {
  const operations = new Map();
  const writes = [];
  const fixture = { hideReceipts: true, operations, writes };
  const baseUrl = await listener(t, ({ request, response, url, body, send }) => {
    const parts = url.pathname.split('/').slice(1);
    assert.equal(request.headers.authorization, undefined);
    if (parts[1] === 'tapd') {
      return send(200, { synthetic: true, workspace_id: parts[3], story_id: parts[5], title: '退款对账合成样例' });
    }
    const [,, kind, operationId] = parts;
    if (request.method === 'GET') {
      const receipt = operations.get(operationId);
      return fixture.hideReceipts || !receipt ? send(404, { error: 'not visible' }) : send(200, receipt);
    }
    assert.equal(request.headers['idempotency-key'], body.operation_id);
    assert.match(body.operation_id, /^[a-f0-9]{64}$/);
    writes.push({ kind, ...body });
    if (kind === 'panel' && writes.filter((write) => write.kind === 'panel').length === 1) {
      return send(200, { operation_id: body.operation_id, state: 'failed', committed: false });
    }
    const receipt = { operation_id: body.operation_id, state: 'delivered', external_reference: `${kind}-receipt-1` };
    operations.set(body.operation_id, receipt);
    if (kind === 'document') return response.destroy();
    return send(200, receipt);
  });
  return { fixture, client: localFixtureProvider({ baseUrl }) };
}

test('maps the synthetic TAPD report and reconciles a lost document receipt without replaying', async (t) => {
  const coordinator = await fixtureCoordinator(t);
  const provider = await fixtureProvider(t);
  const start = () => new BusinessFixtureAdapter({ binding, coordinator: coordinator.client, provider: provider.client, now: () => 100 });
  const adapter = start();
  const task = await adapter.importStory(storyId);
  assert.equal(task.role_id, 'test-worker');
  assert.equal(task.source, fixtureSource);
  assert.equal((await adapter.importStory(storyId)).id, task.id);
  assert.equal(coordinator.tasks.size, 1);

  const snapshot = {
    schema_version: 1, report_id: 73, outbox_event_id: 90, project_id: binding.project_id,
    source_task_id: task.id, source: fixtureSource, source_external_id: task.external_id,
    business_outcome: 'passed', accepted_at: 90, worker: { attempt_id: 1 }, auditor: { attempt_id: 6 },
  };
  await assert.rejects(adapter.registerReport({ ...snapshot, project_id: 'another-project' }), /binding/);
  coordinator.reports.set(snapshot.outbox_event_id, snapshot);
  const [document, panel, tapd] = await adapter.registerReport(snapshot);
  assert.deepEqual(await adapter.registerReport(snapshot), [document, panel, tapd]);
  assert.equal(coordinator.deliveries.size, 3);

  const round = await adapter.dispatchQueue('dingtalk');
  const documentOp = round.results[0].operation_id;
  assert.deepEqual(round.results.map((entry) => entry.state), ['unknown', 'waiting_document']);
  assert.deepEqual(coordinator.events, [['claim', document.id], ['report-read', document.id]]);
  assert.equal(provider.fixture.operations.size, 1);
  assert.equal(provider.fixture.writes[0].payload.folder_id, binding.document_folder_id);
  assert.deepEqual(provider.fixture.writes[0].payload.evidence, { worker_attempt_id: 1, auditor_attempt_id: 6 });

  const restarted = start();
  assert.equal((await restarted.dispatchQueue('dingtalk')).results[0].state, 'waiting_document');
  assert.equal((await restarted.dispatchQueue('tapd')).results[0].state, 'waiting_document');
  assert.deepEqual(await restarted.reconcileDelivery(document.id), { state: 'unknown', operation_id: documentOp, reconciled: false });
  assert.equal(provider.fixture.writes.length, 1);
  provider.fixture.hideReceipts = false;
  assert.deepEqual(await restarted.reconcileDelivery(document.id), { state: 'delivered', operation_id: documentOp, reconciled: true });

  const firstPanel = (await restarted.dispatchQueue('dingtalk')).results[0];
  assert.equal(firstPanel.state, 'failed');
  const nextPanel = (await start().dispatchQueue('dingtalk')).results[0];
  assert.equal(nextPanel.state, 'delivered');
  assert.equal(firstPanel.operation_id, nextPanel.operation_id);
  assert.equal((await start().dispatchQueue('tapd')).results[0].state, 'delivered');
  assert.equal(provider.fixture.writes.filter((write) => write.kind === 'document').length, 1);
  for (const write of provider.fixture.writes.filter((write) => write.kind !== 'document')) {
    assert.equal(write.payload.document_reference, 'document-receipt-1');
    assert.equal(write.payload.story_id, storyId);
  }
  const tapdWrite = provider.fixture.writes.find((write) => write.kind === 'tapd');
  assert.equal(tapdWrite.payload.workspace_id, binding.tapd_workspace_id);
  assert.equal(tapdWrite.payload.business_outcome, snapshot.business_outcome);
});

test('provider address is loopback-only and non-synthetic story responses are rejected', async () => {
  assert.throws(() => localFixtureProvider({ baseUrl: 'https://example.invalid' }), /loopback/);
  assert.throws(() => localCoordinator({ baseUrl: 'http://192.0.2.10', intakeToken, deliveryToken }), /loopback/);
  const adapter = new BusinessFixtureAdapter({
    binding, coordinator: { intake: () => assert.fail('unbound story cannot reach coordinator') },
    provider: { readStory: async () => ({ workspace_id: binding.tapd_workspace_id, story_id: storyId, title: 'unmarked' }) },
  });
  await assert.rejects(adapter.importStory(storyId), /authorized workspace/);
});

test('projects each grouped branch with independent evidence references', async (t) => {
  const coordinator = await fixtureCoordinator(t);
  const provider = await fixtureProvider(t);
  const adapter = new BusinessFixtureAdapter({ binding, coordinator: coordinator.client, provider: provider.client, now: () => 100 });
  const task = await adapter.importStory(storyId);
  const snapshot = {
    schema_version: 2, report_type: 'group_demand', report_id: task.id, plan_version: 3, outbox_event_id: 91,
    project_id: binding.project_id, source_task_id: task.id, source: fixtureSource, source_external_id: task.external_id,
    business_outcome: 'passed', accepted_at: 90,
    items: [
      { item_key: 'first', review: { worker: { attempt_id: 11 }, auditor: { attempt_id: 12 } } },
      { item_key: 'second', review: { worker: { attempt_id: 21 }, auditor: { attempt_id: 22 } } },
    ],
  };
  await assert.rejects(adapter.registerReport({ ...snapshot, items: [null] }), /binding/);
  coordinator.reports.set(snapshot.outbox_event_id, snapshot);
  await adapter.registerReport(snapshot);
  await adapter.dispatchQueue('dingtalk');
  assert.deepEqual(provider.fixture.writes[0].payload.evidence.items, [
    { item_key: 'first', worker_attempt_id: 11, auditor_attempt_id: 12 },
    { item_key: 'second', worker_attempt_id: 21, auditor_attempt_id: 22 },
  ]);
  assert.equal(provider.fixture.writes[0].payload.summary.plan_version, 3);
});
