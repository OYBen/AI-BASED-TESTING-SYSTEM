CREATE TABLE IF NOT EXISTS model_budget_grants (
    id TEXT PRIMARY KEY NOT NULL,
    project_id TEXT NOT NULL,
    purpose TEXT NOT NULL,
    model TEXT NOT NULL,
    valid_from INTEGER NOT NULL CHECK (valid_from >= 0),
    valid_until INTEGER NOT NULL CHECK (valid_until > valid_from),
    max_requests INTEGER NOT NULL CHECK (max_requests > 0),
    max_tokens INTEGER NOT NULL CHECK (max_tokens > 0),
    requests INTEGER NOT NULL DEFAULT 0 CHECK (requests BETWEEN 0 AND max_requests),
    charged_tokens INTEGER NOT NULL DEFAULT 0 CHECK (charged_tokens BETWEEN 0 AND max_tokens),
    frozen INTEGER NOT NULL DEFAULT 0 CHECK (frozen IN (0, 1)),
    UNIQUE (id, project_id, purpose, model)
);

CREATE TABLE IF NOT EXISTS model_budget_reservations (
    project_id TEXT NOT NULL,
    purpose TEXT NOT NULL,
    model TEXT NOT NULL,
    request_key TEXT NOT NULL,
    grant_id TEXT NOT NULL,
    reserved_tokens INTEGER NOT NULL CHECK (reserved_tokens > 0),
    actual_tokens INTEGER CHECK (actual_tokens >= 0),
    PRIMARY KEY (project_id, purpose, model, request_key),
    FOREIGN KEY (grant_id, project_id, purpose, model)
        REFERENCES model_budget_grants (id, project_id, purpose, model)
);
