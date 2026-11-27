CREATE TABLE reviews (
    id INTEGER PRIMARY KEY,
    project_id TEXT NOT NULL,
    source_task_id INTEGER NOT NULL REFERENCES tasks(id),
    source_attempt_id INTEGER NOT NULL UNIQUE REFERENCES attempts(id),
    source_evidence TEXT NOT NULL,
    source_outcome TEXT NOT NULL CHECK (source_outcome IN ('passed', 'failed', 'inconclusive')),
    source_workspace_id TEXT NOT NULL,
    auditor_task_id INTEGER NOT NULL UNIQUE REFERENCES tasks(id),
    auditor_attempt_id INTEGER REFERENCES attempts(id),
    status TEXT NOT NULL CHECK (status IN ('review_pending', 'awaiting_acceptance', 'rework_requested', 'archived')),
    created_at INTEGER NOT NULL,
    decision TEXT CHECK (decision IN ('approve', 'request_rework')),
    review_note TEXT,
    reviewed_at INTEGER,
    acceptance_note TEXT,
    accepted_at INTEGER,
    rework_task_id INTEGER UNIQUE REFERENCES tasks(id)
);
