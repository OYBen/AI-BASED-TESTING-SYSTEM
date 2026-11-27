import assert from 'node:assert/strict';
import { execFile, spawn } from 'node:child_process';
import { createHash, randomUUID } from 'node:crypto';
import { mkdir, mkdtemp, readdir, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { createInterface } from 'node:readline';
import { fileURLToPath } from 'node:url';
import { promisify } from 'node:util';
import { setTimeout as sleep } from 'node:timers/promises';

import { coordinatorSubmission, parseBindings, robotTopic, streamCallback } from '../adapters/dingtalk/intake.mjs';
import { dingTalkDelivery } from '../adapters/dingtalk/delivery.mjs';
import { BusinessFixtureAdapter } from '../adapters/business/integration.mjs';
import { localCoordinator } from '../adapters/business/backends.mjs';

const execute = promisify(execFile);
const root = fileURLToPath(new URL('../', import.meta.url));
const localCodexOption = process.argv.find((argument) => argument.startsWith('--local-codex'));
const localCodexParameters = localCodexOption && /^--local-codex(-interrupt)?=([1-9]\d?|100)$/.exec(localCodexOption);
const localCodexTrial = localCodexParameters?.[2];
const interruptLocalCodex = Boolean(localCodexParameters?.[1]);
if (localCodexOption && (!localCodexTrial || !process.argv.includes('--refund'))) {
  throw new Error('Use --refund with --local-codex=<authorized trial number> or --local-codex-interrupt=<authorized trial number>');
}
const suffix = process.platform === 'win32' ? '.exe' : '';
const binary = (name) => join(root, 'target', 'debug', name + suffix);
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
  ...process.env,
  COORDINATOR_ADDR: '127.0.0.1:0',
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
};

let coordinator;
let baseUrl;

async function startCoordinator() {
  coordinator = spawn(binary('coordinator'), [], {
    cwd: root, env: coordinatorEnv, stdio: ['ignore', 'pipe', 'inherit'], windowsHide: true,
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

async function verifyDelivery(eventId, taskPath, submitted) {
  const route = `/v1/outbox/${eventId}/deliveries`;
  const registration = { channel: 'dingtalk', destination_ref: 'fixture:receipt' };
  const queued = await request(route, intakeToken, registration);
  assert.equal(queued.status, 201);
  const pending = await queued.json();
  assert.equal(pending.state, 'pending');
  const repeated = await request(route, intakeToken, registration);
  assert.equal(repeated.status, 200);
  assert.deepEqual(await repeated.json(), pending);

  const deliveryPath = `/v1/deliveries/${pending.id}`;
  const queuePath = '/v1/deliveries?channel=dingtalk';
  assert.equal((await request(queuePath, intakeToken)).status, 401);
  assert.deepEqual(await (await request(queuePath, deliveryToken)).json(), [pending]);
  const channel = { channel: registration.channel };
  const competing = await Promise.all([1, 2].map(
    () => request(deliveryPath + '/claim', deliveryToken, channel),
  ));
  assert.deepEqual(competing.map((response) => response.status).sort(), [200, 409]);
  const { generation } = await competing.find((response) => response.status === 200).json();
  const withoutReceipt = { ...channel, generation, state: 'unknown', detail: 'fixture transport timed out' };
  const reportPath = deliveryPath + '/report';
  assert.equal((await request(reportPath, deliveryToken, withoutReceipt)).status, 200);
  assert.equal((await request(reportPath, deliveryToken, withoutReceipt)).status, 200);
  assert.equal((await request(deliveryPath + '/claim', deliveryToken, channel)).status, 409);
  const retryPath = deliveryPath + '/request-retry';
  assert.equal((await request(retryPath, intakeToken, { expected_generation: generation })).status, 409);
  await stopCoordinator();
  await startCoordinator();
  assert.equal((await (await request(deliveryPath, intakeToken)).json()).state, 'unknown');
  assert.deepEqual(await (await request(queuePath, deliveryToken)).json(), []);
  const reconciliation = { ...channel, generation, state: 'failed', detail: 'fixture service confirmed no delivery' };
  assert.equal((await request(deliveryPath + '/reconcile', deliveryToken, reconciliation)).status, 401);
  assert.equal((await request(deliveryPath + '/reconcile', intakeToken, reconciliation)).status, 200);
  assert.equal((await request(retryPath, intakeToken, { expected_generation: generation - 1 })).status, 409);
  const requested = await request(retryPath, intakeToken, { expected_generation: generation });
  assert.equal(requested.status, 200);
  assert.equal((await requested.json()).state, 'pending');
  const second = await (await request(deliveryPath + '/claim', deliveryToken, channel)).json();
  assert.equal(second.generation, generation + 1);
  assert.equal((await request(reportPath, deliveryToken, withoutReceipt)).status, 409);
  const delivered = { ...channel, generation: second.generation, state: 'delivered', detail: 'fixture confirmed delivery' };
  assert.equal((await request(reportPath, deliveryToken, delivered)).status, 400);
  const receipt = await request(reportPath, deliveryToken, { ...delivered, external_reference: 'fixture-msg-1' });
  assert.equal(receipt.status, 200);
  assert.equal((await receipt.json()).state, 'delivered');
  assert.deepEqual(await (await request(taskPath, intakeToken)).json(), submitted);

  const workerTarget = await request(route, intakeToken, { ...registration, destination_ref: 'fixture:worker' });
  assert.equal(workerTarget.status, 201);
  let sentByWorker = 0;
  const deliverPage = dingTalkDelivery({
    baseUrl, token: deliveryToken,
    resolveDestination: (projectId, reference) =>
      projectId === project && reference === 'fixture:worker' ? 'fixture-room' : undefined,
    send: async (destination, operation) => {
      assert.equal(destination, 'fixture-room');
      assert.equal(operation.eventId, eventId);
      assert.match(operation.operationId, /^dingtalk-delivery-\d+$/);
      sentByWorker += 1;
      return { reference: 'fixture-worker-msg' };
    },
  });
  const [workerReceipt] = await deliverPage();
  assert.equal(workerReceipt.state, 'delivered');
  assert.equal(workerReceipt.external_reference, 'fixture-worker-msg');
  assert.deepEqual(await deliverPage(), []);
  assert.equal(sentByWorker, 1);
  console.log('外发队列：重送去重、竞争领取、未知状态跨重启、对账后重试和外部回执均通过。');
}

async function verifyRoleDispatch() {
  const leaderInput = {
    project_id: project, source: 'role-smoke', external_id: 'leader', objective: '验证角色派发',
    role_id: 'test-leader',
  };
  assert.equal((await request('/v1/tasks', intakeToken, { ...leaderInput, role_id: 'test-retest' })).status, 422);
  const accepted = await request('/v1/tasks', intakeToken, leaderInput);
  assert.equal(accepted.status, 201);
  const leader = await accepted.json();
  assert.equal(leader.role_id, 'test-leader');
  assert.equal((await request('/v1/tasks', intakeToken, { ...leaderInput, role_id: 'test-worker' })).status, 409);
  const taskPath = `/v1/tasks/${leader.id}`;
  assert.equal((await request(taskPath + '/release', intakeToken, release)).status, 200);
  assert.equal((await request('/v1/claims', runnerToken, { runner_id: 'legacy-worker' })).status, 204);
  const assigned = await request('/v1/claims', runnerToken, {
    runner_id: 'contract-leader', role_ids: ['test-leader'],
  });
  assert.equal(assigned.status, 200);
  const claim = await assigned.json();
  assert.equal(claim.task_id, leader.id);
  assert.equal(claim.role_id, 'test-leader');
  assert.equal(claim.manifest.role_id, claim.role_id);
  const fence = { runner_id: 'contract-leader', generation: claim.generation };
  const attemptPath = `/v1/attempts/${claim.attempt_id}`;
  assert.equal((await request(attemptPath + '/renew', runnerToken, {
    ...fence, role_id: 'test-worker',
  })).status, 409);
  assert.equal((await request(attemptPath + '/loaded', runnerToken, {
    ...fence, role_id: 'test-leader', workspace_id: 'leader-contract-workspace',
    manifest_digest: claim.manifest.digest, assets: [],
  })).status, 204);
  const [attempt] = await (await request(taskPath + '/attempts', intakeToken)).json();
  assert.equal(attempt.role_id, 'test-leader');
  assert.equal(attempt.manifest.role_id, attempt.role_id);
  assert.equal(attempt.workspace_id, 'leader-contract-workspace');
  console.log('角色派发：旧客户端只领取 Worker，Leader 按角色领取，错误角色回报被拒绝，工作区标识可审计。');
}

async function verifyAssetWithdrawal(assets) {
  const assetRelease = { expectation, manifest: { digest: digest(JSON.stringify(assets)), assets } };
  const [issuedPath, waitingPath] = await Promise.all(['issued', 'waiting'].map(async (name) => {
    const intake = await request('/v1/tasks', intakeToken, {
      project_id: project, source: 'asset-smoke', external_id: name, objective: '验证资产撤回范围',
    });
    assert.equal(intake.status, 201);
    return `/v1/tasks/${(await intake.json()).id}`;
  }));
  assert.equal((await request(issuedPath + '/release', intakeToken, assetRelease)).status, 200);
  const runner_id = 'asset-smoke-runner';
  const claim = await (await request('/v1/claims', runnerToken, { runner_id })).json();
  assert.equal((await request(waitingPath + '/release', intakeToken, assetRelease)).status, 200);
  const [asset] = assets;
  const withdrawal = { project_id: project, asset_id: asset.id, version: asset.version, digest: asset.digest };
  assert.equal((await request('/v1/assets/withdrawals', intakeToken, withdrawal)).status, 201);
  assert.equal((await request('/v1/assets/withdrawals', intakeToken, withdrawal)).status, 200);
  const waiting = await (await request(waitingPath, intakeToken)).json();
  assert.equal(waiting.status, 'blocked');
  assert.equal(waiting.blocked_reason, 'asset_withdrawn');
  assert.equal((await request('/v1/claims', runnerToken, { runner_id: 'asset-second-runner' })).status, 204);
  assert.equal((await request(waitingPath + '/release', intakeToken, assetRelease)).status, 409);
  assert.equal((await request(`/v1/attempts/${claim.attempt_id}/loaded`, runnerToken, {
    runner_id, generation: claim.generation, manifest_digest: assetRelease.manifest.digest, assets,
  })).status, 204);
  assert.equal((await request(waitingPath + '/release', intakeToken, release)).status, 200);
  console.log('普通资产撤回：拒绝后续派发，已签发的尝试保留冻结清单，待补任务可重新放行。');
}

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

async function verifyRefundReview(task, attempt, expectation, runnerEnvironment, group = null) {
  const reviewer = group?.reviewer ?? reviewToken;
  const releaseActor = group?.leader ?? intakeToken;
  const createPath = `/v1/tasks/${task.id}/reviews`;
  const requestBody = { attempt_id: attempt.id, objective: '独立核对退款证据和业务断言' };
  assert.equal((await request(createPath, runnerToken, requestBody)).status, 401);
  const created = await request(createPath, reviewer, requestBody);
  assert.equal(created.status, 201);
  const review = await created.json();
  assert.equal(review.status, 'review_pending');
  const auditInput = {
    source_task_id: task.id,
    source_attempt_id: attempt.id,
    evidence_digest: attempt.evidence[0].digest,
    expected: expectation,
  };
  const auditorTaskPath = `/v1/tasks/${review.auditor_task_id}`;
  assert.equal((await request(auditorTaskPath + '/release', releaseActor, {
    ...release, expectation: JSON.stringify(auditInput),
  })).status, 200);
  await execute(binary('runner'), ['dispatch-once'], {
    cwd: root, env: runnerEnvironment, timeout: 20_000, windowsHide: true,
  });
  const [auditAttempt] = await (await request(auditorTaskPath + '/attempts', intakeToken)).json();
  assert.equal(auditAttempt.role_id, 'test-auditor');
  assert.notEqual(auditAttempt.workspace_id, attempt.workspace_id);
  assert.equal((await (await request(auditorTaskPath, intakeToken)).json()).outcome,
    task.outcome === 'inconclusive' ? 'inconclusive' : 'passed');

  const reviewPath = `/v1/reviews/${review.id}`;
  const approve = {
    auditor_attempt_id: auditAttempt.id, decision: 'approve', note: '工程夹具确认已独立核对',
  };
  if (task.outcome === 'inconclusive') {
    assert.equal((await request(reviewPath + '/decisions', reviewToken, approve)).status, 409);
    const rework = await request(reviewPath + '/decisions', reviewToken, {
      ...approve, decision: 'request_rework', note: '缺回单，应补充观察',
    });
    assert.equal(rework.status, 200);
    assert.equal((await rework.json()).status, 'rework_requested');
    assert.equal((await request(reviewPath + '/acceptance', acceptanceToken, { note: '不可归档' })).status, 409);
    assert.equal((await request(reviewPath + '/report', acceptanceToken)).status, 404);
  } else {
    const recorded = await request(reviewPath + '/decisions', reviewer, approve);
    assert.equal(recorded.status, 200);
    assert.equal((await recorded.json()).status, 'awaiting_acceptance');
    const acceptance = { note: '工程夹具验收事实，保留原业务判定' };
    if (group) {
      assert.equal((await request(reviewPath + '/acceptance-preview', group.acceptor)).status, 409);
      return review.id;
    }
    assert.equal((await request(reviewPath + '/acceptance', reviewToken, acceptance)).status, 401);
    const archived = await request(reviewPath + '/acceptance', acceptanceToken, acceptance);
    assert.equal(archived.status, 200);
    assert.equal((await archived.json()).status, 'archived');
    const report = await (await request(reviewPath + '/report', acceptanceToken)).json();
    assert.equal(report.business_outcome, task.outcome);
    assert.equal(report.worker.attempt_id, attempt.id);
    assert.equal(report.auditor.attempt_id, auditAttempt.id);
    assert.deepEqual(report.worker.evidence, attempt.evidence);
    assert.notEqual(report.worker.workspace_id, report.auditor.workspace_id);
    const archiveReplay = await request(reviewPath + '/acceptance', acceptanceToken, acceptance);
    assert.equal(archiveReplay.status, 200);
    assert.deepEqual(await (await request(reviewPath + '/report', acceptanceToken)).json(), report);
    const outbox = await (await request('/v1/outbox?limit=100', intakeToken)).json();
    assert.equal(outbox.find(({ id }) => id === report.outbox_event_id)?.kind, 'report_ready');
  }
  assert.equal((await (await request(`/v1/tasks/${task.id}`, intakeToken)).json()).outcome, task.outcome);
  return review.id;
}

async function verifyGroupedDelivery(expectation, assets, runnerEnvironment) {
  const groupProject = 'smoke-grouped-project';
  const group = { leader: randomUUID(), reviewer: randomUUID(), acceptor: randomUUID() };
  for (const [role, token] of Object.entries(group)) {
    const enrolled = await request(`/v1/human-auth/projects/${groupProject}/credentials`, humanAdminToken,
      { actor_id: `group-fixture-${role}`, role, token_sha256: digest(token) });
    assert.equal(enrolled.status, 201);
  }
  const initiated = await request('/v1/tasks', intakeToken, {
    project_id: groupProject, source: 'refund-smoke', external_id: 'grouped-demand-f2',
    objective: '验证需求级单次验收，保留分支各自独立的执行和审核证据', role_id: 'test-leader',
  });
  assert.equal(initiated.status, 201);
  const { id: leader } = await initiated.json();
  const leaderPath = `/v1/tasks/${leader}`;
  const workerRelease = { expectation: JSON.stringify({ scenario: 'normal', ...expectation }),
    manifest: { digest: digest(JSON.stringify(assets)), assets } };
  const items = [
    { key: 'ready-branch', objective: '核对已经有明确预期的退款字段', ...workerRelease },
    { key: 'waiting-branch', objective: '等待同一退款场景的获准观察条件', expectation: '',
      manifest: release.manifest, wait_reason: 'missing_expectation' },
  ];
  const released = await request(leaderPath + '/release', group.leader, {
    ...release, expectation: JSON.stringify({ kind: 'leader_plan', disposition: 'ready', items }),
  });
  assert.equal(released.status, 200);
  await execute(binary('runner'), ['dispatch-once'], { cwd: root, env: runnerEnvironment, timeout: 20_000, windowsHide: true });
  const [attempt] = await (await request(leaderPath + '/attempts', intakeToken)).json();
  const token = { leader_attempt_id: attempt.id, proposal_digest: attempt.evidence[0].digest };
  const proposed = await request(leaderPath + '/plan/proposals', group.leader, { ...token, expected_version: 0 });
  assert.equal(proposed.status, 201, await proposed.clone().text());
  const plan = await proposed.json();
  const approved = await request(leaderPath + '/plan/approval', group.leader, { ...token,
    expected_version: plan.version, note: '分批放行，需求仅验收一次', demand_delivery: true });
  assert.equal(approved.status, 200, await approved.clone().text());
  const [ready, waiting] = (await approved.json()).items.map(({ worker_task_id }) => `/v1/tasks/${worker_task_id}`);
  const groupPath = leaderPath + '/group-delivery';
  async function progress() {
    const response = await request(groupPath, group.acceptor);
    assert.equal(response.status, 200, await response.clone().text());
    return response.json();
  }
  async function runBranch(path) {
    await execute(binary('runner'), ['dispatch-once'], { cwd: root, env: runnerEnvironment, timeout: 75_000, windowsHide: true });
    const task = await (await request(path, intakeToken)).json();
    const [execution] = await (await request(path + '/attempts', intakeToken)).json();
    assert.equal(task.outcome, 'passed');
    return verifyRefundReview(task, execution, expectation, runnerEnvironment, group);
  }
  assert.equal((await (await request(waiting, intakeToken)).json()).status, 'received');
  const firstReview = await runBranch(ready);
  const partial = await progress();
  assert.equal(partial.state, 'in_progress');
  assert.deepEqual(partial.items.map(({ state }) => state), ['approved', 'waiting']);
  assert.equal((await request(waiting + '/release', group.leader, workerRelease)).status, 409);
  const waitingInput = { expected_plan_version: plan.version, basis_reference: 'synthetic/approved-refund-v1', release: workerRelease };
  assert.equal((await request(waiting + '/waiting-release', group.leader, { ...waitingInput, expected_plan_version: plan.version + 1 })).status, 409);
  const readyNow = await request(waiting + '/waiting-release', group.leader, waitingInput);
  assert.equal(readyNow.status, 200, await readyNow.clone().text());
  const secondReview = await runBranch(waiting);
  const preview = await progress();
  assert.equal(preview.state, 'awaiting_acceptance');
  assert.equal(preview.document.schema_version, 2);
  assert.deepEqual(preview.items.map(({ review_id }) => review_id), [firstReview, secondReview]);
  assert.match(preview.report_digest, /^[0-9a-f]{64}$/);
  const decision = { expected_plan_version: plan.version, report_digest: preview.report_digest,
    disposition: { kind: 'archive', note: '验收两条独立复核证据后一次归档需求' } };
  assert.equal((await request(groupPath + '/decision', group.reviewer, decision)).status, 403);
  assert.equal((await request(groupPath + '/decision', group.acceptor, { ...decision, report_digest: digest('stale') })).status, 409);
  const result = await request(groupPath + '/decision', group.acceptor, decision);
  assert.equal(result.status, 200, await result.clone().text());
  const completed = await result.json();
  assert.equal(completed.state, 'done');
  assert.equal(completed.document.business_outcome, 'passed');
  assert.deepEqual((await progress()).document, completed.document);
  const outbox = await (await request('/v1/outbox?limit=100', intakeToken)).json();
  assert.equal(outbox.filter(({ task_id, kind }) => task_id === leader && kind === 'group_report_ready').length, 1);
  console.log('需求级交付：已就绪分支先跑，等待分支凭新依据放行，独立审核两次、需求只验收归档一次。');

  const repeatPath = leaderPath + '/group-repeat-plans';
  const firstDue = Math.floor(Date.now() / 1000) + 2;
  const groupSchedule = { report_digest: preview.report_digest, plan_key: 'grouped-refund-replay',
    first_due_at: firstDue, interval_seconds: 3600 };
  const scheduled = await request(repeatPath, group.acceptor, groupSchedule);
  assert.equal(scheduled.status, 201, await scheduled.clone().text());
  const schedule = await scheduled.json();
  assert.equal(schedule.members.length, 2);
  const replay = await request(repeatPath, group.acceptor, groupSchedule);
  assert.equal(replay.status, 200);
  assert.equal((await replay.json()).id, schedule.id);
  let due;
  for (let attempt = 0; attempt < 45; attempt += 1) {
    const listing = await request(repeatPath + '?latest=true&limit=1', group.acceptor);
    assert.equal(listing.status, 200);
    const [current] = await listing.json();
    const occurrences = current.members.map(({ occurrences }) => occurrences.find(({ due_at }) => due_at === firstDue));
    if (occurrences.every((entry) => entry?.repeat_task_id)) { due = occurrences; break; }
    await sleep(180);
  }
  assert.ok(due, 'both independent grouped repeat branches must be issued for the same time');
  for (const occurrence of due) {
    await execute(binary('runner'), ['dispatch-once'], { cwd: root, env: runnerEnvironment, timeout: 75_000, windowsHide: true });
    const [freshAttempt] = await (await request(`/v1/tasks/${occurrence.repeat_task_id}/attempts`, intakeToken)).json();
    assert.equal(freshAttempt.role_id, 'test-repeator');
    assert.equal(freshAttempt.outcome, 'passed');
  }
  assert.deepEqual((await progress()).document, completed.document);
  console.log('需求级独立重测：同一周期实跑两条原分支，保留原归档。');
}

async function planRefund(scenario, expectation, assets, runnerEnvironment) {
  const initiated = await request('/v1/tasks', intakeToken, {
    project_id: project, source: 'refund-smoke', external_id: `leader-${scenario}`,
    objective: '规划退款核验', role_id: 'test-leader',
  });
  assert.equal(initiated.status, 201);
  const leader = await initiated.json();
  const leaderPath = `/v1/tasks/${leader.id}`;
  const workerItem = {
    key: 'refund-observation',
    objective: '按核准记录核对退款回单',
    expectation: JSON.stringify({ scenario, ...expectation }),
    manifest: { digest: digest(JSON.stringify(assets)), assets },
  };
  const leaderRelease = await request(leaderPath + '/release', intakeToken, {
    ...release,
    expectation: JSON.stringify({ kind: 'leader_plan', disposition: 'ready', items: [workerItem] }),
  });
  assert.equal(leaderRelease.status, 200);
  await execute(binary('runner'), ['dispatch-once'], {
    cwd: root, env: runnerEnvironment, timeout: 15_000, windowsHide: true,
  });
  const [attempt] = await (await request(leaderPath + '/attempts', intakeToken)).json();
  assert.equal(attempt.role_id, 'test-leader');
  const proposal = { leader_attempt_id: attempt.id, proposal_digest: attempt.evidence[0].digest };
  const proposalRoute = leaderPath + '/plan/proposals';
  assert.equal((await request(proposalRoute, runnerToken, { ...proposal, expected_version: 0 })).status, 401);
  const proposed = await request(proposalRoute, planToken, { ...proposal, expected_version: 0 });
  assert.equal(proposed.status, 201);
  const beforeApproval = await proposed.json();
  assert.equal(beforeApproval.status, 'proposed');
  assert.ok(beforeApproval.items[0].worker_task_id == null);

  const approval = { ...proposal, expected_version: beforeApproval.version, note: '工程夹具批准退款核验' };
  const accepted = await request(leaderPath + '/plan/approval', planToken, approval);
  assert.equal(accepted.status, 200);
  const plan = await accepted.json();
  assert.equal(plan.status, 'accepted');
  assert.ok(Number.isSafeInteger(plan.items[0].worker_task_id));
  const repeated = await request(leaderPath + '/plan/approval', planToken, approval);
  assert.equal(repeated.status, 200);
  assert.equal((await repeated.json()).items[0].worker_task_id, plan.items[0].worker_task_id);
  return plan.items[0].worker_task_id;
}

async function verifyPeriodicRepeat(reviewId, task, attempt, runnerEnvironment, setRegression) {
  const firstDue = Math.floor(Date.now() / 1000) + 2;
  const createPath = `/v1/reviews/${reviewId}/repeat-plans`;
  const repeatPlan = { plan_key: 'periodic-engineering', first_due_at: firstDue, interval_seconds: 3600 };
  const planResponse = await request(createPath, acceptanceToken, repeatPlan);
  assert.equal(planResponse.status, 201);
  const plan = await planResponse.json();
  assert.equal(plan.source_task_id, task.id);
  assert.equal(plan.source_attempt_id, attempt.id);
  const duplicate = await request(createPath, acceptanceToken, repeatPlan);
  assert.equal(duplicate.status, 200);
  assert.equal((await duplicate.json()).id, plan.id);

  const occurrencePath = `/v1/repeat-plans/${plan.id}/occurrences`;
  let occurrences = [];
  for (let elapsed = 0; elapsed < 8_000 && occurrences.length === 0; elapsed += 250) {
    await sleep(250);
    const response = await request(occurrencePath, acceptanceToken);
    assert.equal(response.status, 200);
    occurrences = await response.json();
  }
  assert.equal(occurrences.length, 1);
  const [occurrence] = occurrences;
  assert.equal(occurrence.due_at, firstDue);
  assert.equal(occurrence.task_status, 'ready');
  assert.equal(occurrence.task_outcome, null);
  const repeatPath = `/v1/tasks/${occurrence.repeat_task_id}`;
  assert.notEqual(occurrence.repeat_task_id, task.id);
  assert.equal((await request(repeatPath + '/release', intakeToken, release)).status, 409);
  const qualityPath = `/v1/tasks/${task.id}/repeat-quality`;
  const plannedQuality = await (await request(qualityPath, acceptanceToken)).json();
  assert.equal(plannedQuality.current_outcome, 'passed');
  assert.equal(plannedQuality.latest_replay, null);
  setRegression(true);
  try {
    await execute(binary('runner'), ['dispatch-once'], {
      cwd: root, env: runnerEnvironment, timeout: 75_000, windowsHide: true,
    });
  } finally {
    setRegression(false);
  }
  const [repeatAttempt] = await (await request(repeatPath + '/attempts', intakeToken)).json();
  assert.equal(repeatAttempt.role_id, 'test-repeator');
  assert.notEqual(repeatAttempt.workspace_id, attempt.workspace_id);
  assert.equal(repeatAttempt.manifest.digest, attempt.manifest.digest);
  const record = JSON.parse(await readFile(
    join(evidence, String(repeatAttempt.id), repeatAttempt.evidence[0].reference), 'utf8',
  ));
  assert.deepEqual(record.repeat_context, {
    source_task_id: task.id, source_attempt_id: attempt.id, period_due_at: firstDue,
  });
  assert.equal(record.execution_kind, 'controlled_refund_repeat');
  assert.equal(record.observations.web.record.build_id, 'refund-fixture-v2');
  assert.equal(record.observations.api.record.build_id, 'refund-fixture-v2');
  const completed = await (await request(occurrencePath, acceptanceToken)).json();
  assert.equal(completed.length, 1);
  assert.equal(completed[0].task_outcome, 'failed');
  const quality = await (await request(qualityPath, acceptanceToken)).json();
  assert.equal(quality.original_outcome, 'passed');
  assert.equal(quality.current_outcome, 'failed');
  assert.equal(quality.latest_replay.attempt_id, repeatAttempt.id);
  assert.equal((await (await request(`/v1/tasks/${task.id}`, intakeToken)).json()).outcome, 'passed');
  assert.equal((await request(`/v1/repeat-plans/${plan.id}/retirement`, acceptanceToken, {})).status, 200);
  console.log('周期独立重测：原清单在构建 v2 检出回归，当前质量为失败，原通过结论可追溯。');
}

async function verifySharedAsset(origin, observer, asset, expectation, runnerEnvironment) {
  const catalog = '/v1/asset-catalog';
  const targetProject = 'shared-asset-target';
  const ungrantedProject = 'shared-asset-ungranted';
  const tokens = new Map([project, targetProject, ungrantedProject].map((key) => [key, randomUUID()]));
  for (const [projectId, accessToken] of tokens) {
    assert.equal((await request(catalog + '/projects', intakeToken, {
      organization_id: 'refund-smoke-organization', project_id: projectId, access_token: accessToken,
    })).status, 201);
  }
  const shared = { ...asset, version: 'org-fixture-1' };
  const registered = await request(catalog + '/revisions', intakeToken, {
    source_project_id: project, asset_id: shared.id, version: shared.version, digest: shared.digest,
    source_attempt_id: origin.id, source_evidence_digest: origin.evidence[0].digest,
    applicable_scope: 'Synthetic refund fixtures', content: observer.toString('utf8'),
  });
  assert.equal(registered.status, 201);
  const { id } = await registered.json();
  const revision = `${catalog}/revisions/${id}`;
  const grant = { target_project_id: targetProject, authorization_reference: 'fixture-grant' };
  assert.equal((await request(revision + '/publish', intakeToken, grant)).status, 409);
  assert.equal((await request(revision + '/validate', intakeToken, { reference: 'fixture-redaction-reviewed' })).status, 200);
  assert.equal((await request(revision + '/publish', intakeToken, grant)).status, 201);
  const target = `${catalog}/projects/${targetProject}/revisions/${id}`;
  const ungranted = `${catalog}/projects/${ungrantedProject}/revisions/${id}/content`;
  assert.equal((await request(ungranted, tokens.get(ungrantedProject))).status, 404);
  assert.equal((await request(target + '/verify', tokens.get(targetProject), {
    applicable: true, reference: 'fixture-applicability-observed',
  })).status, 201);
  const published = await (await request(target + '/content', tokens.get(targetProject))).json();
  assert.equal(published.digest, shared.digest);
  assert.equal(digest(published.content), shared.digest);
  const targetCache = join(directory, 'org-target-assets');
  await mkdir(targetCache);
  await writeFile(join(targetCache, shared.digest), published.content);

  const fixed = { expectation: JSON.stringify({ scenario: 'normal', ...expectation }),
    manifest: { digest: digest(JSON.stringify([shared])), assets: [shared] } };
  async function createTargetTask(key) {
    const created = await request('/v1/tasks', intakeToken, {
      project_id: targetProject, source: 'asset-share-smoke', external_id: key, objective: '核验跨项目资产使用',
    });
    assert.equal(created.status, 201);
    return `/v1/tasks/${(await created.json()).id}`;
  }
  const targetTask = await createTargetTask('selected');
  assert.equal((await request(targetTask + '/release', intakeToken, fixed)).status, 409);
  const selected = await request(target + '/select', tokens.get(targetProject), {
    selection_key: 'fixture-asset-target-use',
  });
  assert.equal(selected.status, 201);
  const selectionId = (await selected.json()).id;
  assert.equal((await request(targetTask + '/release', intakeToken, fixed)).status, 200);
  await execute(binary('runner'), ['refund-once'], {
    cwd: root, env: { ...runnerEnvironment, RUNNER_ASSET_DIR: targetCache },
    timeout: 75_000, windowsHide: true,
  });
  const [assetAttempt] = await (await request(targetTask + '/attempts', intakeToken)).json();
  assert.deepEqual(assetAttempt.manifest.assets, [shared]);
  const report = JSON.parse(await readFile(join(
    evidence, String(assetAttempt.id), assetAttempt.evidence[0].reference,
  ), 'utf8'));
  assert.deepEqual(report.verified_assets, [shared]);
  assert.equal(report.project_id, targetProject);
  assert.equal(report.outcome, 'passed');
  const pendingTask = await createTargetTask('withdrawn');
  assert.equal((await request(pendingTask + '/release', intakeToken, fixed)).status, 200);
  assert.equal((await request(revision + '/withdraw', intakeToken, { reason: 'fixture publication revoked' })).status, 200);
  assert.equal((await request(target + '/content', tokens.get(targetProject))).status, 404);
  assert.equal((await (await request(pendingTask, intakeToken)).json()).status, 'blocked');
  assert.equal((await request('/v1/claims', runnerToken, { runner_id: 'shared-asset-revocation' })).status, 204);
  const historyPath = `${catalog}/projects/${targetProject}/selections/${selectionId}`;
  assert.equal((await (await request(historyPath, tokens.get(targetProject))).json()).currently_available, false);
  assert.deepEqual((await (await request(targetTask + '/attempts', intakeToken)).json())[0].manifest.assets, [shared]);
  console.log('组织级资产：A 发布、B 下载并实际装载、C 无授权拒绝；撤回阻断后续读写，B 历史可查。');
}

async function verifyAssetExtraction(reviewId, sourceAttempt, runnerEnvironment) {
  const path = `/v1/reviews/${reviewId}/asset-tasks`;
  const payload = {
    request_key: 'refund-candidate-1', asset_id: 'refund-extracted-expectation', version: '1.0.0',
    applicable_scope: 'Synthetic refund fixtures', source_evidence_digest: sourceAttempt.evidence[0].digest,
  };
  assert.equal((await request(path, runnerToken, payload)).status, 401);
  const response = await request(path, intakeToken, payload);
  assert.equal(response.status, 201, await response.clone().text());
  const asset = await response.json();
  const replay = await request(path, intakeToken, payload);
  assert.equal(replay.status, 200);
  assert.equal((await replay.json()).id, asset.id);
  await execute(binary('runner'), ['dispatch-once'], {
    cwd: root, env: runnerEnvironment, timeout: 20_000, windowsHide: true,
  });
  const extracted = await (await request(`/v1/asset-tasks/${asset.id}`, intakeToken)).json();
  assert.equal(extracted.candidate_status, 'pending_review');
  assert.equal(extracted.source_attempt_id, sourceAttempt.id);
  assert.notEqual(extracted.candidate_evidence_digest, sourceAttempt.evidence[0].digest);
  const [attempt] = await (await request(`/v1/tasks/${asset.task_id}/attempts`, intakeToken)).json();
  assert.equal(attempt.role_id, 'test-asset');
  assert.notEqual(attempt.workspace_id, sourceAttempt.workspace_id);
  assert.equal(attempt.id, extracted.candidate_attempt_id);
  assert.equal((await request(`/v1/asset-catalog/revisions/${extracted.catalog_revision_id}/publish`, intakeToken, {
    target_project_id: 'shared-asset-target', authorization_reference: 'fixture-early-publish',
  })).status, 409);
  console.log('资产提取：独立角色读取冻结证据，生成待复核候选，不允许提前发布。');
}

async function verifyBusinessIntegration(expectation, assets, runnerEnvironment) {
  const binding = {
    project_id: project, tapd_workspace_id: 'refund-demo', document_folder_id: 'refund-docs',
    panel_id: 'refund-panel', namespace: 'refund-smoke',
  };
  const writes = [];
  const receipts = new Map();
  const provider = {
    readStory: async (workspace_id, story_id) => ({ synthetic: true, workspace_id, story_id, title: '合成退款回单核验' }),
    write: async (kind, operation_id, payload) => {
      writes.push({ kind, operation_id, payload });
      const receipt = { operation_id, state: 'delivered', external_reference: `fixture-${kind}` };
      receipts.set(operation_id, receipt);
      if (kind === 'document') throw new Error('fixture document response lost after commit');
      return receipt;
    },
    lookup: async (_kind, operationId) => receipts.get(operationId),
  };
  const adapter = new BusinessFixtureAdapter({
    binding, provider, coordinator: localCoordinator({ baseUrl, intakeToken, deliveryToken }),
  });
  const original = await adapter.importStory('DEMO-42');
  assert.equal((await adapter.importStory('DEMO-42')).id, original.id);
  const taskPath = `/v1/tasks/${original.id}`;
  const rolePack = [];
  for (const [kind, content] of Object.entries({
    agents: '# Synthetic refund worker',
    skill: '# Compare the authorized fixture with the observed receipt',
    hook: 'Disabled hook fixture. Kept as text for provenance.',
    rules: 'Keep all observations within the synthetic fixture scope.',
    knowledge: '# Synthetic refund fixture v1',
  })) {
    const asset = { id: `refund-${kind}`, version: '1.0.0', digest: digest(content), kind };
    await writeFile(join(runnerEnvironment.RUNNER_ASSET_DIR, asset.digest), content);
    rolePack.push(asset);
  }
  const incomplete = [...assets, rolePack[0]];
  assert.equal((await request(taskPath + '/release', intakeToken, {
    expectation: JSON.stringify({ scenario: 'normal', ...expectation }),
    manifest: { digest: digest(JSON.stringify(incomplete)), assets: incomplete },
  })).status, 400);
  const packedAssets = [...assets, ...rolePack];
  assert.equal((await request(taskPath + '/release', intakeToken, {
    expectation: JSON.stringify({ scenario: 'normal', ...expectation }),
    manifest: { digest: digest(JSON.stringify(packedAssets)), assets: packedAssets },
  })).status, 200);
  let receiptPath;
  if (localCodexTrial) {
    const artifacts = join(root, 'artifacts');
    await mkdir(artifacts, { recursive: true });
    const name = localCodexTrial === '1' ? 'codex-local-dev-smoke.json' : `codex-local-dev-smoke-${localCodexTrial}.json`;
    receiptPath = join(artifacts, name);
    await writeFile(receiptPath, `${JSON.stringify({ trial: Number(localCodexTrial), status: 'reserved' })}\n`, { flag: 'wx' });
  }
  const environment = receiptPath ? { ...runnerEnvironment, RUNNER_CODEX_MODE: 'local-dev',
    RUNNER_CODEX_INTERRUPT_SMOKE: interruptLocalCodex ? '1' : '0' } : runnerEnvironment;
  await execute(binary('runner'), ['dispatch-once'], { cwd: root, env: environment, timeout: 80_000, windowsHide: true });
  const task = await (await request(taskPath, intakeToken)).json();
  const [attempt] = await (await request(taskPath + '/attempts', intakeToken)).json();
  assert.equal(task.outcome, 'passed');
  const { integrity_digest, ...envelope } = attempt.manifest.envelope;
  assert.equal(integrity_digest, digest(JSON.stringify(envelope)));
  assert.equal(envelope.project_id, project);
  assert.equal(envelope.task_id, task.id);
  assert.equal(envelope.attempt_id, attempt.id);
  assert.equal(envelope.generation, attempt.generation);
  assert.equal(envelope.role_id, 'test-worker');
  const loaded = attempt.load_provenance;
  assert.equal(loaded.length, rolePack.length);
  assert.deepEqual(loaded.map(({ id, version, digest, kind }) => ({ id, version, digest, kind })), rolePack);
  assert.equal(loaded[0].path, 'roles/test-worker/AGENTS.md');
  assert.equal(loaded.find(({ kind }) => kind === 'hook').disposition, 'verified_disabled');
  if (receiptPath) {
    const result = JSON.parse(await readFile(join(evidence, String(attempt.id), attempt.evidence[0].reference), 'utf8'));
    const analysis = result.observations.codex_analysis;
    const receipt = {
      schema_version: 1, trial: Number(localCodexTrial), mode: analysis.mode, status: analysis.status, reason: analysis.reason,
      model_calls_performed: analysis.model_calls_performed, advisory_only: analysis.advisory_only,
      business_outcome: task.outcome, ...analysis.receipt,
    };
    await writeFile(receiptPath, `${JSON.stringify(receipt, null, 2)}\n`);
    console.log(`Codex 本机单轮回执 ${JSON.stringify(receipt)}`);
    assert.equal(analysis.status, interruptLocalCodex ? 'interrupted' : 'completed');
    if (interruptLocalCodex) {
      assert.equal(analysis.receipt.interrupt_requested, true);
      assert.equal(analysis.receipt.interrupt_acknowledged, true);
      assert.equal(analysis.receipt.turn_status, 'interrupted');
    } else {
      assert.equal(analysis.model_calls_performed, true);
    }
    assert.equal(analysis.receipt.process_exit_confirmed, true);
  }
  const reviewId = await verifyRefundReview(task, attempt, expectation, runnerEnvironment);
  const report = await (await request(`/v1/reviews/${reviewId}/report`, acceptanceToken)).json();
  assert.equal(report.source_external_id, 'tapd:story:refund-demo:DEMO-42');
  assert.deepEqual(report.worker.load_provenance, loaded);
  assert.deepEqual(report.worker.manifest_envelope, attempt.manifest.envelope);
  const deliveries = await adapter.registerReport(report);
  const unsafeRead = `/v1/outbox/${report.outbox_event_id}/report?delivery_id=${deliveries[0].id}&generation=0`;
  assert.equal((await request(unsafeRead, deliveryToken)).status, 404);
  assert.equal((await request(unsafeRead, intakeToken)).status, 401);
  assert.equal((await adapter.dispatchQueue('tapd')).results[0].state, 'waiting_document');
  const dispatch = await adapter.dispatchQueue('dingtalk');
  const unknown = dispatch.results.find(({ state }) => state === 'unknown');
  assert.ok(unknown, JSON.stringify(dispatch));
  assert.deepEqual(writes.map(({ kind }) => kind), ['document']);
  assert.equal((await adapter.reconcileDelivery(unknown.id)).state, 'delivered');
  await adapter.dispatchQueue('dingtalk');
  await adapter.dispatchQueue('tapd');
  assert.deepEqual(writes.map(({ kind }) => kind), ['document', 'panel', 'tapd']);
  for (const delivery of deliveries) {
    assert.equal((await (await request(`/v1/deliveries/${delivery.id}`, intakeToken)).json()).state, 'delivered');
  }
  assert.equal((await request(unsafeRead, deliveryToken)).status, 404);
  console.log('合成 TAPD 至归档报告：Rust 协调端验证领取围栏，文档丢回执后对账，再写面板和 TAPD。');
}

async function verifyRefundSample() {
  const { createRefundServer } = await import('../examples/refund/server.mjs');
  const approved = JSON.parse(await readFile(
    join(root, 'examples', 'refund', 'acceptance', 'expected-outcomes.json'), 'utf8',
  ));
  const observerPath = join(root, 'scripts', 'observe-refund.mjs');
  const observer = await readFile(observerPath);
  const assetDir = join(directory, 'assets');
  const assets = [{ id: 'refund-web-observer', version: '1.0.0', digest: digest(observer) }];
  await mkdir(assetDir);
  await writeFile(join(assetDir, assets[0].digest), observer);

  let regressed = false;
  let sharedOrigin;
  let sharedReview;
  const sample = createRefundServer({ regressionEnabled: () => regressed });
  await new Promise((resolve, reject) => {
    sample.once('error', reject);
    sample.listen(0, '127.0.0.1', resolve);
  });
  try {
    const refundOrigin = `http://127.0.0.1:${sample.address().port}`;
    const seenWorkspaces = new Set();
    const runnerEnvironment = {
      ...process.env,
      COORDINATOR_URL: baseUrl,
      COORDINATOR_RUNNER_TOKEN: runnerToken,
      RUNNER_ID: 'refund-smoke-runner',
      RUNNER_DATA_DIR: join(directory, 'refund-runner'),
      RUNNER_ASSET_DIR: assetDir,
      RUNNER_CODEX_MODE: 'simulated',
      REFUND_SAMPLE_ORIGIN: refundOrigin,
      REFUND_WEB_OBSERVER: observerPath,
    };
    delete runnerEnvironment.RUNNER_CODEX_MODEL;
    delete runnerEnvironment.RUNNER_CODEX_INTERRUPT_SMOKE;
    delete runnerEnvironment.RUNNER_EVIDENCE_DIR;
    delete runnerEnvironment.RUNNER_ROLE_IDS;
    for (const [scenario, result] of Object.entries(approved.expected_outcomes)) {
      const { refund_id, order_id, approved_refund } = approved.business_reference;
      const id = await planRefund(scenario, { refund_id, order_id, ...approved_refund }, assets, runnerEnvironment);
      const taskPath = `/v1/tasks/${id}`;
      try {
        await execute(binary('runner'), ['dispatch-once'], {
          cwd: root, env: runnerEnvironment, timeout: 75_000, windowsHide: true,
        });
      } catch (error) {
        throw new Error(`退款样例 ${scenario} 执行失败：${error.stderr?.trim() || error.message}`, { cause: error });
      }
      const task = await (await request(taskPath, intakeToken)).json();
      assert.equal(task.status, 'submitted');
      assert.equal(task.outcome, result, scenario);
      const history = await (await request(taskPath + '/attempts', intakeToken)).json();
      const [attempt] = history;
      assert.equal(history.length, 1);
      assert.ok(attempt.evidence.length > 0, scenario);
      assert.equal(attempt.role_id, 'test-worker');
      assert.match(attempt.workspace_id, /^attempt-\d+-\d+-/);
      assert.ok(!seenWorkspaces.has(attempt.workspace_id));
      seenWorkspaces.add(attempt.workspace_id);
      for (const entry of attempt.evidence) {
        const bytes = await readFile(join(evidence, String(attempt.id), entry.reference));
        assert.equal(digest(bytes), entry.digest);
        const captured = JSON.parse(bytes);
        assert.equal(captured.execution_kind, 'controlled_refund');
        assert.equal(captured.role_id, attempt.role_id);
        assert.equal(captured.workspace_id, attempt.workspace_id);
        assert.equal(captured.manifest_digest, digest(JSON.stringify(assets)));
        assert.equal(captured.observations.browser_observer_digest, assets[0].digest);
        assert.equal(captured.outcome, result);
        const { api, web, codex_analysis } = captured.observations;
        assert.equal(api.state, 'observed');
        assert.equal(web.state, 'observed');
        assert.deepEqual(api.record, web.record);
        assert.equal(api.record.refund_id, refund_id);
        assert.equal(api.record.order_id, order_id);
        assert.equal(api.record.build_id, 'refund-fixture-v1');
        if (result === 'passed') assert.deepEqual(api.record.receipt, approved_refund);
        if (result === 'failed') assert.notDeepEqual(api.record.receipt, approved_refund);
        if (result === 'inconclusive') assert.equal(api.record.receipt, null);
        assert.equal(codex_analysis.mode, 'simulated');
        assert.equal(codex_analysis.model_calls_performed, false);
        assert.match(codex_analysis.output, /refund passes/i);
      }
      const completedReviewId = await verifyRefundReview(task, attempt, {
        refund_id, order_id, ...approved_refund,
      }, runnerEnvironment);
      if (scenario === 'normal') await verifyPeriodicRepeat(
        completedReviewId, task, attempt, runnerEnvironment, (value) => { regressed = value; },
      );
      if (scenario === 'normal') {
        sharedOrigin = attempt;
        sharedReview = completedReviewId;
      }
      console.log(`退款样例 ${scenario}：${task.outcome}，证据记入尝试 ${attempt.id}`);
    }
    const invalidIntake = await request('/v1/tasks', intakeToken, {
      project_id: project,
      source: 'refund-smoke',
      external_id: 'observer-missing',
      objective: '验证必需浏览器资产缺失时的阻断',
    });
    assert.equal(invalidIntake.status, 201);
    const invalidPath = `/v1/tasks/${(await invalidIntake.json()).id}`;
    const { refund_id, order_id, approved_refund } = approved.business_reference;
    assert.equal((await request(invalidPath + '/release', intakeToken, {
      ...release, expectation: JSON.stringify({
        scenario: 'normal', refund_id, order_id, ...approved_refund,
      }),
    })).status, 200);
    await assert.rejects(execute(binary('runner'), ['refund-once'], {
      cwd: root, env: runnerEnvironment, timeout: 10_000, windowsHide: true,
    }), (error) => error.code === 1 && error.stderr.includes('refund-web-observer'));
    const invalidTask = await (await request(invalidPath, intakeToken)).json();
    assert.equal(invalidTask.status, 'blocked');
    assert.equal(invalidTask.outcome, undefined);
    console.log('缺少必需浏览器资产：装载阻断，无业务结论。');
    const { refund_id: sourceRefund, order_id: sourceOrder, approved_refund: sourceExpected } = approved.business_reference;
    await verifyGroupedDelivery({ refund_id: sourceRefund, order_id: sourceOrder, ...sourceExpected }, assets, runnerEnvironment);
    await verifyBusinessIntegration({ refund_id: sourceRefund, order_id: sourceOrder, ...sourceExpected },
      assets, runnerEnvironment);
    await verifySharedAsset(sharedOrigin, observer, assets[0], {
      refund_id: sourceRefund, order_id: sourceOrder, ...sourceExpected,
    }, runnerEnvironment);
    await verifyAssetExtraction(sharedReview, sharedOrigin, runnerEnvironment);
    await verifyAssetWithdrawal([{
      id: 'ordinary-withdrawal-fixture', version: '1.0',
      digest: digest('ordinary withdrawal fixture independent of the published asset'),
    }]);
  } finally {
    await new Promise((resolve, reject) => sample.close((error) => error ? reject(error) : resolve()));
  }
}

try {
  await startCoordinator();
  const acknowledgements = [];
  const bindings = parseBindings(JSON.stringify([{
    corpId: 'smoke-corp', conversationId: 'smoke-conversation', projectId: project,
    senderStaffIds: ['smoke-user'], intakeRole: 'test-worker',
  }]));
  const callback = streamCallback({
    bindings,
    submit: coordinatorSubmission({ baseUrl, token: intakeToken }),
    ack: (_, result) => acknowledgements.push(result),
    onIssue: (issue) => assert.fail(issue),
  });
  for (const [delivery, objective] of [['first', '核对退款状态'], ['replay', '核对退款状态'], ['conflict', '变更原目标']]) {
    await callback({
      type: 'CALLBACK',
      headers: { topic: robotTopic, messageId: delivery },
      data: JSON.stringify({
        chatbotCorpId: 'smoke-corp', senderCorpId: 'smoke-corp',
        conversationId: 'smoke-conversation', senderStaffId: 'smoke-user',
        msgId: 'smoke-message', msgtype: 'text', text: { content: `/test ${objective}` },
      }),
    });
  }
  const [first, replay, conflict] = acknowledgements;
  assert.equal(first?.status, 'accepted');
  assert.equal(first.workbench_path, `/workbench?task=${first.task_id}`);
  assert.deepEqual(replay, first);
  assert.equal(conflict?.status, 'conflict');
  const taskPath = `/v1/tasks/${first.task_id}`;
  assert.equal((await request(taskPath, runnerToken)).status, 401);
  assert.equal((await request(`${taskPath}/release`, intakeToken, release)).status, 200);

  await execute(binary('runner'), ['once'], {
    cwd: root,
    env: {
      ...process.env, COORDINATOR_URL: baseUrl, COORDINATOR_RUNNER_TOKEN: runnerToken,
      RUNNER_ID: 'smoke-runner', RUNNER_DATA_DIR: join(directory, 'runner'),
      RUNNER_EVIDENCE_DIR: evidence,
    },
    timeout: 20_000,
    windowsHide: true,
  });
  const submitted = await (await request(taskPath, intakeToken)).json();
  assert.equal(submitted.status, 'submitted');
  assert.equal(submitted.outcome, 'inconclusive');
  const [attempt] = await readdir(evidence);
  const [stored] = await readdir(join(evidence, attempt));
  assert.equal(stored, digest(await readFile(join(evidence, attempt, stored))) + '.json');

  await stopCoordinator();
  await startCoordinator();
  assert.deepEqual(await (await request(taskPath, intakeToken)).json(), submitted);
  const outboxResponse = await request('/v1/outbox?after=0&limit=10', intakeToken);
  assert.equal(outboxResponse.status, 200);
  const outbox = await outboxResponse.json();
  assert.deepEqual(outbox.map(({ kind }) => kind), ['received', 'submitted']);
  assert.ok(outbox.every(({ task_id, project_id, status }) => (
    task_id === first.task_id && project_id === project && status === 'pending'
  )));
  await verifyDelivery(outbox[1].id, taskPath, submitted);

  const another = await request('/v1/tasks', intakeToken, {
    project_id: project, source: 'smoke', external_id: 'claim-race', objective: '验证竞争领取',
  });
  assert.equal(another.status, 201);
  const { id } = await another.json();
  assert.equal((await request(`/v1/tasks/${id}/release`, intakeToken, release)).status, 200);
  const claims = await Promise.all(['race-one', 'race-two'].map(
    (runner_id) => request('/v1/claims', runnerToken, { runner_id }),
  ));
  assert.deepEqual(claims.map((result) => result.status).sort(), [200, 204]);
  const active = await claims.find((result) => result.status === 200).json();
  const fence = {
    runner_id: claims[0].status === 200 ? 'race-one' : 'race-two',
    generation: active.generation,
  };
  const attemptPath = `/v1/attempts/${active.attempt_id}`;
  assert.equal((await request(attemptPath + '/loaded', runnerToken, {
    ...fence, manifest_digest: release.manifest.digest, assets: [],
  })).status, 204);
  assert.equal((await request(attemptPath + '/start', runnerToken, fence)).status, 204);
  const revoked = await (await request(`/v1/tasks/${id}/revoke`, intakeToken, {
    attempt_id: active.attempt_id,
  })).json();
  assert.equal(revoked.status, 'stop_pending');
  assert.equal((await request(attemptPath + '/renew', runnerToken, fence)).status, 409);
  assert.equal((await request('/v1/claims', runnerToken, { runner_id: 'replacement' })).status, 204);
  assert.equal((await request(attemptPath + '/stop-confirmed', inspectorToken, {
    ...fence,
    inspector_id: 'smoke-inspector-fixture',
    observed_at: Math.floor(Date.now() / 1000),
    observation: '协议夹具未启动任何业务进程',
  })).status, 204);
  const requeued = await (await request(`/v1/tasks/${id}/requeue`, intakeToken, {
    attempt_id: active.attempt_id,
    reconciliation_reference: 'smoke-fixture/no-external-operation',
    side_effects_confirmed: true,
  })).json();
  assert.equal(requeued.status, 'ready');
  const replacement = await (await request('/v1/claims', runnerToken, { runner_id: 'replacement' })).json();
  assert.equal(replacement.task_id, id);
  assert.ok(replacement.generation > active.generation);
  assert.equal((await request(`/v1/tasks/${id}/revoke`, intakeToken, {
    attempt_id: active.attempt_id,
  })).status, 409);
  console.log('协议冒烟通过：钉钉回调夹具、受理重送与冲突、鉴权、放行、Runner 证据、重启恢复、竞争领取、撤权和模拟停跑回执。业务结论为 inconclusive。');
  await verifyRoleDispatch();
  await verifyToolBroker();
  if (process.argv.includes('--refund')) await verifyRefundSample();
} finally {
  await stopCoordinator();
  await rm(directory, { recursive: true, force: true, maxRetries: 2 });
}
