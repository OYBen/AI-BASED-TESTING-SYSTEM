ALTER TABLE leader_plan_items ADD COLUMN item_wait_reason TEXT
    CHECK (item_wait_reason IN ('missing_expectation', 'conflicting_basis', 'missing_target', 'policy_decision'));

CREATE TABLE plan_item_wait_releases (
    task_id INTEGER PRIMARY KEY REFERENCES tasks(id),
    plan_version INTEGER NOT NULL,
    basis_reference TEXT NOT NULL,
    released_at INTEGER NOT NULL
);
