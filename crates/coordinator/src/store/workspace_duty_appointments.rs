use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{
    Store, valid_text, workbench_accounts::AccountIdentity,
    workspace_auth::{require_workspace_permission, task_business_version},
    workspace_memberships::is_authoritative, workspace_scope::task_scope,
};
use crate::{evidence::valid_digest, model::Error};

const ACTION: &str = "task.evidence.read";
const DENIED: Error = Error::Forbidden("没有该对象的专项任命办理权");
const STALE: Error = Error::Conflict("任命、成员或业务版本已变化，请重新登记");

/// Entries come from trusted deployment configuration, never an HTTP request.
/// An entry identifies a verified natural person's authority over one exact source object.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct AppointingAuthority {
    pub(super) approver_id: String,
    pub(super) issuer_id: String,
    pub(super) workspace_id: String,
    pub(super) project_id: Option<String>,
    pub(super) task_id: i64,
    pub(super) action: String,
    pub(super) origin_digest: String,
    pub(super) not_after: Option<i64>,
    pub(super) bound_object_kind: Option<String>,
    pub(super) bound_object_id: Option<i64>,
    pub(super) target_workspace_id: Option<String>,
    pub(super) target_project_id: Option<String>,
    pub(super) delivery_channel: Option<String>,
    pub(super) delivery_destination: Option<String>,
}

pub(super) fn authorities() -> Result<Vec<AppointingAuthority>, Error> {
    match std::env::var("COORDINATOR_DUTY_APPOINTING_AUTHORITIES") {
        Ok(text) => serde_json::from_str(&text)
            .map_err(|_| Error::Internal("invalid duty appointment authority configuration".into())),
        Err(std::env::VarError::NotPresent) => Ok(Vec::new()),
        Err(_) => Err(Error::Internal("invalid duty appointment authority configuration".into())),
    }
}

#[derive(Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum EvidenceAppointmentChange {
    Register {
        issuer_id: String,
        grantee_membership_id: i64,
        attempt_id: i64,
        digest: String,
        #[serde(default)]
        expires_at: Option<i64>,
        request_key: String,
        reason: String,
    },
    Approve {
        appointment_id: i64,
        reason: String,
        #[serde(default)]
        expected_binding: Option<EvidenceBinding>,
    },
    Revoke { appointment_id: i64, reason: String },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct EvidenceBinding {
    task_id: i64,
    attempt_id: i64,
    digest: String,
    scope_version: i64,
    business_version: i64,
}

struct Draft {
    id: i64,
    source_key: Option<String>,
    task_id: i64,
    workspace_id: String,
    project_id: Option<String>,
    approver: String,
    issuer: String,
    grantee: String,
    membership: i64,
    membership_version: i64,
    scope_version: i64,
    business_version: i64,
    attempt: i64,
    digest: String,
    origin_digest: String,
    expires_at: Option<i64>,
    approved_at: Option<i64>,
    revoked_at: Option<i64>,
    authority: Option<i64>,
}

impl Draft {
    fn read(db: &Connection, task: i64, id: i64) -> Result<Self, Error> {
        db.query_row(
            "SELECT id,approver_id,issuer_id,grantee_id,grantee_membership_id,membership_version,
               scope_version,business_version,evidence_attempt_id,evidence_digest,origin_digest,
               expires_at,approved_at,revoked_at,authority_id,task_id,workspace_id,project_id,source_key
             FROM workspace_duty_appointments WHERE id=?1 AND task_id=?2 AND action=?3",
            params![id, task, ACTION],
            |r| Ok(Self {
                id:r.get(0)?, approver:r.get(1)?, issuer:r.get(2)?, grantee:r.get(3)?,
                membership:r.get(4)?, membership_version:r.get(5)?, scope_version:r.get(6)?,
                business_version:r.get(7)?, attempt:r.get(8)?, digest:r.get(9)?,
                origin_digest:r.get(10)?, expires_at:r.get(11)?, approved_at:r.get(12)?,
                revoked_at:r.get(13)?, authority:r.get(14)?, task_id:r.get(15)?, workspace_id:r.get(16)?, project_id:r.get(17)?, source_key:r.get(18)?,
            }),
        ).optional()?.ok_or(DENIED)
    }

    fn response(&self, now: i64) -> Value {
        let status = match (self.revoked_at, self.expires_at, self.approved_at) {
            (Some(_), _, _) => "revoked",
            _ if self.source_key.is_none() => "upstream_unverified",
            (_, None, _) => "awaiting_expiry",
            (_, Some(expiry), _) if expiry <= now => "expired",
            (_, _, Some(_)) => "approved",
            _ => "awaiting_confirmation",
        };
        json!({"appointment_id":self.id,"status":status,"expires_at":self.expires_at,
            "issuer_id":self.issuer,"grantee_id":self.grantee,"attempt_id":self.attempt,
            "digest":self.digest,"scope_version":self.scope_version,"business_version":self.business_version,
            "membership_version":self.membership_version,
            "task_id":self.task_id,"workspace_id":self.workspace_id,"project_id":self.project_id,"action":ACTION,
            "origin_digest":self.origin_digest,"source_key":self.source_key})
    }
}

pub(super) fn active_person(db: &Connection, person: &str) -> Result<(), Error> {
    let enabled: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM workspace_principals p JOIN workbench_accounts w ON w.principal_id=p.id
           WHERE p.id=?1 AND p.kind='person' AND p.active=1 AND w.active=1 AND w.password_hash IS NOT NULL
             AND w.temporary_until IS NULL)",
        [person], |r| r.get(0),
    )?;
    if enabled { Ok(()) } else { Err(DENIED) }
}

fn record(db: &Connection, id: i64, operation: &str, actor: &str, now: i64, reason: &str)
    -> Result<(), Error>
{
    db.execute(
        "INSERT INTO workspace_duty_appointment_events(appointment_id,operation,actor_id,occurred_at,reason)
         VALUES(?1,?2,?3,?4,?5)", params![id, operation, actor, now, reason],
    )?;
    Ok(())
}

impl Store {
    pub(crate) fn evidence_appointments(&self, actor: &AccountIdentity, task: i64, now: i64)
        -> Result<Value, Error>
    {
        let mut stmt = self.db.prepare(
            "SELECT id FROM workspace_duty_appointments
             WHERE task_id=?1 AND action=?2 AND (approver_id=?3 OR issuer_id=?3 OR registered_by=?3)
             ORDER BY id DESC LIMIT 100",
        )?;
        let ids = stmt.query_map(params![task,ACTION,actor.principal_id], |r| r.get::<_,i64>(0))?
            .collect::<Result<Vec<_>,_>>()?;
        let rows = ids.into_iter().map(|id| {
            let draft = Draft::read(&self.db,task,id)?;
            let mut document = draft.response(now);
            document["can_approve"] = json!(draft.source_key.is_some() && draft.approver == actor.principal_id
                && draft.expires_at.is_some_and(|expiry| expiry > now)
                && draft.approved_at.is_none() && draft.revoked_at.is_none());
            document["can_revoke"] = json!(draft.approver == actor.principal_id && draft.revoked_at.is_none());
            document["can_revoke_source"] = json!(draft.approver == actor.principal_id && draft.revoked_at.is_none() && draft.source_key.is_some());
            Ok(document)
        }).collect::<Result<Vec<_>,Error>>()?;
        let scope = task_scope(&self.db, task)?.ok_or(Error::NotFound)?;
        require_workspace_permission(&self.db, &actor.principal_id, "task.read", &scope.workspace_id,
            scope.delivery_project_id.as_deref(), "task", &task.to_string())?;
        let mut options = Vec::new();
        for rule in authorities()?.into_iter().filter(|rule|
            rule.workspace_id == scope.workspace_id && rule.project_id == scope.delivery_project_id
            && rule.task_id == task && rule.action == ACTION && valid_digest(&rule.origin_digest)
            && rule.issuer_id != rule.approver_id
            && (rule.issuer_id == actor.principal_id || rule.approver_id == actor.principal_id)
        ) {
            let mut members = self.db.prepare(
                "SELECT m.id,w.display_name FROM workspace_memberships m
                 JOIN workspace_principals p ON p.id=m.principal_id AND p.active=1 AND p.kind='person'
                 JOIN workbench_accounts w ON w.principal_id=p.id AND w.active=1
                     AND w.password_hash IS NOT NULL AND w.temporary_until IS NULL
                 WHERE m.workspace_id=?1 AND m.removed_at IS NULL AND m.base_role IN ('reader','editor')
                     AND m.principal_id NOT IN (?2,?3) ORDER BY w.display_name,m.id",
            )?;
            let people = members.query_map(params![rule.workspace_id,rule.issuer_id,rule.approver_id],
                |r| Ok(json!({"id":r.get::<_,i64>(0)?,"name":r.get::<_,String>(1)?})))?
                .collect::<Result<Vec<_>,_>>()?;
            options.push(json!({"issuer_id":rule.issuer_id,"members":people,"not_after":rule.not_after}));
        }
        Ok(json!({"appointments":rows,"registration":options}))
    }

    pub(crate) fn change_evidence_appointment(
        &mut self, actor: &AccountIdentity, task: i64, change: EvidenceAppointmentChange, now: i64,
    ) -> Result<Value, Error> {
        let tx = self.db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if !is_authoritative(&tx)? { return Err(DENIED); }
        let person = actor.principal_id.as_str();
        active_person(&tx, person)?;
        let scope = task_scope(&tx, task)?.ok_or(Error::NotFound)?;
        let project = scope.delivery_project_id.as_deref();
        let business = task_business_version(&tx, task)?;
        let mut configured = authorities()?;
        configured.retain(|rule| rule.workspace_id==scope.workspace_id && rule.project_id.as_deref()==project
            && rule.task_id==task && rule.action==ACTION && valid_digest(&rule.origin_digest));
        let id = match change {
            EvidenceAppointmentChange::Register {
                issuer_id, grantee_membership_id, attempt_id, digest, expires_at, request_key, reason,
            } => {
                if !valid_text(&request_key,100) || !valid_text(&reason,500) || !valid_digest(&digest) {
                    return Err(Error::BadRequest("请填写登记理由及有效证据"));
                }
                let mut eligible = configured.iter().filter(|rule| rule.issuer_id==issuer_id
                    && rule.approver_id!=issuer_id && (rule.approver_id==person || rule.issuer_id==person));
                let rule = eligible.next().ok_or(DENIED)?;
                if eligible.next().is_some() { return Err(DENIED); }
                let source_key=super::workspace_duty_authority_sources::key("task",rule)?;
                super::workspace_duty_authority_sources::register(&tx,&source_key,"task",&rule.approver_id,&rule.issuer_id,
                    &rule.origin_digest,rule.not_after,now)?;
                if let Some(expiry) = expires_at {
                    if expiry<=now || rule.not_after.is_none_or(|limit| expiry>limit) {
                        return Err(Error::BadRequest("到期时间必须在已核验的批准期限内"));
                    }
                }
                active_person(&tx, &issuer_id)?;
                active_person(&tx, &rule.approver_id)?;
                let (grantee, membership_version): (String,i64) = tx.query_row(
                    "SELECT principal_id,version FROM workspace_memberships
                     WHERE id=?1 AND workspace_id=?2 AND removed_at IS NULL AND base_role IN ('reader','editor')",
                    params![grantee_membership_id,scope.workspace_id], |r| Ok((r.get(0)?,r.get(1)?)),
                ).optional()?.ok_or(DENIED)?;
                active_person(&tx,&grantee)?;
                if grantee==issuer_id || grantee==rule.approver_id { return Err(DENIED); }
                require_workspace_permission(&tx,&issuer_id,"task.read",&scope.workspace_id,project,"task",&task.to_string())?;
                let matches_evidence: bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM attempts a JOIN evidence_uploads e ON e.attempt_id=a.id
                      WHERE a.id=?1 AND a.task_id=?2 AND e.digest=?3)",
                    params![attempt_id,task,digest], |r| r.get(0),
                )?;
                if !matches_evidence { return Err(DENIED); }
                let prior: Option<i64> = tx.query_row(
                    "SELECT id FROM workspace_duty_appointments WHERE registered_by=?1 AND request_key=?2",
                    params![person,request_key], |r| r.get(0),
                ).optional()?;
                if let Some(id) = prior {
                    let original = Draft::read(&tx,task,id)?;
                    if original.issuer!=issuer_id || original.membership!=grantee_membership_id
                        || original.attempt!=attempt_id || original.digest!=digest || original.expires_at!=expires_at
                        || original.approver!=rule.approver_id || original.origin_digest!=rule.origin_digest || original.source_key.as_deref()!=Some(source_key.as_str())
                    { return Err(STALE); }
                    return Ok(original.response(now));
                }
                tx.execute(
                    "INSERT INTO workspace_duty_appointments(task_id,workspace_id,project_id,action,approver_id,issuer_id,
                      grantee_id,grantee_membership_id,membership_version,scope_version,business_version,evidence_attempt_id,
                      evidence_digest,origin_digest,registered_by,registered_at,request_key,expires_at)
                     VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18)",
                    params![task,scope.workspace_id,project,ACTION,rule.approver_id,issuer_id,grantee,grantee_membership_id,
                        membership_version,scope.scope_version,business,attempt_id,digest,rule.origin_digest,person,now,request_key,expires_at],
                )?;
                let id=tx.last_insert_rowid();
                tx.execute("UPDATE workspace_duty_appointments SET source_key=?2 WHERE id=?1",params![id,source_key])?;
                record(&tx,id,"register",person,now,&reason)?;
                id
            },
            EvidenceAppointmentChange::Approve { appointment_id, reason, expected_binding } => {
                let draft = Draft::read(&tx,task,appointment_id)?;
                if draft.approver!=person || draft.issuer==person || draft.revoked_at.is_some() {
                    return Err(DENIED);
                }
                if let Some(expected)=expected_binding {
                    if expected.task_id!=draft.task_id || expected.attempt_id!=draft.attempt || expected.digest!=draft.digest
                        || expected.scope_version!=draft.scope_version || expected.business_version!=draft.business_version
                    { return Err(STALE); }
                }
                let expiry=draft.expires_at.filter(|value| *value>now)
                    .ok_or(Error::Conflict("请先登记已核验的有效期"))?;
                let mut rules=configured.iter().filter(|rule| rule.approver_id==person && rule.issuer_id==draft.issuer
                    && rule.origin_digest==draft.origin_digest && rule.not_after.is_some_and(|limit| expiry<=limit));
                let rule=rules.next().ok_or(DENIED)?;
                if rules.next().is_some() { return Err(DENIED); }
                let current_source=super::workspace_duty_authority_sources::key("task",rule)?;
                super::workspace_duty_authority_sources::require_live(&tx,draft.source_key.as_deref(),&current_source,expiry,now)?;
                active_person(&tx,&draft.issuer)?;
                active_person(&tx,&draft.grantee)?;
                let current: bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM workspace_duty_appointments a
                       JOIN workspace_memberships m ON m.id=a.grantee_membership_id
                         AND m.version=a.membership_version AND m.removed_at IS NULL AND m.principal_id=a.grantee_id
                       WHERE a.id=?1 AND a.workspace_id=?2 AND a.project_id IS ?3)",
                    params![appointment_id,scope.workspace_id,project], |r| r.get(0),
                )?;
                if !current || draft.scope_version!=scope.scope_version || draft.business_version!=business {
                    return Err(STALE);
                }
                if draft.approved_at.is_some() { return Ok(draft.response(now)); }
                if !valid_text(&reason,500) { return Err(Error::BadRequest("请填写批准理由")); }
                let reference=format!("workspace-duty-appointment:{appointment_id}");
                tx.execute(
                    "INSERT INTO workspace_duty_authorities(issuer_id,grantee_membership_id,workspace_id,object_kind,
                     object_id,action,scope_version,business_version,evidence_attempt_id,evidence_digest,basis_kind,
                     basis_reference,delegation_allowed,not_after,appointment_id)
                     VALUES(?1,?2,?3,'task',?4,?5,?6,?7,?8,?9,'current_object_approval',?10,1,?11,?12)",
                    params![draft.issuer,draft.membership,scope.workspace_id,task,ACTION,draft.scope_version,
                        business,draft.attempt,draft.digest,reference,expiry,appointment_id],
                )?;
                let authority=tx.last_insert_rowid();
                tx.execute("UPDATE workspace_duty_appointments SET approved_at=?2,authority_id=?3 WHERE id=?1",
                    params![appointment_id,now,authority])?;
                record(&tx,appointment_id,"approve",person,now,&reason)?;
                appointment_id
            },
            EvidenceAppointmentChange::Revoke { appointment_id, reason } => {
                let draft=Draft::read(&tx,task,appointment_id)?;
                if draft.approver!=person { return Err(DENIED); }
                if draft.revoked_at.is_some() { return Ok(draft.response(now)); }
                if !valid_text(&reason,500) { return Err(Error::BadRequest("请填写撤回理由")); }
                tx.execute("UPDATE workspace_duty_appointments SET revoked_at=?2 WHERE id=?1",params![appointment_id,now])?;
                if let Some(authority) = draft.authority {
                    tx.execute("UPDATE workspace_duty_authorities SET revoked_at=?2 WHERE id=?1 AND revoked_at IS NULL",
                        params![authority,now])?;
                    tx.execute("UPDATE workspace_specialist_duties SET revoked_at=?2 WHERE authority_id=?1 AND revoked_at IS NULL",
                        params![authority,now])?;
                    super::workspace_delegation::note_role_losses(&tx,now)?;
                }
                record(&tx,appointment_id,"revoke",person,now,&reason)?;
                appointment_id
            },
        };
        let response=Draft::read(&tx,task,id)?.response(now);
        tx.commit()?;
        Ok(response)
    }
}
