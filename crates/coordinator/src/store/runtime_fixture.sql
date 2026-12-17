CREATE TABLE runtime_fixture_links (
 request_id INTEGER PRIMARY KEY REFERENCES runtime_auth_requests(id),
 task_id INTEGER NOT NULL,
 operation_id TEXT NOT NULL,
 attempt_id INTEGER NOT NULL REFERENCES attempts(id),
 generation INTEGER NOT NULL,
 expires_at INTEGER NOT NULL,
 decision_key TEXT,
 approval_id INTEGER UNIQUE REFERENCES tool_approvals(id),
 credential_id INTEGER REFERENCES human_credentials(id),
 UNIQUE(task_id,operation_id,attempt_id,generation),
 FOREIGN KEY(task_id,operation_id) REFERENCES tool_operations(task_id,operation_id)
);
CREATE INDEX runtime_fixture_task ON runtime_fixture_links(task_id,attempt_id,generation);

