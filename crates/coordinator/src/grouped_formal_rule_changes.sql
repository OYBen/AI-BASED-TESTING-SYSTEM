CREATE TABLE grouped_formal_rule_changes (
    source_decision_id INTEGER NOT NULL REFERENCES demand_delivery_decisions(id),
    item_key TEXT NOT NULL,
    source_review_id INTEGER NOT NULL REFERENCES reviews(id),
    source_task_id INTEGER NOT NULL REFERENCES tasks(id),
    source_attempt_id INTEGER NOT NULL REFERENCES attempts(id),
    change_key TEXT NOT NULL,
    new_basis_version TEXT NOT NULL,
    new_basis_reference TEXT NOT NULL,
    original_expectation TEXT NOT NULL,
    new_expectation TEXT NOT NULL,
    reason TEXT NOT NULL,
    new_task_id INTEGER NOT NULL UNIQUE REFERENCES tasks(id),
    authorized_by TEXT NOT NULL,
    authorized_at INTEGER NOT NULL,
    PRIMARY KEY (source_decision_id, change_key),
    UNIQUE (source_decision_id, item_key, new_basis_version)
);
