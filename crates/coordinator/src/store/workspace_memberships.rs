use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{
    Store, valid_text, workbench_accounts::AccountIdentity,
    workspace_auth::require_workspace_permission,
};
use crate::{evidence::digest, model::Error};

const CONFLICT: Error = Error::Conflict("membership, preview or migration source changed");
const FORBIDDEN: Error = Error::Forbidden("membership management is outside the current authority");
const DIRECTORY: i64 = 1;

pub(crate) fn is_authoritative(db: &Connection) -> Result<bool, Error> {
    Ok(db.query_row(
        "SELECT mode='members' FROM workspace_membership_authority",
        [],
        |r| r.get(0),
    )?)
}
fn documents(
    db: &Connection,
    query: &str,
    arguments: impl rusqlite::Params,
) -> Result<Vec<Value>, Error> {
    let mut stmt = db.prepare(query)?;
    let mut rows = stmt.query(arguments)?;
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        out.push(serde_json::from_str(&row.get::<_, String>(0)?)?);
    }
    Ok(out)
}
fn scope_write(
    db: &Connection,
    actor: &AccountIdentity,
    workspace: &str,
    action: &str,
    first: bool,
) -> Result<(), Error> {
    if is_authoritative(db)? {
        if first && actor.administrator {
            return Ok(());
        }
        require_workspace_permission(
            db,
            &actor.principal_id,
            action,
            workspace,
            None,
            "workspace",
            workspace,
        )
    } else if actor.superadministrator {
        Ok(())
    } else {
        require_workspace_permission(
            db,
            &actor.principal_id,
            "role.assign",
            workspace,
            None,
            "workspace",
            workspace,
        )
    }
}
fn is_available(db: &Connection, principal: &str) -> Result<bool, Error> {
    Ok(db.query_row("SELECT EXISTS(SELECT 1 FROM workbench_accounts w JOIN workspace_principals p ON p.id=w.principal_id
       WHERE p.id=?1 AND p.active=1 AND p.kind='person' AND w.active=1 AND w.password_hash IS NOT NULL)",[principal],|r|r.get(0))?)
}
pub(super) fn first_admin_available(db: &Connection, workspace: &str) -> Result<bool, Error> {
    Ok(db.query_row("SELECT EXISTS(SELECT 1 FROM workspaces w WHERE w.id=?1 AND w.status='active')
       AND NOT EXISTS(SELECT 1 FROM workspace_management_appointments a
        JOIN workspace_memberships m ON m.id=a.membership_id AND m.removed_at IS NULL
        JOIN workbench_accounts w ON w.principal_id=m.principal_id AND w.active=1 AND w.password_hash IS NOT NULL
        JOIN workspace_principals p ON p.id=m.principal_id AND p.active=1 AND p.kind='person'
        WHERE m.workspace_id=?1 AND a.ended_at IS NULL)",[workspace],|r|r.get(0))?)
}

pub(super) fn can_manage_members(db: &Connection, actor: &AccountIdentity, workspace: &str) -> bool {
    scope_write(db, actor, workspace, "workspace.member.manage", false).is_ok()
}

pub(super) fn bootstrap_space_admin(
    db: &Connection,
    space: &str,
    principal: &str,
    actor: &str,
    reason: &str,
    now: i64,
) -> Result<(), Error> {
    if !is_available(db, principal)? {
        return Err(Error::Conflict(
            "first workspace administrator must be available",
        ));
    }
    db.execute("INSERT INTO workspace_memberships(workspace_id,principal_id,base_role,joined_at,changed_by)
       VALUES(?1,?2,'guest',?3,?4)",params![space,principal,now,actor])?;
    let id = db.last_insert_rowid();
    db.execute("INSERT INTO workspace_management_appointments(membership_id,appointed_by,appointed_at) VALUES(?1,?2,?3)",params![id,actor,now])?;
    let result = snapshot_member(db, id)?;
    let key = format!("bootstrap:{space}");
    db.execute("INSERT INTO workspace_membership_events(actor_id,request_key,input_sha256,action,workspace_id,at,reason,before,result)
       VALUES(?1,?2,?3,'space.admin.bootstrap',?4,?5,?6,'null',?7)",
       params![actor,key,digest(result.to_string().as_bytes()),space,now,reason,result.to_string()])?;
    Ok(())
}
fn protect_space(db: &Connection, workspace: &str, member: i64) -> Result<(), Error> {
    let other:bool=db.query_row("SELECT EXISTS(SELECT 1 FROM workspace_management_appointments a
       JOIN workspace_memberships m ON m.id=a.membership_id AND m.removed_at IS NULL
       JOIN workbench_accounts w ON w.principal_id=m.principal_id AND w.active=1 AND w.password_hash IS NOT NULL
       JOIN workspace_principals p ON p.id=w.principal_id AND p.active=1
       WHERE m.workspace_id=?1 AND m.id<>?2 AND a.ended_at IS NULL)",params![workspace,member],|r|r.get(0))?;
    if !other {
        return Err(Error::Conflict(
            "a workspace must keep an available administrator",
        ));
    }
    Ok(())
}
pub(super) fn guard_account_disablement(db: &Connection, principal: &str) -> Result<(), Error> {
    if !is_authoritative(db)? || !is_available(db, principal)? {
        return Ok(());
    }
    let mut stmt = db.prepare(
        "SELECT m.id,m.workspace_id FROM workspace_memberships m
       JOIN workspace_management_appointments a ON a.membership_id=m.id AND a.ended_at IS NULL
       JOIN workspaces w ON w.id=m.workspace_id AND w.status='active'
       WHERE m.principal_id=?1 AND m.removed_at IS NULL",
    )?;
    let rows = stmt.query_map([principal], |r| {
        Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
    })?;
    for row in rows {
        let (id, space) = row?;
        protect_space(db, &space, id)?;
    }
    Ok(())
}
fn current_member(db: &Connection, id: i64) -> Result<(String, String, i64, bool), Error> {
    db.query_row("SELECT m.workspace_id,m.principal_id,m.version,EXISTS(SELECT 1 FROM workspace_management_appointments a
        WHERE a.membership_id=m.id AND a.ended_at IS NULL) FROM workspace_memberships m WHERE m.id=?1 AND m.removed_at IS NULL",
       [id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).optional()?.ok_or(Error::NotFound)
}
fn require_member_owner(db: &Connection, principal: &str) -> Result<(), Error> {
    let valid:bool=db.query_row("SELECT EXISTS(SELECT 1 FROM workspace_principals p WHERE p.id=?1 AND p.kind='person' AND p.active=1
       AND (EXISTS(SELECT 1 FROM workbench_accounts w WHERE w.principal_id=p.id)
        OR EXISTS(SELECT 1 FROM workspace_identities i WHERE i.principal_id=p.id AND i.active=1 AND i.channel='dingtalk')))",[principal],|r|r.get(0))?;
    if !valid {
        return Err(Error::NotFound);
    }
    Ok(())
}
fn base_role(value: &str) -> Result<(), Error> {
    if !matches!(value, "guest" | "reader" | "editor") {
        return Err(Error::BadRequest("unknown base role"));
    }
    Ok(())
}
fn snapshot_member(db: &Connection, id: i64) -> Result<Value, Error> {
    Ok(documents(db,
      "SELECT json_object('id',m.id,'workspace_id',m.workspace_id,'principal_id',m.principal_id,'base_role',m.base_role,
        'version',m.version,'joined_at',m.joined_at,'removed_at',m.removed_at,'name',coalesce(w.display_name,m.principal_id),'username',w.username,'email',w.verified_email,
        'account_state',CASE WHEN w.deleted_at IS NOT NULL THEN 'deleted' WHEN w.principal_id IS NULL THEN 'channel_only'
          WHEN w.active=0 OR p.active=0 THEN 'disabled' WHEN w.password_hash IS NULL THEN 'pending' ELSE 'active' END,
        'state',CASE WHEN m.removed_at IS NOT NULL THEN 'removed' WHEN w.active=0 OR p.active=0 THEN 'disabled'
          WHEN w.principal_id IS NULL THEN 'channel_only' WHEN w.password_hash IS NULL THEN 'pending' ELSE 'active' END,
        'space_admin',EXISTS(SELECT 1 FROM workspace_management_appointments a
          WHERE a.membership_id=m.id AND a.ended_at IS NULL))
       FROM workspace_memberships m JOIN workspace_principals p ON p.id=m.principal_id
       LEFT JOIN workbench_accounts w ON w.principal_id=m.principal_id WHERE m.id=?1",
      [id])?.pop().ok_or(Error::NotFound)?)
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct MembershipChange {
    request_key: String,
    reason: String,
    change: MemberOperation,
}
#[derive(Deserialize, Serialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
enum MemberOperation {
    Add {
        workspace_id: String,
        principal_id: String,
        base_role: String,
    },
    Role {
        id: i64,
        version: i64,
        base_role: String,
    },
    Remove {
        id: i64,
        version: i64,
    },
    FirstSpaceAdmin {
        workspace_id: String,
        principal_id: String,
        expected_membership_version: Option<i64>,
    },
    SpaceAdmin {
        id: i64,
        version: i64,
        appointed: bool,
    },
    PlatformAdmin {
        principal_id: String,
        expected_id: Option<i64>,
        appointed: bool,
    },
}
fn apply_change(
    db: &Connection,
    actor: &AccountIdentity,
    change: &MemberOperation,
    now: i64,
) -> Result<(&'static str, Option<String>, Value, Value), Error> {
    match change {
        MemberOperation::Add {
            workspace_id,
            principal_id,
            base_role: role,
        } => {
            base_role(role)?;
            scope_write(db, actor, workspace_id, "workspace.member.manage", false)?;
            require_member_owner(db, principal_id)?;
            if !super::workspace_auth::scope_exists(db, workspace_id, None)? {
                return Err(Error::NotFound);
            }
            if let Some(id)=db.query_row("SELECT id FROM workspace_memberships WHERE workspace_id=?1 AND principal_id=?2 AND removed_at IS NULL",
                params![workspace_id,principal_id],|r|r.get::<_,i64>(0)).optional()? {
                let old=snapshot_member(db,id)?;
                if old["base_role"]!=*role {return Err(CONFLICT);}
                return Ok(("member.add",Some(workspace_id.clone()),old.clone(),old));
            }
            db.execute("INSERT INTO workspace_memberships(workspace_id,principal_id,base_role,joined_at,changed_by)
                 VALUES(?1,?2,?3,?4,?5)",params![workspace_id,principal_id,role,now,actor.principal_id])?;
            Ok((
                "member.add",
                Some(workspace_id.clone()),
                Value::Null,
                snapshot_member(db, db.last_insert_rowid())?,
            ))
        }
        MemberOperation::FirstSpaceAdmin {
            workspace_id,
            principal_id,
            expected_membership_version,
        } => {
            if !actor.administrator || !is_authoritative(db)? {
                return Err(FORBIDDEN);
            }
            if !first_admin_available(db, workspace_id)? {
                return Err(Error::Conflict("first administrator requires an active workspace without an available administrator"));
            }
            if !is_available(db, principal_id)? {
                return Err(Error::Conflict("first workspace administrator must be available"));
            }
            let existing: Option<(i64, i64)> = db.query_row(
                "SELECT id,version FROM workspace_memberships
                 WHERE workspace_id=?1 AND principal_id=?2 AND removed_at IS NULL",
                params![workspace_id,principal_id],|r|Ok((r.get(0)?,r.get(1)?)),
            ).optional()?;
            if existing.map(|(_,version)|version) != *expected_membership_version {
                return Err(CONFLICT);
            }
            let (id, before) = if let Some((id, _)) = existing {
                let before=snapshot_member(db,id)?;
                db.execute("UPDATE workspace_memberships SET version=version+1,changed_by=?2 WHERE id=?1",
                    params![id,actor.principal_id])?;
                (id,before)
            } else {
                db.execute("INSERT INTO workspace_memberships(workspace_id,principal_id,base_role,joined_at,changed_by)
                    VALUES(?1,?2,'guest',?3,?4)",params![workspace_id,principal_id,now,actor.principal_id])?;
                (db.last_insert_rowid(),Value::Null)
            };
            db.execute("INSERT INTO workspace_management_appointments(membership_id,appointed_by,appointed_at) VALUES(?1,?2,?3)",
                params![id,actor.principal_id,now])?;
            Ok(("space.admin.first",Some(workspace_id.clone()),before,snapshot_member(db,id)?))
        }
        MemberOperation::Role { id, version, .. }
        | MemberOperation::Remove { id, version }
        | MemberOperation::SpaceAdmin { id, version, .. } => {
            let (workspace, principal, current, admin) = current_member(db, *id)?;
            if current != *version {
                return Err(CONFLICT);
            }
            let before = snapshot_member(db, *id)?;
            let action = match change {
                MemberOperation::Role {
                    base_role: role, ..
                } => {
                    scope_write(db, actor, &workspace, "workspace.member.manage", false)?;
                    base_role(role)?;
                    db.execute("UPDATE workspace_memberships SET base_role=?2,version=version+1,changed_by=?3 WHERE id=?1",
                        params![id,role,actor.principal_id])?;
                    "member.role"
                }
                MemberOperation::Remove { .. } => {
                    scope_write(db, actor, &workspace, "workspace.member.manage", false)?;
                    if admin && is_authoritative(db)? && is_available(db, &principal)? {
                        protect_space(db, &workspace, *id)?;
                    }
                    db.execute("UPDATE workspace_management_appointments SET ended_at=?2 WHERE membership_id=?1 AND ended_at IS NULL",params![id,now])?;
                    db.execute("UPDATE workspace_memberships SET removed_at=?2,version=version+1,changed_by=?3 WHERE id=?1",
                        params![id,now,actor.principal_id])?;
                    if is_authoritative(db)? {
                        db.execute("UPDATE workspace_mcp_connections SET invalidated_at=?3 WHERE invalidated_at IS NULL AND grant_id IN
                           (SELECT id FROM workspace_mcp_grants WHERE principal_id=?1 AND workspace_id=?2)",
                           params![principal,workspace,now])?;
                        db.execute("UPDATE workspace_action_confirmations SET status='invalidated' WHERE status='pending' AND grant_id IN
                           (SELECT id FROM workspace_mcp_grants WHERE principal_id=?1 AND workspace_id=?2)",params![principal,workspace])?;
                    }
                    "member.remove"
                }
                MemberOperation::SpaceAdmin { appointed, .. } => {
                    let first=first_admin_available(db,&workspace)?;
                    scope_write(
                        db,
                        actor,
                        &workspace,
                        "workspace.admin.appoint",
                        first && *appointed,
                    )?;
                    if admin == *appointed {
                        return Ok(("space.admin", Some(workspace), before.clone(), before));
                    }
                    if *appointed {
                        if !is_available(db, &principal)? {
                            return Err(Error::Conflict("administrator must be available"));
                        }
                        db.execute("INSERT INTO workspace_management_appointments(membership_id,appointed_by,appointed_at) VALUES(?1,?2,?3)",
                            params![id,actor.principal_id,now])?;
                    } else {
                        if is_authoritative(db)? && is_available(db, &principal)? {
                            protect_space(db, &workspace, *id)?;
                        }
                        db.execute("UPDATE workspace_management_appointments SET ended_at=?2 WHERE membership_id=?1 AND ended_at IS NULL",params![id,now])?;
                    }
                    db.execute("UPDATE workspace_memberships SET version=version+1,changed_by=?2 WHERE id=?1",params![id,actor.principal_id])?;
                    "space.admin"
                }
                _ => unreachable!(),
            };
            Ok((action, Some(workspace), before, snapshot_member(db, *id)?))
        }
        MemberOperation::PlatformAdmin {
            principal_id,
            expected_id,
            appointed,
        } => {
            if !actor.superadministrator {
                return Err(FORBIDDEN);
            }
            require_member_owner(db, principal_id)?;
            if db.query_row(
                "SELECT superadministrator FROM workbench_accounts WHERE principal_id=?1",
                [principal_id],
                |r| r.get::<_, bool>(0),
            )? {
                return Err(Error::Forbidden(
                    "the protected administrator appointment is immutable",
                ));
            }
            let current=db.query_row("SELECT id FROM platform_management_appointments WHERE principal_id=?1 AND ended_at IS NULL",
                [principal_id],|r|r.get::<_,i64>(0)).optional()?;
            if current != *expected_id {
                return Err(CONFLICT);
            }
            if *appointed && current.is_none() {
                db.execute("INSERT INTO platform_management_appointments(principal_id,appointed_by,appointed_at) VALUES(?1,?2,?3)",
                    params![principal_id,actor.principal_id,now])?;
            } else if !*appointed {
                db.execute("UPDATE platform_management_appointments SET ended_at=?2 WHERE principal_id=?1 AND ended_at IS NULL",
                    params![principal_id,now])?;
            }
            let result=db.query_row("SELECT id FROM platform_management_appointments WHERE principal_id=?1 AND ended_at IS NULL",
                [principal_id],|r|r.get::<_,i64>(0)).optional()?;
            Ok((
                "platform.admin",
                None,
                json!({"principal_id":principal_id,"appointment_id":current}),
                json!({"principal_id":principal_id,"appointment_id":result}),
            ))
        }
    }
}

impl Store {
    pub(crate) fn preview_membership_change(
        &mut self,
        actor: &AccountIdentity,
        input: MembershipChange,
        now: i64,
    ) -> Result<Value, Error> {
        if !valid_text(&input.reason, 500) || !valid_text(&input.request_key, 128) {
            return Err(Error::BadRequest("reason and request key required"));
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (action, space, before, after) = apply_change(&tx, actor, &input.change, now)?;
        let role_actions = |data: &Value| -> Result<Vec<String>, Error> {
            let base = data["base_role"].as_str();
            let admin = data["space_admin"] == 1;
            if data["state"] == "removed" {
                return Ok(Vec::new());
            }
            let mut stmt = tx.prepare(
                "SELECT DISTINCT action FROM workspace_membership_role_actions
                 WHERE role=?1 OR (?2 AND role='space-admin') ORDER BY action",
            )?;
            Ok(stmt
                .query_map(params![base, admin], |r| r.get(0))?
                .collect::<Result<Vec<String>, _>>()?)
        };
        let prior = role_actions(&before)?;
        let updated = role_actions(&after)?;
        let added = updated
            .iter()
            .filter(|action| !prior.contains(action))
            .cloned()
            .collect::<Vec<_>>();
        let removed = prior
            .iter()
            .filter(|action| !updated.contains(action))
            .cloned()
            .collect::<Vec<_>>();
        tx.rollback()?;
        Ok(
            json!({"operation":action,"workspace_id":space,"before":before,"after":after,"added":added,"removed":removed}),
        )
    }
    pub(crate) fn workspace_membership_change(
        &mut self,
        actor: &AccountIdentity,
        input: MembershipChange,
        now: i64,
    ) -> Result<Value, Error> {
        if cfg!(feature = "access-recovery") {
            return Err(Error::Conflict(
                "membership writes are frozen in the recovery build",
            ));
        }

        if !valid_text(&input.reason, 500) || !valid_text(&input.request_key, 128) {
            return Err(Error::BadRequest("reason and request key required"));
        }
        let signature = digest(&serde_json::to_vec(&input)?);
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let existing=tx.query_row("SELECT input_sha256,result FROM workspace_membership_events WHERE actor_id=?1 AND request_key=?2",
            params![actor.principal_id,input.request_key],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?))).optional()?;
        if let Some((prior, result)) = existing {
            if prior != signature {
                return Err(CONFLICT);
            }
            return Ok(serde_json::from_str(&result)?);
        }
        let (action, space, prior, result) = apply_change(&tx, actor, &input.change, now)?;
        if is_authoritative(&tx)? {
            super::workspace_delegation::note_role_losses(&tx, now)?;
        }
        tx.execute("INSERT INTO workspace_membership_events(actor_id,request_key,input_sha256,action,workspace_id,at,reason,before,result)
            VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)",params![actor.principal_id,input.request_key,signature,action,space,now,
             input.reason,prior.to_string(),result.to_string()])?;
        tx.commit()?;
        Ok(result)
    }

    pub(crate) fn workspace_membership_directory(
        &self,
        actor: &AccountIdentity,
        workspace: Option<&str>,
    ) -> Result<Value, Error> {
        let authority = is_authoritative(&self.db)?;
        let catalog=documents(&self.db,"SELECT json_object('action',c.action,'name',c.name,'kind',c.object_kind,
           'platform',c.platform,'workspace',c.workspace,'project',c.project,'roles',
           (SELECT json_group_array(role) FROM workspace_membership_role_actions WHERE action=c.action))
           FROM workspace_action_catalog c ORDER BY c.action",[])?;
        let mut result = json!({"authority":if authority{"members"}else{"shadow"},"directory_version":DIRECTORY,"catalog":catalog,"platform_admin":actor.administrator});
        let Some(space) = workspace else {
            if actor.administrator {
                result["platform_appointments"]=json!(documents(&self.db,"SELECT json_object('id',a.id,'principal_id',a.principal_id,
                    'name',w.display_name,'ended_at',a.ended_at,'appointed_at',a.appointed_at) FROM platform_management_appointments a
                    JOIN workbench_accounts w ON w.principal_id=a.principal_id ORDER BY a.id DESC",[])?);
            }
            return Ok(result);
        };
        let manage=can_manage_members(&self.db,actor,space);
        let recovery=authority && actor.administrator && first_admin_available(&self.db,space)?;
        let can_read = manage
            || recovery
            || (super::workbench_accounts::browser_system_authority(&actor.principal_id)
                && self.db.query_row("SELECT EXISTS(SELECT 1 FROM workspaces WHERE id=?1)",[space],|row|row.get::<_,bool>(0))?)
            || require_workspace_permission(
                &self.db,
                &actor.principal_id,
                "workspace.read",
                space,
                None,
                "workspace",
                space,
            )
            .is_ok();
        if !can_read {
            return Err(FORBIDDEN);
        }
        let ids=self.db.prepare("SELECT m.id FROM workspace_memberships m WHERE m.workspace_id=?1
          AND (?2 OR m.principal_id=?3)
          AND NOT EXISTS(SELECT 1 FROM workbench_accounts a WHERE a.principal_id=m.principal_id AND a.superadministrator=1)
          ORDER BY m.id")?
            .query_map(params![space,manage||recovery,actor.principal_id],|r|r.get::<_,i64>(0))?.collect::<Result<Vec<_>,_>>()?;
        let mut members = ids.into_iter().map(|id| snapshot_member(&self.db,id)).collect::<Result<Vec<_>,_>>()?;
        if manage || recovery || actor.superadministrator {
            members.extend(documents(&self.db,"SELECT json_object('id','system:'||w.id,'workspace_id',w.id,
                'principal_id',a.principal_id,'base_role','editor','space_admin',1,'system_identity',1,'name',a.display_name,
                'username',a.username,'email',a.verified_email,
                'account_state',CASE WHEN a.password_hash IS NULL THEN 'pending' ELSE 'active' END,
                'state',CASE WHEN a.password_hash IS NULL THEN 'pending' ELSE 'active' END,
                'joined_at',max(w.created_at,a.created_at))
              FROM workspaces w JOIN workbench_accounts a ON a.superadministrator=1
              JOIN workspace_principals p ON p.id=a.principal_id AND p.kind='person' AND p.active=1 WHERE w.id=?1",[space])?);
        }
        let users = if manage {
            documents(&self.db,"SELECT json_object('principal_id',principal_id,'name',display_name,'username',username,
          'email',verified_email,'state',CASE WHEN active=0 THEN 'disabled' WHEN password_hash IS NULL THEN 'pending' ELSE 'active' END)
          FROM workbench_accounts WHERE deleted_at IS NULL ORDER BY display_name,username",[])?
        } else {
            Vec::new()
        };
        let history = if manage || recovery {
            documents(&self.db,"SELECT json_object('at',at,'actor',actor_id,'action',action,'reason',reason,
          'before',json(before),'result',json(result)) FROM workspace_membership_events WHERE workspace_id=?1 ORDER BY id DESC LIMIT 100",[space])?
        } else {
            Vec::new()
        };
        result["workspace_id"] = json!(space);
        result["members"] = json!(members);
        result["users"] = json!(users);
        result["history"] = json!(history);
        result["manage"] = json!(manage);
        result["administrator_recovery"] = json!(recovery);
        Ok(result)
    }
}
type Permission = (
    String,
    Option<String>,
    Option<String>,
    String,
    String,
    String,
);

#[derive(Deserialize)]
pub(crate) struct MembershipDecision {
    pub(crate) snapshot_sha256: String,
    pub(crate) difference_sha256: String,
    pub(crate) reason: String,
}
#[derive(Deserialize)]
pub(crate) struct MembershipSwitch {
    pub(crate) snapshot_sha256: String,
}

const V2_RECOVERY:&str="
  WITH source AS (
    SELECT a.id,a.principal_id,a.includes_projects,a.role_id,r.workspace_id,r.project_id,r.kind
    FROM workspace_role_assignments a JOIN workspace_roles r ON r.id=a.role_id AND r.archived_at IS NULL
    JOIN workbench_accounts w ON w.principal_id=a.principal_id AND (w.active=0 OR w.password_hash IS NULL)
    JOIN workspace_principals p ON p.id=a.principal_id AND p.active=1 AND p.kind='person'
    WHERE a.revoked_at IS NULL AND (a.expires_at IS NULL OR a.expires_at>unixepoch())
  )
  SELECT s.principal_id,s.workspace_id,s.project_id,a.action,a.object_kind,a.object_id
  FROM source s JOIN workspace_role_actions a ON a.role_id=s.role_id
  WHERE a.action<>'project.read' OR s.project_id IS NOT NULL
  UNION
  SELECT s.principal_id,s.workspace_id,p.id,a.action,a.object_kind,CASE WHEN a.object_kind='project' THEN p.id ELSE a.object_id END
  FROM source s JOIN workspace_role_actions a ON a.role_id=s.role_id
  JOIN workspace_action_catalog c ON c.action=a.action AND c.inherited=1
  JOIN workspace_projects p ON p.workspace_id=s.workspace_id AND p.status='active'
  WHERE s.includes_projects=1 AND s.project_id IS NULL AND s.kind='custom'";

fn permissions(
    db: &Connection,
    query: &str,
) -> Result<std::collections::BTreeSet<Permission>, Error> {
    let mut stmt = db.prepare(query)?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get(0)?,
            r.get(1)?,
            r.get(2)?,
            r.get(3)?,
            r.get(4)?,
            r.get(5)?,
        ))
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}
fn snapshot_digest(db: &Connection) -> Result<String, Error> {
    let mut digest_data = std::collections::BTreeMap::new();
    for table in [
        "workspace_role_authority",
        "workspace_membership_authority",
        "workspaces",
        "workspace_projects",
        "tasks",
        "task_scopes",
        "workspace_principals",
        "workspace_identities",
        "workspace_permissions",
        "workspace_access_tokens",
        "workspace_dingtalk_bridges",
        "workspace_dingtalk_conversations",
        "workspace_roles",
        "workspace_role_assignments",
        "workspace_role_actions",
        "workspace_memberships",
        "workspace_management_appointments",
        "platform_management_appointments",
        "workspace_specialist_duties",
        "workspace_membership_role_actions",
        "workspace_mcp_grants",
        "workspace_mcp_approved_objects",
        "workspace_mcp_connections",
        "workspace_mcp_clients",
        "workspace_mcp_client_actions",
        "workbench_accounts",
    ] {
        let query = if table == "workbench_accounts" {
            "SELECT principal_id,active,password_hash IS NOT NULL,administrator,superadministrator FROM workbench_accounts ORDER BY principal_id".to_string()
        } else {
            format!("SELECT * FROM {table} ORDER BY rowid")
        };
        let mut stmt = db.prepare(&query)?;
        let cols = stmt.column_count();
        let mut rows = stmt.query([])?;
        let mut data = Vec::new();
        while let Some(row) = rows.next()? {
            let fields = (0..cols)
                .map(|i| row.get_ref(i).map(|v| format!("{v:?}")))
                .collect::<Result<Vec<_>, _>>()?;
            data.push(fields);
        }
        digest_data.insert(table, digest(&serde_json::to_vec(&data)?));
    }
    Ok(digest(&serde_json::to_vec(&digest_data)?))
}
fn migration_diff(db: &Connection) -> Result<Value, Error> {
    let current = v3_sets(db, false)?;
    let recovery = v3_sets(db, true)?;
    let future_old=permissions(db,"SELECT s.principal_id,r.workspace_id,NULL,a.action,a.object_kind,a.object_id
       FROM workspace_role_assignments s JOIN workspace_roles r ON r.id=s.role_id AND r.archived_at IS NULL
       JOIN workspace_role_actions a ON a.role_id=r.id JOIN workspace_action_catalog c ON c.action=a.action AND c.inherited=1
       JOIN workspace_principals p ON p.id=s.principal_id AND p.active=1
       WHERE r.workspace_id IS NOT NULL AND r.project_id IS NULL AND s.includes_projects=1 AND s.revoked_at IS NULL
          AND (s.expires_at IS NULL OR s.expires_at>unixepoch())")?;
    let future_new=permissions(db,"SELECT m.principal_id,m.workspace_id,NULL,a.action,
       CASE WHEN c.object_kind='scope' THEN 'workspace' ELSE c.object_kind END,
       CASE WHEN c.object_kind IN ('scope','workspace') THEN m.workspace_id ELSE '*' END
       FROM workspace_memberships m
       JOIN workspace_principals p ON p.id=m.principal_id AND p.active=1 JOIN workspaces w ON w.id=m.workspace_id AND w.status='active'
       JOIN workspace_membership_role_actions a ON a.role=m.base_role
       JOIN workspace_action_catalog c ON c.action=a.action AND c.project=1 WHERE m.removed_at IS NULL
       UNION SELECT m.principal_id,m.workspace_id,NULL,'project.manage','project','*'
       FROM workspace_memberships m JOIN workspace_management_appointments a ON a.membership_id=m.id AND a.ended_at IS NULL
       WHERE m.removed_at IS NULL")?;
    let snapshot = snapshot_digest(db)?;
    let mut changes = Vec::new();
    for (phase, (old, new)) in [
        ("current", current),
        ("restored", recovery),
        ("future", (future_old, future_new)),
    ] {
        for (kind, delta) in [
            ("loss", old.difference(&new)),
            ("gain", new.difference(&old)),
        ] {
            for (principal, space, project, action, object_kind, object_id) in delta {
                let member=db.query_row("SELECT base_role FROM workspace_memberships WHERE principal_id=?1 AND workspace_id IS ?2 AND removed_at IS NULL",
                    params![principal,space], |r|r.get::<_,String>(0)).optional()?;
                let account=db.query_row("SELECT CASE WHEN active=0 THEN 'disabled' WHEN password_hash IS NULL THEN 'pending' ELSE 'active' END
                    FROM workbench_accounts WHERE principal_id=?1",[principal],|r|r.get::<_,String>(0)).optional()?;
                let old_sources=documents(db,"SELECT json_object('assignment_id',a.id,'role_id',r.id,'role_name',r.name,
                    'workspace_id',r.workspace_id,'project_id',r.project_id,'includes_projects',a.includes_projects,
                    'expires_at',a.expires_at,'object_kind',o.object_kind,'object_id',o.object_id,'granted_at',a.assigned_at)
                    FROM workspace_role_assignments a JOIN workspace_roles r ON r.id=a.role_id
                    JOIN workspace_role_actions o ON o.role_id=r.id
                    WHERE a.principal_id=?1 AND r.workspace_id IS ?2 AND o.action=?3 AND a.revoked_at IS NULL
                      AND (a.expires_at IS NULL OR a.expires_at>unixepoch())
                      AND (r.project_id IS ?4 OR (r.project_id IS NULL AND a.includes_projects=1))
                    ORDER BY a.id,o.object_kind,o.object_id",params![principal,space,action,project])?;
                let mut value = json!({"phase":phase,"kind":kind,"principal_id":principal,"workspace_id":space,"project_id":project,
                    "action":action,"object_kind":object_kind,"object_id":object_id,"directory_version":DIRECTORY,
                    "proposed_base_role":member,"account_state":account,"old_sources":old_sources,
                    "scope_class":if phase=="future"{"future_projects"}else if project.is_some(){"project"}else if space.is_some(){"workspace_or_direct"}else{"platform"}});
                if kind == "gain"
                    && let Some(space) = space
                {
                    let derivation=documents(db,"SELECT json_object('appointment_id',a.id,'membership_id',m.id,
                       'membership_version',m.version,'appointed_by',a.appointed_by,'matrix_role','space-admin')
                       FROM workspace_memberships m JOIN workspace_management_appointments a ON a.membership_id=m.id AND a.ended_at IS NULL
                       JOIN workspace_membership_role_actions matrix ON matrix.role='space-admin' AND matrix.action=?3
                       WHERE m.workspace_id=?1 AND m.principal_id=?2 AND m.removed_at IS NULL
                         AND NOT EXISTS(SELECT 1 FROM workspace_management_appointments earlier
                           JOIN workspace_memberships em ON em.id=earlier.membership_id
                           WHERE em.workspace_id=m.workspace_id AND earlier.id<a.id)",
                       params![space,principal,action])?.pop();
                    if let Some(basis) = derivation {
                        value["management_basis"] = basis;
                    }
                }
                let sha = digest(&serde_json::to_vec(&value)?);
                value["difference_sha256"] = json!(sha);
                value["approved"]=json!(db.query_row(
                    "SELECT EXISTS(SELECT 1 FROM workspace_membership_decisions WHERE snapshot_sha256=?1 AND difference_sha256=?2
                        UNION ALL SELECT 1 FROM workspace_future_migration_approvals f
                        JOIN workspace_principals p ON p.id=f.approver_id AND p.active=1 AND p.kind='person'
                        JOIN workbench_accounts w ON w.principal_id=p.id AND w.active=1 AND w.password_hash IS NOT NULL
                          AND w.temporary_until IS NULL
                        WHERE f.snapshot_sha256=?1 AND f.difference_sha256=?2 AND f.approved_at IS NOT NULL
                           AND f.expires_at>unixepoch())", params![snapshot,sha], |r|r.get::<_,bool>(0))?);
                changes.push(value);
            }
        }
    }
    let unmapped = documents(
        db,
        "SELECT json_object('type','legacy_fixed_credential','id',id) FROM human_credentials
       WHERE revoked_at IS NULL",
        [],
    )?;
    let unbound=documents(db,"SELECT json_object('type','legacy_mcp_connection','id',g.id,'workspace_id',g.workspace_id,'project_id',g.project_id)
       FROM workspace_mcp_grants g LEFT JOIN workspace_mcp_connections c ON c.grant_id=g.id
       WHERE g.revoked_at IS NULL AND g.expires_at>unixepoch() AND c.grant_id IS NULL AND
       (EXISTS(SELECT 1 FROM workspace_access_tokens t WHERE t.grant_id=g.id)
        OR EXISTS(SELECT 1 FROM workspace_authorization_audit a WHERE a.grant_id=g.id AND a.outcome='allowed'))",[])?;
    let missing_admin=documents(db,"SELECT json_object('type','no_available_space_admin','workspace_id',s.id)
       FROM workspaces s WHERE s.status='active' AND NOT EXISTS(SELECT 1 FROM workspace_memberships m
        JOIN workspace_management_appointments a ON a.membership_id=m.id AND a.ended_at IS NULL
        JOIN workbench_accounts w ON w.principal_id=m.principal_id AND w.active=1 AND w.password_hash IS NOT NULL
        JOIN workspace_principals p ON p.id=m.principal_id AND p.active=1
        WHERE m.workspace_id=s.id AND m.removed_at IS NULL)",[])?;
    let blockers: Vec<_> = unmapped
        .into_iter()
        .chain(unbound)
        .chain(missing_admin)
        .collect();
    let pending = changes.iter().filter(|v| v["approved"] != true).count();
    Ok(
        json!({"snapshot_sha256":snapshot,"directory_version":DIRECTORY,"differences":changes,
        "unapproved":pending,"blockers":blockers,"can_switch":pending==0&&blockers.is_empty()}),
    )
}
fn v3_sets(
    db: &Connection,
    recovery: bool,
) -> Result<
    (
        std::collections::BTreeSet<Permission>,
        std::collections::BTreeSet<Permission>,
    ),
    Error,
> {
    const FIELDS: &str = "principal_id,workspace_id,project_id,action,object_kind,object_id";
    if recovery {
        Ok((
            permissions(db, V2_RECOVERY)?,
            permissions(
                db,
                &format!(
                    "SELECT {FIELDS} FROM workspace_member_action_projection
            WHERE account_active=0 OR activated=0"
                ),
            )?,
        ))
    } else {
        Ok((
            permissions(
                db,
                &format!("SELECT {FIELDS} FROM workspace_v2_role_permissions"),
            )?,
            permissions(
                db,
                &format!("SELECT {FIELDS} FROM workspace_member_permissions"),
            )?,
        ))
    }
}
fn authorize_migration_decision(
    db: &Connection,
    actor: &AccountIdentity,
    change: &Value,
) -> Result<(), Error> {
    let Some(space) = change["workspace_id"].as_str() else {
        if actor.superadministrator {
            return Ok(());
        }
        return Err(FORBIDDEN);
    };
    let action = change["action"].as_str().ok_or(FORBIDDEN)?;
    let project = change["project_id"].as_str();
    let kind = change["object_kind"].as_str().ok_or(FORBIDDEN)?;
    let object = change["object_id"].as_str().ok_or(FORBIDDEN)?;
    if let Some(basis) = change.get("management_basis") {
        let authorized = actor.superadministrator
            || require_workspace_permission(
                db,
                &actor.principal_id,
                "workspace.manage",
                space,
                None,
                "workspace",
                space,
            )
            .is_ok()
                && require_workspace_permission(
                    db,
                    &actor.principal_id,
                    "role.assign",
                    space,
                    None,
                    "workspace",
                    space,
                )
                .is_ok();
        if change["kind"] == "gain" && authorized && basis["appointed_by"] == actor.principal_id {
            return Ok(());
        }
        return Err(FORBIDDEN);
    }
    require_workspace_permission(
        db,
        &actor.principal_id,
        "role.assign",
        space,
        None,
        "workspace",
        space,
    )?;
    if change["phase"] == "future" {
        let delegated:bool=db.query_row("SELECT EXISTS(SELECT 1 FROM workspace_role_assignments a JOIN workspace_roles r ON r.id=a.role_id
           JOIN workspace_role_actions p ON p.role_id=r.id
           JOIN workspace_action_catalog c ON c.action=p.action AND c.inherited=1
           WHERE a.principal_id=?1 AND r.workspace_id=?2 AND r.project_id IS NULL AND r.kind='custom'
           AND a.includes_projects=1 AND a.revoked_at IS NULL AND (a.expires_at IS NULL OR a.expires_at>unixepoch())
           AND r.archived_at IS NULL AND p.action=?3 AND p.object_kind=?4 AND p.object_id=?5)",
           params![actor.principal_id,space,action,kind,object],|r|r.get(0))?;
        if delegated {
            return Ok(());
        }
        return Err(FORBIDDEN);
    }
    require_workspace_permission(
        db,
        &actor.principal_id,
        action,
        space,
        project,
        kind,
        object,
    )
}
#[derive(Deserialize)]
#[serde(tag="operation", rename_all="snake_case", deny_unknown_fields)]
pub(crate) enum FutureMigrationApproval {
    Register {
        snapshot_sha256: String,
        difference_sha256: String,
        approver_id: String,
        expires_at: i64,
        reason: String,
    },
    Approve { id: i64, reason: String },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FutureApprovalAuthority {
    approver_id: String,
    workspace_id: String,
    action: String,
    source_sha256: String,
    not_after: i64,
    phase: Option<String>,
    kind: Option<String>,
    project_id: Option<String>,
    object_kind: Option<String>,
    object_id: Option<String>,
}

impl FutureApprovalAuthority {
    fn applies(&self, diff:&Value, subject:&str, until:i64) -> bool {
        let phase=self.phase.as_deref().unwrap_or("future");
        let kind=self.kind.as_deref().unwrap_or("gain");
        if diff["phase"]!=phase || diff["kind"]!=kind || diff["action"]!=self.action
            || diff["workspace_id"]!=self.workspace_id || diff["principal_id"]!=subject
            || self.approver_id==subject || self.not_after<until
            || !crate::evidence::valid_digest(&self.source_sha256)
            || diff.get("management_basis").is_some()
        { return false; }
        match phase {
            "future" => kind=="gain" && self.project_id.is_none()
                && diff["project_id"].is_null()
                && diff["scope_class"]=="future_projects"
                && self.object_kind.as_ref().is_none_or(|value|diff["object_kind"]==*value)
                && self.object_id.as_ref().is_none_or(|value|diff["object_id"]==*value),
            "current"|"restored" => self.object_kind.as_ref().is_some_and(|value|diff["object_kind"]==*value)
                && self.object_id.as_ref().is_some_and(|value|diff["object_id"]==*value)
                && diff["project_id"].as_str()==self.project_id.as_deref(),
            _ => false,
        }
    }
}

fn future_approval_authorities() -> Result<Vec<FutureApprovalAuthority>, Error> {
    match std::env::var("COORDINATOR_FUTURE_APPROVAL_AUTHORITIES") {
        Ok(raw) => serde_json::from_str(&raw)
            .map_err(|_| Error::Internal("invalid future migration approval authority".into())),
        Err(std::env::VarError::NotPresent) => Ok(Vec::new()),
        Err(_) => Err(Error::Internal("invalid future migration approval authority".into())),
    }
}

impl Store {
    pub(crate) fn change_future_migration_approval(
        &mut self, actor: &AccountIdentity, input: FutureMigrationApproval, now: i64,
    ) -> Result<Value, Error> {
        let tx = self.db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if is_authoritative(&tx)? { return Err(CONFLICT); }
        super::workspace_duty_appointments::active_person(&tx, &actor.principal_id)?;
        let current = migration_diff(&tx)?;
        let configured = future_approval_authorities()?;
        let (id, approved) = match input {
            FutureMigrationApproval::Register {
                snapshot_sha256, difference_sha256, approver_id, expires_at, reason,
            } => {
                if !valid_text(&reason,500) || expires_at<=now {
                    return Err(Error::BadRequest("请填写有效期限和登记理由"));
                }
                if current["snapshot_sha256"]!=snapshot_sha256 { return Err(CONFLICT); }
                let diff = current["differences"].as_array().unwrap().iter().find(|d|
                    d["difference_sha256"]==difference_sha256 && d.get("management_basis").is_none()
                    && d["approved"]==false
                ).ok_or(FORBIDDEN)?;
                let workspace = diff["workspace_id"].as_str().ok_or(FORBIDDEN)?;
                let action = diff["action"].as_str().ok_or(FORBIDDEN)?;
                let subject = diff["principal_id"].as_str().ok_or(FORBIDDEN)?;
                if !actor.superadministrator {
                    require_workspace_permission(&tx,&actor.principal_id,"role.assign",
                        workspace,None,"workspace",workspace)?;
                }
                if subject==approver_id || actor.principal_id==approver_id { return Err(FORBIDDEN); }
                let in_catalog:bool=tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM workspace_action_catalog WHERE action=?1 AND platform=0
                         AND action NOT IN ('workspace.manage','project.manage','workspace.admin.appoint',
                             'workspace.member.manage','role.assign','role.edit','membership.read')
                         AND (?2<>'future' OR project=1))",
                    params![action,diff["phase"].as_str().ok_or(FORBIDDEN)?],|r|r.get(0),
                )?;
                if !in_catalog { return Err(FORBIDDEN); }
                super::workspace_duty_appointments::active_person(&tx,&approver_id)?;
                let mut eligible=configured.iter().filter(|rule|
                    rule.approver_id==approver_id && rule.applies(diff,subject,expires_at));
                let rule = eligible.next().ok_or(FORBIDDEN)?;
                if eligible.next().is_some() { return Err(FORBIDDEN); }
                tx.execute("INSERT INTO workspace_future_migration_approvals(snapshot_sha256,difference_sha256,
                    workspace_id,action,principal_id,approver_id,source_sha256,expires_at,registered_by,registered_at,
                    registration_reason) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
                    params![snapshot_sha256,difference_sha256,workspace,action,subject,approver_id,rule.source_sha256,
                        expires_at,actor.principal_id,now,reason])?;
                (tx.last_insert_rowid(),false)
            },
            FutureMigrationApproval::Approve { id, reason } => {
                if !valid_text(&reason,500) { return Err(Error::BadRequest("请填写批准理由")); }
                let (sha,subject,source,expiry,already_approved)=tx.query_row(
                    "SELECT difference_sha256,principal_id,source_sha256,expires_at,approved_at IS NOT NULL
                     FROM workspace_future_migration_approvals WHERE id=?1 AND approver_id=?2
                      AND registered_by<>?2 AND principal_id<>?2 AND snapshot_sha256=?3 AND expires_at>?4",
                    params![id,actor.principal_id,current["snapshot_sha256"].as_str().ok_or(CONFLICT)?,now],
                    |r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?,r.get::<_,i64>(3)?,r.get::<_,bool>(4)?)),
                ).optional()?.ok_or(FORBIDDEN)?;
                let diff=current["differences"].as_array().unwrap().iter().find(|d|d["difference_sha256"]==sha).ok_or(CONFLICT)?;
                let matches=configured.iter().filter(|rule|rule.approver_id==actor.principal_id
                    &&rule.applies(diff,&subject,expiry)).collect::<Vec<_>>();
                if !matches!(matches.as_slice(),[rule] if rule.source_sha256==source) { return Err(FORBIDDEN); }
                if !already_approved {
                    tx.execute("UPDATE workspace_future_migration_approvals SET approved_at=?2,approval_reason=?3 WHERE id=?1",
                        params![id,now,reason])?;
                }
                (id,true)
            },
        };
        tx.commit()?;
        Ok(json!({"id":id,"approved":approved}))
    }

    pub(crate) fn legacy_synthetic_mcp_allowed(&self) -> Result<(), Error> {
        if is_authoritative(&self.db)? {
            return Err(Error::Forbidden("use a current scoped MCP identity"));
        }
        Ok(())
    }

    pub(crate) fn inspect_membership_migration(
        &self,
        actor: &AccountIdentity,
    ) -> Result<Value, Error> {
        if !actor.administrator {
            return Err(FORBIDDEN);
        }
        migration_diff(&self.db)
    }
    pub(crate) fn approve_membership_difference(
        &mut self,
        actor: &AccountIdentity,
        input: MembershipDecision,
        now: i64,
    ) -> Result<Value, Error> {
        if !valid_text(&input.reason, 500) {
            return Err(Error::BadRequest("decision reason required"));
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if is_authoritative(&tx)? {
            return Err(CONFLICT);
        }
        let report = migration_diff(&tx)?;
        if report["snapshot_sha256"] != input.snapshot_sha256 {
            return Err(CONFLICT);
        }
        let difference = report["differences"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["difference_sha256"] == input.difference_sha256)
            .ok_or(Error::NotFound)?;
        authorize_migration_decision(&tx, actor, difference)?;
        tx.execute("INSERT INTO workspace_membership_decisions(snapshot_sha256,difference_sha256,authorized_by,at,reason,difference)
            VALUES(?1,?2,?3,?4,?5,?6) ON CONFLICT DO NOTHING",
           params![input.snapshot_sha256,input.difference_sha256,actor.principal_id,now,input.reason,difference.to_string()])?;
        tx.commit()?;
        Ok(json!({"approved":true,"difference_sha256":input.difference_sha256}))
    }
    pub(crate) fn switch_membership_authority(
        &mut self,
        actor: &AccountIdentity,
        input: MembershipSwitch,
        now: i64,
    ) -> Result<Value, Error> {
        if !actor.superadministrator {
            return Err(FORBIDDEN);
        }
        if cfg!(feature = "access-recovery") {
            return Err(Error::Conflict(
                "authority switching is frozen in the recovery build",
            ));
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if is_authoritative(&tx)? || !super::workspace_roles::role_authority(&tx)? {
            return Err(CONFLICT);
        }
        let report = migration_diff(&tx)?;
        if report["snapshot_sha256"] != input.snapshot_sha256 || report["can_switch"] != true {
            return Err(CONFLICT);
        }
        tx.execute("UPDATE workspace_membership_authority SET mode='members',revision=revision+1,activated_at=?1",[now])?;
        super::workspace_delegation::note_role_losses(&tx, now)?;
        tx.execute("INSERT INTO workspace_membership_events(actor_id,request_key,input_sha256,action,at,reason,before,result)
          VALUES(?1,'authority.switch',?2,'authority.switch',?3,'Activate approved scope authority','null',?4)",
          params![actor.principal_id,input.snapshot_sha256,now,report.to_string()])?;
        tx.commit()?;
        Ok(report)
    }
}
