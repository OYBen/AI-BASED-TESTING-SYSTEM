use std::path::Path;

use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde::{Deserialize, Serialize};

use crate::{
    defect_api::DefectContext,
    evidence,
    human_api::HumanActor,
    model::{Error, Evidence, Manifest},
};

use super::{Store, asset_catalog, event, valid_text};

pub(crate) const INTERNAL_SOURCE: &str = "coordinator-defect-workflow";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct FileDefect {
    external_id: String,
    source_evidence_digest: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TargetBuild {
    event_key: String,
    target_build_id: String,
    deployment_attempt_id: i64,
    deployment_evidence_digest: String,
}

#[derive(Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Handoff {
    release_version: String,
    recipient: String,
    due_at: i64,
    reason: String,
}

#[derive(Serialize)]
pub(crate) struct Defect {
    id: i64,
    pub(super) project_id: String,
    external_id: String,
    source_review_id: i64,
    pub(crate) source_task_id: i64,
    source_attempt_id: i64,
    source_evidence_digest: String,
    source_build_id: String,
    #[serde(skip)]
    source_workspace_id: String,
    #[serde(skip)]
    pub(super) expectation: String,
    #[serde(skip)]
    pub(super) manifest: String,
    status: String,
    created_at: i64,
    updated_at: i64,
    latest_verification: Option<Build>,
    handoff: Option<Handoff>,
}

#[derive(Serialize)]
pub(crate) struct Build {
    id: i64,
    defect_id: i64,
    target_build_id: String,
    deployment_attempt_id: i64,
    deployment_evidence_digest: String,
    verification_task_id: i64,
    registered_at: i64,
    verification_attempt_id: Option<i64>,
    verification_evidence_digest: Option<String>,
    outcome: Option<String>,
}

struct Submitted {
    task_id: i64,
    project_id: String,
    role_id: String,
    outcome: String,
    workspace_id: String,
    expectation: String,
    manifest: String,
    evidence: Vec<Evidence>,
}

#[derive(Deserialize)]
struct Artifact<T> {
    schema_version: i64,
    execution_kind: String,
    task_id: i64,
    project_id: String,
    attempt_id: i64,
    role_id: String,
    workspace_id: String,
    outcome: String,
    business_execution_performed: bool,
    defect_context: Option<DefectContext>,
    seal_context: Option<crate::seal_api::SealContext>,
    impact_context: Option<crate::fix_impact_api::ImpactContext>,
    observations: T,
}

#[derive(Deserialize)]
struct Audit {
    source_task_id: i64,
    source_attempt_id: i64,
    source_evidence_digest: String,
    source_outcome: String,
    verified_outcome: String,
}

#[derive(Deserialize)]
struct Observations {
    expectation: RefundExpectation,
    api: Reading,
    web: Reading,
}

#[derive(Deserialize, serde::Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct RefundExpectation {
    scenario: String,
    refund_id: String,
    order_id: String,
    status: String,
    amount_minor: i64,
    currency: String,
}

#[derive(Deserialize)]
struct Reading {
    state: String,
    record: Option<Observation>,
}

#[derive(Deserialize, PartialEq, Eq)]
struct Observation {
    build_id: String,
    refund_id: String,
    order_id: String,
    receipt: Option<Receipt>,
}

#[derive(Deserialize, PartialEq, Eq)]
struct Receipt {
    status: String,
    amount_minor: i64,
    currency: String,
}

impl Store {
    pub(crate) fn file_defect(
        &mut self,
        review_id: i64,
        request: FileDefect,
        now: i64,
        actor: &HumanActor,
    ) -> Result<(Defect, bool), Error> {
        if !valid_text(&request.external_id, 256)
            || !evidence::valid_digest(&request.source_evidence_digest)
        {
            return Err(Error::BadRequest(
                "defect external id and source evidence digest are required",
            ));
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some(id) = tx
            .query_row(
                "SELECT id FROM product_defects WHERE source_review_id = ?1",
                [review_id],
                |row| row.get(0),
            )
            .optional()?
        {
            let current = defect(&tx, id)?;
            if current.external_id != request.external_id
                || current.source_evidence_digest != request.source_evidence_digest
            {
                return Err(Error::Conflict(
                    "defect is already filed against this reviewed observation",
                ));
            }
            return Ok((current, false));
        }
        let (project, source_task_id, source_attempt_id, auditor_attempt_id, frozen_evidence, review_status): (String, i64, i64, i64, String, String) =
            tx.query_row(
                "SELECT project_id, source_task_id, source_attempt_id, auditor_attempt_id, source_evidence, status
                 FROM reviews WHERE id = ?1 AND status IN ('archived', 'awaiting_acceptance', 'rework_requested') AND decision = 'approve'
                   AND source_outcome = 'failed' AND auditor_attempt_id IS NOT NULL",
                [review_id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?)),
            ).optional()?.ok_or(Error::Conflict("defect filing requires an independently reviewed failure"))?;
        if review_status != "archived"
            && !super::group_delivery::is_grouped_worker(&tx, source_task_id)?
        {
            return Err(Error::Conflict(
                "standalone defect filing requires archived review",
            ));
        }
        let selected: Vec<Evidence> = serde_json::from_str(&frozen_evidence)?;
        if !selected
            .iter()
            .any(|item| item.digest == request.source_evidence_digest)
        {
            return Err(Error::NotFound);
        }
        let worker = submitted(&tx, source_attempt_id)?;
        let body: Artifact<Observations> = read_artifact(
            &tx,
            &self.evidence_dir,
            &worker,
            source_attempt_id,
            &request.source_evidence_digest,
        )?;
        if worker.project_id != project
            || worker.task_id != source_task_id
            || worker.role_id != "test-worker"
            || worker.outcome != "failed"
            || !body.business_execution_performed
            || body.execution_kind != "controlled_refund"
            || body.defect_context.is_some()
            || body.seal_context.is_some()
            || body.impact_context.is_some()
        {
            return Err(Error::Conflict(
                "source attempt is outside the reviewed product failure",
            ));
        }
        let frozen = frozen_expectation(&worker.expectation)?;
        let observed = exact_observation(&body.observations, &frozen, None)
            .filter(|observation| qualification(observation, &frozen) == "failed")
            .ok_or(Error::Conflict(
                "a reproducible difference in a complete observed receipt is required",
            ))?;
        require_audit(
            &tx,
            &self.evidence_dir,
            &worker,
            source_attempt_id,
            auditor_attempt_id,
            &request.source_evidence_digest,
        )?;
        let inserted = tx.execute(
            "INSERT INTO product_defects
             (project_id, external_id, source_review_id, source_task_id, source_attempt_id, source_evidence_digest,
              source_build_id, source_workspace_id, expectation, manifest, status, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, 'waiting_for_target_build', ?11, ?11)
             ON CONFLICT(project_id, external_id) DO NOTHING",
            params![project, request.external_id, review_id, source_task_id, source_attempt_id,
                request.source_evidence_digest, observed.build_id, worker.workspace_id, worker.expectation, worker.manifest, now],
        )?;
        if inserted != 1 {
            return Err(Error::Conflict(
                "external defect id already belongs to another reviewed observation",
            ));
        }
        let id = tx.last_insert_rowid();
        event(
            &tx,
            source_task_id,
            Some(source_attempt_id),
            "product_defect_filed",
            now,
        )?;
        actor.record(&tx, source_task_id, "product_defect_filed", now)?;
        let result = defect(&tx, id)?;
        tx.commit()?;
        Ok((result, true))
    }

    pub(crate) fn defect(&self, id: i64) -> Result<Defect, Error> {
        defect(&self.db, id)
    }

    pub(crate) fn register_defect_build(
        &mut self,
        id: i64,
        request: TargetBuild,
        now: i64,
        actor: &HumanActor,
    ) -> Result<(Build, bool), Error> {
        if !valid_text(&request.event_key, 256)
            || !valid_id(&request.target_build_id)
            || !evidence::valid_digest(&request.deployment_evidence_digest)
            || request.deployment_attempt_id <= 0
        {
            return Err(Error::BadRequest("invalid deployment signal"));
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let current = defect(&tx, id)?;
        if let Some((build_id, attempt_id, digest)) = tx.query_row(
            "SELECT build_id, deployment_attempt_id, deployment_evidence_digest FROM defect_build_signals
             WHERE defect_id = ?1 AND event_key = ?2",
            params![id, request.event_key],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?, row.get::<_, String>(2)?)),
        ).optional()? {
            let known = build(&tx, build_id)?;
            if known.target_build_id != request.target_build_id || attempt_id != request.deployment_attempt_id
                || digest != request.deployment_evidence_digest
            {
                return Err(Error::Conflict("deployment event key is already bound to different proof"));
            }
            return Ok((known, false));
        }
        if request.target_build_id == current.source_build_id {
            return Err(Error::Conflict(
                "target deployment must differ from the original failed build",
            ));
        }
        verify_deployment(&tx, &self.evidence_dir, &current, &request)?;
        let existing = tx
            .query_row(
                "SELECT id FROM defect_builds WHERE defect_id = ?1 AND target_build_id = ?2",
                params![id, request.target_build_id],
                |row| row.get(0),
            )
            .optional()?;
        let (build_id, created) = if let Some(existing) = existing {
            (existing, false)
        } else {
            if !matches!(
                current.status.as_str(),
                "waiting_for_target_build"
                    | "reopened"
                    | "verification_inconclusive"
                    | "legacy_handoff"
            ) {
                return Err(Error::Conflict(
                    "defect is not waiting for another deployed build",
                ));
            }
            verify_manifest_available(&tx, &current)?;
            tx.execute(
                "INSERT INTO tasks (project_id, source, external_id, objective, status, created_at, expectation, manifest, role_id)
                 VALUES (?1, ?2, ?3, 'Verify the original product defect on the observed deployed target build', 'ready', ?4, ?5, ?6, 'test-worker')",
                params![current.project_id, INTERNAL_SOURCE, format!("{id}:{}", request.target_build_id),
                    now, current.expectation, current.manifest],
            )?;
            let task = tx.last_insert_rowid();
            tx.execute(
                "INSERT INTO defect_builds (defect_id, target_build_id, deployment_attempt_id, deployment_evidence_digest, verification_task_id, registered_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![id, request.target_build_id, request.deployment_attempt_id, request.deployment_evidence_digest, task, now],
            )?;
            let build_id = tx.last_insert_rowid();
            tx.execute("UPDATE product_defects SET status = 'verification_pending', updated_at = ?2 WHERE id = ?1", params![id, now])?;
            event(&tx, task, None, "defect_target_verification_ready", now)?;
            (build_id, true)
        };
        tx.execute(
            "INSERT INTO defect_build_signals (defect_id, event_key, build_id, deployment_attempt_id, deployment_evidence_digest)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![id, request.event_key, build_id, request.deployment_attempt_id, request.deployment_evidence_digest],
        )?;
        event(
            &tx,
            current.source_task_id,
            Some(current.source_attempt_id),
            "defect_target_build",
            now,
        )?;
        actor.record(&tx, current.source_task_id, "defect_target_build", now)?;
        let result = build(&tx, build_id)?;
        tx.commit()?;
        Ok((result, created))
    }

    pub(crate) fn handoff_defect(
        &mut self,
        id: i64,
        request: Handoff,
        now: i64,
        actor: &HumanActor,
    ) -> Result<Defect, Error> {
        if !valid_text(&request.release_version, 128)
            || !valid_text(&request.recipient, 256)
            || !valid_text(&request.reason, 4096)
        {
            return Err(Error::BadRequest(
                "legacy handoff requires release, recipient and reason",
            ));
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let current = defect(&tx, id)?;
        if let Some(prior) = &current.handoff {
            return if prior == &request {
                Ok(current)
            } else {
                Err(Error::Conflict(
                    "defect already has a different authorized handoff",
                ))
            };
        }
        super::seal_regression::require_open_release(
            &tx,
            &current.project_id,
            &request.release_version,
        )?;
        if request.due_at <= now {
            return Err(Error::BadRequest(
                "legacy handoff requires a future due time",
            ));
        }
        if !matches!(
            current.status.as_str(),
            "waiting_for_target_build" | "reopened" | "verification_inconclusive"
        ) {
            return Err(Error::Conflict(
                "defect cannot be handed off while verification is active or completed",
            ));
        }
        tx.execute(
            "INSERT INTO defect_handoffs (defect_id, release_version, recipient, due_at, reason, authorized_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![id, request.release_version, request.recipient, request.due_at, request.reason, now],
        )?;
        tx.execute(
            "UPDATE product_defects SET status = 'legacy_handoff', updated_at = ?2 WHERE id = ?1",
            params![id, now],
        )?;
        event(
            &tx,
            current.source_task_id,
            Some(current.source_attempt_id),
            "defect_legacy_handoff",
            now,
        )?;
        actor.record(&tx, current.source_task_id, "defect_legacy_handoff", now)?;
        let result = defect(&tx, id)?;
        tx.commit()?;
        Ok(result)
    }
}

pub(super) fn claim_context(
    tx: &Transaction<'_>,
    task: i64,
) -> Result<Option<DefectContext>, Error> {
    let values = tx.query_row(
        "SELECT d.id, d.source_task_id, d.source_attempt_id, b.target_build_id, d.expectation
         FROM defect_builds b JOIN product_defects d ON d.id = b.defect_id WHERE b.verification_task_id = ?1",
        [task], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get::<_, String>(4)?)),
    ).optional()?;
    values
        .map(
            |(defect_id, source_task_id, source_attempt_id, target_build_id, expectation)| {
                Ok(DefectContext {
                    defect_id,
                    source_task_id,
                    source_attempt_id,
                    target_build_id,
                    scenario: frozen_expectation(&expectation)?.scenario,
                })
            },
        )
        .transpose()
}

pub(super) fn capture_verification(
    tx: &Transaction<'_>,
    evidence_dir: &Path,
    task: i64,
    attempt: i64,
    outcome: &str,
    items: &[Evidence],
    now: i64,
) -> Result<(), Error> {
    let Some(context) = claim_context(tx, task)? else {
        return Ok(());
    };
    let current = defect(tx, context.defect_id)?;
    let [item] = items else {
        return Err(Error::Conflict(
            "defect verification requires one new observed result artifact",
        ));
    };
    let record = submitted(tx, attempt)?;
    let artifact: Artifact<Observations> =
        read_artifact(tx, evidence_dir, &record, attempt, &item.digest)?;
    let frozen = frozen_expectation(&current.expectation)?;
    if current.status != "verification_pending"
        || record.task_id != task
        || record.project_id != current.project_id
        || record.role_id != "test-worker"
        || record.workspace_id == current.source_workspace_id
        || artifact.execution_kind != "controlled_refund_defect_verification"
        || artifact.defect_context.as_ref() != Some(&context)
        || artifact.seal_context.is_some()
        || artifact.impact_context.is_some()
        || artifact.outcome != outcome
        || artifact.observations.expectation != frozen
        || record.expectation != current.expectation
    {
        return Err(Error::Conflict(
            "defect verification evidence does not match its frozen target",
        ));
    }
    let verified = exact_observation(
        &artifact.observations,
        &frozen,
        Some(&context.target_build_id),
    )
    .filter(|_| artifact.business_execution_performed)
    .map_or("inconclusive", |observation| {
        qualification(observation, &frozen)
    });
    if verified != outcome {
        return Err(Error::Conflict(
            "defect verification conclusion differs from the target build observations",
        ));
    }
    let next_status = match verified {
        "passed" => "closed",
        "failed" => "reopened",
        _ => "verification_inconclusive",
    };
    let updated = tx.execute(
        "UPDATE defect_builds SET verification_attempt_id = ?1, verification_evidence_digest = ?2, outcome = ?3
         WHERE verification_task_id = ?4 AND verification_attempt_id IS NULL",
        params![attempt, item.digest, verified, task],
    )?;
    if updated != 1 {
        return Err(Error::Conflict(
            "a verification result already exists for this deployed build",
        ));
    }
    tx.execute(
        "UPDATE product_defects SET status = ?2, updated_at = ?3 WHERE id = ?1",
        params![current.id, next_status, now],
    )?;
    event(tx, task, Some(attempt), "defect_verification_recorded", now)
}

fn defect(db: &Connection, id: i64) -> Result<Defect, Error> {
    let mut result = db.query_row(
        "SELECT id, project_id, external_id, source_review_id, source_task_id, source_attempt_id, source_evidence_digest,
             source_build_id, source_workspace_id, expectation, manifest, status, created_at, updated_at
         FROM product_defects WHERE id = ?1",
        [id], |row| Ok(Defect {
            id: row.get(0)?, project_id: row.get(1)?, external_id: row.get(2)?, source_review_id: row.get(3)?,
            source_task_id: row.get(4)?, source_attempt_id: row.get(5)?, source_evidence_digest: row.get(6)?,
            source_build_id: row.get(7)?, source_workspace_id: row.get(8)?, expectation: row.get(9)?,
            manifest: row.get(10)?, status: row.get(11)?, created_at: row.get(12)?, updated_at: row.get(13)?,
            latest_verification: None, handoff: None,
        }),
    ).optional()?.ok_or(Error::NotFound)?;
    let latest = db
        .query_row(
            "SELECT id FROM defect_builds WHERE defect_id = ?1 ORDER BY id DESC LIMIT 1",
            [id],
            |row| row.get(0),
        )
        .optional()?;
    result.latest_verification = latest.map(|id| build(db, id)).transpose()?;
    result.handoff = db.query_row(
        "SELECT release_version, recipient, due_at, reason FROM defect_handoffs WHERE defect_id = ?1",
        [id], |row| Ok(Handoff { release_version: row.get(0)?, recipient: row.get(1)?, due_at: row.get(2)?, reason: row.get(3)? }),
    ).optional()?;
    Ok(result)
}

fn build(db: &Connection, id: i64) -> Result<Build, Error> {
    db.query_row(
        "SELECT id, defect_id, target_build_id, deployment_attempt_id, deployment_evidence_digest, verification_task_id,
             registered_at, verification_attempt_id, verification_evidence_digest, outcome FROM defect_builds WHERE id = ?1",
        [id], |row| Ok(Build {
            id: row.get(0)?, defect_id: row.get(1)?, target_build_id: row.get(2)?,
            deployment_attempt_id: row.get(3)?, deployment_evidence_digest: row.get(4)?,
            verification_task_id: row.get(5)?, registered_at: row.get(6)?, verification_attempt_id: row.get(7)?,
            verification_evidence_digest: row.get(8)?, outcome: row.get(9)?,
        }),
    ).optional()?.ok_or(Error::NotFound)
}

fn submitted(db: &Connection, id: i64) -> Result<Submitted, Error> {
    let (task_id, project_id, role_id, outcome, workspace_id, expectation, manifest, items) =
        db.query_row(
            "SELECT t.id, t.project_id, a.role_id, a.outcome, a.workspace_id, t.expectation, a.manifest, a.evidence
             FROM attempts a JOIN tasks t ON t.id = a.task_id
             WHERE a.id = ?1 AND a.status = 'submitted' AND a.outcome IS NOT NULL AND a.workspace_id IS NOT NULL
                 AND t.expectation IS NOT NULL AND a.manifest IS NOT NULL AND a.evidence IS NOT NULL",
            [id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?,
                row.get(5)?, row.get(6)?, row.get::<_, String>(7)?)),
        ).optional()?.ok_or(Error::Conflict("a submitted observed attempt is required"))?;
    Ok(Submitted {
        task_id,
        project_id,
        role_id,
        outcome,
        workspace_id,
        expectation,
        manifest,
        evidence: serde_json::from_str(&items)?,
    })
}

fn read_artifact<T: serde::de::DeserializeOwned>(
    db: &Connection,
    directory: &Path,
    record: &Submitted,
    attempt: i64,
    digest: &str,
) -> Result<Artifact<T>, Error> {
    let item = record
        .evidence
        .iter()
        .find(|item| item.digest == digest)
        .ok_or(Error::NotFound)?;
    let size: i64 = db
        .query_row(
            "SELECT size_bytes FROM evidence_uploads WHERE attempt_id = ?1 AND digest = ?2",
            params![attempt, item.digest],
            |row| row.get(0),
        )
        .optional()?
        .ok_or(Error::Conflict("observed artifact is not registered"))?;
    let bytes = evidence::read(
        directory,
        attempt,
        item,
        usize::try_from(size).map_err(|_| Error::Conflict("observed artifact size is invalid"))?,
    )?;
    let artifact: Artifact<T> = serde_json::from_slice(&bytes).map_err(|_| {
        Error::Conflict("observed artifact does not match the supported fixture schema")
    })?;
    if artifact.schema_version != 1
        || artifact.task_id != record.task_id
        || artifact.project_id != record.project_id
        || artifact.attempt_id != attempt
        || artifact.role_id != record.role_id
        || artifact.workspace_id != record.workspace_id
        || artifact.outcome != record.outcome
    {
        return Err(Error::Conflict(
            "observed artifact identity differs from the registered attempt",
        ));
    }
    Ok(artifact)
}

fn require_audit(
    db: &Connection,
    directory: &Path,
    worker: &Submitted,
    worker_attempt: i64,
    auditor_attempt: i64,
    source: &str,
) -> Result<(), Error> {
    let reviewer = submitted(db, auditor_attempt)?;
    if reviewer.project_id != worker.project_id
        || reviewer.role_id != "test-auditor"
        || reviewer.workspace_id == worker.workspace_id
        || reviewer.outcome != "passed"
    {
        return Err(Error::Conflict(
            "independent auditor verification is required to file the defect",
        ));
    }
    for item in &reviewer.evidence {
        let Ok(report) =
            read_artifact::<Audit>(db, directory, &reviewer, auditor_attempt, &item.digest)
        else {
            continue;
        };
        let audit = report.observations;
        if report.execution_kind == "controlled_refund_audit"
            && !report.business_execution_performed
            && audit.source_task_id == worker.task_id
            && audit.source_attempt_id == worker_attempt
            && audit.source_evidence_digest == source
            && audit.source_outcome == "failed"
            && audit.verified_outcome == "failed"
        {
            return Ok(());
        }
    }
    Err(Error::Conflict(
        "auditor evidence does not verify the selected failed receipt",
    ))
}

fn verify_deployment(
    db: &Connection,
    directory: &Path,
    defect: &Defect,
    request: &TargetBuild,
) -> Result<(), Error> {
    let probe = submitted(db, request.deployment_attempt_id)?;
    let report: Artifact<Observations> = read_artifact(
        db,
        directory,
        &probe,
        request.deployment_attempt_id,
        &request.deployment_evidence_digest,
    )?;
    if probe.project_id != defect.project_id
        || probe.role_id != "test-worker"
        || report.execution_kind != "controlled_refund"
        || report.defect_context.is_some()
        || report.seal_context.is_some()
        || report.impact_context.is_some()
        || !report.business_execution_performed
    {
        return Err(Error::Conflict(
            "deployment proof must be a same-project observed fixture attempt",
        ));
    }
    let probe_assertion = frozen_expectation(&probe.expectation)?;
    let defect_assertion = frozen_expectation(&defect.expectation)?;
    let observation = exact_observation(
        &report.observations,
        &probe_assertion,
        Some(&request.target_build_id),
    )
    .ok_or(Error::Conflict(
        "deployed build is not observed on both fixture channels",
    ))?;
    let probe_outcome = qualification(observation, &probe_assertion);
    if probe_assertion.scenario == defect_assertion.scenario
        || observation.refund_id != defect_assertion.refund_id
        || observation.order_id != defect_assertion.order_id
        || probe_outcome == "inconclusive"
        || probe_outcome != probe.outcome
    {
        return Err(Error::Conflict(
            "target deployment lacks accessible, matching fixture evidence",
        ));
    }
    Ok(())
}

pub(super) fn verify_sealed_build(
    db: &Connection,
    directory: &Path,
    project: &str,
    target: &str,
    attempt: i64,
    digest: &str,
) -> Result<(), Error> {
    let probe = submitted(db, attempt)?;
    let report: Artifact<Observations> = read_artifact(db, directory, &probe, attempt, digest)?;
    if probe.project_id != project
        || probe.role_id != "test-worker"
        || report.execution_kind != "controlled_refund"
        || report.defect_context.is_some()
        || report.seal_context.is_some()
        || report.impact_context.is_some()
        || !report.business_execution_performed
    {
        return Err(Error::Conflict(
            "sealed build proof must be an observed same-project fixture attempt",
        ));
    }
    let expected = frozen_expectation(&probe.expectation)?;
    let qualification = exact_observation(&report.observations, &expected, Some(target))
        .map_or("inconclusive", |observation| {
            qualification(observation, &expected)
        });
    if qualification == "inconclusive" || qualification != probe.outcome {
        return Err(Error::Conflict(
            "sealed build must be identified on both accessible fixture channels",
        ));
    }
    Ok(())
}

pub(super) struct SealedSource<'a> {
    pub(super) project: &'a str,
    pub(super) expectation: &'a str,
    pub(super) manifest: &'a str,
    pub(super) original_workspace: &'a str,
}

pub(super) fn qualify_sealed_replay(
    db: &Connection,
    directory: &Path,
    context: &crate::seal_api::SealContext,
    source: SealedSource<'_>,
    attempt: i64,
    digest: &str,
) -> Result<(&'static str, Option<&'static str>), Error> {
    let replay = submitted(db, attempt)?;
    let report: Artifact<Observations> = read_artifact(db, directory, &replay, attempt, digest)?;
    let expected = frozen_expectation(source.expectation)?;
    if replay.project_id != source.project
        || replay.role_id != "test-worker"
        || report.execution_kind != "controlled_refund_seal_regression"
        || report.defect_context.is_some()
        || report.seal_context.as_ref() != Some(context)
        || report.impact_context.is_some()
        || expected.scenario != context.scenario
        || replay.workspace_id == source.original_workspace
        || replay.expectation != source.expectation
        || replay.manifest != source.manifest
        || report.observations.expectation != expected
    {
        return Err(Error::Conflict(
            "sealed regression evidence differs from its frozen execution context",
        ));
    }
    let replayed = report
        .business_execution_performed
        .then(|| {
            exact_observation(
                &report.observations,
                &expected,
                Some(&context.target_build_id),
            )
        })
        .flatten();
    let observed = replayed.map_or("inconclusive", |observation| {
        qualification(observation, &expected)
    });
    if observed != replay.outcome {
        return Err(Error::Conflict(
            "sealed regression submission differs from the observed result",
        ));
    }
    Ok(match observed {
        "passed" => ("passed", None),
        "failed" => ("still_reproduces", None),
        _ if !report.business_execution_performed => {
            ("unable_to_run", Some("fixture_execution_unavailable"))
        }
        _ if replayed.is_none() => (
            "unable_to_run",
            Some("sealed_build_or_channel_evidence_missing"),
        ),
        _ => ("unable_to_run", Some("business_receipt_evidence_missing")),
    })
}

pub(super) fn freeze_impact_neighbor(
    candidate: &serde_json::Value,
    original: &str,
) -> Result<(String, String), Error> {
    let original = frozen_expectation(original)?;
    let expected = frozen_expectation(&serde_json::to_string(candidate)?)?;
    if expected.scenario == original.scenario
        || expected.refund_id != original.refund_id
        || expected.order_id != original.order_id
    {
        return Err(Error::BadRequest(
            "impact replay requires a neighboring scenario in the same fixture",
        ));
    }
    Ok((expected.scenario.clone(), serde_json::to_string(&expected)?))
}

pub(super) fn qualify_fix_impact(
    db: &Connection,
    directory: &Path,
    context: &crate::fix_impact_api::ImpactContext,
    source: SealedSource<'_>,
    attempt: i64,
    digest: &str,
) -> Result<&'static str, Error> {
    let replay = submitted(db, attempt)?;
    let report: Artifact<Observations> = read_artifact(db, directory, &replay, attempt, digest)?;
    let expected = frozen_expectation(source.expectation)?;
    if replay.project_id != source.project
        || replay.role_id != "test-worker"
        || report.execution_kind != "controlled_refund_fix_impact"
        || report.defect_context.is_some()
        || report.seal_context.is_some()
        || report.impact_context.as_ref() != Some(context)
        || expected.scenario != context.scenario
        || replay.workspace_id == source.original_workspace
        || replay.expectation != source.expectation
        || replay.manifest != source.manifest
        || report.observations.expectation != expected
    {
        return Err(Error::Conflict(
            "fix-impact evidence differs from its frozen execution context",
        ));
    }
    let outcome = report
        .business_execution_performed
        .then(|| {
            exact_observation(
                &report.observations,
                &expected,
                Some(&context.target_build_id),
            )
        })
        .flatten()
        .map_or("inconclusive", |observed| {
            qualification(observed, &expected)
        });
    if outcome != replay.outcome {
        return Err(Error::Conflict(
            "fix-impact submission differs from the observed result",
        ));
    }
    Ok(outcome)
}

fn verify_manifest_available(db: &Connection, defect: &Defect) -> Result<(), Error> {
    if !replay_manifest_available(db, &defect.project_id, &defect.manifest)? {
        return Err(Error::Conflict(
            "an original verification asset is unavailable",
        ));
    }
    Ok(())
}

pub(super) fn replay_manifest_available(
    db: &Connection,
    project: &str,
    raw: &str,
) -> Result<bool, Error> {
    let manifest: Manifest = serde_json::from_str(raw)?;
    let withdrawn: bool = db.query_row(
        "SELECT EXISTS (SELECT 1 FROM json_each(?1, '$.assets') a JOIN asset_withdrawals w
              ON w.project_id = ?2 AND w.asset_id = json_extract(a.value, '$.id')
                 AND w.version = json_extract(a.value, '$.version') AND w.digest = json_extract(a.value, '$.digest'))",
        params![raw, project], |row| row.get(0),
    )?;
    Ok(!withdrawn && asset_catalog::catalog_manifest_usable(db, project, &manifest.assets)?)
}

fn frozen_expectation(value: &str) -> Result<RefundExpectation, Error> {
    let expected: RefundExpectation = serde_json::from_str(value)
        .map_err(|_| Error::Conflict("original expectation is not a supported refund fixture"))?;
    if !matches!(
        expected.scenario.as_str(),
        "normal" | "violation" | "missing"
    ) || !valid_id(&expected.refund_id)
        || !valid_id(&expected.order_id)
        || !valid_id(&expected.status)
        || expected.amount_minor < 0
        || !valid_currency(&expected.currency)
    {
        return Err(Error::Conflict("original refund expectation is incomplete"));
    }
    Ok(expected)
}

fn exact_observation<'a>(
    readings: &'a Observations,
    expected: &RefundExpectation,
    target_build: Option<&str>,
) -> Option<&'a Observation> {
    let api = readings.api.record.as_ref()?;
    let web = readings.web.record.as_ref()?;
    (readings.expectation == *expected
        && readings.api.state == "observed"
        && readings.web.state == "observed"
        && api == web
        && valid_id(&api.build_id)
        && target_build.is_none_or(|target| target == api.build_id)
        && api.refund_id == expected.refund_id
        && api.order_id == expected.order_id)
        .then_some(api)
}

fn qualification(observation: &Observation, expected: &RefundExpectation) -> &'static str {
    let Some(receipt) = &observation.receipt else {
        return "inconclusive";
    };
    if !valid_id(&receipt.status) || receipt.amount_minor < 0 || !valid_currency(&receipt.currency)
    {
        "inconclusive"
    } else if receipt.status == expected.status
        && receipt.amount_minor == expected.amount_minor
        && receipt.currency == expected.currency
    {
        "passed"
    } else {
        "failed"
    }
}

pub(super) fn valid_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

fn valid_currency(value: &str) -> bool {
    value.len() == 3 && value.bytes().all(|byte| byte.is_ascii_uppercase())
}
