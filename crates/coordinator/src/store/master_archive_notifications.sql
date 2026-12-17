ALTER TABLE master_intakes ADD COLUMN original_segment_id INTEGER REFERENCES conversation_segments;
ALTER TABLE master_notification_reports RENAME TO master_notification_reports_before_archive;
ALTER TABLE master_notification_outbox RENAME TO master_notification_outbox_before_archive;
CREATE TABLE master_notification_outbox (
    id INTEGER PRIMARY KEY,
    question_id INTEGER UNIQUE REFERENCES master_questions,
    archive_work_id INTEGER UNIQUE REFERENCES master_planning_work,
    archive_fingerprint TEXT,
    intake_key TEXT NOT NULL REFERENCES master_intakes,
    segment_id INTEGER REFERENCES conversation_segments,
    status TEXT NOT NULL CHECK(status IN ('pending','dispatching','unknown','retryable','channel_accepted','failed','unavailable')),
    generation INTEGER NOT NULL DEFAULT 0,
    lease_until INTEGER,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    CHECK((question_id IS NOT NULL AND archive_work_id IS NULL AND archive_fingerprint IS NULL)
       OR (question_id IS NULL AND archive_work_id IS NOT NULL AND archive_fingerprint IS NOT NULL))
);
INSERT INTO master_notification_outbox(id,question_id,intake_key,segment_id,status,generation,lease_until,created_at,updated_at)
    SELECT id,question_id,intake_key,segment_id,status,generation,lease_until,created_at,updated_at FROM master_notification_outbox_before_archive;
CREATE TABLE master_notification_reports (
    notification_id INTEGER NOT NULL REFERENCES master_notification_outbox,
    generation INTEGER NOT NULL,
    result TEXT NOT NULL,
    reference TEXT,
    recorded_at INTEGER NOT NULL,
    PRIMARY KEY(notification_id,generation,result)
);
INSERT INTO master_notification_reports SELECT * FROM master_notification_reports_before_archive;
DROP TABLE master_notification_reports_before_archive;
DROP TABLE master_notification_outbox_before_archive;
