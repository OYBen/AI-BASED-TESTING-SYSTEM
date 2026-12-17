CREATE TABLE runtime_auth_rules (
    id INTEGER PRIMARY KEY,
    name TEXT NOT NULL,
    agent_id TEXT,
    publication_key TEXT NOT NULL,
    payload_digest TEXT NOT NULL,
    scope_kind TEXT NOT NULL CHECK(scope_kind IN ('platform','workspace','project')),
    workspace_id TEXT,
    project_id TEXT,
    action TEXT NOT NULL CHECK(action IN ('master.clarification.enqueue','fixture.order.create')),
    resource_id INTEGER NOT NULL CHECK(resource_id>0),
    source_workspace TEXT NOT NULL,
    source_project TEXT,
    published_by TEXT NOT NULL,
    published_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL,
    revoked_by TEXT,
    revoked_at INTEGER,
    UNIQUE(published_by,publication_key),
    CHECK((scope_kind='platform')=(workspace_id IS NULL)),
    CHECK((scope_kind='project')=(project_id IS NOT NULL))
);
CREATE INDEX runtime_auth_rule_match ON runtime_auth_rules(action,resource_id,id);
CREATE TABLE runtime_auth_contexts (
    host TEXT NOT NULL CHECK(host IN ('master','runner')),
    run_id TEXT NOT NULL,
    generation INTEGER NOT NULL,
    host_id TEXT NOT NULL,
    agent_id TEXT NOT NULL,
    workspace_id TEXT NOT NULL,
    project_id TEXT,
    rule_ceiling INTEGER NOT NULL,
    PRIMARY KEY(host,run_id,generation)
);
CREATE TABLE runtime_auth_permits (
    id INTEGER PRIMARY KEY,
    host TEXT NOT NULL,
    run_id TEXT NOT NULL,
    generation INTEGER NOT NULL,
    rule_id INTEGER NOT NULL REFERENCES runtime_auth_rules(id),
    created_at INTEGER NOT NULL,
    UNIQUE(host,run_id,generation,rule_id),
    FOREIGN KEY(host,run_id,generation) REFERENCES runtime_auth_contexts(host,run_id,generation)
);
CREATE TABLE runtime_auth_requests (
    id INTEGER PRIMARY KEY,
    host TEXT NOT NULL,
    run_id TEXT NOT NULL,
    generation INTEGER NOT NULL,
    operation_id TEXT NOT NULL,
    action TEXT NOT NULL,
    resource_id INTEGER NOT NULL,
    parameter_digest TEXT NOT NULL,
    host_request_ref TEXT NOT NULL,
    permit_id INTEGER REFERENCES runtime_auth_permits(id),
    match_state TEXT NOT NULL CHECK(match_state IN ('first_match','reuse','source_required')),
    decision TEXT NOT NULL CHECK(decision IN ('auto_allowed','source_required')),
    requested_at INTEGER NOT NULL,
    UNIQUE(host,run_id,generation,operation_id),
    FOREIGN KEY(host,run_id,generation) REFERENCES runtime_auth_contexts(host,run_id,generation)
);
CREATE TABLE runtime_auth_results (
    request_id INTEGER PRIMARY KEY REFERENCES runtime_auth_requests(id),
    host_state TEXT NOT NULL,
    outcome TEXT NOT NULL,
    effect_reference TEXT,
    recorded_at INTEGER NOT NULL
);
