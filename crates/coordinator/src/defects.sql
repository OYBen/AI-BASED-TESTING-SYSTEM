CREATE TABLE product_defects (
    id INTEGER PRIMARY KEY,
    project_id TEXT NOT NULL,
    external_id TEXT NOT NULL,
    source_review_id INTEGER NOT NULL UNIQUE REFERENCES reviews(id),
    source_task_id INTEGER NOT NULL REFERENCES tasks(id),
    source_attempt_id INTEGER NOT NULL REFERENCES attempts(id),
    source_evidence_digest TEXT NOT NULL,
    source_build_id TEXT NOT NULL,
    source_workspace_id TEXT NOT NULL,
    expectation TEXT NOT NULL,
    manifest TEXT NOT NULL,
    status TEXT NOT NULL CHECK (status IN (
        'waiting_for_target_build', 'verification_pending', 'verification_inconclusive',
        'reopened', 'closed', 'legacy_handoff'
    )),
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    FOREIGN KEY (source_attempt_id, source_evidence_digest)
        REFERENCES evidence_uploads(attempt_id, digest),
    UNIQUE (project_id, external_id)
);

CREATE TABLE defect_builds (
    id INTEGER PRIMARY KEY,
    defect_id INTEGER NOT NULL REFERENCES product_defects(id),
    target_build_id TEXT NOT NULL,
    deployment_attempt_id INTEGER NOT NULL REFERENCES attempts(id),
    deployment_evidence_digest TEXT NOT NULL,
    verification_task_id INTEGER NOT NULL UNIQUE REFERENCES tasks(id),
    registered_at INTEGER NOT NULL,
    verification_attempt_id INTEGER REFERENCES attempts(id),
    verification_evidence_digest TEXT,
    outcome TEXT CHECK (outcome IN ('passed', 'failed', 'inconclusive')),
    FOREIGN KEY (deployment_attempt_id, deployment_evidence_digest)
        REFERENCES evidence_uploads(attempt_id, digest),
    FOREIGN KEY (verification_attempt_id, verification_evidence_digest)
        REFERENCES evidence_uploads(attempt_id, digest),
    UNIQUE (defect_id, target_build_id),
    CHECK ((verification_attempt_id IS NULL) = (outcome IS NULL)),
    CHECK ((verification_attempt_id IS NULL) = (verification_evidence_digest IS NULL))
);

CREATE TABLE defect_build_signals (
    defect_id INTEGER NOT NULL REFERENCES product_defects(id),
    event_key TEXT NOT NULL,
    build_id INTEGER NOT NULL REFERENCES defect_builds(id),
    deployment_attempt_id INTEGER NOT NULL,
    deployment_evidence_digest TEXT NOT NULL,
    PRIMARY KEY (defect_id, event_key),
    FOREIGN KEY (deployment_attempt_id, deployment_evidence_digest)
        REFERENCES evidence_uploads(attempt_id, digest)
);

CREATE TABLE defect_handoffs (
    defect_id INTEGER PRIMARY KEY REFERENCES product_defects(id),
    release_version TEXT NOT NULL,
    recipient TEXT NOT NULL,
    due_at INTEGER NOT NULL,
    reason TEXT NOT NULL,
    authorized_at INTEGER NOT NULL
);
