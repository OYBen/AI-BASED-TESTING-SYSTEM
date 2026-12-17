CREATE TABLE agent_observation_configs(
 version TEXT PRIMARY KEY,parent_version TEXT REFERENCES agent_observation_configs(version),
 digest TEXT NOT NULL,manifest_json TEXT NOT NULL,created_at INTEGER NOT NULL);
CREATE TABLE agent_observation_active(id INTEGER PRIMARY KEY CHECK(id=1),version TEXT NOT NULL REFERENCES agent_observation_configs);
CREATE TABLE agent_observation_events(
 id INTEGER PRIMARY KEY,event_key TEXT NOT NULL UNIQUE,workspace_id TEXT NOT NULL,project_id TEXT,
 intake_key TEXT NOT NULL,item_ordinal INTEGER,case_id INTEGER,task_id INTEGER,work_id INTEGER,generation INTEGER,
 agent_id TEXT NOT NULL,stage TEXT NOT NULL,kind TEXT NOT NULL,event_type TEXT NOT NULL,
 input_json TEXT NOT NULL,output_json TEXT NOT NULL,context_json TEXT NOT NULL,reason TEXT NOT NULL,
 config_version TEXT NOT NULL REFERENCES agent_observation_configs(version),related_event_id INTEGER,created_at INTEGER NOT NULL);
CREATE INDEX agent_obs_workspace ON agent_observation_events(workspace_id,created_at,id);
CREATE INDEX agent_obs_case ON agent_observation_events(case_id,event_type,id);
CREATE INDEX agent_obs_work ON agent_observation_events(work_id,event_type,id);
CREATE INDEX agent_obs_feedback ON agent_observation_events(related_event_id);
CREATE INDEX agent_obs_intake ON agent_observation_events(intake_key,generation,event_type);

CREATE TRIGGER obs_received AFTER INSERT ON master_intakes WHEN NEW.mode='master'
BEGIN
 INSERT INTO agent_observation_events(event_key,workspace_id,project_id,intake_key,item_ordinal,case_id,task_id,work_id,generation,
   agent_id,stage,kind,event_type,input_json,output_json,context_json,reason,config_version,related_event_id,created_at)
 SELECT 'received:'||NEW.intake_key,i.workspace_id,i.project_id,i.intake_key,NULL,NULL,NULL,NULL,i.generation,
   'master','S0','log','received',json_object('fingerprint',i.fingerprint),json_object('state',i.state),
   json_object('used',NULL,'knowledge',NULL,'memory',NULL,'skill',NULL),'渠道收件持久化',a.version,NULL,NEW.received_at
 FROM master_intakes i
 
 CROSS JOIN agent_observation_active a WHERE i.intake_key=NEW.intake_key
 ON CONFLICT(event_key) DO NOTHING;
END;

CREATE TRIGGER obs_turn_started AFTER INSERT ON master_turns
BEGIN
 INSERT INTO agent_observation_events(event_key,workspace_id,project_id,intake_key,item_ordinal,case_id,task_id,work_id,generation,
   agent_id,stage,kind,event_type,input_json,output_json,context_json,reason,config_version,related_event_id,created_at)
 SELECT 'turn_started:'||NEW.intake_key||':'||NEW.generation,i.workspace_id,i.project_id,i.intake_key,NULL,NULL,NULL,NULL,i.generation,
   'master','S0','log','turn_started',json_object('input_digest',NEW.input_digest),json_object('state',NEW.state),
   json_object('used',NULL,'knowledge',NULL,'memory',NULL,'skill',NULL),'本轮输入冻结',a.version,NULL,i.updated_at
 FROM master_intakes i
 
 CROSS JOIN agent_observation_active a WHERE i.intake_key=NEW.intake_key
 ON CONFLICT(event_key) DO NOTHING;
END;

CREATE TRIGGER obs_case_accepted AFTER INSERT ON master_cases
BEGIN
 INSERT INTO agent_observation_events(event_key,workspace_id,project_id,intake_key,item_ordinal,case_id,task_id,work_id,generation,
   agent_id,stage,kind,event_type,input_json,output_json,context_json,reason,config_version,related_event_id,created_at)
 SELECT 'case_accepted:'||NEW.id,i.workspace_id,coalesce(s.delivery_project_id,i.project_id),i.intake_key,c.item_ordinal,c.id,t.task_id,NULL,i.generation,
   'master','S0','decision','case_accepted',json_object('item_digest',NEW.item_digest),json_object('case_id',NEW.id),
   json_object('used',CASE WHEN EXISTS(SELECT 1 FROM master_model_receipts WHERE intake_key=i.intake_key AND generation=i.generation) THEN 'prompt' END,'knowledge',NULL,'memory',NULL,'skill',NULL,'model',(SELECT model_id FROM master_model_receipts WHERE intake_key=i.intake_key AND generation=i.generation)),'事项受理及给受理号',coalesce((SELECT config_version FROM agent_observation_events WHERE intake_key=i.intake_key AND generation=i.generation AND event_type='turn_started'),a.version),NULL,NEW.created_at
 FROM master_cases c JOIN master_intakes i ON i.intake_key=c.intake_key
 LEFT JOIN master_case_main_tasks t ON t.case_id=c.id LEFT JOIN task_scopes s ON s.task_id=t.task_id
 CROSS JOIN agent_observation_active a WHERE c.id=NEW.id
 ON CONFLICT(event_key) DO NOTHING;
END;

CREATE TRIGGER obs_project_question AFTER INSERT ON master_case_project_questions
BEGIN
 INSERT INTO agent_observation_events(event_key,workspace_id,project_id,intake_key,item_ordinal,case_id,task_id,work_id,generation,
   agent_id,stage,kind,event_type,input_json,output_json,context_json,reason,config_version,related_event_id,created_at)
 SELECT 'project_question:'||NEW.case_id||':'||NEW.version,i.workspace_id,coalesce(s.delivery_project_id,i.project_id),i.intake_key,c.item_ordinal,c.id,t.task_id,NULL,i.generation,
   'master','S4','decision','project_question',json_object('case_version',NEW.case_version,'receipt_id',NEW.created_receipt_id),json_object('question_version',NEW.version,'candidate_count',json_array_length(NEW.options),'build_supplied',NEW.target_build IS NOT NULL,'scope_supplied',NEW.test_scope IS NOT NULL),
   json_object('used',NULL,'knowledge',NULL,'memory',NULL,'skill',NULL),'原受理项目与材料待确认',a.version,NULL,(SELECT received_at_ms/1000 FROM dingtalk_integration_receipts WHERE id=NEW.created_receipt_id)
 FROM master_cases c JOIN master_intakes i ON i.intake_key=c.intake_key
 LEFT JOIN master_case_main_tasks t ON t.case_id=c.id LEFT JOIN task_scopes s ON s.task_id=t.task_id
 CROSS JOIN agent_observation_active a WHERE c.id=NEW.case_id
 ON CONFLICT(event_key) DO NOTHING;
END;

CREATE TRIGGER obs_project_answer AFTER UPDATE OF consumed_receipt_id ON master_case_project_questions WHEN NEW.consumed_receipt_id IS NOT NULL AND OLD.consumed_receipt_id IS NULL
BEGIN
 INSERT INTO agent_observation_events(event_key,workspace_id,project_id,intake_key,item_ordinal,case_id,task_id,work_id,generation,
   agent_id,stage,kind,event_type,input_json,output_json,context_json,reason,config_version,related_event_id,created_at)
 SELECT 'project_answer:'||NEW.case_id||':'||NEW.version,i.workspace_id,coalesce(s.delivery_project_id,i.project_id),i.intake_key,c.item_ordinal,c.id,t.task_id,NULL,i.generation,
   'master','S4','feedback','project_answer',json_object('question_version',NEW.version,'receipt_id',NEW.consumed_receipt_id),json_object('task_id',t.task_id,'changed_selection',CASE WHEN NEW.selected_project IS NOT NULL THEN NEW.selected_project<>s.delivery_project_id WHEN json_array_length(NEW.options)=1 THEN json_extract(NEW.options,'$[0].id')<>s.delivery_project_id END),
   json_object('used',NULL,'knowledge',NULL,'memory',NULL,'skill',NULL),'原待答版本首次生效',a.version,(SELECT id FROM agent_observation_events WHERE event_key='project_question:'||NEW.case_id||':'||NEW.version),(SELECT received_at_ms/1000 FROM dingtalk_integration_receipts WHERE id=NEW.consumed_receipt_id)
 FROM master_cases c JOIN master_intakes i ON i.intake_key=c.intake_key
 LEFT JOIN master_case_main_tasks t ON t.case_id=c.id LEFT JOIN task_scopes s ON s.task_id=t.task_id
 CROSS JOIN agent_observation_active a WHERE c.id=NEW.case_id
 ON CONFLICT(event_key) DO NOTHING;
END;

CREATE TRIGGER obs_material_recorded AFTER INSERT ON master_case_material_updates
BEGIN
 INSERT INTO agent_observation_events(event_key,workspace_id,project_id,intake_key,item_ordinal,case_id,task_id,work_id,generation,
   agent_id,stage,kind,event_type,input_json,output_json,context_json,reason,config_version,related_event_id,created_at)
 SELECT 'material_recorded:'||NEW.case_id||':'||NEW.version,i.workspace_id,coalesce(s.delivery_project_id,i.project_id),i.intake_key,c.item_ordinal,c.id,t.task_id,NULL,i.generation,
   'master','S2','log','material_recorded',json_object('operation_digest',NEW.operation_digest),json_object('material_version',NEW.version,'has_source',NEW.source_ref IS NOT NULL),
   json_object('used',NULL,'knowledge',NULL,'memory',NULL,'skill',NULL),'按版本保存受理依据',a.version,NULL,NEW.created_at
 FROM master_cases c JOIN master_intakes i ON i.intake_key=c.intake_key
 LEFT JOIN master_case_main_tasks t ON t.case_id=c.id LEFT JOIN task_scopes s ON s.task_id=t.task_id
 CROSS JOIN agent_observation_active a WHERE c.id=NEW.case_id
 ON CONFLICT(event_key) DO NOTHING;
END;

CREATE TRIGGER obs_task_numbered AFTER INSERT ON master_case_main_tasks
BEGIN
 INSERT INTO agent_observation_events(event_key,workspace_id,project_id,intake_key,item_ordinal,case_id,task_id,work_id,generation,
   agent_id,stage,kind,event_type,input_json,output_json,context_json,reason,config_version,related_event_id,created_at)
 SELECT 'task_numbered:'||NEW.case_id,i.workspace_id,coalesce(s.delivery_project_id,i.project_id),i.intake_key,c.item_ordinal,c.id,t.task_id,NULL,i.generation,
   'master','S3','decision','task_numbered',json_object('request_digest',NEW.request_digest),json_object('task_id',NEW.task_id),
   json_object('used',NULL,'knowledge',NULL,'memory',NULL,'skill',NULL),'材料与项目核验后给号',a.version,NULL,NEW.created_at
 FROM master_cases c JOIN master_intakes i ON i.intake_key=c.intake_key
 LEFT JOIN master_case_main_tasks t ON t.case_id=c.id LEFT JOIN task_scopes s ON s.task_id=t.task_id
 CROSS JOIN agent_observation_active a WHERE c.id=NEW.case_id
 ON CONFLICT(event_key) DO NOTHING;
END;

CREATE TRIGGER obs_planning_frozen AFTER INSERT ON master_case_planning_basis
BEGIN
 INSERT INTO agent_observation_events(event_key,workspace_id,project_id,intake_key,item_ordinal,case_id,task_id,work_id,generation,
   agent_id,stage,kind,event_type,input_json,output_json,context_json,reason,config_version,related_event_id,created_at)
 SELECT 'planning_frozen:'||NEW.work_id,i.workspace_id,coalesce(s.delivery_project_id,i.project_id),i.intake_key,c.item_ordinal,c.id,t.task_id,w.id,i.generation,
   'master','S5','decision','planning_frozen',json_object('basis_digest',NEW.basis_digest,'case_version',NEW.case_version,'material_version',NEW.material_version),json_object('manifest_digest',w.digest,'scope_version',w.scope_version),
   json_object('used',NULL,'knowledge',NULL,'memory',NULL,'skill',NULL),'按当时有效版本冻结可规划活动',a.version,NULL,w.created_at
 FROM master_planning_work w JOIN master_cases c ON c.intake_key=w.intake_key AND c.item_ordinal=w.ordinal JOIN master_intakes i ON i.intake_key=c.intake_key
 LEFT JOIN master_case_main_tasks t ON t.case_id=c.id LEFT JOIN task_scopes s ON s.task_id=t.task_id
 CROSS JOIN agent_observation_active a WHERE w.id=NEW.work_id
 ON CONFLICT(event_key) DO NOTHING;
END;

CREATE TRIGGER obs_leader_claim AFTER INSERT ON master_planning_leases
BEGIN
 INSERT INTO agent_observation_events(event_key,workspace_id,project_id,intake_key,item_ordinal,case_id,task_id,work_id,generation,
   agent_id,stage,kind,event_type,input_json,output_json,context_json,reason,config_version,related_event_id,created_at)
 SELECT 'leader_claim:'||NEW.work_id||':'||NEW.generation,i.workspace_id,coalesce(s.delivery_project_id,i.project_id),i.intake_key,c.item_ordinal,c.id,t.task_id,w.id,NEW.generation,
   'test-leader','S6','log','leader_claim',json_object('manifest_digest',NEW.manifest_digest),json_object('generation',NEW.generation),
   json_object('used',NULL,'knowledge',NULL,'memory',NULL,'skill',NULL),'取得规划租约',coalesce((SELECT config_version FROM agent_observation_events WHERE id=(SELECT id FROM agent_observation_events WHERE event_key='planning_frozen:'||w.id)),a.version),(SELECT id FROM agent_observation_events WHERE event_key='planning_frozen:'||w.id),NEW.acquired_at
 FROM master_planning_work w JOIN master_cases c ON c.intake_key=w.intake_key AND c.item_ordinal=w.ordinal JOIN master_intakes i ON i.intake_key=c.intake_key
 LEFT JOIN master_case_main_tasks t ON t.case_id=c.id LEFT JOIN task_scopes s ON s.task_id=t.task_id
 CROSS JOIN agent_observation_active a WHERE w.id=NEW.work_id
 ON CONFLICT(event_key) DO NOTHING;
END;

CREATE TRIGGER obs_leader_loaded AFTER UPDATE OF loaded_at ON master_planning_leases WHEN OLD.loaded_at IS NULL AND NEW.loaded_at IS NOT NULL
BEGIN
 INSERT INTO agent_observation_events(event_key,workspace_id,project_id,intake_key,item_ordinal,case_id,task_id,work_id,generation,
   agent_id,stage,kind,event_type,input_json,output_json,context_json,reason,config_version,related_event_id,created_at)
 SELECT 'leader_loaded:'||NEW.work_id||':'||NEW.generation,i.workspace_id,coalesce(s.delivery_project_id,i.project_id),i.intake_key,c.item_ordinal,c.id,t.task_id,w.id,NEW.generation,
   'test-leader','S6','feedback','leader_loaded',json_object('manifest_digest',NEW.manifest_digest),json_object('generation',NEW.generation),
   json_object('used',NULL,'knowledge',NULL,'memory',NULL,'skill',NULL),'清单核验并装载',coalesce((SELECT config_version FROM agent_observation_events WHERE id=(SELECT id FROM agent_observation_events WHERE event_key='planning_frozen:'||w.id)),a.version),(SELECT id FROM agent_observation_events WHERE event_key='planning_frozen:'||w.id),NEW.loaded_at
 FROM master_planning_work w JOIN master_cases c ON c.intake_key=w.intake_key AND c.item_ordinal=w.ordinal JOIN master_intakes i ON i.intake_key=c.intake_key
 LEFT JOIN master_case_main_tasks t ON t.case_id=c.id LEFT JOIN task_scopes s ON s.task_id=t.task_id
 CROSS JOIN agent_observation_active a WHERE w.id=NEW.work_id
 ON CONFLICT(event_key) DO NOTHING;
END;

CREATE TRIGGER obs_leader_accepted AFTER UPDATE OF accepted_at ON master_planning_leases WHEN OLD.accepted_at IS NULL AND NEW.accepted_at IS NOT NULL
BEGIN
 INSERT INTO agent_observation_events(event_key,workspace_id,project_id,intake_key,item_ordinal,case_id,task_id,work_id,generation,
   agent_id,stage,kind,event_type,input_json,output_json,context_json,reason,config_version,related_event_id,created_at)
 SELECT 'leader_accepted:'||NEW.work_id||':'||NEW.generation,i.workspace_id,coalesce(s.delivery_project_id,i.project_id),i.intake_key,c.item_ordinal,c.id,t.task_id,w.id,NEW.generation,
   'test-leader','S6','feedback','leader_accepted',json_object('manifest_digest',NEW.manifest_digest),json_object('generation',NEW.generation),
   json_object('used',NULL,'knowledge',NULL,'memory',NULL,'skill',NULL),'已承接原规划工作',coalesce((SELECT config_version FROM agent_observation_events WHERE id=(SELECT id FROM agent_observation_events WHERE event_key='planning_frozen:'||w.id)),a.version),(SELECT id FROM agent_observation_events WHERE event_key='planning_frozen:'||w.id),NEW.accepted_at
 FROM master_planning_work w JOIN master_cases c ON c.intake_key=w.intake_key AND c.item_ordinal=w.ordinal JOIN master_intakes i ON i.intake_key=c.intake_key
 LEFT JOIN master_case_main_tasks t ON t.case_id=c.id LEFT JOIN task_scopes s ON s.task_id=t.task_id
 CROSS JOIN agent_observation_active a WHERE w.id=NEW.work_id
 ON CONFLICT(event_key) DO NOTHING;
END;

CREATE TRIGGER obs_leader_declined AFTER INSERT ON master_planning_declines
BEGIN
 INSERT INTO agent_observation_events(event_key,workspace_id,project_id,intake_key,item_ordinal,case_id,task_id,work_id,generation,
   agent_id,stage,kind,event_type,input_json,output_json,context_json,reason,config_version,related_event_id,created_at)
 SELECT 'leader_declined:'||NEW.work_id||':'||NEW.runner_id,i.workspace_id,coalesce(s.delivery_project_id,i.project_id),i.intake_key,c.item_ordinal,c.id,t.task_id,w.id,NULL,
   'test-leader','S6','feedback','leader_declined',json_object('manifest_digest',w.digest),json_object('declined',1),
   json_object('used',NULL,'knowledge',NULL,'memory',NULL,'skill',NULL),'候选执行机拒领规划工作',coalesce((SELECT config_version FROM agent_observation_events WHERE id=(SELECT id FROM agent_observation_events WHERE event_key='planning_frozen:'||w.id)),a.version),(SELECT id FROM agent_observation_events WHERE event_key='planning_frozen:'||w.id),unixepoch()
 FROM master_planning_work w JOIN master_cases c ON c.intake_key=w.intake_key AND c.item_ordinal=w.ordinal JOIN master_intakes i ON i.intake_key=c.intake_key
 LEFT JOIN master_case_main_tasks t ON t.case_id=c.id LEFT JOIN task_scopes s ON s.task_id=t.task_id
 CROSS JOIN agent_observation_active a WHERE w.id=NEW.work_id
 ON CONFLICT(event_key) DO NOTHING;
END;

CREATE TRIGGER obs_leader_result AFTER INSERT ON master_planning_results
BEGIN
 INSERT INTO agent_observation_events(event_key,workspace_id,project_id,intake_key,item_ordinal,case_id,task_id,work_id,generation,
   agent_id,stage,kind,event_type,input_json,output_json,context_json,reason,config_version,related_event_id,created_at)
 SELECT 'leader_result:'||NEW.work_id||':'||NEW.generation||':'||NEW.proposal_digest,i.workspace_id,coalesce(s.delivery_project_id,i.project_id),i.intake_key,c.item_ordinal,c.id,t.task_id,w.id,NEW.generation,
   'test-leader','S6','feedback','leader_result',json_object('manifest_digest',NEW.manifest_digest),json_object('proposal_digest',NEW.proposal_digest,'item_count',CASE WHEN json_valid(NEW.proposal) THEN json_array_length(NEW.proposal,'$.items') END),
   json_object('used',NULL,'knowledge',NULL,'memory',NULL,'skill',NULL),'已核验本代规划结果',coalesce((SELECT config_version FROM agent_observation_events WHERE id=(SELECT id FROM agent_observation_events WHERE event_key='planning_frozen:'||w.id)),a.version),(SELECT id FROM agent_observation_events WHERE event_key='planning_frozen:'||w.id),NEW.submitted_at
 FROM master_planning_work w JOIN master_cases c ON c.intake_key=w.intake_key AND c.item_ordinal=w.ordinal JOIN master_intakes i ON i.intake_key=c.intake_key
 LEFT JOIN master_case_main_tasks t ON t.case_id=c.id LEFT JOIN task_scopes s ON s.task_id=t.task_id
 CROSS JOIN agent_observation_active a WHERE w.id=NEW.work_id
 ON CONFLICT(event_key) DO NOTHING;
END;

CREATE TRIGGER obs_leader_revision AFTER UPDATE OF proposal_digest ON master_planning_results WHEN OLD.proposal_digest<>NEW.proposal_digest
BEGIN
 INSERT INTO agent_observation_events(event_key,workspace_id,project_id,intake_key,item_ordinal,case_id,task_id,work_id,generation,
   agent_id,stage,kind,event_type,input_json,output_json,context_json,reason,config_version,related_event_id,created_at)
 SELECT 'leader_revision:'||NEW.work_id||':'||NEW.generation||':'||NEW.proposal_digest,i.workspace_id,coalesce(s.delivery_project_id,i.project_id),i.intake_key,c.item_ordinal,c.id,t.task_id,w.id,NEW.generation,
   'test-leader','S6','feedback','leader_revision',json_object('manifest_digest',NEW.manifest_digest),json_object('proposal_digest',NEW.proposal_digest,'item_count',CASE WHEN json_valid(NEW.proposal) THEN json_array_length(NEW.proposal,'$.items') END),
   json_object('used',NULL,'knowledge',NULL,'memory',NULL,'skill',NULL),'已核验本代规划结果',coalesce((SELECT config_version FROM agent_observation_events WHERE id=(SELECT id FROM agent_observation_events WHERE event_key='planning_frozen:'||w.id)),a.version),(SELECT id FROM agent_observation_events WHERE event_key='planning_frozen:'||w.id),NEW.submitted_at
 FROM master_planning_work w JOIN master_cases c ON c.intake_key=w.intake_key AND c.item_ordinal=w.ordinal JOIN master_intakes i ON i.intake_key=c.intake_key
 LEFT JOIN master_case_main_tasks t ON t.case_id=c.id LEFT JOIN task_scopes s ON s.task_id=t.task_id
 CROSS JOIN agent_observation_active a WHERE w.id=NEW.work_id
 ON CONFLICT(event_key) DO NOTHING;
END;

CREATE TRIGGER obs_worker_issued AFTER INSERT ON master_case_activity_workers
BEGIN
 INSERT INTO agent_observation_events(event_key,workspace_id,project_id,intake_key,item_ordinal,case_id,task_id,work_id,generation,
   agent_id,stage,kind,event_type,input_json,output_json,context_json,reason,config_version,related_event_id,created_at)
 SELECT 'worker_issued:'||NEW.case_id||':'||NEW.activity_id,i.workspace_id,coalesce(s.delivery_project_id,i.project_id),i.intake_key,c.item_ordinal,c.id,t.task_id,w.id,(SELECT generation FROM master_planning_results WHERE work_id=w.id),
   'master','S6','decision','worker_issued',json_object('proposal_digest',NEW.proposal_digest),json_object('activity_id',NEW.activity_id,'worker_task_id',NEW.task_id),
   json_object('used',NULL,'knowledge',NULL,'memory',NULL,'skill',NULL),'仅派发已就绪的活动',a.version,(SELECT id FROM agent_observation_events WHERE event_type='leader_result' AND work_id=w.id),(SELECT submitted_at FROM master_planning_results WHERE work_id=w.id)
 FROM master_planning_work w JOIN master_cases c ON c.intake_key=w.intake_key AND c.item_ordinal=w.ordinal JOIN master_intakes i ON i.intake_key=c.intake_key
 LEFT JOIN master_case_main_tasks t ON t.case_id=c.id LEFT JOIN task_scopes s ON s.task_id=t.task_id
 CROSS JOIN agent_observation_active a WHERE w.id=NEW.work_id
 ON CONFLICT(event_key) DO NOTHING;
END;

CREATE TRIGGER obs_worker_claim AFTER INSERT ON attempts
BEGIN
 INSERT INTO agent_observation_events(event_key,workspace_id,project_id,intake_key,item_ordinal,case_id,task_id,work_id,generation,
   agent_id,stage,kind,event_type,input_json,output_json,context_json,reason,config_version,related_event_id,created_at)
 SELECT 'worker_claim:'||NEW.id,i.workspace_id,coalesce(s.delivery_project_id,i.project_id),i.intake_key,c.item_ordinal,c.id,t.task_id,w.id,NEW.generation,
   'test-worker','S6','log','worker_claim',json_object('activity_id',k.activity_id),json_object('attempt_id',NEW.id,'worker_task_id',NEW.task_id),
   json_object('used',NULL,'knowledge',NULL,'memory',NULL,'skill',NULL),'实际取得活动租约',a.version,(SELECT id FROM agent_observation_events WHERE event_key='worker_issued:'||k.case_id||':'||k.activity_id),unixepoch()
 FROM master_planning_work w JOIN master_cases c ON c.intake_key=w.intake_key AND c.item_ordinal=w.ordinal JOIN master_intakes i ON i.intake_key=c.intake_key JOIN master_case_activity_workers k ON k.work_id=w.id
 LEFT JOIN master_case_main_tasks t ON t.case_id=c.id LEFT JOIN task_scopes s ON s.task_id=t.task_id
 CROSS JOIN agent_observation_active a WHERE k.task_id=NEW.task_id
 ON CONFLICT(event_key) DO NOTHING;
END;

CREATE TRIGGER obs_worker_result AFTER UPDATE OF status ON attempts WHEN NEW.status='submitted' AND OLD.status<>'submitted'
BEGIN
 INSERT INTO agent_observation_events(event_key,workspace_id,project_id,intake_key,item_ordinal,case_id,task_id,work_id,generation,
   agent_id,stage,kind,event_type,input_json,output_json,context_json,reason,config_version,related_event_id,created_at)
 SELECT 'worker_result:'||NEW.id,i.workspace_id,coalesce(s.delivery_project_id,i.project_id),i.intake_key,c.item_ordinal,c.id,t.task_id,w.id,NEW.generation,
   'test-worker','S6','feedback','worker_result',json_object('attempt_id',NEW.id),json_object('outcome',NEW.outcome),
   json_object('used',NULL,'knowledge',NULL,'memory',NULL,'skill',NULL),'活动结果提交',a.version,(SELECT id FROM agent_observation_events WHERE event_key='worker_issued:'||k.case_id||':'||k.activity_id),unixepoch()
 FROM master_planning_work w JOIN master_cases c ON c.intake_key=w.intake_key AND c.item_ordinal=w.ordinal JOIN master_intakes i ON i.intake_key=c.intake_key JOIN master_case_activity_workers k ON k.work_id=w.id
 LEFT JOIN master_case_main_tasks t ON t.case_id=c.id LEFT JOIN task_scopes s ON s.task_id=t.task_id
 CROSS JOIN agent_observation_active a WHERE k.task_id=NEW.task_id
 ON CONFLICT(event_key) DO NOTHING;
END;

CREATE TRIGGER obs_review_decision AFTER UPDATE OF decision ON reviews WHEN NEW.decision IS NOT NULL AND OLD.decision IS NULL
BEGIN
 INSERT INTO agent_observation_events(event_key,workspace_id,project_id,intake_key,item_ordinal,case_id,task_id,work_id,generation,
   agent_id,stage,kind,event_type,input_json,output_json,context_json,reason,config_version,related_event_id,created_at)
 SELECT 'review_decision:'||NEW.id,i.workspace_id,coalesce(s.delivery_project_id,i.project_id),i.intake_key,c.item_ordinal,c.id,t.task_id,w.id,NULL,
   'test-auditor','S6','feedback','review_decision',json_object('review_id',NEW.id,'attempt_id',NEW.source_attempt_id),json_object('decision',NEW.decision,'rework_task_id',NEW.rework_task_id),
   json_object('used',NULL,'knowledge',NULL,'memory',NULL,'skill',NULL),'独立审核结论及返工关联',a.version,(SELECT id FROM agent_observation_events WHERE event_key='worker_issued:'||k.case_id||':'||k.activity_id),coalesce(NEW.reviewed_at,unixepoch())
 FROM master_planning_work w JOIN master_cases c ON c.intake_key=w.intake_key AND c.item_ordinal=w.ordinal JOIN master_intakes i ON i.intake_key=c.intake_key JOIN master_case_activity_workers k ON k.work_id=w.id
 LEFT JOIN master_case_main_tasks t ON t.case_id=c.id LEFT JOIN task_scopes s ON s.task_id=t.task_id
 CROSS JOIN agent_observation_active a WHERE k.task_id=NEW.source_task_id
 ON CONFLICT(event_key) DO NOTHING;
END;

CREATE TRIGGER obs_rework_created AFTER UPDATE OF rework_task_id ON reviews
WHEN NEW.rework_task_id IS NOT NULL AND OLD.rework_task_id IS NULL
BEGIN
 INSERT INTO agent_observation_events(event_key,workspace_id,project_id,intake_key,item_ordinal,case_id,task_id,work_id,generation,
   agent_id,stage,kind,event_type,input_json,output_json,context_json,reason,config_version,related_event_id,created_at)
 SELECT 'rework_created:'||NEW.id,e.workspace_id,e.project_id,e.intake_key,e.item_ordinal,e.case_id,e.task_id,e.work_id,e.generation,
   'coordinator','S6','feedback','rework_created',json_object('review_id',NEW.id,'source_task_id',NEW.source_task_id),
   json_object('rework_task_id',NEW.rework_task_id),json_object('used',NULL),'按审核决定创建返工任务',a.version,e.id,unixepoch()
 FROM agent_observation_events e CROSS JOIN agent_observation_active a
 WHERE e.event_key='review_decision:'||NEW.id
 ON CONFLICT(event_key) DO NOTHING;
END;

CREATE TRIGGER obs_delivery_status AFTER UPDATE OF state ON master_case_delivery_attempts WHEN NEW.state<>OLD.state
BEGIN
 INSERT INTO agent_observation_events(event_key,workspace_id,project_id,intake_key,item_ordinal,case_id,task_id,work_id,generation,
   agent_id,stage,kind,event_type,input_json,output_json,context_json,reason,config_version,related_event_id,created_at)
 SELECT 'delivery_status:'||NEW.delivery_key||':'||NEW.state,i.workspace_id,coalesce(s.delivery_project_id,i.project_id),i.intake_key,c.item_ordinal,c.id,t.task_id,NULL,NULL,
   'master','S6','log','delivery_status',json_object('event',d.event),json_object('state',NEW.state),
   json_object('used',NULL,'knowledge',NULL,'memory',NULL,'skill',NULL),'渠道实际投递状态',a.version,NULL,coalesce(NEW.finished_at,unixepoch())
 FROM master_case_delivery_intents d JOIN master_cases c ON c.id=d.case_id JOIN master_intakes i ON i.intake_key=c.intake_key
 LEFT JOIN master_case_main_tasks t ON t.case_id=c.id LEFT JOIN task_scopes s ON s.task_id=t.task_id
 CROSS JOIN agent_observation_active a WHERE d.delivery_key=NEW.delivery_key
 ON CONFLICT(event_key) DO NOTHING;
END;

