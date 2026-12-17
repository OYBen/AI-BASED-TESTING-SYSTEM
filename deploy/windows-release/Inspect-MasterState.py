import hashlib
import json
from pathlib import Path
import sqlite3
import sys

path = Path(sys.argv[1]).resolve()
options = set(sys.argv[2:])
retention_policy_change = "--conversation-retention-update" in options
execution_node_planner_migration = "--execution-node-planner-migration" in options
if options - {"--conversation-retention-update", "--execution-node-planner-migration", "--sender-104-migration", "--nodes-114-migration"}:
    raise ValueError("unsupported state inspection option")
with sqlite3.connect(path.as_uri() + "?mode=ro", uri=True) as db:
    assert db.execute("PRAGMA quick_check").fetchone() == ("ok",)
    assert not db.execute("PRAGMA foreign_key_check").fetchall()
    schema = db.execute("PRAGMA user_version").fetchone()[0]
    tables = {}
    for (name,) in db.execute(
        "SELECT name FROM sqlite_schema WHERE type='table' AND (name GLOB 'master_*' OR name GLOB 'execution_node*' OR name IN ('conversation_segments','conversation_audience','conversation_messages','conversation_message_versions','conversation_recovery_state')) ORDER BY name"
    ):
        identifier = '"' + name.replace('"', '""') + '"'
        projection = "*"
        if name=="execution_node_inspector_readiness" and db.execute("SELECT 1 FROM sqlite_schema WHERE name='release_gate'").fetchone() and db.execute("SELECT 1 FROM release_gate WHERE operation IS NOT NULL").fetchone():
            projection="node_id,token_sha256"
        if name=="master_planning_nodes" and db.execute("SELECT 1 FROM sqlite_schema WHERE name='release_gate'").fetchone() and db.execute("SELECT 1 FROM release_gate WHERE operation IS NOT NULL").fetchone():
            projection=",".join('"' + col.replace('"','""') + '"' for _,col,*_ in db.execute("PRAGMA table_info(master_planning_nodes)") if col!="heartbeat_at")
        if retention_policy_change and name == "conversation_segments":
            projection = ",".join('"' + column.replace('"', '""') + '"' for _, column, *_ in
                                  db.execute("PRAGMA table_info(conversation_segments)")
                                  if column != "retention_seconds")
        if "--sender-104-migration" in options and name == "master_pilot_sender_restorations":
            columns = [row[1] for row in db.execute(f"PRAGMA table_info({identifier})")]
            if schema != 104 or columns[-1] != "until_revoked" or db.execute(
                f"SELECT 1 FROM {identifier} WHERE until_revoked IS NOT 0 LIMIT 1"
            ).fetchone():
                raise ValueError("schema 104 must not extend an existing sender grant")
            projection = ",".join('"' + col.replace('"', '""') + '"' for col in columns[:-1])
        if "--nodes-114-migration" in options and name == "execution_nodes":
            columns = [row[1] for row in db.execute("PRAGMA table_info(execution_nodes)")]
            if schema != 114 or columns[-4:] != ["registration_scope", "node_priority", "verified_slots", "max_slots"] or db.execute(
                "SELECT 1 FROM execution_nodes WHERE registration_scope IS NOT 'project' OR node_priority IS NOT 0 OR verified_slots IS NOT 1 OR max_slots IS NOT 1 LIMIT 1"
            ).fetchone():
                raise ValueError("schema 114 changed legacy runner scope, priority or capacity")
            projection = ",".join('"' + col.replace('"', '""') + '"' for col in columns[:-4])
        if execution_node_planner_migration and name == "execution_nodes":
            assert schema == 89
            columns = [column for _, column, *_ in db.execute("PRAGMA table_info(execution_nodes)")]
            assert "planner_manifest" in columns
            assert not db.execute(
                "SELECT COUNT(*) FROM execution_nodes WHERE planner_manifest IS NOT 0"
            ).fetchone()[0], "schema 89 must not enable Planner for existing nodes"
            projection = ",".join('"' + column.replace('"', '""') + '"' for column in columns
                                  if column != "planner_manifest")
        rows = sorted(json.dumps(row, default=str) for row in db.execute(f"SELECT {projection} FROM {identifier}"))
        tables[name] = {"rows": len(rows), "sha256": hashlib.sha256(json.dumps(rows).encode()).hexdigest()}
    result = {"schema": schema, "tables": tables}
    if retention_policy_change:
        result["non180DaySegments"] = db.execute(
            "SELECT count(*) FROM conversation_segments WHERE retention_seconds<>15552000"
        ).fetchone()[0]
    print(json.dumps(result))
