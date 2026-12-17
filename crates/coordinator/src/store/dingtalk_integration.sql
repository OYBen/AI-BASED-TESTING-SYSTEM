CREATE TABLE dingtalk_integration_robots (
    id INTEGER PRIMARY KEY,
    application_key TEXT NOT NULL UNIQUE,
    corp_id TEXT NOT NULL,
    robot_code TEXT NOT NULL,
    generation INTEGER NOT NULL DEFAULT 0,
    UNIQUE (corp_id, robot_code)
);

CREATE TABLE dingtalk_integration_configs (
    workspace_id TEXT PRIMARY KEY REFERENCES workspaces(id),
    robot_id INTEGER NOT NULL REFERENCES dingtalk_integration_robots(id),
    display_name TEXT NOT NULL,
    credential_ref TEXT NOT NULL,
    revision INTEGER NOT NULL DEFAULT 1,
    last_observed_at_ms INTEGER,
    last_connected_at_ms INTEGER
);

CREATE TABLE dingtalk_integration_owners (
    robot_id INTEGER PRIMARY KEY REFERENCES dingtalk_integration_robots(id),
    workspace_id TEXT NOT NULL UNIQUE REFERENCES dingtalk_integration_configs(workspace_id),
    generation INTEGER NOT NULL,
    epoch INTEGER NOT NULL,
    effective_at_ms INTEGER NOT NULL,
    state TEXT NOT NULL CHECK (state IN ('starting','connected','error','recovering','stopping')),
    observed_at_ms INTEGER
);

CREATE TABLE dingtalk_integration_receipts (
    id INTEGER PRIMARY KEY,
    robot_id INTEGER NOT NULL REFERENCES dingtalk_integration_robots(id),
    conversation_id TEXT NOT NULL,
    source_message_id TEXT NOT NULL,
    fingerprint TEXT NOT NULL,
    workspace_id TEXT NOT NULL REFERENCES workspaces(id),
    segment_id INTEGER NOT NULL REFERENCES conversation_segments(id),
    generation INTEGER NOT NULL,
    epoch INTEGER NOT NULL,
    occurred_at_ms INTEGER NOT NULL,
    received_at_ms INTEGER NOT NULL,
    disposition TEXT NOT NULL CHECK (disposition IN ('ordinary','master')),
    conflicted_at_ms INTEGER,
    UNIQUE (robot_id, conversation_id, source_message_id)
);
