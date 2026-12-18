-- Schema 127: Master v1.2 Gap D — Proactive DingTalk original-conversation delivery tracking
-- for runtime assist requests (login / material / decision), deduplicated per (assist_id, assist_version).

CREATE TABLE runtime_assist_dingtalk_deliveries (
    assist_id TEXT NOT NULL REFERENCES runtime_assist_requests(id),
    assist_version INTEGER NOT NULL,
    task_id INTEGER NOT NULL REFERENCES tasks(id),
    message_id INTEGER UNIQUE NOT NULL REFERENCES conversation_messages(id),
    robot INTEGER NOT NULL,
    generation INTEGER NOT NULL,
    epoch INTEGER NOT NULL,
    state TEXT NOT NULL CHECK(state IN ('dispatching', 'channel_accepted', 'unknown', 'failed')),
    started INTEGER NOT NULL,
    finished INTEGER,
    reference_digest TEXT,
    PRIMARY KEY (assist_id, assist_version)
);

CREATE INDEX idx_runtime_assist_dingtalk_deliveries_task
    ON runtime_assist_dingtalk_deliveries(task_id, started DESC);
