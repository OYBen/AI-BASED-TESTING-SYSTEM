use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use crate::{
    evidence::digest,
    human_api::HumanActor,
    model::Error,
    work_control_api::{Action, AttemptSnapshot, Current, Decision, Recovery},
};

use super::{
    Store, block_withdrawn_ready_tasks, event, get_task, inspector, set_task_status, transition,
    valid_text, valid_workspace_id,
};

impl Store {
    pub(crate) fn execution_control(&self, task: i64) -> Result<Current, Error> {
        snapshot(&self.db, task)
    }

    pub(crate) fn decide_execution_control(
        &mut self,
        task: i64,
        decision: &Decision,
        now: i64,
        actor: &HumanActor,
    ) -> Result<Current, Error> {
        if !valid_workspace_id(&decision.request_key)
            || decision.expected_version < 0
            || decision.attempt_id < 1
            || decision.generation < 1
        {
            return Err(Error::BadRequest(
                "invalid execution control decision identity",
            ));
        }
        let request = serde_json::to_string(decision)?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let current = snapshot(&tx, task)?;
        let previous: Option<(String, String)> = tx.query_row(
            "SELECT actor_id, request FROM task_control_decisions WHERE task_id = ?1 AND request_key = ?2",
            params![task, decision.request_key], |r| Ok((r.get(0)?, r.get(1)?)),
        ).optional()?;
        if let Some((prior_actor, prior_request)) = previous {
            if prior_actor == actor.actor_id() && prior_request == request {
                return Ok(current);
            }
            return Err(Error::Conflict(
                "execution control decision key has already been used",
            ));
        }
        if current.version != decision.expected_version {
            return Err(Error::Conflict("execution control version has changed"));
        }
        let attempt = current
            .attempt
            .ok_or(Error::Conflict("task has no execution attempt to control"))?;
        if (attempt.attempt_id, attempt.generation) != (decision.attempt_id, decision.generation) {
            return Err(Error::Conflict(
                "execution attempt or generation has changed",
            ));
        }
        let (desired, kind) = match &decision.action {
            Action::Pause { reason } | Action::TakeOver { reason } => {
                if !valid_text(reason, 2_048) {
                    return Err(Error::BadRequest("an execution control reason is required"));
                }
                let desired = if matches!(decision.action, Action::Pause { .. }) {
                    "paused"
                } else {
                    "manual"
                };
                if desired_mode(&tx, task)?.as_deref() == Some(desired) {
                    return Err(Error::Conflict(
                        "the requested control mode is already active",
                    ));
                }
                if !matches!(
                    current.task_status.as_str(),
                    "claimed" | "loaded" | "running" | "stop_pending" | "stopped"
                ) {
                    return Err(Error::Conflict(
                        "task has no active or stopped execution to control",
                    ));
                }
                if matches!(attempt.status.as_str(), "claimed" | "loaded" | "running") {
                    transition(&tx, attempt.attempt_id, task, "stop_pending", now)?;
                    inspector::enqueue_stop(&tx, attempt.attempt_id, now)?;
                } else if !matches!(attempt.status.as_str(), "stop_pending" | "stopped") {
                    return Err(Error::Conflict(
                        "execution authority is no longer available",
                    ));
                }
                (
                    desired,
                    if desired == "paused" {
                        "execution_pause_requested"
                    } else {
                        "execution_takeover_requested"
                    },
                )
            }
            Action::HandBack {
                reconciliation_reference,
                recovery: Recovery::RestartFromFrozenManifest { checkpoint_digest },
            } => {
                if !valid_text(reconciliation_reference, 2_048) {
                    return Err(Error::BadRequest(
                        "a reconciliation reference is required before handback",
                    ));
                }
                if current.task_status != "stopped" || attempt.status != "stopped" {
                    return Err(Error::Conflict(
                        "handback requires a confirmed physical stop",
                    ));
                }
                if !is_controlled(&tx, task)? {
                    return Err(Error::Conflict("no manual execution or pause is active"));
                }
                if checkpoint_digest != &attempt.checkpoint_digest {
                    return Err(Error::Conflict(
                        "handback checkpoint differs from the current stopped attempt",
                    ));
                }
                ensure_reconciled(&tx, task)?;
                tx.execute(
                    "UPDATE attempts SET reconciliation_reference = ?1 WHERE id = ?2",
                    params![reconciliation_reference, attempt.attempt_id],
                )?;
                set_task_status(&tx, task, "ready")?;
                block_withdrawn_ready_tasks(&tx, now)?;
                ("automation", "execution_handback_requeued")
            }
        };
        tx.execute(
            "INSERT INTO task_control_decisions (task_id, version, request_key, attempt_id, generation, desired, actor_id, request, at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![task, current.version + 1, decision.request_key, attempt.attempt_id,
                attempt.generation, desired, actor.actor_id(), request, now],
        )?;
        event(&tx, task, Some(attempt.attempt_id), kind, now)?;
        actor.record(&tx, task, kind, now)?;
        let result = snapshot(&tx, task)?;
        tx.commit()?;
        Ok(result)
    }
}

pub(super) fn is_controlled(db: &Connection, task: i64) -> Result<bool, Error> {
    Ok(matches!(
        desired_mode(db, task)?.as_deref(),
        Some("paused" | "manual")
    ))
}

pub(super) fn ensure_reconciled(db: &Connection, task: i64) -> Result<(), Error> {
    if unresolved_effects(db, task)? {
        return Err(Error::Conflict(
            "task has an external effect awaiting reconciliation",
        ));
    }
    Ok(())
}

fn unresolved_effects(db: &Connection, task: i64) -> Result<bool, Error> {
    Ok(db.query_row(
        "SELECT EXISTS (SELECT 1 FROM outbox_deliveries d JOIN events e ON e.id = d.event_id
         WHERE e.task_id = ?1 AND d.state IN ('unknown', 'dispatching'))
         OR EXISTS (SELECT 1 FROM tool_operations WHERE task_id = ?1 AND state IN ('unknown', 'dispatching'))",
        [task], |row| row.get(0),
    )?)
}

fn desired_mode(db: &Connection, task: i64) -> Result<Option<String>, Error> {
    Ok(db.query_row(
        "SELECT desired FROM task_control_decisions WHERE task_id = ?1 ORDER BY version DESC LIMIT 1",
        [task], |row| row.get(0),
    ).optional()?)
}

fn snapshot(db: &Connection, task_id: i64) -> Result<Current, Error> {
    let task = get_task(db, task_id)?;
    let decision: Option<(i64, String, String)> = db.query_row(
        "SELECT version, desired, actor_id FROM task_control_decisions WHERE task_id = ?1 ORDER BY version DESC LIMIT 1",
        [task_id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    ).optional()?;
    let attempt = db
        .query_row(
            "SELECT id, generation, runner_id, status, lease_expires_at, checkpoint FROM attempts
         WHERE task_id = ?1 ORDER BY generation DESC LIMIT 1",
            [task_id],
            |r| {
                Ok(AttemptSnapshot {
                    attempt_id: r.get(0)?,
                    generation: r.get(1)?,
                    runner_id: r.get(2)?,
                    status: r.get(3)?,
                    lease_expires_at: r.get(4)?,
                    checkpoint_digest: r
                        .get::<_, Option<String>>(5)?
                        .map(|value| digest(value.as_bytes())),
                })
            },
        )
        .optional()?;
    let state = match (
        task.status.as_str(),
        decision.as_ref().map(|entry| entry.1.as_str()),
    ) {
        ("stop_pending", _) => "stop_pending",
        ("stopped", Some("manual")) => "manual",
        ("stopped", _) => "stopped",
        ("running" | "claimed" | "loaded", _) => "running",
        (_, _) => "automation",
    };
    let mut recovery_blockers = Vec::new();
    if matches!(state, "stop_pending" | "manual" | "stopped") {
        if state == "stop_pending" {
            recovery_blockers.push("physical_stop_unconfirmed");
        }
        if unresolved_effects(db, task_id)? {
            recovery_blockers.push("external_effect_unknown");
        }
    }
    Ok(Current {
        task_id,
        project_id: task.project_id,
        task_status: task.status,
        version: decision.as_ref().map_or(0, |entry| entry.0),
        state: state.into(),
        attempt,
        decided_by: decision.map(|entry| entry.2),
        recovery_blockers,
        recovery_mode: "restart_from_frozen_manifest",
    })
}
