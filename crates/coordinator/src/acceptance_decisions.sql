CREATE TABLE report_acceptance_decisions (
    review_id INTEGER PRIMARY KEY REFERENCES reviews(id),
    acceptance_version INTEGER NOT NULL CHECK (acceptance_version > 0),
    report_identity TEXT NOT NULL,
    decision TEXT NOT NULL CHECK (decision IN ('archive', 'return')),
    note TEXT NOT NULL,
    actor_id TEXT NOT NULL,
    decided_at INTEGER NOT NULL
);
