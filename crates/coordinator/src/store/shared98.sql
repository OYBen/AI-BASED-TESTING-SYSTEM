DROP VIEW shared_verified_reports;
CREATE VIEW shared_report_history AS
 SELECT d.revision AS delivery_revision,d.case_id,d.task_id,d.task_version,d.material_version,d.build,d.scope,r.id AS review_id,
 r.source_task_id,rep.created_at
 FROM shared_delivery_history d JOIN task_scopes s ON s.task_id=d.task_id AND s.scope_version=d.task_version
 JOIN master_planning_work w ON w.task_id=d.task_id AND w.scope_version=d.task_version
 JOIN master_case_activity_workers a ON a.work_id=w.id AND a.activity_id='case-scope'
 JOIN master_case_planning_basis b ON b.work_id=w.id AND b.case_id=a.case_id
 JOIN task_scopes worker ON worker.task_id=a.task_id AND worker.workspace_id=s.workspace_id AND worker.delivery_project_id=s.delivery_project_id
 JOIN reviews r ON r.source_task_id=a.task_id AND r.status='archived' AND r.decision='approve' AND r.source_outcome='passed'
 JOIN attempts wa ON wa.id=r.source_attempt_id AND wa.task_id=r.source_task_id AND wa.status='submitted' AND wa.outcome='passed'
 JOIN attempts au ON au.id=r.auditor_attempt_id AND au.task_id=r.auditor_task_id AND au.status='submitted' AND au.runner_id<>wa.runner_id
 JOIN report_snapshots rep ON rep.review_id=r.id
 WHERE json_extract(w.manifest,'$.case_basis.target_build')=d.build
 AND json_extract(w.manifest,'$.case_basis.test_scope')=d.scope
 AND json_extract(rep.document,'$.source_task_id')=a.task_id
 AND json_extract(rep.document,'$.business_outcome')='passed'
 AND json_extract(rep.document,'$.target_build_id')=d.build
 AND json_extract(rep.document,'$.workspace_id')=s.workspace_id
 AND json_extract(rep.document,'$.project_id')=s.delivery_project_id
 AND length(trim(json_extract(rep.document,'$.target_environment')))>0
 AND instr('；'||replace(replace(d.scope,';','；'),':','：')||'；','；环境：'||json_extract(rep.document,'$.target_environment')||'；')>0
 AND EXISTS(SELECT 1 FROM evidence_uploads e JOIN json_each(r.source_evidence) j ON json_extract(j.value,'$.digest')=e.digest WHERE e.attempt_id=wa.id)
 AND EXISTS(SELECT 1 FROM evidence_uploads e WHERE e.attempt_id=au.id)
 AND NOT EXISTS(SELECT 1 FROM product_defects f WHERE f.source_task_id=a.task_id AND f.status<>'closed');
CREATE VIEW shared_verified_reports AS
 SELECT h.* FROM shared_report_history h JOIN shared_current_delivery c
 ON c.case_id=h.case_id AND c.revision=h.delivery_revision;
CREATE TABLE shared_export_workers(
 case_id INTEGER PRIMARY KEY,revision INTEGER NOT NULL,task_id INTEGER NOT NULL UNIQUE REFERENCES tasks(id),
 work_id INTEGER NOT NULL,generation INTEGER NOT NULL,parent_task_id INTEGER NOT NULL REFERENCES tasks(id),
 created_at INTEGER NOT NULL,
 FOREIGN KEY(case_id,revision) REFERENCES shared_scope_decisions(case_id,revision),
 FOREIGN KEY(work_id,generation) REFERENCES master_planning_leases(work_id,generation));
CREATE VIEW shared_export_reports AS
 SELECT x.case_id,x.task_id,x.parent_task_id,x.revision+1 delivery_revision,r.id report_id,
 r.source_outcome outcome,rep.created_at
 FROM shared_export_workers x
 JOIN shared_delivery_history d ON d.case_id=x.case_id AND d.revision=x.revision+1
   AND d.task_id=x.parent_task_id AND d.reason='leader_merged_scope'
 JOIN task_scopes p ON p.task_id=x.parent_task_id AND p.scope_version=d.task_version
 JOIN task_scopes s ON s.task_id=x.task_id AND s.workspace_id=p.workspace_id AND s.delivery_project_id=p.delivery_project_id
 JOIN workspace_task_baselines b ON b.task_id=x.task_id AND b.scope_version=s.scope_version
   AND b.workspace_id=s.workspace_id AND b.project_id=s.delivery_project_id AND b.target_build='O-241'
   AND b.target_environment='synthetic-local' AND json_extract(b.expectation,'$.kind')='refund_export_v1'
 JOIN reviews r ON r.source_task_id=x.task_id AND r.status='archived' AND r.decision='approve'
 JOIN attempts a ON a.id=r.source_attempt_id AND a.task_id=x.task_id AND a.status='submitted'
   AND a.outcome=r.source_outcome AND a.role_id='test-worker'
 JOIN attempt_delivery_scopes link ON link.attempt_id=a.id AND link.scope_version=b.scope_version
   AND link.workspace_id=b.workspace_id AND link.project_id=b.project_id
 JOIN attempts audit ON audit.id=r.auditor_attempt_id AND audit.task_id=r.auditor_task_id
   AND audit.status='submitted' AND audit.runner_id<>a.runner_id AND audit.role_id='test-auditor'
 JOIN report_snapshots rep ON rep.review_id=r.id
 WHERE json_extract(rep.document,'$.source_task_id')=x.task_id
   AND json_extract(rep.document,'$.report_id')=r.id
   AND json_extract(rep.document,'$.business_outcome')=r.source_outcome
   AND json_extract(rep.document,'$.target_build_id')=b.target_build
   AND json_extract(rep.document,'$.target_environment')=b.target_environment
   AND json_extract(rep.document,'$.workspace_id')=b.workspace_id
   AND json_extract(rep.document,'$.project_id')=b.project_id
   AND EXISTS(SELECT 1 FROM json_each(r.source_evidence) ref JOIN evidence_uploads eu
     ON eu.attempt_id=a.id AND eu.digest=json_extract(ref.value,'$.digest'))
   AND EXISTS(SELECT 1 FROM evidence_uploads WHERE attempt_id=audit.id);

-- Workers may now belong to the other delivery and be issued before the
-- original planning proposal. Use the actor's actual case for all four events.
DROP TRIGGER obs_worker_issued;
CREATE TRIGGER obs_worker_issued AFTER INSERT ON master_case_activity_workers
BEGIN
 INSERT INTO agent_observation_events(event_key,workspace_id,project_id,intake_key,item_ordinal,case_id,task_id,work_id,generation,
   agent_id,stage,kind,event_type,input_json,output_json,context_json,reason,config_version,related_event_id,created_at)
 SELECT 'worker_issued:'||NEW.case_id||':'||NEW.activity_id,i.workspace_id,coalesce(s.delivery_project_id,i.project_id),i.intake_key,c.item_ordinal,c.id,t.task_id,w.id,coalesce((SELECT generation FROM shared_export_workers WHERE task_id=NEW.task_id),(SELECT generation FROM master_planning_results WHERE work_id=w.id)),
   'master','S6','decision','worker_issued',json_object('proposal_digest',NEW.proposal_digest),json_object('activity_id',NEW.activity_id,'worker_task_id',NEW.task_id),
   json_object('used',NULL,'knowledge',NULL,'memory',NULL,'skill',NULL),'仅派发已就绪的活动',a.version,(SELECT id FROM agent_observation_events WHERE case_id=c.id AND ((event_type='leader_result' AND work_id=w.id) OR (NEW.activity_id='refund-export' AND event_type='delivery_revision')) ORDER BY id DESC LIMIT 1),coalesce((SELECT created_at FROM shared_export_workers WHERE task_id=NEW.task_id),(SELECT submitted_at FROM master_planning_results WHERE work_id=w.id),unixepoch())
 FROM master_planning_work w JOIN master_cases c ON c.id=NEW.case_id JOIN master_intakes i ON i.intake_key=c.intake_key
 LEFT JOIN checklist_case_tasks t ON t.case_id=c.id LEFT JOIN task_scopes s ON s.task_id=t.task_id
 CROSS JOIN agent_observation_active a WHERE w.id=NEW.work_id
 ON CONFLICT(event_key) DO NOTHING;
END;
DROP TRIGGER obs_worker_claim;
CREATE TRIGGER obs_worker_claim AFTER INSERT ON attempts
BEGIN
 INSERT INTO agent_observation_events(event_key,workspace_id,project_id,intake_key,item_ordinal,case_id,task_id,work_id,generation,
   agent_id,stage,kind,event_type,input_json,output_json,context_json,reason,config_version,related_event_id,created_at)
 SELECT 'worker_claim:'||NEW.id,i.workspace_id,coalesce(s.delivery_project_id,i.project_id),i.intake_key,c.item_ordinal,c.id,t.task_id,w.id,NEW.generation,
   'test-worker','S6','log','worker_claim',json_object('activity_id',k.activity_id),json_object('attempt_id',NEW.id,'worker_task_id',NEW.task_id),
   json_object('used',NULL,'knowledge',NULL,'memory',NULL,'skill',NULL),'实际取得活动租约',a.version,(SELECT id FROM agent_observation_events WHERE event_key='worker_issued:'||k.case_id||':'||k.activity_id),unixepoch()
 FROM master_planning_work w JOIN master_case_activity_workers k ON k.work_id=w.id JOIN master_cases c ON c.id=k.case_id JOIN master_intakes i ON i.intake_key=c.intake_key
 LEFT JOIN checklist_case_tasks t ON t.case_id=c.id LEFT JOIN task_scopes s ON s.task_id=t.task_id
 CROSS JOIN agent_observation_active a WHERE k.task_id=NEW.task_id
 ON CONFLICT(event_key) DO NOTHING;
END;
DROP TRIGGER obs_worker_result;
CREATE TRIGGER obs_worker_result AFTER UPDATE OF status ON attempts WHEN NEW.status='submitted' AND OLD.status<>'submitted'
BEGIN
 INSERT INTO agent_observation_events(event_key,workspace_id,project_id,intake_key,item_ordinal,case_id,task_id,work_id,generation,
   agent_id,stage,kind,event_type,input_json,output_json,context_json,reason,config_version,related_event_id,created_at)
 SELECT 'worker_result:'||NEW.id,i.workspace_id,coalesce(s.delivery_project_id,i.project_id),i.intake_key,c.item_ordinal,c.id,t.task_id,w.id,NEW.generation,
   'test-worker','S6','feedback','worker_result',json_object('attempt_id',NEW.id),json_object('outcome',NEW.outcome),
   json_object('used',NULL,'knowledge',NULL,'memory',NULL,'skill',NULL),'活动结果提交',a.version,(SELECT id FROM agent_observation_events WHERE event_key='worker_issued:'||k.case_id||':'||k.activity_id),unixepoch()
 FROM master_planning_work w JOIN master_case_activity_workers k ON k.work_id=w.id JOIN master_cases c ON c.id=k.case_id JOIN master_intakes i ON i.intake_key=c.intake_key
 LEFT JOIN checklist_case_tasks t ON t.case_id=c.id LEFT JOIN task_scopes s ON s.task_id=t.task_id
 CROSS JOIN agent_observation_active a WHERE k.task_id=NEW.task_id
 ON CONFLICT(event_key) DO NOTHING;
END;
DROP TRIGGER obs_review_decision;
CREATE TRIGGER obs_review_decision AFTER UPDATE OF decision ON reviews WHEN NEW.decision IS NOT NULL AND OLD.decision IS NULL
BEGIN
 INSERT INTO agent_observation_events(event_key,workspace_id,project_id,intake_key,item_ordinal,case_id,task_id,work_id,generation,
   agent_id,stage,kind,event_type,input_json,output_json,context_json,reason,config_version,related_event_id,created_at)
 SELECT 'review_decision:'||NEW.id,i.workspace_id,coalesce(s.delivery_project_id,i.project_id),i.intake_key,c.item_ordinal,c.id,t.task_id,w.id,NULL,
   'test-auditor','S6','feedback','review_decision',json_object('review_id',NEW.id,'attempt_id',NEW.source_attempt_id),json_object('decision',NEW.decision,'rework_task_id',NEW.rework_task_id),
   json_object('used',NULL,'knowledge',NULL,'memory',NULL,'skill',NULL),'独立审核结论及返工关联',a.version,(SELECT id FROM agent_observation_events WHERE event_key='worker_issued:'||k.case_id||':'||k.activity_id),coalesce(NEW.reviewed_at,unixepoch())
 FROM master_planning_work w JOIN master_case_activity_workers k ON k.work_id=w.id JOIN master_cases c ON c.id=k.case_id JOIN master_intakes i ON i.intake_key=c.intake_key
 LEFT JOIN checklist_case_tasks t ON t.case_id=c.id LEFT JOIN task_scopes s ON s.task_id=t.task_id
 CROSS JOIN agent_observation_active a WHERE k.task_id=NEW.source_task_id
 ON CONFLICT(event_key) DO NOTHING;
END;
