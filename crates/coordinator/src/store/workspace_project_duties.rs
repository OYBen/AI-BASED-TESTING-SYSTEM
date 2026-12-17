use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{
    Store, valid_text, workbench_accounts::AccountIdentity,
    workspace_auth::require_workspace_permission, workspace_duty_appointments::active_person,
    workspace_memberships::is_authoritative,
};
use crate::{evidence::valid_digest, model::Error};

const ACTION: &str = "workspace.asset.share.adopt";
const DENIED: Error = Error::Forbidden("该目标项目没有有效的资产采用专项职责");
const STALE: Error = Error::Conflict("目标项目、资产发布、核验或成员版本已改变");

pub(super) struct ProjectDutyTarget {
    pub workspace_id: String,
    pub project_id: String,
    pub object_kind: &'static str,
    pub object_id: i64,
    pub binding_digest: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Authority {
    approver_id: String,
    issuer_id: String,
    workspace_id: String,
    project_id: String,
    revision_id: i64,
    source_digest: String,
    not_after: Option<i64>,
}

pub(super) fn authorities() -> Result<Vec<Authority>, Error> {
    match std::env::var("COORDINATOR_ASSET_PROJECT_APPOINTING_AUTHORITIES") {
        Ok(raw) => serde_json::from_str(&raw)
            .map_err(|_| Error::Internal("invalid project duty authority".into())),
        Err(std::env::VarError::NotPresent) => Ok(Vec::new()),
        Err(_) => Err(Error::Internal("invalid project duty authority".into())),
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct AssetSelection {
    revision_id: i64,
    selection_key: String,
    verification_reference: String,
}

impl AssetSelection {
    fn target(
        &self,
        db: &Connection,
        space: &str,
        project: &str,
    ) -> Result<ProjectDutyTarget, Error> {
        super::asset_catalog::asset_adopt_duty_target(
            db,
            space,
            project,
            self.revision_id,
            &self.selection_key,
            &self.verification_reference,
        )
    }
}

#[derive(Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum ProjectDutyChange {
    Register {
        issuer_id: String,
        grantee_membership_id: i64,
        selector: AssetSelection,
        expires_at: Option<i64>,
        request_key: String,
        reason: String,
    },
    Approve {
        id: i64,
        reason: String,
    },
    Issue {
        id: i64,
        reason: String,
    },
    Revoke {
        id: i64,
        reason: String,
    },
}

struct Draft {
    issuer: String,
    approver: String,
    grantee: String,
    membership: i64,
    membership_version: i64,
    selector: String,
    source: String,
    source_key: Option<String>,
    binding: String,
    object_kind: String,
    object_id: i64,
    expires: Option<i64>,
    approved: Option<i64>,
    issued: Option<i64>,
    consumed: Option<i64>,
    revoked: Option<i64>,
}

impl Draft {
    fn read(db: &Connection, space: &str, project: &str, id: i64) -> Result<Self, Error> {
        db.query_row("SELECT issuer_id,approver_id,grantee_id,membership_id,membership_version,selector,source_digest,
            binding_digest,object_kind,object_id,expires_at,approved_at,issued_at,consumed_at,revoked_at,source_key
            FROM workspace_project_duty_appointments WHERE id=?1 AND workspace_id=?2 AND project_id=?3 AND action=?4",
            params![id,space,project,ACTION],|r|Ok(Self{
                issuer:r.get(0)?,approver:r.get(1)?,grantee:r.get(2)?,membership:r.get(3)?,membership_version:r.get(4)?,
                selector:r.get(5)?,source:r.get(6)?,binding:r.get(7)?,object_kind:r.get(8)?,object_id:r.get(9)?,
                expires:r.get(10)?,approved:r.get(11)?,issued:r.get(12)?,consumed:r.get(13)?,revoked:r.get(14)?,source_key:r.get(15)?,
            })).optional()?.ok_or(DENIED)
    }

    fn record(&self, id: i64, now: i64, actor: &str) -> Result<Value, Error> {
        let status = match (
            self.consumed,
            self.revoked,
            self.expires,
            self.approved,
            self.issued,
        ) {
            (Some(_), ..) => "consumed",
            (_, Some(_), ..) => "revoked",
            _ if self.source_key.is_none() => "upstream_unverified",
            (_, _, None, ..) => "awaiting_expiry",
            (_, _, Some(expiry), ..) if expiry <= now => "expired",
            (_, _, _, _, Some(_)) => "issued",
            (_, _, _, Some(_), _) => "approved",
            _ => "awaiting_confirmation",
        };
        let selector: Value = serde_json::from_str(&self.selector)?;
        Ok(
            json!({"id":id,"action":ACTION,"status":status,"selector":selector,
            "issuer_id":self.issuer,"grantee_id":self.grantee,"binding_digest":self.binding,
            "expires_at":self.expires,"source_key":self.source_key,
            "can_revoke_source":self.approver==actor&&self.source_key.is_some()&&self.revoked.is_none(),"can_approve":self.approver==actor&&status=="awaiting_confirmation",
            "can_issue":self.issuer==actor&&status=="approved",
            "can_revoke":(self.approver==actor||self.issuer==actor)&&!matches!(status,"consumed"|"revoked")}),
        )
    }
}

fn audit(
    db: &Connection,
    id: i64,
    operation: &str,
    actor: &str,
    now: i64,
    reason: &str,
) -> Result<(), Error> {
    db.execute(
        "INSERT INTO workspace_project_duty_events VALUES(?1,?2,?3,?4,?5)",
        params![id, operation, actor, now, reason],
    )?;
    Ok(())
}

pub(super) fn require_project_duty(
    db: &Connection,
    principal: &str,
    action: &str,
    target: &ProjectDutyTarget,
    now: i64,
) -> Result<super::workspace_business_duties::DutyAuthority, Error> {
    if super::workbench_accounts::browser_system_authority(principal) {
        return Ok(super::workspace_business_duties::DutyAuthority::System);
    }
    let mut stmt=db.prepare("SELECT id FROM workspace_live_project_duties WHERE grantee_id=?1 AND action=?2 AND workspace_id=?3
        AND project_id=?4 AND object_kind=?5 AND object_id=?6 AND binding_digest=?7 AND expires_at>?8 LIMIT 2")?;
    let rows = stmt
        .query_map(
            params![
                principal,
                action,
                target.workspace_id,
                target.project_id,
                target.object_kind,
                target.object_id,
                target.binding_digest,
                now
            ],
            |r| r.get::<_, i64>(0),
        )?
        .collect::<Result<Vec<_>, _>>()?;
    match rows.as_slice() {
        [id] => Ok(super::workspace_business_duties::DutyAuthority::Appointment(*id)),
        _ => Err(DENIED),
    }
}

pub(super) fn consume_project_duty(db: &Connection, authority: super::workspace_business_duties::DutyAuthority, now: i64) -> Result<(), Error> {
    let super::workspace_business_duties::DutyAuthority::Appointment(id)=authority else { return Ok(()); };
    if db.execute("UPDATE workspace_project_duty_appointments SET consumed_at=?2
        WHERE id=?1 AND issued_at IS NOT NULL AND consumed_at IS NULL AND revoked_at IS NULL AND expires_at>?2
        AND EXISTS(SELECT 1 FROM workspace_live_duty_authority_sources s
            WHERE s.source_key=workspace_project_duty_appointments.source_key AND s.expires_at>=workspace_project_duty_appointments.expires_at)",params![id,now])?!=1
    { return Err(DENIED); }
    let grantee: String = db.query_row(
        "SELECT grantee_id FROM workspace_project_duty_appointments WHERE id=?1",
        [id],
        |r| r.get(0),
    )?;
    audit(db, id, "consume", &grantee, now, "目标项目已采用该资产版本")
}

impl Store {
    pub(crate) fn list_project_duties(
        &self,
        actor: &AccountIdentity,
        space: &str,
        project: &str,
        now: i64,
    ) -> Result<Value, Error> {
        require_workspace_permission(
            &self.db,
            &actor.principal_id,
            "project.read",
            space,
            Some(project),
            "project",
            project,
        )?;
        let mut stmt=self.db.prepare("SELECT id FROM workspace_project_duty_appointments WHERE workspace_id=?1 AND project_id=?2
            AND (approver_id=?3 OR issuer_id=?3 OR grantee_id=?3 OR registered_by=?3) ORDER BY id DESC LIMIT 100")?;
        let rows = stmt
            .query_map(params![space, project, actor.principal_id], |r| {
                r.get::<_, i64>(0)
            })?
            .map(|id| {
                let id = id?;
                Draft::read(&self.db, space, project, id)?.record(id, now, &actor.principal_id)
            })
            .collect::<Result<Vec<_>, Error>>()?;
        let rules=authorities()?.into_iter().filter(|r|r.workspace_id==space&&r.project_id==project
            &&r.issuer_id!=r.approver_id&&valid_digest(&r.source_digest)
            &&(r.issuer_id==actor.principal_id||r.approver_id==actor.principal_id))
            .map(|r|json!({"revision_id":r.revision_id,"issuer_id":r.issuer_id,"approver_id":r.approver_id,"not_after":r.not_after}))
            .collect::<Vec<_>>();
        let eligible = if rules.is_empty() {
            Vec::new()
        } else {
            let mut stmt=self.db.prepare("SELECT m.id,m.principal_id,w.display_name FROM workspace_memberships m
                JOIN workspace_principals p ON p.id=m.principal_id AND p.active=1 AND p.kind='person'
                JOIN workbench_accounts w ON w.principal_id=p.id AND w.active=1 AND w.password_hash IS NOT NULL AND w.temporary_until IS NULL
                WHERE m.workspace_id=?1 AND m.base_role='editor' AND m.removed_at IS NULL ORDER BY w.display_name")?;
            stmt.query_map([space], |r| {
                Ok(
                    json!({"id":r.get::<_,i64>(0)?,"principal_id":r.get::<_,String>(1)?,
                "name":r.get::<_,String>(2)?}),
                )
            })?
            .collect::<Result<Vec<_>, _>>()?
        };
        Ok(json!({"appointments":rows,"registration":rules,"eligible_members":eligible}))
    }

    pub(crate) fn change_project_duty(
        &mut self,
        actor: &AccountIdentity,
        space: &str,
        project: &str,
        input: ProjectDutyChange,
        now: i64,
    ) -> Result<Value, Error> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if !is_authoritative(&tx)? {
            return Err(DENIED);
        }
        if cfg!(feature = "access-recovery") && !matches!(&input, ProjectDutyChange::Revoke { .. })
        {
            return Err(Error::Conflict("恢复构建暂停新增专项授权"));
        }
        let who = actor.principal_id.as_str();
        active_person(&tx, who)?;
        require_workspace_permission(
            &tx,
            who,
            "project.read",
            space,
            Some(project),
            "project",
            project,
        )?;
        let registry = authorities()?;
        let matching = |issuer: &str, revision: i64| {
            registry
                .iter()
                .filter(|r| {
                    r.workspace_id == space
                        && r.project_id == project
                        && r.issuer_id == issuer
                        && r.revision_id == revision
                        && r.approver_id != issuer
                        && valid_digest(&r.source_digest)
                })
                .collect::<Vec<_>>()
        };
        let approving = matches!(&input, ProjectDutyChange::Approve { .. });
        let (id, operation, reason) = match input {
            ProjectDutyChange::Register {
                issuer_id,
                grantee_membership_id,
                selector,
                expires_at,
                request_key,
                reason,
            } => {
                let matches = matching(&issuer_id, selector.revision_id);
                let [rule] = matches.as_slice() else {
                    return Err(DENIED);
                };
                let source_key = super::workspace_duty_authority_sources::key("project", *rule)?;
                super::workspace_duty_authority_sources::register(
                    &tx,
                    &source_key,
                    "project",
                    &rule.approver_id,
                    &rule.issuer_id,
                    &rule.source_digest,
                    rule.not_after,
                    now,
                )?;
                if who != issuer_id && who != rule.approver_id {
                    return Err(DENIED);
                }
                if !valid_text(&reason, 500)
                    || !valid_text(&request_key, 100)
                    || expires_at
                        .is_some_and(|e| e <= now || rule.not_after.is_none_or(|limit| e > limit))
                {
                    return Err(Error::BadRequest("请填写经核验的有效期和登记依据"));
                }
                active_person(&tx, &issuer_id)?;
                active_person(&tx, &rule.approver_id)?;
                let (grantee, version): (String, i64) = tx
                    .query_row(
                        "SELECT principal_id,version FROM workspace_memberships
                    WHERE id=?1 AND workspace_id=?2 AND base_role='editor' AND removed_at IS NULL",
                        params![grantee_membership_id, space],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .optional()?
                    .ok_or(DENIED)?;
                if grantee == issuer_id || grantee == rule.approver_id {
                    return Err(DENIED);
                }
                active_person(&tx, &grantee)?;
                let target = selector.target(&tx, space, project)?;
                let selector = serde_json::to_string(&selector)?;
                let prior: Option<i64> = tx
                    .query_row(
                        "SELECT id FROM workspace_project_duty_appointments
                    WHERE registered_by=?1 AND request_key=?2",
                        params![who, request_key],
                        |r| r.get(0),
                    )
                    .optional()?;
                if let Some(id) = prior {
                    let draft = Draft::read(&tx, space, project, id)?;
                    if draft.issuer != issuer_id
                        || draft.membership != grantee_membership_id
                        || draft.selector != selector
                        || draft.binding != target.binding_digest
                        || draft.expires != expires_at
                        || draft.source != rule.source_digest
                        || draft.source_key.as_deref() != Some(source_key.as_str())
                    {
                        return Err(STALE);
                    }
                    return draft.record(id, now, who);
                }
                tx.execute("INSERT INTO workspace_project_duty_appointments(action,workspace_id,project_id,object_kind,object_id,
                    binding_digest,selector,source_digest,issuer_id,approver_id,grantee_id,membership_id,membership_version,
                    registered_by,registered_at,request_key,expires_at)
                    VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17)",
                    params![ACTION,space,project,target.object_kind,target.object_id,target.binding_digest,selector,rule.source_digest,
                        issuer_id,rule.approver_id,grantee,grantee_membership_id,version,who,now,request_key,expires_at])?;
                let id = tx.last_insert_rowid();
                tx.execute(
                    "UPDATE workspace_project_duty_appointments SET source_key=?2 WHERE id=?1",
                    params![id, source_key],
                )?;
                (id, "register", reason)
            }
            ProjectDutyChange::Approve { id, reason } | ProjectDutyChange::Issue { id, reason } => {
                let draft = Draft::read(&tx, space, project, id)?;
                let (op, already) = if approving && who == draft.approver {
                    ("approve", draft.approved.is_some())
                } else if !approving && who == draft.issuer && draft.approved.is_some() {
                    ("issue", draft.issued.is_some())
                } else {
                    return Err(DENIED);
                };
                if draft.revoked.is_some() || draft.consumed.is_some() {
                    return Err(DENIED);
                }
                if !valid_text(&reason, 500) {
                    return Err(Error::BadRequest("请填写办理理由"));
                }
                let expiry = draft
                    .expires
                    .filter(|e| *e > now)
                    .ok_or(Error::Conflict("请先登记有效期限"))?;
                let selection: AssetSelection = serde_json::from_str(&draft.selector)?;
                let registry = matching(&draft.issuer, selection.revision_id);
                let [rule] = registry.as_slice() else {
                    return Err(DENIED);
                };
                if rule.approver_id != draft.approver
                    || rule.source_digest != draft.source
                    || !rule.not_after.is_some_and(|cap| expiry <= cap)
                {
                    return Err(DENIED);
                }
                let current_source =
                    super::workspace_duty_authority_sources::key("project", *rule)?;
                super::workspace_duty_authority_sources::require_live(
                    &tx,
                    draft.source_key.as_deref(),
                    &current_source,
                    expiry,
                    now,
                )?;
                active_person(&tx, &draft.issuer)?;
                active_person(&tx, &draft.approver)?;
                active_person(&tx, &draft.grantee)?;
                let target = selection.target(&tx, space, project)?;
                let current:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM workspace_memberships WHERE id=?1 AND principal_id=?2
                    AND version=?3 AND workspace_id=?4 AND base_role='editor' AND removed_at IS NULL)",
                    params![draft.membership,draft.grantee,draft.membership_version,space],|r|r.get(0))?;
                if !current
                    || target.object_id != draft.object_id
                    || target.object_kind != draft.object_kind
                    || target.binding_digest != draft.binding
                {
                    return Err(STALE);
                }
                if already {
                    return draft.record(id, now, who);
                }
                if approving {
                    tx.execute(
                        "UPDATE workspace_project_duty_appointments SET approved_at=?2 WHERE id=?1",
                        params![id, now],
                    )?;
                } else {
                    if require_project_duty(&tx, &draft.grantee, ACTION, &target, now).is_ok() {
                        return Err(Error::Conflict("同一目标已存在有效专项职责"));
                    }
                    tx.execute(
                        "UPDATE workspace_project_duty_appointments SET issued_at=?2 WHERE id=?1",
                        params![id, now],
                    )?;
                }
                (id, op, reason)
            }
            ProjectDutyChange::Revoke { id, reason } => {
                let draft = Draft::read(&tx, space, project, id)?;
                if who != draft.issuer && who != draft.approver {
                    return Err(DENIED);
                }
                if draft.revoked.is_some() {
                    return draft.record(id, now, who);
                }
                if draft.consumed.is_some() || !valid_text(&reason, 500) {
                    return Err(STALE);
                }
                tx.execute(
                    "UPDATE workspace_project_duty_appointments SET revoked_at=?2 WHERE id=?1",
                    params![id, now],
                )?;
                (id, "revoke", reason)
            }
        };
        audit(&tx, id, operation, who, now, &reason)?;
        let response = Draft::read(&tx, space, project, id)?.record(id, now, who)?;
        tx.commit()?;
        Ok(response)
    }
}
