CREATE TABLE knowledge_sources (
    id INTEGER PRIMARY KEY,
    workspace_id TEXT NOT NULL REFERENCES workspaces(id),
    project_id TEXT,
    name TEXT NOT NULL,
    description TEXT NOT NULL,
    address TEXT NOT NULL,
    category TEXT NOT NULL CHECK(category IN ('basis','skill','asset','knowledge','environment')),
    usage TEXT NOT NULL CHECK(usage IN ('input','output','both')),
    source_type TEXT NOT NULL CHECK(source_type IN ('reference','git')),
    git_ref TEXT,
    source_version TEXT,
    index_revision INTEGER NOT NULL DEFAULT 1 CHECK(index_revision>0),
    active INTEGER NOT NULL DEFAULT 1 CHECK(active IN (0,1)),
    updated_at INTEGER NOT NULL,
    FOREIGN KEY(workspace_id,project_id) REFERENCES workspace_projects(workspace_id,id),
    CHECK ((source_type='git')=(git_ref IS NOT NULL))
);
CREATE UNIQUE INDEX knowledge_source_location
    ON knowledge_sources(workspace_id,coalesce(project_id,''),source_type,address);
CREATE INDEX knowledge_source_listing ON knowledge_sources(workspace_id,project_id,active,id);
CREATE TABLE knowledge_inheritance (
    workspace_id TEXT NOT NULL,
    project_id TEXT NOT NULL,
    enabled INTEGER NOT NULL CHECK(enabled IN (0,1)),
    index_revision INTEGER NOT NULL CHECK(index_revision>0),
    PRIMARY KEY(workspace_id,project_id),
    FOREIGN KEY(workspace_id,project_id) REFERENCES workspace_projects(workspace_id,id)
);
CREATE TABLE knowledge_exclusions (
    workspace_id TEXT NOT NULL,
    project_id TEXT NOT NULL,
    source_id INTEGER NOT NULL REFERENCES knowledge_sources(id),
    PRIMARY KEY(workspace_id,project_id,source_id),
    FOREIGN KEY(workspace_id,project_id) REFERENCES knowledge_inheritance(workspace_id,project_id)
);
CREATE TABLE knowledge_index_audit (
    id INTEGER PRIMARY KEY,
    workspace_id TEXT NOT NULL REFERENCES workspaces(id),
    project_id TEXT,
    source_id INTEGER REFERENCES knowledge_sources(id),
    action TEXT NOT NULL,
    revision INTEGER NOT NULL,
    actor_id TEXT NOT NULL,
    at INTEGER NOT NULL,
    previous TEXT,
    current TEXT
);
CREATE TABLE knowledge_runner_sync (
    runner_id TEXT NOT NULL,
    event_id TEXT NOT NULL,
    source_id INTEGER NOT NULL REFERENCES knowledge_sources(id),
    workspace_id TEXT NOT NULL,
    project_id TEXT,
    generation TEXT NOT NULL,
    commit_id TEXT NOT NULL,
    active_commit TEXT,
    status TEXT NOT NULL CHECK(status IN ('active','failed')),
    error_code TEXT,
    recorded_at INTEGER NOT NULL,
    payload TEXT NOT NULL,
    PRIMARY KEY(runner_id,event_id)
);
CREATE INDEX knowledge_runner_sync_scope ON knowledge_runner_sync(runner_id,workspace_id,project_id,source_id,recorded_at);
CREATE TABLE knowledge_runner_receipts (
    id INTEGER PRIMARY KEY,
    runner_id TEXT NOT NULL,
    event_id TEXT NOT NULL,
    source_id INTEGER NOT NULL REFERENCES knowledge_sources(id),
    workspace_id TEXT NOT NULL,
    project_id TEXT,
    commit_id TEXT NOT NULL,
    relative_path TEXT NOT NULL,
    digest TEXT NOT NULL,
    state TEXT NOT NULL CHECK(state IN ('discovered','loaded','used')),
    attempt_id INTEGER REFERENCES attempts(id),
    at INTEGER NOT NULL,
    payload TEXT NOT NULL,
    UNIQUE(runner_id,event_id)
);
CREATE INDEX knowledge_runner_receipt_scope ON knowledge_runner_receipts(runner_id,workspace_id,project_id,id);
