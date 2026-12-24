CREATE TABLE agent_capability_recovery(
  work_id INTEGER NOT NULL REFERENCES master_planning_work(id),attempt_id INTEGER PRIMARY KEY REFERENCES attempts(id),
  assist_id TEXT NOT NULL UNIQUE REFERENCES runtime_assist_requests(id), capability TEXT NOT NULL,
  created_at INTEGER NOT NULL, UNIQUE(work_id,capability)
);
DROP VIEW team_plan_proof;
CREATE VIEW team_plan_proof AS
 SELECT work_id,generation,manifest_digest,submitted_at FROM master_planning_results
 UNION ALL SELECT h.work_id,h.generation,r.manifest_digest,h.accepted
 FROM team_resumes h JOIN master_planning_results r ON r.work_id=h.work_id AND r.proposal_digest=h.proposal_digest
 WHERE h.accepted IS NOT NULL AND h.generation>r.generation
 UNION SELECT work_id,generation,manifest_digest,submitted_at FROM browser_assessments
 UNION SELECT l.work_id,l.generation,l.manifest_digest,e.created_at
 FROM runtime_assist_events e JOIN runtime_assist_requests ra ON ra.id=e.assist_id
 JOIN master_planning_work w ON w.task_id=ra.task_id
 JOIN master_planning_leases l ON l.work_id=w.id AND l.generation=json_extract(e.detail,'$.leader_generation')
 WHERE e.event='leader_dispatched_worker' AND e.actor_id='test-leader' AND l.accepted_at IS NOT NULL
 AND EXISTS(SELECT 1 FROM master_case_activity_workers x WHERE x.work_id=l.work_id AND x.task_id=json_extract(e.detail,'$.child_task_id'));
