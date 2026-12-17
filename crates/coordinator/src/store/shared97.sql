-- Each sender retains a separate, immutable delivery history. The planning
-- owner and the shared task are never rewritten by a personal change.
CREATE TABLE shared_delivery_history(
 case_id INTEGER NOT NULL REFERENCES master_cases,revision INTEGER NOT NULL,
 task_id INTEGER NOT NULL REFERENCES tasks,task_version INTEGER NOT NULL,
 material_version INTEGER NOT NULL,build TEXT NOT NULL,scope TEXT NOT NULL,
 state TEXT NOT NULL CHECK(state IN ('OPEN','WITHDRAWN','SETTLED')),
 reason TEXT NOT NULL,report_id INTEGER REFERENCES report_snapshots(review_id),
 at INTEGER NOT NULL,PRIMARY KEY(case_id,revision),
 FOREIGN KEY(case_id,material_version) REFERENCES master_case_material_updates(case_id,version));
CREATE VIEW shared_current_delivery AS
 SELECT d.* FROM shared_delivery_history d WHERE d.revision=(SELECT max(revision) FROM shared_delivery_history WHERE case_id=d.case_id);
CREATE TABLE shared_delivery_actions(
 case_id INTEGER NOT NULL REFERENCES master_cases,operation_id TEXT NOT NULL,
 actor TEXT NOT NULL,request_digest TEXT NOT NULL,action TEXT NOT NULL,
 response TEXT NOT NULL,at INTEGER NOT NULL,PRIMARY KEY(case_id,operation_id));
CREATE TABLE shared_history_followups(
 case_id INTEGER PRIMARY KEY REFERENCES master_cases,
 original_case INTEGER NOT NULL REFERENCES master_cases,
 original_revision INTEGER NOT NULL,kind TEXT NOT NULL CHECK(kind IN ('supplement','rerun','criteria_change','independent')),
 FOREIGN KEY(original_case,original_revision) REFERENCES shared_delivery_history(case_id,revision));
CREATE VIEW shared_initial_delivery AS
 SELECT c.case_id,1 AS revision,c.task_id,s.scope_version,m.version,m.target_build,m.test_scope,
 'OPEN' AS state,'linked' AS reason,NULL AS report_id,c.created_at
 FROM checklist_case_tasks c JOIN task_scopes s ON s.task_id=c.task_id
 JOIN master_case_material_updates m ON m.case_id=c.case_id
 AND m.version=(SELECT max(version) FROM master_case_material_updates WHERE case_id=c.case_id)
 WHERE EXISTS(SELECT 1 FROM checklist_shared_tasks a WHERE a.task_id=c.task_id);
INSERT INTO shared_delivery_history SELECT * FROM shared_initial_delivery;
CREATE TRIGGER record_distinct_deliveries AFTER INSERT ON checklist_shared_tasks BEGIN
 INSERT OR IGNORE INTO shared_delivery_history SELECT * FROM shared_initial_delivery WHERE task_id=NEW.task_id;
END;
-- An archived report must cover this exact whole activity. Multi-activity
-- reports and outstanding scope additions cannot settle a ticket implicitly.
CREATE VIEW shared_verified_reports AS
 SELECT d.case_id,d.task_id,d.task_version,d.material_version,d.build,d.scope,r.id AS review_id,
 r.source_task_id,rep.created_at
 FROM shared_current_delivery d JOIN task_scopes s ON s.task_id=d.task_id AND s.scope_version=d.task_version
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
CREATE TRIGGER settle_shared_report AFTER INSERT ON report_snapshots
 WHEN EXISTS(SELECT 1 FROM shared_verified_reports WHERE review_id=NEW.review_id)
BEGIN
 INSERT INTO shared_delivery_history
 SELECT d.case_id,d.revision+1,d.task_id,d.task_version,d.material_version,d.build,d.scope,
 'SETTLED','system:verified_activity_report',NEW.review_id,NEW.created_at
 FROM shared_current_delivery d JOIN shared_verified_reports v ON v.case_id=d.case_id AND v.review_id=NEW.review_id
 WHERE d.state='OPEN';
END;
CREATE TRIGGER shared_delivery_audit AFTER INSERT ON shared_delivery_history BEGIN
 INSERT INTO agent_observation_events(event_key,workspace_id,project_id,intake_key,item_ordinal,case_id,task_id,
 agent_id,stage,kind,event_type,input_json,output_json,context_json,reason,config_version,related_event_id,created_at)
 SELECT 'delivery:'||NEW.case_id||':'||NEW.revision,i.workspace_id,s.delivery_project_id,i.intake_key,c.item_ordinal,c.id,NEW.task_id,
 'master','S6','feedback','delivery_revision',json_object('task_version',NEW.task_version),
 json_object('delivery_version',NEW.revision,'state',NEW.state),'{}',NEW.reason,a.version,
 (SELECT max(id) FROM agent_observation_events WHERE case_id=c.id),NEW.at
 FROM master_cases c JOIN master_intakes i USING(intake_key) JOIN task_scopes s ON s.task_id=NEW.task_id
 CROSS JOIN agent_observation_active a WHERE c.id=NEW.case_id;
END;
CREATE TABLE shared_scope_decisions(
 case_id INTEGER NOT NULL, revision INTEGER NOT NULL,
 work_id INTEGER NOT NULL,generation INTEGER NOT NULL,
 decision TEXT NOT NULL CHECK(decision IN ('merge','independent')),
 reason TEXT NOT NULL, runner_id TEXT NOT NULL, decided_at INTEGER NOT NULL,
 new_case INTEGER REFERENCES master_cases(id),new_task INTEGER REFERENCES tasks(id),
 PRIMARY KEY(case_id,revision),
 FOREIGN KEY(case_id,revision) REFERENCES shared_delivery_history(case_id,revision),
 FOREIGN KEY(work_id,generation) REFERENCES master_planning_leases(work_id,generation));
