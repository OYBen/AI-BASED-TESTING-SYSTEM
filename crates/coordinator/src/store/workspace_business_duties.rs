use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{
    Store, valid_text,
    workbench_accounts::AccountIdentity,
    workspace_auth::{require_workspace_permission, task_business_version},
    workspace_delivery::{ReferencePurpose, SnapshotKind},
    workspace_duty_appointments::{AppointingAuthority, active_person, authorities},
    workspace_memberships::is_authoritative,
    workspace_scope::task_scope,
};
use crate::{evidence::valid_digest, model::Error, work_control_api::ControlDutyAction};

const DENIED: Error = Error::Forbidden("当前对象没有有效的专项职责");
const STALE: Error = Error::Conflict("任务、成员或专项办理依据已变化，请重新办理");
const SYSTEM_BINDING: &str = "system:delivery-approval";

fn requires_exact_system_appointment(action: &str) -> bool {
    matches!(action, "workspace.delivery.send" | "workspace.delivery.retry" | "task.question.decide")
}

#[derive(Deserialize)]
#[serde(untagged)]
pub(crate) enum DutyMember {
    Ordinary(i64),
    System(String),
}

fn system_recipient(db: &Connection, workspace: &str) -> Result<Option<(String, String)>, Error> {
    Ok(db.query_row(
        "SELECT a.principal_id,a.display_name FROM workbench_accounts a
        JOIN workspace_principals p ON p.id=a.principal_id AND p.active=1 AND p.kind='person'
        JOIN workspaces w ON w.id=?1 AND w.status='active'
        WHERE a.superadministrator=1 AND a.active=1 AND a.password_hash IS NOT NULL AND a.temporary_until IS NULL",
        [workspace], |r| Ok((r.get(0)?,r.get(1)?)),
    ).optional()?)
}

// The existing appointment schema requires a membership reference. This
// reference is never an active membership and confers no channel authority.
fn system_binding(db: &Connection, workspace: &str, principal: &str, now: i64) -> Result<i64, Error> {
    if let Some(id) = db.query_row(
        "SELECT id FROM workspace_memberships WHERE workspace_id=?1 AND principal_id=?2
           AND changed_by=?3 AND removed_at IS NOT NULL ORDER BY id LIMIT 1",
        params![workspace,principal,SYSTEM_BINDING], |r| r.get(0),
    ).optional()? {
        return Ok(id);
    }
    db.execute(
        "INSERT INTO workspace_memberships(workspace_id,principal_id,base_role,joined_at,changed_by,removed_at)
         VALUES(?1,?2,'guest',?3,?4,?3)", params![workspace,principal,now,SYSTEM_BINDING],
    )?;
    Ok(db.last_insert_rowid())
}

fn live_system_appointment(
    db: &Connection, principal: &str, action: &str, target: &BusinessDutyTarget,
    now: i64,
) -> Result<Option<i64>, Error> {
    let mut stmt = db.prepare(
        "SELECT d.id FROM workspace_business_duty_appointments d
         JOIN workspace_live_duty_authority_sources src ON src.source_key=d.source_key AND src.source_kind='task'
           AND src.approver_id=d.approver_id AND src.issuer_id=d.issuer_id AND src.expires_at>=d.expires_at
         JOIN workspace_memberships m ON m.id=d.grantee_membership_id AND m.version=d.membership_version
           AND m.workspace_id=d.workspace_id AND m.principal_id=d.grantee_id AND m.changed_by=?8 AND m.removed_at IS NOT NULL
         JOIN task_scopes s ON s.task_id=d.task_id AND s.workspace_id=d.workspace_id
           AND s.scope_version=d.scope_version AND s.delivery_project_id IS d.project_id
         JOIN workbench_accounts issuer ON issuer.principal_id=d.issuer_id AND issuer.active=1
           AND issuer.password_hash IS NOT NULL AND issuer.temporary_until IS NULL
         JOIN workspace_principals p ON p.id=d.issuer_id AND p.kind='person' AND p.active=1
         WHERE d.grantee_id=?1 AND d.action=?2 AND d.task_id=?3 AND d.object_kind=?4 AND d.object_id=?5
           AND d.binding_digest=?6 AND d.approved_at IS NOT NULL AND d.issued_at IS NOT NULL
           AND d.consumed_at IS NULL AND d.revoked_at IS NULL AND d.expires_at>?7
           AND d.business_version=(SELECT coalesce(max(id),0) FROM events WHERE task_id=d.task_id) LIMIT 2",
    )?;
    let ids = stmt.query_map(params![principal,action,target.task_id,target.object_kind,target.object_id,
        target.binding_digest,now,SYSTEM_BINDING], |r| r.get(0))?.collect::<Result<Vec<i64>,_>>()?;
    match ids.as_slice() {
        [] => Ok(None),
        [id] => Ok(Some(*id)),
        _ => Err(DENIED),
    }
}

pub(super) struct BusinessDutyTarget {
    pub task_id: i64,
    pub object_kind: &'static str,
    pub object_id: i64,
    pub binding_digest: String,
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum BusinessDutySelector {
    Review {
        review_id: i64,
    },
    Accept {
        review_id: i64,
    },
    GroupAccept,
    AssetPublish {
        revision_id: i64,
        target_workspace_id: String,
        target_project_id: String,
    },
    Release {
        #[serde(default)]
        demand_delivery: bool,
    },
    MasterRelease { work_id:i64 },
    MasterQuestionDecision { question_id:i64, version:i64 },
    Control {
        control_action: ControlDutyAction,
    },
    Delivery {
        outbox_id: i64,
        channel: super::delivery::Channel,
        destination: String,
    },
    RetryDelivery {
        delivery_id: i64,
    },
    Share {
        kind: SnapshotKind,
        snapshot_id: i64,
        target_workspace_id: String,
        target_project_id: String,
        target_report_version: i64,
        purpose: ReferencePurpose,
    },
}

impl BusinessDutySelector {
    fn action(&self) -> &'static str {
        match self {
            Self::Review { .. } => "task.review.decide",
            Self::Accept { .. } | Self::GroupAccept => "task.accept",
            Self::AssetPublish { .. } => "workspace.asset.share.publish",
            Self::Release { .. } | Self::MasterRelease { .. } => "task.release",
            Self::MasterQuestionDecision { .. } => "task.question.decide",
            Self::Control { control_action } => control_action.action_key(),
            Self::Delivery { .. } => "workspace.delivery.send",
            Self::RetryDelivery { .. } => "workspace.delivery.retry",
            Self::Share { .. } => "report_snapshot.share",
        }
    }

    fn within_rule(&self, rule: &AppointingAuthority, target: &BusinessDutyTarget) -> bool {
        if rule.bound_object_kind.as_deref() != Some(target.object_kind)
            || rule.bound_object_id != Some(target.object_id)
        {
            return false;
        }
        match self {
            Self::Share {
                target_workspace_id,
                target_project_id,
                ..
            }
            | Self::AssetPublish {
                target_workspace_id,
                target_project_id,
                ..
            } => {
                rule.target_workspace_id.as_ref() == Some(target_workspace_id)
                    && rule.target_project_id.as_ref() == Some(target_project_id)
            }
            Self::Delivery {
                channel,
                destination,
                ..
            } => {
                rule.delivery_channel.as_deref() == Some(channel.key())
                    && rule.delivery_destination.as_ref() == Some(destination)
            }
            _ => {
                rule.target_workspace_id.is_none()
                    && rule.target_project_id.is_none()
                    && rule.delivery_channel.is_none()
                    && rule.delivery_destination.is_none()
            }
        }
    }

    fn target(
        &self,
        db: &rusqlite::Transaction<'_>,
        task_id: i64,
        evidence_dir: &std::path::Path,
    ) -> Result<BusinessDutyTarget, Error> {
        let target = match self {
            Self::Review { review_id } | Self::Accept { review_id } => {
                super::review::review_duty_target(db, *review_id, self.action())?
            }
            Self::Release { demand_delivery } => {
                super::workspace_direct::release_duty_target(db, task_id, *demand_delivery)?
            }
            Self::MasterRelease { work_id } => super::master_planning_release::duty_target(db,*work_id)?,
            Self::MasterQuestionDecision { question_id,version } =>
                super::master_questions::duty_target(db,*question_id,*version)?,
            Self::GroupAccept => {
                super::group_delivery::demand_acceptance_duty_target(db, evidence_dir, task_id)?
            }
            Self::AssetPublish {
                revision_id,
                target_workspace_id,
                target_project_id,
            } => super::asset_catalog::asset_publish_duty_target(
                db,
                task_id,
                *revision_id,
                target_workspace_id,
                target_project_id,
            )?,
            Self::Control { control_action } => {
                super::work_control::control_duty_target(db, task_id, *control_action)?
            }
            Self::Delivery {
                outbox_id,
                channel,
                destination,
            } => super::delivery::delivery_duty_target(db, *outbox_id, *channel, destination)?,
            Self::RetryDelivery { delivery_id } => {
                super::delivery::retry_delivery_duty_target(db, *delivery_id)?
            }
            Self::Share {
                kind,
                snapshot_id,
                target_workspace_id,
                target_project_id,
                target_report_version,
                purpose,
            } => super::workspace_delivery::share_duty_target(
                db,
                task_id,
                *kind,
                *snapshot_id,
                target_workspace_id,
                target_project_id,
                *target_report_version,
                *purpose,
            )?,
        };
        if target.task_id != task_id {
            return Err(DENIED);
        }
        Ok(target)
    }
}

#[derive(Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum BusinessDutyChange {
    Register {
        selector: BusinessDutySelector,
        issuer_id: String,
        grantee_membership_id: DutyMember,
        expires_at: Option<i64>,
        request_key: String,
        reason: String,
    },
    Approve {
        appointment_id: i64,
        reason: String,
    },
    Issue {
        appointment_id: i64,
        reason: String,
    },
    Revoke {
        appointment_id: i64,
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
    object_kind: String,
    object_id: i64,
    digest: String,
    scope_version: i64,
    business_version: i64,
    expires_at: Option<i64>,
    approved_at: Option<i64>,
    issued_at: Option<i64>,
    revoked_at: Option<i64>,
    consumed_at: Option<i64>,
}

impl Draft {
    fn read(db: &Connection, task: i64, id: i64) -> Result<Self, Error> {
        db.query_row(
            "SELECT issuer_id,approver_id,grantee_id,grantee_membership_id,membership_version,selector,
              approval_source,object_kind,object_id,binding_digest,scope_version,business_version,
              expires_at,approved_at,issued_at,revoked_at,consumed_at,source_key
             FROM workspace_business_duty_appointments WHERE task_id=?1 AND id=?2",
            params![task,id], |r| Ok(Self{
                issuer:r.get(0)?,approver:r.get(1)?,grantee:r.get(2)?,membership:r.get(3)?,membership_version:r.get(4)?,
                selector:r.get(5)?,source:r.get(6)?,object_kind:r.get(7)?,object_id:r.get(8)?,digest:r.get(9)?,
                scope_version:r.get(10)?,business_version:r.get(11)?,expires_at:r.get(12)?,approved_at:r.get(13)?,
                issued_at:r.get(14)?,revoked_at:r.get(15)?,consumed_at:r.get(16)?,source_key:r.get(17)?,
            }),
        ).optional()?.ok_or(DENIED)
    }
    fn status(&self, now: i64) -> &'static str {
        if self.consumed_at.is_some() {
            return "consumed";
        }
        if self.revoked_at.is_some() {
            return "revoked";
        }
        if self.source_key.is_none() {
            return "upstream_unverified";
        }
        let Some(expires) = self.expires_at else {
            return "awaiting_expiry";
        };
        if expires <= now {
            return "expired";
        }
        if self.issued_at.is_some() {
            return "issued";
        }
        if self.approved_at.is_some() {
            return "approved";
        }
        "awaiting_confirmation"
    }
    fn response(&self, id: i64, principal: &str, now: i64) -> Result<Value, Error> {
        let selector: Value = serde_json::from_str(&self.selector)?;
        let status = self.status(now);
        Ok(
            json!({"appointment_id":id,"status":status,"selector":selector,"issuer_id":self.issuer,
            "grantee_id":self.grantee,"object_kind":self.object_kind,"object_id":self.object_id,
            "scope_version":self.scope_version,"business_version":self.business_version,"binding_digest":self.digest,
            "expires_at":self.expires_at,"source_key":self.source_key,
            "can_revoke_source":self.approver==principal&&self.source_key.is_some()&&self.revoked_at.is_none(),"can_approve":status=="awaiting_confirmation"&&self.approver==principal,
            "can_issue":status=="approved"&&self.issuer==principal,
            "can_revoke":!matches!(status,"revoked"|"consumed")&&(self.issuer==principal||self.approver==principal)}),
        )
    }
}

fn event(
    db: &Connection,
    id: i64,
    action: &str,
    by: &str,
    now: i64,
    reason: &str,
) -> Result<(), Error> {
    db.execute(
        "INSERT INTO workspace_business_duty_events VALUES(?1,?2,?3,?4,?5)",
        params![id, action, by, now, reason],
    )?;
    Ok(())
}

// System decisions are still audited by the surrounding business operation;
// they do not claim or consume another person's appointment.
#[derive(Clone, Copy)]
pub(super) enum DutyAuthority {
    System,
    Appointment(i64),
}

pub(super) fn require_business_duty(
    db: &Connection,
    principal: &str,
    action: &str,
    target: &BusinessDutyTarget,
    now: i64,
) -> Result<super::workspace_business_duties::DutyAuthority, Error> {
    // Certain system actions retain an independent appointment tied to the current exact object.
    if super::workbench_accounts::browser_system_authority(principal) {
        if !requires_exact_system_appointment(action) {
            return Ok(DutyAuthority::System);
        }
        // A system recipient still needs a separate, exact approval.
        if let Some(id) = live_system_appointment(db, principal, action, target, now)? {
            return Ok(DutyAuthority::Appointment(id));
        }
    }
    let mut stmt=db.prepare("SELECT id FROM workspace_live_business_duties WHERE grantee_id=?1 AND action=?2
        AND task_id=?3 AND object_kind=?4 AND object_id=?5 AND binding_digest=?6 AND expires_at>?7 LIMIT 2")?;
    let ids = stmt
        .query_map(
            params![
                principal,
                action,
                target.task_id,
                target.object_kind,
                target.object_id,
                target.binding_digest,
                now
            ],
            |r| r.get::<_, i64>(0),
        )?
        .collect::<Result<Vec<_>, _>>()?;
    match ids.as_slice() {
        [id] => Ok(super::workspace_business_duties::DutyAuthority::Appointment(*id)),
        _ => Err(DENIED),
    }
}

pub(super) fn consume_business_duty(db: &Connection, authority: super::workspace_business_duties::DutyAuthority, now: i64) -> Result<(), Error> {
    let super::workspace_business_duties::DutyAuthority::Appointment(id)=authority else { return Ok(()); };
    if db.execute(
        "UPDATE workspace_business_duty_appointments SET consumed_at=?2 WHERE id=?1
        AND issued_at IS NOT NULL AND revoked_at IS NULL AND consumed_at IS NULL AND expires_at>?2",
        params![id, now],
    )? != 1
    {
        return Err(DENIED);
    }
    let grantee: String = db.query_row(
        "SELECT grantee_id FROM workspace_business_duty_appointments WHERE id=?1",
        [id],
        |r| r.get(0),
    )?;
    event(db, id, "consume", &grantee, now, "完成获准业务操作")
}

impl Store {
    pub(crate) fn list_business_duties(
        &self,
        actor: &AccountIdentity,
        task: i64,
        now: i64,
    ) -> Result<Value, Error> {
        let scope = task_scope(&self.db, task)?.ok_or(Error::NotFound)?;
        require_workspace_permission(
            &self.db,
            &actor.principal_id,
            "task.read",
            &scope.workspace_id,
            scope.delivery_project_id.as_deref(),
            "task",
            &task.to_string(),
        )?;
        let mut stmt=self.db.prepare("SELECT id FROM workspace_business_duty_appointments
            WHERE task_id=?1 AND (issuer_id=?2 OR approver_id=?2 OR grantee_id=?2 OR registered_by=?2)
            ORDER BY id DESC LIMIT 100")?;
        let results = stmt
            .query_map(params![task, actor.principal_id], |r| r.get::<_, i64>(0))?
            .map(|result| {
                let id = result?;
                Draft::read(&self.db, task, id)?.response(id, &actor.principal_id, now)
            })
            .collect::<Result<Vec<_>, Error>>()?;
        let rules=authorities()?.into_iter().filter(|rule| rule.workspace_id==scope.workspace_id
            && rule.project_id==scope.delivery_project_id && rule.task_id==task
            && rule.approver_id!=rule.issuer_id && valid_digest(&rule.origin_digest)
            && rule.bound_object_kind.is_some() && rule.bound_object_id.is_some()
            && matches!(rule.action.as_str(),"task.review.decide"|"task.accept"|"task.release"|"task.question.decide"|"report_snapshot.share"|
                "workspace.control.pause"|"workspace.control.take_over"|"workspace.control.hand_back"|
                "workspace.delivery.send"|"workspace.delivery.retry"|"workspace.asset.share.publish")
            && (rule.approver_id==actor.principal_id||rule.issuer_id==actor.principal_id)
        ).map(|rule| json!({"action":rule.action,"issuer_id":rule.issuer_id,"approver_id":rule.approver_id,
            "object_kind":rule.bound_object_kind,"object_id":rule.bound_object_id,"not_after":rule.not_after,
            "target_workspace_id":rule.target_workspace_id,"target_project_id":rule.target_project_id,
            "delivery_channel":rule.delivery_channel,"delivery_destination":rule.delivery_destination})).collect::<Vec<_>>();
        let mut stmt=self.db.prepare("SELECT m.id,w.display_name,m.principal_id FROM workspace_memberships m
            JOIN workbench_accounts w ON w.principal_id=m.principal_id AND w.active=1 AND w.password_hash IS NOT NULL
            JOIN workspace_principals p ON p.id=m.principal_id AND p.active=1 AND p.kind='person'
            WHERE m.workspace_id=?1 AND m.base_role='editor' AND m.removed_at IS NULL AND w.temporary_until IS NULL
            AND w.superadministrator=0 ORDER BY w.display_name")?;
        let mut members = if rules.is_empty() {
            Vec::new()
        } else {
            stmt.query_map([&scope.workspace_id], |r| {
                Ok(json!({"id":r.get::<_,i64>(0)?,
                "name":r.get::<_,String>(1)?,"principal_id":r.get::<_,String>(2)?}))
            })?
            .collect::<Result<Vec<_>, _>>()?
        };
        if rules.iter().any(|rule| rule["action"].as_str().is_some_and(requires_exact_system_appointment)) {
            if let Some((principal, name)) = system_recipient(&self.db, &scope.workspace_id)? {
                members.push(json!({"id":format!("system:{}", scope.workspace_id),"name":name,
                    "principal_id":principal,"system_identity":true}));
            }
        }
        Ok(
            json!({"appointments":results,"registration":rules,"eligible_members":members,
            "workspace_id":scope.workspace_id,"project_id":scope.delivery_project_id}),
        )
    }

    pub(crate) fn change_business_duty(
        &mut self,
        actor: &AccountIdentity,
        task: i64,
        input: BusinessDutyChange,
        now: i64,
    ) -> Result<Value, Error> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if !is_authoritative(&tx)? {
            return Err(DENIED);
        }
        if cfg!(feature = "access-recovery") && !matches!(&input, BusinessDutyChange::Revoke { .. })
        {
            return Err(Error::Conflict("恢复构建暂停新增专项授权"));
        }
        let principal = actor.principal_id.as_str();
        active_person(&tx, principal)?;
        let scope = task_scope(&tx, task)?.ok_or(Error::NotFound)?;
        let project = scope.delivery_project_id.as_deref();
        let business = task_business_version(&tx, task)?;
        let current = authorities()?;
        let matching = |action: &str, issuer: &str| {
            current
                .iter()
                .filter(|rule| {
                    rule.workspace_id == scope.workspace_id
                        && rule.project_id.as_deref() == project
                        && rule.task_id == task
                        && rule.action == action
                        && rule.issuer_id == issuer
                        && rule.approver_id != issuer
                        && valid_digest(&rule.origin_digest)
                })
                .collect::<Vec<_>>()
        };
        let approving = matches!(&input, BusinessDutyChange::Approve { .. });
        let (id, operation, reason) = match input {
            BusinessDutyChange::Register {
                selector,
                issuer_id,
                grantee_membership_id,
                expires_at,
                request_key,
                reason,
            } => {
                if !valid_text(&reason, 500) || !valid_text(&request_key, 100) {
                    return Err(Error::BadRequest("请填写任命登记依据"));
                }
                let action = selector.action();
                let target = selector.target(&tx, task, &self.evidence_dir)?;
                let candidates = matching(action, &issuer_id)
                    .into_iter()
                    .filter(|rule| selector.within_rule(rule, &target))
                    .collect::<Vec<_>>();
                let [rule] = candidates.as_slice() else {
                    return Err(DENIED);
                };
                let source_key = super::workspace_duty_authority_sources::key("task", *rule)?;
                super::workspace_duty_authority_sources::register(
                    &tx,
                    &source_key,
                    "task",
                    &rule.approver_id,
                    &rule.issuer_id,
                    &rule.origin_digest,
                    rule.not_after,
                    now,
                )?;
                if principal != issuer_id && principal != rule.approver_id {
                    return Err(DENIED);
                }
                if expires_at.is_some_and(|expiry| {
                    expiry <= now || rule.not_after.is_none_or(|until| expiry > until)
                }) {
                    return Err(Error::BadRequest("有效期超出批准依据范围"));
                }
                active_person(&tx, &rule.approver_id)?;
                active_person(&tx, &issuer_id)?;
                let (grantee_membership_id,grantee,version) = match grantee_membership_id {
                    DutyMember::Ordinary(id) => {
                        let (principal,version):(String,i64)=tx.query_row(
                            "SELECT m.principal_id,m.version FROM workspace_memberships m
                            JOIN workbench_accounts a ON a.principal_id=m.principal_id AND a.superadministrator=0
                            WHERE m.id=?1 AND m.workspace_id=?2 AND m.base_role='editor' AND m.removed_at IS NULL",
                            params![id,scope.workspace_id],|r|Ok((r.get(0)?,r.get(1)?)),
                        ).optional()?.ok_or(DENIED)?;
                        (id,principal,version)
                    }
                    DutyMember::System(id) if requires_exact_system_appointment(action) && id == format!("system:{}",scope.workspace_id) => {
                        let (principal,_) = system_recipient(&tx, &scope.workspace_id)?.ok_or(DENIED)?;
                        let id = system_binding(&tx, &scope.workspace_id, &principal, now)?;
                        (id,principal,1)
                    }
                    DutyMember::System(_) => return Err(DENIED),
                };
                if grantee == issuer_id || grantee == rule.approver_id {
                    return Err(DENIED);
                }
                active_person(&tx, &grantee)?;
                let selector = serde_json::to_string(&selector)?;
                let previous: Option<i64> = tx
                    .query_row(
                        "SELECT id FROM workspace_business_duty_appointments
                    WHERE registered_by=?1 AND request_key=?2",
                        params![principal, request_key],
                        |r| r.get(0),
                    )
                    .optional()?;
                if let Some(id) = previous {
                    let draft = Draft::read(&tx, task, id)?;
                    if draft.issuer != issuer_id
                        || draft.membership != grantee_membership_id
                        || draft.expires_at != expires_at
                        || draft.selector != selector
                        || draft.digest != target.binding_digest
                        || draft.source != rule.origin_digest
                        || draft.source_key.as_deref() != Some(source_key.as_str())
                    {
                        return Err(STALE);
                    }
                    return draft.response(id, principal, now);
                }
                tx.execute("INSERT INTO workspace_business_duty_appointments(action,task_id,workspace_id,project_id,
                    scope_version,business_version,object_kind,object_id,binding_digest,selector,approval_source,issuer_id,
                    approver_id,grantee_id,grantee_membership_id,membership_version,registered_by,registered_at,request_key,expires_at)
                    VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20)",
                    params![action,task,scope.workspace_id,project,scope.scope_version,business,target.object_kind,target.object_id,
                        target.binding_digest,selector,rule.origin_digest,issuer_id,rule.approver_id,grantee,
                        grantee_membership_id,version,principal,now,request_key,expires_at])?;
                let id = tx.last_insert_rowid();
                tx.execute(
                    "UPDATE workspace_business_duty_appointments SET source_key=?2 WHERE id=?1",
                    params![id, source_key],
                )?;
                (id, "register", reason)
            }
            BusinessDutyChange::Approve {
                appointment_id,
                reason,
            }
            | BusinessDutyChange::Issue {
                appointment_id,
                reason,
            } => {
                let draft = Draft::read(&tx, task, appointment_id)?;
                let (operation, already_applied) = if approving && principal == draft.approver {
                    ("approve", draft.approved_at.is_some())
                } else if !approving && principal == draft.issuer && draft.approved_at.is_some() {
                    ("issue", draft.issued_at.is_some())
                } else {
                    return Err(DENIED);
                };
                if draft.revoked_at.is_some() || draft.consumed_at.is_some() {
                    return Err(DENIED);
                }
                if !valid_text(&reason, 500) {
                    return Err(Error::BadRequest("请填写办理依据"));
                }
                let expiry = draft
                    .expires_at
                    .filter(|expiry| *expiry > now)
                    .ok_or(Error::Conflict("请先登记已核验的有效期"))?;
                let selector: BusinessDutySelector = serde_json::from_str(&draft.selector)?;
                let target = selector.target(&tx, task, &self.evidence_dir)?;
                let rules = matching(selector.action(), &draft.issuer)
                    .into_iter()
                    .filter(|rule| selector.within_rule(rule, &target))
                    .collect::<Vec<_>>();
                let [rule] = rules.as_slice() else {
                    return Err(DENIED);
                };
                if rule.approver_id != draft.approver
                    || rule.origin_digest != draft.source
                    || !rule.not_after.is_some_and(|until| expiry <= until)
                {
                    return Err(DENIED);
                }
                let current_source = super::workspace_duty_authority_sources::key("task", *rule)?;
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
                let system_grantee = requires_exact_system_appointment(selector.action()) &&
                    system_recipient(&tx,&scope.workspace_id)?.is_some_and(|(principal,_)| principal==draft.grantee);
                let valid_member:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM workspace_memberships WHERE id=?1 AND principal_id=?2
                    AND version=?3 AND workspace_id=?4 AND
                    (base_role='editor' AND removed_at IS NULL OR ?5 AND changed_by=?6 AND removed_at IS NOT NULL))",
                    params![draft.membership,draft.grantee,draft.membership_version,scope.workspace_id,system_grantee,SYSTEM_BINDING],|r|r.get(0))?;
                if !valid_member
                    || draft.scope_version != scope.scope_version
                    || draft.business_version != business
                    || draft.object_kind != target.object_kind
                    || draft.object_id != target.object_id
                    || draft.digest != target.binding_digest
                {
                    return Err(STALE);
                }
                if already_applied {
                    return draft.response(appointment_id, principal, now);
                }
                if approving {
                    tx.execute("UPDATE workspace_business_duty_appointments SET approved_at=?2 WHERE id=?1",params![appointment_id,now])?;
                } else {
                    let duplicate:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM workspace_live_business_duties
                        WHERE grantee_id=?1 AND action=?2 AND task_id=?3 AND object_kind=?4 AND object_id=?5 AND binding_digest=?6)",
                        params![draft.grantee,selector.action(),task,target.object_kind,target.object_id,target.binding_digest],|r|r.get(0))?;
                    if duplicate || system_grantee &&
                        live_system_appointment(&tx,&draft.grantee,selector.action(),&target,now)?.is_some() {
                        return Err(Error::Conflict("同对象上已有有效专项职责"));
                    }
                    tx.execute(
                        "UPDATE workspace_business_duty_appointments SET issued_at=?2 WHERE id=?1",
                        params![appointment_id, now],
                    )?;
                }
                (appointment_id, operation, reason)
            }
            BusinessDutyChange::Revoke {
                appointment_id,
                reason,
            } => {
                let draft = Draft::read(&tx, task, appointment_id)?;
                if principal != draft.issuer && principal != draft.approver {
                    return Err(DENIED);
                }
                if draft.revoked_at.is_some() {
                    return draft.response(appointment_id, principal, now);
                }
                if draft.consumed_at.is_some() {
                    return Err(Error::Conflict("已执行的决定保留原审批与审计"));
                }
                if !valid_text(&reason, 500) {
                    return Err(Error::BadRequest("请填写撤销原因"));
                }
                tx.execute(
                    "UPDATE workspace_business_duty_appointments SET revoked_at=?2 WHERE id=?1",
                    params![appointment_id, now],
                )?;
                super::workspace_delegation::note_role_losses(&tx, now)?;
                (appointment_id, "revoke", reason)
            }
        };
        event(&tx, id, operation, principal, now, &reason)?;
        let result = Draft::read(&tx, task, id)?.response(id, principal, now)?;
        tx.commit()?;
        Ok(result)
    }
}
