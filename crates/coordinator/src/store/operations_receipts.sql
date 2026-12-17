CREATE TABLE inspector_receipt_exceptions (
    id INTEGER PRIMARY KEY,
    command_id INTEGER NOT NULL,
    attempt_id INTEGER REFERENCES attempts(id),
    inspector_id TEXT NOT NULL,
    reported_attempt_id INTEGER NOT NULL,
    reported_generation INTEGER NOT NULL,
    sequence INTEGER NOT NULL,
    observed_at INTEGER,
    received_at INTEGER NOT NULL,
    outcome TEXT NOT NULL CHECK(outcome IN ('rejected','wrong_generation','late','unknown')),
    reason TEXT NOT NULL,
    payload_sha256 TEXT NOT NULL,
    UNIQUE(command_id,inspector_id,sequence,payload_sha256,outcome)
);
CREATE INDEX inspector_receipt_exceptions_attempt
    ON inspector_receipt_exceptions(attempt_id,received_at);
