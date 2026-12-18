SELECT w.task_id AS parent_id,x.lease_expires_at,
 (SELECT max(e.at) FROM events e WHERE e.attempt_id=x.id AND e.kind='checkpoint') AS since
 FROM master_case_activity_workers a JOIN master_planning_work w ON w.id=a.work_id
 JOIN attempts x ON x.task_id=a.task_id AND x.status='running'
 JOIN tasks t ON t.id=a.task_id AND t.status='running'
 JOIN execution_node_attempt_admissions ad ON ad.attempt_id=x.id
 WHERE json_extract(x.checkpoint,'$.execution_kind') IN ('browser_exploration','agent_exec_v1')
 AND json_extract(x.checkpoint,'$.phase')='login_required'
 AND json_extract(x.checkpoint,'$.plan_digest')=a.proposal_digest
 AND NOT EXISTS (SELECT 1 FROM task_lifecycle_holds h WHERE h.task_id IN(w.task_id,t.id))