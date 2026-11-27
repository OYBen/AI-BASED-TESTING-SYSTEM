import { DWClient, TOPIC_ROBOT } from 'dingtalk-stream';
import { coordinatorSubmission, parseBindings, sessionReceipt, streamCallback } from './intake.mjs';

const { env } = process;
const bindings = parseBindings(env.DINGTALK_BINDINGS);
const submit = coordinatorSubmission({
  baseUrl: env.COORDINATOR_URL ?? 'http://127.0.0.1:8787',
  token: env.COORDINATOR_INTAKE_TOKEN,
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
const reply = env.DINGTALK_SEND_RECEIPT === '1'
  ? sessionReceipt({ getAccessToken: () => client.getAccessToken() })
  : undefined;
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
