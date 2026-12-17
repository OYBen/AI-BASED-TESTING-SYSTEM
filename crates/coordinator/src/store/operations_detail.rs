use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

use super::super::{workspace_auth::require_workspace_permission, workspace_scope::task_scope};
use crate::model::{Error, StopReceipt};

#[derive(Default)]
struct Command {
    id: Option<i64>,
    requested_at: Option<i64>,
    received_at: Option<i64>,
    confirmed_at: Option<i64>,
    exit_observed_at: Option<i64>,
    exit_event: Option<i64>,
}

fn command_for_attempt(db: &Connection, attempt: i64) -> Result<Command, Error> {
    let row = db
        .query_row(
            "SELECT c.id,c.issued_at,c.confirmed_at,a.runner_id,a.generation,a.stop_receipt,
            (SELECT min(r.received_at) FROM inspector_reports r
             WHERE r.command_id=c.id AND r.attempt_id=a.id AND r.kind='receipt'),
            (SELECT max(e.id) FROM events e WHERE e.attempt_id=a.id AND e.kind='stopped')
         FROM inspector_commands c JOIN attempts a ON a.id=c.attempt_id WHERE a.id=?1",
            [attempt],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, Option<i64>>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, i64>(4)?,
                    r.get::<_, Option<String>>(5)?,
                    r.get::<_, Option<i64>>(6)?,
                    r.get::<_, Option<i64>>(7)?,
                ))
            },
        )
        .optional()?;
    let Some((id, issued, confirmed, runner, generation, receipt, received, exit_event)) = row
    else {
        return Ok(Command::default());
    };
    let valid_exit = receipt
        .and_then(|raw| serde_json::from_str::<StopReceipt>(&raw).ok())
        .filter(|proof| {
            confirmed.is_some()
                && proof.fence.runner_id == runner
                && proof.fence.generation == generation
                && proof.observed_at > 0
        });
    Ok(Command {
        id: Some(id),
        requested_at: Some(issued),
        received_at: received,
        confirmed_at: confirmed.filter(|_| valid_exit.is_some()),
        exit_observed_at: valid_exit.as_ref().map(|proof| proof.observed_at),
        exit_event: exit_event.filter(|_| valid_exit.is_some()),
    })
}

impl Command {
    fn response(&self, phase: &str, outcome: &str, applied: bool, reason: Option<&str>) -> Value {
        json!({"command_id":self.id,"phase":phase,"outcome":outcome,"applied":applied,"reason":reason,
            "requested_at":self.requested_at,"node_received_at":self.received_at,"exit_confirmed_at":self.confirmed_at,
            "control_version":null,"desired":null})
    }
    fn pending_phase(&self) -> &'static str {
        if self.received_at.is_some() {
            "node_received"
        } else {
            "requested"
        }
    }
}

fn number_after(key: &str, prefix: &str) -> Result<i64, Error> {
    key.strip_prefix(prefix)
        .and_then(|suffix| suffix.parse().ok())
        .ok_or_else(|| Error::Internal("invalid operations record identity".into()))
}

fn control_event(db: &Connection, task: i64, version: i64) -> Result<Option<i64>, Error> {
    Ok(db
        .query_row(
            "SELECT id FROM events WHERE task_id=?1 AND kind IN
          ('execution_pause_requested','execution_takeover_requested','execution_handback_requeued')
         ORDER BY id LIMIT 1 OFFSET ?2",
            params![task, version - 1],
            |r| r.get(0),
        )
        .optional()?)
}

fn task_readable(
    db: &Connection,
    row: &Value,
    actor: &str,
    platform_task_reader: bool,
) -> Result<bool, Error> {
    let task = row["task_id"]
        .as_i64()
        .ok_or_else(|| Error::Internal("operation task identity missing".into()))?;
    let Some(scope) = task_scope(db, task)? else {
        return Ok(false);
    };
    if row["workspace_id"].as_str() != Some(scope.workspace_id.as_str())
        || row["project_id"].as_str() != scope.delivery_project_id.as_deref()
    {
        return Ok(false);
    }
    if platform_task_reader {
        return Ok(true);
    }
    match require_workspace_permission(
        db,
        actor,
        "task.read",
        &scope.workspace_id,
        scope.delivery_project_id.as_deref(),
        "task",
        &task.to_string(),
    ) {
        Ok(()) => Ok(true),
        Err(Error::Forbidden(_) | Error::NotFound) => Ok(false),
        Err(error) => Err(error),
    }
}

pub(super) fn attach(
    db: &Connection,
    row: &mut Value,
    actor: &str,
    platform_task_reader: bool,
) -> Result<(), Error> {
    row["task_readable"] = json!(task_readable(db, row, actor, platform_task_reader)?);
    let kind = row["kind"].as_str().unwrap_or_default().to_owned();
    let key = row["key"].as_str().unwrap_or_default().to_owned();
    row["recorded_at"] = row["at"].clone();
    row["observed_at"] = Value::Null;
    row["last_valid_observed_at"] = Value::Null;
    row["node_id"] = Value::Null;
    row["control"] = Value::Null;
    let Some(attempt) = row["attempt_id"].as_i64() else {
        return Ok(());
    };
    row["node_id"] = json!(db.query_row(
        "SELECT runner_id FROM attempts WHERE id=?1",
        [attempt],
        |r| r.get::<_, String>(0),
    )?);
    let command = command_for_attempt(db, attempt)?;
    let other_observation: Option<i64> = db.query_row(
        "SELECT max(json_extract(payload,'$.observed_at')) FROM inspector_reports
         WHERE attempt_id=?1 AND kind IN ('progress','business_wait','no_progress','failure')",
        [attempt],
        |r| r.get(0),
    )?;
    row["last_valid_observed_at"] = json!(other_observation.max(command.exit_observed_at));

    match kind.as_str() {
        "observation_gap" => {
            let (observed,recorded):(i64,i64)=db.query_row(
                "SELECT observed_at,received_at FROM inspector_observation_gaps WHERE attempt_id=?1",
                [attempt],|r|Ok((r.get(0)?,r.get(1)?)),
            )?;
            row["recorded_at"] = json!(recorded);
            row["observed_at"] = json!(observed);
        }
        "alert" => {
            let id = number_after(&key, "alert:")?;
            row["observed_at"]=json!(db.query_row(
                "SELECT json_extract(r.payload,'$.observed_at') FROM inspector_alerts a JOIN inspector_reports r
                 ON a.inspector_id=r.inspector_id AND a.sequence=r.sequence WHERE a.id=?1",
                [id],|r|r.get::<_,Option<i64>>(0),
            )?);
        }
        "inspector" => {
            let sequence = key
                .rsplit_once(':')
                .and_then(|(_, tail)| tail.parse::<i64>().ok())
                .ok_or_else(|| Error::Internal("invalid inspector record sequence".into()))?;
            let (kind,command_id,payload):(String,Option<i64>,String)=db.query_row(
                "SELECT kind,command_id,payload FROM inspector_reports WHERE inspector_id=?1 AND sequence=?2",
                params![row["source"].as_str().unwrap_or_default(),sequence],
                |r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)),
            )?;
            let payload: Value = serde_json::from_str(&payload)?;
            row["observed_at"] = payload["observed_at"].clone();
            row["detail"] = payload["observation"]
                .as_str()
                .or(payload["detail"].as_str())
                .map_or(Value::Null, |v| json!(v));
            if kind == "receipt" {
                let applied = command_id == command.id
                    && command.confirmed_at.is_some()
                    && payload["exit_observed"] == true
                    && payload["observed_at"].as_i64() == command.exit_observed_at;
                let (phase, outcome, reason) = match (applied, payload["receipt_state"].as_str()) {
                    (true, _) => ("exit_confirmed", "confirmed", None),
                    (_, Some("exit_timeout")) => (
                        "node_received",
                        "timeout",
                        Some("node_observed_exit_timeout"),
                    ),
                    (_, Some("node_rejected")) => {
                        ("node_received", "rejected", Some("node_rejected_command"))
                    }
                    _ => ("node_received", "pending", Some("exit_not_observed")),
                };
                row["control"] = command.response(phase, outcome, applied, reason);
            }
        }
        "receipt_exception" => {
            let id = number_after(&key, "receipt-exception:")?;
            let (reported_command,reported_attempt,reported_generation,observed,outcome,reason) = db.query_row(
                "SELECT command_id,reported_attempt_id,reported_generation,observed_at,outcome,reason
                 FROM inspector_receipt_exceptions WHERE id=?1",
                [id],|r|Ok((
                    r.get::<_,i64>(0)?,r.get::<_,i64>(1)?,r.get::<_,i64>(2)?,r.get::<_,Option<i64>>(3)?,
                    r.get::<_,String>(4)?,r.get::<_,String>(5)?,
                )),
            )?;
            row["observed_at"] = json!(observed);
            let matching_command = command.id == Some(reported_command);
            let mut control = if matching_command {
                command.response("receipt_unaccepted", &outcome, false, Some(&reason))
            } else {
                Command::default().response("receipt_unaccepted", &outcome, false, Some(&reason))
            };
            control["command_id"] = json!(reported_command);
            control["reported_attempt_id"] = json!(reported_attempt);
            control["reported_generation"] = json!(reported_generation);
            row["control"] = control;
        }
        "stop_command" => {
            let confirmed = command.confirmed_at.is_some();
            if !confirmed {
                row["status"] = json!("stop_pending");
            }
            row["control"] = command.response(
                if confirmed {
                    "exit_confirmed"
                } else {
                    command.pending_phase()
                },
                if confirmed { "confirmed" } else { "pending" },
                confirmed,
                (!confirmed).then_some("exit_not_observed"),
            );
            row["observed_at"] = json!(command.exit_observed_at);
        }
        "control_decision" => {
            let task = row["task_id"]
                .as_i64()
                .ok_or_else(|| Error::Internal("operation task identity missing".into()))?;
            let version = number_after(&key, &format!("control:{task}:"))?;
            let (desired, requested_at): (String, i64) = db.query_row(
                "SELECT desired,at FROM task_control_decisions WHERE task_id=?1 AND version=?2",
                params![task, version],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            let handback = desired == "automation";
            let within_decision = if command.confirmed_at.is_some() {
                let next = control_event(db, task, version + 1)?;
                let decided = control_event(db, task, version)?;
                // An exit before the next control decision (or already recorded when
                // this decision was made) is proof for this decision. Equal wall
                // timestamps cannot order transitions; persistent event IDs can.
                match (command.exit_event, decided, next) {
                    (Some(exit), Some(_), Some(next)) => exit < next,
                    (Some(_), Some(_), None) => true,
                    _ => false,
                }
            } else {
                false
            };
            let (phase, outcome, applied, reason) = if handback {
                ("handback_committed", "confirmed", true, None)
            } else if within_decision && desired == "manual" {
                ("takeover_committed", "confirmed", true, None)
            } else if within_decision {
                ("exit_confirmed", "confirmed", true, None)
            } else if command.confirmed_at.is_some() {
                (
                    "requested",
                    "superseded",
                    false,
                    Some("no_exit_confirmation_during_decision"),
                )
            } else {
                (
                    command.pending_phase(),
                    "pending",
                    false,
                    Some("exit_not_observed"),
                )
            };
            let mut control = command.response(phase, outcome, applied, reason);
            control["requested_at"] = json!(requested_at);
            control["control_version"] = json!(version);
            control["desired"] = json!(desired);
            control["effective_at"] = json!(if handback {
                Some(requested_at)
            } else if applied {
                command.confirmed_at.map(|at| requested_at.max(at))
            } else {
                None
            });
            row["control"] = control;
        }
        _ => {}
    }
    Ok(())
}
