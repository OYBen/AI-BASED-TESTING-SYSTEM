-- One-time tombstones for records already expired under the pre-104 implicit TTL.
-- Explicit expirations remain enforced on their original records.
CREATE TABLE retired_trial_grants (
    kind TEXT NOT NULL,
    object_id INTEGER NOT NULL,
    generation INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY(kind,object_id,generation)
) WITHOUT ROWID;
INSERT INTO retired_trial_grants(kind,object_id)
 SELECT 'dialog',receipt FROM checklist_dialog WHERE created_at <= unixepoch()-1800;
INSERT INTO retired_trial_grants(kind,object_id)
 SELECT 'notification',id FROM master_notification_outbox
 WHERE intake_ordinal IS NOT NULL AND created_at <= unixepoch()-1800;
INSERT INTO retired_trial_grants(kind,object_id,generation)
 SELECT 'owner',robot_id,generation FROM dingtalk_integration_owners
 WHERE workspace_managed=0 AND effective_at_ms <= CAST(round((julianday('now')-2440587.5)*86400000) AS INTEGER)-1800000;

-- Existing sender rows always retain their explicit original expiration.
ALTER TABLE master_pilot_sender_restorations ADD COLUMN until_revoked INTEGER NOT NULL DEFAULT 0 CHECK(until_revoked IN (0,1));
DROP VIEW master_pilot_sender_active;
CREATE VIEW master_pilot_sender_active AS
SELECT r.* FROM master_pilot_sender_restorations r
JOIN workbench_accounts a ON a.username=r.username AND a.principal_id=r.principal_id AND a.active=1
    AND a.superadministrator=0 AND a.administrator=0
JOIN workspace_principals p ON p.id=r.principal_id AND p.active=1 AND p.kind='person'
JOIN workspace_identities i ON i.principal_id=r.principal_id AND i.channel='dingtalk' AND i.issuer=r.app_id
    AND i.tenant=r.corp_id AND i.subject=r.sender_staff_id AND i.active=1
JOIN workspace_dingtalk_conversations c ON c.app_id=r.app_id AND c.corp_id=r.corp_id
    AND c.conversation_id=r.conversation_id AND c.workspace_id=r.workspace_id AND c.project_id=r.project_id
JOIN workspace_projects j ON j.workspace_id=r.workspace_id AND j.id=r.project_id AND j.status='active'
JOIN workspaces w ON w.id=r.workspace_id AND w.status='active'
WHERE r.sealed_at IS NULL AND (r.until_revoked=1 OR r.expires_at>unixepoch());

-- Reserve 0 for newly issued untimed records. Old invalid records stay invalid.
UPDATE master_case_project_questions SET expires_at=-1 WHERE expires_at=0;
UPDATE master_attribution_versions SET expires_at=-1 WHERE expires_at=0;
UPDATE master_questions SET expires_at=-1 WHERE expires_at=0;
UPDATE master_case_resumes SET execution_until=-1 WHERE execution_until=0;
UPDATE master_case_resumes SET delivery_until=-1 WHERE delivery_sha256 IS NOT NULL AND delivery_until IS NULL;
