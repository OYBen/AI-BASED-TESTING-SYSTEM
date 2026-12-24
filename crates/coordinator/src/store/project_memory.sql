CREATE TABLE memory_versions(
 work INTEGER, gen INTEGER, attempt INTEGER, revision TEXT NOT NULL, created INTEGER NOT NULL,
 withdrawn INTEGER, PRIMARY KEY(work,gen,attempt));
CREATE TRIGGER memory_review AFTER INSERT ON agent_reviews BEGIN
 INSERT OR IGNORE INTO memory_versions VALUES(new.work_id,new.generation,new.attempt_id,new.evidence_digest,new.submitted_at,NULL);
END;
CREATE TABLE memory_events(
 id INTEGER PRIMARY KEY, work INTEGER NOT NULL, gen INTEGER NOT NULL, attempt INTEGER NOT NULL,
 node TEXT NOT NULL, action TEXT NOT NULL, snapshot TEXT NOT NULL, payload TEXT NOT NULL, at INTEGER NOT NULL,
 UNIQUE(work,gen,attempt,node,action,snapshot,payload));
CREATE VIEW memory_scope AS SELECT w.id work,w.task_id task,s.workspace_id ws,s.delivery_project_id project,i.principal_id actor
 FROM master_planning_work w JOIN task_scopes s ON s.task_id=w.task_id AND s.scope_version=w.scope_version
 JOIN master_intakes i ON w.intake_key=i.intake_key AND i.workspace_id=s.workspace_id
 JOIN trusted_channel_intake_authority a ON a.intake_key=i.intake_key
 JOIN trusted_channel_request_decisions d ON d.receipt_id=a.receipt_id AND d.result='accepted' AND d.principal_id=i.principal_id
 JOIN trusted_channel_identities u ON u.id=d.identity_id AND u.revision=d.identity_revision AND u.status='active' AND u.principal_id=i.principal_id
 JOIN workspace_principals p ON p.id=i.principal_id AND p.active=1
 WHERE i.conflicted=0 AND s.delivery_project_id IS NOT NULL;
