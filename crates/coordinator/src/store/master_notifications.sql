CREATE TABLE master_notification_outbox (
    id INTEGER PRIMARY KEY,
    question_id INTEGER UNIQUE NOT NULL REFERENCES master_questions,
    intake_key TEXT NOT NULL REFERENCES master_intakes,
    segment_id INTEGER REFERENCES conversation_segments,
    status TEXT NOT NULL CHECK(status IN ('pending','dispatching','unknown','retryable','channel_accepted','failed','unavailable')),
    generation INTEGER NOT NULL DEFAULT 0,
    lease_until INTEGER,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);
CREATE TABLE master_notification_reports (
    notification_id INTEGER NOT NULL REFERENCES master_notification_outbox,
    generation INTEGER NOT NULL,
    result TEXT NOT NULL,
    reference TEXT,
    recorded_at INTEGER NOT NULL,
    PRIMARY KEY(notification_id,generation,result)
);
