CREATE TABLE workspace_role_authority (
    singleton INTEGER PRIMARY KEY CHECK(singleton=1),
    mode TEXT NOT NULL CHECK(mode IN ('shadow','roles')),
    cutover_at INTEGER
);
INSERT INTO workspace_role_authority VALUES (1,'shadow',NULL);

CREATE TABLE workspace_action_catalog (
    action TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    object_kind TEXT NOT NULL,
    platform INTEGER NOT NULL DEFAULT 0 CHECK(platform IN (0,1)),
    workspace INTEGER NOT NULL DEFAULT 0 CHECK(workspace IN (0,1)),
    project INTEGER NOT NULL DEFAULT 0 CHECK(project IN (0,1)),
    inherited INTEGER NOT NULL DEFAULT 0 CHECK(inherited IN (0,1)),
    delegable INTEGER NOT NULL DEFAULT 0 CHECK(delegable IN (0,1))
);
INSERT INTO workspace_action_catalog VALUES
    ('platform.access.manage','管理访问','platform',1,0,0,0,0),
    ('platform.catalog.read','查看平台目录','platform',1,0,0,0,0),
    ('operations.read','查看运行监督','scope',1,1,1,0,0),
    ('integration.read','查看接入交互','scope',1,1,1,0,0),
    ('workspace.manage','管理工作空间','workspace',0,1,0,0,0),
    ('workspace.read','查看工作空间概况','workspace',0,1,0,0,0),
    ('project.manage','管理项目','project',0,0,1,0,0),
    ('project.read','查看项目概况','project',0,1,1,1,0),
    ('role.assign','分配角色','scope',0,1,1,0,0),
    ('role.edit','维护角色','scope',0,1,1,0,0),
    ('members.read','查看项目成员','project',0,0,1,0,0),
    ('membership.read','查看成员关系','scope',0,1,1,0,0),
    ('task.list','查询任务列表','scope',0,1,1,0,1),
    ('task.read','查看任务','task',0,1,1,1,1),
    ('task.create','受理任务','scope',0,1,1,0,1),
    ('task.clarify','补充任务材料','task',0,1,1,0,1),
    ('task.release','放行任务','task',0,1,1,0,0),
    ('task.evidence.read','读取原始证据','task',0,1,1,0,1),
    ('task.review.create','发起审核','task',0,1,1,0,0),
    ('task.review.decide','作出审核决定','task',0,1,1,0,0),
    ('task.review.decide.confirm','确认审核操作申请','task',0,1,1,0,0),
    ('task.accept','作出最终验收','task',0,1,1,0,0),
    ('task.accept.confirm','确认验收操作申请','task',0,1,1,0,0),
    ('task.control','运行接管与交还','task',0,1,1,0,0),
    ('task.control.confirm','确认接管操作申请','task',0,1,1,0,0),
    ('task.transfer_in','接收任务转入','project',0,0,1,0,0),
    ('task.transfer_out','允许任务转出','task',0,1,1,0,0),
    ('delivery.retry','补发交付','task',0,1,1,0,0),
    ('report_snapshot.read','读取报告快照','task',0,1,1,0,0),
    ('report_snapshot.share','共享报告快照','task',0,1,1,0,0),
    ('report.read','查看项目报告','project',0,0,1,0,0),
    ('report.write','管理项目报告','project',0,0,1,0,0),
    ('iteration_link.read','查看迭代引用','project',0,0,1,0,0),
    ('iteration_link.write','维护迭代引用','project',0,0,1,0,0),
    ('target_rule.preview','预览目标规则','task',0,1,1,0,0),
    ('target_rule.adopt','采用目标规则','task',0,1,1,0,0),
    ('asset.catalog.read','查看资产目录','project',0,0,1,0,0),
    ('asset.catalog.select','选用资产版本','project',0,0,1,0,0),
    ('asset.catalog.verify','校验资产目录','project',0,0,1,0,0),
    ('asset_version.publish','发布资产版本','project',0,0,1,0,0),
    ('asset_version.withdraw','撤回资产版本','project',0,0,1,0,0),
    ('asset_publication.publish_workspace','向空间发布资产','workspace',0,1,0,0,0),
    ('asset_publication.read','查看资产发布','asset_publication',0,1,1,0,0),
    ('asset_publication.receive','接收资产发布','workspace',0,1,0,0,0);

CREATE TABLE workspace_roles (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    workspace_id TEXT REFERENCES workspaces(id),
    project_id TEXT,
    kind TEXT NOT NULL CHECK(kind IN ('builtin','custom','transition')),
    version INTEGER NOT NULL DEFAULT 1,
    archived_at INTEGER,
    CHECK(project_id IS NULL OR workspace_id IS NOT NULL),
    FOREIGN KEY(workspace_id,project_id) REFERENCES workspace_projects(workspace_id,id)
);
CREATE UNIQUE INDEX workspace_role_custom_name ON workspace_roles
    (coalesce(workspace_id,''),coalesce(project_id,''),name) WHERE kind='custom' AND archived_at IS NULL;

CREATE TABLE workspace_role_actions (
    role_id TEXT NOT NULL REFERENCES workspace_roles(id),
    action TEXT NOT NULL,
    object_kind TEXT NOT NULL,
    object_id TEXT NOT NULL,
    PRIMARY KEY(role_id,action,object_kind,object_id)
);

CREATE TABLE workspace_role_assignments (
    id INTEGER PRIMARY KEY,
    role_id TEXT NOT NULL REFERENCES workspace_roles(id),
    principal_id TEXT NOT NULL REFERENCES workspace_principals(id),
    includes_projects INTEGER NOT NULL DEFAULT 0 CHECK(includes_projects IN (0,1)),
    assigned_by TEXT,
    assigned_at INTEGER NOT NULL,
    expires_at INTEGER,
    revoked_at INTEGER,
    version INTEGER NOT NULL DEFAULT 1,
    legacy_permission_id INTEGER UNIQUE REFERENCES workspace_permissions(id)
);
CREATE UNIQUE INDEX workspace_role_assignment_active ON workspace_role_assignments(principal_id,role_id)
    WHERE revoked_at IS NULL;
CREATE INDEX workspace_role_assignment_principal ON workspace_role_assignments(principal_id,revoked_at);

CREATE TABLE workspace_role_history (
    id INTEGER PRIMARY KEY,
    principal_id TEXT NOT NULL,
    at INTEGER NOT NULL,
    event TEXT NOT NULL,
    subject TEXT NOT NULL,
    reason TEXT NOT NULL,
    previous TEXT NOT NULL,
    current TEXT NOT NULL
);

INSERT INTO workspace_roles (id,name,description,kind) VALUES
    ('builtin:platform-admin','平台管理员','管理平台身份和访问', 'builtin'),
    ('builtin:platform-catalog','历史超管目录观察','已明确的跨空间只读范围', 'builtin'),
    ('builtin:operations-reader','平台运行监督观察','读取获准的运行记录', 'builtin'),
    ('builtin:integration-reader','平台接入交互观察','读取获准的接入记录', 'builtin');
INSERT INTO workspace_role_actions VALUES
    ('builtin:platform-admin','platform.access.manage','platform','*'),
    ('builtin:platform-catalog','platform.catalog.read','platform','*'),
    ('builtin:platform-catalog','operations.read','platform','*'),
    ('builtin:platform-catalog','integration.read','platform','*'),
    ('builtin:operations-reader','operations.read','platform','*'),
    ('builtin:integration-reader','integration.read','platform','*');

CREATE TRIGGER workspace_direct_grant_insert_fence BEFORE INSERT ON workspace_permissions
WHEN (SELECT mode FROM workspace_role_authority WHERE singleton=1)='roles'
BEGIN SELECT RAISE(ABORT,'direct permission writes are disabled'); END;
CREATE TRIGGER workspace_direct_grant_update_fence BEFORE UPDATE ON workspace_permissions
WHEN (SELECT mode FROM workspace_role_authority WHERE singleton=1)='roles'
BEGIN SELECT RAISE(ABORT,'direct permission writes are disabled'); END;
CREATE TRIGGER workspace_direct_grant_delete_fence BEFORE DELETE ON workspace_permissions
WHEN (SELECT mode FROM workspace_role_authority WHERE singleton=1)='roles'
BEGIN SELECT RAISE(ABORT,'direct permission writes are disabled'); END;
CREATE TRIGGER workspace_platform_direct_grant_insert_fence BEFORE INSERT ON workbench_platform_view_grants
WHEN (SELECT mode FROM workspace_role_authority WHERE singleton=1)='roles'
BEGIN SELECT RAISE(ABORT,'platform direct permission writes are disabled'); END;
CREATE TRIGGER workspace_platform_direct_grant_update_fence BEFORE UPDATE ON workbench_platform_view_grants
WHEN (SELECT mode FROM workspace_role_authority WHERE singleton=1)='roles'
BEGIN SELECT RAISE(ABORT,'platform direct permission writes are disabled'); END;
CREATE TRIGGER workspace_platform_direct_grant_delete_fence BEFORE DELETE ON workbench_platform_view_grants
WHEN (SELECT mode FROM workspace_role_authority WHERE singleton=1)='roles'
BEGIN SELECT RAISE(ABORT,'platform direct permission writes are disabled'); END;
