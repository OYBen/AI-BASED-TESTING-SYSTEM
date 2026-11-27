ALTER TABLE tasks ADD COLUMN role_id TEXT NOT NULL DEFAULT 'test-worker' CHECK (role_id IN (
    'test-leader', 'test-worker', 'test-auditor', 'test-asset', 'test-repeator'
));

ALTER TABLE attempts ADD COLUMN role_id TEXT NOT NULL DEFAULT 'test-worker' CHECK (role_id IN (
    'test-leader', 'test-worker', 'test-auditor', 'test-asset', 'test-repeator'
));

ALTER TABLE attempts ADD COLUMN workspace_id TEXT;

CREATE INDEX ready_tasks_by_role ON tasks(role_id, id) WHERE status = 'ready';
