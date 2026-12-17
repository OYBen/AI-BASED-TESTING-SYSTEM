CREATE TABLE master_case_reply_destinations (
    receipt_id INTEGER PRIMARY KEY REFERENCES dingtalk_integration_receipts(id),
    destination_digest TEXT NOT NULL
);
CREATE TABLE master_case_delivery_attempts (
    delivery_key TEXT PRIMARY KEY REFERENCES master_case_delivery_intents(delivery_key),
    state TEXT NOT NULL CHECK(state IN ('dispatching','channel_accepted','unknown')),
    started_at INTEGER NOT NULL,
    finished_at INTEGER
);
