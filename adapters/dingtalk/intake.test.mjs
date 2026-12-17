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

test('workspace mode delivers verified envelope identity and honors current coordinator denial', async () => {
  const requests = [];
  const events = [];
  const submit = coordinatorSubmission({
    baseUrl: 'http://127.0.0.1:8787',
    token: 'bridge-token',
    workspaceMode: true,
    fetchImpl: async (url, init) => {
      requests.push({ url: url.pathname, authorization: init.headers.authorization, body: JSON.parse(init.body) });
      if (requests.length === 2) return new Response(null, { status: 403 });
      return Response.json({
        id: 52, workspace_id: 'workspace-id', project_id: 'new-project-id',
        role_id: 'test-leader', objective: requests[0].body.objective,
      }, { status: 201 });
    },
  });
  const callback = streamCallback({
    bindings, submit,
    ack: (id, result) => events.push([id, result.status]),
    reply: async (_, id) => events.push(['reply', id]),
  });
  await callback(robotFrame());
  await callback(robotFrame({ deliveryId: 'delivery-denied', msgId: 'denied-message' }));
  assert.deepEqual(requests[0], {
    url: '/v1/workspace-dingtalk/intake',
    authorization: 'Bearer bridge-token',
    body: {
      caller: { corp_id: 'test-corp', conversation_id: 'test-conversation', sender_staff_id: 'test-staff' },
      message_id: 'original-message-1',
      objective: '核对退款状态',
    },
  });
  assert.deepEqual(events, [
    ['delivery-1', 'accepted'], ['reply', 52], ['delivery-denied', 'denied'],
  ]);
});

test('accepts plain rich-text fragments and deduplicates across payload formats', async () => {
  const requests = [];
  const replies = [];
  const statuses = [];
  const callback = streamCallback({
    bindings,
    submit: async (request) => {
      const created = !requests.some(prior => prior.external_id === request.external_id);
      requests.push(request);
      return { taskId: 1, created };
    },
    ack: (_id, result) => statuses.push(result.status),
    reply: async (_message, taskId) => replies.push(taskId),
  });
  await callback(robotFrame({ msgtype: 'richText', text: null, content: {
    richText: [{ type: 'text', text: ' /te' }, { text: 'st 核对退款' }, { text: '状态 ' }],
  } }));
  await callback(robotFrame({ deliveryId: 'delivery-replay' }));
  assert.equal(requests.length, 2);
  assert.deepEqual(requests[0], requests[1]);
  assert.equal(requests[0].objective, '核对退款状态');
  assert.deepEqual(statuses, ['accepted', 'accepted']);
  assert.deepEqual(replies, [1]);
});

test('ignores rich-text commands outside the binding or with non-text content', async () => {
  const statuses = [];
  const callback = streamCallback({
    bindings,
    submit: async () => assert.fail('an invalid message must not be submitted'),
    ack: (_id, result) => statuses.push(result.status),
  });
  const plain = { text: '/test 核对退款状态' };
  const examples = [
    { content: { richText: [plain, { type: 'image', downloadCode: 'attachment' }] } },
    { content: { richText: [{ ...plain, type: 'at' }] } },
    { content: { richText: [{ ...plain, downloadCode: 'attachment' }] } },
    { content: { richText: [{ text: '/test ' + '测'.repeat(700) }] } },
    { content: { richText: [plain] }, senderStaffId: 'unassigned-staff' },
    { content: { richText: [plain] }, senderCorpId: 'another-corp' },
  ];
  for (const fields of examples) {
    await callback(robotFrame({ msgtype: 'richText', ...fields }));
  }
  assert.deepEqual(statuses, examples.map(() => 'ignored'));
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
