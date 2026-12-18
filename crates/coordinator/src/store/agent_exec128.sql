-- Schema 128: ARCH-02 generic `agent-exec-v1` contract support in `browser_result_pending`.
-- Keeps full backward compatibility for legacy `workbench-explore-v1` while routing
-- general Worker Agent executions (`agent-exec-v1`) to Leader review on any outcome.

DROP VIEW IF EXISTS browser_result_pending;

CREATE VIEW browser_result_pending AS
 SELECT w.id work_id,w.task_id,w.digest,w.manifest,b.case_id,b.case_version,r.proposal_digest,
 x.activity_id,x.task_id child_id,a.id attempt_id,a.generation,a.evidence,a.runner_id,t.expectation,r.proposal
 FROM master_case_activity_workers x JOIN master_case_planning_basis b ON b.work_id=x.work_id AND b.case_id=x.case_id
 JOIN master_cases m ON m.id=b.case_id AND m.version=b.case_version
 JOIN master_planning_work w ON w.id=b.work_id AND w.state='ready'
 JOIN team_owners o ON o.task_id=w.task_id
 JOIN master_planning_results r ON r.work_id=w.id AND r.manifest_digest=w.digest AND r.proposal_digest=x.proposal_digest
 JOIN team_normal_exits e ON e.work_id=r.work_id AND e.generation=r.generation
 JOIN task_lifecycle_exclusive_children k ON k.parent_task_id=w.task_id AND k.child_task_id=x.task_id
 JOIN tasks t ON t.id=x.task_id AND t.status='submitted' AND t.role_id='test-worker'
 JOIN attempts a ON a.task_id=t.id AND a.status='submitted' AND a.outcome=t.outcome AND a.runner_id=o.runner_id
 JOIN execution_node_attempt_admissions ad ON ad.attempt_id=a.id
 WHERE (x.activity_id IN ('case-scope','browser-retest') OR x.activity_id LIKE 'browser-followup-%')
 AND CASE
     WHEN json_valid(t.expectation) AND json_extract(t.expectation,'$.kind')='workbench-explore-v1'
       THEN a.outcome='inconclusive'
     WHEN json_valid(t.expectation) AND json_extract(t.expectation,'$.kind')='agent-exec-v1'
       THEN a.outcome IN ('inconclusive','passed','failed')
     ELSE 0
 END
 AND a.generation=(SELECT max(generation) FROM attempts WHERE task_id=t.id)
 AND NOT EXISTS(SELECT 1 FROM browser_requirement_reviews v WHERE v.attempt_id=a.id AND NOT
   (v.decision='blocked' AND json_extract(v.report,'$.decision.choice')='retest' AND json_extract(v.report,'$.verified')<json_extract(v.report,'$.total')))
 AND NOT EXISTS(SELECT 1 FROM browser_fact_reviews WHERE attempt_id=a.id)
 AND NOT EXISTS(SELECT 1 FROM browser_result_reviews prev WHERE prev.attempt_id=a.id
     AND NOT(prev.decision='blocked' AND json_extract(prev.report,'$.decision.choice')='retest'))
 AND NOT EXISTS(SELECT 1 FROM master_case_activity_workers newer WHERE newer.work_id=x.work_id AND newer.task_id>x.task_id)
 AND NOT EXISTS(SELECT 1 FROM task_lifecycle_holds WHERE task_id IN(w.task_id,x.task_id))
 AND NOT EXISTS(SELECT 1 FROM shared_delivery_history WHERE task_id=w.task_id)
 AND NOT EXISTS(SELECT 1 FROM task_lifecycle_exclusive_children WHERE parent_task_id=w.task_id AND child_task_id NOT IN
 (SELECT task_id FROM master_case_activity_workers WHERE work_id=w.id AND (activity_id IN ('case-scope','browser-retest') OR activity_id LIKE 'browser-followup-%')));
