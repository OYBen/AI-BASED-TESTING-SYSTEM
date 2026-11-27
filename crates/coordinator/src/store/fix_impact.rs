use std::path::Path;

use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde::Serialize;
use serde_json::Value;

use crate::{
    fix_impact_api::{AssessmentInput, ImpactContext},
    human_api::HumanActor,
    model::{Error, Evidence},
};

use super::{Store, defects, event, valid_text};

pub(crate) const INTERNAL_SOURCE: &str = "internal-fix-impact";

#[derive(Serialize)]
pub(crate) struct Assessment {
    build_id: i64,
    defect_id: i64,
    project_id: String,
    target_build_id: String,
    deployment_attempt_id: i64,
    deployment_evidence_digest: String,
    scope: String,
    rationale: String,
    residual_risk: String,
    decision: String,
    recorded_by: String,
    recorded_at: i64,
    cases: Vec<ImpactCase>,
}

#[derive(Serialize)]
struct ImpactCase {
    scenario: String,
    task_id: i64,
    expectation: Value,
    task_status: String,
    result: Option<String>,
    attempt_id: Option<i64>,
    evidence_digest: Option<String>,
    recorded_at: Option<i64>,
}

impl Store {
    pub(crate) fn fix_impact(&self, defect: i64, build: i64) -> Result<Assessment, Error> {
        assessment(&self.db, defect, build)?.ok_or(Error::NotFound)
    }

    pub(crate) fn record_fix_impact(
        &mut self,
        defect_id: i64,
        build: i64,
        input: AssessmentInput,
        now: i64,
        actor: &HumanActor,
    ) -> Result<(Assessment, bool), Error> {
        if !valid_text(&input.scope, 1024)
            || !valid_text(&input.rationale, 2048)
            || !valid_text(&input.residual_risk, 2048)
            || !matches!(input.decision.as_str(), "replay_required" | "no_neighbors")
            || (input.decision == "replay_required") == input.scenarios.is_empty()
            || input.scenarios.len() > 2
        {
            return Err(Error::BadRequest(
                "invalid fix-impact scope or neighboring scenarios",
            ));
        }
        let defect = self.defect(defect_id)?;
        let mut cases = input
            .scenarios
            .iter()
            .map(|scenario| defects::freeze_impact_neighbor(scenario, &defect.expectation))
            .collect::<Result<Vec<_>, _>>()?;
        cases.sort_by(|left, right| left.0.cmp(&right.0));
        if cases.windows(2).any(|pair| pair[0].0 == pair[1].0) {
            return Err(Error::BadRequest("duplicate fix-impact scenario"));
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (target, deployed, proof): (String, i64, String) = tx
            .query_row(
                "SELECT target_build_id, deployment_attempt_id, deployment_evidence_digest
             FROM defect_builds WHERE id = ?1 AND defect_id = ?2",
                params![build, defect_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?
            .ok_or(Error::NotFound)?;
        if let Some(prior) = assessment(&tx, defect_id, build)? {
            let frozen = cases
                .iter()
                .map(|(_, expected)| serde_json::from_str(expected))
                .collect::<Result<Vec<Value>, _>>()?;
            if prior.scope != input.scope
                || prior.rationale != input.rationale
                || prior.residual_risk != input.residual_risk
                || prior.decision != input.decision
                || prior
                    .cases
                    .iter()
                    .map(|case| &case.expectation)
                    .ne(frozen.iter())
            {
                return Err(Error::Conflict("fix-impact assessment is already frozen"));
            }
            return Ok((prior, false));
        }
        defects::verify_sealed_build(
            &tx,
            &self.evidence_dir,
            &defect.project_id,
            &target,
            deployed,
            &proof,
        )?;
        if !cases.is_empty()
            && !defects::replay_manifest_available(&tx, &defect.project_id, &defect.manifest)?
        {
            return Err(Error::Conflict(
                "a frozen fix-impact replay asset is unavailable",
            ));
        }
        tx.execute(
            "INSERT INTO fix_impact_assessments
             (build_id, scope, rationale, residual_risk, decision, recorded_by, recorded_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                build,
                input.scope,
                input.rationale,
                input.residual_risk,
                input.decision,
                actor.actor_id(),
                now
            ],
        )?;
        for (scenario, expected) in cases {
            tx.execute(
                "INSERT INTO tasks (project_id, source, external_id, objective, status, created_at, role_id, expectation, manifest)
                 VALUES (?1, ?2, ?3, ?4, 'ready', ?5, 'test-worker', ?6, ?7)",
                params![defect.project_id, INTERNAL_SOURCE, format!("{build}:{scenario}"),
                    format!("Check neighboring refund scenario {scenario} on the trusted fix build {target}"),
                    now, expected, defect.manifest],
            )?;
            let task = tx.last_insert_rowid();
            tx.execute(
                "INSERT INTO fix_impact_cases (build_id, scenario, task_id, expectation, manifest)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![build, scenario, task, expected, defect.manifest],
            )?;
            event(&tx, task, None, "fix_impact_case_ready", now)?;
        }
        event(&tx, defect.source_task_id, None, "fix_impact_assessed", now)?;
        tx.commit()?;
        Ok((self.fix_impact(defect_id, build)?, true))
    }
}

fn assessment(db: &Connection, defect: i64, build: i64) -> Result<Option<Assessment>, Error> {
    let Some(mut assessment) = db.query_row(
        "SELECT b.target_build_id, a.scope, a.rationale, a.residual_risk, a.decision, a.recorded_by, a.recorded_at,
            d.project_id, b.deployment_attempt_id, b.deployment_evidence_digest
         FROM fix_impact_assessments a JOIN defect_builds b ON b.id = a.build_id
         JOIN product_defects d ON d.id = b.defect_id
         WHERE a.build_id = ?1 AND b.defect_id = ?2",
        params![build, defect],
        |row| Ok(Assessment {
            build_id: build, defect_id: defect, target_build_id: row.get(0)?,
            project_id: row.get(7)?, deployment_attempt_id: row.get(8)?, deployment_evidence_digest: row.get(9)?,
            scope: row.get(1)?, rationale: row.get(2)?, residual_risk: row.get(3)?,
            decision: row.get(4)?, recorded_by: row.get(5)?, recorded_at: row.get(6)?, cases: Vec::new(),
        }),
    ).optional()? else { return Ok(None); };
    let mut query = db.prepare(
        "SELECT c.scenario, c.task_id, c.expectation, t.status, c.result, c.attempt_id, c.evidence_digest, c.recorded_at
         FROM fix_impact_cases c JOIN tasks t ON t.id = c.task_id WHERE c.build_id = ?1 ORDER BY c.scenario",
    )?;
    let mut rows = query.query([build])?;
    while let Some(row) = rows.next()? {
        assessment.cases.push(ImpactCase {
            scenario: row.get(0)?,
            task_id: row.get(1)?,
            expectation: serde_json::from_str(&row.get::<_, String>(2)?)?,
            task_status: row.get(3)?,
            result: row.get(4)?,
            attempt_id: row.get(5)?,
            evidence_digest: row.get(6)?,
            recorded_at: row.get(7)?,
        });
    }
    Ok(Some(assessment))
}

pub(super) fn claim_context(db: &Connection, task: i64) -> Result<Option<ImpactContext>, Error> {
    Ok(db.query_row(
        "SELECT c.build_id, b.defect_id, d.source_task_id, d.source_attempt_id, b.target_build_id, c.scenario
         FROM fix_impact_cases c JOIN defect_builds b ON b.id = c.build_id
         JOIN product_defects d ON d.id = b.defect_id WHERE c.task_id = ?1",
        [task], |row| Ok(ImpactContext {
            assessment_build_id: row.get(0)?, defect_id: row.get(1)?, source_task_id: row.get(2)?,
            source_attempt_id: row.get(3)?, target_build_id: row.get(4)?, scenario: row.get(5)?,
        }),
    ).optional()?)
}

pub(super) fn capture_result(
    tx: &Transaction<'_>,
    directory: &Path,
    task: i64,
    attempt: i64,
    _outcome: &str,
    evidence: &[Evidence],
    now: i64,
) -> Result<(), Error> {
    let Some(context) = claim_context(tx, task)? else {
        return Ok(());
    };
    let [item] = evidence else {
        return Err(Error::Conflict(
            "fix-impact replay requires a single evidence record",
        ));
    };
    let result = qualified(tx, directory, task, &context, attempt, &item.digest)?;
    if tx.execute(
        "UPDATE fix_impact_cases SET result = ?2, attempt_id = ?3, evidence_digest = ?4, recorded_at = ?5
         WHERE task_id = ?1 AND result IS NULL",
        params![task, result, attempt, item.digest, now],
    )? != 1 {
        return Err(Error::Conflict("fix-impact result has already been recorded"));
    }
    event(tx, task, Some(attempt), "fix_impact_case_recorded", now)
}

fn qualified(
    db: &Connection,
    directory: &Path,
    task: i64,
    context: &ImpactContext,
    attempt: i64,
    digest: &str,
) -> Result<&'static str, Error> {
    let (project, expectation, manifest, original_workspace): (String, String, String, String) = db
        .query_row(
            "SELECT d.project_id, c.expectation, c.manifest, d.source_workspace_id
         FROM fix_impact_cases c JOIN defect_builds b ON b.id = c.build_id
         JOIN product_defects d ON d.id = b.defect_id WHERE c.task_id = ?1",
            [task],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )?;
    defects::qualify_fix_impact(
        db,
        directory,
        context,
        defects::SealedSource {
            project: &project,
            expectation: &expectation,
            manifest: &manifest,
            original_workspace: &original_workspace,
        },
        attempt,
        digest,
    )
}

pub(super) fn completion(
    db: &Connection,
    directory: &Path,
    defect: i64,
) -> Result<(&'static str, Option<Assessment>), Error> {
    let build = db.query_row(
        "SELECT id FROM defect_builds WHERE defect_id = ?1 AND outcome = 'passed' ORDER BY id DESC LIMIT 1",
        [defect], |row| row.get(0),
    ).optional()?;
    let Some(build) = build else {
        return Ok(("pending_assessment", None));
    };
    let Some(assessment) = assessment(db, defect, build)? else {
        return Ok(("pending_assessment", None));
    };
    match defects::verify_sealed_build(
        db,
        directory,
        &assessment.project_id,
        &assessment.target_build_id,
        assessment.deployment_attempt_id,
        &assessment.deployment_evidence_digest,
    ) {
        Ok(()) => (),
        Err(Error::Conflict(_) | Error::BadRequest(_) | Error::NotFound) => {
            return Ok(("proof_unavailable", Some(assessment)));
        }
        Err(error) => return Err(error),
    }
    let state = if assessment.decision == "no_neighbors" {
        "no_neighbors"
    } else {
        case_completion(db, directory, &assessment.cases)?
    };
    Ok((state, Some(assessment)))
}

fn case_completion(
    db: &Connection,
    directory: &Path,
    cases: &[ImpactCase],
) -> Result<&'static str, Error> {
    for outcome in ["failed", "inconclusive"] {
        if cases
            .iter()
            .any(|case| case.result.as_deref() == Some(outcome))
        {
            return Ok(outcome);
        }
    }
    if cases.is_empty() {
        return Ok("pending_replay");
    }
    for case in cases {
        match (
            case.result.as_deref(),
            case.attempt_id,
            case.evidence_digest.as_deref(),
        ) {
            (Some("passed"), Some(attempt), Some(digest)) => {
                let context = claim_context(db, case.task_id)?
                    .ok_or_else(|| Error::Internal("fix-impact case lost its context".into()))?;
                match qualified(db, directory, case.task_id, &context, attempt, digest) {
                    Ok("passed") => {}
                    Ok(_) | Err(Error::Conflict(_) | Error::BadRequest(_) | Error::NotFound) => {
                        return Ok("proof_unavailable");
                    }
                    Err(error) => return Err(error),
                }
            }
            _ => return Ok("pending_replay"),
        }
    }
    Ok("passed")
}
