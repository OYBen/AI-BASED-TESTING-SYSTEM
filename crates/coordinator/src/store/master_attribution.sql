CREATE TABLE master_attribution_sources (
    workspace_id TEXT NOT NULL REFERENCES workspaces,
    source_instance TEXT NOT NULL,
    external_project TEXT NOT NULL,
    iteration TEXT NOT NULL,
    source_version INTEGER NOT NULL,
    stories TEXT NOT NULL,
    PRIMARY KEY(workspace_id,source_instance,external_project,iteration)
);
CREATE TABLE master_project_attributions (
    workspace_id TEXT NOT NULL,
    source_instance TEXT NOT NULL,
    external_project TEXT NOT NULL,
    iteration TEXT NOT NULL,
    project_id TEXT NOT NULL,
    actor_id TEXT NOT NULL,
    linked_at INTEGER NOT NULL,
    PRIMARY KEY(workspace_id,source_instance,external_project,iteration),
    FOREIGN KEY(workspace_id,project_id) REFERENCES workspace_projects(workspace_id,id)
);
CREATE TABLE master_attribution_versions (
    intake_key TEXT NOT NULL,
    ordinal INTEGER NOT NULL,
    version INTEGER NOT NULL,
    proposal TEXT NOT NULL,
    digest TEXT NOT NULL,
    expires_at INTEGER NOT NULL,
    proposed_by TEXT NOT NULL,
    proposed_at INTEGER NOT NULL,
    confirmed_by TEXT,
    confirmed_message TEXT,
    confirmed_at INTEGER,
    PRIMARY KEY(intake_key,ordinal,version),
    UNIQUE(intake_key,ordinal,confirmed_message),
    FOREIGN KEY(intake_key,ordinal) REFERENCES master_items(intake_key,ordinal)
);
CREATE TABLE master_attribution_tasks (
    intake_key TEXT NOT NULL,
    ordinal INTEGER NOT NULL,
    task_id INTEGER NOT NULL UNIQUE REFERENCES tasks,
    version INTEGER NOT NULL,
    scope_version INTEGER NOT NULL,
    project_snapshot TEXT NOT NULL,
    PRIMARY KEY(intake_key,ordinal),
    FOREIGN KEY(intake_key,ordinal,version) REFERENCES master_attribution_versions
);
CREATE TABLE master_planning_work (
    id INTEGER PRIMARY KEY,
    intake_key TEXT NOT NULL,
    ordinal INTEGER NOT NULL,
    attribution_version INTEGER NOT NULL,
    task_id INTEGER NOT NULL REFERENCES tasks,
    scope_version INTEGER NOT NULL,
    manifest TEXT NOT NULL,
    digest TEXT NOT NULL,
    created_by TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    state TEXT NOT NULL CHECK(state IN ('ready','superseded')),
    UNIQUE(intake_key,ordinal,attribution_version),
    FOREIGN KEY(intake_key,ordinal,attribution_version) REFERENCES master_attribution_versions
);
CREATE UNIQUE INDEX master_one_ready_planning_work ON master_planning_work(task_id) WHERE state='ready';
CREATE TABLE master_attribution_writes (
    intake_key TEXT NOT NULL,
    ordinal INTEGER NOT NULL,
    action_key TEXT NOT NULL,
    fingerprint TEXT NOT NULL,
    actor TEXT NOT NULL,
    receipt TEXT NOT NULL,
    PRIMARY KEY(intake_key,ordinal,action_key),
    FOREIGN KEY(intake_key,ordinal) REFERENCES master_items(intake_key,ordinal)
);
