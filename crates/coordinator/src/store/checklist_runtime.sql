CREATE TABLE checklist_instances(
 case_id INTEGER NOT NULL REFERENCES master_cases(id),case_version INTEGER NOT NULL,
 workspace TEXT NOT NULL,project TEXT NOT NULL,manifest TEXT NOT NULL,
 event_id INTEGER NOT NULL REFERENCES agent_observation_events,
 PRIMARY KEY(case_id,case_version,project));
-- Only trusted registered capability adapters supply case-scoped result references.
-- No untrusted callback, console or chat write path.
CREATE TABLE checklist_results(
 case_id INTEGER NOT NULL REFERENCES master_cases(id),case_version INTEGER NOT NULL,
 source_id INTEGER NOT NULL REFERENCES knowledge_sources(id),source_revision INTEGER NOT NULL,
 field_id TEXT NOT NULL,object_key TEXT NOT NULL,record_ref TEXT NOT NULL,
 value TEXT, result TEXT NOT NULL CHECK(result IN ('empty','error','candidate','applicable')),
 PRIMARY KEY(case_id,case_version,source_id,source_revision,field_id,object_key,record_ref));
-- Reject mismatched or obsolete provider deliveries even when later re-read.
CREATE TRIGGER checklist_result_scope BEFORE INSERT ON checklist_results
WHEN NOT EXISTS (
 SELECT 1 FROM checklist_instances f JOIN master_cases c ON c.id=f.case_id AND c.version=f.case_version
 JOIN knowledge_sources s ON s.workspace_id=f.workspace AND s.id=NEW.source_id
 JOIN info_source_offer o ON o.source_id=s.id AND o.source_revision=s.index_revision
 JOIN checklist_source_binding b ON b.source_id=s.id AND b.revision=s.index_revision
 WHERE f.case_id=NEW.case_id AND f.case_version=NEW.case_version AND s.index_revision=NEW.source_revision
 AND s.active=1 AND s.usage IN ('input','both') AND o.field_id=NEW.field_id
 AND EXISTS(SELECT 1 FROM json_each(f.manifest,'$.facts') x WHERE x.key=o.field_id)
 AND (f.project='' AND s.project_id IS NULL OR EXISTS(
 SELECT 1 FROM info_project_candidates k WHERE k.workspace_id=f.workspace AND k.project_id=f.project AND k.source_id=s.id AND k.field_id=o.field_id))
 AND (b.capability_ref IS NULL AND b.mode<>'dynamic' OR EXISTS(
 SELECT 1 FROM checklist_capabilities a WHERE a.workspace=f.workspace AND a.active=1 AND a.project IN ('',coalesce(s.project_id,''))
 AND a.reference=b.capability_ref AND a.kind=b.capability_kind))
 AND (b.repository_id IS NULL OR EXISTS(
 SELECT 1 FROM knowledge_sources repo WHERE repo.id=b.repository_id AND repo.index_revision=b.repository_revision
 AND repo.workspace_id=f.workspace AND repo.active=1 AND repo.usage IN ('input','both') AND repo.source_type='git'
 AND (repo.project_id=f.project OR repo.project_id IS NULL AND (f.project='' OR EXISTS(
 SELECT 1 FROM knowledge_inheritance h WHERE h.workspace_id=f.workspace AND h.project_id=f.project AND h.enabled=1)))
 AND NOT EXISTS(SELECT 1 FROM knowledge_exclusions ex WHERE ex.workspace_id=f.workspace AND ex.project_id=f.project AND ex.source_id=repo.id))))
BEGIN SELECT RAISE(IGNORE); END;
-- Values and private source identifiers stay out of searchable events.
CREATE TRIGGER checklist_read_event AFTER INSERT ON checklist_results
BEGIN
 INSERT INTO agent_observation_events(event_key,workspace_id,project_id,intake_key,item_ordinal,case_id,task_id,
 agent_id,stage,kind,event_type,input_json,output_json,context_json,reason,config_version,related_event_id,created_at)
 SELECT 'info_read:'||NEW.rowid,e.workspace_id,e.project_id,e.intake_key,e.item_ordinal,e.case_id,e.task_id,
 'master','S2','log','checklist_read',json_object('case_version',NEW.case_version),
 json_object('status',NEW.result),'{}','来源结果已记录，采用以当前授权及适用性为准',e.config_version,e.id,unixepoch()
 FROM checklist_instances f JOIN agent_observation_events e ON e.id=f.event_id
 WHERE f.case_id=NEW.case_id AND f.case_version=NEW.case_version;
END;
