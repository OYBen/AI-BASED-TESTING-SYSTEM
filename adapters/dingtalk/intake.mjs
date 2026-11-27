import { createHash } from 'node:crypto';

export const robotTopic = '/v1.0/im/bot/messages/get';

function identifier(value) {
  return typeof value === 'string' && /^[^\s\p{C}]{1,256}$/u.test(value);
}

export function parseBindings(raw) {
  let bindings;
  try {
    bindings = JSON.parse(raw);
  } catch {
    throw new Error('DINGTALK_BINDINGS must be a JSON array');
  }
  if (!Array.isArray(bindings) || bindings.length === 0) {
    throw new Error('DINGTALK_BINDINGS must contain at least one binding');
  }

  const projects = new Map();
  for (const binding of bindings) {
    const { corpId, conversationId, projectId, senderStaffIds, intakeRole = 'test-leader' } = binding ?? {};
    if (![corpId, conversationId, projectId].every(identifier)
      || !Array.isArray(senderStaffIds) || senderStaffIds.length === 0
      || !senderStaffIds.every(identifier) || !['test-leader', 'test-worker'].includes(intakeRole)) {
      throw new Error('DINGTALK_BINDINGS contains an invalid binding');
    }
    const scope = JSON.stringify([corpId, conversationId]);
    if (projects.has(scope)) {
      throw new Error('DINGTALK_BINDINGS contains a duplicate conversation');
    }
    projects.set(scope, { projectId, members: new Set(senderStaffIds), intakeRole });
  }
  return projects;
}

function authorizedSubmission(frame, bindings) {
  if (frame?.type !== 'CALLBACK' || frame.headers?.topic !== robotTopic
    || typeof frame.data !== 'string' || frame.data.length > 32_768) {
    return null;
  }
  let message;
  try {
    message = JSON.parse(frame.data);
  } catch {
    return null;
  }

  const { chatbotCorpId, senderCorpId, conversationId, senderStaffId, msgId } = message ?? {};
  if (chatbotCorpId !== senderCorpId
    || ![chatbotCorpId, conversationId, senderStaffId, msgId].every(identifier)) {
    return null;
  }
  const binding = bindings.get(JSON.stringify([chatbotCorpId, conversationId]));
  if (!binding?.members.has(senderStaffId)
    || message.msgtype !== 'text' || typeof message.text?.content !== 'string') {
    return null;
  }
  const objective = /^\/test\s+([\s\S]+)$/u.exec(message.text.content.trim())?.[1]?.trim();
  if (!objective || Buffer.byteLength(objective, 'utf8') > 2_048) {
    return null;
  }

  // The Stream envelope message ID belongs to the ack. The robot message ID
  // and its conversation remain the same when DingTalk redelivers a message.
  const externalId = createHash('sha256')
    .update(JSON.stringify([chatbotCorpId, conversationId, msgId]))
    .digest('hex');
  return {
    message,
    request: { project_id: binding.projectId, source: 'dingtalk', external_id: externalId,
      objective, role_id: binding.intakeRole },
  };
}

export function coordinatorOrigin(baseUrl, containerMode) {
  const url = new URL(baseUrl);
  const permittedOrigin = containerMode
    ? url.origin === 'http://coordinator:8787'
    : url.protocol === 'http:' && ['127.0.0.1', '[::1]'].includes(url.hostname);
  if (!permittedOrigin || url.username || url.password || url.pathname !== '/' || url.search || url.hash) {
    throw new Error(containerMode
      ? 'COORDINATOR_URL must be http://coordinator:8787 in container mode'
      : 'COORDINATOR_URL must be a loopback HTTP origin');
  }
  return url;
}

export function coordinatorSubmission({ baseUrl, token, containerMode = false, fetchImpl = fetch }) {
  const url = coordinatorOrigin(baseUrl, containerMode);
  if (!token || !/^[!-~]+$/.test(token)) {
    throw new Error('COORDINATOR_INTAKE_TOKEN must be configured');
  }
  return async (request) => {
    const response = await fetchImpl(new URL('/v1/tasks', url), {
      method: 'POST',
      headers: { authorization: `Bearer ${token}`, 'content-type': 'application/json' },
      body: JSON.stringify(request),
      redirect: 'error',
      signal: AbortSignal.timeout(2_500),
    });
    if (response.status === 409) {
      await response.body?.cancel();
      return { conflict: true };
    }
    if (response.status !== 200 && response.status !== 201) {
      await response.body?.cancel();
      throw new Error('Coordinator did not accept intake');
    }
    const task = await response.json();
    const taskId = task?.id;
    const validTaskId = identifier(taskId) || (Number.isSafeInteger(taskId) && taskId > 0);
    if (!validTaskId || task.project_id !== request.project_id
      || task.objective !== request.objective || (request.role_id && task.role_id !== request.role_id)) {
      throw new Error('Coordinator returned an invalid task receipt');
    }
    return { taskId, created: response.status === 201 };
  };
}

export function streamCallback({ bindings, submit, ack, reply, onIssue = () => {} }) {
  return async (frame) => {
    const deliveryId = frame?.headers?.messageId;
    if (!identifier(deliveryId)) {
      onIssue('missing_delivery_id');
      return;
    }

    const submission = authorizedSubmission(frame, bindings);
    if (!submission) {
      ack(deliveryId, { status: 'ignored' });
      return;
    }

    let accepted;
    try {
      accepted = await submit(submission.request);
    } catch {
      onIssue('coordinator_unavailable');
      return;
    }
    if (accepted.conflict) {
      ack(deliveryId, { status: 'conflict' });
      return;
    }

    const workbench = Number.isSafeInteger(accepted.taskId) && accepted.taskId > 0
      ? { workbench_path: `/workbench?task=${accepted.taskId}` } : {};
    ack(deliveryId, { status: 'accepted', task_id: accepted.taskId, ...workbench });
    if (accepted.created && reply) {
      try {
        await reply(submission.message, accepted.taskId);
      } catch {
        onIssue('chat_receipt_unconfirmed');
      }
    }
  };
}

export function sessionReceipt({ getAccessToken, fetchImpl = fetch, now = Date.now }) {
  return async (message, taskId) => {
    const url = new URL(message.sessionWebhook);
    if (url.origin !== 'https://oapi.dingtalk.com' || url.pathname !== '/robot/sendBySession'
      || url.username || url.password || url.hash || !url.searchParams.get('session')
      || !Number.isSafeInteger(message.sessionWebhookExpiredTime)
      || message.sessionWebhookExpiredTime <= now()) {
      throw new Error('Session receipt endpoint is unavailable');
    }
    const token = await getAccessToken();
    const response = await fetchImpl(url, {
      method: 'POST',
      headers: { 'x-acs-dingtalk-access-token': token, 'content-type': 'application/json' },
      body: JSON.stringify({ msgtype: 'text', text: { content: `测试任务已受理：${taskId}` } }),
      redirect: 'error',
      signal: AbortSignal.timeout(4_000),
    });
    if (!response.ok || (await response.json()).errcode !== 0) {
      throw new Error('DingTalk did not confirm the chat receipt');
    }
  };
}
