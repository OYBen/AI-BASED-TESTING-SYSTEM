"""Opt-in isolated intake. No network, inference, business writes or publication."""
import hashlib
import json
import sqlite3
from contextlib import closing, contextmanager
from pathlib import Path


def workbench_reader(get):
    """get is the caller's authenticated workbench transport, never a service bypass."""
    from urllib.parse import quote
    def read(space, event, kind):
        path = "/v1/workbench/workspaces/" + quote(space, safe="")
        items = get(f"{path}/agent-observations?id={event}&kind={kind}")["items"]
        return next((x for x in items if x["id"] == event), None)
    return read


class Intake:
    def __init__(self, source, journal, space, principal, read=None):
        self.uri = Path(source).resolve().as_uri() + "?mode=ro"
        self.path = Path(journal).resolve()
        if self.path == Path(source).resolve() or not space or not principal:
            raise ValueError("independent journal and scoped identity required")
        self.read, self.space = read, space
        self.binding = json.dumps([self.uri, space, principal])
        with closing(sqlite3.connect(self.path)) as db, db:
            db.executescript("""
            CREATE TABLE IF NOT EXISTS policy(id INTEGER PRIMARY KEY CHECK(id=1),binding TEXT,
              enabled INTEGER,watermark INTEGER,remaining INTEGER);
            CREATE TABLE IF NOT EXISTS improvement(id INTEGER PRIMARY KEY,root TEXT UNIQUE,
              role TEXT,baseline TEXT,feature TEXT,phase TEXT);
            CREATE TABLE IF NOT EXISTS signal(event INTEGER PRIMARY KEY,decision INTEGER,
              job INTEGER REFERENCES improvement(id), fingerprint TEXT NOT NULL);
            """)
            db.execute("INSERT OR IGNORE INTO policy VALUES(1,?,0,0,0)", (self.binding,))

    @contextmanager
    def transaction(self):
        with closing(sqlite3.connect(self.path, timeout=5)) as db, db:
            db.execute("PRAGMA foreign_keys=ON")
            db.execute("BEGIN IMMEDIATE")
            if db.execute("SELECT binding FROM policy").fetchone() != (self.binding,):
                raise PermissionError("journal identity mismatch")
            yield db

    def enable(self, budget):
        if type(budget) is not int or budget < 0:
            raise ValueError("invalid isolated task budget")
        with self.transaction() as db:
            if db.execute("SELECT enabled FROM policy").fetchone()[0]:
                return
            with closing(sqlite3.connect(self.uri, uri=True)) as src:
                high, = src.execute("SELECT coalesce(max(id),0) FROM agent_observation_events").fetchone()
            db.execute("UPDATE policy SET enabled=1,watermark=?,remaining=?", (high, budget))

    def close(self):
        with self.transaction() as db:
            db.execute("UPDATE policy SET enabled=0")
            db.execute("UPDATE improvement SET phase='cancelled' WHERE phase='queued'")

    def _eligible(self, row):
        if not self.read:
            return False
        for event, kind, title in [(row[0], "feedback", "project_answer"),
                                   (row[1], "decision", "project_question")]:
            view = self.read(self.space, event, kind)
            if not view or (kind == "decision" and view.get("config_digest") != row[5]) or any(view.get(k) != v for k, v in dict(
                    id=event, kind=kind, agent="master", case_id=row[3],
                    project_id=row[4], title=title).items()):
                return False
        return True

    def scan(self, limit=100):
        if not 1 <= limit <= 500:
            raise ValueError("invalid batch")
        with self.transaction() as db:
            enabled, mark, budget = db.execute("SELECT enabled,watermark,remaining FROM policy").fetchone()
            if not enabled:
                return "disabled"
            with closing(sqlite3.connect(self.uri, uri=True)) as src:
                src.execute('BEGIN')
                rows = src.execute("""
                  SELECT e.id,q.id,e.intake_key,e.case_id,e.project_id,c.digest,e.event_key
                  FROM agent_observation_events e
                  LEFT JOIN agent_observation_events q ON q.id=e.related_event_id AND q.id<e.id
                    AND q.workspace_id=e.workspace_id AND q.intake_key=e.intake_key AND q.case_id=e.case_id
                    AND q.agent_id='master' AND q.kind='decision' AND q.event_type='project_question'
                  LEFT JOIN agent_observation_configs c ON c.version=q.config_version
                  WHERE e.id>? AND e.workspace_id=? AND e.agent_id='master' AND e.kind='feedback'
                    AND e.event_type='project_answer' AND json_extract(e.output_json,'$.changed_selection')=1
                  ORDER BY e.id LIMIT ?""", (mark,self.space,limit)).fetchall()
                high = src.execute('SELECT coalesce(max(id),0) FROM agent_observation_events').fetchone()[0]
            state = "caught_up" if len(rows)<limit else "more"
            for row in rows:
                event, decision, intake, case, project, baseline, key = row
                if not decision or not baseline or not intake or not case or not self._eligible(row):
                    mark = event
                    continue
                feature = "project_selection_corrected"
                root = hashlib.sha256(json.dumps([self.space,project,intake,case,"master",
                                                 baseline,feature]).encode()).hexdigest()
                old = db.execute("SELECT id,phase FROM improvement WHERE root=?", (root,)).fetchone()
                if old and old[1] == "queued":
                    job = old[0]
                elif old and budget:
                    job = old[0]
                    db.execute("UPDATE improvement SET phase='queued' WHERE id=?", (job,))
                    budget -= 1
                elif budget == 0:
                    state = "paused_budget"
                    break
                else:
                    job = db.execute("INSERT INTO improvement(root,role,baseline,feature,phase) VALUES(?,'master',?,?,'queued')",
                                     (root,baseline,feature)).lastrowid
                    budget -= 1
                db.execute("INSERT OR IGNORE INTO signal VALUES(?,?,?,?)",
                           (event,decision,job,hashlib.sha256(key.encode()).hexdigest()))
                mark = event
            if state == "caught_up":
                mark = max(mark, high)
            db.execute("UPDATE policy SET remaining=?,watermark=?", (budget,mark))
            return state
