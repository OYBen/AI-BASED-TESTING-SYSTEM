CREATE TABLE leader_plans (
    task_id INTEGER NOT NULL REFERENCES tasks(id),
    version INTEGER NOT NULL CHECK (version > 0),
    project_id TEXT NOT NULL,
    leader_task_id INTEGER NOT NULL REFERENCES tasks(id),
    leader_attempt_id INTEGER NOT NULL REFERENCES attempts(id),
    proposal_digest TEXT NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('proposed', 'needs_clarification', 'accepted')),
    question TEXT,
    created_at INTEGER NOT NULL,
    approved_at INTEGER,
    approval_note TEXT,
    PRIMARY KEY (task_id, version)
);

CREATE TABLE leader_plan_items (
    task_id INTEGER NOT NULL,
    version INTEGER NOT NULL,
    item_key TEXT NOT NULL,
    ordinal INTEGER NOT NULL,
    objective TEXT NOT NULL,
    expectation TEXT NOT NULL,
    manifest TEXT NOT NULL,
    worker_task_id INTEGER UNIQUE REFERENCES tasks(id),
    PRIMARY KEY (task_id, version, item_key),
    UNIQUE (task_id, version, ordinal),
    FOREIGN KEY (task_id, version) REFERENCES leader_plans(task_id, version)
);

CREATE TABLE leader_plan_clarifications (
    task_id INTEGER NOT NULL,
    version INTEGER NOT NULL,
    note TEXT NOT NULL,
    followup_leader_task_id INTEGER NOT NULL UNIQUE REFERENCES tasks(id),
    created_at INTEGER NOT NULL,
    PRIMARY KEY (task_id, version),
    FOREIGN KEY (task_id, version) REFERENCES leader_plans(task_id, version)
);
