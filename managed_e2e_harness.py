
import concurrent.futures
from contextlib import closing, contextmanager, ExitStack
import hashlib
import http.cookiejar
import json
import os
from pathlib import Path
import queue
import secrets
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import threading
import time
import urllib.error
import urllib.request

ROOT = Path(__file__).resolve().parent
BIN = Path(sys.argv[1]).resolve()
OUT = Path(sys.argv[2]).resolve()
RECOVERY = Path(sys.argv[3]).resolve() if len(sys.argv)>3 else None
NODE = shutil.which("node")
BASE = "/v1/workbench/workspaces"
DRIVER = "/v1/workspace-dingtalk/managed-fixture"
A, B, OTHER = "fixture-a", "fixture-b", "fixture-outside"
SENDER = "fixture-managed-sender"
def ms(): return time.time_ns() // 1_000_000
def sha(data): return hashlib.sha256(data).hexdigest()
def integration(space): return f"{BASE}/{space}/service-integrations/dingtalk"

class Harness:
    def __init__(self, root):
        self.root = root
        self.db = root / "test.sqlite"
        self.secret = secrets.token_hex(32)
        self.admin = secrets.token_hex(32)
        self.password = secrets.token_hex(24)
        profile = dict(application="fixture-managed-app", corp="fixture-corp", robot_code="fixture-robot",
            conversation="fixture-conversation", sender_staff_id="fixture-sender-staff",
            principal=SENDER, workspaces=[A, B], token_sha256=sha(self.secret.encode()))
        self.env = {k:v for k,v in os.environ.items() if not k.upper().startswith(("COORDINATOR_", "SPECUS_", "RUNNER_", "CODEX_"))}
        self.env.update(COORDINATOR_DB=str(self.db), COORDINATOR_EVIDENCE_DIR=str(root/"evidence"),
            COORDINATOR_ADDR="127.0.0.1:0",COORDINATOR_LISTEN_SCOPE="loopback",
            COORDINATOR_ENABLE_WORKBENCH="1",COORDINATOR_ENABLE_WORKSPACE_DIRECT="1",
            COORDINATOR_INTAKE_TOKEN=secrets.token_hex(24),COORDINATOR_RUNNER_TOKEN=secrets.token_hex(24),COORDINATOR_WORKSPACE_AUTH_ADMIN_TOKEN=self.admin,
            COORDINATOR_HUMAN_AUTH_MODE="local-fixture",COORDINATOR_CONVERSATION_BODY_MODE="synthetic-fixture",
            COORDINATOR_MANAGED_DINGTALK_FIXTURE=json.dumps(profile))
        self.cookies = http.cookiejar.CookieJar()
        self.opener = urllib.request.build_opener(urllib.request.ProxyHandler({}),urllib.request.HTTPCookieProcessor(self.cookies))
        self.ports = []
        self.diagnostics = []

    @contextmanager
    def start(self, binary=BIN, expected_rejection=None):
        with tempfile.TemporaryFile(mode="w+", encoding="utf-8") as err:
            proc = subprocess.Popen([binary],cwd=self.root,env=self.env,stdout=subprocess.PIPE,stderr=err,text=True)
            try:
                result = queue.Queue()
                threading.Thread(target=lambda: result.put(proc.stdout.readline()),daemon=True).start()
                first = result.get(timeout=15).strip()
                if expected_rejection:
                    err.seek(0)
                    failure=err.read()
                    assert not first and expected_rejection in failure, (first,failure[-350:])
                    assert proc.wait(timeout=8)!=0
                    yield
                    return
                if not first.startswith("coordinator listening on 127.0.0.1:"):
                    err.seek(0)
                    raise AssertionError((first,err.read()[-1000:]))
                self.origin = "http://" + first.split()[-1]
                port = int(self.origin.rsplit(":",1)[1])
                assert port not in range(8791,8797)
                self.ports.append(port)
                yield
            finally:
                if proc.poll() is None:
                    proc.terminate()
                proc.wait(timeout=10)
                proc.stdout.close()
                err.seek(0)
                self.diagnostics.append(err.read())

    def call(self, path, body=None, *, method=None, token=None, expected=200, raw=False):
        payload = None if body is None else json.dumps(body).encode()
        headers = {"X-Workbench-Request":"1","Origin":self.origin,"Content-Type":"application/json"}
        if token:
            headers["Authorization"] = "Bearer " + token
        req = urllib.request.Request(self.origin + path, payload, headers, method=method)
        try:
            with self.opener.open(req, timeout=10) as response:
                code, data = response.status, response.read()
        except urllib.error.HTTPError as exc:
            code, data = exc.code, exc.read()
        if expected is not None:
            assert expected == code, (path, code, data[:350])
        if raw:
            return code, data
        return json.loads(data) if data else None

    def setup(self):
        self.call("/v1/workbench/account-admin/superadmin/initialize", {"password":self.password},token=self.admin,expected=204)
        self.call("/v1/workbench/auth/login", {"username":"superadmin","password":self.password})
        with closing(sqlite3.connect(self.db)) as db, db:
            db.execute("INSERT INTO workspace_principals(id,kind) VALUES(?,'person')",(SENDER,))
            db.executemany("INSERT INTO workspaces(id,organization_id) VALUES(?,'fixture-org')",[(space,) for space in (A,B,OTHER)])
            db.executemany(
                "INSERT INTO workspace_permissions(principal_id,workspace_id,object_kind,object_id,action,granted_at) VALUES(?,?,'workspace',?,'task.create',1)",
                [(SENDER, space, space) for space in (A,B)],
            )

    def op(self, space, operation, **kwargs):
        return self.call(integration(space) + "/operations", {"operation":operation, **kwargs})

    def connection(self, cursor, command, expected=200):
        return self.call(DRIVER+"/connection",{"cursor":cursor,"command":command},token=self.secret,expected=expected,raw=expected!=200)

    def frame(self, cursor, native_id, time_ms, body, rich=False, drop=False):
        data = dict(origin=self.origin,token=self.secret,cursor=cursor,nativeId=native_id,sourceTime=time_ms,
            body=body,mode="richText" if rich else "text",dropAck=drop)
        result = subprocess.run([NODE, ROOT/"adapters/dingtalk/managed-reception.e2e-peer.mjs"],
            input=json.dumps(data),text=True,capture_output=True,timeout=15,cwd=self.root)
        assert result.returncode == 0, result.stderr[-400:]
        return json.loads(result.stdout)


    @contextmanager
    def browser(self):
        cookie = "; ".join(f"{part.name}={part.value}" for part in self.cookies)
        assert cookie
        env = dict(self.env,SPECUS_DINGTALK_FIXTURE_COOKIE=cookie)
        repo = Path(r"D:/AIProjects/AI BASED TESTING/AI-BASED-TESTING-SYSTEM")
        with tempfile.TemporaryFile(mode="w+",encoding="utf-8") as err:
            proc = subprocess.Popen([NODE, ROOT/"verify-integration-served.mjs", self.origin, repo],
                stdin=subprocess.PIPE,stdout=subprocess.PIPE,stderr=err,env=env,text=True,encoding="utf-8")
            lines = queue.Queue()
            def read_lines():
                for line in proc.stdout: lines.put(line)
                lines.put(None)
            reader=threading.Thread(target=read_lines,daemon=True)
            reader.start()
            stopped=False
            def response():
                line=lines.get(timeout=22)
                if line is None:
                    err.seek(0)
                    raise AssertionError("Chrome driver stopped: "+err.read()[-350:])
                return json.loads(line)
            def action(operation,space=None,**extra):
                nonlocal stopped
                proc.stdin.write(json.dumps({"action":operation,"space":space,**extra})+"\n")
                proc.stdin.flush()
                result=response()
                assert result.get("ok"), (operation,space,result.get("error"))
                stopped=operation=="stop"
                return result
            try:
                assert response()=={"ready":True}
                yield action
            finally:
                try:
                    if proc.poll() is None and not stopped:
                        action("stop")
                    proc.wait(timeout=8)
                finally:
                    if proc.poll() is None:
                        proc.kill()
                        proc.wait(timeout=8)
                    proc.stdin.close()
                    proc.stdout.close()
                err.seek(0)
                self.diagnostics.append(err.read())

    def facts(self, native_id):
        with closing(sqlite3.connect(self.db)) as db, db:
            return {"receipts":db.execute("SELECT workspace_id,disposition FROM dingtalk_integration_receipts WHERE source_message_id=?",(native_id,)).fetchall(),
                "messages":db.execute("SELECT s.workspace_id,v.body,m.business_state FROM conversation_messages m JOIN conversation_segments s ON s.id=m.segment_id JOIN conversation_message_versions v ON v.message_id=m.id WHERE m.source_message_id=?",(native_id,)).fetchall(),
                "master":db.execute("SELECT workspace_id,state,objective FROM master_intakes WHERE source_message=?",(native_id,)).fetchall()}

def ack(result, status, native):
    assert result == {"response":{"code":200,"receipt":status},"ack":{"id":"delivery-"+native,"status":status}}, result

def validate(root, report):
    h = Harness(root)
    steps = report["steps"]
    with h.start(), ExitStack() as chrome_stack:
        h.setup()
        h.call(integration(A),expected=200)
        assert h.call(integration(OTHER))["capability_mode"] == "read_only"
        unsecured = urllib.request.build_opener(urllib.request.ProxyHandler({}))
        try:
            unsecured.open(h.origin+integration(A),timeout=3)
            raise AssertionError("unauthenticated read unexpectedly allowed")
        except urllib.error.HTTPError as err:
            assert err.code == 401
        invite=h.call("/v1/workbench/account-admin/accounts",dict(
            username="fixture-reader",display_name="合成读者",principal_id="fixture-reader-account"),expected=201)
        with closing(sqlite3.connect(h.db)) as db, db:
            db.execute("INSERT INTO workspace_permissions(principal_id,workspace_id,object_kind,object_id,action,granted_at) VALUES('fixture-reader-account',?,'workspace',?,'workspace.read',1)",(A,A))
        admin_opener,admin_cookies=h.opener,h.cookies
        h.cookies=http.cookiejar.CookieJar()
        h.opener=urllib.request.build_opener(urllib.request.ProxyHandler({}),urllib.request.HTTPCookieProcessor(h.cookies))
        reader_password=secrets.token_hex(24)
        h.call("/v1/workbench/auth/activate",dict(activation_code=invite["activation_code"],password=reader_password),expected=204)
        h.call("/v1/workbench/auth/login",dict(username="fixture-reader",password=reader_password))
        h.call(integration(A),expected=403,raw=True)
        h.call(integration(A),{"display_name":"拒绝","expected_revision":0},method="PUT",expected=403,raw=True)
        h.opener,h.cookies=admin_opener,admin_cookies
        steps["permissions"]={"anonymous":401,"reader_get":403,"reader_put":403,"out_of_fixture_scope":"read_only"}
        chrome=chrome_stack.enter_context(h.browser())
        for ws in [A,B]:
            start = chrome("preflight",ws)["data"]
            assert start["capability_mode"] == "synthetic_fixture" and start["revision"] == 0
            state = chrome("save",ws,name=ws)["data"]
            assert state["revision"] == 1 and state["secret_configured"] and "credential_ref" not in state
        def enter(ws):
            return h.call(integration(ws)+"/operations",{"operation":"enable","expected_revision":1},expected=None,raw=True)
        with closing(sqlite3.connect(h.db)) as db, db:
            legacy_key=sha(b"local historical configuration fixture")
            db.execute("INSERT INTO workspace_dingtalk_bridges(token_sha256,app_id,corp_id,expires_at,active) VALUES(?,'fixture-managed-app','fixture-corp',?,1)",(legacy_key,int(time.time())+120))
        assert enter(A)[0]==409
        assert h.call(integration(A))["connection_status"]=="closed"
        with closing(sqlite3.connect(h.db)) as db, db:
            db.execute("UPDATE workspace_dingtalk_bridges SET active=0 WHERE token_sha256=?",(legacy_key,))
        steps["legacy_configuration"]={"active_blocks_managed_start":True,"retired_row_preserved":True}
        with concurrent.futures.ThreadPoolExecutor(2) as pool:
            fa,fb = [pool.submit(enter,ws) for ws in (A,B)]
            results = {A:fa.result(),B:fb.result()}
        owner = next(ws for ws,value in results.items() if value[0] == 200)
        next_owner = B if owner==A else A
        assert results[next_owner][0] == 409 and json.loads(results[next_owner][1])["code"] == "robot_ownership_occupied"
        current = json.loads(results[owner][1])
        with closing(sqlite3.connect(h.db)) as db, db:
            robot = db.execute("SELECT id FROM dingtalk_integration_robots").fetchone()[0]
        old = dict(robot=robot,generation=current["binding_generation"],epoch=current["connection_epoch"])
        assert current["connection_status"]=="starting" and current["last_observed_at_ms"] is None
        h.connection(old,"connected")
        observed = chrome("read",owner)["data"]
        assert observed["connection_status"]=="connected" and observed["last_connected_at_ms"]==observed["last_observed_at_ms"]
        steps["concurrent_enable"] = {ws:value[0] for ws,value in results.items()}
        old_time = ms()
        ack(h.frame(old, "fixture-ordinary", old_time, "合成普通消息"),"captured","fixture-ordinary")
        assert h.facts("fixture-ordinary") == {"receipts":[(owner,"ordinary")],
            "messages":[(owner,"合成普通消息","not_accepted")],"master":[]}
        with closing(sqlite3.connect(h.db)) as db, db:
            db.executescript("""CREATE TRIGGER managed_fixture_fault BEFORE INSERT ON dingtalk_integration_receipts
              WHEN NEW.source_message_id='fixture-rollback' BEGIN SELECT RAISE(ABORT,'fixture stage before commit'); END""")
        rollback_at = ms()
        failure = h.frame(old,"fixture-rollback",rollback_at,"合成回滚")
        assert failure["response"]["code"]==500 and failure["ack"] is None, failure
        assert all(not row for row in h.facts("fixture-rollback").values())
        steps["before_commit"] = {"ack":failure["ack"],"persisted":False,"status":failure["response"]["code"]}
        with closing(sqlite3.connect(h.db)) as db, db:
            db.execute("DROP TRIGGER managed_fixture_fault")
        ack(h.frame(old,"fixture-rollback",rollback_at,"合成回滚"),"captured","fixture-rollback")
        durable_at=ms()
        dropped = h.frame(old,"fixture-master",durable_at,"/test synthetic refund",rich=True,drop=True)
        assert dropped == {"response":{"code":200,"receipt":"captured"},"ack":None}, dropped
        assert h.facts("fixture-master") == {"receipts":[(owner,"master")],
            "messages":[(owner,"/test synthetic refund","accepted")],"master":[(owner,"received","synthetic refund")]}
        steps["persisted_before_ack"] = h.facts("fixture-master")
        conversations=h.call("/v1/workbench/conversation-messages?workspace_id="+owner)
        assert conversations["total"]==3,conversations
        body_set={row["body"] for row in conversations["items"]}
        assert body_set=={"合成普通消息","合成回滚","/test synthetic refund"},body_set
        assert h.call("/v1/workbench/conversation-messages?workspace_id="+next_owner)["total"]==0
        steps["workbench_readback"]={"original_space_total":3,"other_space_total":0}
        steps["chrome_initial"]={"actual_assets":chrome("stop")["assets"],"preflight_and_save":[A,B],"connected_space":owner}

    if RECOVERY:
        with h.start(RECOVERY,expected_rejection="finish stopping each managed DingTalk integration"):
            steps["recovery_refuses_owned_database"]=True

    with h.start(), ExitStack() as chrome_stack:
        h.call("/v1/workbench/auth/login",{"username":"superadmin","password":h.password})
        invalid = h.frame(old,"fixture-fenced",ms(),"合成旧连接")
        assert invalid["ack"] is None and invalid["response"]["code"]==409,invalid
        # The proven old process has exited. Explicitly fence the old epoch before reconnecting.
        new_epoch = h.connection(old,"restart_fenced")
        assert new_epoch["epoch"] == old["epoch"]+1
        h.connection(new_epoch,"connected")
        old_frame=h.frame(old,"fixture-old-epoch",ms(),"合成旧代次")
        assert old_frame["ack"] is None and old_frame["response"]["code"]==409,old_frame
        ack(h.frame(new_epoch,"fixture-master",durable_at,"/test synthetic refund",rich=True),"replayed","fixture-master")
        assert len(h.facts("fixture-master")["master"])==1
        steps["restart_replay"]={"old_epoch_rejected":old_frame["response"]["code"],"epoch":new_epoch["epoch"],"masters":1}
        chrome=chrome_stack.enter_context(h.browser())
        assert chrome("read",owner)["data"]["connection_epoch"]==new_epoch["epoch"]
        disabled = chrome("disable",owner)["data"]
        assert disabled["connection_status"]=="stopping" and not disabled["enabled"]
        hold = chrome("enable",next_owner,expected=409)
        assert hold["data"]["code"]=="robot_ownership_occupied"
        assert h.frame(new_epoch,"fixture-stopping",ms(),"合成停用时迟到")["ack"] is None
        h.connection(new_epoch,"release_fenced")
        assert h.call(integration(owner))["connection_status"]=="closed"
        activated = chrome("enable",next_owner)["data"]
        successor = dict(robot=robot,generation=activated["binding_generation"],epoch=activated["connection_epoch"])
        assert successor["generation"]>new_epoch["generation"]
        h.connection(successor,"connected")
        ack(h.frame(successor,"fixture-ordinary",old_time,"合成普通消息"),"replayed","fixture-ordinary")
        late = h.frame(successor,"fixture-late",old_time,"合成迟到且无历史键")
        assert late["response"]=={"code":200,"receipt":"unattributed"} and late["ack"] is None,late
        assert all(not row for row in h.facts("fixture-late").values())
        ack(h.frame(successor,"fixture-new",ms(),"合成新空间消息"),"captured","fixture-new")
        assert h.facts("fixture-new")["receipts"]==[(next_owner,"ordinary")]
        assert h.facts("fixture-ordinary")["receipts"]==[(owner,"ordinary")]
        new_master_time=ms()
        ack(h.frame(successor,"fixture-new-master",new_master_time,"/test synthetic next space"),"captured","fixture-new-master")
        ack(h.frame(successor,"fixture-new-master",new_master_time,"/test synthetic next space"),"replayed","fixture-new-master")
        ack(h.frame(successor,"fixture-master",durable_at,"/test synthetic refund",rich=True),"replayed","fixture-master")
        assert h.facts("fixture-new-master")["master"]==[(next_owner,"received","synthetic next space")]
        assert h.facts("fixture-master")["master"]==[(owner,"received","synthetic refund")]
        with closing(sqlite3.connect(h.db)) as db, db:
            assert db.execute("SELECT count(*) FROM tasks").fetchone()[0]==0
            assert db.execute("SELECT workspace_id,COUNT(*) FROM master_intakes GROUP BY workspace_id ORDER BY workspace_id").fetchall()==[(A,1),(B,1)]
            assert db.execute("SELECT active FROM workspace_dingtalk_bridges WHERE token_sha256=?",(legacy_key,)).fetchone()==(0,)
        assert h.call("/v1/workbench/conversation-messages?workspace_id="+owner)["total"]==3
        assert h.call("/v1/workbench/conversation-messages?workspace_id="+next_owner)["total"]==2
        assert chrome("capture",next_owner,path=str(OUT.with_suffix(".png")))["data"]["last_message_at_ms"] is not None
        steps["chrome_after_handoff"]={"actual_assets":chrome("stop")["assets"],"disabled":owner,"conflict":409,"enabled":next_owner,"last_message_visible":True}
        steps["both_master_intakes"]={"original":h.facts("fixture-master"),"successor":h.facts("fixture-new-master"),"total":2,"tasks":0}
        steps["handoff"]={"initial":owner,"successor":next_owner,"old_replay_stays":owner,
            "late_event":late,"new_event":h.facts("fixture-new"),"between_stop_and_exit":hold["status"]}
        h.op(next_owner,"disable",expected_generation=successor["generation"],expected_epoch=successor["epoch"])
        h.connection(successor,"release_fenced")
    if RECOVERY:
        before={key:h.facts(key) for key in ("fixture-master","fixture-new-master","fixture-ordinary","fixture-new")}
        with h.start(RECOVERY):
            h.call("/healthz",expected=204)
            h.call("/v1/workbench/auth/login",{"username":"superadmin","password":h.password})
            old_total=h.call("/v1/workbench/conversation-messages?workspace_id="+owner)["total"]
            new_total=h.call("/v1/workbench/conversation-messages?workspace_id="+next_owner)["total"]
            assert (old_total,new_total)==(3,2),(old_total,new_total)
        assert {key:h.facts(key) for key in before}==before
        with h.start():
            h.call("/healthz",expected=204)
            h.call("/v1/workbench/auth/login",{"username":"superadmin","password":h.password})
            assert all(h.call(integration(ws))["connection_status"]=="closed" for ws in (A,B))
        assert {key:h.facts(key) for key in before}==before
        steps["same_database_recovery"]={"sha256":sha(RECOVERY.read_bytes()),"health":204,
            "source_workspace_messages":old_total,"successor_workspace_messages":new_total,
            "business_facts_preserved":True,"reopened_joint_integration_closed":True}
    steps["schema"] = 77
    steps["offline_only"] = True
