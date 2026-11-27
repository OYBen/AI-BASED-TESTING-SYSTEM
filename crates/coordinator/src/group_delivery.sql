CREATE TABLE demand_deliveries (
    task_id INTEGER NOT NULL,
    plan_version INTEGER NOT NULL,
    PRIMARY KEY (task_id, plan_version),
    FOREIGN KEY (task_id, plan_version) REFERENCES leader_plans(task_id, version)
);

CREATE TABLE demand_delivery_decisions (
    id INTEGER PRIMARY KEY,
    task_id INTEGER NOT NULL,
    plan_version INTEGER NOT NULL,
    report_digest TEXT NOT NULL,
    decision TEXT NOT NULL CHECK (decision IN ('archive', 'return')),
    note TEXT NOT NULL,
    actor_id TEXT NOT NULL,
    returned_review_id INTEGER REFERENCES reviews(id),
    outbox_event_id INTEGER UNIQUE REFERENCES outbox(id),
    document TEXT NOT NULL,
    decided_at INTEGER NOT NULL,
    UNIQUE (task_id, plan_version, report_digest),
    FOREIGN KEY (task_id, plan_version) REFERENCES demand_deliveries(task_id, plan_version),
    CHECK ((decision = 'archive' AND outbox_event_id IS NOT NULL AND returned_review_id IS NULL)
        OR (decision = 'return' AND outbox_event_id IS NULL AND returned_review_id IS NOT NULL))
);

CREATE UNIQUE INDEX one_demand_archive ON demand_delivery_decisions(task_id, plan_version)
    WHERE decision = 'archive';
