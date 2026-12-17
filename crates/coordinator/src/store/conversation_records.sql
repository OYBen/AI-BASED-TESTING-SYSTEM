INSERT INTO workspace_action_catalog VALUES
 ('workspace.conversation.read','读取获准的会话记录','workspace',0,1,0,0,0);
INSERT INTO workspace_membership_role_actions VALUES
 ('reader','workspace.conversation.read'),('editor','workspace.conversation.read');

CREATE TABLE conversation_segments (
    id INTEGER PRIMARY KEY,
    app_id TEXT NOT NULL,
    corp_id TEXT NOT NULL,
    source_conversation TEXT NOT NULL,
    binding_version INTEGER NOT NULL CHECK(binding_version > 0),
    workspace_id TEXT NOT NULL REFERENCES workspaces(id),
    project_id TEXT,
    display_name TEXT NOT NULL,
    kind TEXT NOT NULL CHECK(kind IN ('direct','group')),
    recipient_name TEXT,
    robot_name TEXT NOT NULL,
    retention_seconds INTEGER NOT NULL CHECK(retention_seconds > 0),
    body_allowed INTEGER NOT NULL CHECK(body_allowed IN (0,1)),
    deactivated_at INTEGER,
    FOREIGN KEY(workspace_id,project_id) REFERENCES workspace_projects(workspace_id,id),
    UNIQUE(app_id,corp_id,source_conversation,binding_version)
);
CREATE UNIQUE INDEX conversation_active_segment ON conversation_segments(app_id,corp_id,source_conversation)
WHERE deactivated_at IS NULL;

CREATE TABLE conversation_audience (
    id INTEGER PRIMARY KEY,
    segment_id INTEGER NOT NULL REFERENCES conversation_segments(id),
    principal_id TEXT NOT NULL REFERENCES workspace_principals(id),
    eligible_from INTEGER NOT NULL,
    evidence_ref TEXT NOT NULL,
    revoked_at INTEGER,
    revocation_ref TEXT,
    UNIQUE(segment_id,principal_id,eligible_from)
);
CREATE UNIQUE INDEX conversation_audience_active ON conversation_audience(segment_id,principal_id)
WHERE revoked_at IS NULL;

CREATE TABLE conversation_messages (
    id INTEGER PRIMARY KEY,
    segment_id INTEGER NOT NULL REFERENCES conversation_segments(id),
    logical_key TEXT NOT NULL UNIQUE,
    source_message_id TEXT,
    source_fingerprint TEXT,
    direction TEXT NOT NULL CHECK(direction IN ('inbound','outbound')),
    sender_principal_id TEXT REFERENCES workspace_principals(id),
    sender_name TEXT NOT NULL,
    recipient_name TEXT,
    sent_at INTEGER,
    recorded_at INTEGER NOT NULL,
    business_state TEXT NOT NULL CHECK(business_state IN ('accepted','not_accepted','reply')),
    task_id INTEGER REFERENCES tasks(id),
    reply_to INTEGER REFERENCES conversation_messages(id),
    content_state TEXT NOT NULL CHECK(content_state IN ('available','unavailable','recalled','purged')),
    transmission TEXT CHECK(transmission IN ('pending','dispatching','unknown','channel_accepted','retryable')),
    destination_reference TEXT,
    attempt_generation INTEGER NOT NULL DEFAULT 0,
    attempt_deadline INTEGER
);
CREATE INDEX conversation_message_order ON conversation_messages(COALESCE(sent_at,recorded_at) DESC,id DESC);
CREATE INDEX conversation_message_segment ON conversation_messages(segment_id,id);
CREATE INDEX conversation_message_retention ON conversation_messages(segment_id,recorded_at);

CREATE TABLE conversation_message_versions (
    message_id INTEGER NOT NULL REFERENCES conversation_messages(id),
    revision INTEGER NOT NULL,
    source_event TEXT NOT NULL,
    body TEXT,
    recorded_at INTEGER NOT NULL,
    PRIMARY KEY(message_id,revision),
    UNIQUE(message_id,source_event)
);
CREATE TABLE conversation_send_observations (
    message_id INTEGER NOT NULL REFERENCES conversation_messages(id),
    generation INTEGER NOT NULL,
    result TEXT NOT NULL,
    reference TEXT,
    recorded_at INTEGER NOT NULL,
    PRIMARY KEY(message_id,generation,result)
);

CREATE TABLE conversation_query_cursors (
    cursor TEXT PRIMARY KEY,
    scope_fingerprint TEXT NOT NULL,
    after_time INTEGER NOT NULL,
    after_id INTEGER NOT NULL,
    expires_at INTEGER NOT NULL
);
