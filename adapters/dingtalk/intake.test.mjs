import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import { test } from 'node:test';
import {
  coordinatorSubmission, parseBindings, robotTopic, sessionReceipt, streamCallback,
} from './intake.mjs';

const bindings = parseBindings(JSON.stringify([{
  corpId: 'test-corp', conversationId: 'test-conversation', projectId: 'test-project',
  senderStaffIds: ['test-staff'],
}]));

function robotFrame({ deliveryId = 'delivery-1', ...override } = {}) {
  return {
    type: 'CALLBACK',
    headers: { topic: robotTopic, messageId: deliveryId },
    data: JSON.stringify({
      chatbotCorpId: 'test-corp', senderCorpId: 'test-corp', conversationId: 'test-conversation',
      senderStaffId: 'test-staff', msgId: 'original-message-1', msgtype: 'text',
      text: { content: ' /test 核对退款状态 ' }, ...override,
    }),
  };
}

test('authorizes the conversation, persists before ack, and keeps the same task on replay', async (t) => {
  const requests = [];
  const events = [];
  const server = createServer(async (req, res) => {
    const chunks = [];
    for await (const chunk of req) chunks.push(chunk);
    const body = JSON.parse(Buffer.concat(chunks).toString('utf8'));
    requests.push({ method: req.method, path: req.url, token: req.headers.authorization, body });
    events.push('persisted');
    res.writeHead(requests.length === 1 ? 201 : 200, { 'content-type': 'application/json' });
    res.end(JSON.stringify({ id: 1, project_id: 'test-project', objective: body.objective, role_id: body.role_id }));
  });
  await new Promise((resolve, reject) => {
    server.once('error', reject);
    server.listen(0, '127.0.0.1', resolve);
  });
  t.after(() => new Promise((resolve) => server.close(resolve)));

  const callback = streamCallback({
    bindings,
    submit: coordinatorSubmission({ baseUrl: `http://127.0.0.1:${server.address().port}`, token: 'test-token' }),
    ack: (id, result) => events.push([id, result]),
    reply: async (_, id) => events.push(['reply', id]),
  });
  await callback(robotFrame());
  await callback(robotFrame({ deliveryId: 'delivery-2' }));
  await callback(robotFrame({ deliveryId: 'delivery-3', senderStaffId: 'unassigned-staff' }));
  assert.equal(requests.length, 2);
  assert.deepEqual(requests[0], requests[1]);
  assert.equal(requests[0].method, 'POST');
  assert.equal(requests[0].path, '/v1/tasks');
  assert.equal(requests[0].token, 'Bearer test-token');
  assert.deepEqual(requests[0].body, {
    project_id: 'test-project', source: 'dingtalk', external_id: requests[0].body.external_id,
    objective: '核对退款状态', role_id: 'test-leader',
  });
  assert.match(requests[0].body.external_id, /^[a-f0-9]{64}$/);
  assert.deepEqual(events, [
    'persisted', ['delivery-1', { status: 'accepted', task_id: 1, workbench_path: '/workbench?task=1' }], ['reply', 1],
    'persisted', ['delivery-2', { status: 'accepted', task_id: 1, workbench_path: '/workbench?task=1' }],
    ['delivery-3', { status: 'ignored' }],
  ]);
});

test('leaves failed persistence unacknowledged and classifies message conflicts', async () => {
  const events = [];
  const callback = streamCallback({
    bindings,
    submit: async (request) => {
      if (request.objective === 'conflict') return { conflict: true };
      throw new Error('local service disconnected');
    },
    ack: (id, result) => events.push([id, result]),
    reply: async () => assert.fail('cannot confirm missing persistence'),
    onIssue: (issue) => events.push(issue),
  });
  await callback(robotFrame());
  await callback(robotFrame({ deliveryId: 'delivery-4', text: { content: '/test conflict' } }));
  assert.deepEqual(events, ['coordinator_unavailable', ['delivery-4', { status: 'conflict' }]]);
});

test('container mode confines authenticated intake to the fixed Compose origin', async () => {
  const baseUrl = 'http://coordinator:8787';
  const token = 'test-token';
  assert.throws(() => coordinatorSubmission({ baseUrl, token }), /loopback/);

  for (const rejected of ['http://coordinator:8080', 'http://other:8787', 'http://127.0.0.1:8787']) {
    assert.throws(() => coordinatorSubmission({ baseUrl: rejected, token, containerMode: true }), /container mode/);
  }
  const request = { project_id: 'test-project', objective: 'fixture' };
  const submit = coordinatorSubmission({
    baseUrl, token, containerMode: true,
    fetchImpl: async (url, options) => {
      assert.equal(url.href, 'http://coordinator:8787/v1/tasks');
      assert.equal(options.headers.authorization, 'Bearer test-token');
      assert.equal(options.redirect, 'error');
      return Response.json({ ...request, id: 1 }, { status: 201 });
    },
  });
  assert.deepEqual(await submit(request), { taskId: 1, created: true });
});

test('chat receipt uses the original approved session endpoint and rejects other origins', async () => {
  const requests = [];
  const reply = sessionReceipt({
    now: () => 1_000,
    getAccessToken: async () => 'test-access-token',
    fetchImpl: async (url, options) => {
      requests.push({ url: url.href, options });
      return Response.json({ errcode: 0 });
    },
  });
  await assert.rejects(reply({
    sessionWebhook: 'https://example.invalid/robot/sendBySession?session=fixture',
    sessionWebhookExpiredTime: 2_000,
  }, 1));
  await reply({
    sessionWebhook: 'https://oapi.dingtalk.com/robot/sendBySession?session=fixture',
    sessionWebhookExpiredTime: 2_000,
  }, 1);
  assert.equal(requests.length, 1);
  assert.equal(requests[0].options.redirect, 'error');
  assert.deepEqual(JSON.parse(requests[0].options.body), {
    msgtype: 'text', text: { content: '测试任务已受理：1' },
  });
});
