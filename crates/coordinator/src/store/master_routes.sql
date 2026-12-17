CREATE TABLE master_dingtalk_route_windows (
    segment_id INTEGER PRIMARY KEY REFERENCES conversation_segments(id),
    app_id TEXT NOT NULL,
    corp_id TEXT NOT NULL,
    conversation_id TEXT NOT NULL,
    binding_version INTEGER NOT NULL,
    principal_id TEXT NOT NULL REFERENCES workspace_principals(id),
    sender_staff_id TEXT NOT NULL,
    token_sha256 TEXT NOT NULL UNIQUE REFERENCES workspace_dingtalk_bridges(token_sha256),
    opened_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL,
    closed_at INTEGER,
    UNIQUE(app_id,corp_id,conversation_id,binding_version),
    FOREIGN KEY(app_id,corp_id,conversation_id)
      REFERENCES workspace_dingtalk_conversations(app_id,corp_id,conversation_id)
);
CREATE UNIQUE INDEX master_dingtalk_one_open_window ON master_dingtalk_route_windows(app_id,corp_id,conversation_id)
    WHERE closed_at IS NULL;

