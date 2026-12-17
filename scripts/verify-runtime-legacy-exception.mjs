import assert from 'node:assert/strict';
import { execFile, spawn } from 'node:child_process';
import { createHash, randomUUID } from 'node:crypto';
import { mkdir, mkdtemp, readdir, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { createInterface } from 'node:readline';
import { fileURLToPath } from 'node:url';
import { promisify } from 'node:util';
import { setTimeout as sleep } from 'node:timers/promises';


const execute = promisify(execFile);
const root = fileURLToPath(new URL('../', import.meta.url));
const workbenchSmoke = process.argv.includes('--workbench');
const workbenchEvidence = process.env.ABTS_WORKBENCH_EVIDENCE;
const localCodexOption = process.argv.find((argument) => argument.startsWith('--local-codex'));
const localCodexParameters = localCodexOption && /^--local-codex(-interrupt)?=([1-9]\d?|100)$/.exec(localCodexOption);
const localCodexTrial = localCodexParameters?.[2];
const interruptLocalCodex = Boolean(localCodexParameters?.[1]);
if (localCodexOption && (!localCodexTrial || !process.argv.includes('--refund'))) {
  throw new Error('Use --refund with --local-codex=<authorized trial number> or --local-codex-interrupt=<authorized trial number>');
}
const suffix = process.platform === 'win32' ? '.exe' : '';
const binaryDir = resolve(root, process.env.ABTS_SMOKE_BIN_DIR || 'target/debug');
const binary = (name) => join(binaryDir, name + suffix);
const directory = await mkdtemp(join(tmpdir(), 'ai-testing-smoke-'));
const evidence = join(directory, 'evidence');
const intakeToken = randomUUID();
const runnerToken = randomUUID();
const inspectorToken = randomUUID();
const deliveryToken = randomUUID();
const reviewToken = randomUUID();
const acceptanceToken = randomUUID();
const planToken = randomUUID();
const humanAdminToken = randomUUID();
const coordinatorEnv = {
  ...Object.fromEntries(Object.entries(process.env).filter(([key])=>!/(COORDINATOR|RUNNER|CODEX|SPECUS)_/i.test(key))),
  COORDINATOR_HUMAN_AUTH_MODE: 'local-fixture',
  COORDINATOR_CONVERSATION_BODY_MODE: 'disabled',
  COORDINATOR_ADDR: '127.0.0.1:0',
  COORDINATOR_RUNNER_AUTH_MODE: 'local-fixture',
  COORDINATOR_DB: join(directory, 'smoke.sqlite'),
  COORDINATOR_EVIDENCE_DIR: evidence,
  COORDINATOR_INTAKE_TOKEN: intakeToken,
  COORDINATOR_RUNNER_TOKEN: runnerToken,
  COORDINATOR_INSPECTOR_TOKEN: inspectorToken,
  COORDINATOR_DELIVERY_TOKEN: deliveryToken,
  COORDINATOR_REVIEW_TOKEN: reviewToken,
  COORDINATOR_ACCEPTANCE_TOKEN: acceptanceToken,
  COORDINATOR_PLAN_TOKEN: planToken,
  COORDINATOR_HUMAN_ADMIN_TOKEN: humanAdminToken,
  ...(workbenchSmoke ? {
    COORDINATOR_ENABLE_WORKBENCH: '1', COORDINATOR_WORKBENCH_ENGINEERING: '1', COORDINATOR_WORKSPACE_AUTH_ADMIN_TOKEN: randomUUID(),
  } : {}),
};
delete coordinatorEnv.COORDINATOR_RUNNER_BINDINGS;

let coordinator;
let baseUrl;

async function startCoordinator(env = coordinatorEnv) {
  coordinator = spawn(binary('coordinator'), [], {
    cwd: root, env, stdio: ['ignore', 'pipe', 'inherit'], windowsHide: true,
  });
  const lines = createInterface({ input: coordinator.stdout });
  const timeout = AbortSignal.timeout(8_000);
  baseUrl = await new Promise((resolve, reject) => {
    timeout.addEventListener('abort', () => reject(timeout.reason), { once: true });
    coordinator.once('error', reject);
    coordinator.once('exit', (code) => reject(new Error(`协调端启动失败，退出码 ${code}`)));
    lines.on('line', (line) => {
      const address = /^coordinator listening on (127\.0\.0\.1:\d+)$/.exec(line);
      if (address) resolve(`http://${address[1]}`);
    });
  });
}

async function stopCoordinator() {
  if (!coordinator || coordinator.exitCode !== null || coordinator.signalCode !== null || !coordinator.pid) return;
  const closed = new Promise((resolve) => coordinator.once('close', resolve));
  coordinator.kill();
  await closed;
}

function request(path, token, body) {
  return fetch(baseUrl + path, {
    method: body === undefined ? 'GET' : 'POST',
    headers: { authorization: `Bearer ${token}`, 'content-type': 'application/json' },
    body: body === undefined ? undefined : JSON.stringify(body),
    signal: AbortSignal.timeout(5_000),
  });
}

const digest = (bytes) => createHash('sha256').update(bytes).digest('hex');
const project = 'smoke-project';
const expectation = '本地样例只验证协议回传，不对退款作业务判定。';
const release = { expectation, manifest: { digest: digest('[]'), assets: [] } };

async function verifyToolBroker() {
  const subject = await (await request('/v1/tasks', intakeToken, {
    project_id: 'tool-scope-a', source: 'tool-smoke', external_id: 'fixture-write', objective: '验证合成写入授权及对账',
  })).json();
  const task = `/v1/tasks/${subject.id}`;
  const [resourceA, resourceB] = await Promise.all(['tool-scope-a', 'tool-scope-b'].map(async (scope) => {
    const response = await request(`/v1/fixture-tool-projects/${scope}/resources`, humanAdminToken, { resource_key: 'fixture-counter' });
    assert.equal(response.status, 200);
    return response.json();
  }));
  const scope = { resource_id: resourceA.resource_id, tool_id: 'fixture-key-value', tool_version: '1', min_value: 0, max_value: 9 };
  assert.equal((await request(task + '/tool-scope', intakeToken, { ...scope, resource_id: resourceB.resource_id })).status, 404);
  assert.equal((await request(task + '/tool-scope', intakeToken, scope)).status, 200);
  assert.equal((await request(task + '/release', intakeToken, release)).status, 200);
  assert.equal((await request(task + '/tool-scope', intakeToken, { ...scope, max_value: 100 })).status, 409);
  const runner_id = 'tool-broker-smoke';
  const claimResponse = await request('/v1/claims', runnerToken, { runner_id, manifest_envelope_version: 1 });
  assert.equal(claimResponse.status, 200);
  const claim = await claimResponse.json();
  assert.equal(claim.task_id, subject.id);
  assert.deepEqual(claim.tool_scope, scope);
  const attempt = `/v1/attempts/${claim.attempt_id}`;
  const fence = { runner_id, generation: claim.generation, role_id: claim.role_id };
  assert.equal((await request(attempt + '/loaded', runnerToken, {
    ...fence, manifest_digest: claim.manifest.digest, assets: [], workspace_id: 'tool-broker-proof',
    manifest_id: claim.manifest.envelope.manifest_id, manifest_envelope_digest: claim.manifest.envelope.integrity_digest,
  })).status, 204);
  assert.equal((await request(attempt + '/start', runnerToken, fence)).status, 204);
  const preparePath = attempt + '/tool-operations';
  const payload = {
    ...fence, operation_id: 'write-one', tool_id: scope.tool_id, tool_version: scope.tool_version,
    resource_id: resourceA.resource_id, value: 7,
  };
  assert.equal((await request(preparePath, runnerToken, { ...payload, resource_id: resourceB.resource_id })).status, 403);
  assert.equal((await request(preparePath, runnerToken, { ...payload, value: 10 })).status, 403);
  assert.equal((await request(task + '/tool-operations/write-one', intakeToken)).status, 404);
  const operationResponse = await request(preparePath, runnerToken, payload);
  assert.equal(operationResponse.status, 200);
  const operation = await operationResponse.json();
  assert.equal(operation.state, 'pending_approval');
  assert.equal((await request(preparePath, runnerToken, { ...payload, value: 8 })).status, 409);
  const executePath = preparePath + '/write-one/execute';
  assert.equal((await request(executePath, runnerToken, { ...fence, approval_id: 1 })).status, 409);
  const receiptPath = task + '/tool-operations/write-one';
  const approval = { attempt_id: claim.attempt_id, generation: claim.generation, parameter_digest: operation.parameter_digest,
    expires_at: Math.floor(Date.now() / 1000) + 60, decision: 'approve' };
  assert.equal((await request(receiptPath + '/approval', runnerToken, approval)).status, 401);
  const approvedResponse = await request(receiptPath + '/approval', intakeToken, approval);
  assert.equal(approvedResponse.status, 200);
  const { approval_id } = await approvedResponse.json();
  const competing = await Promise.all([1, 2].map(async () => {
    const result = await request(executePath, runnerToken, { ...fence, approval_id, simulate_lost_reply: true });
    assert.equal(result.status, 200);
    return result.json();
  }));
  assert.deepEqual(competing.map(({ state }) => state), ['unknown', 'unknown']);
  assert.ok((await (await request(receiptPath + '/approval', intakeToken, approval)).json()).consumed_at > 0);
  assert.equal((await request(task + '/revoke', intakeToken, { attempt_id: claim.attempt_id })).status, 200);
  assert.equal((await request(executePath, runnerToken, { ...fence, approval_id })).status, 409);
  await stopCoordinator();
  await startCoordinator();
  assert.equal((await (await request(receiptPath, intakeToken)).json()).state, 'unknown');
  const reconciled = await (await request(receiptPath + '/reconcile', intakeToken, {})).json();
  assert.equal(reconciled.state, 'succeeded');
  assert.match(reconciled.effect_reference, /^fixture-effect-\d+-write-one$/);
  assert.deepEqual(await (await request(receiptPath + '/reconcile', intakeToken, {})).json(), reconciled);
  console.log('合成动作代理：越界拒绝、审批只消费一次、撤权立即封禁，已写入丢回执后跨重启对账。');
}


try {
  await startCoordinator();
  await verifyToolBroker();
} finally {
  await stopCoordinator();
  await rm(directory, { recursive: true, force: true, maxRetries: 2 });
}
