ALTER TABLE dingtalk_integration_owners ADD COLUMN workspace_managed INTEGER NOT NULL DEFAULT 0 CHECK(workspace_managed IN (0,1));
ALTER TABLE dingtalk_integration_owners ADD COLUMN receiver_token_hash TEXT;
CREATE TABLE dingtalk_managed_robot_identities (
    corp_id TEXT NOT NULL,
    chatbot_user_id TEXT NOT NULL,
    application_key TEXT NOT NULL COLLATE NOCASE,
    PRIMARY KEY(corp_id,chatbot_user_id)
);
CREATE TABLE dingtalk_managed_segments (
    robot_id INTEGER NOT NULL REFERENCES dingtalk_integration_robots(id),
    generation INTEGER NOT NULL,
    segment_id INTEGER NOT NULL UNIQUE REFERENCES conversation_segments(id),
    PRIMARY KEY(robot_id,generation,segment_id)
);
