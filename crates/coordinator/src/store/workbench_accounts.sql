CREATE TABLE workbench_accounts (
    username TEXT PRIMARY KEY NOT NULL,
    principal_id TEXT NOT NULL UNIQUE REFERENCES workspace_principals(id),
    display_name TEXT NOT NULL,
    administrator INTEGER NOT NULL DEFAULT 0 CHECK(administrator IN (0,1)),
    active INTEGER NOT NULL DEFAULT 1 CHECK(active IN (0,1)),
    password_salt BLOB,
    password_hash BLOB,
    password_rounds INTEGER,
    invitation_sha256 TEXT UNIQUE,
    invitation_expires_at INTEGER,
    created_at INTEGER NOT NULL,
    CHECK((password_salt IS NULL)=(password_hash IS NULL)),
    CHECK((password_hash IS NULL)=(password_rounds IS NULL)),
    CHECK((invitation_sha256 IS NULL)=(invitation_expires_at IS NULL))
);

CREATE TABLE workbench_sessions (
    secret_sha256 TEXT PRIMARY KEY NOT NULL,
    username TEXT NOT NULL REFERENCES workbench_accounts(username),
    issued_at INTEGER NOT NULL,
    idle_until INTEGER NOT NULL,
    expires_at INTEGER NOT NULL
);
CREATE INDEX workbench_sessions_account ON workbench_sessions(username);
CREATE INDEX workbench_sessions_expiry ON workbench_sessions(expires_at);

CREATE TABLE workbench_login_throttle (
    bucket TEXT PRIMARY KEY NOT NULL,
    hits INTEGER NOT NULL,
    until INTEGER NOT NULL
);

CREATE TABLE workbench_account_events (
    id INTEGER PRIMARY KEY,
    actor_id TEXT NOT NULL,
    username TEXT NOT NULL,
    action TEXT NOT NULL,
    at INTEGER NOT NULL
);
