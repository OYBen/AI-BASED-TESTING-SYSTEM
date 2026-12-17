CREATE TABLE project_execution_node_settings (
    workspace_id TEXT NOT NULL,
    project_id TEXT NOT NULL,
    version INTEGER NOT NULL CHECK(version>0),
    PRIMARY KEY(workspace_id,project_id),
    FOREIGN KEY(workspace_id,project_id) REFERENCES workspace_projects(workspace_id,id)
);
CREATE TABLE project_execution_node_members (
    workspace_id TEXT NOT NULL,
    project_id TEXT NOT NULL,
    node_id TEXT NOT NULL REFERENCES execution_nodes(id),
    is_default INTEGER NOT NULL CHECK(is_default IN (0,1)),
    PRIMARY KEY(workspace_id,project_id,node_id),
    FOREIGN KEY(workspace_id,project_id) REFERENCES project_execution_node_settings(workspace_id,project_id)
);
CREATE UNIQUE INDEX project_execution_node_one_default
    ON project_execution_node_members(workspace_id,project_id) WHERE is_default=1;
CREATE TABLE project_execution_node_polls (
    node_id TEXT PRIMARY KEY REFERENCES execution_nodes(id),
    binding_digest TEXT NOT NULL,
    seen_at INTEGER NOT NULL,
    defect INTEGER NOT NULL,
    seal INTEGER NOT NULL,
    impact INTEGER NOT NULL
);
CREATE TABLE project_execution_node_attempts (
    attempt_id INTEGER PRIMARY KEY REFERENCES attempts(id),
    config_version INTEGER NOT NULL,
    reason TEXT NOT NULL
);
CREATE TABLE master_case_planning_basis (
    work_id INTEGER PRIMARY KEY REFERENCES master_planning_work(id),
    case_id INTEGER NOT NULL UNIQUE REFERENCES master_cases(id),
    case_version INTEGER NOT NULL,
    material_version INTEGER NOT NULL,
    basis_digest TEXT NOT NULL
);
ALTER TABLE execution_nodes ADD COLUMN planner_manifest INTEGER NOT NULL DEFAULT 0;
CREATE TABLE master_case_planning_admissions (
    work_id INTEGER NOT NULL,
    generation INTEGER NOT NULL,
    inspector_digest TEXT NOT NULL REFERENCES execution_node_credentials(token_sha256),
    admitted_at INTEGER NOT NULL,
    PRIMARY KEY(work_id,generation),
    FOREIGN KEY(work_id,generation) REFERENCES master_planning_leases(work_id,generation)
);
