-- Receipt ids are immutable question versions. Responses are not provider results.
CREATE TABLE checklist_dialog(
 receipt INTEGER PRIMARY KEY REFERENCES dingtalk_integration_receipts(id),
 case_id INTEGER NOT NULL,case_version INTEGER NOT NULL, project TEXT NOT NULL,
 kind TEXT NOT NULL CHECK(kind IN ('question','answer','firmware')),
 question INTEGER UNIQUE REFERENCES checklist_dialog(receipt),
 basis TEXT, value TEXT, created_at INTEGER NOT NULL,
 FOREIGN KEY(case_id,case_version,project) REFERENCES checklist_instances,
 CHECK((kind='answer')=(question IS NOT NULL)));
CREATE INDEX checklist_dialog_case ON checklist_dialog(case_id,case_version,kind,receipt);
CREATE TRIGGER checklist_dialog_trace AFTER INSERT ON checklist_dialog
BEGIN
 INSERT INTO agent_observation_events(event_key,workspace_id,project_id,intake_key,item_ordinal,case_id,task_id,
 agent_id,stage,kind,event_type,input_json,output_json,context_json,reason,config_version,related_event_id,created_at)
 SELECT 'dialog:'||NEW.receipt,e.workspace_id,e.project_id,e.intake_key,e.item_ordinal,e.case_id,e.task_id,
 'master','S4',iif(NEW.kind='question','decision','feedback'),'checklist_'||NEW.kind,
 json_object('case_version',NEW.case_version,'question_id',coalesce(NEW.question,NEW.receipt)),
 json_object('field_id',iif(NEW.kind='firmware','temporary:firmware','I040')),'{}',
 CASE NEW.kind WHEN 'question' THEN '来源冲突，向原单聊询问适用目标' WHEN 'answer' THEN '原委托人已选择适用目标' ELSE '原委托人提供本办件临时信息' END,
 e.config_version,coalesce((SELECT id FROM agent_observation_events WHERE event_key='dialog:'||NEW.question),e.id),NEW.created_at
 FROM checklist_instances f JOIN agent_observation_events e ON e.id=f.event_id
 WHERE f.case_id=NEW.case_id AND f.case_version=NEW.case_version AND f.project=NEW.project;
END;
