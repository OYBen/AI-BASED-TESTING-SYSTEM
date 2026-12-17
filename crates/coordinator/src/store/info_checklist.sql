-- Scope deltas are append-only. No channel action or scheduling authority.
CREATE TABLE info_dictionary(
 field_id TEXT NOT NULL, revision INTEGER NOT NULL CHECK(revision>0),
 label TEXT NOT NULL, meaning TEXT NOT NULL, value_type TEXT NOT NULL,
 PRIMARY KEY(field_id,revision));
INSERT INTO info_dictionary SELECT json_extract(value,'$.id'),1,json_extract(value,'$.name'),
 json_extract(value,'$.meaning'),json_extract(value,'$.type') FROM checklist_seed,json_each(checklist_seed.body,'$.dictionary');
CREATE TABLE info_template_delta(
 workspace TEXT NOT NULL DEFAULT '', project TEXT NOT NULL DEFAULT '',
 template TEXT NOT NULL, revision INTEGER NOT NULL CHECK(revision>0),
 activity TEXT NOT NULL, field_id TEXT NOT NULL, dictionary_rev INTEGER NOT NULL,
 object_key TEXT NOT NULL CHECK(length(object_key)>0),
 necessity TEXT NOT NULL CHECK(necessity IN ('required','optional','off')),
 applies TEXT NOT NULL, impact TEXT NOT NULL, resume TEXT NOT NULL,
 CHECK(workspace<>'' OR project=''),
 PRIMARY KEY(workspace,project,template,activity,field_id,object_key,revision),
 FOREIGN KEY(field_id,dictionary_rev) REFERENCES info_dictionary);
INSERT INTO info_template_delta
 SELECT '','',a.id,1,a.id,d.field_id,1,'target','required','activity_selected',
 '待补'||d.label,'确认'||d.label
 FROM (SELECT 'functional' id UNION ALL SELECT 'performance' UNION ALL SELECT 'case-scope') a
 CROSS JOIN info_dictionary d WHERE d.field_id IN ('I057','I013');
CREATE TABLE case_info_extra(
 case_id INTEGER NOT NULL REFERENCES master_cases, field_id TEXT NOT NULL,
 object_key TEXT NOT NULL, activity TEXT NOT NULL, meaning TEXT NOT NULL,
 reason TEXT NOT NULL, value_ref TEXT, evidence_ref TEXT,
 CHECK(field_id GLOB 'local:?*' AND length(trim(reason))>0 AND length(trim(meaning))>0),
 PRIMARY KEY(case_id,field_id,object_key,activity));
CREATE TABLE case_info_snapshot(
 event_id INTEGER PRIMARY KEY REFERENCES agent_observation_events,
 case_id INTEGER NOT NULL REFERENCES master_cases, rules TEXT NOT NULL, extras TEXT NOT NULL);
CREATE TRIGGER freeze_case_information AFTER INSERT ON agent_observation_events
 WHEN NEW.event_type='activity_gaps' AND NEW.case_id IS NOT NULL
BEGIN
 INSERT INTO case_info_snapshot
 SELECT NEW.id,NEW.case_id,
 (SELECT json_group_array(json_object('field',field_id,'object',object_key,'activity',activity,
 'template',template,'revision',revision,'dictionary_rev',dictionary_rev,'label',label,
 'meaning',meaning,'type',value_type,'necessity',necessity,'applies',applies,
 'impact',impact,'resume',resume,'origin',origin))
 FROM (SELECT t.*,d.label,d.meaning,d.value_type,
 CASE WHEN project<>'' THEN 'project' WHEN workspace<>'' THEN 'workspace' ELSE 'system' END origin,
 row_number() OVER(PARTITION BY template,activity,t.field_id,object_key
 ORDER BY (project<>'') DESC,(workspace<>'') DESC,t.revision DESC) AS precedence
 FROM info_template_delta t JOIN info_dictionary d ON d.field_id=t.field_id AND d.revision=t.dictionary_rev
 WHERE (workspace='' OR workspace=NEW.workspace_id) AND (project='' OR project=NEW.project_id)
 AND activity IN (SELECT json_extract(value,'$.id') FROM json_each(NEW.output_json,'$.activities')))
 WHERE precedence=1 AND necessity<>'off'),
 (SELECT json_group_array(json_object('field',field_id,'object',object_key,'activity',activity,
 'meaning',meaning,'reason',reason,'value_ref',value_ref,'evidence_ref',evidence_ref,'necessity','optional'))
 FROM case_info_extra WHERE case_id=NEW.case_id);
 INSERT INTO agent_observation_events(event_key,workspace_id,project_id,intake_key,item_ordinal,case_id,task_id,
 agent_id,stage,kind,event_type,input_json,output_json,context_json,reason,config_version,related_event_id,created_at)
 SELECT 'checklist:'||NEW.event_key,NEW.workspace_id,NEW.project_id,NEW.intake_key,NEW.item_ordinal,
 NEW.case_id,NEW.task_id,'master','S1','decision','checklist_snapshot',NEW.input_json,
 json_object('rule_count',json_array_length(rules),'extra_count',json_array_length(extras)),
 json_object('snapshot',event_id),'按项目和活动固化信息项',NEW.config_version,NEW.id,NEW.created_at
 FROM case_info_snapshot WHERE event_id=NEW.id;
END;
CREATE VIEW case_info_questions AS
 SELECT s.event_id,s.case_id,json_extract(j.value,'$.field') AS field_id,
 json_extract(j.value,'$.object') AS object_key,
 json_group_array(json(j.value)) AS requirements
 FROM case_info_snapshot s JOIN agent_observation_events e ON e.id=s.event_id
 JOIN json_each(s.rules) j
 LEFT JOIN master_case_material_updates m ON m.case_id=s.case_id
 AND m.version=json_extract(e.input_json,'$.material_version')
 WHERE json_extract(j.value,'$.applies')='activity_selected'
 AND NOT (json_extract(j.value,'$.object')='target' AND
 ((json_extract(j.value,'$.field')='I057' AND length(trim(coalesce(m.target_build,'')))>0)
 OR (json_extract(j.value,'$.field')='I013' AND length(trim(coalesce(m.test_scope,'')))>0)))
 GROUP BY s.event_id,s.case_id,field_id,object_key;

-- Structural candidates only. Reauthorize the source and connector before any read.
CREATE TABLE info_source_offer(
 source_id INTEGER NOT NULL REFERENCES knowledge_sources(id),
 field_id TEXT NOT NULL, dictionary_rev INTEGER NOT NULL,
 source_revision INTEGER NOT NULL, capability_kind TEXT CHECK(capability_kind IN ('skill','mcp','service')),
 capability_ref TEXT,
 CHECK((capability_kind IS NULL)=(capability_ref IS NULL)),
 PRIMARY KEY(source_id,field_id,source_revision),
 FOREIGN KEY(field_id,dictionary_rev) REFERENCES info_dictionary);
CREATE TABLE info_source_priority(
 workspace TEXT NOT NULL, project TEXT NOT NULL DEFAULT '', field_id TEXT NOT NULL,
 source_id INTEGER NOT NULL REFERENCES knowledge_sources(id),
 PRIMARY KEY(workspace,project,field_id,source_id));
CREATE VIEW info_project_candidates AS
 SELECT p.workspace_id,p.id project_id,s.id source_id,o.field_id,o.dictionary_rev,
 o.capability_kind,o.capability_ref,s.index_revision,
 coalesce((SELECT max(CASE WHEN m.project='' THEN 1 ELSE 2 END) FROM info_source_priority m
 WHERE m.workspace=p.workspace_id AND m.project IN ('',p.id)
 AND m.source_id=s.id AND m.field_id=o.field_id),0) priority
 FROM workspace_projects p JOIN knowledge_sources s ON s.workspace_id=p.workspace_id
 JOIN info_source_offer o ON o.source_id=s.id AND o.source_revision=s.index_revision
 WHERE s.active=1 AND s.usage IN ('input','both')
 AND (o.capability_kind IS NULL OR s.source_type='reference')
 AND (s.project_id=p.id OR (s.project_id IS NULL AND EXISTS(
 SELECT 1 FROM knowledge_inheritance h WHERE h.workspace_id=p.workspace_id AND h.project_id=p.id AND h.enabled=1)))
 AND NOT EXISTS(SELECT 1 FROM knowledge_exclusions e WHERE e.workspace_id=p.workspace_id
 AND e.project_id=p.id AND e.source_id=s.id);
