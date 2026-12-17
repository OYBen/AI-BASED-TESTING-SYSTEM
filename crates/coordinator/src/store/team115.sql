CREATE TABLE team_normal_exits(
 work_id INTEGER NOT NULL,generation INTEGER NOT NULL, inspector_digest TEXT NOT NULL,
 evidence TEXT NOT NULL, observed_at INTEGER NOT NULL, recorded_at INTEGER NOT NULL,
 PRIMARY KEY(work_id,generation), FOREIGN KEY(work_id,generation) REFERENCES master_planning_leases(work_id,generation)
);
DROP VIEW master_planning_unreconciled_leases;
CREATE VIEW master_planning_unreconciled_leases AS
SELECT l.* FROM master_planning_leases l WHERE NOT EXISTS (
 SELECT 1 FROM master_planning_stop_commands c JOIN master_planning_exit_receipts e ON e.command_id=c.id
 WHERE c.work_id=l.work_id AND c.generation=l.generation)
AND NOT EXISTS(SELECT 1 FROM team_normal_exits x JOIN master_planning_results r USING(work_id,generation)
 WHERE x.work_id=l.work_id AND x.generation=l.generation AND r.manifest_digest=l.manifest_digest);
CREATE VIEW team_owners AS
SELECT DISTINCT l.runner_id,w.task_id FROM master_planning_leases l
JOIN master_planning_work w ON w.id=l.work_id JOIN tasks t ON t.id=w.task_id
WHERE l.accepted_at IS NOT NULL AND t.status NOT IN ('stopped','cancelled','closed')
 AND NOT EXISTS(SELECT 1 FROM master_case_completions x WHERE x.task_id=w.task_id)
 AND NOT EXISTS(SELECT 1 FROM master_planning_leases next WHERE next.work_id=l.work_id
 AND next.generation>l.generation AND next.accepted_at IS NOT NULL);

CREATE TABLE team_auditor_nodes(node_id TEXT PRIMARY KEY REFERENCES execution_nodes(id));
CREATE VIEW team_assignments AS
 SELECT a.task_id,l.runner_id FROM master_case_activity_workers a
 JOIN master_planning_results r ON a.work_id=r.work_id
 JOIN master_planning_leases l ON l.work_id=r.work_id AND l.generation=r.generation;
CREATE TABLE team_current_rounds(work_id INTEGER,generation INTEGER,PRIMARY KEY(work_id,generation));
CREATE TRIGGER team_track_new_leases AFTER INSERT ON master_planning_leases BEGIN
 INSERT INTO team_current_rounds VALUES(NEW.work_id,NEW.generation);
END;
