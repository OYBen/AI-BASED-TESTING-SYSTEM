use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};

use super::{Store, workspace_scope::task_scope};
use crate::human_api::HumanPolicy;
use crate::{
    evidence::{digest, valid_digest},
    model::Error,
};

pub(crate) const WORKBENCH_AUDIENCE: &str = "abts-workbench-local";
pub(crate) const MCP_AUDIENCE: &str = "abts-mcp-workspace-local";
pub(crate) const TASK_READ: &str = "task.read";
pub(crate) const TASK_LIST: &str = "task.list";
pub(crate) const EVIDENCE_READ: &str = "task.evidence.read";

const FORBIDDEN: Error = Error::Forbidden("workspace authorization denied");

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum LocalChannel {
    Workbench,
    Dingtalk,
    McpUser,
    McpService,
}

impl LocalChannel {
    fn as_str(self) -> &'static str {
        match self {
            Self::Workbench => "workbench",
            Self::Dingtalk => "dingtalk",
            Self::McpUser => "mcp_user",
            Self::McpService => "mcp_service",
        }
    }

    fn kind(self) -> &'static str {
        match self {
            Self::McpService => "service",
            Self::Workbench | Self::Dingtalk | Self::McpUser => "person",
        }
    }
}

#[derive(Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Enrollment {
    Principal {
        principal_id: String,
        kind: String,
    },
    SetPrincipalActive {
        principal_id: String,
        active: bool,
    },
    Identity {
        principal_id: String,
        channel: LocalChannel,
        issuer: String,
        tenant: String,
        subject: String,
    },
    SetIdentityActive {
        channel: LocalChannel,
        issuer: String,
        tenant: String,
        subject: String,
        active: bool,
    },
    Permission {
        principal_id: String,
        workspace_id: String,
        project_id: Option<String>,
        action: String,
        object_kind: String,
        object_id: String,
    },
    RevokePermission {
        principal_id: String,
        workspace_id: String,
        project_id: Option<String>,
        action: String,
        object_kind: String,
        object_id: String,
    },
    Delegation {
        grant_id: String,
        principal_id: String,
        client_id: String,
        workspace_id: String,
        project_id: Option<String>,
        expires_at: i64,
        actions: Vec<String>,
    },
    Token {
        token_sha256: String,
        channel: LocalChannel,
        issuer: String,
        tenant: String,
        subject: String,
        audience: String,
        client_id: Option<String>,
        grant_id: Option<String>,
        expires_at: i64,
    },
    DingTalkBridge {
        token_sha256: String,
        app_id: String,
        corp_id: String,
        expires_at: i64,
    },
    DingTalkConversation {
        app_id: String,
        corp_id: String,
        conversation_id: String,
        workspace_id: String,
        project_id: Option<String>,
    },
    SetActionRule {
        workspace_id: String,
        action: String,
        mode: String,
        expected_version: i64,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Configure {
    pub(crate) reason: String,
    pub(crate) enrollment: Enrollment,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RevokeDelegation {
    pub(crate) expected_version: i64,
    pub(crate) reason: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct McpIdentity {
    pub(crate) principal_id: String,
    client_id: String,
    pub(crate) grant_id: Option<String>,
    token_sha256: String,
}

struct Grant {
    principal_id: String,
    client_id: String,
    workspace_id: String,
    project_id: Option<String>,
    version: i64,
    expires_at: i64,
    revoked_at: Option<i64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DingTalkCaller {
    pub(crate) corp_id: String,
    pub(crate) conversation_id: String,
    pub(crate) sender_staff_id: String,
}

pub(crate) struct DingTalkIdentity {
    pub(crate) managed_segment: Option<i64>,
    pub(crate) principal_id: String,
    pub(crate) workspace_id: String,
    pub(crate) project_id: Option<String>,
    pub(crate) source_instance: String,
    pub(crate) app_id: String,
}

#[derive(Serialize)]
pub(crate) struct PendingAction {
    pub(crate) id: i64,
    pub(crate) status: String,
    pub(crate) expires_at: i64,
}

pub(crate) struct ActionRequest {
    pub(crate) task_id: i64,
    pub(crate) action: String,
    pub(crate) request_key: String,
    pub(crate) input_sha256: String,
    pub(crate) expected_business_version: i64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ConfirmAction {
    pub(crate) expected_input_sha256: String,
    pub(crate) reason: String,
}

struct Audit<'a> {
    principal_id: Option<&'a str>,
    channel: &'a str,
    client_id: Option<&'a str>,
    grant_id: Option<&'a str>,
    grant_version: Option<i64>,
    workspace_id: Option<&'a str>,
    project_id: Option<&'a str>,
    object_kind: &'a str,
    object_id: &'a str,
    object_version: Option<i64>,
    action: &'a str,
    reason: &'a str,
}

impl Audit<'_> {
    fn write(&self, db: &Connection, now: i64, allowed: bool) -> Result<(), Error> {
        db.execute(
            "INSERT INTO workspace_authorization_audit
                (at, principal_id, channel, client_id, grant_id, grant_version,
                 workspace_id, project_id, object_kind, object_id, object_version, action, outcome, reason)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
            params![now, self.principal_id, self.channel, self.client_id, self.grant_id,
                self.grant_version, self.workspace_id, self.project_id, self.object_kind, self.object_id,
                self.object_version, self.action, if allowed { "allowed" } else { "denied" }, self.reason],
        )?;
        Ok(())
    }
}

fn key(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 256
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b':'))
}

pub(super) fn identity_part(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 256
        && !value.chars().any(|c| c.is_control() || c.is_whitespace())
}

fn reason(value: &str) -> bool {
    !value.trim().is_empty() && value.len() <= 1000 && !value.chars().any(char::is_control)
}

fn login_digest(bearer: &str) -> Result<String, Error> {
    if !(32..=512).contains(&bearer.len()) || !bearer.bytes().all(|byte| byte.is_ascii_graphic()) {
        return Err(Error::Unauthorized);
    }
    Ok(digest(bearer.as_bytes()))
}

pub(super) fn scope_exists(
    db: &Connection,
    workspace: &str,
    project: Option<&str>,
) -> Result<bool, Error> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM workspaces w WHERE w.id = ?1 AND w.status = 'active'
         AND (?2 IS NULL OR EXISTS(SELECT 1 FROM workspace_projects p
                     WHERE p.workspace_id = w.id AND p.id = ?2 AND p.status = 'active')))",
        params![workspace, project],
        |row| row.get(0),
    )?)
}

fn person(db: &Connection, principal_id: &str) -> Result<bool, Error> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM workspace_principals WHERE id = ?1 AND kind = 'person' AND active = 1)",
        [principal_id], |row| row.get(0),
    )?)
}

pub(crate) fn require_workspace_permission(
    db: &Connection,
    principal_id: &str,
    action: &str,
    workspace_id: &str,
    project_id: Option<&str>,
    object_kind: &str,
    object_id: &str,
) -> Result<(), Error> {
    if !scope_exists(db, workspace_id, project_id)? {
        return Err(FORBIDDEN);
    }
    if super::workbench_accounts::browser_system_authority(principal_id) { return Ok(()); }
    let allowed = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM effective_workspace_permissions p JOIN workspace_principals a ON a.id = p.principal_id
         WHERE p.principal_id = ?1 AND p.workspace_id = ?2 AND p.project_id IS ?3 AND p.action = ?4
           AND p.object_kind = ?5 AND (p.object_id = ?6 OR p.object_id = '*') AND p.active = 1 AND a.active = 1
           AND (a.kind = 'person' OR p.action IN ('task.read', 'task.list', 'task.evidence.read')))",
        params![principal_id, workspace_id, project_id, action, object_kind, object_id],
        |row| row.get::<_, bool>(0),
    )?;
    if !allowed
        && !super::workspace_roles::role_authority(db)?
        && object_kind == "task"
        && matches!(
            action,
            "task.read" | "task.list" | "task.evidence.read" | "report_snapshot.read"
        )
        && let Some(project) = project_id
    {
        return require_workspace_permission(
            db,
            principal_id,
            "project.read",
            workspace_id,
            Some(project),
            "project",
            project,
        );
    }
    if allowed { Ok(()) } else { Err(FORBIDDEN) }
}

fn grant(db: &Connection, id: &str) -> Result<Option<Grant>, Error> {
    Ok(db.query_row(
        "SELECT principal_id, client_id, workspace_id, project_id, version, expires_at, revoked_at
         FROM workspace_mcp_grants WHERE id = ?1",
        [id],
        |row| Ok(Grant {
            principal_id: row.get(0)?, client_id: row.get(1)?, workspace_id: row.get(2)?,
            project_id: row.get(3)?, version: row.get(4)?, expires_at: row.get(5)?, revoked_at: row.get(6)?,
        }),
    ).optional()?)
}

impl Store {
    pub(crate) fn authenticate_workspace(&self, bearer: &str) -> Result<String, Error> {
        let now = crate::unix_seconds()?;
        if self.workspace_product_session {
            let secret = bearer
                .strip_prefix(super::workbench_accounts::INTERNAL_SESSION_PREFIX)
                .ok_or(Error::Unauthorized)?;
            return Ok(self.workbench_identity(secret, now)?.principal_id);
        }
        let token = login_digest(bearer)?;
        self.db.query_row(
            "SELECT a.id FROM workspace_access_tokens t
             JOIN workspace_identities i USING (channel, issuer, tenant, subject)
             JOIN workspace_principals a ON a.id = i.principal_id
             WHERE t.token_sha256 = ?1 AND t.channel = 'workbench' AND t.audience = ?2
               AND t.active = 1 AND i.active = 1 AND a.active = 1 AND a.kind = 'person' AND t.expires_at > ?3",
            params![token, WORKBENCH_AUDIENCE, now],
            |row| row.get(0),
        ).optional()?.ok_or(Error::Unauthorized)
    }

    pub(crate) fn workbench_platform_reader(&self, bearer: &str) -> Result<bool, Error> {
        let Some(secret) = bearer.strip_prefix(super::workbench_accounts::INTERNAL_SESSION_PREFIX)
        else {
            return Ok(false);
        };
        if !self.workspace_product_session {
            return Ok(false);
        }
        let identity = self.workbench_identity(secret, crate::unix_seconds()?)?;
        if identity.superadministrator && !identity.password_change_required { return Ok(true); }
        if super::workspace_roles::role_authority(&self.db)? {
            return Ok(!identity.password_change_required && self.db.query_row(
                "SELECT EXISTS(SELECT 1 FROM workspace_role_permissions WHERE principal_id=?1
                  AND workspace_id IS NULL AND action='platform.catalog.read')",
                [&identity.principal_id],|r|r.get::<_,bool>(0))?);
        }
        Ok(identity.superadministrator && !identity.password_change_required)
    }

    pub(crate) fn authenticate_mcp_workspace(
        &self,
        bearer: &str,
        now: i64,
    ) -> Result<McpIdentity, Error> {
        let identity = mcp_identity(&self.db, &login_digest(bearer)?, now)?;
        if let Some(grant_id) = &identity.grant_id {
            let record = grant(&self.db, grant_id)?.ok_or(FORBIDDEN)?;
            if record.revoked_at.is_some()
                || record.expires_at <= now
                || record.principal_id != identity.principal_id
                || record.client_id != identity.client_id
            {
                audit_mcp(
                    &self.db,
                    &identity,
                    Some(&record.workspace_id),
                    record.project_id.as_deref(),
                    "delegation",
                    grant_id,
                    Some(record.version),
                    "mcp.request",
                    false,
                    now,
                )?;
                return Err(FORBIDDEN);
            }
        }
        Ok(identity)
    }

    pub(crate) fn authenticate_dingtalk_workspace(
        &self,
        bearer: &str,
        caller: &DingTalkCaller,
        now: i64,
    ) -> Result<DingTalkIdentity, Error> {
        if ![
            &caller.corp_id,
            &caller.conversation_id,
            &caller.sender_staff_id,
        ]
        .into_iter()
        .all(|part| identity_part(part))
        {
            return Err(Error::BadRequest("invalid DingTalk identity"));
        }
        let bridge_token = login_digest(bearer)?;
        let app_id: String = self
            .db
            .query_row(
                "SELECT app_id FROM workspace_dingtalk_bridges WHERE token_sha256 = ?1
             AND corp_id = ?2 AND active = 1 AND expires_at > ?3",
                params![bridge_token, caller.corp_id, now],
                |row| row.get(0),
            )
            .optional()?
            .ok_or(Error::Unauthorized)?;
        if super::dingtalk_integration::holds_managed_application(&self.db,&app_id)? {
            return Err(Error::Conflict("managed DingTalk receiver already owns the application"));
        }
        let resolved: Option<(String, String, Option<String>)> = self.db.query_row(
            "SELECT a.id, c.workspace_id, c.project_id FROM workspace_dingtalk_conversations c
             JOIN workspace_identities i ON i.channel = 'dingtalk' AND i.issuer = c.app_id AND i.tenant = c.corp_id
             JOIN workspace_principals a ON a.id = i.principal_id
             WHERE c.app_id = ?1 AND c.corp_id = ?2 AND c.conversation_id = ?3 AND c.active = 1
             AND i.subject = ?4 AND i.active = 1 AND a.active = 1 AND a.kind = 'person'
             AND (NOT EXISTS(SELECT 1 FROM workspace_role_authority WHERE mode='roles') OR
                    NOT EXISTS(SELECT 1 FROM workbench_accounts w WHERE w.principal_id=a.id AND w.active=0))
             AND (NOT EXISTS(SELECT 1 FROM master_pilot_sender_restorations r WHERE r.principal_id=a.id)
                OR EXISTS(SELECT 1 FROM master_pilot_sender_active r WHERE r.principal_id=a.id AND r.app_id=?1
                    AND r.corp_id=?2 AND r.conversation_id=?3 AND r.sender_staff_id=?4 AND (r.until_revoked=1 OR r.expires_at>?5)))",
            params![app_id, caller.corp_id, caller.conversation_id, caller.sender_staff_id, now],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        ).optional()?;
        let Some((principal_id, workspace_id, project_id)) = resolved else {
            Audit {
                principal_id: None,
                channel: "dingtalk",
                client_id: Some(&app_id),
                grant_id: None,
                grant_version: None,
                workspace_id: None,
                project_id: None,
                object_kind: "conversation",
                object_id: &caller.conversation_id,
                object_version: None,
                action: "resolve_identity",
                reason: "current sender identity or conversation binding unavailable",
            }
            .write(&self.db, now, false)?;
            return Err(FORBIDDEN);
        };
        let (managed, scoped_token, segment): (bool, bool, Option<i64>) = self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM master_dingtalk_route_windows
                        WHERE app_id=?1 AND corp_id=?2 AND conversation_id=?3),
                    EXISTS(SELECT 1 FROM master_dingtalk_route_windows WHERE token_sha256=?4),
                    (SELECT x.segment_id FROM master_dingtalk_route_windows x
                      JOIN conversation_segments s ON s.id=x.segment_id AND s.deactivated_at IS NULL
                      JOIN conversation_audience a ON a.segment_id=s.id AND a.principal_id=x.principal_id
                        AND a.revoked_at IS NULL AND a.eligible_from<=?7
                      WHERE x.app_id=?1 AND x.corp_id=?2 AND x.conversation_id=?3 AND x.token_sha256=?4
                        AND x.principal_id=?5 AND x.sender_staff_id=?6 AND x.closed_at IS NULL AND x.expires_at>?7
                        AND s.workspace_id=?8 AND s.project_id IS ?9 AND s.body_allowed=1)",
            params![app_id, caller.corp_id,caller.conversation_id,bridge_token,principal_id,caller.sender_staff_id,now,workspace_id,project_id],
            |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?)),
        )?;
        if (managed || scoped_token) && segment.is_none() {
            return Err(FORBIDDEN);
        }

        let serialized = serde_json::to_vec(&[&app_id, &caller.corp_id])?;
        Ok(DingTalkIdentity {
            managed_segment:segment,
            principal_id,
            workspace_id,
            project_id,
            source_instance: format!("dingtalk:{}", digest(&serialized)),
            app_id,
        })
    }

    pub(crate) fn record_dingtalk_intake(
        &self,
        caller: &DingTalkCaller,
        identity: &DingTalkIdentity,
        allowed: bool,
        now: i64,
    ) -> Result<(), Error> {
        Audit {
            principal_id: Some(&identity.principal_id),
            channel: "dingtalk",
            client_id: Some(&identity.app_id),
            grant_id: None,
            grant_version: None,
            workspace_id: Some(&identity.workspace_id),
            project_id: identity.project_id.as_deref(),
            object_kind: "conversation",
            object_id: &caller.conversation_id,
            object_version: None,
            action: "task.create",
            reason: "verified bridge, sender and current conversation scope",
        }
        .write(&self.db, now, allowed)
    }
}

fn mcp_identity(db: &Connection, token: &str, now: i64) -> Result<McpIdentity, Error> {
    let role_mode = super::workspace_roles::role_authority(db)?;
    db.query_row(
        "SELECT a.id, t.client_id, t.grant_id FROM workspace_access_tokens t
         JOIN workspace_identities i USING (channel, issuer, tenant, subject)
         JOIN workspace_principals a ON a.id = i.principal_id
         WHERE t.token_sha256 = ?1 AND t.audience = ?2 AND t.active = 1 AND i.active = 1 AND a.active = 1
         AND t.expires_at > ?3 AND ((t.channel = 'mcp_user' AND a.kind = 'person')
                                OR (t.channel = 'mcp_service' AND a.kind = 'service'))
         AND (NOT ?4 OR (EXISTS(SELECT 1 FROM workspace_mcp_clients c WHERE c.id=t.client_id AND c.disabled_at IS NULL)
            AND NOT EXISTS(SELECT 1 FROM workbench_accounts w WHERE w.principal_id=a.id AND w.active=0)
            AND (t.grant_id IS NULL OR EXISTS(SELECT 1 FROM workspace_mcp_connections s WHERE s.grant_id=t.grant_id
                               AND s.connected_at IS NOT NULL AND s.invalidated_at IS NULL))))",
        params![token, MCP_AUDIENCE, now,role_mode],
        |row| Ok(McpIdentity { principal_id: row.get(0)?, client_id: row.get(1)?,
            grant_id: row.get(2)?, token_sha256: token.to_owned() }),
    ).optional()?.ok_or(Error::Unauthorized)
}

fn mcp_grant_version(
    db: &Connection,
    identity: &McpIdentity,
    now: i64,
    workspace: &str,
    project: Option<&str>,
    kind: &str,
    id: &str,
    action: &str,
) -> Result<Option<i64>, Error> {
    if mcp_identity(db, &identity.token_sha256, now)? != *identity {
        return Err(Error::Unauthorized);
    }
    super::workspace_delegation::check_client_action(db,&identity.client_id,identity.grant_id.as_deref(),
        workspace,project,kind,id,action)?;
    if let Some(grant_id) = &identity.grant_id {
        let record = grant(db, grant_id)?.ok_or(FORBIDDEN)?;
        let action_allowed = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM workspace_mcp_grant_actions WHERE grant_id = ?1 AND action = ?2)",
            params![grant_id, action], |row| row.get::<_, bool>(0),
        )?;
        if record.principal_id != identity.principal_id
            || record.client_id != identity.client_id
            || record.workspace_id != workspace
            || (record.project_id.as_deref() != project && !super::workspace_delegation::member_workspace_grant(db,Some(grant_id))?)
            || record.revoked_at.is_some()
            || record.expires_at <= now
            || !action_allowed
        {
            return Err(FORBIDDEN);
        }
        require_workspace_permission(
            db,
            &identity.principal_id,
            action,
            workspace,
            project,
            kind,
            id,
        )?;
        return Ok(Some(record.version));
    }
    require_workspace_permission(
        db,
        &identity.principal_id,
        action,
        workspace,
        project,
        kind,
        id,
    )?;
    Ok(None)
}

fn audit_mcp(
    db: &Connection,
    identity: &McpIdentity,
    workspace: Option<&str>,
    project: Option<&str>,
    kind: &str,
    id: &str,
    object_version: Option<i64>,
    action: &str,
    allowed: bool,
    now: i64,
) -> Result<(), Error> {
    let version = match &identity.grant_id {
        Some(id) => grant(db, id)?.map(|record| record.version),
        None => None,
    };
    Audit {
        principal_id: Some(&identity.principal_id),
        channel: if identity.grant_id.is_some() {
            "mcp_user"
        } else {
            "mcp_service"
        },
        client_id: Some(&identity.client_id),
        grant_id: identity.grant_id.as_deref(),
        grant_version: version,
        workspace_id: workspace,
        project_id: project,
        object_kind: kind,
        object_id: id,
        object_version,
        action,
        reason: if allowed {
            "current credential and object grants matched"
        } else {
            "current credential, delegation scope or object grant did not match"
        },
    }
    .write(db, now, allowed)?;
    if allowed && let Some(grant_id)=&identity.grant_id {
        db.execute("UPDATE workspace_mcp_connections SET last_used_at=?2 WHERE grant_id=?1",params![grant_id,now])?;
    }
    Ok(())
}

impl Store {
    pub(crate) fn workbench_intake_workspace(
        &mut self, principal_id:&str, request:super::workspace_scope::WorkspaceIntake, now:i64,
    ) -> Result<(super::workspace_scope::WorkspaceTask,bool),Error> {
        let project=request.project_id.as_deref();
        let kind=if project.is_some() {"project"} else {"workspace"};
        let object=project.unwrap_or(&request.workspace_id);
        let decision=require_workspace_permission(&self.db,principal_id,"task.create",
            &request.workspace_id,project,kind,object);
        Audit {
            principal_id:Some(principal_id),channel:"workbench",client_id:None,grant_id:None,grant_version:None,
            workspace_id:Some(&request.workspace_id),project_id:project,object_kind:kind,object_id:object,
            object_version:None,action:"task.create",
            reason:if decision.is_ok() {"current principal and scope permit task intake"} else {"current principal or scope does not permit task intake"},
        }.write(&self.db,now,decision.is_ok())?;
        decision?;
        self.intake_workspace(principal_id,&format!("workbench:{principal_id}"),request,now)
    }

    pub(crate) fn mcp_intake_workspace(
        &mut self, identity:&McpIdentity, request:super::workspace_scope::WorkspaceIntake, now:i64,
    ) -> Result<(super::workspace_scope::WorkspaceTask,bool),Error> {
        if !super::workspace_roles::role_authority(&self.db)? {
            return Err(Error::Forbidden("role-based MCP intake is not enabled"));
        }
        let workspace=request.workspace_id.clone();
        let project=request.project_id.clone();
        let kind=if project.is_some() {"project"} else {"workspace"};
        let object=project.as_deref().unwrap_or(&workspace);
        let decision=mcp_grant_version(&self.db,identity,now,&workspace,project.as_deref(),kind,object,"task.create");
        let attempted=decision.and_then(|_|self.intake_workspace(&identity.principal_id,
            &format!("mcp:{}:{}",identity.client_id,identity.principal_id),request,now));
        audit_mcp(&self.db,identity,Some(&workspace),project.as_deref(),kind,object,None,"task.create",attempted.is_ok(),now)?;
        attempted
    }

    pub(crate) fn mcp_clarify_workspace(
        &mut self, identity:&McpIdentity, task:i64, request:crate::plan_api::Clarify, now:i64,
    ) -> Result<(crate::plan_api::Plan,bool),Error>{
        if !super::workspace_roles::role_authority(&self.db)? {
            return Err(Error::Forbidden("role-based MCP clarification is not enabled"));
        }
        let scope=task_scope(&self.db,task)?.ok_or(Error::NotFound)?;
        let kind="task";
        let id=task.to_string();
        let project=scope.delivery_project_id.as_deref();
        let decision=mcp_grant_version(&self.db,identity,now,&scope.workspace_id,project,kind,&id,"task.clarify");
        let attempted=decision.and_then(|_|self.clarify_plan(task,request,now,
            &super::human::HumanActor::workspace(&identity.principal_id,"leader",scope.scope_version)));
        audit_mcp(&self.db,identity,Some(&scope.workspace_id),project,kind,&id,Some(scope.scope_version),
            "task.clarify",attempted.is_ok(),now)?;
        attempted
    }

    pub(crate) fn revoke_workspace_delegation(
        &mut self,
        workbench_token: &str,
        id: &str,
        request: RevokeDelegation,
        now: i64,
    ) -> Result<i64, Error> {
        self.change_workspace_delegation(workbench_token, id, request, now, false)
    }

    pub(crate) fn restrict_workspace_delegation(
        &mut self,
        workbench_token: &str,
        id: &str,
        request: RevokeDelegation,
        now: i64,
    ) -> Result<i64, Error> {
        self.change_workspace_delegation(workbench_token, id, request, now, true)
    }

    fn change_workspace_delegation(
        &mut self,
        workbench_token: &str,
        id: &str,
        request: RevokeDelegation,
        now: i64,
        query_only: bool,
    ) -> Result<i64, Error> {
        let owner = self.authenticate_workspace(workbench_token)?;
        if !key(id) || !reason(&request.reason) || request.expected_version < 1 {
            return Err(Error::BadRequest("invalid delegation change"));
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let record = grant(&tx, id)?
            .filter(|record| record.principal_id == owner)
            .ok_or(Error::NotFound)?;
        if record.version != request.expected_version {
            return Err(Error::Conflict("delegation version changed"));
        }
        if record.revoked_at.is_some() {
            if query_only {
                return Err(Error::Conflict("delegation is already revoked"));
            }
            return Ok(record.version);
        }
        let action = if query_only {
            let has_query: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM workspace_mcp_grant_actions WHERE grant_id=?1 AND action='task.read')",
                [id], |row| row.get(0),
            )?;
            if record.expires_at <= now || !has_query {
                return Err(Error::Conflict(
                    "an active existing query permission is required",
                ));
            }
            let removed = tx.execute(
                "DELETE FROM workspace_mcp_grant_actions WHERE grant_id=?1 AND action NOT IN ('task.read','task.list')",
                [id],
            )?;
            if removed == 0 {
                return Ok(record.version);
            }
            tx.execute(
                "UPDATE workspace_mcp_grants SET version=version+1 WHERE id=?1",
                [id],
            )?;
            "delegation.restrict"
        } else {
            tx.execute(
                "UPDATE workspace_mcp_grants SET revoked_at = ?2, version = version + 1 WHERE id = ?1",
                params![id, now],
            )?;
            "delegation.revoke"
        };
        tx.execute("UPDATE workspace_action_confirmations SET status = 'invalidated' WHERE grant_id = ?1 AND status = 'pending'",
            [id])?;
        let new_version = record.version + 1;
        Audit {
            principal_id: Some(&owner),
            channel: "workbench",
            client_id: Some(&record.client_id),
            grant_id: Some(id),
            grant_version: Some(new_version),
            workspace_id: Some(&record.workspace_id),
            project_id: record.project_id.as_deref(),
            object_kind: "delegation",
            object_id: id,
            object_version: Some(new_version),
            action,
            reason: &request.reason,
        }
        .write(&tx, now, true)?;
        tx.commit()?;
        Ok(new_version)
    }

    pub(crate) fn workspace_task_business_version(&self, id: i64) -> Result<i64, Error> {
        task_business_version(&self.db, id)
    }

    pub(crate) fn workspace_workbench_evidence(
        &self,
        principal: &str,
        id: i64,
        attempt: i64,
        digest: &str,
        now: i64,
    ) -> Result<Vec<u8>, Error> {
        super::workspace_duties::require_evidence_duty(&self.db,principal,id,attempt,digest,now)?;
        let scope = super::workspace_direct::evidence_scope(&self.db, id, attempt)?;
        let object_id = id.to_string();
        let result = require_workspace_permission(
            &self.db,
            principal,
            EVIDENCE_READ,
            &scope.workspace_id,
            scope.delivery_project_id.as_deref(),
            "task",
            &object_id,
        )
        .map_err(|error| {
            if matches!(error, Error::Forbidden(_)) {
                Error::NotFound
            } else {
                error
            }
        })
        .and_then(|()| self.workspace_scoped_evidence(id, attempt, digest));
        Audit {
            principal_id: Some(principal),
            channel: "workbench",
            client_id: None,
            grant_id: None,
            grant_version: None,
            workspace_id: Some(&scope.workspace_id),
            project_id: scope.delivery_project_id.as_deref(),
            object_kind: "task",
            object_id: &object_id,
            object_version: Some(scope.scope_version),
            action: EVIDENCE_READ,
            reason: "current object permission and attachment reference",
        }
        .write(&self.db, now, result.is_ok())?;
        result
    }

    pub(crate) fn authorize_workspace_mcp_task(
        &self,
        identity: &McpIdentity,
        id: i64,
        action: &str,
        now: i64,
    ) -> Result<(), Error> {
        self.authorize_workspace_mcp_object(identity, id, None, action, now)
    }

    pub(crate) fn authorize_workspace_mcp_evidence(
        &self,
        identity: &McpIdentity,
        id: i64,
        attempt: i64,
        now: i64,
    ) -> Result<(), Error> {
        self.authorize_workspace_mcp_object(identity, id, Some(attempt), EVIDENCE_READ, now)
    }

    fn authorize_workspace_mcp_object(
        &self,
        identity: &McpIdentity,
        id: i64,
        attempt: Option<i64>,
        action: &str,
        now: i64,
    ) -> Result<(), Error> {
        let scope = if let Some(attempt) = attempt {
            match super::workspace_direct::evidence_scope(&self.db, id, attempt) {
                Ok(scope) => Some(scope),
                Err(Error::NotFound) => None,
                Err(error) => return Err(error),
            }
        } else {
            task_scope(&self.db, id)?
        };
        let task_id = id.to_string();
        let result = match &scope {
            Some(scope) => mcp_grant_version(
                &self.db,
                identity,
                now,
                &scope.workspace_id,
                scope.delivery_project_id.as_deref(),
                "task",
                &task_id,
                action,
            )
            .map(|_| ()),
            None => Err(Error::NotFound),
        };
        audit_mcp(
            &self.db,
            identity,
            scope.as_ref().map(|s| s.workspace_id.as_str()),
            scope
                .as_ref()
                .and_then(|s| s.delivery_project_id.as_deref()),
            "task",
            &task_id,
            scope.as_ref().map(|s| s.scope_version),
            action,
            result.is_ok(),
            now,
        )?;
        result
    }

    pub(crate) fn list_workspace_mcp_tasks(
        &self,
        identity: &McpIdentity,
        workspace: &str,
        project: Option<&str>,
        after: i64,
        now: i64,
    ) -> Result<Vec<i64>, Error> {
        let kind = if project.is_some() {
            "project"
        } else {
            "workspace"
        };
        let id = project.unwrap_or(workspace);
        let result = mcp_grant_version(
            &self.db, identity, now, workspace, project, kind, id, TASK_LIST,
        );
        audit_mcp(
            &self.db,
            identity,
            Some(workspace),
            project,
            kind,
            id,
            None,
            TASK_LIST,
            result.is_ok(),
            now,
        )?;
        result?;
        let readable = match identity.grant_id.as_deref() {
            Some(grant_id) => self.db.query_row(
                "SELECT EXISTS(SELECT 1 FROM workspace_mcp_grant_actions WHERE grant_id = ?1 AND action = ?2)",
                params![grant_id, TASK_READ], |row| row.get::<_, bool>(0),
            )?,
            None => true,
        };
        if !readable {
            return Ok(Vec::new());
        }
        let mut statement = self.db.prepare(
            "SELECT s.task_id FROM task_scopes s WHERE s.workspace_id = ?1 AND (s.delivery_project_id IS ?2 OR (?8 AND ?2 IS NULL))
              AND s.task_id > ?3 AND EXISTS(SELECT 1 FROM effective_workspace_permissions p
                   WHERE p.principal_id = ?4 AND p.workspace_id = s.workspace_id AND p.project_id IS s.delivery_project_id
                   AND p.action = ?5 AND p.object_kind = 'task' AND p.active = 1
                   AND p.object_id IN ('*', CAST(s.task_id AS TEXT)))
              AND (NOT ?6 OR ?7 IS NULL OR EXISTS(SELECT 1 FROM workspace_mcp_approved_objects a
                   WHERE a.grant_id=?7 AND a.action=?5 AND a.object_kind='task'
                     AND a.object_id IN ('*', CAST(s.task_id AS TEXT)) AND a.lost_at IS NULL))
              ORDER BY s.task_id LIMIT 100"
        )?;
        let rows = statement.query_map(
            params![workspace, project, after, identity.principal_id, TASK_READ,
                super::workspace_roles::role_authority(&self.db)?,identity.grant_id,
                super::workspace_delegation::member_workspace_grant(&self.db,identity.grant_id.as_deref())?],
            |row| row.get(0),
        )?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    pub(crate) fn request_workspace_mcp_confirmation(
        &mut self,
        identity: &McpIdentity,
        request: ActionRequest,
        now: i64,
    ) -> Result<PendingAction, Error> {
        if !key(&request.action)
            || !key(&request.request_key)
            || !valid_digest(&request.input_sha256)
            || request.expected_business_version < 0
        {
            return Err(Error::BadRequest("invalid confirmation request"));
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let scope = task_scope(&tx, request.task_id)?;
        let object_id = request.task_id.to_string();
        let result = (|| {
            let grant_id = identity.grant_id.as_deref().ok_or(FORBIDDEN)?;
            let scope = scope.as_ref().ok_or(Error::NotFound)?;
            let grant_version = mcp_grant_version(
                &tx,
                identity,
                now,
                &scope.workspace_id,
                scope.delivery_project_id.as_deref(),
                "task",
                &object_id,
                &request.action,
            )?
            .ok_or(FORBIDDEN)?;
            let rule_version: i64 = tx.query_row(
                "SELECT version FROM workspace_action_rules WHERE workspace_id = ?1 AND action = ?2 AND mode = 'confirmation_required'",
                params![scope.workspace_id, request.action], |row| row.get(0),
            ).optional()?.ok_or(FORBIDDEN)?;
            if task_business_version(&tx, request.task_id)? != request.expected_business_version {
                return Err(Error::Conflict("task state changed"));
            }
            let expires_at = std::cmp::min(
                now + 600,
                grant(&tx, grant_id)?.ok_or(FORBIDDEN)?.expires_at,
            );
            tx.execute(
                "INSERT INTO workspace_action_confirmations
                 (grant_id, grant_version, token_sha256, request_key, workspace_id, task_id, scope_version,
                  business_version, action, rule_version, input_sha256, expires_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
                 ON CONFLICT (grant_id, request_key) DO NOTHING",
                params![grant_id, grant_version, identity.token_sha256, request.request_key, scope.workspace_id,
                    request.task_id, scope.scope_version, request.expected_business_version,
                    request.action, rule_version, request.input_sha256, expires_at],
            )?;
            tx.query_row(
                "SELECT id, status, expires_at FROM workspace_action_confirmations
                  WHERE grant_id = ?1 AND grant_version = ?2 AND token_sha256 = ?3 AND request_key = ?4
                  AND workspace_id = ?5 AND task_id = ?6 AND scope_version = ?7 AND business_version = ?8
                  AND action = ?9 AND rule_version = ?10 AND input_sha256 = ?11",
                params![grant_id, grant_version, identity.token_sha256, request.request_key, scope.workspace_id,
                    request.task_id, scope.scope_version, request.expected_business_version,
                    request.action, rule_version, request.input_sha256],
                |row| Ok(PendingAction { id: row.get(0)?, status: row.get(1)?, expires_at: row.get(2)? }),
            ).optional()?.ok_or(Error::Conflict("confirmation key already used for different inputs"))
        })();
        audit_mcp(
            &tx,
            identity,
            scope.as_ref().map(|s| s.workspace_id.as_str()),
            scope
                .as_ref()
                .and_then(|s| s.delivery_project_id.as_deref()),
            "task",
            &object_id,
            scope.as_ref().map(|s| s.scope_version),
            &request.action,
            result.is_ok(),
            now,
        )?;
        if matches!(result, Err(Error::Internal(_))) {
            return result;
        }
        tx.commit()?;
        result
    }

    pub(crate) fn confirm_workspace_mcp_action(
        &mut self,
        token: &str,
        id: i64,
        request: ConfirmAction,
        now: i64,
    ) -> Result<(), Error> {
        let approver = self.authenticate_workspace(token)?;
        if !reason(&request.reason) || !valid_digest(&request.expected_input_sha256) {
            return Err(Error::BadRequest("invalid action confirmation"));
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let pending = tx.query_row(
            "SELECT grant_id, grant_version, token_sha256, workspace_id, task_id, scope_version, business_version,
                     action, rule_version, input_sha256, expires_at, status
             FROM workspace_action_confirmations WHERE id = ?1", [id],
            |row| Ok(Confirmation {
                grant_id: row.get(0)?, grant_version: row.get(1)?, token_sha256: row.get(2)?, workspace_id: row.get(3)?,
                task_id: row.get(4)?, scope_version: row.get(5)?, business_version: row.get(6)?, action: row.get(7)?,
                rule_version: row.get(8)?, input_sha256: row.get(9)?, expires_at: row.get(10)?, status: row.get(11)?,
            }),
        ).optional()?.ok_or(Error::NotFound)?;
        let scope = task_scope(&tx, pending.task_id)?.ok_or(Error::NotFound)?;
        let task_id = pending.task_id.to_string();
        let confirm_action = format!("{}.confirm", pending.action);
        require_workspace_permission(
            &tx,
            &approver,
            &confirm_action,
            &scope.workspace_id,
            scope.delivery_project_id.as_deref(),
            "task",
            &task_id,
        )
        .map_err(|error| {
            if matches!(error, Error::Forbidden(_)) {
                Error::NotFound
            } else {
                error
            }
        })?;
        let result = (|| {
            let identity = mcp_identity(&tx, &pending.token_sha256, now)?;
            if identity.principal_id == approver {
                return Err(FORBIDDEN);
            }
            let latest = mcp_grant_version(
                &tx,
                &identity,
                now,
                &scope.workspace_id,
                scope.delivery_project_id.as_deref(),
                "task",
                &task_id,
                &pending.action,
            )?;
            let rule_matches: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM workspace_action_rules
                 WHERE workspace_id = ?1 AND action = ?2 AND version = ?3 AND mode = 'confirmation_required')",
                params![scope.workspace_id, pending.action, pending.rule_version], |row| row.get(0),
            )?;
            if pending.status != "pending"
                || pending.expires_at <= now
                || pending.workspace_id != scope.workspace_id
                || pending.scope_version != scope.scope_version
                || pending.business_version != task_business_version(&tx, pending.task_id)?
                || pending.input_sha256 != request.expected_input_sha256
                || latest != Some(pending.grant_version)
                || !rule_matches
            {
                return Err(Error::Conflict(
                    "confirmation no longer applies to current inputs or authorization",
                ));
            }
            tx.execute("UPDATE workspace_action_confirmations SET status = 'confirmed', confirmed_by = ?2, confirmed_at = ?3 WHERE id = ?1",
                params![id, approver, now])?;
            Ok(())
        })();
        let record = grant(&tx, &pending.grant_id)?;
        Audit {
            principal_id: Some(&approver),
            channel: "workbench",
            client_id: record.as_ref().map(|g| g.client_id.as_str()),
            grant_id: Some(&pending.grant_id),
            grant_version: record.as_ref().map(|g| g.version),
            workspace_id: Some(&scope.workspace_id),
            project_id: scope.delivery_project_id.as_deref(),
            object_kind: "task",
            object_id: &task_id,
            object_version: Some(scope.scope_version),
            action: &confirm_action,
            reason: if result.is_ok() {
                &request.reason
            } else {
                "confirmation failed current authorization or input checks"
            },
        }
        .write(&tx, now, result.is_ok())?;
        if matches!(result, Err(Error::Internal(_))) {
            return result;
        }
        tx.commit()?;
        result
    }
}

struct Confirmation {
    grant_id: String,
    grant_version: i64,
    token_sha256: String,
    workspace_id: String,
    task_id: i64,
    scope_version: i64,
    business_version: i64,
    action: String,
    rule_version: i64,
    input_sha256: String,
    expires_at: i64,
    status: String,
}

pub(crate) fn task_business_version(db: &Connection, task_id: i64) -> Result<i64, Error> {
    Ok(db.query_row(
        "SELECT coalesce(max(id), 0) FROM events WHERE task_id = ?1",
        [task_id],
        |row| row.get(0),
    )?)
}

pub(super) fn workspace_token_exists(db: &Connection, token: &str) -> Result<bool, Error> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM workspace_access_tokens WHERE token_sha256 = ?1
          UNION ALL SELECT 1 FROM workspace_dingtalk_bridges WHERE token_sha256 = ?1
          UNION ALL SELECT 1 FROM execution_node_credentials WHERE token_sha256 = ?1)",
        [token],
        |row| row.get(0),
    )?)
}

pub(super) fn new_token(db: &Connection, token: &str, policy: &HumanPolicy) -> Result<(), Error> {
    if !valid_digest(token) {
        return Err(Error::BadRequest("invalid token digest"));
    }
    let legacy = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM human_credentials WHERE token_sha256 = ?1)",
        [token],
        |row| row.get::<_, bool>(0),
    )?;
    if policy.reserved_digests.contains(token) || legacy || workspace_token_exists(db, token)? {
        return Err(Error::Conflict(
            "credential already enrolled for another use",
        ));
    }
    Ok(())
}

fn enrollment_conflict(err: rusqlite::Error) -> Error {
    if err.sqlite_error_code() == Some(rusqlite::ErrorCode::ConstraintViolation) {
        Error::Conflict("enrollment conflicts with current configuration")
    } else {
        err.into()
    }
}

fn ensure_scope(db: &Connection, workspace: &str, project: Option<&str>) -> Result<(), Error> {
    if scope_exists(db, workspace, project)? {
        Ok(())
    } else {
        Err(Error::NotFound)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct AccountPermission {
    workspace_id: String,
    project_id: Option<String>,
    action: String,
    object_kind: String,
    object_id: String,
    active: bool,
    reason: String,
}

pub(super) fn change_permission(
    db: &Connection,
    principal: &str,
    workspace: &str,
    project: Option<&str>,
    action: &str,
    object_kind: &str,
    object_id: &str,
    active: bool,
    now: i64,
) -> Result<usize, Error> {
    if super::workspace_roles::role_authority(db)? {
        return Err(Error::Conflict("assign a role instead of changing a direct permission"));
    }
    ensure_scope(db, workspace, project)?;
    if !key(action) || !key(object_kind) || (object_id != "*" && !identity_part(object_id)) {
        return Err(Error::BadRequest("invalid object grant"));
    }
    if !active {
        return Ok(db.execute(
            "UPDATE workspace_permissions SET active = 0 WHERE principal_id = ?1 AND workspace_id = ?2
             AND project_id IS ?3 AND action = ?4 AND object_kind = ?5 AND object_id = ?6",
            params![principal, workspace, project, action, object_kind, object_id],
        )?);
    }
    Ok(db.execute(
        "INSERT INTO workspace_permissions (principal_id, workspace_id, project_id, action, object_kind, object_id, granted_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7) ON CONFLICT DO UPDATE SET active = 1, granted_at = excluded.granted_at",
        params![principal, workspace, project, action, object_kind, object_id, now],
    ).map_err(enrollment_conflict)?)
}

impl Store {
    pub(crate) fn change_workbench_account_permission(
        &mut self,
        actor: &str,
        account: &str,
        input: AccountPermission,
        now: i64,
    ) -> Result<(), Error> {
        if !reason(&input.reason) {
            return Err(Error::BadRequest("an authorization reason is required"));
        }
        let account = super::workbench_accounts::username(account)?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (target, protected): (String, bool) = tx
            .query_row(
                "SELECT principal_id,superadministrator FROM workbench_accounts WHERE username=?1",
                [account],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?
            .ok_or(Error::NotFound)?;
        if protected || target == actor {
            return Err(Error::Forbidden(
                "administrators cannot grant themselves business permissions",
            ));
        }
        if change_permission(
            &tx,
            &target,
            &input.workspace_id,
            input.project_id.as_deref(),
            &input.action,
            &input.object_kind,
            &input.object_id,
            input.active,
            now,
        )? == 0
        {
            return Err(Error::NotFound);
        }
        let operation = if input.active {
            "permission.grant"
        } else {
            "permission.revoke"
        };
        Audit {
            principal_id: (actor != "infrastructure-bootstrap").then_some(actor),
            channel: "workbench",
            client_id: None,
            grant_id: None,
            grant_version: None,
            workspace_id: Some(&input.workspace_id),
            project_id: input.project_id.as_deref(),
            object_kind: &input.object_kind,
            object_id: &input.object_id,
            object_version: None,
            action: &format!("{operation}:{}", input.action),
            reason: &format!("{} | target principal: {target}", input.reason),
        }
        .write(&tx, now, true)?;
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn reject_workspace_token_overlap(&self, policy: &HumanPolicy) -> Result<(), Error> {
        for token in &policy.reserved_digests {
            if workspace_token_exists(&self.db, token)? {
                return Err(Error::Conflict(
                    "workspace credential overlaps configured service token",
                ));
            }
        }
        Ok(())
    }

    pub(crate) fn configure_workspace_auth(
        &mut self,
        request: Configure,
        policy: &HumanPolicy,
        now: i64,
    ) -> Result<(), Error> {
        if !reason(&request.reason) {
            return Err(Error::BadRequest("a configuration reason is required"));
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (operation, id) = match request.enrollment {
            Enrollment::Principal { principal_id, kind } => {
                if !key(&principal_id) || !matches!(kind.as_str(), "person" | "service") {
                    return Err(Error::BadRequest("invalid principal"));
                }
                tx.execute(
                    "INSERT INTO workspace_principals (id, kind) VALUES (?1, ?2)",
                    params![principal_id, kind],
                )
                .map_err(enrollment_conflict)?;
                ("principal.enroll", principal_id)
            }
            Enrollment::SetPrincipalActive {
                principal_id,
                active,
            } => {
                if !active && tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM workbench_accounts WHERE principal_id=?1 AND superadministrator=1)",
                    [&principal_id], |row| row.get::<_,bool>(0),
                )? {
                    return Err(Error::Forbidden("built-in superadmin is protected"));
                }
                if !active {super::workspace_memberships::guard_account_disablement(&tx,&principal_id)?;}
                let affected = tx.execute(
                    "UPDATE workspace_principals SET active = ?2 WHERE id = ?1
                     AND NOT EXISTS(SELECT 1 FROM workbench_accounts a WHERE a.principal_id=?1 AND a.deleted_at IS NOT NULL)",
                    params![principal_id, active],
                )?;
                if affected == 0 {
                    return Err(Error::NotFound);
                }
                if !active {
                    super::workspace_delegation::invalidate_user_mcp(&tx,&principal_id,now)?;
                    tx.execute(
                        "UPDATE workspace_action_confirmations SET status = 'invalidated'
                         WHERE status = 'pending' AND grant_id IN (SELECT id FROM workspace_mcp_grants WHERE principal_id = ?1)",
                        [&principal_id],
                    )?;
                }
                ("principal.set_active", principal_id)
            }
            Enrollment::Identity {
                principal_id,
                channel,
                issuer,
                tenant,
                subject,
            } => {
                if ![&issuer, &tenant, &subject]
                    .into_iter()
                    .all(|part| identity_part(part))
                {
                    return Err(Error::BadRequest("invalid identity attributes"));
                }
                let changed = tx.execute(
                    "INSERT INTO workspace_identities (channel, issuer, tenant, subject, principal_id)
                     SELECT ?1, ?2, ?3, ?4, id FROM workspace_principals WHERE id = ?5 AND kind = ?6
                     AND NOT EXISTS(SELECT 1 FROM workbench_accounts a WHERE a.principal_id=?5 AND a.deleted_at IS NOT NULL)",
                    params![channel.as_str(), issuer, tenant, subject, principal_id, channel.kind()],
                ).map_err(enrollment_conflict)?;
                if changed == 0 {
                    return Err(Error::BadRequest(
                        "principal type does not match the identity channel",
                    ));
                }
                ("identity.enroll", principal_id)
            }
            Enrollment::SetIdentityActive {
                channel,
                issuer,
                tenant,
                subject,
                active,
            } => {
                let changed = tx.execute(
                    "UPDATE workspace_identities SET active = ?5
                     WHERE channel = ?1 AND issuer = ?2 AND tenant = ?3 AND subject = ?4
                     AND NOT EXISTS(SELECT 1 FROM workbench_accounts a
                         WHERE a.principal_id=workspace_identities.principal_id AND a.deleted_at IS NOT NULL)",
                    params![channel.as_str(), issuer, tenant, subject, active],
                )?;
                if changed == 0 {
                    return Err(Error::NotFound);
                }
                if !active {
                    tx.execute(
                        "UPDATE workspace_action_confirmations SET status = 'invalidated' WHERE status = 'pending'
                         AND token_sha256 IN (SELECT token_sha256 FROM workspace_access_tokens
                            WHERE channel = ?1 AND issuer = ?2 AND tenant = ?3 AND subject = ?4)",
                        params![channel.as_str(), issuer, tenant, subject],
                    )?;
                }
                ("identity.set_active", subject)
            }
            Enrollment::Permission {
                principal_id,
                workspace_id,
                project_id,
                action,
                object_kind,
                object_id,
            } => {
                change_permission(
                    &tx,
                    &principal_id,
                    &workspace_id,
                    project_id.as_deref(),
                    &action,
                    &object_kind,
                    &object_id,
                    true,
                    now,
                )?;
                ("permission.grant", principal_id)
            }
            Enrollment::RevokePermission {
                principal_id,
                workspace_id,
                project_id,
                action,
                object_kind,
                object_id,
            } => {
                let affected = change_permission(
                    &tx,
                    &principal_id,
                    &workspace_id,
                    project_id.as_deref(),
                    &action,
                    &object_kind,
                    &object_id,
                    false,
                    now,
                )?;
                if affected == 0 {
                    return Err(Error::NotFound);
                }
                ("permission.revoke", principal_id)
            }
            Enrollment::Delegation {
                grant_id,
                principal_id,
                client_id,
                workspace_id,
                project_id,
                expires_at,
                actions,
            } => {
                if super::workspace_roles::role_authority(&tx)? {
                    return Err(Error::Conflict("delegation must be confirmed by its owner"));
                }
                ensure_scope(&tx, &workspace_id, project_id.as_deref())?;
                if !key(&grant_id)
                    || !identity_part(&client_id)
                    || expires_at <= now
                    || actions.is_empty()
                    || actions.len() > 64
                    || !actions.iter().all(|action| key(action))
                    || !person(&tx, &principal_id)?
                {
                    return Err(Error::BadRequest("invalid user delegation"));
                }
                tx.execute(
                    "INSERT INTO workspace_mcp_grants (id, principal_id, client_id, workspace_id, project_id, expires_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![grant_id, principal_id, client_id, workspace_id, project_id, expires_at],
                ).map_err(enrollment_conflict)?;
                for action in actions {
                    tx.execute("INSERT INTO workspace_mcp_grant_actions (grant_id, action) VALUES (?1, ?2)",
                        params![grant_id, action]).map_err(enrollment_conflict)?;
                }
                ("delegation.enroll", grant_id)
            }
            Enrollment::Token {
                token_sha256,
                channel,
                issuer,
                tenant,
                subject,
                audience,
                client_id,
                grant_id,
                expires_at,
            } => {
                new_token(&tx, &token_sha256, policy)?;
                if expires_at <= now || !identity_part(&audience) {
                    return Err(Error::BadRequest("invalid token expiry or audience"));
                }
                let principal: String = tx.query_row(
                    "SELECT principal_id FROM workspace_identities WHERE channel = ?1 AND issuer = ?2 AND tenant = ?3 AND subject = ?4",
                    params![channel.as_str(), issuer, tenant, subject], |row| row.get(0),
                ).optional()?.ok_or(Error::NotFound)?;
                match channel {
                    LocalChannel::McpUser => {
                        let id = grant_id
                            .as_deref()
                            .ok_or(Error::BadRequest("missing delegation"))?;
                        let record = grant(&tx, id)?.ok_or(Error::NotFound)?;
                        if record.principal_id != principal
                            || Some(record.client_id.as_str()) != client_id.as_deref()
                            || record.revoked_at.is_some()
                            || record.expires_at <= now
                        {
                            return Err(Error::BadRequest(
                                "token is not bound to the current delegation",
                            ));
                        }
                    }
                    LocalChannel::McpService
                        if client_id.as_ref().is_some_and(|id| identity_part(id))
                            && grant_id.is_none() => {}
                    LocalChannel::Workbench if client_id.is_none() && grant_id.is_none() => {}
                    LocalChannel::Workbench | LocalChannel::McpService | LocalChannel::Dingtalk => {
                        return Err(Error::BadRequest("invalid token identity channel"));
                    }
                }
                tx.execute(
                    "INSERT INTO workspace_access_tokens (token_sha256, channel, issuer, tenant, subject, audience, client_id, grant_id, expires_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                    params![token_sha256, channel.as_str(), issuer, tenant, subject, audience, client_id, grant_id, expires_at],
                ).map_err(enrollment_conflict)?;
                ("token.enroll", principal)
            }
            Enrollment::DingTalkBridge {
                token_sha256,
                app_id,
                corp_id,
                expires_at,
            } => {
                new_token(&tx, &token_sha256, policy)?;
                if expires_at <= now || !identity_part(&app_id) || !identity_part(&corp_id) {
                    return Err(Error::BadRequest("invalid DingTalk bridge enrollment"));
                }
                if super::dingtalk_integration::holds_managed_application(&tx,&app_id)? {
                    return Err(Error::Conflict("managed DingTalk receiver already owns the application"));
                }
                tx.execute(
                    "INSERT INTO workspace_dingtalk_bridges (token_sha256, app_id, corp_id, expires_at) VALUES (?1, ?2, ?3, ?4)",
                    params![token_sha256, app_id, corp_id, expires_at],
                ).map_err(enrollment_conflict)?;
                ("bridge.enroll", app_id)
            }
            Enrollment::DingTalkConversation {
                app_id,
                corp_id,
                conversation_id,
                workspace_id,
                project_id,
            } => {
                ensure_scope(&tx, &workspace_id, project_id.as_deref())?;
                if ![&app_id, &corp_id, &conversation_id]
                    .into_iter()
                    .all(|part| identity_part(part))
                {
                    return Err(Error::BadRequest("invalid DingTalk conversation"));
                }
                tx.execute(
                    "INSERT INTO workspace_dingtalk_conversations (app_id, corp_id, conversation_id, workspace_id, project_id)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![app_id, corp_id, conversation_id, workspace_id, project_id],
                ).map_err(enrollment_conflict)?;
                ("conversation.enroll", conversation_id)
            }
            Enrollment::SetActionRule {
                workspace_id,
                action,
                mode,
                expected_version,
            } => {
                ensure_scope(&tx, &workspace_id, None)?;
                if !key(&action)
                    || !matches!(mode.as_str(), "confirmation_required" | "denied")
                    || expected_version < 0
                    || matches!(action.as_str(), TASK_READ | TASK_LIST | EVIDENCE_READ)
                {
                    return Err(Error::BadRequest("invalid action classification"));
                }
                let changed = if expected_version == 0 {
                    tx.execute(
                        "INSERT INTO workspace_action_rules (workspace_id, action, mode) VALUES (?1, ?2, ?3) ON CONFLICT DO NOTHING",
                        params![workspace_id, action, mode],
                    )?
                } else {
                    tx.execute(
                        "UPDATE workspace_action_rules SET mode = ?3, version = version + 1
                         WHERE workspace_id = ?1 AND action = ?2 AND version = ?4",
                        params![workspace_id, action, mode, expected_version],
                    )?
                };
                if changed != 1 {
                    return Err(Error::Conflict("action rule version changed"));
                }
                tx.execute(
                    "UPDATE workspace_action_confirmations SET status = 'invalidated'
                     WHERE workspace_id = ?1 AND action = ?2 AND status = 'pending'",
                    params![workspace_id, action],
                )?;
                ("rule.configure", format!("{workspace_id}:{action}"))
            }
        };
        Audit {
            principal_id: None,
            channel: "local_fixture_admin",
            client_id: None,
            grant_id: None,
            grant_version: None,
            workspace_id: None,
            project_id: None,
            object_kind: "configuration",
            object_id: &id,
            object_version: None,
            action: operation,
            reason: &request.reason,
        }
        .write(&tx, now, true)?;
        tx.commit()?;
        Ok(())
    }
}
