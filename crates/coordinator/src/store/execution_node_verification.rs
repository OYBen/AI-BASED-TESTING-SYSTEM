use std::collections::BTreeMap;

use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{
    Error, Store, digest,
    execution_nodes::{audit, item},
};

#[derive(Clone, Copy, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Component {
    Runner,
    Inspector,
}

impl Component {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Runner => "runner",
            Self::Inspector => "inspector",
        }
    }

    pub(super) fn revocation_action(self) -> &'static str {
        match self {
            Self::Runner => "execution_node.revoke_runner",
            Self::Inspector => "execution_node.revoke_inspector",
        }
    }

    pub(super) fn rotation_action(self) -> &'static str {
        match self {
            Self::Runner => "execution_node.rotate_runner",
            Self::Inspector => "execution_node.rotate_inspector",
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Report {
    node_id: String,
    generation: i64,
    challenge: String,
    event: Event,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Process {
    pid: u32,
    created_filetime: String,
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Event {
    Bind {
        process: Process,
    },
    Attach {
        process: Process,
    },
    RunnerResult {
        process: Process,
        checks: BTreeMap<String, bool>,
    },
    InspectorExit {
        process: Process,
        exit_code: u32,
    },
    Failure {
        reason: FailureReason,
    },
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum FailureReason {
    ProcessUnavailable,
    ProcessMismatch,
    ProbeUnavailable,
    ExitUnconfirmed,
}

fn scoped_node(db: &Connection, component: Component, token: &str) -> Result<String, Error> {
    db.query_row(
        "SELECT n.id FROM execution_node_credentials c JOIN execution_nodes n ON n.id=c.node_id
         JOIN workspaces w ON w.id=n.workspace_id AND w.status='active'
         JOIN workspace_projects p ON p.workspace_id=n.workspace_id AND p.id=n.project_id AND p.status='active'
         JOIN workspace_legacy_projects m ON m.workspace_id=n.workspace_id AND m.delivery_project_id=n.project_id AND m.legacy_project_id=n.legacy_project_id
         JOIN workbench_accounts a ON a.principal_id=n.authorized_by AND a.active=1 AND a.superadministrator=1
         JOIN workspace_principals identity ON identity.id=a.principal_id AND identity.active=1
         WHERE c.token_sha256=?1 AND c.component=?2 AND c.revoked_at IS NULL
           AND n.state IN ('pending_validation','validating','active')",
        params![digest(token.as_bytes()), component.as_str()], |r| r.get(0),
    ).optional()?.ok_or(Error::Unauthorized)
}

struct Round {
    challenge: String,
    expires: i64,
    target: Option<String>,
    attached: Option<i64>,
    runner: Option<String>,
    inspector: Option<String>,
    finished: Option<i64>,
    outcome: Option<String>,
}

impl Round {
    fn load(db: &Connection, id: &str, generation: i64) -> Result<Self, Error> {
        db.query_row(
            "SELECT challenge,expires_at,target_process,inspector_attached_at,runner_evidence,inspector_evidence,finished_at,outcome
             FROM execution_node_validation WHERE node_id=?1 AND generation=?2",params![id,generation],|r|{
                Ok(Self {challenge:r.get(0)?,expires:r.get(1)?,target:r.get(2)?,attached:r.get(3)?,
                    runner:r.get(4)?,inspector:r.get(5)?,finished:r.get(6)?,outcome:r.get(7)?})
            },
        ).optional()?.ok_or(Error::NotFound)
    }

    fn matches(&self, process: &Process) -> Result<bool, Error> {
        let Some(target) = &self.target else {
            return Ok(false);
        };
        Ok(serde_json::from_str::<Process>(target)? == *process)
    }

    fn proof(&self, component: Component) -> Option<&str> {
        match component {
            Component::Runner => self.runner.as_deref(),
            Component::Inspector => self.inspector.as_deref(),
        }
    }
}

pub(super) fn validation_summary(db: &Connection, id: &str) -> Result<Value, Error> {
    let enabled: Option<i64> = db.query_row(
        "SELECT enabled_at FROM execution_nodes WHERE id=?1",
        [id],
        |r| r.get(0),
    )?;
    let mut summary = json!({"enabled_at": enabled,"rounds":[]});
    let mut statement=db.prepare(
        "SELECT generation,started_at,expires_at,finished_at,outcome,inspector_attached_at,runner_evidence,inspector_evidence
         FROM execution_node_validation WHERE node_id=?1 ORDER BY generation DESC LIMIT 10")?;
    let mut cursor = statement.query([id])?;
    let mut history = Vec::new();
    while let Some(r) = cursor.next()? {
        let runner = r
            .get::<_, Option<String>>(6)?
            .map(|s| serde_json::from_str::<Value>(&s))
            .transpose()?;
        let inspector = r
            .get::<_, Option<String>>(7)?
            .map(|s| serde_json::from_str::<Value>(&s))
            .transpose()?;
        history.push(json!({"generation":r.get::<_,i64>(0)?,"started_at":r.get::<_,i64>(1)?,
            "expires_at":r.get::<_,i64>(2)?,"finished_at":r.get::<_,Option<i64>>(3)?,
            "outcome":r.get::<_,Option<String>>(4)?,"inspector_attached_at":r.get::<_,Option<i64>>(5)?,
            "runner":runner,"inspector":inspector}));
    }
    summary["rounds"] = json!(history);
    Ok(summary)
}

impl Store {
    pub(crate) fn execution_node_validation_assignment(
        &self,
        component: Component,
        token: &str,
        now: i64,
    ) -> Result<Option<Value>, Error> {
        let id = scoped_node(&self.db, component, token)?;
        let generation=self.db.query_row(
            "SELECT generation FROM execution_node_validation WHERE node_id=?1 AND finished_at IS NULL AND expires_at>?2
             ORDER BY generation DESC LIMIT 1",params![id,now],|r|r.get::<_,i64>(0),
        ).optional()?;
        let Some(generation) = generation else {
            return Ok(None);
        };
        let round = Round::load(&self.db, &id, generation)?;
        let node = item(&self.db, &id)?;
        let process = round
            .target
            .as_deref()
            .map(serde_json::from_str::<Process>)
            .transpose()?;
        Ok(Some(
            json!({"node_id":id,"component":component.as_str(),"generation":generation,
            "challenge":round.challenge,"expires_at":round.expires,"capabilities":node["capabilities"],
            "process":process,"inspector_attached":round.attached.is_some()}),
        ))
    }

    pub(crate) fn record_execution_node_validation(
        &mut self,
        component: Component,
        token: &str,
        report: Report,
        now: i64,
    ) -> Result<Value, Error> {
        let Report {
            node_id,
            generation,
            challenge,
            event,
        } = report;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let actual = scoped_node(&tx, component, token)?;
        if actual != node_id {
            return Err(Error::NotFound);
        }
        let round = Round::load(&tx, &node_id, generation)?;
        if round.challenge != challenge {
            return Err(Error::Conflict("validation round changed"));
        }
        let proof = serde_json::to_string(&event)?;
        let already_accepted = match &event {
            Event::Bind { process } => component == Component::Runner && round.matches(process)?,
            Event::Attach { process } => {
                component == Component::Inspector
                    && round.attached.is_some()
                    && round.matches(process)?
            }
            _ => round.proof(component) == Some(&proof),
        };
        if already_accepted {
            return Ok(report_receipt(
                &node_id,
                generation,
                round.outcome.as_deref(),
                &tx,
            )?);
        }
        if round.expires <= now || round.finished.is_some() {
            return Err(Error::Conflict("validation round expired or finished"));
        }

        match event {
            Event::Bind { process } if component == Component::Runner => {
                if round.target.is_some() {
                    return Err(Error::Conflict("validation process already bound"));
                }
                if process.pid == 0
                    || process
                        .created_filetime
                        .parse::<u64>()
                        .ok()
                        .filter(|value| *value > 0)
                        .is_none()
                {
                    return Err(Error::BadRequest("invalid validation process identity"));
                }
                tx.execute("UPDATE execution_node_validation SET target_process=?3 WHERE node_id=?1 AND generation=?2",
                    params![node_id,generation,serde_json::to_string(&process)?])?;
            }
            Event::Attach { process } if component == Component::Inspector => {
                if !round.matches(&process)? {
                    return Err(Error::Conflict("validation process does not match"));
                }
                tx.execute("UPDATE execution_node_validation SET inspector_attached_at=?3 WHERE node_id=?1 AND generation=?2",
                    params![node_id,generation,now])?;
            }
            Event::RunnerResult { process, checks } if component == Component::Runner => {
                require_attached(&round, &process)?;
                let node = item(&tx, &node_id)?;
                let requested =
                    serde_json::from_value::<Vec<String>>(node["capabilities"].clone())?;
                if checks.len() != requested.len()
                    || !requested
                        .iter()
                        .all(|capability| checks.contains_key(capability))
                {
                    return Err(Error::BadRequest(
                        "validation result does not cover requested capabilities",
                    ));
                }
                put_proof(&tx, &node_id, generation, component, &proof)?;
            }
            Event::InspectorExit { process, .. } if component == Component::Inspector => {
                require_attached(&round, &process)?;
                put_proof(&tx, &node_id, generation, component, &proof)?;
            }
            Event::Failure { .. } => {
                put_proof(&tx, &node_id, generation, component, &proof)?;
            }
            _ => {
                return Err(Error::Forbidden(
                    "validation event not allowed for this component",
                ));
            }
        }
        let round = Round::load(&tx, &node_id, generation)?;
        let outcome = compute_outcome(&round)?;
        if let Some(outcome) = outcome {
            tx.execute("UPDATE execution_node_validation SET outcome=?3,finished_at=?4 WHERE node_id=?1 AND generation=?2",
                params![node_id,generation,outcome,now])?;
            let version=tx.query_row(
                "UPDATE execution_nodes SET state=?2,version=version+1,enabled_at=?3 WHERE id=?1 RETURNING version",
                params![node_id,if outcome=="passed"{"active"}else{"pending_validation"},(outcome=="passed").then_some(now)],
                |r|r.get::<_,i64>(0),
            )?;
            if outcome == "passed" {
                let actor: String = tx.query_row(
                    "SELECT authorized_by FROM execution_nodes WHERE id=?1",
                    [&node_id],
                    |r| r.get(0),
                )?;
                audit(
                    &tx,
                    &actor,
                    &node_id,
                    version,
                    "execution_node.auto_enable",
                    now,
                )?;
            }
        }
        let receipt = report_receipt(&node_id, generation, outcome, &tx)?;
        tx.commit()?;
        Ok(receipt)
    }
}

fn require_attached(round: &Round, process: &Process) -> Result<(), Error> {
    if round.attached.is_none() || !round.matches(process)? {
        return Err(Error::Conflict(
            "matching independent inspector attachment required",
        ));
    }
    Ok(())
}

fn put_proof(
    db: &Connection,
    id: &str,
    generation: i64,
    component: Component,
    proof: &str,
) -> Result<(), Error> {
    let sql = match component {
        Component::Runner => {
            "UPDATE execution_node_validation SET runner_evidence=?3 WHERE node_id=?1 AND generation=?2 AND runner_evidence IS NULL"
        }
        Component::Inspector => {
            "UPDATE execution_node_validation SET inspector_evidence=?3 WHERE node_id=?1 AND generation=?2 AND inspector_evidence IS NULL"
        }
    };
    if db.execute(sql, params![id, generation, proof])? != 1 {
        return Err(Error::Conflict("validation component already reported"));
    }
    Ok(())
}

fn compute_outcome(round: &Round) -> Result<Option<&'static str>, Error> {
    let runner = round
        .runner
        .as_deref()
        .map(serde_json::from_str::<Event>)
        .transpose()?;
    let inspector = round
        .inspector
        .as_deref()
        .map(serde_json::from_str::<Event>)
        .transpose()?;
    if matches!(runner, Some(Event::Failure { .. }))
        || matches!(
            inspector,
            Some(Event::Failure { .. } | Event::InspectorExit { exit_code: 1.., .. })
        )
    {
        return Ok(Some("failed"));
    }
    match (runner, inspector) {
        (
            Some(Event::RunnerResult { checks, .. }),
            Some(Event::InspectorExit { exit_code: 0, .. }),
        ) => Ok(Some(if checks.values().all(|value| *value) {
            "passed"
        } else {
            "failed"
        })),
        _ => Ok(None),
    }
}

fn report_receipt(
    id: &str,
    generation: i64,
    outcome: Option<&str>,
    db: &Connection,
) -> Result<Value, Error> {
    let state: String =
        db.query_row("SELECT state FROM execution_nodes WHERE id=?1", [id], |r| {
            r.get(0)
        })?;
    Ok(json!({"node_id":id,"generation":generation,"outcome":outcome,"state":state}))
}

#[cfg(test)]
#[path = "execution_node_verification_tests.rs"]
mod tests;
