import sqlite3, tempfile, unittest
from pathlib import Path
from contextlib import closing
from concurrent.futures import ThreadPoolExecutor
from intake import Intake


class Isolation(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.source = Path(tmp.name)/"source.sqlite"
        self.journal = Path(tmp.name)/"rsi.sqlite"
        self.src = sqlite3.connect(self.source)
        self.addCleanup(self.src.close)
        self.src.executescript("""
        CREATE TABLE agent_observation_configs(version PRIMARY KEY,digest);
        INSERT INTO agent_observation_configs VALUES('v1','original'),('v2','changed');
        CREATE TABLE agent_observation_events(id INTEGER PRIMARY KEY,workspace_id,agent_id,kind,event_type,
          event_key UNIQUE,related_event_id,intake_key,case_id,project_id,config_version,output_json);
        """)
        self.views = {}
        self.worker = Intake(self.source,self.journal,"test","reader",self.read)

    def read(self,space,event,kind):
        return self.views.get(event)

    def correction(self,case=1,space="test"):
        with self.src:
            decision = None
            for kind,title in (("decision","project_question"),("feedback","project_answer")):
                event = len(self.views)+1
                self.src.execute("INSERT INTO agent_observation_events VALUES(?,?,?,?,?,?,?,?,?,?,?,?)",
                    (event,space,'master',kind,title,str(event),decision,'private'+str(case),case,
                     None if not decision else "project",'v2' if decision else 'v1','{"changed_selection":1}'))
                self.views[event] = dict(id=event,agent="master",kind=kind,title=title,
                    case_id=case,project_id="project",config_digest="original")
                decision = event

    def counts(self):
        with closing(sqlite3.connect(self.journal)) as db:
            return db.execute("""SELECT (SELECT count(*) FROM improvement WHERE phase='queued'),
                (SELECT count(*) FROM signal),watermark,remaining FROM policy""").fetchone()

    def test_race_and_restart(self):
        self.worker.enable(3)
        self.correction()
        self.correction()
        self.correction(2)
        data=self.source.read_bytes()
        with ThreadPoolExecutor(4) as pool:
            list(pool.map(lambda _: self.worker.scan(),range(4)))
        Intake(self.source,self.journal,"test","reader",self.read).scan()
        self.assertEqual(self.counts(),(2,3,6,1))
        self.assertEqual(self.source.read_bytes(),data)
        self.assertNotIn(b"private1",self.journal.read_bytes())

    def test_stop_and_budget(self):
        self.correction()
        self.assertEqual(self.worker.scan(),"disabled")
        self.worker.enable(1)
        self.correction()
        self.correction(2)
        self.assertEqual(self.worker.scan(),"paused_budget")
        self.assertEqual(self.counts(),(1,1,4,0))
        self.worker.close()
        self.correction(3)
        self.worker.enable(1)
        self.worker.scan()
        self.assertEqual(self.counts(),(0,1,8,1))

    def test_revocation_and_moved_scope(self):
        self.worker.enable(3)
        self.correction()
        self.views[1]=None
        self.correction(2)
        self.views[4]["project_id"]="another"
        self.correction(3,"another")
        self.worker.scan()
        self.assertEqual(self.counts(),(0,0,6,3))
        with self.assertRaises(PermissionError):
            Intake(self.source,self.journal,"test","other",self.read).scan()

    def test_down_and_retry(self):
        self.worker.enable(2)
        self.correction()
        self.correction(2)
        def failing(space,event,kind):
            if event==4:
                raise TimeoutError
            return self.read(space,event,kind)
        self.worker.read=failing
        with self.assertRaises(TimeoutError):
            self.worker.scan()
        self.assertEqual(self.counts(),(0,0,0,2))
        self.worker.read=self.read
        self.worker.scan()
        self.assertEqual(self.counts(),(2,2,4,0))
