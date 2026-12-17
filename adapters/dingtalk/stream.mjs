import { DWClient, TOPIC_ROBOT } from 'dingtalk-stream';
import { coordinatedSessionReceipt, coordinatorSubmission, parseBindings, sessionReceipt, streamCallback } from './intake.mjs';

const { env } = process;
const bindings = parseBindings(env.DINGTALK_BINDINGS);
const workspaceMode = Boolean(env.COORDINATOR_DINGTALK_WORKSPACE_TOKEN);
const captureMode = workspaceMode && env.DINGTALK_CAPTURE_MESSAGES === '1';
const baseUrl=env.COORDINATOR_URL??'http://127.0.0.1:8787';
const token=workspaceMode ? env.COORDINATOR_DINGTALK_WORKSPACE_TOKEN : env.COORDINATOR_INTAKE_TOKEN;
const replyEnabled=env.DINGTALK_SEND_RECEIPT==='1';
const submit = coordinatorSubmission({
  baseUrl,token,workspaceMode,captureMode,replyEnabled,
  containerMode: env.DINGTALK_COORDINATOR_CONTAINER === '1',
});
if (!env.DINGTALK_CLIENT_ID || !env.DINGTALK_CLIENT_SECRET) {
  throw new Error('Configure DINGTALK_CLIENT_ID and DINGTALK_CLIENT_SECRET');
}

const client = new DWClient({
  clientId: env.DINGTALK_CLIENT_ID,
  clientSecret: env.DINGTALK_CLIENT_SECRET,
  subscriptions: [],
  maxPendingCallbackHandlers: 16,
});
const transport = replyEnabled ? sessionReceipt({getAccessToken:()=>client.getAccessToken()}) : undefined;
const reply = captureMode && transport ? coordinatedSessionReceipt({baseUrl,token,transport}) : transport;
client.registerCallbackListener(TOPIC_ROBOT, streamCallback({
  bindings,
  submit,
  reply,
  ack: (id, result) => client.socketCallBackResponse(id, result),
  onIssue: (issue) => console.warn(`DingTalk adapter: ${issue}`),
}));

try {
  await client.connect();
} catch {
  console.error('DingTalk Stream connection failed');
  client.disconnect();
  process.exitCode = 1;
}
