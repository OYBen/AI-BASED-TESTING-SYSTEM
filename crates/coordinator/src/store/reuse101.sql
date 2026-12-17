-- Read-only connectors are already provisioned by their owner. A legacy
-- disable always takes precedence over discovery, including during rotation.
CREATE VIEW effective_read_capabilities AS
 SELECT workspace,project,kind,reference,name,active FROM checklist_capabilities
 UNION ALL
 SELECT r.workspace,r.project,r.kind,r.handle,r.handle,1 FROM checklist_read_bridges r
 WHERE r.kind IN ('skill','service','mcp') AND NOT EXISTS(
 SELECT 1 FROM checklist_capabilities a WHERE a.workspace=r.workspace AND a.kind=r.kind
 AND a.reference=r.handle AND a.project IN ('',r.project));
CREATE TABLE verified_skill_offers(
 source_id INTEGER NOT NULL REFERENCES knowledge_git_checks(source_id) ON DELETE CASCADE,
 revision INTEGER NOT NULL,commit_id TEXT NOT NULL,entry TEXT NOT NULL,action TEXT NOT NULL,
 PRIMARY KEY(source_id,entry,action));
DROP VIEW checklist_read_targets;
DROP TRIGGER checklist_result_scope;
CREATE VIEW checklist_read_targets AS
 SELECT f.case_id,f.case_version,f.workspace,f.project,s.id source_id,s.index_revision source_revision,
 o.field_id,i.principal_id,t.task_id,r.kind,r.handle,r.port,r.public_key,y.active_commit,
 coalesce(b.repository_id,s.id) repository_id,coalesce(b.repository_revision,s.index_revision) repository_revision
 FROM checklist_instances f JOIN master_cases c ON c.id=f.case_id AND c.version=f.case_version
 JOIN master_intakes i ON i.intake_key=c.intake_key AND i.workspace_id=f.workspace
 LEFT JOIN checklist_case_tasks t ON t.case_id=f.case_id
 LEFT JOIN task_scopes sc ON sc.task_id=t.task_id
 JOIN knowledge_sources s ON s.workspace_id=f.workspace AND s.usage IN ('input','both') AND s.active=1
 JOIN checklist_source_binding b ON b.source_id=s.id AND b.revision=s.index_revision
 JOIN info_source_offer o ON o.source_id=s.id AND o.source_revision=s.index_revision
 JOIN checklist_read_bridges r ON r.workspace=f.workspace AND r.project=f.project
 LEFT JOIN knowledge_runner_sync y ON r.kind='git' AND y.runner_id=r.handle AND y.source_id=coalesce(b.repository_id,s.id)
 AND y.workspace_id=f.workspace AND coalesce(y.project_id,'')=f.project
 WHERE f.project=coalesce(sc.delivery_project_id,'') AND (t.task_id IS NULL OR sc.workspace_id=f.workspace)
 AND EXISTS(SELECT 1 FROM json_each(f.manifest,'$.facts') x WHERE x.key=o.field_id AND coalesce(json_extract(x.value,'$.incompatible'),0)=0)
 AND ((b.capability_kind=r.kind AND b.capability_ref=r.handle AND EXISTS(
 SELECT 1 FROM effective_read_capabilities a WHERE a.workspace=f.workspace AND a.active=1 AND a.project IN ('',coalesce(s.project_id,''))
 AND a.reference=r.handle AND a.kind=r.kind))
 OR (r.kind='git' AND (b.mode='git' OR b.repository_id IS NOT NULL AND b.capability_ref IS NULL)
 AND y.status='active' AND y.active_commit=y.commit_id AND y.rowid=(SELECT z.rowid FROM knowledge_runner_sync z
 WHERE z.workspace_id=f.workspace AND coalesce(z.project_id,'')=f.project AND z.source_id=y.source_id AND z.runner_id=y.runner_id
 ORDER BY z.recorded_at DESC,z.rowid DESC LIMIT 1)));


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
 SELECT 1 FROM effective_read_capabilities a WHERE a.workspace=f.workspace AND a.active=1 AND a.project IN ('',coalesce(s.project_id,''))
 AND a.reference=b.capability_ref AND a.kind=b.capability_kind))
 AND (b.repository_id IS NULL OR EXISTS(
 SELECT 1 FROM knowledge_sources repo WHERE repo.id=b.repository_id AND repo.index_revision=b.repository_revision
 AND repo.workspace_id=f.workspace AND repo.active=1 AND repo.usage IN ('input','both') AND repo.source_type='git'
 AND (repo.project_id=f.project OR repo.project_id IS NULL AND (f.project='' OR EXISTS(
 SELECT 1 FROM knowledge_inheritance h WHERE h.workspace_id=f.workspace AND h.project_id=f.project AND h.enabled=1)))
 AND NOT EXISTS(SELECT 1 FROM knowledge_exclusions ex WHERE ex.workspace_id=f.workspace AND ex.project_id=f.project AND ex.source_id=repo.id))))
BEGIN SELECT RAISE(IGNORE); END;

