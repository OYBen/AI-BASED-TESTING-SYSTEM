-- Maintained only by the owner of a registered connector. No URL, secret,
-- executable or file path can be supplied via a workbench request.
CREATE TABLE checklist_read_bridges(
 workspace TEXT NOT NULL,project TEXT NOT NULL,kind TEXT NOT NULL CHECK(kind IN('skill','service','mcp','git')),
 handle TEXT NOT NULL,port INTEGER NOT NULL CHECK(port BETWEEN 1024 AND 65535),
 public_key BLOB NOT NULL CHECK(length(public_key)=32),
 PRIMARY KEY(workspace,project,kind,handle));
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
 SELECT 1 FROM checklist_capabilities a WHERE a.workspace=f.workspace AND a.active=1 AND a.project IN ('',coalesce(s.project_id,''))
 AND a.reference=r.handle AND a.kind=r.kind))
 OR (r.kind='git' AND (b.mode='git' OR b.repository_id IS NOT NULL AND b.capability_ref IS NULL)
 AND y.status='active' AND y.active_commit=y.commit_id AND y.rowid=(SELECT z.rowid FROM knowledge_runner_sync z
 WHERE z.workspace_id=f.workspace AND coalesce(z.project_id,'')=f.project AND z.source_id=y.source_id AND z.runner_id=y.runner_id
 ORDER BY z.recorded_at DESC,z.rowid DESC LIMIT 1)));

