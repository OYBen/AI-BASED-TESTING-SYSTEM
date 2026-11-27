use rusqlite::{OptionalExtension, Transaction, TransactionBehavior, params};

use crate::{
    inspector::{
        CommandReceipt, InspectorReportIdentity, NodeRegistration, Observation, RegisterNode,
        SoftAlert, StopCommand,
    },
    model::{Error, StopReceipt},
};

use super::{Store, fenced_attempt, require_active, transition, valid_text, valid_workspace_id};

impl Store {
    pub(crate) fn register_inspector(
        &mut self,
        registration: RegisterNode,
        now: i64,
    ) -> Result<(NodeRegistration, bool), Error> {
        if !valid_workspace_id(&registration.inspector_id)
            || !valid_text(&registration.runner_id, 128)
        {
            return Err(Error::BadRequest("invalid inspector registration"));
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let created = tx.execute(
            "INSERT INTO inspector_nodes (inspector_id, runner_id, registered_at) VALUES (?1, ?2, ?3)
             ON CONFLICT DO NOTHING",
            params![registration.inspector_id, registration.runner_id, now],
        )? == 1;
        let (runner_id, registered_at, last_sequence): (String, i64, i64) = tx.query_row(
            "SELECT runner_id, registered_at, last_sequence FROM inspector_nodes WHERE inspector_id = ?1",
            [&registration.inspector_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        ).optional()?.ok_or(Error::Conflict("runner is already registered to another inspector"))?;
        if registration.runner_id != runner_id {
            return Err(Error::Conflict(
                "inspector is already registered to another runner",
            ));
        }
        tx.commit()?;
        Ok((
            NodeRegistration {
                inspector_id: registration.inspector_id,
                runner_id,
                registered_at,
                next_sequence: last_sequence + 1,
            },
            created,
        ))
    }

    pub(crate) fn inspector_commands(&self, inspector_id: &str) -> Result<Vec<StopCommand>, Error> {
        let runner_id: String = self
            .db
            .query_row(
                "SELECT runner_id FROM inspector_nodes WHERE inspector_id = ?1",
                [inspector_id],
                |row| row.get(0),
            )
            .optional()?
            .ok_or(Error::NotFound)?;
        let mut query = self.db.prepare(
            "SELECT c.id, a.id, a.runner_id, a.generation, a.role_id, a.workspace_id, c.issued_at
             FROM inspector_commands c JOIN attempts a ON a.id = c.attempt_id
             WHERE c.confirmed_at IS NULL AND a.status = 'stop_pending' AND a.runner_id = ?1
             ORDER BY c.id LIMIT 100",
        )?;
        let rows = query.query_map([runner_id], |row| {
            Ok(StopCommand {
                id: row.get(0)?,
                attempt_id: row.get(1)?,
                runner_id: row.get(2)?,
                generation: row.get(3)?,
                role_id: row.get(4)?,
                workspace_id: row.get(5)?,
                kind: "stop",
                issued_at: row.get(6)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub(crate) fn inspector_observation(
        &mut self,
        report: Observation,
        now: i64,
    ) -> Result<(), Error> {
        if !valid_text(&report.detail, 2_048) {
            return Err(Error::BadRequest("invalid inspector observation detail"));
        }
        let payload = serde_json::to_string(&report)?;
        let identity = &report.identity;
        let incoming_kind = report.kind.as_str();
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if report_is_duplicate(&tx, identity, None, incoming_kind, &payload, now)? {
            return Ok(());
        }
        let attempt = fenced_attempt(&tx, identity.attempt_id, &identity.fence)?;
        require_active(&attempt, now, &["claimed", "loaded", "running"])?;
        match_observation(&tx, identity)?;
        let previous: Option<String> = tx
            .query_row(
                "SELECT kind FROM inspector_reports WHERE attempt_id = ?1 AND kind != 'receipt'
             ORDER BY sequence DESC LIMIT 1",
                [identity.attempt_id],
                |row| row.get(0),
            )
            .optional()?;
        insert_report(&tx, identity, None, incoming_kind, &payload, now)?;
        if let Some(alert) = report.kind.soft_alert()
            && previous.as_deref() == Some(incoming_kind)
        {
            // An alert records two consecutive observations of the same condition. It grants no authority to intervene.
            tx.execute(
                "INSERT INTO inspector_alerts (attempt_id, inspector_id, sequence, kind, detail, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6) ON CONFLICT (attempt_id, kind) DO NOTHING",
                params![identity.attempt_id, identity.inspector_id, identity.sequence, alert, report.detail, now],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn inspector_receipt(
        &mut self,
        command_id: i64,
        report: CommandReceipt,
        now: i64,
    ) -> Result<(), Error> {
        if !valid_text(&report.observation, 2_048) {
            return Err(Error::BadRequest("invalid inspector receipt detail"));
        }
        let payload = serde_json::to_string(&report)?;
        let identity = &report.identity;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if report_is_duplicate(&tx, identity, Some(command_id), "receipt", &payload, now)? {
            return Ok(());
        }
        let (attempt_id, confirmed_at): (i64, Option<i64>) = tx
            .query_row(
                "SELECT attempt_id, confirmed_at FROM inspector_commands WHERE id = ?1",
                [command_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?
            .ok_or(Error::NotFound)?;
        if identity.attempt_id != attempt_id || confirmed_at.is_some() {
            return Err(Error::Conflict(
                "receipt does not match a pending stop command",
            ));
        }
        let attempt = fenced_attempt(&tx, attempt_id, &identity.fence)?;
        if attempt.status != "stop_pending" {
            return Err(Error::Conflict(
                "attempt is not waiting for stop confirmation",
            ));
        }
        match_observation(&tx, identity)?;
        insert_report(&tx, identity, Some(command_id), "receipt", &payload, now)?;
        if report.exit_observed {
            let receipt = StopReceipt {
                fence: identity.fence.clone(),
                inspector_id: identity.inspector_id.clone(),
                observed_at: identity.observed_at,
                observation: report.observation,
            };
            confirm_exit(&tx, attempt_id, &receipt, now)?;
        }
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn stopped(&mut self, id: i64, report: StopReceipt, now: i64) -> Result<(), Error> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        // The legacy path is reserved for unregistered engineering fixtures.
        if tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM inspector_nodes WHERE runner_id = ?1)
                 OR EXISTS(SELECT 1 FROM attempts WHERE id = ?2 AND runner_token_sha256 IS NOT NULL)",
            params![report.fence.runner_id, id],
            |row| row.get::<_, bool>(0),
        )? {
            return Err(Error::Conflict(
                "an independent inspector must acknowledge the stop command",
            ));
        }
        confirm_exit(&tx, id, &report, now)?;
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn inspector_alerts(&self, task_id: i64) -> Result<Vec<SoftAlert>, Error> {
        self.get(task_id)?;
        let mut query = self.db.prepare(
            "SELECT l.id, l.attempt_id, l.kind, l.detail, l.created_at
             FROM inspector_alerts l JOIN attempts a ON a.id = l.attempt_id
             WHERE a.task_id = ?1 ORDER BY l.id",
        )?;
        let rows = query.query_map([task_id], |row| {
            Ok(SoftAlert {
                id: row.get(0)?,
                attempt_id: row.get(1)?,
                kind: row.get(2)?,
                detail: row.get(3)?,
                created_at: row.get(4)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
}

pub(super) fn enqueue_stop(tx: &Transaction<'_>, attempt_id: i64, now: i64) -> Result<(), Error> {
    tx.execute(
        "INSERT INTO inspector_commands (attempt_id, issued_at) VALUES (?1, ?2) ON CONFLICT (attempt_id) DO NOTHING",
        params![attempt_id, now],
    )?;
    Ok(())
}

pub(super) fn enqueue_expired_stops(tx: &Transaction<'_>, now: i64) -> Result<(), Error> {
    tx.execute(
        "INSERT INTO inspector_commands (attempt_id, issued_at)
         SELECT id, ?1 FROM attempts WHERE status = 'running' AND lease_expires_at <= ?1
         ON CONFLICT (attempt_id) DO NOTHING",
        [now],
    )?;
    Ok(())
}

fn report_is_duplicate(
    tx: &Transaction<'_>,
    identity: &InspectorReportIdentity,
    command: Option<i64>,
    kind: &str,
    payload: &str,
    now: i64,
) -> Result<bool, Error> {
    if identity.sequence <= 0
        || identity.sequence == i64::MAX
        || identity.observed_at <= 0
        || identity.observed_at > now + 5
    {
        return Err(Error::BadRequest(
            "invalid inspector report sequence or observation time",
        ));
    }
    let (runner, last_sequence): (String, i64) = tx
        .query_row(
            "SELECT runner_id, last_sequence FROM inspector_nodes WHERE inspector_id = ?1",
            [&identity.inspector_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?
        .ok_or(Error::NotFound)?;
    if runner != identity.fence.runner_id {
        return Err(Error::Conflict(
            "report does not match the inspector's runner",
        ));
    }
    if identity.sequence > last_sequence {
        return Ok(false);
    }
    let stored: Option<(i64, Option<i64>, String, String)> = tx.query_row(
        "SELECT attempt_id, command_id, kind, payload FROM inspector_reports WHERE inspector_id = ?1 AND sequence = ?2",
        params![identity.inspector_id, identity.sequence],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
    ).optional()?;
    if stored.is_some_and(|(attempt_id, command_id, seen_kind, content)| {
        attempt_id == identity.attempt_id
            && command_id == command
            && seen_kind == kind
            && content == payload
    }) {
        return Ok(true);
    }
    Err(Error::Conflict(
        "stale or conflicting inspector report sequence",
    ))
}

fn match_observation(
    tx: &Transaction<'_>,
    identity: &InspectorReportIdentity,
) -> Result<(), Error> {
    let (workspace_id, claim_time): (Option<String>, Option<i64>) = tx.query_row(
        "SELECT a.workspace_id, (SELECT min(e.at) FROM events e WHERE e.kind = 'claimed' AND e.attempt_id = a.id)
         FROM attempts a WHERE a.id = ?1",
        [identity.attempt_id], |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    if identity.workspace_id.is_some() && identity.workspace_id != workspace_id {
        return Err(Error::Conflict(
            "report workspace does not match the attempt",
        ));
    }
    if claim_time.is_some_and(|claimed_at| identity.observed_at < claimed_at) {
        return Err(Error::BadRequest("observation predates this attempt"));
    }
    Ok(())
}

fn insert_report(
    tx: &Transaction<'_>,
    identity: &InspectorReportIdentity,
    command: Option<i64>,
    kind: &str,
    payload: &str,
    now: i64,
) -> Result<(), Error> {
    tx.execute(
        "INSERT INTO inspector_reports (inspector_id, sequence, attempt_id, command_id, kind, payload, received_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![identity.inspector_id, identity.sequence, identity.attempt_id, command, kind, payload, now],
    )?;
    tx.execute(
        "UPDATE inspector_nodes SET last_sequence = ?1 WHERE inspector_id = ?2",
        params![identity.sequence, identity.inspector_id],
    )?;
    Ok(())
}

fn confirm_exit(
    tx: &Transaction<'_>,
    attempt_id: i64,
    report: &StopReceipt,
    now: i64,
) -> Result<(), Error> {
    if !valid_text(&report.inspector_id, 128)
        || !valid_text(&report.observation, 2_048)
        || report.observed_at <= 0
        || report.observed_at > now + 5
    {
        return Err(Error::BadRequest("invalid stop receipt"));
    }
    let receipt = serde_json::to_string(report)?;
    let attempt = fenced_attempt(tx, attempt_id, &report.fence)?;
    if attempt.status == "stopped" {
        let recorded: String = tx.query_row(
            "SELECT stop_receipt FROM attempts WHERE id = ?1",
            [attempt_id],
            |row| row.get(0),
        )?;
        return if receipt == recorded {
            Ok(())
        } else {
            Err(Error::Conflict("stop receipt already recorded"))
        };
    }
    if attempt.status != "stop_pending" {
        return Err(Error::Conflict(
            "attempt is not waiting for stop confirmation",
        ));
    }
    let earliest_exit: Option<i64> = tx.query_row(
        "SELECT COALESCE(max(CASE WHEN kind = 'running' THEN at END), min(CASE WHEN kind = 'claimed' THEN at END))
         FROM events WHERE attempt_id = ?1 AND kind IN ('claimed', 'running')",
        [attempt_id], |row| row.get(0),
    )?;
    if earliest_exit.is_none_or(|started| report.observed_at < started) {
        return Err(Error::BadRequest(
            "stop observation predates this execution",
        ));
    }
    tx.execute(
        "UPDATE attempts SET stop_receipt = ?1 WHERE id = ?2",
        params![receipt, attempt_id],
    )?;
    transition(tx, attempt_id, attempt.task_id, "stopped", now)?;
    tx.execute(
        "UPDATE inspector_commands SET confirmed_at = ?1 WHERE attempt_id = ?2",
        params![now, attempt_id],
    )?;
    Ok(())
}
