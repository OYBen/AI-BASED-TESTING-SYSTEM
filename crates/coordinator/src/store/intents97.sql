CREATE TABLE master_intent_parts(
 receipt_id INTEGER NOT NULL REFERENCES dingtalk_integration_receipts(id),
 ordinal INTEGER NOT NULL, intake_key TEXT NOT NULL REFERENCES master_intakes,
 kind TEXT NOT NULL, outcome TEXT NOT NULL, case_id INTEGER REFERENCES master_cases,
 task_id INTEGER REFERENCES tasks, references_json TEXT NOT NULL CHECK(json_valid(references_json)),
 PRIMARY KEY(receipt_id,ordinal), UNIQUE(intake_key,ordinal));
-- A single authenticated bot response covers all of the included delivery intents.
CREATE TRIGGER intent_dispatch AFTER UPDATE OF delivery ON master_bot_command_receipts
WHEN NEW.disposition='intent_summary' AND NEW.delivery='dispatching'
BEGIN
 INSERT INTO master_case_delivery_attempts
 SELECT delivery_key,'dispatching',unixepoch(),NULL FROM master_case_delivery_intents
 WHERE origin_receipt_id=NEW.receipt_id;
END;
CREATE TRIGGER intent_delivery AFTER UPDATE OF delivery ON master_bot_command_receipts
WHEN NEW.disposition='intent_summary' AND OLD.delivery='dispatching' AND NEW.delivery IN ('channel_accepted','unknown','failed')
BEGIN
 UPDATE master_case_delivery_attempts SET state=iif(NEW.delivery='channel_accepted','channel_accepted','unknown'),finished_at=unixepoch()
 WHERE state='dispatching' AND delivery_key IN (SELECT delivery_key FROM master_case_delivery_intents WHERE origin_receipt_id=NEW.receipt_id);
END;
CREATE TRIGGER intent_trace AFTER INSERT ON master_intent_parts BEGIN
 INSERT INTO agent_observation_events(event_key,workspace_id,project_id,intake_key,item_ordinal,case_id,task_id,agent_id,stage,kind,event_type,input_json,output_json,context_json,reason,config_version,created_at)
 SELECT 'intent:'||NEW.receipt_id||':'||NEW.ordinal,i.workspace_id,s.delivery_project_id,i.intake_key,NEW.ordinal,NEW.case_id,NEW.task_id,'master','S0','decision','intent_handled',
 json_object('kind',NEW.kind),json_object('outcome',NEW.outcome),'{}','原会话逐项授权与办理',a.version,unixepoch()
 FROM master_intakes i CROSS JOIN agent_observation_active a LEFT JOIN task_scopes s ON s.task_id=NEW.task_id WHERE i.intake_key=NEW.intake_key;
END;
CREATE TABLE master_shared_reply_guard(
 receipt_id INTEGER PRIMARY KEY REFERENCES dingtalk_integration_receipts(id),
 case_id INTEGER NOT NULL REFERENCES master_cases,projection_hash TEXT NOT NULL);
-- Per-receipt progression is independent of the short-lived card authorization.
CREATE TABLE master_clarification_rounds(
 receipt_id INTEGER PRIMARY KEY REFERENCES dingtalk_integration_receipts,
 case_id INTEGER NOT NULL REFERENCES master_cases,
 question_version INTEGER, case_version INTEGER NOT NULL,
 state TEXT NOT NULL CHECK(state IN ('asking','rephrased','paused','deferred','expired','completed')),
 question_count INTEGER NOT NULL CHECK(question_count BETWEEN 0 AND 5),
 progress INTEGER NOT NULL CHECK(progress IN (0,1)),
 recorded_at INTEGER NOT NULL,
 FOREIGN KEY(case_id,question_version) REFERENCES master_case_project_questions(case_id,version));
CREATE INDEX master_round_case ON master_clarification_rounds(case_id,case_version,receipt_id);
CREATE TABLE master_intent_question_budget(
 receipt_id INTEGER PRIMARY KEY REFERENCES dingtalk_integration_receipts,
 question_count INTEGER NOT NULL CHECK(question_count BETWEEN 0 AND 5),
 deferred INTEGER NOT NULL CHECK(deferred>=0));
