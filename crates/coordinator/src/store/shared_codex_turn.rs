use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};

use crate::model::{Error, Fence, RoleId};

use super::{Store, fenced_attempt, transition};

pub(super) const RECOVERY_ONLY: bool = option_env!("SPECUS_SHARED_CODEX_RECOVERY_ONLY").is_some();

pub(super) fn require_recovery_closed(db: &Connection) -> Result<(), Error> {
    if RECOVERY_ONLY && db.query_row(
        "SELECT EXISTS(SELECT 1 FROM inspector_shared_codex_turns b JOIN attempts a ON a.id=b.attempt_id
          WHERE a.status NOT IN ('stopped','submitted','blocked'))",
        [], |row|row.get::<_,bool>(0),
    )? {
        return Err(Error::Conflict("shared Codex attempt is unresolved; compatible recovery is closed"));
    }
    if RECOVERY_ONLY && db.query_row(
        "SELECT EXISTS(SELECT 1 FROM master_turns t
          JOIN trusted_channel_intake_authority a USING(intake_key)
          WHERE t.state IN ('running','reaping','reconcile'))",
        [], |row| row.get::<_,bool>(0),
    )? {
        return Err(Error::Conflict("managed Master turn is unresolved; compatible recovery is closed"));
    }
    Ok(())
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SharedTurnBinding {
    pub(crate) fence: Fence,
    pub(crate) inspector_id: String,
    host_generation: String,
    host_process_identity: String,
    thread_id: String,
    turn_id: Option<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SharedTurnStop {
    pub(crate) binding: SharedTurnBinding,
    command_id: i64,
    terminal: Terminal,
    observed_at: i64,
    event_sha256: String,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Terminal {
    Interrupted,
    Completed,
    Failed,
}

pub(super) fn is_shared(db: &Connection, attempt: i64) -> Result<bool, Error> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM inspector_shared_codex_turns WHERE attempt_id=?1)",
        [attempt],
        |row| row.get(0),
    )?)
}

fn identifier(value: &str) -> bool {
    (1..=128).contains(&value.len())
        && value.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
}

fn digest(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

impl Store {
    pub(crate) fn bind_shared_codex_turn(
        &mut self,
        id: i64,
        binding: SharedTurnBinding,
        now: i64,
    ) -> Result<(), Error> {
        if RECOVERY_ONLY {
            return Err(Error::Forbidden("shared Codex binding is disabled in compatible recovery"));
        }
        if binding.fence.role_id != Some(RoleId::Worker)
            || !identifier(&binding.host_generation)
            || !digest(&binding.host_process_identity)
            || !identifier(&binding.thread_id)
            || binding.turn_id.as_deref().is_some_and(|turn| !identifier(turn))
        {
            return Err(Error::BadRequest("invalid shared Codex binding"));
        }
        let tx = self.db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let attempt = fenced_attempt(&tx, id, &binding.fence)?;
        let previous: Option<(bool, Option<String>)> = tx.query_row(
            "SELECT inspector_id=?2 AND host_generation=?3 AND host_process_identity=?4 AND thread_id=?5,
                    turn_id FROM inspector_shared_codex_turns WHERE attempt_id=?1",
            params![id,binding.inspector_id,binding.host_generation,binding.host_process_identity,binding.thread_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        ).optional()?;
        match previous {
            Some((true, turn)) if turn == binding.turn_id => return Ok(()),
            Some((true, None)) if binding.turn_id.is_some()
                && matches!(attempt.status.as_str(), "running" | "stop_pending") =>
            {
                tx.execute("UPDATE inspector_shared_codex_turns SET turn_id=?2 WHERE attempt_id=?1",
                    params![id,binding.turn_id])?;
            }
            Some(_) => return Err(Error::Conflict("shared Codex attempt binding has changed")),
            None if attempt.status == "running" && attempt.lease_expires_at > now && binding.turn_id.is_none() => {
                let wrote = tx.execute(
                    "INSERT INTO inspector_shared_codex_turns
                        (attempt_id,inspector_id,host_generation,host_process_identity,thread_id,bound_at)
                     SELECT ?1,i.inspector_id,?3,?4,?5,?6
                     FROM inspector_nodes i JOIN attempts a ON a.id=?1 AND a.runner_id=i.runner_id
                     WHERE i.inspector_id=?2
                       AND NOT EXISTS(SELECT 1 FROM inspector_app_server_bindings WHERE attempt_id=?1)
                     ON CONFLICT DO NOTHING",
                    params![id,binding.inspector_id,binding.host_generation,binding.host_process_identity,binding.thread_id,now],
                )?;
                if wrote != 1 {
                    return Err(Error::Conflict("could not establish exclusive shared Codex binding"));
                }
            }
            None => return Err(Error::Conflict("establish the shared Codex binding before starting its turn")),
        }
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn confirm_shared_codex_stop(
        &mut self,
        id: i64,
        report: SharedTurnStop,
        now: i64,
    ) -> Result<(), Error> {
        if RECOVERY_ONLY {
            return Err(Error::Forbidden("shared Codex receipt is disabled in compatible recovery"));
        }
        let Some(turn) = report.binding.turn_id.as_deref() else {
            return Err(Error::BadRequest("observed shared terminal turn is required"));
        };
        if report.binding.fence.role_id != Some(RoleId::Worker)
            || !digest(&report.event_sha256) || report.observed_at <= 0 || report.observed_at > now.saturating_add(5) {
            return Err(Error::BadRequest("invalid shared terminal observation"));
        }
        let payload = serde_json::to_string(&report)?;
        let tx = self.db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let a = fenced_attempt(&tx, id, &report.binding.fence)?;
        let command: Option<(i64, Option<i64>, Option<String>)> = tx.query_row(
            "SELECT c.issued_at,c.confirmed_at,r.receipt FROM inspector_commands c
             JOIN inspector_shared_codex_turns b ON b.attempt_id=c.attempt_id
             LEFT JOIN inspector_shared_codex_stops r ON r.command_id=c.id
             WHERE c.id=?1 AND c.attempt_id=?2 AND b.inspector_id=?3 AND b.host_generation=?4
               AND b.host_process_identity=?5 AND b.thread_id=?6 AND b.turn_id=?7",
            params![report.command_id,id,report.binding.inspector_id,report.binding.host_generation,
                report.binding.host_process_identity,report.binding.thread_id,turn],
            |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?)),
        ).optional()?;
        let Some((issued, confirmed, existing)) = command else {
            return Err(Error::Conflict("terminal observation does not match the pending shared turn"));
        };
        if let Some(existing) = existing {
            return if existing == payload { Ok(()) } else { Err(Error::Conflict("shared stop already confirmed")) };
        }
        if a.status != "stop_pending" || confirmed.is_some() || report.observed_at < issued {
            return Err(Error::Conflict("shared terminal observation is out of sequence"));
        }
        tx.execute("INSERT INTO inspector_shared_codex_stops VALUES(?1,?2,?3,?4)",
            params![report.command_id,id,now,payload])?;
        transition(&tx, id, a.task_id, "stopped", now)?;
        tx.execute("UPDATE inspector_commands SET confirmed_at=?2 WHERE id=?1",
            params![report.command_id,now])?;
        tx.commit()?;
        Ok(())
    }
}
