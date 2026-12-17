CREATE TABLE master_bot_command_config (
    singleton INTEGER PRIMARY KEY CHECK(singleton=1),
    version INTEGER NOT NULL,
    payload TEXT NOT NULL,
    applied_at_ms INTEGER NOT NULL
);
CREATE TABLE master_bot_command_errors (
    fingerprint TEXT PRIMARY KEY,
    reason TEXT NOT NULL,
    observed_at_ms INTEGER NOT NULL
);
CREATE TABLE master_bot_command_receipts (
    receipt_id INTEGER PRIMARY KEY REFERENCES dingtalk_integration_receipts(id),
    version INTEGER NOT NULL,
    command_id TEXT,
    disposition TEXT NOT NULL,
    message_id INTEGER NOT NULL REFERENCES conversation_messages(id),
    reply_body TEXT,
    answer_digest TEXT,
    principal_id TEXT,
    identity_id INTEGER,
    identity_revision INTEGER,
    destination_digest TEXT,
    reply_scope_digest TEXT,
    delivery TEXT CHECK(delivery IN ('destination_unverified','pending','dispatching','channel_accepted','failed','unknown','revoked'))
);

