CREATE TABLE project_iteration_links (
    id INTEGER PRIMARY KEY,
    workspace_id TEXT NOT NULL,
    project_id TEXT NOT NULL,
    source_instance TEXT NOT NULL,
    source_tenant TEXT NOT NULL,
    external_project_id TEXT NOT NULL,
    external_iteration_id TEXT NOT NULL,
    link_kind TEXT NOT NULL CHECK (link_kind IN ('schedule', 'delivery')),
    actor_id TEXT NOT NULL,
    reason TEXT NOT NULL,
    linked_at INTEGER NOT NULL,
    FOREIGN KEY (workspace_id, project_id) REFERENCES workspace_projects(workspace_id, id),
    UNIQUE (workspace_id, project_id, source_instance, source_tenant, external_project_id, external_iteration_id, link_kind)
);

CREATE UNIQUE INDEX one_delivery_per_external_iteration
    ON project_iteration_links (workspace_id, source_instance, source_tenant, external_project_id, external_iteration_id)
    WHERE link_kind = 'delivery';

CREATE TABLE workspace_project_reports (
    workspace_id TEXT NOT NULL,
    project_id TEXT NOT NULL,
    version INTEGER NOT NULL CHECK (version > 0),
    target_build TEXT NOT NULL,
    actor_id TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    PRIMARY KEY (workspace_id, project_id, version),
    FOREIGN KEY (workspace_id, project_id) REFERENCES workspace_projects(workspace_id, id)
);

CREATE TABLE workspace_report_references (
    id INTEGER PRIMARY KEY,
    workspace_id TEXT NOT NULL,
    project_id TEXT NOT NULL,
    report_version INTEGER NOT NULL,
    source_task_id INTEGER NOT NULL REFERENCES tasks(id),
    source_review_id INTEGER REFERENCES report_snapshots(review_id),
    source_group_report_id INTEGER REFERENCES demand_delivery_decisions(id),
    source_workspace_id TEXT NOT NULL,
    source_project_id TEXT,
    source_scope_version INTEGER NOT NULL,
    snapshot_digest TEXT NOT NULL,
    source_build TEXT,
    purpose TEXT NOT NULL CHECK (purpose IN ('prior_verification', 'related_evidence')),
    actor_id TEXT NOT NULL,
    referenced_at INTEGER NOT NULL,
    FOREIGN KEY (workspace_id, project_id, report_version)
        REFERENCES workspace_project_reports(workspace_id, project_id, version),
    FOREIGN KEY (source_workspace_id, source_project_id)
        REFERENCES workspace_projects(workspace_id, id),
    CHECK ((source_review_id IS NULL) <> (source_group_report_id IS NULL)),
    UNIQUE (workspace_id, project_id, report_version, source_review_id, purpose),
    UNIQUE (workspace_id, project_id, report_version, source_group_report_id, purpose)
);

CREATE TABLE workspace_asset_publications (
    id INTEGER PRIMARY KEY,
    revision_id INTEGER NOT NULL REFERENCES asset_catalog_revisions(id),
    workspace_id TEXT NOT NULL REFERENCES workspaces(id),
    owner_project_id TEXT NOT NULL,
    target_project_id TEXT,
    target_build TEXT,
    visible_until INTEGER,
    approval_reference TEXT NOT NULL,
    actor_id TEXT NOT NULL,
    published_at INTEGER NOT NULL,
    FOREIGN KEY (workspace_id, owner_project_id) REFERENCES workspace_projects(workspace_id, id),
    FOREIGN KEY (workspace_id, target_project_id) REFERENCES workspace_projects(workspace_id, id),
    CHECK ((target_build IS NULL) = (visible_until IS NULL)),
    CHECK (target_build IS NULL OR target_project_id IS NOT NULL)
);
CREATE UNIQUE INDEX one_workspace_asset_publication
    ON workspace_asset_publications (workspace_id, revision_id, COALESCE(target_project_id, ''), COALESCE(target_build, ''));

CREATE TABLE workspace_asset_adoptions (
    publication_id INTEGER NOT NULL REFERENCES workspace_asset_publications(id),
    task_id INTEGER NOT NULL REFERENCES tasks(id),
    task_scope_version INTEGER NOT NULL,
    approval_reference TEXT NOT NULL,
    actor_id TEXT NOT NULL,
    adopted_at INTEGER NOT NULL,
    PRIMARY KEY (publication_id, task_id, task_scope_version)
);

CREATE TABLE workspace_asset_withdrawal_audit (
    revision_id INTEGER PRIMARY KEY REFERENCES asset_catalog_revisions(id),
    workspace_id TEXT NOT NULL,
    owner_project_id TEXT NOT NULL,
    actor_id TEXT NOT NULL,
    FOREIGN KEY (workspace_id, owner_project_id) REFERENCES workspace_projects(workspace_id, id)
);
