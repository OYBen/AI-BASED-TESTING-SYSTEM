import { execFile, spawn } from 'node:child_process';
import { createHash, randomUUID } from 'node:crypto';
import { access, copyFile, mkdir, mkdtemp, readFile, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { join } from 'node:path';
import { createInterface } from 'node:readline';
import { fileURLToPath } from 'node:url';
import { promisify } from 'node:util';
import { chromium } from 'playwright-core';
import { createRefundServer } from '../refund/server.mjs';

const execute = promisify(execFile);
const root = fileURLToPath(new URL('../../', import.meta.url));
const artifacts = join(root, 'artifacts');
const build = join(artifacts, 'walkthrough-build');
const directory = join(artifacts, 'walkthrough-sessions');
const baseEnvironment = Object.fromEntries(Object.entries(process.env).filter(([name]) =>
  !/^(COORDINATOR|RUNNER|REFUND)_/i.test(name),
));
const suffix = process.platform === 'win32' ? '.exe' : '';
const digest = bytes => createHash('sha256').update(bytes).digest('hex');
const taskPath = id => '/v1/tasks/' + id;
const credentials = Object.fromEntries(['intake', 'runner', 'admin', 'leader', 'reviewer', 'acceptor']
  .map(role => [role, randomUUID()]));

await access(chromium.executablePath()).catch(() => {
  throw new Error('本机缺少 Chromium。请先运行 npx playwright-core install chromium。');
});
console.log('正在准备本机协调端和 Runner。');
try {
  await execute('cargo', ['build', '--locked', '-p', 'coordinator', '-p', 'runner'], {
    cwd: root, env: { ...baseEnvironment, CARGO_TARGET_DIR: build }, maxBuffer: 4 * 1024 * 1024,
  });
} catch (error) {
  throw new Error('构建协调端与 Runner 失败。\n' + (error.stderr || error.message));
}
await mkdir(directory, { recursive: true });
const session = await mkdtemp(join(directory, 'session-'));
const assets = join(session, 'assets');
await mkdir(assets);
const binary = name => join(session, name + suffix);
const binaries = process.platform === 'win32'
  ? ['coordinator', 'runner', 'runner-inspector']
  : ['coordinator', 'runner'];
for (const name of binaries) {
  await copyFile(join(build, 'debug', name + suffix), binary(name));
}
const observer = join(root, 'scripts', 'observe-refund.mjs');
const asset = { id: 'refund-web-observer', version: '1.0.0', digest: digest(await readFile(observer)) };
await copyFile(observer, join(assets, asset.digest));
const empty = { digest: digest('[]'), assets: [] };
const fixture = JSON.parse(await readFile(new URL('../refund/acceptance/expected-outcomes.json', import.meta.url), 'utf8'));
const { refund_id, order_id, approved_refund } = fixture.business_reference;
const expected = { refund_id, order_id, ...approved_refund };
const testRelease = {
  expectation: JSON.stringify({ scenario: 'normal', ...expected }),
  manifest: { digest: digest(JSON.stringify([asset])), assets: [asset] },
};
const environment = {
  ...baseEnvironment, COORDINATOR_ADDR: '127.0.0.1:0', COORDINATOR_LISTEN_SCOPE: 'loopback',
  COORDINATOR_DB: join(session, 'walkthrough.sqlite'), COORDINATOR_EVIDENCE_DIR: join(session, 'evidence'),
  COORDINATOR_ENABLE_WORKBENCH: '1', COORDINATOR_WORKBENCH_ENGINEERING: '1', COORDINATOR_HUMAN_AUTH_MODE: 'project-required',
  COORDINATOR_HUMAN_ADMIN_TOKEN: credentials.admin, COORDINATOR_INTAKE_TOKEN: credentials.intake,
  COORDINATOR_RUNNER_AUTH_MODE: 'local-fixture', COORDINATOR_RUNNER_TOKEN: credentials.runner,
};
const coordinator = spawn(binary('coordinator'), [], {
  cwd: root, env: environment, stdio: ['ignore', 'pipe', 'inherit'], windowsHide: true,
});
const refund = createRefundServer();
let ui;
let runningRunner;
function close() {
  ui?.close();
  refund.close();
  runningRunner?.kill();
  if (coordinator.exitCode === null) coordinator.kill();
}
process.once('SIGINT', close);
process.once('SIGTERM', close);
coordinator.once('exit', close);

try {
  const base = await coordinatorOrigin();
  const refundOrigin = await listen(refund);
  const project = 'walkthrough-fixture';
  for (const role of ['leader', 'reviewer', 'acceptor']) {
    await api('/v1/human-auth/projects/' + project + '/credentials', 'admin', {
      actor_id: 'walkthrough-' + role, role, token_sha256: digest(credentials[role]),
    });
  }
  const page = await readFile(new URL('./walkthrough.html', import.meta.url));
  const flow = { stage: 0, phase: 'ready', branches: [], note: null, checks: {}, id: null };
  const externalId = randomUUID();
  const attempts = id => api(taskPath(id) + '/attempts', 'intake');
  const delivery = () => api(taskPath(flow.id) + '/group-delivery', 'acceptor');
  const branch = key => flow.branches.find(item => item.key === key);

  const steps = [
    async () => {
      const task = await api('/v1/tasks', 'intake', {
        project_id: project, source: 'walkthrough-fixture', external_id: externalId,
        objective: '核验合成退款回单并演示按条目放行', role_id: 'test-leader',
      });
      flow.id = task.id;
      const initial = await plan(task.id, task.id, 0, {
        disposition: 'needs_clarification', wait_reason: 'missing_target',
        question: '哪个本机样例构建可用于观察退款回单？', items: [],
      });
      const clarified = await api(taskPath(task.id) + '/plan/clarifications', 'leader', {
        expected_version: initial.version, reply_key: 'fixture-confirm-observation-target',
        decision: {
          kind: 'provide_basis', basis_reference: 'fixture/approved-refund-target-v1',
          note: '允许在本机受控退款样例观察回单。',
        },
      });
      flow.previousVersion = initial.version;
      flow.plan = await plan(task.id, clarified.followup_leader_task_id, initial.version, {
        disposition: 'ready',
        items: [
          { key: 'A', objective: '等待本机演练确认条目 A 的退款依据', expectation: '',
            manifest: empty, wait_reason: 'missing_expectation' },
          { key: 'B', objective: '核对已给出预期的条目 B 退款回单', ...testRelease },
        ],
      });
    },
    async () => {
      const approved = await api(taskPath(flow.id) + '/plan/approval', 'leader', {
        expected_version: flow.plan.version, leader_attempt_id: flow.plan.leader_attempt_id,
        proposal_digest: flow.plan.proposal_digest, demand_delivery: true,
        note: '按条目条件安排执行，整单只验收一次。',
      });
      flow.branches = approved.items.map(({ key, worker_task_id }) => ({ key, id: worker_task_id }));
      if (!branch('A') || !branch('B')) throw new Error('未取得两条计划工作项。');
      await executeAndReview(branch('B').id);
      const [group, waitingAttempts] = await Promise.all([delivery(), attempts(branch('A').id)]);
      if (group.state !== 'in_progress' || group.can_archive || group.items.find(item => item.item_key === 'B')?.state !== 'approved'
          || group.items.find(item => item.item_key === 'A')?.state !== 'waiting' || waitingAttempts.length !== 0) {
        throw new Error('未核实 B 已复核、A 仍等待且报告未达到验收条件。');
      }
    },
    async () => {
      const waiting = branch('A');
      const path = taskPath(waiting.id) + '/waiting-release';
      const basis = {
        expected_plan_version: flow.plan.version, basis_reference: 'fixture/approved-refund-assertion-v2',
        release: testRelease,
      };
      const stale = await http(path, 'leader', { ...basis, expected_plan_version: flow.previousVersion });
      await stale.body?.cancel();
      if (stale.status !== 409 || (await api(taskPath(waiting.id), 'intake')).status !== 'received') {
        throw new Error('上一版依据的拒绝结果未核实。');
      }
      flow.checks.oldBasisRejected = true;
      const first = await api(path, 'leader', basis);
      const replay = await api(path, 'leader', basis);
      if (first.id !== waiting.id || replay.id !== waiting.id || first.status !== 'ready' || replay.status !== 'ready'
          || (await attempts(waiting.id)).length !== 0) {
        throw new Error('未核实相同放行申请仅获得同一个可执行任务。');
      }
      flow.checks.oneRelease = true;
    },
    async () => {
      await executeAndReview(branch('A').id);
      const group = await delivery();
      if (group.state !== 'awaiting_acceptance' || !group.can_archive || group.items.length !== 2
          || group.items.some(item => item.state !== 'approved')) {
        throw new Error('整单报告尚未达到人工验收条件。');
      }
    },
  ];

  ui = createServer(async (request, response) => {
    response.setHeader('cache-control', 'no-store');
    response.setHeader('referrer-policy', 'no-referrer');
    response.setHeader('x-content-type-options', 'nosniff');
    response.setHeader('x-frame-options', 'DENY');
    if (request.headers.host !== new URL(origin).host) return response.writeHead(421).end();
    if (request.method === 'GET' && request.url === '/') {
      return response.writeHead(200, { 'content-type': 'text/html; charset=utf-8' }).end(page);
    }
    if (request.headers['x-walkthrough'] !== '1') return send(response, 403, {});
    if (request.method === 'GET' && request.url === '/state') {
      const group = flow.id && flow.stage > 0 ? await delivery().catch(() => null) : null;
      const handoff = flow.stage === steps.length
        && (group?.state === 'done' || (group?.state === 'awaiting_acceptance' && group.can_archive));
      return send(response, 200, {
        stage: flow.stage, phase: flow.phase, notice: flow.note, id: flow.id, checks: flow.checks,
        planVersion: flow.plan?.version, group: group?.state, branches: group?.items ?? [],
        workbench: handoff ? base + '/workbench?task=' + flow.id : null,
        credential: handoff ? credentials.acceptor : null,
      });
    }
    const match = /^\/step\/([0-3])$/.exec(request.url);
    if (request.method !== 'POST' || !match) return send(response, 404, {});
    if (request.headers.origin !== origin || request.headers['sec-fetch-site'] === 'cross-site') {
      return send(response, 403, {});
    }
    const step = Number(match[1]);
    if (flow.phase !== 'ready' || step !== flow.stage) return send(response, 409, {});
    flow.phase = 'running';
    send(response, 202, {});
    try {
      await steps[step]();
      flow.stage += 1;
      flow.phase = flow.stage === steps.length ? 'complete' : 'ready';
    } catch (error) {
      flow.phase = 'readback';
      flow.note = '本步骤没有取得完整回执。可刷新已登记状态，当前会话不会再次执行本步骤。';
      console.error('演练步骤 ' + (step + 1) + '：' + error.message);
    }
  });
  const origin = await listen(ui);
  const info = { walkthrough: origin, session, pid: process.pid };
  await writeFile(join(session, 'session.json'), JSON.stringify(info, null, 2));
  console.log(JSON.stringify(info));

  function http(path, role, input) {
    return fetch(base + path, {
      method: input === undefined ? 'GET' : 'POST', redirect: 'error',
      headers: { authorization: 'Bearer ' + credentials[role], 'content-type': 'application/json' },
      body: input === undefined ? undefined : JSON.stringify(input), signal: AbortSignal.timeout(8_000),
    });
  }
  async function api(path, role, input) {
    const response = await http(path, role, input);
    if (!response.ok) {
      const info = await response.text();
      throw new Error('协调端 ' + response.status + ' ' + path + ' ' + info.slice(0, 200));
    }
    return response.status === 204 ? null : response.json();
  }
  async function runner(command) {
    await new Promise((resolve, reject) => {
      runningRunner = execFile(binary('runner'), [command], {
        cwd: root, env: {
          ...baseEnvironment, COORDINATOR_URL: base, COORDINATOR_RUNNER_TOKEN: credentials.runner,
          RUNNER_ID: 'walkthrough-fixture-runner', RUNNER_DATA_DIR: join(session, 'runner'), RUNNER_ASSET_DIR: assets,
          RUNNER_CODEX_MODE: 'disabled', REFUND_WEB_OBSERVER: observer, REFUND_SAMPLE_ORIGIN: refundOrigin,
        }, timeout: 75_000, windowsHide: true,
      }, (error, _output, diagnostics) => {
        runningRunner = null;
        if (error) return reject(new Error(command + ' failed: ' + (diagnostics.trim() || error.code)));
        resolve();
      });
    });
  }
  async function plan(id, leader, version, document) {
    await api(taskPath(leader) + '/release', 'leader', {
      manifest: empty, expectation: JSON.stringify({ kind: 'leader_plan', ...document }),
    });
    await runner('leader-once');
    const [attempt] = await attempts(leader);
    if (!attempt?.evidence?.[0]) throw new Error('未读到 Leader 的计划证据。');
    return api(taskPath(id) + '/plan/proposals', 'leader', {
      leader_attempt_id: attempt.id, proposal_digest: attempt.evidence[0].digest, expected_version: version,
    });
  }
  async function executeAndReview(worker) {
    await runner('refund-once');
    const [attempt] = await attempts(worker);
    if (!attempt?.evidence?.[0] || attempt.outcome !== 'passed') throw new Error('未读到通过的双通道观测证据。');
    const review = await api(taskPath(worker) + '/reviews', 'reviewer', {
      attempt_id: attempt.id, objective: '在独立工作区核对合成退款证据',
    });
    await api(taskPath(review.auditor_task_id) + '/release', 'leader', {
      manifest: empty, expectation: JSON.stringify({
        source_task_id: worker, source_attempt_id: attempt.id, evidence_digest: attempt.evidence[0].digest, expected,
      }),
    });
    await runner('audit-once');
    const [audit] = await attempts(review.auditor_task_id);
    if (!audit?.id || audit.workspace_id === attempt.workspace_id) throw new Error('未取得独立的 Auditor 尝试。');
    await api('/v1/reviews/' + review.id + '/decisions', 'reviewer', {
      auditor_attempt_id: audit.id, decision: 'approve', note: '核验冻结预期与 Chromium、HTTP API 双通道观测。',
    });
  }
} catch (error) {
  close();
  throw error;
}

function coordinatorOrigin() {
  const signal = AbortSignal.timeout(12_000);
  return new Promise((resolve, reject) => {
    signal.addEventListener('abort', () => reject(new Error('协调端启动超时。')), { once: true });
    coordinator.once('error', reject);
    coordinator.once('exit', code => reject(new Error('协调端已退出，代码 ' + code)));
    createInterface({ input: coordinator.stdout }).on('line', line => {
      const match = /^coordinator listening on (127\.0\.0\.1:\d+)$/.exec(line);
      if (match) resolve('http://' + match[1]);
    });
  });
}

async function listen(server) {
  await new Promise((resolve, reject) => {
    server.once('error', reject);
    server.listen(0, '127.0.0.1', resolve);
  });
  return 'http://127.0.0.1:' + server.address().port;
}

function send(response, code, data) {
  response.writeHead(code, { 'content-type': 'application/json; charset=utf-8' }).end(JSON.stringify(data));
}
