use rusqlite::{Connection, OptionalExtension, Params, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::Store;
use super::workbench_accounts::AccountIdentity;
use crate::model::Error;

pub(super) fn role_authority(db: &Connection) -> Result<bool, Error> {
    Ok(db.query_row(
        "SELECT mode='roles' FROM workspace_role_authority WHERE singleton=1",
        [],
        |r| r.get(0),
    )?)
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RoleChange {
    pub(crate) reason: String,
    pub(crate) preview: Option<String>,
    pub(crate) change: Change,
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Change {
    SaveRole {
        id: String,
        name: String,
        description: String,
        workspace_id: Option<String>,
        project_id: Option<String>,
        expected_version: Option<i64>,
        actions: Vec<String>,
    },
    Assign {
        principal_id: String,
        role_id: String,
        role_version: i64,
        includes_projects: bool,
        expires_at: Option<i64>,
    },
    AssignBatch {
        principal_ids: Vec<String>,
        role_id: String,
        role_version: i64,
        includes_projects: bool,
        expires_at: Option<i64>,
    },
    ChangeCoverage {
        id: i64,
        expected_version: i64,
        includes_projects: bool,
    },
    Remove {
        id: i64,
        expected_version: i64,
    },
    Archive {
        id: String,
        expected_version: i64,
    },
}

fn read_documents(db: &Connection, query: &str, input: impl Params) -> Result<Vec<Value>, Error> {
    let mut stmt = db.prepare(query)?;
    let mut values = Vec::new();
    let mut rows = stmt.query(input)?;
    while let Some(row) = rows.next()? {
        values.push(serde_json::from_str(&row.get::<_, String>(0)?)?);
    }
    Ok(values)
}

fn scope_visible(
    db: &Connection,
    actor: &AccountIdentity,
    workspace: Option<&str>,
    project: Option<&str>,
    action: &str,
) -> Result<(), Error> {
    if actor.superadministrator {
        return Ok(());
    }
    let Some(workspace) = workspace else {
        return Err(Error::Forbidden("platform role administration required"));
    };
    let kind = if project.is_some() {
        "project"
    } else {
        "workspace"
    };
    super::workspace_auth::require_workspace_permission(
        db,
        &actor.principal_id,
        action,
        workspace,
        project,
        kind,
        project.unwrap_or(workspace),
    )
}

struct Role {
    workspace: Option<String>,
    project: Option<String>,
    version: i64,
    kind: String,
}

fn role(db: &Connection, id: &str) -> Result<Role, Error> {
    db.query_row("SELECT workspace_id,project_id,version,kind FROM workspace_roles WHERE id=?1 AND archived_at IS NULL",
        [id], |r| Ok(Role{workspace:r.get(0)?,project:r.get(1)?,version:r.get(2)?,kind:r.get(3)?}))
        .optional()?.ok_or(Error::NotFound)
}

fn require_custom(r: &Role) -> Result<(), Error> {
    if r.kind == "custom" {
        Ok(())
    } else {
        Err(Error::Forbidden("protected role"))
    }
}

fn assignable(r: &Role) -> bool {
    r.kind == "custom" || (r.kind == "builtin" && r.workspace.is_some() && r.project.is_some())
}

type RoleAction = (String, String, String);

fn role_actions(db: &Connection, role_id: &str) -> Result<Vec<RoleAction>, Error> {
    let mut stmt = db.prepare("SELECT action,object_kind,object_id FROM workspace_role_actions WHERE role_id=?1 ORDER BY 1,2,3")?;
    Ok(stmt
        .query_map([role_id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
        .collect::<Result<Vec<_>, _>>()?)
}

fn require_delegable(
    db: &Connection,
    actor: &AccountIdentity,
    scope: &Role,
    role_id: &str,
    children: bool,
) -> Result<(), Error> {
    if actor.superadministrator {
        return Ok(());
    }
    require_delegable_actions(db, actor, scope, &role_actions(db, role_id)?, children)
}

fn require_delegable_actions(
    db: &Connection,
    actor: &AccountIdentity,
    scope: &Role,
    actions: &[RoleAction],
    children: bool,
) -> Result<(), Error> {
    if actor.superadministrator {
        return Ok(());
    }
    let Some(workspace) = scope.workspace.as_deref() else {
        return Err(Error::Forbidden("platform role administration required"));
    };
    for (action, kind, object) in actions {
        let inheritance: bool = db.query_row(
            "SELECT COALESCE((SELECT inherited FROM workspace_action_catalog WHERE action=?1),0)",
            [action],
            |r| r.get(0),
        )?;
        if children && inheritance {
            let covered:bool=db.query_row("SELECT EXISTS(SELECT 1 FROM workspace_role_assignments a
              JOIN workspace_roles r ON r.id=a.role_id AND r.archived_at IS NULL AND r.kind='custom'
              JOIN workspace_role_actions g ON g.role_id=r.id AND g.action=?3 AND g.object_kind=?4 AND g.object_id=?5
              JOIN workspace_principals p ON p.id=a.principal_id AND p.active=1
              LEFT JOIN workbench_accounts w ON w.principal_id=p.id
              WHERE a.principal_id=?1 AND r.workspace_id=?2 AND r.project_id IS NULL
                AND (w.username IS NULL OR (w.active=1 AND w.password_hash IS NOT NULL))
                AND a.includes_projects=1 AND a.revoked_at IS NULL AND (a.expires_at IS NULL OR a.expires_at>unixepoch()))",
              params![actor.principal_id,workspace,action,kind,object],|r|r.get(0))?;
            if !covered {
                return Err(Error::Forbidden(
                    "issuer cannot delegate access to future projects",
                ));
            }
        }
        // The work-space project action only grants access through an inherited assignment.
        if kind == "project" && scope.project.is_none() && inheritance {
            continue;
        }
        super::workspace_auth::require_workspace_permission(
            db,
            &actor.principal_id,
            action,
            workspace,
            scope.project.as_deref(),
            kind,
            object,
        )?;
    }
    Ok(())
}

fn access_action(
    db: &Connection,
    actor: &AccountIdentity,
    change: &Change,
    now: i64,
) -> Result<Value, Error> {
    match change {
        Change::AssignBatch {
            principal_ids,
            role_id,
            role_version,
            includes_projects,
            expires_at,
        } => {
            if principal_ids.is_empty() || principal_ids.len() > 100 {
                return Err(Error::BadRequest("select between one and 100 users"));
            }
            let scope = role(db, role_id)?;
            if !assignable(&scope) {
                return Err(Error::Forbidden("protected role"));
            }
            scope_visible(
                db,
                actor,
                scope.workspace.as_deref(),
                scope.project.as_deref(),
                "role.assign",
            )?;
            require_delegable(db, actor, &scope, role_id, *includes_projects)?;
            let mut rows = Vec::new();
            for principal_id in principal_ids
                .iter()
                .collect::<std::collections::BTreeSet<_>>()
            {
                db.execute_batch("SAVEPOINT role_batch_row")?;
                let change = Change::Assign {
                    principal_id: principal_id.clone(),
                    role_id: role_id.clone(),
                    role_version: *role_version,
                    includes_projects: *includes_projects,
                    expires_at: *expires_at,
                };
                let result = match access_action(db, actor, &change, now) {
                    Ok(value) => {
                        json!({"principal_id":principal_id,"status":if value["unchanged"]==true {"existing"} else {"applied"},"assignment":value})
                    }
                    Err(
                        Error::NotFound
                        | Error::Forbidden(_)
                        | Error::Conflict(_)
                        | Error::BadRequest(_),
                    ) => {
                        db.execute_batch("ROLLBACK TO role_batch_row")?;
                        json!({"principal_id":principal_id,"status":"rejected","retryable":true})
                    }
                    Err(error) => return Err(error),
                };
                db.execute_batch("RELEASE role_batch_row")?;
                rows.push(result);
            }
            Ok(json!({"results":rows}))
        }
        Change::SaveRole {
            id,
            name,
            description,
            workspace_id,
            project_id,
            expected_version,
            actions,
        } => {
            let workspace = workspace_id.as_deref();
            let project = project_id.as_deref();
            scope_visible(db, actor, workspace, project, "role.edit")?;
            if !super::valid_text(id, 96)
                || !id
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"-_".contains(&c))
                || !super::valid_text(name, 128)
                || description.len() > 1024
                || actions.len() > 100
                || (project.is_some() && workspace.is_none())
            {
                return Err(Error::BadRequest("invalid role fields"));
            }
            if let Some(workspace) = workspace
                && !super::workspace_auth::scope_exists(db, workspace, project)?
            {
                return Err(Error::NotFound);
            }
            let mut previous_actions = Vec::new();
            if let Some(version) = expected_version {
                let existing = role(db, id)?;
                require_custom(&existing)?;
                previous_actions = role_actions(db, id)?;
                require_delegable_actions(db, actor, &existing, &previous_actions, false)?;
                if existing.version != *version
                    || existing.workspace != *workspace_id
                    || existing.project != *project_id
                {
                    return Err(Error::Conflict("role version or ownership changed"));
                }
                let own: bool = db.query_row("SELECT EXISTS(SELECT 1 FROM workspace_role_assignments WHERE role_id=?1 AND principal_id=?2 AND revoked_at IS NULL)",
                    params![id,actor.principal_id],|r|r.get(0))?;
                if own {
                    return Err(Error::Forbidden("cannot edit a role assigned to yourself"));
                }
                db.execute("UPDATE workspace_roles SET name=?2,description=?3,version=version+1 WHERE id=?1",params![id,name,description])?;
                db.execute("DELETE FROM workspace_role_actions WHERE role_id=?1", [id])?;
            } else if db.execute(
                "INSERT INTO workspace_roles(id,name,description,workspace_id,project_id,kind)
                VALUES(?1,?2,?3,?4,?5,'custom') ON CONFLICT DO NOTHING",
                params![id, name, description, workspace, project],
            )? != 1
            {
                return Err(Error::Conflict("role ID or name already exists"));
            }
            for action in actions {
                let kind: Option<String> = db.query_row(
                    "SELECT object_kind FROM workspace_action_catalog WHERE action=?1
                     AND CASE WHEN ?3 IS NOT NULL THEN project WHEN ?2 IS NOT NULL THEN workspace ELSE platform END=1",
                    params![action,workspace,project],|r|r.get(0)).optional()?;
                let mut kind = kind.ok_or(Error::BadRequest(
                    "action is unavailable at this role level",
                ))?;
                if kind == "scope" {
                    kind = if project.is_some() {
                        "project"
                    } else {
                        "workspace"
                    }
                    .into();
                }
                let object = match kind.as_str() {
                    "project" => project.unwrap_or("*"),
                    "workspace" => workspace.unwrap_or("*"),
                    _ => "*",
                };
                db.execute(
                    "INSERT OR IGNORE INTO workspace_role_actions VALUES (?1,?2,?3,?4)",
                    params![id, action, kind, object],
                )?;
            }
            let updated = role(db, id)?;
            let updated_actions = role_actions(db, id)?;
            require_delegable_actions(db, actor, &updated, &updated_actions, false)?;
            let added: Vec<_> = updated_actions
                .into_iter()
                .filter(|action| !previous_actions.contains(action))
                .collect();
            if !added.is_empty() && !actor.superadministrator {
                // Restored and newly activated members keep these assignments.
                let mut stmt=db.prepare("SELECT DISTINCT includes_projects FROM workspace_role_assignments
                    WHERE role_id=?1 AND revoked_at IS NULL AND (expires_at IS NULL OR expires_at>?2)")?;
                let mut assignments = stmt.query(params![id, now])?;
                while let Some(row) = assignments.next()? {
                    require_delegable_actions(db, actor, &updated, &added, row.get(0)?)?;
                }
            }
            Ok(json!({"role_id":id,"version":expected_version.unwrap_or(0)+1}))
        }
        Change::Assign {
            principal_id,
            role_id,
            role_version,
            includes_projects,
            expires_at,
        } => {
            let r = role(db, role_id)?;
            if !assignable(&r) {
                return Err(Error::Forbidden("protected role"));
            }
            scope_visible(
                db,
                actor,
                r.workspace.as_deref(),
                r.project.as_deref(),
                "role.assign",
            )?;
            require_delegable(db, actor, &r, role_id, *includes_projects)?;
            if r.version != *role_version {
                return Err(Error::Conflict("role version changed"));
            }
            if principal_id == &actor.principal_id {
                return Err(Error::Forbidden("cannot assign a role to yourself"));
            }
            if *includes_projects && (r.workspace.is_none() || r.project.is_some()) {
                return Err(Error::BadRequest(
                    "only a workspace role can cover projects",
                ));
            }
            if expires_at.is_some_and(|end| end <= now) {
                return Err(Error::BadRequest("role expiry must be in the future"));
            }
            db.execute(
                "UPDATE workspace_role_assignments SET revoked_at=expires_at,version=version+1
              WHERE role_id=?1 AND principal_id=?2 AND revoked_at IS NULL AND expires_at<=?3",
                params![role_id, principal_id, now],
            )?;
            let known: Option<(i64,bool,Option<i64>)> = db.query_row(
                "SELECT id,includes_projects,expires_at FROM workspace_role_assignments WHERE role_id=?1 AND principal_id=?2 AND revoked_at IS NULL",
                params![role_id,principal_id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?;
            if let Some((id, children, end)) = known {
                if children != *includes_projects || end != *expires_at {
                    return Err(Error::Conflict("change coverage separately"));
                }
                return Ok(json!({"assignment_id":id,"unchanged":true}));
            }
            if db.execute("INSERT INTO workspace_role_assignments(role_id,principal_id,includes_projects,assigned_by,assigned_at,expires_at)
                SELECT ?1,id,?3,?4,?5,?6 FROM workspace_principals WHERE id=?2 AND active=1",
                params![role_id,principal_id,includes_projects,actor.principal_id,now,expires_at])? != 1 {
                return Err(Error::NotFound);
            }
            Ok(json!({"assignment_id":db.last_insert_rowid()}))
        }
        Change::ChangeCoverage {
            id,
            expected_version,
            ..
        }
        | Change::Remove {
            id,
            expected_version,
        } => {
            let (principal,role_id,version):(String,String,i64)=db.query_row(
                "SELECT principal_id,role_id,version FROM workspace_role_assignments WHERE id=?1 AND revoked_at IS NULL",
                [id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?.ok_or(Error::NotFound)?;
            let r = role(db, &role_id)?;
            if r.kind == "builtin" && !assignable(&r) {
                return Err(Error::Forbidden("protected role assignment"));
            }
            scope_visible(
                db,
                actor,
                r.workspace.as_deref(),
                r.project.as_deref(),
                "role.assign",
            )?;
            if principal == actor.principal_id {
                return Err(Error::Forbidden("cannot change your own role assignment"));
            }
            if version != *expected_version {
                return Err(Error::Conflict("assignment version changed"));
            }
            if let Change::ChangeCoverage {
                includes_projects, ..
            } = change
            {
                require_custom(&r)?;
                require_delegable(db, actor, &r, &role_id, *includes_projects)?;
                if r.workspace.is_none() || r.project.is_some() {
                    return Err(Error::BadRequest("not a workspace role"));
                }
                db.execute("UPDATE workspace_role_assignments SET includes_projects=?2,version=version+1 WHERE id=?1",params![id,includes_projects])?;
            } else {
                require_delegable(db, actor, &r, &role_id, false)?;
                db.execute("UPDATE workspace_role_assignments SET revoked_at=?2,version=version+1 WHERE id=?1",params![id,now])?;
            }
            Ok(json!({"assignment_id":id,"version":version+1}))
        }
        Change::Archive {
            id,
            expected_version,
        } => {
            let r = role(db, id)?;
            require_custom(&r)?;
            scope_visible(
                db,
                actor,
                r.workspace.as_deref(),
                r.project.as_deref(),
                "role.edit",
            )?;
            if r.version != *expected_version {
                return Err(Error::Conflict("role version changed"));
            }
            let used:bool=db.query_row("SELECT EXISTS(SELECT 1 FROM workspace_role_assignments WHERE role_id=?1 AND revoked_at IS NULL)",[id],|r|r.get(0))?;
            if used {
                return Err(Error::Conflict(
                    "remove active role assignments before archiving",
                ));
            }
            db.execute(
                "UPDATE workspace_roles SET archived_at=?2,version=version+1 WHERE id=?1",
                params![id, now],
            )?;
            Ok(json!({"role_id":id,"version":r.version+1}))
        }
    }
}

type PermissionKey = (
    String,
    Option<String>,
    Option<String>,
    String,
    String,
    String,
);

type PermissionSources = std::collections::BTreeMap<PermissionKey, Vec<PermissionSource>>;

#[derive(Serialize)]
struct PermissionSource {
    role_id: String,
    role_name: String,
    assignment_id: i64,
}

fn permission_sources(
    db: &Connection,
    filter: Option<&Change>,
) -> Result<PermissionSources, Error> {
    let mut out = PermissionSources::new();
    let sql="SELECT principal_id,workspace_id,project_id,action,object_kind,object_id,role_id,role_name,id
      FROM workspace_role_permissions WHERE
        (?1 IS NULL OR (role_id=?1
         AND (?2 IS NULL OR principal_id IN (SELECT value FROM json_each(?2)))))
        AND (?3 IS NULL OR id=?3)
      ORDER BY 1,2,3,4,5,6,7,9";
    let (role, principals, assignment) = match filter {
        Some(Change::SaveRole { id, .. } | Change::Archive { id, .. }) => {
            (Some(id.as_str()), None, None)
        }
        Some(Change::Assign {
            principal_id,
            role_id,
            ..
        }) => (
            Some(role_id.as_str()),
            Some(serde_json::to_string(&[principal_id])?),
            None,
        ),
        Some(Change::AssignBatch {
            principal_ids,
            role_id,
            ..
        }) => (
            Some(role_id.as_str()),
            Some(serde_json::to_string(principal_ids)?),
            None,
        ),
        Some(Change::Remove { id, .. } | Change::ChangeCoverage { id, .. }) => {
            (None, None, Some(*id))
        }
        None => (None, None, None),
    };
    let mut stmt = db.prepare(sql)?;
    let mut rows = stmt.query(params![role, principals, assignment])?;
    while let Some(row) = rows.next()? {
        let key = (
            row.get(0)?,
            row.get(1)?,
            row.get(2)?,
            row.get(3)?,
            row.get(4)?,
            row.get(5)?,
        );
        out.entry(key).or_default().push(PermissionSource {
            role_id: row.get(6)?,
            role_name: row.get(7)?,
            assignment_id: row.get(8)?,
        });
    }
    Ok(out)
}

fn covering_sources<'a>(
    permissions: &'a PermissionSources,
    key: &PermissionKey,
) -> Vec<&'a PermissionSource> {
    let direct = permissions.get(key).into_iter().flatten();
    if key.5 == "*" {
        return direct.collect();
    }
    let mut wildcard = key.clone();
    wildcard.5 = "*".into();
    direct
        .chain(permissions.get(&wildcard).into_iter().flatten())
        .collect()
}

fn touches(changed: &PermissionSources, key: &PermissionKey) -> bool {
    !covering_sources(changed, key).is_empty()
}

const IMPLIED_TASK_ACTIONS: &str = "SELECT 'task.read' AS action UNION SELECT 'task.list'
                                  UNION SELECT 'task.evidence.read' UNION SELECT 'report_snapshot.read'";

fn refresh_legacy_roles(db: &Connection, now: i64) -> Result<(), Error> {
    // Shadow is repeatable. Only migration-owned assignments and roles are regenerated.
    db.execute_batch(&format!(
        "DELETE FROM workspace_role_assignments WHERE legacy_permission_id IS NOT NULL;
         DELETE FROM workspace_role_actions WHERE role_id IN (SELECT id FROM workspace_roles WHERE kind='transition');
         DELETE FROM workspace_roles WHERE kind='transition';
         INSERT INTO workspace_roles(id,name,description,workspace_id,project_id,kind)
         SELECT 'legacy:'||id,'历史授权 #'||id,'按原对象和作用域迁移',workspace_id,project_id,'transition'
           FROM workspace_permissions WHERE active=1;
         INSERT INTO workspace_role_actions
         SELECT 'legacy:'||id,action,object_kind,object_id FROM workspace_permissions WHERE active=1;
         INSERT OR IGNORE INTO workspace_role_actions
         SELECT 'legacy:'||l.id,d.action,'task','*' FROM workspace_permissions l CROSS JOIN ({IMPLIED_TASK_ACTIONS}) d
         WHERE l.active=1 AND l.action='project.read' AND l.object_kind='project'
           AND l.project_id IS NOT NULL AND l.object_id IN ('*',l.project_id);
         INSERT INTO workspace_role_assignments(role_id,principal_id,assigned_at,legacy_permission_id)
         SELECT 'legacy:'||id,principal_id,granted_at,id FROM workspace_permissions WHERE active=1;
         DELETE FROM workspace_role_assignments WHERE role_id IN (SELECT id FROM workspace_roles WHERE kind='builtin');"
    ))?;
    db.execute(
        "INSERT INTO workspace_role_assignments(role_id,principal_id,assigned_at)
         SELECT 'builtin:platform-admin',principal_id,?1 FROM workbench_accounts WHERE administrator=1
         UNION
         SELECT 'builtin:platform-catalog',principal_id,?1 FROM workbench_accounts WHERE active=1 AND superadministrator=1
         UNION
         SELECT CASE action WHEN 'operations.read' THEN 'builtin:operations-reader'
                  ELSE 'builtin:integration-reader' END,principal_id,?1 FROM workbench_platform_view_grants",
        [now],
    )?;
    Ok(())
}

// A dormant browser account can still have a separately bound legacy ingress in shadow mode.
// Keep those rows in the comparison until the ingress owner resolves the difference.
const DORMANT_LEGACY_SUBJECTS: &str = "
    SELECT w.principal_id FROM workbench_accounts w JOIN workspace_principals p ON p.id=w.principal_id
    WHERE p.active=1 AND (w.active=0 OR w.password_hash IS NULL)
      AND NOT EXISTS(
        SELECT 1 FROM workspace_identities i JOIN workspace_access_tokens t USING(channel,issuer,tenant,subject)
        WHERE i.principal_id=w.principal_id AND i.active=1 AND t.active=1 AND t.expires_at>unixepoch()
          AND ((NOT :product_session AND t.channel='workbench' AND t.audience='abts-workbench-local')
            OR (t.channel IN ('mcp_user','mcp_service') AND t.audience='abts-mcp-workspace-local')))
      AND NOT EXISTS(
        SELECT 1 FROM workspace_identities i JOIN workspace_dingtalk_bridges b
          ON b.app_id=i.issuer AND b.corp_id=i.tenant AND b.active=1 AND b.expires_at>unixepoch()
        JOIN workspace_dingtalk_conversations c ON c.app_id=b.app_id AND c.corp_id=b.corp_id AND c.active=1
        WHERE i.principal_id=w.principal_id AND i.channel='dingtalk' AND i.active=1)";

const LEGACY_UNCONNECTED_DELEGATIONS: &str = "
    SELECT g.id,g.principal_id,g.client_id,g.workspace_id,g.project_id,g.expires_at,g.version,
           NOT EXISTS(SELECT 1 FROM workspace_access_tokens t WHERE t.grant_id=g.id)
           AND NOT EXISTS(SELECT 1 FROM workspace_authorization_audit a
                          WHERE a.grant_id=g.id AND a.outcome='allowed') AS no_prior_access
    FROM workspace_mcp_grants g LEFT JOIN workspace_mcp_connections c ON c.grant_id=g.id
    WHERE c.grant_id IS NULL AND g.revoked_at IS NULL AND g.expires_at>unixepoch()";

const LEGACY_DECISIONS: &str = "
    SELECT l.principal_id,l.workspace_id,l.project_id,l.action,l.object_kind,l.object_id
    FROM workspace_permissions l JOIN workspace_principals p ON p.id=l.principal_id AND p.active=1
    WHERE l.active=1 AND NOT EXISTS(SELECT 1 FROM dormant WHERE principal_id=p.id)
      AND (p.kind='person' OR l.action IN ('task.read','task.list','task.evidence.read'))
    UNION
    SELECT l.principal_id,l.workspace_id,l.project_id,extra.action,'task','*'
    FROM workspace_permissions l JOIN workspace_principals p ON p.id=l.principal_id AND p.active=1 AND p.kind='person'
    CROSS JOIN ({implied}) extra WHERE l.active=1
      AND NOT EXISTS(SELECT 1 FROM dormant WHERE principal_id=p.id)
      AND l.action='project.read' AND l.object_kind='project'
      AND l.project_id IS NOT NULL AND l.object_id IN ('*',l.project_id)
    UNION
    SELECT g.principal_id,NULL,NULL,g.action,'platform','*'
    FROM workbench_platform_view_grants g JOIN workspace_principals p ON p.id=g.principal_id AND p.active=1
    WHERE NOT EXISTS(SELECT 1 FROM workbench_accounts w WHERE w.principal_id=p.id AND (w.active=0 OR w.password_hash IS NULL))
    UNION
    SELECT a.principal_id,NULL,NULL,'platform.access.manage','platform','*'
    FROM workbench_accounts a JOIN workspace_principals p ON p.id=a.principal_id AND p.active=1
    WHERE a.active=1 AND a.administrator=1 AND a.password_hash IS NOT NULL
    UNION
    SELECT a.principal_id,NULL,NULL,role.action,'platform','*'
    FROM workbench_accounts a JOIN workspace_principals p ON p.id=a.principal_id AND p.active=1
    CROSS JOIN (SELECT 'platform.catalog.read' AS action UNION SELECT 'operations.read'
                UNION SELECT 'integration.read') role WHERE a.active=1 AND a.superadministrator=1 AND a.password_hash IS NOT NULL";

fn compare(db: &Connection, product_session: bool) -> Result<Value, Error> {
    let legacy = LEGACY_DECISIONS.replace("{implied}", IMPLIED_TASK_ACTIONS);
    let mut query = db.prepare(&format!(
        "WITH dormant AS ({DORMANT_LEGACY_SUBJECTS}), legacy AS ({legacy}), derived AS (
            SELECT r.principal_id,r.workspace_id,r.project_id,r.action,r.object_kind,r.object_id
            FROM workspace_role_permissions r JOIN workspace_principals p ON p.id=r.principal_id
            WHERE p.kind='person' OR r.action IN ('task.read','task.list','task.evidence.read')
         ), missing AS (SELECT * FROM legacy EXCEPT SELECT * FROM derived),
         added AS (SELECT * FROM derived EXCEPT SELECT * FROM legacy)
         SELECT 'missing',* FROM missing UNION ALL SELECT 'added',* FROM added ORDER BY 1,2,3,4,5,6,7"
    ))?;
    let differences = query.query_map(rusqlite::named_params!{":product_session":product_session}, |r| {
        Ok(json!({"difference":r.get::<_,String>(0)?,"principal_id":r.get::<_,String>(1)?,
            "workspace_id":r.get::<_,Option<String>>(2)?,"project_id":r.get::<_,Option<String>>(3)?,
            "action":r.get::<_,String>(4)?,"object_kind":r.get::<_,String>(5)?,"object_id":r.get::<_,String>(6)?}))
    })?.collect::<Result<Vec<_>,_>>()?;
    let mut unknowns = db.prepare(
        "SELECT p.id,p.principal_id,p.workspace_id,p.project_id,p.action,p.object_kind,p.object_id
         FROM workspace_permissions p WHERE active=1
         AND NOT EXISTS(SELECT 1 FROM workspace_action_catalog c WHERE c.action=p.action)
         AND NOT EXISTS(SELECT 1 FROM workspace_action_rules c WHERE c.workspace_id=p.workspace_id AND p.action=c.action||'.confirm')
         ORDER BY p.id")?;
    let unknown = unknowns.query_map([],|r| Ok(json!({
        "id":r.get::<_,i64>(0)?,"principal_id":r.get::<_,String>(1)?,
        "workspace_id":r.get::<_,String>(2)?,"project_id":r.get::<_,Option<String>>(3)?,
        "action":r.get::<_,String>(4)?,"object_kind":r.get::<_,String>(5)?,"object_id":r.get::<_,String>(6)?
    })))?.collect::<Result<Vec<_>,_>>()?;
    let scope_grants: i64 = db.query_row(
        "SELECT count(*) FROM workspace_permissions WHERE active=1",
        [],
        |r| r.get(0),
    )?;
    let unmapped_credentials=read_documents(db,"SELECT json_object('credential_id',id,'actor_id',actor_id,
      'legacy_project_id',project_id,'fixed_role',role) FROM human_credentials WHERE revoked_at IS NULL ORDER BY id",[])?;
    let dormant_permissions=read_documents(db,&format!(
        "WITH dormant AS ({DORMANT_LEGACY_SUBJECTS})
         SELECT json_object('principal_id',l.principal_id,'workspace_id',l.workspace_id,'project_id',l.project_id,
          'action',l.action,'object_kind',l.object_kind,'object_id',l.object_id,'legacy_permission_id',l.id,
          'stored_assignment',exists(SELECT 1 FROM workspace_role_assignments a
             JOIN workspace_role_actions r ON r.role_id=a.role_id
             WHERE a.legacy_permission_id=l.id AND a.principal_id=l.principal_id AND r.action=l.action
              AND r.object_kind=l.object_kind AND r.object_id=l.object_id))
         FROM workspace_permissions l JOIN dormant d ON d.principal_id=l.principal_id WHERE l.active=1 ORDER BY l.id"),rusqlite::named_params!{":product_session":product_session})?;
    let dormant_equivalent = dormant_permissions
        .iter()
        .all(|row| row["stored_assignment"] == 1);
    let unconnected=read_documents(db,&format!(
        "WITH legacy AS ({LEGACY_UNCONNECTED_DELEGATIONS})
         SELECT json_object('grant_id',g.id,'principal_id',g.principal_id,'client_id',g.client_id,
          'workspace_id',g.workspace_id,'project_id',g.project_id,'expires_at',g.expires_at,'version',g.version,
          'no_prior_access',g.no_prior_access,'actions',json((SELECT json_group_array(action)
               FROM workspace_mcp_grant_actions WHERE grant_id=g.id))) FROM legacy g ORDER BY g.id"),[])?;
    let (unconnected_history, pending_delegations): (Vec<_>, Vec<_>) = unconnected
        .into_iter()
        .partition(|row| row["no_prior_access"] == 1);
    Ok(
        json!({"equivalent":differences.is_empty() && unknown.is_empty() && unmapped_credentials.is_empty()
                  && pending_delegations.is_empty() && dormant_equivalent,
        "differences":differences,"unclassified_grants":unknown,"unmapped_legacy_project_credentials":unmapped_credentials,
        "pending_legacy_delegations":pending_delegations,"unconnected_legacy_delegation_history":unconnected_history,
        "dormant_legacy_permissions":dormant_permissions,"dormant_legacy_equivalent":dormant_equivalent,
        "active_legacy_scope_grants":scope_grants}),
    )
}

fn preserve_unconnected_delegations(db: &Connection, now: i64) -> Result<(), Error> {
    // A tombstone makes the record historical even in a compatible rollback build.
    // Its key is outside the digest namespace; no connection code or token is issued.
    db.execute(&format!(
        "INSERT INTO workspace_mcp_connections(grant_id,code_sha256,requested_at,invalidated_at,purpose)
         SELECT id,'legacy-unconnected:'||id,?1,?1,''
         FROM ({LEGACY_UNCONNECTED_DELEGATIONS}) WHERE no_prior_access=1"), [now])?;
    db.execute(
        "INSERT INTO workspace_role_history(principal_id,at,event,subject,reason,previous,current)
         SELECT 'workspace-migration',?1,'delegation.migration_requires_confirmation',g.id,
          '旧委托未签发凭据，如需继续使用请由本人新建授权并确认',
          json_object('status','legacy_unconnected','version',g.version,'workspace_id',g.workspace_id,'project_id',g.project_id),
          json_object('status','invalidated','version',g.version,'expires_at',g.expires_at)
         FROM workspace_mcp_connections s JOIN workspace_mcp_grants g ON g.id=s.grant_id
         WHERE s.invalidated_at=?1 AND s.code_sha256='legacy-unconnected:'||g.id", [now])?;
    Ok(())
}

fn record_authority_migration(
    db: &Connection,
    now: i64,
    event: &str,
    reason: &str,
    mode: &str,
    report: &Value,
) -> Result<(), Error> {
    let schema: i64 = db.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    let cutover_at: Option<i64> = db.query_row(
        "SELECT cutover_at FROM workspace_role_authority WHERE singleton=1",
        [],
        |row| row.get(0),
    )?;
    db.execute(
        "INSERT INTO workspace_role_history(principal_id,at,event,subject,reason,previous,current)
         VALUES('workspace-migration',?1,?2,'platform',?3,?4,?5)",
        params![now,event,reason,
            json!({"authority":"shadow","sqlite_schema":schema,"cutover_at":null}).to_string(),
            json!({"authority":mode,"sqlite_schema":schema,"cutover_at":cutover_at,"comparison":report}).to_string()],
    )?;
    Ok(())
}

fn published_role_snapshot(db: &Connection, id: &str) -> Result<Value, Error> {
    let mut rows = read_documents(db,
        "SELECT json_object('role_id',id,'name',name,'description',description,'workspace_id',workspace_id,
            'project_id',project_id,'version',version)
         FROM workspace_roles WHERE id=?1",
        [id],
    )?;
    let Some(mut snapshot) = rows.pop() else {
        return Ok(Value::Null);
    };
    snapshot["actions"] = json!(
        role_actions(db, id)?
            .iter()
            .map(|action| json!({"action":action.0,"object_kind":action.1,"object_id":action.2}))
            .collect::<Vec<_>>()
    );
    Ok(snapshot)
}

impl Store {
    pub(crate) fn switch_role_access(&mut self, now: i64) -> Result<Value, Error> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if role_authority(&tx)? {
            return Err(Error::Conflict("role authority has already been switched"));
        }
        let initialized: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM workbench_accounts
          WHERE superadministrator=1 AND active=1 AND password_hash IS NOT NULL)",
            [],
            |r| r.get(0),
        )?;
        if !initialized {
            return Err(Error::Conflict(
                "initialize the protected platform administrator first",
            ));
        }
        refresh_legacy_roles(&tx, now)?;
        let report = compare(&tx, self.workspace_product_session)?;
        if report["equivalent"] != true {
            return Err(Error::Conflict(
                "resolve shadow migration differences before switching",
            ));
        }
        preserve_unconnected_delegations(&tx, now)?;
        // Write fences switch with the authoritative read views in the same transaction.
        tx.execute(
            "UPDATE workspace_role_authority SET mode='roles',cutover_at=?1 WHERE singleton=1",
            [now],
        )?;
        record_authority_migration(
            &tx,
            now,
            "authority.switch",
            "Compared every migrated grant",
            "roles",
            &report,
        )?;
        tx.commit()?;
        Ok(report)
    }

    pub(crate) fn role_access(&self, actor: &AccountIdentity) -> Result<Value, Error> {
        let authority = role_authority(&self.db)?;
        let scope = (actor.superadministrator, &actor.principal_id);
        let editable_scopes=read_documents(&self.db,
            "SELECT json_object('workspace_id',w.id,'project_id',NULL,'name',coalesce(w.display_name,w.id))
             FROM workspaces w WHERE w.status='active' AND (?1 OR EXISTS(
                SELECT 1 FROM effective_workspace_permissions g WHERE g.principal_id=?2 AND g.active=1
                  AND g.action='role.edit' AND g.workspace_id=w.id AND g.project_id IS NULL
                  AND g.object_kind='workspace' AND g.object_id IN('*',w.id)))
             UNION ALL
             SELECT json_object('workspace_id',p.workspace_id,'project_id',p.id,'name',coalesce(w.display_name,w.id)||' / '||coalesce(p.display_name,p.id))
             FROM workspace_projects p JOIN workspaces w ON w.id=p.workspace_id AND w.status='active'
             WHERE p.status='active' AND (?1 OR EXISTS(SELECT 1 FROM effective_workspace_permissions g
                  WHERE g.principal_id=?2 AND g.active=1 AND g.action='role.edit' AND g.workspace_id=p.workspace_id
                    AND g.project_id=p.id AND g.object_kind='project' AND g.object_id IN('*',p.id)))",params![scope.0,scope.1])?;
        let permissions = read_documents(&self.db,
            "SELECT json_object('action',action,'name',name,'object_kind',object_kind,'platform',platform,
              'workspace',workspace,'project',project,'inherited',inherited,'delegable',delegable)
             FROM workspace_action_catalog ORDER BY action",[])?;
        let roles = read_documents(&self.db,
            "SELECT json_object('id',r.id,'name',r.name,'description',r.description,'kind',r.kind,'version',r.version,
                'workspace_id',r.workspace_id,'project_id',r.project_id,'archived_at',r.archived_at,
                'actions',(SELECT json_group_array(action) FROM workspace_role_actions WHERE role_id=r.id))
             FROM workspace_roles r WHERE ?1 OR EXISTS(SELECT 1 FROM workspace_role_assignments a
               WHERE a.role_id=r.id AND a.principal_id=?2)
             OR EXISTS(SELECT 1 FROM effective_workspace_permissions g WHERE g.principal_id=?2 AND g.active=1
                AND g.workspace_id=r.workspace_id AND g.project_id IS r.project_id AND g.action IN ('role.assign','role.edit'))
             ORDER BY r.kind,r.name,r.id",params![scope.0,scope.1])?;
        let assignments = read_documents(&self.db,
            "SELECT json_object('id',a.id,'principal_id',a.principal_id,'role_id',a.role_id,'version',a.version,
              'includes_projects',a.includes_projects,'assigned_by',a.assigned_by,'assigned_at',a.assigned_at,
              'expires_at',a.expires_at,'revoked_at',a.revoked_at)
             FROM workspace_role_assignments a JOIN workspace_roles r ON r.id=a.role_id
             WHERE ?1 OR a.principal_id=?2 OR EXISTS(SELECT 1 FROM effective_workspace_permissions g
              WHERE g.principal_id=?2 AND g.active=1 AND g.workspace_id=r.workspace_id AND g.project_id IS r.project_id
              AND g.action IN ('role.assign','role.edit')) ORDER BY a.id",params![scope.0,scope.1])?;
        let users = read_documents(&self.db,
            "SELECT json_object('principal_id',a.principal_id,'username',a.username,'name',a.display_name,'active',a.active,'protected',a.superadministrator,
                'state',CASE WHEN a.active=0 THEN 'disabled' WHEN a.password_hash IS NULL THEN 'pending' ELSE 'active' END)
             FROM workbench_accounts a WHERE a.deleted_at IS NULL AND (?1 OR a.principal_id=?2 OR EXISTS(
                SELECT 1 FROM workspace_role_assignments d JOIN workspace_roles r ON r.id=d.role_id
                JOIN effective_workspace_permissions g ON g.workspace_id=r.workspace_id AND g.project_id IS r.project_id
                WHERE d.principal_id=a.principal_id AND g.principal_id=?2 AND g.active=1 AND g.action IN ('role.assign','role.edit')))
             ORDER BY a.display_name,a.username",params![scope.0,scope.1])?;
        let effective = read_documents(&self.db,
            "SELECT json_object('principal_id',g.principal_id,'action',g.action,'workspace_id',g.workspace_id,
              'project_id',g.project_id,'object_kind',g.object_kind,'object_id',g.object_id,
              'role_id',g.role_id,'role_name',g.role_name,'assignment_id',g.id)
             FROM workspace_role_permissions g WHERE ?1 OR g.principal_id=?2 OR EXISTS(
                SELECT 1 FROM effective_workspace_permissions m WHERE m.principal_id=?2 AND m.active=1
                  AND m.workspace_id=g.workspace_id AND m.project_id IS g.project_id AND m.action IN ('role.assign','role.edit'))
             ORDER BY g.principal_id,g.workspace_id,g.project_id,g.action,g.role_id",params![scope.0,scope.1])?;
        // Display-only projection; disabled accounts stay excluded from the runtime view.
        let provisioned = read_documents(&self.db,
            "WITH disabled_roles AS (
                SELECT a.id,a.principal_id,a.includes_projects,r.id AS role_id,r.name AS role_name,
                       r.workspace_id,r.project_id,r.kind,p.kind AS principal_kind
                FROM workbench_accounts w JOIN workspace_principals p ON p.id=w.principal_id
                JOIN workspace_role_assignments a ON a.principal_id=p.id
                JOIN workspace_roles r ON r.id=a.role_id
                WHERE w.active=0 AND a.revoked_at IS NULL AND r.archived_at IS NULL
                  AND (a.expires_at IS NULL OR a.expires_at>unixepoch())
             ), disabled_actions AS (
                SELECT r.*,a.action,a.object_kind,a.object_id FROM disabled_roles r
                JOIN workspace_role_actions a ON a.role_id=r.role_id
                WHERE r.principal_kind='person' OR a.action IN ('task.read','task.list','task.evidence.read')
             ), reserved AS (
                SELECT id,principal_id,workspace_id,project_id,action,object_kind,object_id,role_id,role_name
                FROM workspace_role_permission_projection WHERE activated=0
                UNION ALL
                SELECT id,principal_id,workspace_id,project_id,action,object_kind,object_id,role_id,role_name
                FROM disabled_actions WHERE action<>'project.read' OR project_id IS NOT NULL
                UNION ALL
                SELECT a.id,a.principal_id,a.workspace_id,p.id,a.action,a.object_kind,
                       CASE WHEN a.object_kind='project' THEN p.id ELSE a.object_id END,a.role_id,a.role_name
                FROM disabled_actions a JOIN workspace_action_catalog c ON c.action=a.action AND c.inherited=1
                JOIN workspace_projects p ON p.workspace_id=a.workspace_id AND p.status='active'
                WHERE a.includes_projects=1 AND a.project_id IS NULL AND a.kind='custom'
             )
             SELECT json_object('principal_id',g.principal_id,'action',g.action,'workspace_id',g.workspace_id,
              'project_id',g.project_id,'object_kind',g.object_kind,'object_id',g.object_id,
              'role_id',g.role_id,'role_name',g.role_name,'assignment_id',g.id)
             FROM reserved g WHERE ?1 OR g.principal_id=?2 OR EXISTS(
                SELECT 1 FROM effective_workspace_permissions m WHERE m.principal_id=?2 AND m.active=1
                  AND m.workspace_id=g.workspace_id AND m.project_id IS g.project_id AND m.action IN ('role.assign','role.edit'))
             ORDER BY g.principal_id,g.workspace_id,g.project_id,g.action,g.role_id",params![scope.0,scope.1])?;
        let history = if actor.superadministrator {
            read_documents(
                &self.db,
                "SELECT json_object('id',id,'actor',principal_id,'at',at,'event',event,
              'subject',subject,'reason',reason,'previous',previous,'current',current)
              FROM workspace_role_history ORDER BY id DESC LIMIT 100",
                [],
            )?
        } else {
            Vec::new()
        };
        Ok(
            json!({"authority":if authority {"roles"} else {"shadow"},"actor":actor.principal_id,
            "platform_manager":actor.superadministrator,"roles":roles,"assignments":assignments,"users":users,
            "effective_permissions":effective,"provisioned_permissions":provisioned,"catalog":permissions,"history":history,"editable_scopes":editable_scopes}),
        )
    }

    pub(crate) fn change_role_access(
        &mut self,
        actor: &AccountIdentity,
        input: RoleChange,
        now: i64,
    ) -> Result<Value, Error> {
        if !super::valid_text(&input.reason, 500) {
            return Err(Error::BadRequest("role change reason required"));
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if super::workspace_memberships::is_authoritative(&tx)? {
            return Err(Error::Conflict("old project role writes are closed"));
        }
        if !role_authority(&tx)? {
            return Err(Error::Conflict("role model is in shadow mode"));
        }
        let previous = permission_sources(&tx, None)?;
        let affected_before = permission_sources(&tx, Some(&input.change))?;
        super::workspace_delegation::note_role_losses(&tx, now)?;
        let revision: i64 = tx.query_row(
            "SELECT coalesce(max(id),0) FROM workspace_role_history",
            [],
            |r| r.get(0),
        )?;
        let publication_before = match (&input.change, &input.preview) {
            (Change::SaveRole { id, .. }, Some(_)) => Some(published_role_snapshot(&tx, id)?),
            _ => None,
        };
        let changed = access_action(&tx, actor, &input.change, now)?;
        let current = permission_sources(&tx, None)?;
        let affected_after = permission_sources(&tx, Some(&input.change))?;
        let added: Vec<_> = current
            .keys()
            .filter(|key| covering_sources(&previous, key).is_empty())
            .collect();
        let removed: Vec<_> = previous
            .keys()
            .filter(|key| covering_sources(&current, key).is_empty())
            .collect();
        let relevant: std::collections::BTreeSet<_> =
            previous.keys().chain(current.keys()).collect();
        let retained: Vec<_> = relevant
            .into_iter()
            .filter_map(|key| {
                if !touches(&affected_before, key) && !touches(&affected_after, key) {
                    return None;
                }
                if covering_sources(&previous, key).is_empty() {
                    return None;
                }
                let sources = covering_sources(&current, key);
                (!sources.is_empty()).then(|| json!({"permission":key,"sources":sources}))
            })
            .collect();
        let result = json!({"change":changed,"added":added,"retained":retained,"removed":removed});
        let fingerprint = crate::evidence::digest(&serde_json::to_vec(&(
            &actor.principal_id,
            revision,
            &input.change,
            &input.reason,
            &result,
        ))?);
        let Some(proof) = input.preview else {
            tx.rollback()?;
            return Ok(json!({"preview":fingerprint,"impact":result}));
        };
        if proof != fingerprint && changed["unchanged"] != true {
            return Err(Error::Conflict(
                "role change preview is stale; review the change again",
            ));
        }
        if changed["unchanged"] != true {
            super::workspace_delegation::note_role_losses(&tx, now)?;
            let mut history_before = json!(removed);
            let mut history_after = result.clone();
            if let (Some(before), Change::SaveRole { id, .. }) = (publication_before, &input.change)
            {
                history_before = json!({"role":before,"removed":removed});
                history_after["role"] = published_role_snapshot(&tx, id)?;
            }
            tx.execute("INSERT INTO workspace_role_history(principal_id,at,event,subject,reason,previous,current)
               VALUES(?1,?2,'role.change',?3,?4,?5,?6)",
               params![actor.principal_id,now,serde_json::to_string(&input.change)?,input.reason,
                   history_before.to_string(),history_after.to_string()])?;
        }
        tx.commit()?;
        Ok(json!({"applied":true,"impact":result}))
    }

    pub(crate) fn inspect_workspace_role_migration(&mut self, now: i64) -> Result<Value, Error> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let is_shadow: bool = tx.query_row(
            "SELECT mode='shadow' FROM workspace_role_authority WHERE singleton=1",
            [],
            |row| row.get(0),
        )?;
        if !is_shadow {
            return Err(Error::Conflict("role authority has already been switched"));
        }
        refresh_legacy_roles(&tx, now)?;
        let report = compare(&tx, self.workspace_product_session)?;
        record_authority_migration(
            &tx,
            now,
            "authority.shadow",
            "Compare legacy and role decision inputs",
            "shadow",
            &report,
        )?;
        tx.commit()?;
        Ok(report)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migration_preserves_dormant_grants_without_silently_dropping_legacy_ingress() {
        let fixture = tempfile::tempdir().unwrap();
        let mut store = Store::open(
            &fixture.path().join("db.sqlite"),
            fixture.path().join("evidence"),
        )
        .unwrap();
        let now = crate::unix_seconds().unwrap();
        store.ensure_workbench_superadmin(now).unwrap();
        store.set_workspace_product_session(true);
        store.db.execute_batch("
            UPDATE workbench_accounts SET password_salt=X'01',password_hash=X'01',password_rounds=1 WHERE superadministrator=1;
            INSERT INTO workspaces(id,organization_id) VALUES('a','synthetic');
            INSERT INTO workspace_projects(workspace_id,id) VALUES('a','refund');
            INSERT INTO workspace_principals(id,kind) VALUES('disabled','person'),('member','person');
            INSERT INTO workbench_accounts(username,principal_id,display_name,created_at,active,password_salt,password_hash,password_rounds)
              VALUES('disabled','disabled','Disabled',1,0,X'01',X'01',1);
            INSERT INTO workspace_permissions(principal_id,workspace_id,project_id,object_kind,object_id,action,granted_at)
              VALUES('disabled','a','refund','project','refund','project.read',1);
            INSERT INTO workspace_mcp_grants(id,principal_id,client_id,workspace_id,project_id,expires_at) VALUES
              ('unissued','member','client','a','refund',unixepoch()+3600),
              ('issued','member','client','a','refund',unixepoch()+3600);
            INSERT INTO workspace_mcp_grant_actions VALUES ('unissued','task.read'),('issued','task.read');
            INSERT INTO workspace_identities(channel,issuer,tenant,subject,principal_id) VALUES
              ('dingtalk','application','org','disabled','disabled'),('mcp_user','issuer','org','member','member'),
              ('workbench','issuer','org','disabled','disabled');
            INSERT INTO workspace_dingtalk_bridges(token_sha256,app_id,corp_id,expires_at)
              VALUES('fixture','application','org',unixepoch()+3600);
            INSERT INTO workspace_dingtalk_conversations(app_id,corp_id,conversation_id,workspace_id,project_id)
              VALUES('application','org','test','a','refund');
            INSERT INTO workspace_access_tokens(token_sha256,channel,issuer,tenant,subject,audience,client_id,grant_id,expires_at)
              VALUES('issued-fixture','mcp_user','issuer','org','member','abts-mcp-workspace-local','client','issued',unixepoch()+3600),
                    ('workbench-fixture','workbench','issuer','org','disabled','abts-workbench-local',NULL,NULL,unixepoch()+3600);
        ").unwrap();
        let shadow = store.inspect_workspace_role_migration(now).unwrap();
        assert_eq!(shadow["equivalent"], false);
        assert_eq!(shadow["differences"].as_array().unwrap().len(), 5);
        assert_eq!(
            shadow["pending_legacy_delegations"][0]["grant_id"],
            "issued"
        );
        assert_eq!(
            shadow["unconnected_legacy_delegation_history"][0]["grant_id"],
            "unissued"
        );
        assert!(matches!(
            store.switch_role_access(now),
            Err(Error::Conflict(_))
        ));
        store
            .db
            .execute_batch(
                "
            UPDATE workspace_dingtalk_bridges SET active=0;
            UPDATE workspace_mcp_grants SET revoked_at=unixepoch() WHERE id='issued';
        ",
            )
            .unwrap();
        let shadow = store.inspect_workspace_role_migration(now).unwrap();
        assert_eq!(shadow["equivalent"], true);
        assert_eq!(
            shadow["dormant_legacy_permissions"][0]["stored_assignment"],
            1
        );
        store.set_workspace_product_session(false);
        assert_eq!(
            store.inspect_workspace_role_migration(now).unwrap()["equivalent"],
            false
        );
        store.set_workspace_product_session(true);
        store.switch_role_access(now).unwrap();
        assert!(role_authority(&store.db).unwrap());
        let status: (Option<i64>, Option<i64>, Option<i64>, i64) = store.db.query_row(
            "SELECT s.connected_at,s.invalidated_at,g.revoked_at,
                (SELECT count(*) FROM workspace_access_tokens WHERE grant_id=g.id)
             FROM workspace_mcp_grants g JOIN workspace_mcp_connections s ON s.grant_id=g.id WHERE g.id='unissued'",
            [], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))
        ).unwrap();
        assert_eq!(status, (None, Some(now), None, 0));
        let active: i64 = store.db.query_row(
            "SELECT count(*) FROM effective_workspace_permissions WHERE principal_id='disabled'", [], |r|r.get(0)
        ).unwrap();
        assert_eq!(active, 0);
        store
            .db
            .execute(
                "UPDATE workbench_accounts SET active=1 WHERE principal_id='disabled'",
                [],
            )
            .unwrap();
        let restored: i64 = store.db.query_row(
            "SELECT count(*) FROM effective_workspace_permissions WHERE principal_id='disabled' AND workspace_id='a' AND project_id='refund'",
             [], |r|r.get(0)
        ).unwrap();
        assert_eq!(restored, 5);
    }

    #[test]
    fn disabled_permissions_are_display_only_and_scoped_to_current_assignments() {
        let fixture = tempfile::tempdir().unwrap();
        let store = Store::open(
            &fixture.path().join("db.sqlite"),
            fixture.path().join("evidence"),
        )
        .unwrap();
        store.db.execute_batch("
            UPDATE workspace_role_authority SET mode='roles';
            INSERT INTO workspaces(id,organization_id) VALUES('a','synthetic'),('b','synthetic');
            INSERT INTO workspace_projects(workspace_id,id) VALUES('a','refund'),('b','refund');
            INSERT INTO workspace_principals(id,kind) VALUES
              ('manager','person'),('disabled','person'),('pending','person');
            INSERT INTO workbench_accounts(username,principal_id,display_name,created_at,active)
              VALUES('disabled','disabled','Disabled',1,0),('pending','pending','Pending',1,1);
            INSERT INTO workspace_roles(id,name,workspace_id,project_id,kind) VALUES
              ('manager-a','Manager A','a',NULL,'custom'),
              ('read-a','Reader A','a',NULL,'custom'),
              ('read-b','Reader B','b','refund','custom'),
              ('ended','Ended','a',NULL,'custom'),('revoked','Revoked','a',NULL,'custom');
            INSERT INTO workspace_role_actions VALUES
              ('manager-a','role.assign','workspace','a'),
              ('read-a','task.read','task','*'),
              ('read-b','task.read','task','*'),
              ('ended','task.read','task','*'),('revoked','task.read','task','*');
            INSERT INTO workspace_role_assignments(role_id,principal_id,includes_projects,assigned_at,expires_at,revoked_at) VALUES
              ('manager-a','manager',0,1,NULL,NULL),
              ('read-a','disabled',1,1,NULL,NULL),
              ('read-b','disabled',0,1,NULL,NULL),
              ('ended','disabled',0,1,2,NULL),('revoked','disabled',0,1,NULL,2),
              ('read-a','pending',0,1,NULL,NULL);
        ").unwrap();
        let mut actor = AccountIdentity {
            username: "manager".into(),
            display_name: "Manager".into(),
            principal_id: "manager".into(),
            administrator: false,
            superadministrator: false,
            password_change_required: false,
            verified_email: None,
        };
        let scoped = store.role_access(&actor).unwrap();
        let reserved = scoped["provisioned_permissions"].as_array().unwrap();
        assert_eq!(reserved.len(), 2);
        assert!(
            reserved
                .iter()
                .all(|row| row["role_id"] == "read-a" && row["project_id"].is_null())
        );
        assert!(reserved.iter().any(|row| row["principal_id"] == "disabled"));
        assert!(reserved.iter().any(|row| row["principal_id"] == "pending"));
        actor.superadministrator = true;
        let all = store.role_access(&actor).unwrap();
        let reserved = all["provisioned_permissions"].as_array().unwrap();
        assert_eq!(reserved.len(), 4);
        assert!(
            reserved
                .iter()
                .any(|row| row["role_id"] == "read-a" && row["project_id"] == "refund")
        );
        assert!(
            reserved
                .iter()
                .any(|row| row["role_id"] == "read-b" && row["workspace_id"] == "b")
        );
        assert!(
            all["effective_permissions"]
                .as_array()
                .unwrap()
                .iter()
                .all(|row| row["principal_id"] == "manager")
        );
        let runtime_count: i64 = store.db.query_row(
            "SELECT count(*) FROM effective_workspace_permissions WHERE principal_id IN ('disabled','pending')",
            [], |row| row.get(0)
        ).unwrap();
        assert_eq!(runtime_count, 0);
    }

    #[test]
    fn publishing_checks_each_recoverable_inheritance_commitment_without_mutating_denials() {
        for state in ["active", "disabled", "pending", "principal_disabled"] {
            verify_publication_boundary(state, true);
        }
    }

    #[test]
    fn publishing_ignores_revoked_or_expired_inheritance_commitments() {
        for state in ["revoked", "expired"] {
            verify_publication_boundary(state, false);
        }
    }

    fn verify_publication_boundary(state: &str, rejected: bool) {
        let fixture = tempfile::tempdir().unwrap();
        let mut store = Store::open(
            &fixture.path().join("db.sqlite"),
            fixture.path().join("evidence"),
        )
        .unwrap();
        let now: i64 = store
            .db
            .query_row("SELECT unixepoch()", [], |r| r.get(0))
            .unwrap();
        store.db.execute_batch("
            UPDATE workspace_role_authority SET mode='roles';
            INSERT INTO workspaces(id,organization_id) VALUES('owned-space','synthetic');
            INSERT INTO workspace_projects(workspace_id,id) VALUES('owned-space','current-project');
            INSERT INTO workspace_principals(id,kind) VALUES('publisher','person'),('member','person');
            INSERT INTO workbench_accounts(username,principal_id,display_name,created_at,password_salt,password_hash,password_rounds)
              VALUES('member','member','Member',1,X'01',X'01',1);
            INSERT INTO workspace_roles(id,name,workspace_id,kind) VALUES
              ('issuer','Publisher','owned-space','custom'),('shared','Shared role','owned-space','custom');
            INSERT INTO workspace_role_actions VALUES
              ('issuer','role.edit','workspace','owned-space'),
              ('issuer','task.create','workspace','owned-space'),
              ('issuer','task.read','task','*'),
              ('shared','task.create','workspace','owned-space');
            INSERT INTO workspace_role_assignments(role_id,principal_id,includes_projects,assigned_at)
              VALUES('issuer','publisher',0,1),('shared','member',0,1);
            INSERT INTO workspace_mcp_grants(id,principal_id,client_id,workspace_id,expires_at)
              VALUES('member-delegation','member','synthetic-client','owned-space',unixepoch()+3600);
            INSERT INTO workspace_mcp_grant_actions VALUES('member-delegation','task.create');
            INSERT INTO workspace_mcp_approved_objects(grant_id,action,object_kind,object_id)
              VALUES('member-delegation','task.create','workspace','owned-space');
        ").unwrap();
        let actor = AccountIdentity {
            username: "publisher".into(),
            display_name: "Publisher".into(),
            principal_id: "publisher".into(),
            administrator: false,
            superadministrator: false,
            password_change_required: false,
            verified_email: None,
        };
        let request = |preview| RoleChange {
            reason: "Verify delegated footprint".into(),
            preview,
            change: Change::SaveRole {
                id: "shared".into(),
                name: "Shared role".into(),
                description: "".into(),
                workspace_id: Some("owned-space".into()),
                project_id: None,
                expected_version: Some(1),
                actions: vec!["task.create".into(), "task.read".into()],
            },
        };
        let prior_preview = store
            .change_role_access(&actor, request(None), now)
            .unwrap();
        store
            .db
            .execute(
                "UPDATE workspace_role_assignments SET includes_projects=1 WHERE role_id='shared'",
                [],
            )
            .unwrap();
        let statement = match state {
            "active" => "SELECT 1",
            "disabled" => "UPDATE workbench_accounts SET active=0 WHERE principal_id='member'",
            "pending" => {
                "UPDATE workbench_accounts SET password_salt=NULL,password_hash=NULL,password_rounds=NULL WHERE principal_id='member'"
            }
            "principal_disabled" => "UPDATE workspace_principals SET active=0 WHERE id='member'",
            "revoked" => {
                "UPDATE workspace_role_assignments SET revoked_at=1 WHERE role_id='shared'"
            }
            "expired" => {
                "UPDATE workspace_role_assignments SET expires_at=unixepoch() WHERE role_id='shared'"
            }
            _ => unreachable!(),
        };
        store.db.execute_batch(statement).unwrap();
        let before_actions = role_actions(&store.db, "shared").unwrap();
        let before = serde_json::to_value(
            permission_sources(&store.db, None)
                .unwrap()
                .into_iter()
                .collect::<Vec<_>>(),
        )
        .unwrap();
        let before_mcp = read_documents(
            &store.db,
            "SELECT json_array(g.version,g.revoked_at,a.action,a.object_id,a.lost_at,a.loss_reason)
             FROM workspace_mcp_grants g JOIN workspace_mcp_approved_objects a ON a.grant_id=g.id",
            [],
        )
        .unwrap();
        if !rejected {
            let preview = store
                .change_role_access(&actor, request(None), now)
                .unwrap();
            store
                .change_role_access(
                    &actor,
                    request(preview["preview"].as_str().map(str::to_owned)),
                    now,
                )
                .unwrap();
            assert_eq!(role(&store.db, "shared").unwrap().version, 2, "{state}");
            return;
        }
        assert!(
            matches!(
                store.change_role_access(&actor, request(None), now),
                Err(Error::Forbidden(_))
            ),
            "{state}"
        );
        let result = store.change_role_access(
            &actor,
            request(prior_preview["preview"].as_str().map(str::to_owned)),
            now,
        );
        assert!(matches!(result, Err(Error::Forbidden(_))), "{state}");
        assert_eq!(role(&store.db, "shared").unwrap().version, 1);
        assert_eq!(role_actions(&store.db, "shared").unwrap(), before_actions);
        assert_eq!(
            serde_json::to_value(
                permission_sources(&store.db, None)
                    .unwrap()
                    .into_iter()
                    .collect::<Vec<_>>()
            )
            .unwrap(),
            before
        );
        assert_eq!(read_documents(&store.db,
            "SELECT json_array(g.version,g.revoked_at,a.action,a.object_id,a.lost_at,a.loss_reason)
             FROM workspace_mcp_grants g JOIN workspace_mcp_approved_objects a ON a.grant_id=g.id",[]).unwrap(),before_mcp);
        assert_eq!(
            store
                .db
                .query_row("SELECT count(*) FROM workspace_role_history", [], |r| r
                    .get::<_, i64>(0))
                .unwrap(),
            0
        );
    }
}
