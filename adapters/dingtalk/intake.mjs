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

function commandText(message) {
  if (message.msgtype === 'text') {
    return typeof message.text?.content === 'string' ? message.text.content : null;
  }
  if (message.msgtype !== 'richText' || !Array.isArray(message.content?.richText)) {
    return null;
  }
  const parts = message.content.richText;
  if (!parts.length || !parts.every(part =>
    part !== null && typeof part === 'object' && typeof part.text === 'string'
    && (part.type === undefined || part.type === 'text')
    && Object.keys(part).every(key => key === 'text' || key === 'type'))) {
    return null;
  }
  return parts.map(part => part.text).join('');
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
  if (!binding?.members.has(senderStaffId)) {
    return null;
  }
  const text = commandText(message);
  const objective = text === null ? null : /^\/test\s+([\s\S]+)$/u.exec(text.trim())?.[1]?.trim();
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

function callerOf(message) {
  return {corp_id:message.chatbotCorpId,conversation_id:message.conversationId,sender_staff_id:message.senderStaffId};
}

export function coordinatorSubmission({ baseUrl, token, containerMode = false, workspaceMode = false,
  captureMode = false, replyEnabled = false, fetchImpl = fetch }) {
  if (containerMode && workspaceMode) {
    throw new Error('Workspace identity testing requires a loopback coordinator');
  }
  const url = coordinatorOrigin(baseUrl, containerMode);
  if (!token || !/^[!-~]+$/.test(token)) {
    throw new Error('COORDINATOR_INTAKE_TOKEN must be configured');
  }
  return async (request, message) => {
    const endpoint = workspaceMode ? '/v1/workspace-dingtalk/intake' : '/v1/tasks';
    const body = workspaceMode ? {
      caller: callerOf(message),
      message_id: message.msgId,
      objective: request.objective,
      ...(captureMode?{capture:{body:commandText(message),
        sent_at:Number.isSafeInteger(message.createAt)&&message.createAt>=1_000_000_000_000?Math.floor(message.createAt/1000):null,
        reply_enabled:replyEnabled}}:{}),
    } : request;
    const response = await fetchImpl(new URL(endpoint, url), {
      method: 'POST',
      headers: { authorization: `Bearer ${token}`, 'content-type': 'application/json' },
      body: JSON.stringify(body),
      redirect: 'error',
      signal: AbortSignal.timeout(2_500),
    });
    if (response.status === 409) {
      await response.body?.cancel();
      return { conflict: true };
    }
    if (workspaceMode && response.status === 403) {
      await response.body?.cancel();
      return { denied: true };
    }
    if (response.status !== 200 && response.status !== 201 && !(workspaceMode && response.status===202)) {
      await response.body?.cancel();
      throw new Error('Coordinator did not accept intake');
    }
    const task = await response.json();
    if (workspaceMode && response.status===200 && task?.status==='already_recorded') {
      return {alreadyRecorded:true};
    }
    if (workspaceMode && (response.status===202 || response.status===200) && task?.status==='received' &&
        typeof task?.intake_key==='string' && /^[a-f0-9]{64}$/.test(task.intake_key)) {
      return {receiptOnly:true,intakeKey:task.intake_key};
    }
    const taskId = task?.id;
    const validTaskId = identifier(taskId) || (Number.isSafeInteger(taskId) && taskId > 0);
    const validScope = workspaceMode
      ? identifier(task.workspace_id) && (task.project_id === null
        ? task.role_id === 'test-worker'
        : identifier(task.project_id) && task.role_id === 'test-leader')
      : task.project_id === request.project_id && (!request.role_id || task.role_id === request.role_id);
    if (!validTaskId || !validScope || task.objective !== request.objective) {
      throw new Error('Coordinator returned an invalid task receipt');
    }
    const replyId=task.conversation_reply_id;
    return {taskId,created:response.status===201,...(Number.isSafeInteger(replyId)&&replyId>0?{replyId}:{})};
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
      accepted = await submit(submission.request, submission.message);
    } catch {
      onIssue('coordinator_unavailable');
      return;
    }
    if (accepted.conflict) {
      ack(deliveryId, { status: 'conflict' });
      return;
    }
    if (accepted.denied) {
      ack(deliveryId, { status: 'denied' });
      return;
    }
    if (accepted.alreadyRecorded) {
      ack(deliveryId, {status:'already_recorded'});
      return;
    }

    if (accepted.receiptOnly) {
      ack(deliveryId,{status:'received',intake_key:accepted.intakeKey});
      return;
    }

    const workbench = Number.isSafeInteger(accepted.taskId) && accepted.taskId > 0
      ? { workbench_path: `/workbench?task=${accepted.taskId}` } : {};
    ack(deliveryId, { status: 'accepted', task_id: accepted.taskId, ...workbench });
    if ((accepted.created || accepted.replyId) && reply) {
      try {
        await reply(submission.message, accepted.taskId, accepted.replyId);
      } catch {
        onIssue('chat_receipt_unconfirmed');
      }
    }
  };
}

export function sessionReceipt({ getAccessToken, fetchImpl = fetch, now = Date.now }) {
  return async (message, taskId, _replyId, frozenBody) => {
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
      body: JSON.stringify({ msgtype: 'text', text: { content: frozenBody??`测试任务已受理：${taskId}` } }),
      redirect: 'error',
      signal: AbortSignal.timeout(4_000),
    });
    if (!response.ok || (await response.json()).errcode !== 0) {
      throw new Error('DingTalk did not confirm the chat receipt');
    }
  };
}

export function coordinatedSessionReceipt({baseUrl,token,transport,fetchImpl=fetch}) {
  const coordinator=coordinatorOrigin(baseUrl,false);
  const post=(path,data)=>fetchImpl(new URL(path,coordinator),{
    method:'POST',headers:{authorization:`Bearer ${token}`,'content-type':'application/json'},
    body:JSON.stringify(data),redirect:'error',signal:AbortSignal.timeout(2500),
  });
  return async (message,taskId,replyId)=>{
    if (!Number.isSafeInteger(replyId)||replyId<1) return;
    const caller=callerOf(message);
    const base=`/v1/workspace-dingtalk/replies/${replyId}`;
    const response=await post(base+'/claim',caller);
    if (response.status===409) {await response.body?.cancel();return;}
    if (!response.ok) throw new Error('Conversation reply claim was rejected');
    const claim=await response.json();
    if (claim.message_id!==replyId || !Number.isSafeInteger(claim.generation) || typeof claim.body!=='string') {
      throw new Error('Conversation reply claim was invalid');
    }
    let result='channel_accepted';
    try {await transport(message,taskId,replyId,claim.body);}
    catch {result='unknown';}
    const saved=await post(base+'/report',{caller,report:{generation:claim.generation,result}});
    if (!saved.ok) throw new Error('Conversation reply result could not be recorded');
  };
}
