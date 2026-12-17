CREATE TABLE workspace_duty_authority_sources (
    source_key TEXT PRIMARY KEY,
    source_kind TEXT NOT NULL CHECK(source_kind IN ('task','project')),
    approver_id TEXT NOT NULL REFERENCES workspace_principals(id),
    issuer_id TEXT NOT NULL REFERENCES workspace_principals(id),
    configured_source_digest TEXT NOT NULL,
    expires_at INTEGER,
    registered_at INTEGER NOT NULL,
    revoked_at INTEGER,
    revoked_by TEXT,
    revoke_reason TEXT,
    CHECK(approver_id<>issuer_id)
);
ALTER TABLE workspace_duty_appointments ADD COLUMN source_key TEXT REFERENCES workspace_duty_authority_sources(source_key);
ALTER TABLE workspace_business_duty_appointments ADD COLUMN source_key TEXT REFERENCES workspace_duty_authority_sources(source_key);
ALTER TABLE workspace_project_duty_appointments ADD COLUMN source_key TEXT REFERENCES workspace_duty_authority_sources(source_key);
CREATE INDEX workspace_evidence_appointment_source ON workspace_duty_appointments(source_key);
CREATE INDEX workspace_business_appointment_source ON workspace_business_duty_appointments(source_key);
CREATE INDEX workspace_project_appointment_source ON workspace_project_duty_appointments(source_key);

CREATE VIEW workspace_live_duty_authority_sources AS
SELECT s.* FROM workspace_duty_authority_sources s
JOIN workspace_principals p ON p.id=s.approver_id AND p.active=1 AND p.kind='person'
JOIN workbench_accounts w ON w.principal_id=p.id AND w.active=1 AND w.password_hash IS NOT NULL
 AND w.temporary_until IS NULL
JOIN workspace_principals i ON i.id=s.issuer_id AND i.active=1 AND i.kind='person'
JOIN workbench_accounts iw ON iw.principal_id=i.id AND iw.active=1 AND iw.password_hash IS NOT NULL
 AND iw.temporary_until IS NULL
WHERE s.revoked_at IS NULL AND s.expires_at>unixepoch();

DROP VIEW workspace_live_duty_authorities;
CREATE VIEW workspace_live_duty_authorities AS
SELECT a.* FROM workspace_duty_authorities a
JOIN workspace_duty_appointments d ON d.id=a.appointment_id AND d.approved_at IS NOT NULL
  AND d.revoked_at IS NULL AND d.authority_id=a.id
JOIN workspace_live_duty_authority_sources src ON src.source_key=d.source_key AND src.source_kind='task'
  AND src.approver_id=d.approver_id AND src.issuer_id=d.issuer_id AND src.expires_at>=a.not_after
JOIN workspace_memberships m ON m.id=d.grantee_membership_id AND m.version=d.membership_version
  AND m.removed_at IS NULL
JOIN workspace_principals p ON p.id=d.issuer_id AND p.active=1 AND p.kind='person'
JOIN workbench_accounts w ON w.principal_id=p.id AND w.active=1 AND w.password_hash IS NOT NULL
  AND w.temporary_until IS NULL
WHERE a.revoked_at IS NULL AND a.not_after>unixepoch();

DROP VIEW workspace_live_business_duties;
CREATE VIEW workspace_live_business_duties AS
SELECT d.* FROM workspace_business_duty_appointments d
JOIN workspace_live_duty_authority_sources src ON src.source_key=d.source_key AND src.source_kind='task'
  AND src.approver_id=d.approver_id AND src.issuer_id=d.issuer_id AND src.expires_at>=d.expires_at
JOIN workspace_memberships m ON m.id=d.grantee_membership_id AND m.version=d.membership_version
 AND m.principal_id=d.grantee_id AND m.workspace_id=d.workspace_id AND m.base_role='editor' AND m.removed_at IS NULL
JOIN task_scopes s ON s.task_id=d.task_id AND s.workspace_id=d.workspace_id
 AND s.scope_version=d.scope_version AND s.delivery_project_id IS d.project_id
JOIN workspace_principals p ON p.id=d.grantee_id AND p.active=1 AND p.kind='person'
JOIN workbench_accounts w ON w.principal_id=p.id AND w.active=1 AND w.password_hash IS NOT NULL AND w.temporary_until IS NULL
JOIN workspace_principals issuer ON issuer.id=d.issuer_id AND issuer.active=1 AND issuer.kind='person'
JOIN workbench_accounts issuer_account ON issuer_account.principal_id=issuer.id AND issuer_account.active=1
 AND issuer_account.password_hash IS NOT NULL AND issuer_account.temporary_until IS NULL
WHERE d.approved_at IS NOT NULL AND d.issued_at IS NOT NULL AND d.consumed_at IS NULL AND d.revoked_at IS NULL
  AND d.expires_at>unixepoch()
  AND d.business_version=(SELECT coalesce(max(id),0) FROM events WHERE task_id=d.task_id);

DROP VIEW workspace_live_project_duties;
CREATE VIEW workspace_live_project_duties AS
SELECT a.* FROM workspace_project_duty_appointments a
JOIN workspace_live_duty_authority_sources src ON src.source_key=a.source_key AND src.source_kind='project'
  AND src.approver_id=a.approver_id AND src.issuer_id=a.issuer_id AND src.expires_at>=a.expires_at
JOIN workspace_memberships m ON m.id=a.membership_id AND m.principal_id=a.grantee_id
 AND m.workspace_id=a.workspace_id AND m.base_role='editor' AND m.version=a.membership_version AND m.removed_at IS NULL
JOIN workspace_principals p ON p.id=a.grantee_id AND p.active=1 AND p.kind='person'
JOIN workbench_accounts w ON w.principal_id=p.id AND w.active=1 AND w.password_hash IS NOT NULL AND w.temporary_until IS NULL
JOIN workspace_principals i ON i.id=a.issuer_id AND i.active=1 AND i.kind='person'
JOIN workbench_accounts iw ON iw.principal_id=i.id AND iw.active=1 AND iw.password_hash IS NOT NULL AND iw.temporary_until IS NULL
WHERE a.approved_at IS NOT NULL AND a.issued_at IS NOT NULL AND a.revoked_at IS NULL AND a.consumed_at IS NULL
 AND a.expires_at>unixepoch();

