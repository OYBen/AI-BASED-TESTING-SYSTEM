use rusqlite::{OptionalExtension, Transaction, TransactionBehavior, params};

use crate::{
    inspector::{
        AppServerBinding, AppServerProgress, CommandReceipt, CommandReceiptInput,
        InspectorReportIdentity, NodeRegistration, Observation, ObservationGap, RegisterNode,
        SoftAlert, StopCommand,
    },
    model::{Error, StopReceipt},
};

use super::{Store, fenced_attempt, require_active, transition, valid_text, valid_workspace_id};

const APP_SERVER_POLICY: &str = "app-server-turn-v1";
const MODEL_WAIT_SECONDS: i64 = 5;
const NO_PROGRESS_SECONDS: i64 = 8;
const MIN_SAMPLE_GAP_SECONDS: i64 = 2;
const MAX_SAMPLE_GAP_SECONDS: i64 = 4;
const SAMPLE_FRESHNESS_SECONDS: i64 = 3;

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

    pub(crate) fn bind_inspector_app_server(
        &mut self,
        attempt_id: i64,
        binding: AppServerBinding,
        now: i64,
    ) -> Result<(), Error> {
        if !valid_workspace_id(&binding.workspace_id) || binding.fence.role_id.is_none() {
            return Err(Error::BadRequest(
                "app server binding requires workspace and role",
            ));
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let attempt = fenced_attempt(&tx, attempt_id, &binding.fence)?;
        if super::shared_codex_turn::is_shared(&tx, attempt_id)? {
            return Err(Error::Conflict("shared Codex attempt requires shared turn evidence"));
        }
        require_active(&attempt, now, &["running"])?;
        let valid: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM inspector_nodes i JOIN attempts a ON a.runner_id=i.runner_id
                WHERE a.id=?1 AND i.inspector_id=?2 AND a.workspace_id=?3)",
            params![attempt_id,binding.inspector_id,binding.workspace_id], |row|row.get(0),
        )?;
        if !valid {
            return Err(Error::Conflict(
                "app server binding does not match inspector and workspace",
            ));
        }
        tx.execute(
            "INSERT INTO inspector_app_server_bindings(attempt_id,inspector_id,workspace_id,bound_at)
             VALUES(?1,?2,?3,?4) ON CONFLICT(attempt_id) DO NOTHING",
            params![attempt_id,binding.inspector_id,binding.workspace_id,now],
        )?;
        tx.commit()?;
        Ok(())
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
        let binding = app_server_binding(&tx, identity)?;
        let previous: Option<String> = tx
            .query_row(
                "SELECT kind FROM inspector_reports WHERE attempt_id = ?1 AND kind != 'receipt'
             ORDER BY sequence DESC LIMIT 1",
                [identity.attempt_id],
                |row| row.get(0),
            )
            .optional()?;
        let raise = match (binding, report.app_server.as_ref()) {
            (Some(bound_at), Some(progress)) => {
                require_active(&attempt, now, &["running"])?;
                app_server_alert(&tx, identity, progress, incoming_kind, bound_at, now)?
            }
            (Some(_), None) | (None, Some(_)) => {
                return Err(Error::Conflict(
                    "app server observations require managed binding and evidence",
                ));
            }
            (None, None) => previous.as_deref() == Some(incoming_kind),
        };
        insert_report(&tx, identity, None, incoming_kind, &payload, now)?;
        if let Some(alert) = report.kind.soft_alert()
            && raise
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

    pub(crate) fn record_inspector_gap(
        &mut self,
        gap: ObservationGap,
        now: i64,
    ) -> Result<(), Error> {
        let ObservationGap {
            kind: crate::inspector::GapKind::ObservationInsufficient,
            workload: crate::inspector::GapWorkload::AppServer,
            inspector_id,
            attempt_id,
            workspace_id,
            observed_at,
            cause,
            fence,
        } = gap;
        if observed_at <= 0 || observed_at > now + 5 || fence.role_id.is_none() {
            return Err(Error::BadRequest("invalid inspector gap observation"));
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        // Validate the historical fence, without requiring a live lease.
        fenced_attempt(&tx, attempt_id, &fence)?;
        let valid: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM inspector_app_server_bindings b
             JOIN inspector_nodes i ON i.inspector_id=b.inspector_id
             WHERE b.attempt_id=?1 AND b.inspector_id=?2 AND b.workspace_id=?3
               AND i.runner_id=?4 AND b.bound_at<=?5)",
            params![
                attempt_id,
                inspector_id,
                workspace_id,
                fence.runner_id,
                observed_at
            ],
            |row| row.get(0),
        )?;
        if !valid {
            return Err(Error::Conflict(
                "observation gap does not match a managed attempt",
            ));
        }
        let prior: Option<(i64, String)> = tx
            .query_row(
                "SELECT observed_at,cause FROM inspector_observation_gaps WHERE attempt_id=?1",
                [attempt_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        if let Some((first_at, first_cause)) = prior {
            return if first_at == observed_at && first_cause == cause.as_str() {
                Ok(())
            } else {
                Err(Error::Conflict(
                    "the attempt already has a different observation gap",
                ))
            };
        }
        tx.execute(
            "INSERT INTO inspector_observation_gaps(attempt_id,observed_at,received_at,cause) VALUES(?1,?2,?3,?4)",
            params![attempt_id,observed_at,now,cause.as_str()],
        )?;
        tx.commit()?;
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn inspector_receipt(
        &mut self,
        command_id: i64,
        report: CommandReceipt,
        now: i64,
    ) -> Result<(), Error> {
        self.receive_inspector_receipt(
            command_id,
            CommandReceiptInput {
                report,
                receipt_state: None,
            },
            now,
        )
    }

    pub(crate) fn receive_inspector_receipt(
        &mut self,
        command_id: i64,
        input: CommandReceiptInput,
        now: i64,
    ) -> Result<(), Error> {
        let report = input.report;
        let mut payload = serde_json::to_string(&report)?;
        if let Some(kind) = input.receipt_state {
            let mut document = serde_json::to_value(&report)?;
            document["receipt_state"] = serde_json::to_value(kind)?;
            payload = serde_json::to_string(&document)?;
        }
        let result = if report.exit_observed && input.receipt_state.is_some() {
            Err(Error::BadRequest(
                "node receipt state conflicts with confirmed exit",
            ))
        } else {
            self.apply_inspector_receipt(command_id, &report, &payload, now)
        };
        if let Err(
            error @ (Error::BadRequest(_)
            | Error::Conflict(_)
            | Error::NotFound
            | Error::Forbidden(_)),
        ) = &result
        {
            self.record_unaccepted_receipt(command_id, &report.identity, &payload, error, now)?;
        }
        result
    }

    fn apply_inspector_receipt(
        &mut self,
        command_id: i64,
        report: &CommandReceipt,
        payload: &str,
        now: i64,
    ) -> Result<(), Error> {
        if !valid_text(&report.observation, 2_048) {
            return Err(Error::BadRequest("invalid inspector receipt detail"));
        }
        let identity = &report.identity;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if report_is_duplicate(&tx, identity, Some(command_id), "receipt", payload, now)? {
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
        app_server_binding(&tx, identity)?;
        insert_report(&tx, identity, Some(command_id), "receipt", payload, now)?;
        if report.exit_observed {
            let receipt = StopReceipt {
                fence: identity.fence.clone(),
                inspector_id: identity.inspector_id.clone(),
                observed_at: identity.observed_at,
                observation: report.observation.clone(),
            };
            confirm_exit(&tx, attempt_id, &receipt, now)?;
        }
        tx.commit()?;
        Ok(())
    }

    fn record_unaccepted_receipt(
        &self,
        command_id: i64,
        identity: &InspectorReportIdentity,
        payload: &str,
        error: &Error,
        now: i64,
    ) -> Result<(), Error> {
        let inspector_runner: Option<String> = self
            .db
            .query_row(
                "SELECT runner_id FROM inspector_nodes WHERE inspector_id=?1",
                [&identity.inspector_id],
                |row| row.get(0),
            )
            .optional()?;
        let Some(inspector_runner) = inspector_runner else {
            return Ok(());
        };
        let command = self.db.query_row(
            "SELECT a.id,a.generation,a.runner_id,a.status,c.confirmed_at FROM inspector_commands c
             JOIN attempts a ON a.id=c.attempt_id WHERE c.id=?1",
            [command_id], |row| Ok((
                row.get::<_,i64>(0)?, row.get::<_,i64>(1)?, row.get::<_,String>(2)?,
                row.get::<_,String>(3)?, row.get::<_,Option<i64>>(4)?,
            )),
        ).optional()?;
        let (attempt, outcome, reason) = match command {
            Some((attempt, generation, runner, status, confirmed)) => {
                let (outcome, reason) =
                    if inspector_runner != runner || identity.fence.runner_id != runner {
                        ("rejected", "runner_mismatch")
                    } else if identity.attempt_id != attempt {
                        ("rejected", "attempt_mismatch")
                    } else if identity.fence.generation != generation {
                        ("wrong_generation", "generation_mismatch")
                    } else if confirmed.is_some() {
                        ("late", "command_already_confirmed")
                    } else if status != "stop_pending" {
                        ("late", "attempt_no_longer_waiting")
                    } else {
                        let reason = match error {
                            Error::BadRequest(
                                "node receipt state conflicts with confirmed exit",
                            ) => "conflicting_receipt_state",
                            Error::BadRequest("invalid inspector receipt detail") => {
                                "invalid_receipt_detail"
                            }
                            Error::BadRequest(
                                "invalid inspector report sequence or observation time",
                            ) => "invalid_sequence_or_observed_at",
                            Error::BadRequest(
                                "observation predates this attempt"
                                | "stop observation predates this execution",
                            ) => "observation_predates_attempt",
                            Error::Conflict("stale or conflicting inspector report sequence") => {
                                "stale_or_conflicting_sequence"
                            }
                            Error::Conflict(
                                "report workspace does not match the attempt"
                                | "report does not match the managed app server binding",
                            ) => "observation_binding_mismatch",
                            _ => "receipt_validation_failed",
                        };
                        ("rejected", reason)
                    };
                (Some(attempt), outcome, reason)
            }
            None => {
                let attempt = self
                    .db
                    .query_row(
                        "SELECT id FROM attempts WHERE id=?1 AND runner_id=?2",
                        params![identity.attempt_id, inspector_runner],
                        |row| row.get::<_, i64>(0),
                    )
                    .optional()?;
                (attempt, "unknown", "unknown_command")
            }
        };
        self.db.execute(
            "INSERT INTO inspector_receipt_exceptions(command_id,attempt_id,inspector_id,reported_attempt_id,
                    reported_generation,sequence,observed_at,received_at,outcome,reason,payload_sha256)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)
             ON CONFLICT(command_id,inspector_id,sequence,payload_sha256,outcome) DO NOTHING",
            params![command_id,attempt,identity.inspector_id,identity.attempt_id,identity.fence.generation,
                identity.sequence,(identity.observed_at>0).then_some(identity.observed_at),now,outcome,reason,
                crate::evidence::digest(payload.as_bytes())],
        )?;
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

fn app_server_binding(
    tx: &Transaction<'_>,
    identity: &InspectorReportIdentity,
) -> Result<Option<i64>, Error> {
    let binding = tx.query_row(
        "SELECT inspector_id, workspace_id, bound_at FROM inspector_app_server_bindings WHERE attempt_id=?1",
        [identity.attempt_id],
        |row| Ok((row.get::<_, String>(0)?,row.get::<_, String>(1)?,row.get::<_,i64>(2)?)),
    ).optional()?;
    if let Some((inspector, workspace, bound_at)) = binding {
        if inspector != identity.inspector_id
            || identity.workspace_id.as_deref() != Some(workspace.as_str())
            || identity.fence.role_id.is_none()
            || identity.observed_at < bound_at
        {
            return Err(Error::Conflict(
                "report does not match the managed app server binding",
            ));
        }
        return Ok(Some(bound_at));
    }
    Ok(None)
}

fn last_app_server_observation(
    tx: &Transaction<'_>,
    attempt: i64,
    kind: &str,
) -> Result<Option<(AppServerProgress, i64, i64)>, Error> {
    let prior: Option<(String, i64)> = tx
        .query_row(
            "SELECT payload, received_at FROM inspector_reports WHERE attempt_id=?1 AND kind=?2
         AND json_type(payload,'$.app_server')='object' ORDER BY sequence DESC LIMIT 1",
            params![attempt, kind],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    prior
        .map(|(json, received)| {
            let observation: Observation = serde_json::from_str(&json)?;
            let evidence = observation
                .app_server
                .ok_or_else(|| Error::Internal("missing app server evidence".into()))?;
            Ok((evidence, observation.identity.observed_at, received))
        })
        .transpose()
}

fn app_server_alert(
    tx: &Transaction<'_>,
    identity: &InspectorReportIdentity,
    evidence: &AppServerProgress,
    kind: &str,
    bound_at: i64,
    now: i64,
) -> Result<bool, Error> {
    if evidence.policy_version != APP_SERVER_POLICY
        || evidence.phase != "turn"
        || !matches!(
            evidence.step.as_str(),
            "turn_started" | "item_completed" | "turn_completed"
        )
        || !crate::evidence::valid_digest(&evidence.marker)
        || evidence.last_progress_at < bound_at
        || evidence.last_progress_at > identity.observed_at
    {
        return Err(Error::BadRequest("invalid app server progress evidence"));
    }
    let attempt = identity.attempt_id;
    let latest = last_app_server_observation(tx, attempt, "progress")?;
    if kind == "progress" {
        let valid_step = match latest {
            None => evidence.step == "turn_started",
            Some((last, ..)) => {
                last.step != "turn_completed"
                    && evidence.step != "turn_started"
                    && evidence.last_progress_at >= last.last_progress_at
            }
        };
        let duplicate: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM inspector_reports WHERE attempt_id=?1 AND kind='progress'
               AND json_extract(payload,'$.app_server.marker')=?2)",
            params![attempt, evidence.marker],
            |row| row.get(0),
        )?;
        if !valid_step
            || duplicate
            || evidence.wait_until.is_some()
            || evidence.last_progress_at != identity.observed_at
        {
            return Err(Error::Conflict(
                "app server progress is repeated or out of order",
            ));
        }
        return Ok(false);
    }
    let Some((last, ..)) = latest else {
        return Err(Error::Conflict("no verified app server turn start"));
    };
    if last.step == "turn_completed"
        || evidence.marker != last.marker
        || evidence.step != last.step
        || evidence.last_progress_at != last.last_progress_at
    {
        return Err(Error::Conflict(
            "observation does not reference latest app server progress",
        ));
    }
    let wait = last_app_server_observation(tx, attempt, "business_wait")?;
    if kind == "business_wait" {
        if evidence.step != "turn_started"
            || wait.is_some()
            || identity.observed_at != evidence.last_progress_at
            || evidence.wait_until != Some(evidence.last_progress_at + MODEL_WAIT_SECONDS)
        {
            return Err(Error::Conflict(
                "app server waiting window is invalid or repeated",
            ));
        }
        return Ok(false);
    }
    if kind != "no_progress"
        || evidence.wait_until.is_some()
        || identity
            .observed_at
            .saturating_sub(evidence.last_progress_at)
            < NO_PROGRESS_SECONDS
        || now.saturating_sub(identity.observed_at) > SAMPLE_FRESHNESS_SECONDS
        || wait.is_some_and(|(window, ..)| {
            window
                .wait_until
                .is_some_and(|until| until > identity.observed_at)
        })
    {
        return Err(Error::Conflict(
            "app server no-progress condition is not established",
        ));
    }
    let prior = last_app_server_observation(tx, attempt, "no_progress")?;
    Ok(prior.is_some_and(|(previous, observed, received)| {
        previous == *evidence
            && (MIN_SAMPLE_GAP_SECONDS..=MAX_SAMPLE_GAP_SECONDS)
                .contains(&(identity.observed_at - observed))
            && (0..=MAX_SAMPLE_GAP_SECONDS).contains(&(now - received))
    }))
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
    if super::shared_codex_turn::is_shared(tx, attempt_id)? {
        return Err(Error::Conflict("shared Codex attempt requires shared turn evidence"));
    }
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
