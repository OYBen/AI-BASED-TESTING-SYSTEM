-- Resolve the last effective control without changing execution history.
CREATE VIEW lifecycle_effective AS
SELECT c.task_id,c.version,c.action,
CASE c.action
 WHEN 'pause' THEN CASE WHEN draining THEN 'pausing' ELSE 'suspended' END
 WHEN 'cancel' THEN CASE WHEN draining THEN 'cancelling' ELSE 'cancelled' END
 WHEN 'stop' THEN CASE WHEN draining THEN 'stopping' ELSE 'execution_stopped' END
 ELSE 'active' END AS state, draining
FROM (SELECT r.*, (EXISTS(SELECT 1 FROM task_lifecycle_worker_targets t JOIN attempts a ON a.id=t.attempt_id
 WHERE t.task_id=r.task_id AND t.version=r.version AND a.status='stop_pending')
 OR EXISTS(SELECT 1 FROM task_lifecycle_planner_targets t JOIN master_planning_unreconciled_leases l
 ON l.work_id=t.work_id AND l.generation=t.generation WHERE t.task_id=r.task_id AND t.version=r.version AND l.loaded_at IS NOT NULL)
 OR (r.action IN ('pause','cancel','stop') AND EXISTS(
  SELECT 1 FROM master_planning_unreconciled_leases l JOIN master_planning_work w ON w.id=l.work_id
  WHERE w.task_id=r.task_id AND l.loaded_at IS NOT NULL))) draining
 FROM task_lifecycle_current r) c;

CREATE TABLE team_resumes(task_id INTEGER NOT NULL,version INTEGER NOT NULL,work_id INTEGER NOT NULL,
 previous_runner TEXT NOT NULL,previous_generation INTEGER NOT NULL,proposal_digest TEXT,runner_id TEXT,generation INTEGER,accepted INTEGER,reason TEXT,
 PRIMARY KEY(task_id,version),FOREIGN KEY(task_id,version) REFERENCES task_lifecycle_requests(task_id,version));
CREATE VIEW team_resume_pending AS SELECT h.* FROM team_resumes h
 JOIN task_lifecycle_current r USING(task_id,version) WHERE h.accepted IS NULL AND r.action='resume';

CREATE TRIGGER resume_context_accept AFTER UPDATE OF accepted_at ON master_planning_leases
WHEN NEW.accepted_at IS NOT NULL AND OLD.accepted_at IS NULL BEGIN
 UPDATE team_resumes SET runner_id=NEW.runner_id,generation=NEW.generation,accepted=NEW.accepted_at,
 reason=CASE WHEN previous_runner=NEW.runner_id THEN 'original' ELSE 'original_unavailable' END
 WHERE work_id=NEW.work_id AND accepted IS NULL AND NEW.generation>previous_generation
 AND EXISTS(SELECT 1 FROM team_resume_pending h WHERE h.task_id=team_resumes.task_id AND h.version=team_resumes.version);
END;

DROP VIEW team_owners;
CREATE VIEW team_owners AS
 SELECT l.runner_id,w.task_id FROM master_planning_leases l
 JOIN master_planning_work w ON w.id=l.work_id JOIN tasks t ON t.id=w.task_id
 WHERE l.accepted_at IS NOT NULL
 AND NOT EXISTS(SELECT 1 FROM master_case_completions x WHERE x.task_id=w.task_id)
 AND NOT EXISTS(SELECT 1 FROM master_planning_leases newer JOIN master_planning_work nw ON nw.id=newer.work_id
   WHERE nw.task_id=w.task_id AND newer.accepted_at IS NOT NULL AND newer.rowid>l.rowid)
 AND NOT EXISTS(SELECT 1 FROM lifecycle_effective e WHERE e.task_id=w.task_id AND e.state IN ('cancelled','suspended'))
 AND NOT EXISTS(SELECT 1 FROM team_resume_pending h WHERE h.task_id=w.task_id)
 AND (t.status NOT IN ('stopped','cancelled','closed') OR EXISTS(SELECT 1 FROM lifecycle_effective e WHERE e.task_id=t.id AND e.draining));
DROP VIEW team_assignments;
CREATE VIEW team_assignments AS
 SELECT a.task_id,coalesce(o.runner_id,l.runner_id) runner_id FROM master_case_activity_workers a
 JOIN master_planning_results r ON a.work_id=r.work_id JOIN master_planning_work w ON w.id=a.work_id
 JOIN master_planning_leases l ON l.work_id=r.work_id AND l.generation=r.generation
 LEFT JOIN team_owners o ON o.task_id=w.task_id;

-- An original plan stays frozen. A continuation can finish without producing another plan.
CREATE VIEW team_plan_proof AS
 SELECT work_id,generation,manifest_digest,submitted_at FROM master_planning_results
 UNION ALL SELECT h.work_id,h.generation,r.manifest_digest,h.accepted
 FROM team_resumes h JOIN master_planning_results r ON r.work_id=h.work_id AND r.proposal_digest=h.proposal_digest
 WHERE h.accepted IS NOT NULL AND h.generation>r.generation;
DROP VIEW master_planning_unreconciled_leases;
CREATE VIEW master_planning_unreconciled_leases AS
SELECT l.* FROM master_planning_leases l WHERE NOT EXISTS (
 SELECT 1 FROM master_planning_stop_commands c JOIN master_planning_exit_receipts e ON e.command_id=c.id
 WHERE c.work_id=l.work_id AND c.generation=l.generation)
AND NOT EXISTS(SELECT 1 FROM team_normal_exits x JOIN team_plan_proof r USING(work_id,generation)
 WHERE x.work_id=l.work_id AND x.generation=l.generation AND r.manifest_digest=l.manifest_digest);

CREATE TABLE team_resume_reads(work_id INTEGER NOT NULL,generation INTEGER NOT NULL,
 version INTEGER NOT NULL,context_digest TEXT NOT NULL,loaded INTEGER NOT NULL,acknowledged INTEGER,
 PRIMARY KEY(work_id,generation),FOREIGN KEY(work_id,generation) REFERENCES master_planning_leases(work_id,generation));
