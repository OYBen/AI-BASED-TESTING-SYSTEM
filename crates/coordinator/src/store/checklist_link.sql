-- A case can refer to one other submitter’s existing execution. The original
-- planning/dispatch tables retain their unique ownership and lease invariants.
CREATE TABLE checklist_shared_tasks(
 case_id INTEGER PRIMARY KEY REFERENCES master_cases(id),
 task_id INTEGER NOT NULL REFERENCES master_case_main_tasks(task_id),
 request_digest TEXT NOT NULL, actor TEXT NOT NULL, created_at INTEGER NOT NULL);
CREATE INDEX checklist_shared_by_task ON checklist_shared_tasks(task_id);
CREATE VIEW checklist_case_tasks AS
 SELECT * FROM master_case_main_tasks UNION ALL SELECT * FROM checklist_shared_tasks;
CREATE TRIGGER checklist_share_once BEFORE INSERT ON checklist_shared_tasks
WHEN EXISTS(SELECT 1 FROM master_case_main_tasks WHERE case_id=NEW.case_id)
BEGIN SELECT RAISE(ABORT,'case already numbered'); END;
CREATE TRIGGER checklist_owner_once BEFORE INSERT ON master_case_main_tasks
WHEN EXISTS(SELECT 1 FROM checklist_shared_tasks WHERE case_id=NEW.case_id)
BEGIN SELECT RAISE(ABORT,'case already linked'); END;
CREATE TRIGGER checklist_link_observation AFTER INSERT ON checklist_shared_tasks
BEGIN
 INSERT INTO agent_observation_events(event_key,workspace_id,project_id,intake_key,item_ordinal,case_id,task_id,
 agent_id,stage,kind,event_type,input_json,output_json,context_json,reason,config_version,related_event_id,created_at)
 SELECT 'linked:'||c.id,i.workspace_id,s.delivery_project_id,i.intake_key,c.item_ordinal,c.id,NEW.task_id,
 'master','S4','decision','task_linked',json_object('case_version',c.version),json_object('task_id',NEW.task_id),
 '{}','目标、构建、环境、范围、质量及交付约定一致，沿原派发执行',a.version,
 (SELECT id FROM agent_observation_events WHERE case_id=c.id AND event_type='case_accepted'),NEW.created_at
 FROM master_cases c JOIN master_intakes i USING(intake_key)
 JOIN task_scopes s ON s.task_id=NEW.task_id CROSS JOIN agent_observation_active a WHERE c.id=NEW.case_id;
END;
