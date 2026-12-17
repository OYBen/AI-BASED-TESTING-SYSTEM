use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{
    Store, valid_text,
    workbench_accounts::{AccountIdentity, session_secret},
    workspace_auth::{MCP_AUDIENCE, require_workspace_permission, scope_exists},
    workspace_roles::role_authority,
};
use crate::{evidence::digest, model::Error};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ClientRegistration {
    id: String,
    name: String,
    workspace_id: String,
    project_id: Option<String>,
    actions: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DelegationRequest {
    client_id: String,
    workspace_id: String,
    project_id: Option<String>,
    purpose: String,
    actions: Vec<String>,
    expires_at: Option<i64>,
    application_id: Option<String>,
    task_ids: Option<Vec<i64>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ClientApplication {
    principal_id: String,
    purpose: String,
    actions: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct EvidencePolicy {
    workspace_id: String,
    project_id: String,
    allowed: bool,
    reason: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ConnectionRequest {
    pub(crate) grant_id: String,
    pub(crate) code: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DelegationChange {
    pub(crate) expected_version: i64,
    pub(crate) reason: String,
    pub(crate) change: Option<ChangeDraft>,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum ChangeDraft {
    Extend { actions: Vec<String> },
    Renew { expires_at: i64 },
    Restore { actions: Vec<String> },
    ExtendResources { action: String, task_ids: Vec<i64> },
    NarrowResources { action: String, task_ids: Vec<i64> },
    Shorten { expires_at: i64 },
}

impl ChangeDraft {
    fn kind(&self) -> &str {
        match self {
            Self::Extend { .. } => "extend",
            Self::Renew { .. } => "renew",
            Self::Restore { .. } => "restore",
            Self::ExtendResources { .. } => "extend_resources",
            Self::NarrowResources { .. } => "narrow_resources",
            Self::Shorten { .. } => "shorten",
        }
    }
}

pub(super) fn member_workspace_grant(db:&Connection,grant:Option<&str>)->Result<bool,Error>{
    Ok(db.query_row("SELECT EXISTS(SELECT 1 FROM workspace_member_mcp_grants g
       JOIN workspace_memberships m ON m.id=g.membership_id AND m.removed_at IS NULL
       WHERE g.grant_id=?1)",[grant],|r|r.get(0))?)
}

fn selected_tasks(
    db: &Connection,
    principal: &str,
    workspace: &str,
    project: Option<&str>,
    action: &str,
    ids: &[i64],
    workspace_wide: bool,
) -> Result<Vec<String>, Error> {
    if ids.is_empty() || ids.len() > 100 || ids.iter().any(|id| *id <= 0) {
        return Err(Error::BadRequest("select between one and 100 task IDs"));
    }
    let is_task:bool=db.query_row("SELECT EXISTS(SELECT 1 FROM workspace_action_catalog WHERE action=?1 AND object_kind='task')",
        [action],|r|r.get(0))?;
    if !is_task {
        return Err(Error::BadRequest(
            "this action is not tied to a single task",
        ));
    }
    let mut result = Vec::new();
    for id in ids
        .iter()
        .copied()
        .collect::<std::collections::BTreeSet<_>>()
    {
        let scope = super::workspace_scope::task_scope(db, id)?.ok_or(NO_PERMISSION)?;
        if scope.workspace_id != workspace || (!workspace_wide && scope.delivery_project_id.as_deref() != project) {
            return Err(NO_PERMISSION);
        }
        let object = id.to_string();
        let task_project=scope.delivery_project_id.as_deref();
        if action=="task.evidence.read" && !evidence_policy(db,workspace,task_project)? {return Err(NO_PERMISSION);}
        require_workspace_permission(db, principal, action, workspace, task_project, "task", &object)?;
        result.push(object);
    }
    Ok(result)
}

const NO_PERMISSION: Error =
    Error::Forbidden("current role, client or delegation does not permit this action");
const MAX_DAYS: i64 = 30 * 86400;

pub(super) fn invalidate_user_mcp(db: &Connection, principal: &str, now: i64) -> Result<(), Error> {
    db.execute(
        "UPDATE workspace_mcp_connections SET invalidated_at=?2 WHERE invalidated_at IS NULL
      AND grant_id IN (SELECT id FROM workspace_mcp_grants WHERE principal_id=?1)",
        params![principal, now],
    )?;
    db.execute(
        "UPDATE workspace_action_confirmations SET status='invalidated' WHERE status='pending'
      AND grant_id IN (SELECT id FROM workspace_mcp_grants WHERE principal_id=?1)",
        [principal],
    )?;
    Ok(())
}

pub(super) fn note_role_losses(db: &Connection, now: i64) -> Result<(), Error> {
    // Losing a wildcard must preserve still-authorized exact objects inside its approved range.
    db.execute("INSERT OR IGNORE INTO workspace_mcp_approved_objects(grant_id,action,object_kind,object_id)
        SELECT DISTINCT a.grant_id,a.action,a.object_kind,p.object_id
        FROM workspace_mcp_approved_objects a JOIN workspace_mcp_grants g ON g.id=a.grant_id
        JOIN workspace_role_permissions p ON p.principal_id=g.principal_id AND p.workspace_id=g.workspace_id
         AND p.project_id IS g.project_id AND p.action=a.action AND p.object_kind=a.object_kind AND p.object_id<>'*'
        WHERE a.object_id='*' AND a.lost_at IS NULL AND g.revoked_at IS NULL AND g.expires_at>?1
        AND NOT EXISTS(SELECT 1 FROM workspace_role_permissions x WHERE x.principal_id=g.principal_id
         AND x.workspace_id=g.workspace_id AND x.project_id IS g.project_id AND x.action=a.action
         AND x.object_kind=a.object_kind AND x.object_id='*')",[now])?;
    db.execute("UPDATE workspace_mcp_approved_objects AS a SET lost_at=?1,loss_reason='role_source_removed'
      WHERE a.lost_at IS NULL AND EXISTS(SELECT 1 FROM workspace_mcp_grants g
        WHERE g.id=a.grant_id AND g.revoked_at IS NULL AND g.expires_at>?1
        AND NOT EXISTS(SELECT 1 FROM workspace_role_permissions p WHERE p.principal_id=g.principal_id
          AND p.workspace_id=g.workspace_id AND p.project_id IS g.project_id AND p.action=a.action
          AND p.object_kind=a.object_kind AND p.object_id IN ('*',a.object_id)))",[now])?;
    db.execute("UPDATE workspace_action_confirmations AS c SET status='invalidated' WHERE status='pending'
      AND EXISTS(SELECT 1 FROM workspace_mcp_approved_objects a WHERE a.grant_id=c.grant_id AND a.action=c.action
         AND a.object_kind='task' AND a.object_id IN ('*',CAST(c.task_id AS TEXT)) AND a.lost_at=?1)",[now])?;
    Ok(())
}

pub(super) fn check_client_action(
    db: &Connection,
    client: &str,
    grant: Option<&str>,
    workspace: &str,
    project: Option<&str>,
    kind: &str,
    object: &str,
    action: &str,
) -> Result<(), Error> {
    if !role_authority(db)? {
        return Ok(());
    }
    if action == "task.evidence.read" && !evidence_policy(db, workspace, project)? {
        return Err(NO_PERMISSION);
    }
    let wide=member_workspace_grant(db,grant)?;
    let accepted: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM workspace_mcp_clients c
      JOIN workspace_mcp_client_actions a ON c.id=a.client_id AND a.action=?4
      WHERE c.id=?1 AND c.workspace_id=?2 AND (c.project_id IS ?3 OR (?5 AND c.project_id IS NULL)) AND c.disabled_at IS NULL)",
        params![client, workspace, project, action,wide],
        |r| r.get(0),
    )?;
    if !accepted {
        return Err(NO_PERMISSION);
    }
    if let Some(grant) = grant {
        let allowed:bool=db.query_row("SELECT EXISTS(SELECT 1 FROM workspace_mcp_connections c
          JOIN workspace_mcp_approved_objects a ON a.grant_id=c.grant_id AND a.action=?2 AND a.lost_at IS NULL
          WHERE c.grant_id=?1 AND c.connected_at IS NOT NULL AND c.invalidated_at IS NULL
            AND ((a.object_kind=?3 AND a.object_id IN ('*',?4)) OR
             (?5 AND ?3='project' AND a.object_kind='workspace' AND a.object_id=?6)))",params![grant,action,kind,object,wide,workspace],|r|r.get(0))?;
        if !allowed {
            return Err(NO_PERMISSION);
        }
    }
    Ok(())
}

fn evidence_policy(db: &Connection, workspace: &str, project: Option<&str>) -> Result<bool, Error> {
    Ok(db.query_row("SELECT EXISTS(SELECT 1 FROM workspace_mcp_evidence_policy WHERE workspace_id=?1 AND project_id IS ?2)",
        params![workspace,project],|r|r.get(0))?)
}

fn record(
    db: &Connection,
    principal: &str,
    now: i64,
    event: &str,
    subject: &str,
    reason: &str,
    prior: Value,
    current: Value,
) -> Result<(), Error> {
    db.execute(
        "INSERT INTO workspace_role_history(principal_id,at,event,subject,reason,previous,current)
      VALUES(?1,?2,?3,?4,?5,?6,?7)",
        params![
            principal,
            now,
            event,
            subject,
            reason,
            prior.to_string(),
            current.to_string()
        ],
    )?;
    Ok(())
}

impl Store {
    pub(crate) fn set_mcp_evidence_policy(
        &mut self,
        actor: &AccountIdentity,
        policy: EvidencePolicy,
        now: i64,
    ) -> Result<(), Error> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if !role_authority(&tx)? {
            return Err(Error::Conflict("role model is in shadow mode"));
        }
        if !actor.superadministrator {
            require_workspace_permission(
                &tx,
                &actor.principal_id,
                "project.manage",
                &policy.workspace_id,
                Some(&policy.project_id),
                "project",
                &policy.project_id,
            )?;
        }
        if !valid_text(&policy.reason, 500)
            || !scope_exists(&tx, &policy.workspace_id, Some(&policy.project_id))?
        {
            return Err(Error::BadRequest(
                "valid scope and approval reason required",
            ));
        }
        let old = evidence_policy(&tx, &policy.workspace_id, Some(&policy.project_id))?;
        if policy.allowed {
            tx.execute("INSERT INTO workspace_mcp_evidence_policy VALUES(?1,?2,?3,?4)
              ON CONFLICT(workspace_id,project_id) DO UPDATE SET approved_by=excluded.approved_by,approved_at=excluded.approved_at",
              params![policy.workspace_id,policy.project_id,actor.principal_id,now])?;
        } else {
            tx.execute(
                "DELETE FROM workspace_mcp_evidence_policy WHERE workspace_id=?1 AND project_id=?2",
                params![policy.workspace_id, policy.project_id],
            )?;
            tx.execute("UPDATE workspace_mcp_approved_objects SET lost_at=?3,loss_reason='evidence_policy_removed' WHERE action='task.evidence.read' AND lost_at IS NULL
              AND grant_id IN (SELECT id FROM workspace_mcp_grants WHERE workspace_id=?1 AND project_id=?2)",
                params![policy.workspace_id,policy.project_id,now])?;
        }
        record(
            &tx,
            &actor.principal_id,
            now,
            "project.mcp_evidence_policy",
            &policy.project_id,
            &policy.reason,
            json!({"allowed":old}),
            json!({"allowed":policy.allowed,"workspace_id":policy.workspace_id}),
        )?;
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn submit_client_application(
        &mut self,
        credential: &str,
        req: ClientApplication,
        now: i64,
    ) -> Result<Value, Error> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if !valid_text(&req.purpose, 500) || req.actions.is_empty() || req.actions.len() > 50 {
            return Err(Error::BadRequest("invalid client application"));
        }
        let client:String=tx.query_row("SELECT id FROM workspace_mcp_clients WHERE token_sha256=?1 AND disabled_at IS NULL",
            [digest(credential.as_bytes())],|r|r.get(0)).optional()?.ok_or(Error::Unauthorized)?;
        for action in &req.actions {
            let enabled:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM workspace_mcp_client_actions WHERE client_id=?1 AND action=?2)",
                params![client,action],|r|r.get(0))?;
            if !enabled {
                return Err(NO_PERMISSION);
            }
        }
        let id = session_secret()?;
        let payload = json!({"purpose":req.purpose,"actions":req.actions});
        if tx.execute("INSERT INTO workspace_mcp_applications(id,client_id,principal_id,request,requested_at)
          SELECT ?1,?2,p.id,?4,?5 FROM workspace_principals p JOIN workbench_accounts a ON a.principal_id=p.id AND a.active=1
          WHERE p.id=?3 AND p.active=1 AND p.kind='person'",params![id,client,req.principal_id,payload.to_string(),now])?!=1 {
            return Err(NO_PERMISSION);
        }
        record(
            &tx,
            &format!("client:{client}"),
            now,
            "client.application",
            &id,
            &client,
            Value::Null,
            json!({"principal_id":req.principal_id,"request":payload}),
        )?;
        tx.commit()?;
        Ok(json!({"application_id":id,"status":"pending_confirmation"}))
    }

    pub(crate) fn change_role_delegation(
        &mut self,
        actor: &AccountIdentity,
        id: &str,
        input: DelegationChange,
        now: i64,
    ) -> Result<Value, Error> {
        let _delegated_only=super::workbench_accounts::BrowserAuthority::delegated_only();
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if !valid_text(&input.reason, 500) {
            return Err(Error::BadRequest("a change reason is required"));
        }
        let (workspace,project,client,end,version):(String,Option<String>,String,i64,i64)=tx.query_row(
            "SELECT g.workspace_id,g.project_id,g.client_id,g.expires_at,g.version FROM workspace_mcp_grants g
             JOIN workspace_mcp_connections s ON s.grant_id=g.id AND s.connected_at IS NOT NULL AND s.invalidated_at IS NULL
             JOIN workspace_mcp_clients c ON c.id=g.client_id AND c.disabled_at IS NULL
             WHERE g.id=?1 AND g.principal_id=?2 AND g.revoked_at IS NULL AND g.expires_at>?3",
            params![id,actor.principal_id,now],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?)))
            .optional()?.ok_or(Error::NotFound)?;
        if version != input.expected_version {
            return Err(Error::Conflict("delegation version changed"));
        }
        let (draft, confirm) = if let Some(draft) = input.change {
            let immediate = matches!(
                draft,
                ChangeDraft::NarrowResources { .. } | ChangeDraft::Shorten { .. }
            );
            (draft, immediate)
        } else {
            let saved:String=tx.query_row("SELECT request FROM workspace_mcp_change_requests WHERE grant_id=?1 AND version=?2",
                params![id,version],|r|r.get(0)).optional()?.ok_or(Error::NotFound)?;
            (serde_json::from_str(&saved)?, true)
        };
        match &draft {
            ChangeDraft::Renew { expires_at } | ChangeDraft::Shorten { expires_at } => {
                let shorten = matches!(draft, ChangeDraft::Shorten { .. });
                if *expires_at <= now
                    || (shorten && *expires_at >= end)
                    || (!shorten && (*expires_at <= end || *expires_at > now + MAX_DAYS))
                {
                    return Err(Error::BadRequest(
                        "expiry must match the change and stay within the 30-day limit",
                    ));
                }
                if confirm {
                    tx.execute(
                        "UPDATE workspace_mcp_grants SET expires_at=?2 WHERE id=?1",
                        params![id, expires_at],
                    )?;
                    tx.execute("UPDATE workspace_access_tokens SET expires_at=?2 WHERE grant_id=?1 AND active=1",params![id,expires_at])?;
                }
            }
            ChangeDraft::ExtendResources { action, task_ids }
            | ChangeDraft::NarrowResources { action, task_ids } => {
                let narrowing = matches!(draft, ChangeDraft::NarrowResources { .. });
                let accepted: bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM workspace_mcp_grant_actions g
                  JOIN workspace_mcp_client_actions c ON c.action=g.action AND c.client_id=?2
                  WHERE g.grant_id=?1 AND g.action=?3)",
                    params![id, client, action],
                    |r| r.get(0),
                )?;
                if !accepted
                    || (action == "task.evidence.read"
                        && !evidence_policy(&tx, &workspace, project.as_deref())?)
                {
                    return Err(NO_PERMISSION);
                }
                let permitted = selected_tasks(
                    &tx,
                    &actor.principal_id,
                    &workspace,
                    project.as_deref(),
                    action,
                    task_ids,
                    member_workspace_grant(&tx,Some(id))?,
                )?;
                for object in &permitted {
                    let known:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM workspace_mcp_approved_objects a
                      WHERE a.grant_id=?1 AND a.action=?2 AND a.object_kind='task' AND a.object_id IN ('*',?3) AND a.lost_at IS NULL)",
                      params![id,action,object],|r|r.get(0))?;
                    if known != narrowing {
                        return Err(Error::Conflict(
                            "requested objects do not change the delegation in the selected direction",
                        ));
                    }
                }
                if confirm {
                    if narrowing {
                        tx.execute(
                            "UPDATE workspace_mcp_approved_objects SET lost_at=?3,loss_reason='resource_narrowed' WHERE grant_id=?1
                          AND action=?2 AND object_kind='task' AND lost_at IS NULL
                          AND object_id NOT IN (SELECT value FROM json_each(?4))",
                            params![id, action, now, serde_json::to_string(&permitted)?],
                        )?;
                    }
                    for object in permitted {
                        tx.execute("INSERT INTO workspace_mcp_approved_objects(grant_id,action,object_kind,object_id)
                          VALUES(?1,?2,'task',?3) ON CONFLICT(grant_id,action,object_kind,object_id) DO UPDATE SET lost_at=NULL,loss_reason=NULL",
                          params![id,action,object])?;
                    }
                }
            }
            ChangeDraft::Extend { actions } | ChangeDraft::Restore { actions } => {
                if actions.is_empty() || actions.len() > 50 {
                    return Err(Error::BadRequest("select permitted actions"));
                }
                for action in actions {
                    if action == "task.evidence.read"
                        && !evidence_policy(&tx, &workspace, project.as_deref())?
                    {
                        return Err(NO_PERMISSION);
                    }
                    let permitted:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM workspace_role_permissions p
                      JOIN workspace_mcp_client_actions c ON c.action=p.action AND c.client_id=?1
                      WHERE p.principal_id=?2 AND p.workspace_id=?3 AND p.project_id IS ?4 AND p.action=?5)",
                      params![client,actor.principal_id,workspace,project,action],|r|r.get(0))?;
                    if !permitted {
                        return Err(NO_PERMISSION);
                    }
                    match &draft {
                        ChangeDraft::Extend { .. } => {
                            let known:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM workspace_mcp_grant_actions WHERE grant_id=?1 AND action=?2)",
                                params![id,action],|r|r.get(0))?;
                            if known {
                                return Err(Error::Conflict(
                                    "already approved or requires explicit restore",
                                ));
                            }
                            if confirm {
                                tx.execute(
                                    "INSERT INTO workspace_mcp_grant_actions VALUES(?1,?2)",
                                    params![id, action],
                                )?;
                                tx.execute("INSERT INTO workspace_mcp_approved_objects(grant_id,action,object_kind,object_id)
                                  SELECT DISTINCT ?1,action,object_kind,object_id FROM workspace_role_permissions
                                  WHERE principal_id=?2 AND workspace_id=?3 AND project_id IS ?4 AND action=?5",
                                  params![id,actor.principal_id,workspace,project,action])?;
                            }
                        }
                        ChangeDraft::Restore { .. } => {
                            let checked=tx.execute("UPDATE workspace_mcp_approved_objects AS a SET lost_at=CASE WHEN ?6 THEN NULL ELSE lost_at END,
                              loss_reason=CASE WHEN ?6 THEN NULL ELSE loss_reason END
                              WHERE a.grant_id=?1 AND a.action=?5 AND a.lost_at IS NOT NULL AND EXISTS(
                                SELECT 1 FROM workspace_role_permissions p WHERE p.principal_id=?2 AND p.workspace_id=?3
                                  AND p.project_id IS ?4 AND p.action=a.action AND p.object_kind=a.object_kind
                                  AND p.object_id IN ('*',a.object_id))",
                              params![id,actor.principal_id,workspace,project,action,confirm])?;
                            if checked == 0 {
                                return Err(NO_PERMISSION);
                            }
                        }
                        _ => unreachable!(),
                    }
                }
            }
        }
        let encoded = serde_json::to_string(&draft)?;
        if confirm {
            tx.execute(
                "DELETE FROM workspace_mcp_change_requests WHERE grant_id=?1",
                [id],
            )?;
            tx.execute(
                "UPDATE workspace_mcp_grants SET version=version+1 WHERE id=?1",
                [id],
            )?;
            tx.execute("UPDATE workspace_action_confirmations SET status='invalidated' WHERE grant_id=?1 AND status='pending'",[id])?;
        } else {
            let prior:Option<String>=tx.query_row("SELECT request FROM workspace_mcp_change_requests WHERE grant_id=?1 AND version=?2",
                params![id,version],|r|r.get(0)).optional()?;
            if prior.as_ref().is_some_and(|value| value != &encoded) {
                return Err(Error::Conflict(
                    "another change is pending for this version",
                ));
            }
            tx.execute(
                "INSERT OR IGNORE INTO workspace_mcp_change_requests VALUES(?1,?2,?3,?4,?5)",
                params![id, version, draft.kind(), encoded, now],
            )?;
        }
        record(
            &tx,
            &actor.principal_id,
            now,
            if confirm {
                "delegation.confirm_change"
            } else {
                "delegation.request_change"
            },
            id,
            &input.reason,
            json!({"version":version}),
            json!({"version":version+i64::from(confirm),"change":draft}),
        )?;
        tx.commit()?;
        Ok(json!({"version":version+i64::from(confirm),"pending":!confirm}))
    }

    pub(crate) fn workbench_mcp_clients(&self, actor: &AccountIdentity) -> Result<Value, Error> {
        let mut rows=self.db.prepare("SELECT json_object('id',c.id,'name',c.name,'workspace_id',c.workspace_id,
          'project_id',c.project_id,'disabled_at',c.disabled_at,'version',c.version,'actions',
          (SELECT json_group_array(json_object('action',a.action,'name',ac.name,'available',
              EXISTS(SELECT 1 FROM workspace_role_permissions p WHERE p.principal_id=?1 AND p.workspace_id=c.workspace_id
                AND p.project_id IS c.project_id AND p.action=a.action)
                AND (a.action<>'task.evidence.read' OR EXISTS(SELECT 1 FROM workspace_mcp_evidence_policy e
                    WHERE e.workspace_id=c.workspace_id AND e.project_id=c.project_id)),
              'sources',(SELECT json_group_array(DISTINCT p.role_name) FROM workspace_role_permissions p
                WHERE p.principal_id=?1 AND p.workspace_id=c.workspace_id AND p.project_id IS c.project_id AND p.action=a.action)))
           FROM workspace_mcp_client_actions a JOIN workspace_action_catalog ac ON ac.action=a.action WHERE a.client_id=c.id))
          FROM workspace_mcp_clients c WHERE ?2 OR (c.disabled_at IS NULL AND EXISTS(
            SELECT 1 FROM workspace_role_permissions p WHERE p.principal_id=?1 AND p.workspace_id=c.workspace_id
              AND p.project_id IS c.project_id)) ORDER BY c.name,c.id")?;
        let results = rows
            .query_map(params![actor.principal_id, actor.superadministrator], |r| {
                r.get::<_, String>(0)
            })?
            .collect::<Result<Vec<_>, _>>()?;
        let mut rows=self.db.prepare("SELECT json_object('id',a.id,'client_id',c.id,'client_name',c.name,
          'workspace_id',c.workspace_id,'project_id',c.project_id,'request',json(a.request),'requested_at',a.requested_at)
          FROM workspace_mcp_applications a JOIN workspace_mcp_clients c ON c.id=a.client_id AND c.disabled_at IS NULL
          WHERE a.principal_id=?1 AND a.approved_grant_id IS NULL AND a.requested_at>unixepoch()-604800
          ORDER BY a.requested_at DESC,a.id LIMIT 100")?;
        let applications = rows
            .query_map([&actor.principal_id], |r| r.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(
            json!({"clients":results.iter().map(|r|serde_json::from_str::<Value>(r)).collect::<Result<Vec<_>,_>>()?,
            "applications":applications.iter().map(|r|serde_json::from_str::<Value>(r)).collect::<Result<Vec<_>,_>>()?,
            "manager":actor.superadministrator}),
        )
    }

    pub(crate) fn disable_mcp_client(
        &mut self,
        actor: &AccountIdentity,
        id: &str,
        now: i64,
    ) -> Result<(), Error> {
        if !(actor.superadministrator || (actor.administrator && super::workspace_memberships::is_authoritative(&self.db)?)) {
            return Err(Error::Forbidden("platform client administration required"));
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if tx.execute("UPDATE workspace_mcp_clients SET disabled_at=?2,version=version+1 WHERE id=?1 AND disabled_at IS NULL",params![id,now])?!=1 {
            return Err(Error::NotFound);
        }
        tx.execute(
            "UPDATE workspace_mcp_connections SET invalidated_at=?2 WHERE invalidated_at IS NULL
          AND grant_id IN (SELECT id FROM workspace_mcp_grants WHERE client_id=?1)",
            params![id, now],
        )?;
        tx.execute(
            "UPDATE workspace_access_tokens SET active=0 WHERE client_id=?1",
            [id],
        )?;
        tx.execute(
            "UPDATE workspace_action_confirmations SET status='invalidated' WHERE status='pending'
          AND grant_id IN (SELECT id FROM workspace_mcp_grants WHERE client_id=?1)",
            [id],
        )?;
        record(
            &tx,
            &actor.principal_id,
            now,
            "client.disable",
            id,
            "Client disabled",
            json!({"active":true}),
            json!({"active":false}),
        )?;
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn register_mcp_client(
        &mut self,
        actor: &AccountIdentity,
        req: ClientRegistration,
        now: i64,
    ) -> Result<Value, Error> {
        if !(actor.superadministrator || (actor.administrator && super::workspace_memberships::is_authoritative(&self.db)?)) {
            return Err(Error::Forbidden("platform client administration required"));
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if !role_authority(&tx)? {
            return Err(Error::Conflict("role model is in shadow mode"));
        }
        if !valid_text(&req.id, 96)
            || !req
                .id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
            || !valid_text(&req.name, 128)
            || req.actions.is_empty()
            || req.actions.len() > 50
            || !scope_exists(&tx, &req.workspace_id, req.project_id.as_deref())?
        {
            return Err(Error::BadRequest("invalid client identity or scope"));
        }
        let secret = session_secret()?;
        if tx.execute("INSERT INTO workspace_mcp_clients(id,name,owner_id,workspace_id,project_id,token_sha256)
          VALUES(?1,?2,?3,?4,?5,?6) ON CONFLICT DO NOTHING",
          params![req.id,req.name,actor.principal_id,req.workspace_id,req.project_id,digest(secret.as_bytes())])?!=1 {
            return Err(Error::Conflict("client already exists"));
        }
        for action in req.actions {
            if tx.execute("INSERT INTO workspace_mcp_client_actions SELECT ?1,action FROM workspace_action_catalog
              WHERE action=?2 AND (delegable=1 OR (action IN ('task.review.decide','task.accept','task.control') AND EXISTS(
                SELECT 1 FROM workspace_action_rules r WHERE r.workspace_id=?3 AND r.action=?2 AND r.mode='confirmation_required')))",
                params![req.id,action,req.workspace_id])?!=1 {
                return Err(Error::BadRequest("unsupported client action"));
            }
        }
        record(
            &tx,
            &actor.principal_id,
            now,
            "client.register",
            &req.id,
            "Registered client",
            Value::Null,
            json!({"name":req.name,"workspace_id":req.workspace_id,"project_id":req.project_id}),
        )?;
        tx.commit()?;
        Ok(json!({"client_id":req.id,"client_token":secret}))
    }

    pub(crate) fn enable_mcp_client(
        &mut self,
        actor: &AccountIdentity,
        id: &str,
        now: i64,
    ) -> Result<Value, Error> {
        if !(actor.superadministrator || (actor.administrator && super::workspace_memberships::is_authoritative(&self.db)?)) {
            return Err(Error::Forbidden("platform client administration required"));
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let token = session_secret()?;
        if tx.execute(
            "UPDATE workspace_mcp_clients SET disabled_at=NULL,version=version+1,token_sha256=?2
           WHERE id=?1 AND disabled_at IS NOT NULL",
            params![id, digest(token.as_bytes())],
        )? != 1
        {
            return Err(Error::NotFound);
        }
        // Existing connections and issued tokens were invalidated by disable.
        record(
            &tx,
            &actor.principal_id,
            now,
            "client.enable",
            id,
            "New credential required",
            json!({"active":false}),
            json!({"active":true}),
        )?;
        tx.commit()?;
        Ok(json!({"client_id":id,"client_token":token}))
    }

    pub(crate) fn create_role_delegation(
        &mut self,
        actor: &AccountIdentity,
        req: DelegationRequest,
        now: i64,
    ) -> Result<Value, Error> {
        let _delegated_only=super::workbench_accounts::BrowserAuthority::delegated_only();
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if !role_authority(&tx)? {
            return Err(Error::Conflict("role model is in shadow mode"));
        }
        let membership=if super::workspace_memberships::is_authoritative(&tx)? {
            if req.project_id.is_some() {return Err(Error::BadRequest("new personal delegations require workspace scope"));}
            Some(tx.query_row("SELECT id FROM workspace_memberships WHERE workspace_id=?1 AND principal_id=?2 AND removed_at IS NULL",
                params![req.workspace_id,actor.principal_id],|r|r.get::<_,i64>(0)).optional()?.ok_or(NO_PERMISSION)?)
        } else {None};
        let end = req.expires_at.unwrap_or(now + 7 * 86400);
        if end <= now
            || end > now + MAX_DAYS
            || !valid_text(&req.purpose, 500)
            || req.actions.is_empty()
            || req.actions.len() > 50
            || !scope_exists(&tx, &req.workspace_id, req.project_id.as_deref())?
        {
            return Err(Error::BadRequest(
                "invalid delegation scope, purpose, or expiry",
            ));
        }
        let exists: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM workspace_mcp_clients WHERE id=?1 AND workspace_id=?2
          AND project_id IS ?3 AND disabled_at IS NULL)",
            params![req.client_id, req.workspace_id, req.project_id],
            |r| r.get(0),
        )?;
        if !exists {
            return Err(NO_PERMISSION);
        }
        if let Some(application) = &req.application_id {
            let approved:Option<String>=tx.query_row(
                "SELECT request FROM workspace_mcp_applications
                 WHERE id=?1 AND client_id=?2 AND principal_id=?3 AND approved_grant_id IS NULL AND requested_at>?4",
                params![application,req.client_id,actor.principal_id,now-7*86400],|r|r.get(0)).optional()?;
            let requested: Value = serde_json::from_str(&approved.ok_or(Error::NotFound)?)?;
            if req.actions.iter().any(|action| {
                !requested["actions"]
                    .as_array()
                    .is_some_and(|items| items.iter().any(|v| v == action))
            }) {
                return Err(NO_PERMISSION);
            }
        }
        let id = format!("delegation-{}", session_secret()?);
        let code = session_secret()?;
        tx.execute("INSERT INTO workspace_mcp_grants(id,principal_id,client_id,workspace_id,project_id,expires_at)
          VALUES (?1,?2,?3,?4,?5,?6)",params![id,actor.principal_id,req.client_id,req.workspace_id,req.project_id,end])?;
        if let Some(member)=membership {
            tx.execute("INSERT INTO workspace_member_mcp_grants VALUES(?1,?2)",params![id,member])?;
        }
        for action in req.actions {
            if action == "task.evidence.read"
                && !(membership.is_some() && req.task_ids.is_some())
                && !evidence_policy(&tx, &req.workspace_id, req.project_id.as_deref())?
            {
                return Err(NO_PERMISSION);
            }
            let individual:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM workspace_action_catalog WHERE action=?1 AND object_kind='task')",
                [&action],|r|r.get(0))?;
            let changed = if individual && let Some(ids) = req.task_ids.as_ref() {
                let admitted = selected_tasks(
                    &tx,
                    &actor.principal_id,
                    &req.workspace_id,
                    req.project_id.as_deref(),
                    &action,
                    ids,
                    membership.is_some(),
                )?;
                let allowed:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM workspace_mcp_client_actions WHERE client_id=?1 AND action=?2)",
                    params![req.client_id,action],|r|r.get(0))?;
                if !allowed {
                    return Err(NO_PERMISSION);
                }
                for object in &admitted {
                    tx.execute("INSERT INTO workspace_mcp_approved_objects(grant_id,action,object_kind,object_id)
                      VALUES(?1,?2,'task',?3)",params![id,action,object])?;
                }
                admitted.len()
            } else {
                tx.execute("INSERT INTO workspace_mcp_approved_objects(grant_id,action,object_kind,object_id)
              SELECT DISTINCT ?1,p.action,p.object_kind,p.object_id FROM workspace_role_permissions p
              JOIN workspace_mcp_client_actions c ON c.client_id=?2 AND c.action=p.action
              WHERE p.principal_id=?3 AND p.workspace_id=?4 AND p.project_id IS ?5 AND p.action=?6",
              params![id,req.client_id,actor.principal_id,req.workspace_id,req.project_id,action])?
            };
            if changed == 0 {
                return Err(NO_PERMISSION);
            }
            tx.execute(
                "INSERT INTO workspace_mcp_grant_actions VALUES(?1,?2)",
                params![id, action],
            )?;
        }
        tx.execute("INSERT INTO workspace_mcp_connections(grant_id,code_sha256,requested_at,purpose) VALUES(?1,?2,?3,?4)",
          params![id,digest(code.as_bytes()),now,req.purpose])?;
        if let Some(application) = &req.application_id {
            tx.execute(
                "UPDATE workspace_mcp_applications SET approved_grant_id=?2 WHERE id=?1",
                params![application, id],
            )?;
        }
        record(
            &tx,
            &actor.principal_id,
            now,
            "delegation.request",
            &id,
            &req.purpose,
            Value::Null,
            json!({"status":"pending_connection","expires_at":end}),
        )?;
        tx.commit()?;
        Ok(
            json!({"grant_id":id,"connection_code":code,"status":"pending_connection","expires_at":end}),
        )
    }

    pub(crate) fn connect_role_delegation(
        &mut self,
        bearer: &str,
        req: ConnectionRequest,
        now: i64,
    ) -> Result<Value, Error> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if !role_authority(&tx)? {
            return Err(NO_PERMISSION);
        }
        note_role_losses(&tx, now)?;
        let (person,client,end):(String,String,i64)=tx.query_row(
            "SELECT g.principal_id,g.client_id,g.expires_at FROM workspace_mcp_grants g
             JOIN workspace_mcp_clients c ON c.id=g.client_id AND c.disabled_at IS NULL AND c.token_sha256=?2
             JOIN workspace_mcp_connections s ON s.grant_id=g.id AND s.connected_at IS NULL
             JOIN workspace_principals u ON u.id=g.principal_id AND u.active=1 AND u.kind='person'
             LEFT JOIN workbench_accounts w ON w.principal_id=u.id
             WHERE g.id=?1 AND g.revoked_at IS NULL AND s.invalidated_at IS NULL AND g.expires_at>?4
               AND s.code_sha256=?3 AND COALESCE(w.active,1)=1
               AND EXISTS(SELECT 1 FROM workspace_mcp_approved_objects a WHERE a.grant_id=g.id AND a.lost_at IS NULL)",
             params![req.grant_id,digest(bearer.as_bytes()),digest(req.code.as_bytes()),now],
             |r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?.ok_or(NO_PERMISSION)?;
        let token = session_secret()?;
        tx.execute(
            "INSERT INTO workspace_identities(channel,issuer,tenant,subject,principal_id)
          VALUES('mcp_user','workspace-delegation','local',?1,?2)",
            params![req.grant_id, person],
        )?;
        tx.execute("INSERT INTO workspace_access_tokens(token_sha256,channel,issuer,tenant,subject,audience,client_id,grant_id,expires_at)
          VALUES(?1,'mcp_user','workspace-delegation','local',?2,?3,?4,?2,?5)",
          params![digest(token.as_bytes()),req.grant_id,MCP_AUDIENCE,client,end])?;
        tx.execute(
            "UPDATE workspace_mcp_connections SET connected_at=?2 WHERE grant_id=?1",
            params![req.grant_id, now],
        )?;
        record(
            &tx,
            &format!("client:{client}"),
            now,
            "delegation.connect",
            &req.grant_id,
            &client,
            json!({"status":"pending_connection"}),
            json!({"status":"active","principal_id":person}),
        )?;
        tx.commit()?;
        Ok(json!({"token":token,"expires_at":end,"status":"active"}))
    }
}
