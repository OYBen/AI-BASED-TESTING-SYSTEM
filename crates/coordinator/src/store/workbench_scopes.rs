#[path = "operations_detail.rs"]
mod operations_detail;

use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{
    Store, valid_text, valid_workspace_id,
    workbench_accounts::{AccountIdentity, session_secret},
    workspace_auth::{change_permission, require_workspace_permission},
};
use crate::model::Error;

#[derive(Deserialize, Serialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum ScopeChange {
    Workspace {
        id: String,
        organization_id: String,
        name: String,
        owner_id: Option<String>,
        first_admin_id: Option<String>,
        first_admin_reason: Option<String>,
        active: bool,
        create: bool,
    },
    Project {
        workspace_id: String,
        id: String,
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
        owner_id: Option<String>,
        kind: String,
        active: bool,
        create: bool,
    },
    ProjectProfile {
        workspace_id: String,
        id: String,
        expected_name: String,
        expected_description: String,
        name: String,
        description: String,
    },
    Grant {
        workspace_id: Option<String>,
        project_id: Option<String>,
        principal_id: String,
        action: String,
        active: bool,
        reason: String,
    },
}

const MANAGE_WORKSPACE: &str = "workspace.manage";
const MANAGE_PROJECT: &str = "project.manage";

pub(super) fn can_manage_project_scope(
    db: &Connection,
    actor: &AccountIdentity,
    workspace: &str,
    project: Option<&str>,
) -> bool {
    (actor.superadministrator && !super::workspace_memberships::is_authoritative(db).unwrap_or(true))
        || require_workspace_permission(
            db,
            &actor.principal_id,
            MANAGE_WORKSPACE,
            workspace,
            None,
            "workspace",
            workspace,
        )
        .is_ok()
        || project.is_some_and(|id| {
            require_workspace_permission(
                db,
                &actor.principal_id,
                MANAGE_PROJECT,
                workspace,
                Some(id),
                "project",
                id,
            )
            .is_ok()
        })
}

fn validate_owner(db: &Connection, owner: Option<&str>) -> Result<(), Error> {
    if let Some(owner)=owner
        && !db.query_row("SELECT EXISTS(SELECT 1 FROM workspace_principals WHERE id=?1 AND kind='person' AND active=1)",
            [owner],|r|r.get::<_,bool>(0))? {
        return Err(Error::BadRequest("owner must be an active person"));
    }
    Ok(())
}

fn verify_label(id: &str, name: &str) -> Result<(), Error> {
    if !valid_workspace_id(id) || !valid_text(name, 128) || name.chars().any(char::is_control) {
        return Err(Error::BadRequest("invalid scope ID or name"));
    }
    Ok(())
}

fn verify_project_label(id: &str, name: &str) -> Result<(), Error> {
    if !valid_workspace_id(id) || name.trim().is_empty() || name.chars().count() > 128
        || name.chars().any(char::is_control)
    {
        return Err(Error::BadRequest("invalid scope ID or name"));
    }
    Ok(())
}

fn verify_project_details(id: &str, name: &str, kind: &str) -> Result<(), Error> {
    verify_project_label(id, name)?;
    if !matches!(kind, "iteration" | "maintenance" | "release" | "other") {
        return Err(Error::BadRequest("invalid project type"));
    }
    Ok(())
}

fn normalize_project_description(value: &str) -> Result<Option<String>, Error> {
    let normalized = value.replace("\r\n", "\n");
    let trimmed = normalized.trim();
    if normalized.chars().any(|ch| ch.is_control() && ch != '\n')
        || trimmed.chars().count() > 2000
    {
        return Err(Error::BadRequest("invalid project description"));
    }
    Ok((!trimmed.is_empty()).then(|| trimmed.to_owned()))
}

fn require_project_management(
    db: &Connection,
    actor: &AccountIdentity,
    workspace_id: &str,
    project_id: Option<&str>,
    owner_id: Option<&str>,
) -> Result<(), Error> {
    if !can_manage_project_scope(db, actor, workspace_id, project_id) {
        return Err(Error::Forbidden("project management permission required"));
    }
    if !super::workspace_auth::scope_exists(db, workspace_id, None)? {
        return Err(Error::NotFound);
    }
    validate_owner(db, owner_id)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn create_project_in_transaction(
    tx: &Transaction<'_>,
    actor: &AccountIdentity,
    workspace_id: &str,
    id: &str,
    name: &str,
    owner_id: Option<&str>,
    kind: &str,
    active: bool,
    now: i64,
) -> Result<(), Error> {
    verify_project_details(id, name, kind)?;
    require_project_management(tx, actor, workspace_id, None, owner_id)?;
    let status = if active { "active" } else { "inactive" };
    let changed = tx.execute(
        "INSERT INTO workspace_projects(workspace_id,id,display_name,owner_id,delivery_type,status)
         VALUES(?1,?2,?3,?4,?5,?6) ON CONFLICT(workspace_id,id) DO NOTHING",
        params![workspace_id, id, name, owner_id, kind, status],
    )?;
    if changed != 1 {
        return Err(Error::Conflict("project already exists or is unavailable"));
    }
    let internal = format!("managed-{}", &session_secret()?[..32]);
    tx.execute(
        "INSERT INTO workspace_legacy_projects (legacy_project_id,workspace_id,delivery_project_id,confirmed_at)
         VALUES(?1,?2,?3,?4)",
        params![internal, workspace_id, id, now],
    )?;
    Ok(())
}

impl Store {
    pub(crate) fn browse_scope_admin(&self, actor: &AccountIdentity, selected: Option<&str>) -> Result<Value, Error> {
        let member_authority=super::workspace_memberships::is_authoritative(&self.db)?;
        let mut rows=self.db.prepare("SELECT id,organization_id,COALESCE(display_name,id),owner_id,status FROM workspaces WHERE (?1 IS NULL OR id=?1) ORDER BY id")?;
        let entries = rows.query_map([selected], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Option<String>>(3)?,
                r.get::<_, String>(4)?,
            ))
        })?;
        let mut workspaces = Vec::new();
        for row in entries {
            let (id, org, name, owner, status) = row?;
            let can_manage_workspace=can_manage_project_scope(&self.db, actor, &id, None);
            if (selected.is_none() && actor.administrator) || can_manage_workspace {
                let first=member_authority && actor.administrator && !cfg!(feature = "access-recovery")
                    && super::workspace_memberships::first_admin_available(&self.db,&id)?;
                workspaces.push(json!({"id":id,"organization_id":org,"name":name,"owner_id":owner,"status":status,
                    "can_manage_members":super::workspace_memberships::can_manage_members(&self.db,actor,&id),
                    "can_appoint_first":first,"can_create_project":can_manage_workspace && status=="active"}));
            }
        }
        let mut rows=self.db.prepare("SELECT workspace_id,id,COALESCE(display_name,id),owner_id,status,delivery_type,description FROM workspace_projects WHERE (?1 IS NULL OR workspace_id=?1) ORDER BY workspace_id,id")?;
        let entries = rows.query_map([selected], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Option<String>>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, Option<String>>(6)?,
            ))
        })?;
        let mut projects = Vec::new();
        for row in entries {
            let (workspace, id, name, owner, status, kind, description) = row?;
            if can_manage_project_scope(&self.db, actor, &workspace, Some(&id)) {
                projects.push(json!({"workspace_id":workspace,"id":id,"name":name,"owner_id":owner,"status":status,
                    "kind":kind,"description":description}));
            }
        }
        if (!actor.superadministrator || selected.is_some()) && workspaces.is_empty() && projects.is_empty() {
            return Err(Error::Forbidden("scope management permission required"));
        }
        if selected.is_some() {
            return Ok(json!({"workspaces":workspaces,"projects":projects,"members":[],"platform":false}));
        }
        let mut members = Vec::new();
        let mut grants=self.db.prepare("SELECT workspace_id,project_id,principal_id,action,object_kind,object_id
            FROM effective_workspace_permissions WHERE active=1 AND (object_kind IN ('workspace','project') OR object_id='*') ORDER BY workspace_id,project_id,principal_id,action")?;
        let entries = grants.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, Option<String>>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
            ))
        })?;
        for row in entries {
            let (workspace, project, principal, action, kind, id) = row?;
            if can_manage_project_scope(&self.db, actor, &workspace, project.as_deref()) {
                members.push(json!({"workspace_id":workspace,"project_id":project,"principal_id":principal,"action":action,
                    "object_kind":kind,"object_id":id}));
            }
        }
        if actor.superadministrator {
            let mut q=self.db.prepare("SELECT principal_id,action FROM effective_platform_view_grants ORDER BY principal_id,action")?;
            for row in q.query_map([], |r| {
                Ok(json!({"principal_id":r.get::<_,String>(0)?,"action":r.get::<_,String>(1)?}))
            })? {
                members.push(row?);
            }
        }
        Ok(
            json!({"workspaces":workspaces,"projects":projects,"members":members,"platform":actor.superadministrator,
                "can_create_workspace":if member_authority {actor.administrator} else {actor.superadministrator},
                "membership_authority":member_authority}),
        )
    }

    pub(crate) fn change_scope_admin(
        &mut self,
        actor: &AccountIdentity,
        input: ScopeChange,
        now: i64,
    ) -> Result<(), Error> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let serialized = serde_json::to_string(&input)?;
        let (operation, workspace, project) = match input {
            ScopeChange::Workspace {
                id,
                organization_id,
                name,
                owner_id,
                first_admin_id,
                first_admin_reason,
                active,
                create,
            } => {
                verify_label(&id, &name)?;
                if !valid_workspace_id(&organization_id) {
                    return Err(Error::BadRequest("invalid organization ID"));
                }
                let v3=super::workspace_memberships::is_authoritative(&tx)?;
                let allowed=if v3 {
                    if create || !active {actor.administrator}else{actor.administrator||can_manage_project_scope(&tx,actor,&id,None)}
                }else{(!create||actor.superadministrator)&&can_manage_project_scope(&tx,actor,&id,None)};
                if !allowed {
                    return Err(Error::Forbidden("workspace management permission required"));
                }
                if (!v3 || !create) && (first_admin_id.is_some() || first_admin_reason.is_some()) {
                    return Err(Error::BadRequest("first administrator fields apply only to member-authority workspace creation"));
                }
                if v3 && create && !active {
                    return Err(Error::BadRequest("workspace must be active to appoint its first administrator"));
                }
                if first_admin_id.is_some() && !first_admin_reason.as_deref().is_some_and(|value|valid_text(value,500)) {
                    return Err(Error::BadRequest("first administrator requires an approval reason"));
                }
                if first_admin_id.is_none() && first_admin_reason.is_some() {
                    return Err(Error::BadRequest("choose a first workspace administrator"));
                }
                validate_owner(&tx, owner_id.as_deref())?;
                let status = if active { "active" } else { "inactive" };
                let changed = if create {
                    tx.execute("INSERT INTO workspaces(id,organization_id,status,created_at,display_name,owner_id)
                        VALUES(?1,?2,?3,?4,?5,?6) ON CONFLICT(id) DO NOTHING",params![id,organization_id,status,now,name,owner_id])?
                } else {
                    tx.execute("UPDATE workspaces SET status=?2,display_name=?3,owner_id=?4 WHERE id=?1 AND organization_id=?5",
                        params![id,status,name,owner_id,organization_id])?
                };
                if changed != 1 {
                    return Err(Error::Conflict(
                        "workspace already exists or organization does not match",
                    ));
                }
                if v3 && create {
                    // Existing callers used owner_id for both fields at workspace creation.
                    let first=first_admin_id.as_deref().or(owner_id.as_deref())
                        .ok_or(Error::BadRequest("choose an available first workspace administrator"))?;
                    let reason=first_admin_reason.as_deref().unwrap_or("First administrator at workspace creation");
                    super::workspace_memberships::bootstrap_space_admin(&tx,&id,first,&actor.principal_id,reason,now)?;
                }
                (
                    if create {
                        "workspace.create"
                    } else {
                        "workspace.update"
                    },
                    Some(id),
                    None,
                )
            }
            ScopeChange::Project {
                workspace_id,
                id,
                name,
                description,
                owner_id,
                kind,
                active,
                create,
            } => {
                let description = description.as_deref().map(normalize_project_description).transpose()?;
                if create {
                    create_project_in_transaction(
                        &tx,
                        actor,
                        &workspace_id,
                        &id,
                        &name,
                        owner_id.as_deref(),
                        &kind,
                        active,
                        now,
                    )?;
                } else {
                    verify_project_details(&id, &name, &kind)?;
                    require_project_management(
                        &tx,
                        actor,
                        &workspace_id,
                        Some(&id),
                        owner_id.as_deref(),
                    )?;
                    let status = if active { "active" } else { "inactive" };
                    let changed = tx.execute(
                        "UPDATE workspace_projects SET display_name=?3,owner_id=?4,delivery_type=?5,status=?6 WHERE workspace_id=?1 AND id=?2",
                        params![workspace_id, id, name, owner_id, kind, status],
                    )?;
                    if changed != 1 {
                        return Err(Error::Conflict("project already exists or is unavailable"));
                    }
                }
                if let Some(description) = description {
                    tx.execute(
                        "UPDATE workspace_projects SET description=?3 WHERE workspace_id=?1 AND id=?2",
                        params![workspace_id, id, description],
                    )?;
                }
                (
                    if create {
                        "project.create"
                    } else {
                        "project.update"
                    },
                    Some(workspace_id),
                    Some(id),
                )
            }
            ScopeChange::ProjectProfile {
                workspace_id, id, expected_name, expected_description, name, description,
            } => {
                require_project_management(&tx, actor, &workspace_id, Some(&id), None)?;
                let name = name.trim();
                verify_project_label(&id, name)?;
                let description = normalize_project_description(&description)?;
                let current: (String, Option<String>) = tx.query_row(
                    "SELECT COALESCE(display_name,id),description FROM workspace_projects
                     WHERE workspace_id=?1 AND id=?2",
                    params![workspace_id, id], |row| Ok((row.get(0)?, row.get(1)?)),
                ).optional()?.ok_or(Error::Conflict("project unavailable"))?;
                // The immediate transaction serializes comparison and update. A lost
                // response can be retried without creating a duplicate audit entry.
                if current.0 == name && current.1 == description {
                    return Ok(());
                }
                if current.0 != expected_name || current.1.as_deref().unwrap_or("") != expected_description {
                    return Err(Error::Conflict("project profile changed"));
                }
                tx.execute(
                    "UPDATE workspace_projects SET display_name=?3,description=?4
                     WHERE workspace_id=?1 AND id=?2",
                    params![workspace_id, id, name, description],
                )?;
                ("project.update", Some(workspace_id), Some(id))
            }
            ScopeChange::Grant {
                workspace_id,
                project_id,
                principal_id,
                action,
                active,
                reason,
            } => {
                if super::workspace_roles::role_authority(&tx)? {
                    return Err(Error::Conflict("assign a role instead of granting a direct permission"));
                }
                if !valid_text(&reason, 500) || reason.chars().any(char::is_control) {
                    return Err(Error::BadRequest("authorization reason required"));
                }
                if principal_id == actor.principal_id {
                    return Err(Error::Forbidden("cannot authorize yourself"));
                }
                validate_owner(&tx, Some(&principal_id))?;
                if let Some(workspace) = workspace_id.as_deref() {
                    if !can_manage_project_scope(&tx, actor, workspace, project_id.as_deref())
                        || (action == MANAGE_WORKSPACE && !actor.superadministrator)
                        || (action == MANAGE_PROJECT && !can_manage_project_scope(&tx, actor, workspace, None))
                    {
                        return Err(Error::Forbidden("scope management permission required"));
                    }
                    if !matches!(
                        action.as_str(),
                        "membership.read"
                            | "members.read"
                            | "workspace.manage"
                            | "project.manage"
                            | "project.read"
                            | "operations.read"
                            | "integration.read"
                            | "task.create"
                            | "task.read"
                            | "task.release"
                            | "task.evidence.read"
                            | "task.review.create"
                            | "task.review.decide"
                            | "task.accept"
                            | "task.control"
                            | "delivery.retry"
                            | "report_snapshot.read"
                    ) || (action == "project.read" && project_id.is_none())
                        || (action == MANAGE_PROJECT && project_id.is_none())
                        || (action == MANAGE_WORKSPACE && project_id.is_some())
                    {
                        return Err(Error::BadRequest("invalid permission for this scope"));
                    }
                    let (kind, object) = if action.starts_with("task.") && action != "task.create"
                        || matches!(action.as_str(), "delivery.retry" | "report_snapshot.read")
                    {
                        ("task", "*")
                    } else {
                        project_id
                            .as_deref()
                            .map_or(("workspace", workspace), |project| ("project", project))
                    };
                    change_permission(
                        &tx,
                        &principal_id,
                        workspace,
                        project_id.as_deref(),
                        &action,
                        kind,
                        object,
                        active,
                        now,
                    )?;
                } else {
                    if !actor.superadministrator
                        || project_id.is_some()
                        || !matches!(action.as_str(), "operations.read" | "integration.read")
                    {
                        return Err(Error::Forbidden("platform observation permission required"));
                    }
                    if active {
                        tx.execute(
                            "INSERT OR IGNORE INTO workbench_platform_view_grants VALUES(?1,?2)",
                            params![principal_id, action],
                        )?;
                    } else {
                        tx.execute("DELETE FROM workbench_platform_view_grants WHERE principal_id=?1 AND action=?2",params![principal_id,action])?;
                    }
                }
                (
                    if active { "grant" } else { "revoke" },
                    workspace_id,
                    project_id,
                )
            }
        };
        tx.execute("INSERT INTO workbench_scope_changes(actor_id,operation,workspace_id,project_id,details,at) VALUES(?1,?2,?3,?4,?5,?6)",
            params![actor.principal_id,operation,workspace,project,serialized,now])?;
        tx.commit()?;
        Ok(())
    }
}

#[derive(Deserialize, Default)]
pub(crate) struct RecordQuery {
    workspace_id: Option<String>,
    project_id: Option<String>,
    project_workspace: Option<String>,
    status: Option<String>,
    task_id: Option<i64>,
    since: Option<i64>,
    until: Option<i64>,
    offset: Option<i64>,
    record: Option<String>,
    #[serde(skip)]
    summary_exceptions: bool,
}

impl RecordQuery {
    pub(super) fn summary_exceptions(workspace: &str) -> Self {
        Self {
            workspace_id: Some(workspace.to_owned()),
            summary_exceptions: true,
            ..Self::default()
        }
    }
}

impl Store {
    pub(crate) fn workbench_records(
        &self,
        actor: &str,
        platform_superadmin: bool,
        operations: bool,
        query: RecordQuery,
    ) -> Result<Value, Error> {
        let action = if operations {
            "operations.read"
        } else {
            "integration.read"
        };
        let platform = platform_superadmin || self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM effective_platform_view_grants WHERE principal_id=?1 AND action=?2)",
            params![actor, action],
            |row| row.get::<_, bool>(0),
        )?;
        let workspace = query.workspace_id.as_deref();
        if workspace == Some("*") && !platform {
            return Err(Error::Forbidden("platform observation permission required"));
        }
        let workspace = workspace.filter(|value| *value != "*");
        if workspace.is_none() && !platform && query.record.is_none() {
            return Err(Error::Forbidden("select a workspace"));
        }
        let sources = if operations {
            include_str!("operations_records.sql")
        } else {
            "SELECT 'intake:'||t.id AS key,t.id AS task_id,s.origin_workspace_id AS workspace,s.origin_delivery_project_id AS project,
                'intake' AS kind,t.status,t.created_at AS at,COALESCE(i.source_instance,t.source) AS source,
                NULL AS detail,t.external_id AS reference,NULL AS attempt_id,NULL AS generation
                FROM tasks t JOIN task_scopes s ON s.task_id=t.id LEFT JOIN workspace_intake_actors i ON i.task_id=t.id
                WHERE t.source NOT IN ('leader-plan','leader-planning','coordinator-review-workflow')
             UNION ALL SELECT 'delivery:'||d.id,t.id,s.origin_workspace_id,s.origin_delivery_project_id,'delivery',
                d.state,d.updated_at,d.channel,d.detail,d.external_reference,NULL,NULL
                FROM outbox_deliveries d JOIN events e ON e.id=d.event_id JOIN tasks t ON t.id=e.task_id
                JOIN task_scopes s ON s.task_id=t.id"
        };
        let sql=format!("WITH records AS ({sources}) SELECT r.key,r.task_id,r.workspace,r.project,r.kind,r.status,r.at,r.source,r.detail,r.reference,r.attempt_id,r.generation
            FROM records r JOIN workspaces w ON w.id=r.workspace AND w.status='active'
            WHERE (?3 IS NULL OR r.workspace=?3) AND (?4 IS NULL OR r.project=?4)
            AND (?12 IS NULL OR r.workspace=?12)
            AND (?5 IS NULL OR r.status=?5) AND (?6 IS NULL OR r.task_id=?6)
            AND (?7 IS NULL OR r.at>=?7) AND (?8 IS NULL OR r.at<=?8) AND (?9 IS NULL OR r.key=?9)
            AND (NOT ?13 OR r.kind IN ('alert','observation_gap') OR (r.kind='inspector' AND r.status='failure')
              OR (r.kind='attempt' AND r.status IN ('blocked','expired','stop_pending'))
              OR (r.kind='delivery' AND r.status IN ('failed','unknown')))
            AND (r.project IS NULL OR EXISTS(SELECT 1 FROM workspace_projects p WHERE p.workspace_id=r.workspace AND p.id=r.project AND p.status='active'))
            AND (?10 OR EXISTS(SELECT 1 FROM effective_workspace_permissions g WHERE g.principal_id=?1 AND g.action=?2 AND g.active=1
                AND g.workspace_id=r.workspace AND ((g.project_id IS NULL AND g.object_kind='workspace' AND g.object_id IN(r.workspace,'*'))
                  OR (g.project_id=r.project AND g.object_kind='project' AND g.object_id IN(r.project,'*')))))
            ORDER BY r.at DESC,r.key LIMIT 51 OFFSET ?11");
        let offset = query.offset.unwrap_or(0).max(0);
        let mut stmt = self.db.prepare(&sql)?;
        let list=stmt.query_map(params![actor,action,workspace,query.project_id,query.status,query.task_id,query.since,query.until,query.record,platform,offset,query.project_workspace,query.summary_exceptions],|r|
            {let mut row=json!({"key":r.get::<_,String>(0)?,"task_id":r.get::<_,i64>(1)?,"workspace_id":r.get::<_,String>(2)?,
                "project_id":r.get::<_,Option<String>>(3)?,"kind":r.get::<_,String>(4)?,"status":r.get::<_,String>(5)?,
                "at":r.get::<_,i64>(6)?,"source":r.get::<_,String>(7)?,"detail":r.get::<_,Option<String>>(8)?,
                "reference":r.get::<_,Option<String>>(9)?});
             if let Some(attempt)=r.get::<_,Option<i64>>(10)? {
                 row["attempt_id"]=json!(attempt);
                 row["generation"]=json!(r.get::<_,i64>(11)?);
             }
             Ok(row)})?;
        let mut rows = list.collect::<Result<Vec<_>, _>>()?;
        if operations {
            for row in rows.iter_mut().take(50) {
                operations_detail::attach(&self.db, row, actor, platform_superadmin)?;
            }
        }
        if query.record.is_some() {
            let mut row = rows.pop().ok_or(Error::NotFound)?;
            if row["kind"] == "delivery" {
                let id = row["key"]
                    .as_str()
                    .and_then(|key| key.strip_prefix("delivery:"))
                    .ok_or(Error::NotFound)?;
                let generation: i64 = self.db.query_row(
                    "SELECT generation FROM outbox_deliveries WHERE id=?1",
                    [id],
                    |r| r.get(0),
                )?;
                row["generation"] = json!(generation);
            }
            return Ok(row);
        }
        let next = (rows.len() > 50).then_some(offset + 50);
        rows.truncate(50);
        Ok(json!({"records":rows,"next_offset":next,"platform":platform}))
    }
}

impl Store {
    pub(crate) fn retry_scoped_delivery(
        &mut self,
        actor: &str,
        id: i64,
        generation: i64,
        now: i64,
    ) -> Result<super::delivery::Delivery, Error> {
        if super::workspace_memberships::is_authoritative(&self.db)? {
            return self.retry_authorized_report_delivery(id, generation, actor, now);
        }
        let (task,workspace,project,version):(i64,String,Option<String>,i64)=self.db.query_row(
            "SELECT t.id,s.origin_workspace_id,s.origin_delivery_project_id,s.scope_version FROM outbox_deliveries d
             JOIN events e ON e.id=d.event_id JOIN tasks t ON t.id=e.task_id JOIN task_scopes s ON s.task_id=t.id WHERE d.id=?1",
            [id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).optional()?.ok_or(Error::NotFound)?;
        require_workspace_permission(
            &self.db,
            actor,
            "delivery.retry",
            &workspace,
            project.as_deref(),
            "task",
            &task.to_string(),
        )?;
        let operator = super::human::HumanActor::workspace(actor, "leader", version);
        self.request_delivery_retry(id, generation, now, &operator)
    }
}

#[cfg(test)]
mod project_description_tests {
    use super::*;

    fn actor(principal_id: &str, admin: bool) -> AccountIdentity {
        AccountIdentity {
            username: principal_id.into(),
            display_name: principal_id.into(),
            principal_id: principal_id.into(),
            administrator: admin,
            superadministrator: admin,
            password_change_required: false,
            verified_email: None,
        }
    }

    #[test]
    fn project_description_migrates_and_respects_existing_project_management() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("fixture.sqlite");
        let evidence = tmp.path().join("evidence");
        // Create the actual v72 schema instead of dropping tables under newer triggers.
        let mut seed = rusqlite::Connection::open(&file).unwrap();
        seed.execute_batch("PRAGMA foreign_keys=OFF; PRAGMA legacy_alter_table=ON;").unwrap();
        let tx = seed.transaction().unwrap();
        Store::migrate_through_72(&tx, 0).unwrap();
        tx.commit().unwrap();
        seed.execute_batch("
            INSERT INTO workspaces(id,organization_id) VALUES('space','fixture');
            INSERT INTO workspace_principals(id,kind) VALUES('manager','person'),('reader','person');
            INSERT INTO workspace_permissions(principal_id,workspace_id,object_kind,object_id,action,granted_at)
                VALUES('manager','space','workspace','space','workspace.manage',1);
            INSERT INTO workspace_projects(workspace_id,id,policy_version) VALUES('space','existing',7);
            INSERT INTO knowledge_sources(id,workspace_id,name,description,address,category,usage,source_type,git_ref,updated_at)
                VALUES(17,'space','Existing knowledge','Preserved','file:///fixture','skill','input','git','refs/heads/main',1);
        ").unwrap();
        drop(seed);
        let mut store = Store::open(&file, evidence).unwrap();
        let manager = actor("manager", false);
        let reader = actor("reader", false);
        let change = |id: &str, create, description: Option<&str>| {
            let mut body = json!({"operation":"project","workspace_id":"space","id":id,
                "name":"Fixture project","kind":"other","active":true,"create":create});
            if let Some(description) = description {
                body["description"] = json!(description);
            }
            serde_json::from_value::<ScopeChange>(body).unwrap()
        };
        let get = |store: &Store, id: &str| {
            let catalog = store.browse_scope_admin(&manager, Some("space")).unwrap();
            catalog["projects"].as_array().unwrap().iter()
                .find(|row| row["id"] == id).unwrap()["description"].clone()
        };
        assert!(get(&store, "existing").is_null());
        assert!(store.db.pragma_query_value(None, "user_version", |r|r.get::<_,i64>(0)).unwrap() >= 104);
        assert_eq!(store.db.query_row("SELECT description FROM knowledge_sources WHERE id=17",[],
            |r|r.get::<_,String>(0)).unwrap(), "Preserved");
        store.change_scope_admin(&manager, change("created", true, Some("  Setup notes  ")), 2).unwrap();
        assert_eq!(get(&store,"created"), "Setup notes");
        store.change_scope_admin(&manager, change("existing", false, Some("第一行\r\n第二行")), 3).unwrap();
        store.change_scope_admin(&manager, change("existing", false, None), 4).unwrap();
        let null_edit: ScopeChange = serde_json::from_value(json!({
            "operation":"project","workspace_id":"space","id":"existing","name":"Fixture project",
            "kind":"other","active":true,"create":false,"description":null
        })).unwrap();
        store.change_scope_admin(&manager, null_edit, 5).unwrap();
        assert_eq!(get(&store, "existing"), "第一行\n第二行");
        assert!(matches!(store.change_scope_admin(&reader, change("existing", false, Some("Unauthorized")), 6),
            Err(Error::Forbidden(_))));
        let too_long = "测".repeat(2001);
        assert!(matches!(store.change_scope_admin(&manager, change("existing", false, Some(&too_long)), 7),
            Err(Error::BadRequest(_))));
        assert!(matches!(store.change_scope_admin(&manager, change("existing", false, Some("hidden\u{0000}")), 8),
            Err(Error::BadRequest(_))));
        assert_eq!(get(&store, "existing"), "第一行\n第二行");
        let maximum = "测".repeat(2000);
        store.change_scope_admin(&manager, change("existing", false, Some(&maximum)), 9).unwrap();
        assert_eq!(get(&store, "existing"), maximum);
        store.change_scope_admin(&manager, change("existing", false, Some(" \n ")), 10).unwrap();
        assert!(get(&store, "existing").is_null());
        assert_eq!(store.db.query_row("SELECT policy_version FROM workspace_projects WHERE workspace_id='space' AND id='existing'",
            [], |r|r.get::<_,i64>(0)).unwrap(), 7);
        assert_eq!(store.db.query_row("SELECT count(*) FROM workbench_scope_changes", [],
            |r|r.get::<_,i64>(0)).unwrap(), 6);
        let edit = |name: &str| ScopeChange::ProjectProfile {
            workspace_id: "space".into(), id: "existing".into(),
            expected_name: "Fixture project".into(), expected_description: String::new(),
            name: name.into(), description: "  新描述  ".into(),
        };
        assert!(verify_project_details("existing", &"测".repeat(128), "other").is_ok());
        assert!(verify_project_details("existing", &"测".repeat(129), "other").is_err());
        assert!(store.change_scope_admin(&reader, edit("禁止"), 11).is_err());
        store.change_scope_admin(&manager, edit("新名称"), 12).unwrap();
        store.change_scope_admin(&manager, edit("新名称"), 13).unwrap();
        assert!(matches!(store.change_scope_admin(&manager, edit("旧稿"), 14), Err(Error::Conflict(_))));
        assert_eq!(get(&store, "existing"), "新描述");
        assert_eq!(store.db.query_row("SELECT display_name,policy_version FROM workspace_projects
            WHERE workspace_id='space' AND id='existing'", [], |r| Ok((r.get::<_,String>(0)?,r.get::<_,i64>(1)?)))
            .unwrap(), ("新名称".to_owned(), 7));
        assert_eq!(store.db.query_row("SELECT count(*) FROM workbench_scope_changes", [],
            |r|r.get::<_,i64>(0)).unwrap(), 7);
    }
}
