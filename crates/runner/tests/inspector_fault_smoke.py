import argparse, ctypes, hashlib, http.server, json, os, pathlib, secrets, subprocess, tempfile, threading, time, urllib.error, urllib.request
from datetime import datetime, timezone
from ctypes import wintypes
parser = argparse.ArgumentParser(description='Verify a Windows Inspector using only controlled local observer processes')
parser.add_argument('--evidence', type=pathlib.Path, help='Optional JSON receipt of observed case outcomes')
parser.add_argument('--binaries', type=pathlib.Path, help='Directory containing a stable copy of the Windows executables')
parser.add_argument('--workspace-transfer', action='store_true', help='Also verify direct Workspace transfer with a real Inspector stop')
options = parser.parse_args()
if os.name != 'nt':
    parser.error('Windows Job Object testing requires Windows')
root = pathlib.Path(__file__).resolve().parents[3]
evidence_record = dict(schema_version=1, started_at=datetime.now(timezone.utc).isoformat(), platform='Windows', process_boundary='Job Object', cases=[])

def passed(case, message, **evidence):
    evidence_record['cases'].append(dict(case=case, observer_and_descendant_exit_observed=True, **evidence))
    print(message, flush=True)
    if options.evidence:
        options.evidence.parent.mkdir(parents=True, exist_ok=True)
        options.evidence.write_text(json.dumps(evidence_record, indent=2) + '\n', encoding='utf-8')
bin = options.binaries.resolve() if options.binaries else root / 'target/debug'
sha = lambda b: hashlib.sha256(b).hexdigest()
wire = lambda obj: json.dumps(obj, separators=(',', ':')).encode()
kernel = ctypes.WinDLL('kernel32', use_last_error=True)
kernel.OpenProcess.argtypes = [wintypes.DWORD, wintypes.BOOL, wintypes.DWORD]
kernel.OpenProcess.restype = wintypes.HANDLE
kernel.WaitForSingleObject.argtypes = [wintypes.HANDLE, wintypes.DWORD]
kernel.WaitForSingleObject.restype = wintypes.DWORD
kernel.CloseHandle.argtypes = [wintypes.HANDLE]

def wait_for(fn, secs=12):
    end = time.monotonic() + secs
    while time.monotonic() < end:
        result = fn()
        if result:
            return result
        time.sleep(0.08)
    raise AssertionError('timed out waiting for state')

def stop(proc):
    if proc.poll() is None:
        proc.terminate()
    proc.wait(timeout=5)

def observer(tmp, case):
    marker = tmp / (case + '.pids')
    text = "import {spawn} from 'node:child_process'; import {writeFileSync} from 'node:fs'; const leaf=spawn(process.execPath,['-e','setInterval(() => {}, 200)'],{stdio:'ignore'}); writeFileSync(" + json.dumps(str(marker)) + ', JSON.stringify([process.pid,leaf.pid])); setInterval(() => {}, 200);'
    script = tmp / (case + '.mjs')
    data = text.encode()
    script.write_bytes(data)
    return (marker, script, data)

def observe_processes(marker):
    pids = json.loads(wait_for(lambda: marker.read_text() if marker.exists() and marker.stat().st_size else None))
    handles = [kernel.OpenProcess(1048576, False, pid) for pid in pids]
    assert len(handles) == 2 and all(handles), ('process handles not opened', pids)
    assert all((kernel.WaitForSingleObject(h, 0) == 258 for h in handles)), ('child already exited', pids)
    return handles

def confirm_exited(handles):
    try:
        assert all((kernel.WaitForSingleObject(h, 8000) == 0 for h in handles)), 'owned processes survived Inspector stop'
    finally:
        for h in handles:
            kernel.CloseHandle(h)

class Refund(http.server.BaseHTTPRequestHandler):

    def do_GET(self):
        data = wire(dict(refund_id='RF-DEMO-001', order_id='ORD-DEMO-001', receipt=dict(status='settled', amount_minor=1999, currency='CNY')))
        self.send_response(200)
        self.send_header('Content-Length', str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def log_message(self, *args):
        pass
with tempfile.TemporaryDirectory(prefix='abts-inspector-proof-', ignore_cleanup_errors=True) as path:
    tmp = pathlib.Path(path)
    state = tmp / 'runner'
    assets = tmp / 'assets'
    assets.mkdir()
    evidence = tmp / 'evidence'
    intake_secret = secrets.token_hex(24)
    runner_secret = secrets.token_hex(24)
    inspector_secret = secrets.token_hex(24)
    admin_secret = secrets.token_hex(24)
    operator_secret = secrets.token_hex(24)
    env = dict(os.environ, COORDINATOR_DB=str(tmp / 'db.sqlite'), COORDINATOR_ADDR='127.0.0.1:0', COORDINATOR_INTAKE_TOKEN=intake_secret, COORDINATOR_RUNNER_TOKEN=runner_secret, COORDINATOR_INSPECTOR_TOKEN=inspector_secret, COORDINATOR_EVIDENCE_DIR=str(evidence), RUNNER_DATA_DIR=str(state), RUNNER_ASSET_DIR=str(assets), RUNNER_ID='physical-inspector-smoke', RUNNER_CODEX_MODE='disabled')
    env.pop('RUNNER_CODEX_MODEL', None)
    env.pop('COORDINATOR_RUNNER_BINDINGS', None)
    env.pop('COORDINATOR_RUNNER_ADMIN_TOKEN', None)
    env['COORDINATOR_RUNNER_AUTH_MODE'] = 'local-fixture'
    env['COORDINATOR_HUMAN_AUTH_MODE'] = 'local-fixture'
    env['COORDINATOR_HUMAN_ADMIN_TOKEN'] = admin_secret
    workspace_admin = secrets.token_hex(24)
    workspace_operator = secrets.token_hex(24)
    if options.workspace_transfer:
        env['COORDINATOR_ENABLE_WORKSPACE_DIRECT'] = '1'
        env['COORDINATOR_WORKSPACE_AUTH_ADMIN_TOKEN'] = workspace_admin
    sample = http.server.ThreadingHTTPServer(('127.0.0.1', 0), Refund)
    threading.Thread(target=sample.serve_forever, daemon=True).start()
    env['REFUND_SAMPLE_ORIGIN'] = f'http://127.0.0.1:{sample.server_port}'

    def boot():
        coordinator_env = dict(env)
        if coordinator_env.get('COORDINATOR_RUNNER_AUTH_MODE') == 'project-required':
            coordinator_env.pop('COORDINATOR_RUNNER_TOKEN')
        p = subprocess.Popen([bin / 'coordinator.exe'], cwd=tmp, env=coordinator_env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        line = p.stdout.readline()
        assert line.startswith('coordinator listening on '), p.stderr.read()
        env['COORDINATOR_URL'] = 'http://' + line.split()[-1]
        return p

    def api(path, body=None, *, token=intake_secret, reject=None):
        request = urllib.request.Request(env['COORDINATOR_URL'] + '/v1/' + path, wire(body) if body is not None else None, {'Authorization': 'Bearer ' + token, 'Content-Type': 'application/json'})
        try:
            with urllib.request.urlopen(request, timeout=5) as response:
                assert reject is None, (path, response.status, reject)
                content = response.read()
                return json.loads(content) if content else None
        except urllib.error.HTTPError as error:
            if reject != error.code:
                raise
            return json.load(error)

    def task(case):
        marker, script, data = observer(tmp, case)
        (assets / sha(data)).write_bytes(data)
        items = [dict(id='refund-web-observer', version='1', digest=sha(data))]
        order = dict(scenario='normal', refund_id='RF-DEMO-001', order_id='ORD-DEMO-001', amount_minor=1999, currency='CNY', status='settled')
        id = api('tasks', dict(project_id=case, source='inspector-proof', external_id=case, objective='Owned worker process-tree test'))['id']
        api(f'tasks/{id}/release', dict(expectation=wire(order).decode(), manifest=dict(digest=sha(wire(items)), assets=items)))
        runner = subprocess.Popen([bin / 'runner.exe', 'refund-once'], cwd=tmp, env=dict(env, REFUND_WEB_OBSERVER=str(script)), stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        handles = observe_processes(marker)
        attempt = api(f'tasks/{id}/attempts')[0]['id']
        return (id, attempt, runner, handles)
    coordinator = boot()
    try:
        if options.workspace_transfer:
            ws, project = 'physical-workspace', 'physical-iteration'
            api('workspace-admin/legacy-mappings', dict(workspace_id=ws, organization_id='local-fixture',
                project_id=project, legacy_project_id='physical-local-mapping', delivery_type='iteration'), token=workspace_admin)
            name = 'physical-workspace-operator'

            def enroll(**enrollment):
                api('workspace-auth/local-enrollment', dict(reason='Physical stop transfer test', enrollment=enrollment),
                    token=workspace_admin)

            enroll(operation='principal', principal_id=name, kind='person')
            subject = dict(channel='workbench', issuer='local-fixture', tenant='local-fixture', subject=name)
            enroll(operation='identity', principal_id=name, **subject)
            enroll(operation='token', **subject, token_sha256=sha(workspace_operator.encode()), audience='abts-workbench-local',
                expires_at=int(time.time()) + 3600)
            for action, project_id, kind, object_id in [
                ('task.create', None, 'workspace', ws), ('task.read', None, 'task', '*'),
                ('task.release', None, 'task', '*'), ('task.transfer_out', None, 'task', '*'),
                ('task.transfer_in', project, 'project', project), ('task.read', project, 'task', '*'),
                ('task.release', project, 'task', '*'),
            ]:
                enroll(operation='permission', principal_id=name, workspace_id=ws, project_id=project_id,
                    action=action, object_kind=kind, object_id=object_id)
            marker, script, data = observer(tmp, 'workspace-physical-transfer')
            (assets / sha(data)).write_bytes(data)
            items = [dict(id='refund-web-observer', version='1', digest=sha(data))]
            order = dict(scenario='normal', refund_id='RF-DEMO-001', order_id='ORD-DEMO-001', amount_minor=1999, currency='CNY', status='settled')
            hotfix = api('tasks', dict(workspace_id=ws, project_id=None, external_id='physical-hotfix',
                objective='Local Workspace hotfix transfer', role_id='test-worker'), token=workspace_operator)
            task_id = hotfix['id']
            closure = f'workbench/workspace-tasks/{task_id}'
            base = dict(target_environment='local-synthetic', expectation=wire(order).decode(),
                        manifest=dict(digest=sha(wire(items)), assets=items))
            api(closure + '/release', dict(**base, expected_scope_version=1, target_build='6.3.2'), token=workspace_operator)
            runner = subprocess.Popen([bin / 'runner.exe', 'refund-once'], cwd=tmp,
                env=dict(env, REFUND_WEB_OBSERVER=str(script)), stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
            handles = observe_processes(marker)
            transfer_path = f'tasks/{task_id}/scope-transfers'
            pending = api(transfer_path, dict(expected_scope_version=1, target_project_id=project,
                request_key='physical-transfer', reason='Join selected local iteration'), token=workspace_operator)
            confirm_exited(handles)
            wait_for(lambda: api(f'tasks/{task_id}', token=workspace_operator)['status'] == 'stopped')
            runner.communicate(timeout=10)
            api(transfer_path + '/complete', dict(expected_scope_version=1, request_key='physical-transfer',
                reconciliation_reference='owned fixture processes stopped; no external effect'), token=workspace_operator)
            moved = api(f'tasks/{task_id}', token=workspace_operator)
            assert (moved['id'], moved['project_id'], moved['scope_version'], moved['status']) == (task_id, project, 2, 'received')
            api(closure + '/release', dict(**base, expected_scope_version=2, target_build='6.4-RC1'), token=workspace_operator)
            next_claim = api('claims', dict(runner_id=env['RUNNER_ID']), token=runner_secret)
            assert next_claim['task_id'] == task_id and next_claim['generation'] > pending['generation']
            api(f"attempts/{next_claim['attempt_id']}/load-failed", dict(runner_id=env['RUNNER_ID'],
                generation=next_claim['generation'], reason='Test closes the new claim after fencing proof'), token=runner_secret)
            passed('workspace_hotfix_transfer', 'Workspace hotfix transferred after both real owned processes exited',
                task_id=task_id, first_attempt=pending['attempt_id'], first_generation=pending['generation'],
                next_generation=next_claim['generation'], scope_version=moved['scope_version'])
        id, attempt, runner, handles = task('coordinator-stop')
        api(f'tasks/{id}/revoke', dict(attempt_id=attempt))
        confirm_exited(handles)
        wait_for(lambda: api(f'tasks/{id}')['status'] == 'stopped')
        runner.communicate(timeout=10)
        passed('coordinator_revoke', 'Online revoke stopped both processes and was confirmed by the coordinator', task_id=id, attempt_id=attempt, coordinator_status='stopped')
        id, attempt, runner, handles = task('human-execution-control')
        api('human-auth/projects/human-execution-control/credentials', dict(
            actor_id='inspector-fault-operator', role='leader', token_sha256=sha(operator_secret.encode())), token=admin_secret)
        control_path = f'tasks/{id}/execution-control'
        initial = api(control_path, token=operator_secret)
        fence = dict(attempt_id=attempt, generation=initial['attempt']['generation'])
        pause = dict(request_key='pause-fault-proof', expected_version=0, **fence,
                     action=dict(kind='pause', reason='Controlled process stop proof'))
        api(control_path, pause, token=intake_secret, reject=403)
        pending = api(control_path, pause, token=operator_secret)
        assert pending['state'] == 'stop_pending' and 'physical_stop_unconfirmed' in pending['recovery_blockers'], pending
        confirm_exited(handles)
        wait_for(lambda: api(control_path, token=operator_secret)['state'] == 'stopped')
        takeover = dict(request_key='takeover-fault-proof', expected_version=1, **fence,
                        action=dict(kind='take_over', reason='Human verifies test-side effects'))
        assert api(control_path, takeover, token=operator_secret)['state'] == 'manual'
        assert api(control_path, takeover, token=operator_secret)['version'] == 2
        handback = dict(request_key='handback-fault-proof', expected_version=2, **fence, action=dict(
            kind='hand_back', reconciliation_reference='inspector-proof-observation-had-no-side-effects',
            recovery=dict(kind='restart_from_frozen_manifest')))
        returned = api(control_path, handback, token=operator_secret)
        assert returned['state'] == 'automation' and returned['task_status'] == 'ready', returned
        next_attempt = api('claims', dict(runner_id=env['RUNNER_ID']), token=runner_secret)
        assert next_attempt['task_id'] == id and next_attempt['generation'] > fence['generation']
        runner.communicate(timeout=10)
        passed('human_pause_takeover_and_handback', 'Scoped operator paused an actual process tree, took over after verified exit, and handed back under a new generation', task_id=id, attempt_id=attempt, final_version=returned['version'], released_generation=next_attempt['generation'])
        id, attempt, runner, handles = task('offline-parent-crash')
        stop(coordinator)
        stop(runner)
        confirm_exited(handles)
        outbox = state / 'inspector-outbox'
        files = wait_for(lambda: list(outbox.glob('*.json')))
        rec = json.loads(files[0].read_text())
        assert rec['attempt_id'] == attempt and rec['exit_observed'] and ('runner_control_pipe_closed' in rec['observation']), rec
        coordinator = boot()
        api(f'tasks/{id}/revoke', dict(attempt_id=attempt))
        result = subprocess.run([bin / 'runner-inspector.exe', 'retry'], cwd=tmp, env=env, capture_output=True, text=True, timeout=6)
        assert result.returncode == 0, result.stderr
        assert api(f'tasks/{id}')['status'] == 'stopped', (api(f'tasks/{id}'), [json.loads(p.read_text()) for p in outbox.glob('*.json')])
        assert not list(outbox.glob('*.json'))
        passed('coordinator_and_runner_exit', 'Offline Runner exit stopped both processes and its receipt was replayed after reconnect', task_id=id, attempt_id=attempt, durable_receipt=rec, coordinator_status='stopped')
        marker, script, data = observer(tmp, 'lease-timeout')
        ws = state / 'held-lease-proof'
        ws.mkdir()
        lease_env = dict(env)
        lease_env.pop('COORDINATOR_INSPECTOR_TOKEN')
        inspector = subprocess.Popen([bin / 'runner-inspector.exe', 'supervise'], cwd=ws, env=lease_env, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        start = dict(type='start', attempt=dict(attempt_id=99001, generation=1, runner_id='direct-lease-proof', role_id='test-worker', workspace_id=ws.name, lease_expires_at=int(time.time()) + 4, observer=str(script), observer_digest=sha(data), origin=env['REFUND_SAMPLE_ORIGIN'] + '/', scenario='normal', outbox=chr(92) * 2 + '?' + chr(92) + str(outbox)))
        inspector.stdin.write(wire(start).decode() + '\n')
        inspector.stdin.flush()
        handles = observe_processes(marker)
        confirm_exited(handles)
        assert inspector.wait(timeout=8) != 0
        inspector.stdin.close()
        rec = json.loads((outbox / 'receipt-held-lease-proof.json').read_text())
        assert rec['exit_observed'] and 'local_lease_expired' in rec['observation'], rec
        passed('monotonic_lease_expiry', 'Lease expired with control pipe open and stopped both processes', durable_receipt=rec, control_pipe_held_open=True)

        stop(coordinator)
        runner_admin_secret = secrets.token_hex(24)
        token_digest = sha(runner_secret.encode())
        project = 'runner-credential-revocation'
        env.update(
            COORDINATOR_RUNNER_AUTH_MODE='project-required',
            COORDINATOR_RUNNER_ADMIN_TOKEN=runner_admin_secret,
            COORDINATOR_RUNNER_BINDINGS=wire([dict(
                token_sha256=token_digest, runner_id=env['RUNNER_ID'],
                projects=[project], roles=['test-worker'], expires_at=int(time.time()) + 60
            )]).decode(),
        )
        coordinator = boot()
        id, attempt, runner, handles = task(project)
        revoke_request = dict(token_sha256=token_digest, reason='Controlled scoped credential revocation proof')
        revocation = api('runner-auth/credentials/revoke', revoke_request, token=runner_admin_secret)
        assert revocation['fenced_attempt_ids'] == [attempt], revocation
        confirm_exited(handles)
        wait_for(lambda: api(f'tasks/{id}')['status'] == 'stopped')
        runner.communicate(timeout=10)
        stop(coordinator)
        coordinator = boot()
        assert api('runner-auth/credentials/revoke', revoke_request, token=runner_admin_secret) == revocation
        api('claims', dict(runner_id=env['RUNNER_ID'], manifest_envelope_version=1), token=runner_secret, reject=401)
        passed('scoped_runner_credential_revocation', 'Revoking the scoped Runner credential stopped both processes, and the revocation persisted after restart', task_id=id, attempt_id=attempt, coordinator_status='stopped')
    finally:
        stop(coordinator)
        sample.shutdown()
