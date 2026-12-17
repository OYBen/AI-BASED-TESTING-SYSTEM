CREATE TABLE workspace_principals (
    id TEXT PRIMARY KEY,
    kind TEXT NOT NULL CHECK (kind IN ('person', 'service')),
    active INTEGER NOT NULL DEFAULT 1 CHECK (active IN (0, 1))
);

CREATE TABLE workspace_identities (
    channel TEXT NOT NULL CHECK (channel IN ('workbench', 'dingtalk', 'mcp_user', 'mcp_service')),
    issuer TEXT NOT NULL,
    tenant TEXT NOT NULL,
    subject TEXT NOT NULL,
    principal_id TEXT NOT NULL REFERENCES workspace_principals(id),
    active INTEGER NOT NULL DEFAULT 1 CHECK (active IN (0, 1)),
    PRIMARY KEY (channel, issuer, tenant, subject)
);

CREATE TABLE workspace_permissions (
    id INTEGER PRIMARY KEY,
    principal_id TEXT NOT NULL REFERENCES workspace_principals(id),
    workspace_id TEXT NOT NULL REFERENCES workspaces(id),
    project_id TEXT,
    object_kind TEXT NOT NULL,
    object_id TEXT NOT NULL,
    action TEXT NOT NULL,
    granted_at INTEGER NOT NULL,
    active INTEGER NOT NULL DEFAULT 1 CHECK (active IN (0, 1)),
    FOREIGN KEY (workspace_id, project_id) REFERENCES workspace_projects(workspace_id, id)
);
CREATE UNIQUE INDEX workspace_permission_key ON workspace_permissions
    (principal_id, workspace_id, coalesce(project_id, ''), object_kind, object_id, action);

CREATE TABLE workspace_mcp_grants (
    id TEXT PRIMARY KEY,
    principal_id TEXT NOT NULL REFERENCES workspace_principals(id),
    client_id TEXT NOT NULL,
    workspace_id TEXT NOT NULL REFERENCES workspaces(id),
    project_id TEXT,
    expires_at INTEGER NOT NULL,
    version INTEGER NOT NULL DEFAULT 1,
    revoked_at INTEGER,
    FOREIGN KEY (workspace_id, project_id) REFERENCES workspace_projects(workspace_id, id)
);
CREATE TABLE workspace_mcp_grant_actions (
    grant_id TEXT NOT NULL REFERENCES workspace_mcp_grants(id),
    action TEXT NOT NULL,
    PRIMARY KEY (grant_id, action)
);

CREATE TABLE workspace_access_tokens (
    token_sha256 TEXT PRIMARY KEY,
    channel TEXT NOT NULL,
    issuer TEXT NOT NULL,
    tenant TEXT NOT NULL,
    subject TEXT NOT NULL,
    audience TEXT NOT NULL,
    client_id TEXT,
    grant_id TEXT REFERENCES workspace_mcp_grants(id),
    expires_at INTEGER NOT NULL,
    active INTEGER NOT NULL DEFAULT 1 CHECK (active IN (0, 1)),
    FOREIGN KEY (channel, issuer, tenant, subject) REFERENCES workspace_identities(channel, issuer, tenant, subject),
    CHECK ((channel = 'mcp_user') = (grant_id IS NOT NULL)),
    CHECK ((channel IN ('mcp_user', 'mcp_service')) = (client_id IS NOT NULL)),
    CHECK (channel <> 'dingtalk')
);

CREATE TABLE workspace_dingtalk_bridges (
    token_sha256 TEXT PRIMARY KEY,
    app_id TEXT NOT NULL,
    corp_id TEXT NOT NULL,
    expires_at INTEGER NOT NULL,
    active INTEGER NOT NULL DEFAULT 1 CHECK (active IN (0, 1))
);
CREATE TABLE workspace_dingtalk_conversations (
    app_id TEXT NOT NULL,
    corp_id TEXT NOT NULL,
    conversation_id TEXT NOT NULL,
    workspace_id TEXT NOT NULL REFERENCES workspaces(id),
    project_id TEXT,
    active INTEGER NOT NULL DEFAULT 1 CHECK (active IN (0, 1)),
    PRIMARY KEY (app_id, corp_id, conversation_id),
    FOREIGN KEY (workspace_id, project_id) REFERENCES workspace_projects(workspace_id, id)
);

CREATE TABLE workspace_action_rules (
    workspace_id TEXT NOT NULL REFERENCES workspaces(id),
    action TEXT NOT NULL,
    version INTEGER NOT NULL DEFAULT 1,
    mode TEXT NOT NULL CHECK (mode IN ('denied', 'confirmation_required')),
    PRIMARY KEY (workspace_id, action)
);
CREATE TABLE workspace_action_confirmations (
    id INTEGER PRIMARY KEY,
    grant_id TEXT NOT NULL REFERENCES workspace_mcp_grants(id),
    grant_version INTEGER NOT NULL,
    token_sha256 TEXT NOT NULL REFERENCES workspace_access_tokens(token_sha256),
    request_key TEXT NOT NULL,
    workspace_id TEXT NOT NULL REFERENCES workspaces(id),
    task_id INTEGER NOT NULL REFERENCES tasks(id),
    scope_version INTEGER NOT NULL,
    business_version INTEGER NOT NULL,
    action TEXT NOT NULL,
    rule_version INTEGER NOT NULL,
    input_sha256 TEXT NOT NULL,
    expires_at INTEGER NOT NULL,
    status TEXT NOT NULL DEFAULT 'pending' CHECK (status IN ('pending', 'confirmed', 'invalidated')),
    confirmed_by TEXT REFERENCES workspace_principals(id),
    confirmed_at INTEGER,
    UNIQUE (grant_id, request_key)
);

CREATE TABLE workspace_authorization_audit (
    id INTEGER PRIMARY KEY,
    at INTEGER NOT NULL,
    principal_id TEXT REFERENCES workspace_principals(id),
    channel TEXT NOT NULL,
    client_id TEXT,
    grant_id TEXT,
    grant_version INTEGER,
    workspace_id TEXT,
    project_id TEXT,
    object_kind TEXT NOT NULL,
    object_id TEXT NOT NULL,
    object_version INTEGER,
    action TEXT NOT NULL,
    outcome TEXT NOT NULL CHECK (outcome IN ('allowed', 'denied')),
    reason TEXT NOT NULL
);
