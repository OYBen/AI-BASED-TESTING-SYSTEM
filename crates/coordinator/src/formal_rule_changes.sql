CREATE TABLE formal_rule_changes (
    source_review_id INTEGER NOT NULL REFERENCES reviews(id),
    change_key TEXT NOT NULL,
    new_basis_version TEXT NOT NULL,
    new_basis_reference TEXT NOT NULL,
    original_expectation TEXT NOT NULL,
    new_expectation TEXT NOT NULL,
    reason TEXT NOT NULL,
    new_task_id INTEGER NOT NULL UNIQUE REFERENCES tasks(id),
    authorized_by TEXT NOT NULL,
    authorized_at INTEGER NOT NULL,
    PRIMARY KEY (source_review_id, change_key),
    UNIQUE (source_review_id, new_basis_version)
);
