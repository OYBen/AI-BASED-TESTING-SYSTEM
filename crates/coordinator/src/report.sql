CREATE TABLE report_snapshots (
    review_id INTEGER PRIMARY KEY REFERENCES reviews(id),
    outbox_event_id INTEGER NOT NULL UNIQUE REFERENCES outbox(id),
    created_at INTEGER NOT NULL,
    document TEXT NOT NULL
);
