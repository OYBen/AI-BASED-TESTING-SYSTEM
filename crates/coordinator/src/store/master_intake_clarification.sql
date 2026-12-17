CREATE TABLE master_intake_replies (
    intake_key TEXT NOT NULL,
    item_ordinal INTEGER NOT NULL,
    segment_id INTEGER NOT NULL REFERENCES conversation_segments,
    source_message TEXT NOT NULL,
    answer TEXT NOT NULL,
    received_at INTEGER NOT NULL,
    PRIMARY KEY(intake_key,item_ordinal),
    UNIQUE(segment_id,source_message),
    FOREIGN KEY(intake_key,item_ordinal) REFERENCES master_items(intake_key,ordinal)
);
ALTER TABLE master_notification_reports RENAME TO master_notification_reports_before_intake;
ALTER TABLE master_notification_outbox RENAME TO master_notification_outbox_before_intake;
CREATE TABLE master_notification_outbox (
    id INTEGER PRIMARY KEY,
    question_id INTEGER UNIQUE REFERENCES master_questions,
    archive_work_id INTEGER UNIQUE REFERENCES master_planning_work,
    archive_fingerprint TEXT,
    intake_key TEXT NOT NULL REFERENCES master_intakes,
    intake_ordinal INTEGER,
    segment_id INTEGER REFERENCES conversation_segments,
    status TEXT NOT NULL CHECK(status IN ('pending','dispatching','unknown','retryable','channel_accepted','failed','unavailable')),
    generation INTEGER NOT NULL DEFAULT 0,
    lease_until INTEGER,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    UNIQUE(intake_key,intake_ordinal),
    FOREIGN KEY(intake_key,intake_ordinal) REFERENCES master_items(intake_key,ordinal),
    CHECK((question_id IS NOT NULL AND archive_work_id IS NULL AND archive_fingerprint IS NULL AND intake_ordinal IS NULL)
       OR (question_id IS NULL AND archive_work_id IS NOT NULL AND archive_fingerprint IS NOT NULL AND intake_ordinal IS NULL)
       OR (question_id IS NULL AND archive_work_id IS NULL AND archive_fingerprint IS NULL AND intake_ordinal IS NOT NULL))
);
INSERT INTO master_notification_outbox(id,question_id,archive_work_id,archive_fingerprint,intake_key,segment_id,status,generation,lease_until,created_at,updated_at)
    SELECT id,question_id,archive_work_id,archive_fingerprint,intake_key,segment_id,status,generation,lease_until,created_at,updated_at
    FROM master_notification_outbox_before_intake;
CREATE TABLE master_notification_reports (
    notification_id INTEGER NOT NULL REFERENCES master_notification_outbox,
    generation INTEGER NOT NULL,
    result TEXT NOT NULL,
    reference TEXT,
    recorded_at INTEGER NOT NULL,
    PRIMARY KEY(notification_id,generation,result)
);
INSERT INTO master_notification_reports SELECT * FROM master_notification_reports_before_intake;
DROP TABLE master_notification_reports_before_intake;
DROP TABLE master_notification_outbox_before_intake;

ALTER TABLE master_intakes ADD COLUMN trial_scope_key TEXT;
CREATE UNIQUE INDEX master_intakes_one_per_trial ON master_intakes(trial_scope_key) WHERE trial_scope_key IS NOT NULL;
