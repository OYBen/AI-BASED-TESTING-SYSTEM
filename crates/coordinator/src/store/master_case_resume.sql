CREATE TABLE master_case_resumes (
    work_id INTEGER PRIMARY KEY REFERENCES master_planning_work(id),
    segment_id INTEGER NOT NULL REFERENCES conversation_segments(id),
    binding_version INTEGER NOT NULL,
    manifest_digest TEXT NOT NULL,
    execution_until INTEGER NOT NULL,
    prepared_by TEXT NOT NULL REFERENCES workspace_principals(id),
    authority_ref TEXT NOT NULL,
    notification_id INTEGER UNIQUE REFERENCES master_notification_outbox(id),
    archive_fingerprint TEXT,
    body_sha256 TEXT,
    delivery_sha256 TEXT UNIQUE,
    delivery_until INTEGER,
    delivery_by TEXT REFERENCES workspace_principals(id),
    delivery_authority_ref TEXT,
    authorized_at INTEGER,
    revoked_at INTEGER
);
