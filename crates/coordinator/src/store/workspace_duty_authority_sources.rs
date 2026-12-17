use std::collections::HashSet;

use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{
    Store, valid_text, workbench_accounts::AccountIdentity,
    workspace_duty_appointments::active_person,
};
use crate::{
    evidence::{digest, valid_digest},
    model::Error,
};

const DENIED: Error = Error::Forbidden("上游签发依据不可用");

pub(super) fn key(kind: &str, rule: &impl Serialize) -> Result<String, Error> {
    Ok(digest(&serde_json::to_vec(&(kind, rule))?))
}

pub(super) fn register(
    db: &Connection,
    source_key: &str,
    kind: &str,
    approver: &str,
    issuer: &str,
    reference: &str,
    expires: Option<i64>,
    now: i64,
) -> Result<(), Error> {
    db.execute("INSERT INTO workspace_duty_authority_sources (source_key,source_kind,approver_id,issuer_id,
        configured_source_digest,expires_at,registered_at) VALUES(?1,?2,?3,?4,?5,?6,?7)
        ON CONFLICT(source_key) DO NOTHING",params![source_key,kind,approver,issuer,reference,expires,now])?;
    let allowed: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM workspace_duty_authority_sources
        WHERE source_key=?1 AND source_kind=?2 AND approver_id=?3 AND issuer_id=?4
        AND configured_source_digest=?5 AND expires_at IS ?6 AND revoked_at IS NULL
        AND (expires_at IS NULL OR expires_at>?7))",
        params![source_key, kind, approver, issuer, reference, expires, now],
        |r| r.get(0),
    )?;
    if allowed { Ok(()) } else { Err(DENIED) }
}

pub(super) fn require_live(
    db: &Connection,
    source: Option<&str>,
    current: &str,
    expires: i64,
    now: i64,
) -> Result<(), Error> {
    if source != Some(current) {
        return Err(DENIED);
    }
    let found: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM workspace_live_duty_authority_sources
        WHERE source_key=?1 AND expires_at>=?2 AND expires_at>?3)",
        params![current, expires, now],
        |r| r.get(0),
    )?;
    if found { Ok(()) } else { Err(DENIED) }
}

fn revoke(
    db: &Connection,
    key: &str,
    by: Option<&str>,
    reason: &str,
    now: i64,
) -> Result<Value, Error> {
    let status = db
        .query_row(
            "SELECT revoked_at FROM workspace_duty_authority_sources WHERE source_key=?1",
            [key],
            |r| r.get::<_, Option<i64>>(0),
        )
        .optional()?
        .ok_or(DENIED)?;
    if status.is_some() {
        return Ok(json!({"revoked":true,"affected":{"evidence":0,"task":0,"project":0}}));
    }
    db.execute("UPDATE workspace_duty_authority_sources SET revoked_at=?2,revoked_by=?3,revoke_reason=?4 WHERE source_key=?1",
        params![key,now,by,reason])?;
    // Automatic withdrawals retain their audit on the source without impersonating a person.
    db.execute("INSERT OR IGNORE INTO workspace_duty_appointment_events
        SELECT id,'revoke',?2,?3,?4 FROM workspace_duty_appointments WHERE source_key=?1 AND revoked_at IS NULL AND ?2 IS NOT NULL",
        params![key,by,now,reason])?;
    db.execute("INSERT OR IGNORE INTO workspace_duty_events(duty_id,authority_id,actor_id,action,reason,occurred_at)
        SELECT d.id,a.id,?2,'revoke',?3,?4 FROM workspace_specialist_duties d
        JOIN workspace_duty_authorities a ON a.id=d.authority_id
        JOIN workspace_duty_appointments e ON e.id=a.appointment_id
        WHERE e.source_key=?1 AND d.revoked_at IS NULL AND ?2 IS NOT NULL",params![key,by,reason,now])?;
    db.execute("UPDATE workspace_specialist_duties SET revoked_at=?2 WHERE revoked_at IS NULL AND authority_id IN
        (SELECT e.authority_id FROM workspace_duty_appointments e WHERE e.source_key=?1)",params![key,now])?;
    db.execute("UPDATE workspace_duty_authorities SET revoked_at=?2 WHERE revoked_at IS NULL AND appointment_id IN
        (SELECT e.id FROM workspace_duty_appointments e WHERE e.source_key=?1)",params![key,now])?;
    let evidence=db.execute("UPDATE workspace_duty_appointments SET revoked_at=?2 WHERE source_key=?1 AND revoked_at IS NULL",
        params![key,now])?;
    db.execute(
        "INSERT OR IGNORE INTO workspace_business_duty_events
        SELECT id,'revoke',?2,?3,?4 FROM workspace_business_duty_appointments
        WHERE source_key=?1 AND revoked_at IS NULL AND consumed_at IS NULL AND ?2 IS NOT NULL",
        params![key, by, now, reason],
    )?;
    let task = db.execute(
        "UPDATE workspace_business_duty_appointments SET revoked_at=?2
        WHERE source_key=?1 AND revoked_at IS NULL AND consumed_at IS NULL",
        params![key, now],
    )?;
    db.execute(
        "INSERT OR IGNORE INTO workspace_project_duty_events
        SELECT id,'revoke',?2,?3,?4 FROM workspace_project_duty_appointments
        WHERE source_key=?1 AND revoked_at IS NULL AND consumed_at IS NULL AND ?2 IS NOT NULL",
        params![key, by, now, reason],
    )?;
    let project = db.execute(
        "UPDATE workspace_project_duty_appointments SET revoked_at=?2
        WHERE source_key=?1 AND revoked_at IS NULL AND consumed_at IS NULL",
        params![key, now],
    )?;
    super::workspace_delegation::note_role_losses(db, now)?;
    Ok(json!({"revoked":true,"affected":{"evidence":evidence,"task":task,"project":project}}))
}

pub(super) fn sync_sources(db: &Connection, now: i64) -> Result<(), Error> {
    let mut keys = HashSet::new();
    for rule in super::workspace_duty_appointments::authorities()? {
        keys.insert(key("task", &rule)?);
    }
    for rule in super::workspace_project_duties::authorities()? {
        keys.insert(key("project", &rule)?);
    }
    let mut stmt = db.prepare(
        "SELECT source_key FROM workspace_duty_authority_sources WHERE revoked_at IS NULL",
    )?;
    let recorded = stmt
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    for source in recorded.into_iter().filter(|source| !keys.contains(source)) {
        revoke(db, &source, None, "受信配置已撤回此签发依据", now)?;
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SourceRevocation {
    reason: String,
}

impl Store {
    pub(crate) fn revoke_duty_source(
        &mut self,
        actor: &AccountIdentity,
        source: &str,
        input: SourceRevocation,
        now: i64,
    ) -> Result<Value, Error> {
        if !valid_digest(source) || !valid_text(&input.reason, 500) {
            return Err(Error::BadRequest("请填写有效的撤销依据"));
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        active_person(&tx, &actor.principal_id)?;
        let allowed: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM workspace_duty_authority_sources
            WHERE source_key=?1 AND approver_id=?2)",
            params![source, actor.principal_id],
            |r| r.get(0),
        )?;
        if !allowed {
            return Err(DENIED);
        }
        let result = revoke(&tx, source, Some(&actor.principal_id), &input.reason, now)?;
        tx.commit()?;
        Ok(result)
    }
}
