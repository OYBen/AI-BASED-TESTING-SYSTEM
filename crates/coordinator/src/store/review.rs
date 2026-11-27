use std::path::Path;

use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};

use crate::{
    evidence,
    human_api::HumanActor,
    model::{Error, Evidence, Fence, RoleId},
    review_api::{
        Acceptance, AcceptanceChoice, AcceptancePreview, CreateReview, Decision, Review,
        ReviewDecision, ReviewSource, Rework, VersionedAcceptance,
    },
};

use super::{Store, event, fenced_attempt, get_task, report, require_active, valid_text};

pub(super) const INTERNAL_SOURCE: &str = "coordinator-review-workflow";

#[cfg(test)]
#[path = "acceptance_tests.rs"]
mod acceptance_tests;

struct FinishedAttempt {
    workspace_id: String,
    outcome: String,
    evidence: Vec<Evidence>,
}

impl Store {
    pub(crate) fn create_review(
        &mut self,
        task_id: i64,
        request: CreateReview,
        now: i64,
        actor: &HumanActor,
    ) -> Result<(Review, bool), Error> {
        if !valid_text(&request.objective, 16_384) {
            return Err(Error::BadRequest("invalid review objective"));
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let task = get_task(&tx, task_id)?;
        if let Some(review_id) = tx
            .query_row(
                "SELECT id FROM reviews WHERE source_attempt_id = ?1",
                [request.attempt_id],
                |row| row.get(0),
            )
            .optional()?
        {
            let review = read_review(&tx, review_id)?;
            if review.source_task_id != task_id
                || get_task(&tx, review.auditor_task_id)?.objective != request.objective
            {
                return Err(Error::Conflict(
                    "review was already created with different details",
                ));
            }
            return Ok((review, false));
        }
        if task.status != "submitted" || task.role_id != RoleId::Worker.as_str() {
            return Err(Error::Conflict(
                "an observed worker submission is required for review",
            ));
        }
        let source = finished_attempt(
            &tx,
            &self.evidence_dir,
            task_id,
            request.attempt_id,
            RoleId::Worker,
        )?;
        let auditor_task_id = create_internal_task(
            &tx,
            &task.project_id,
            &format!("audit-attempt-{}", request.attempt_id),
            &request.objective,
            RoleId::Auditor,
            now,
        )?;
        tx.execute(
            "INSERT INTO reviews (project_id, source_task_id, source_attempt_id, source_evidence, source_outcome,
              source_workspace_id, auditor_task_id, created_at, status)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'review_pending')",
            params![task.project_id, task_id, request.attempt_id, serde_json::to_string(&source.evidence)?,
                    source.outcome, source.workspace_id, auditor_task_id, now],
        )?;
        let review_id = tx.last_insert_rowid();
        event(
            &tx,
            task_id,
            Some(request.attempt_id),
            "review_created",
            now,
        )?;
        actor.record(&tx, task_id, "review_creation", now)?;
        let review = read_review(&tx, review_id)?;
        tx.commit()?;
        Ok((review, true))
    }

    pub(crate) fn review(&self, id: i64) -> Result<Review, Error> {
        read_review(&self.db, id)
    }

    pub(crate) fn decide_review(
        &mut self,
        id: i64,
        decision: ReviewDecision,
        now: i64,
        actor: &HumanActor,
    ) -> Result<Review, Error> {
        if !valid_text(&decision.note, 4_096) {
            return Err(Error::BadRequest(
                "review decision requires a reasoning note",
            ));
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let current = read_review(&tx, id)?;
        if current.status != "review_pending" {
            if current.auditor_attempt_id == Some(decision.auditor_attempt_id)
                && current.decision.as_deref() == Some(decision.decision.as_str())
                && current.review_note.as_deref() == Some(decision.note.as_str())
            {
                return Ok(current);
            }
            return Err(Error::Conflict(
                "the review already has a different decision",
            ));
        }
        if matches!(decision.decision, Decision::Approve)
            && current.source_outcome == "inconclusive"
        {
            return Err(Error::Conflict(
                "a worker result awaiting verification cannot be approved",
            ));
        }
        validate_review_proofs(
            &tx,
            &self.evidence_dir,
            &current,
            decision.auditor_attempt_id,
        )?;
        tx.execute(
            "UPDATE reviews SET auditor_attempt_id = ?1, status = ?2, decision = ?3, review_note = ?4, reviewed_at = ?5
             WHERE id = ?6",
            params![decision.auditor_attempt_id, decision.decision.status(), decision.decision.as_str(), decision.note, now, id],
        )?;
        event(
            &tx,
            current.source_task_id,
            Some(current.source_attempt_id),
            decision.decision.status(),
            now,
        )?;
        actor.record(&tx, current.source_task_id, "review_decision", now)?;
        let review = read_review(&tx, id)?;
        tx.commit()?;
        Ok(review)
    }

    pub(crate) fn accept_review(
        &mut self,
        id: i64,
        acceptance: Acceptance,
        now: i64,
        actor: &HumanActor,
    ) -> Result<Review, Error> {
        if !actor.is_fixture() {
            return Err(Error::Forbidden(
                "project acceptance requires the versioned preview and decision",
            ));
        }
        if !valid_text(&acceptance.note, 4_096) {
            return Err(Error::BadRequest("acceptance requires a confirmation note"));
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let current = read_review(&tx, id)?;
        require_single_acceptance(&tx, &current)?;
        separate_acceptor(&tx, &current, actor)?;
        if current.status == "archived"
            && current.acceptance_note.as_deref() == Some(acceptance.note.as_str())
        {
            return Ok(current);
        }
        let auditor_attempt_id = awaiting_acceptance(&current)?;
        validate_review_proofs(&tx, &self.evidence_dir, &current, auditor_attempt_id)?;
        let draft = report::draft(&tx, &current)?;
        let identity = report::identity(&draft)?;
        let review = archive_review(
            &tx,
            &current,
            draft,
            &identity,
            &acceptance.note,
            now,
            actor,
        )?;
        tx.commit()?;
        Ok(review)
    }

    pub(crate) fn acceptance_preview(
        &mut self,
        id: i64,
        actor: &HumanActor,
    ) -> Result<AcceptancePreview, Error> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Deferred)?;
        let current = read_review(&tx, id)?;
        require_single_acceptance(&tx, &current)?;
        separate_acceptor(&tx, &current, actor)?;
        let auditor_attempt_id = awaiting_acceptance(&current)?;
        let draft = report::draft(&tx, &current)?;
        let report_identity = report::identity(&draft)?;
        let can_archive =
            validate_review_proofs(&tx, &self.evidence_dir, &current, auditor_attempt_id).is_ok();
        tx.commit()?;
        Ok(AcceptancePreview {
            review_id: id,
            acceptance_version: report::ACCEPTANCE_VERSION,
            report_identity,
            acceptor_id: actor.actor_id().into(),
            status: current.status,
            can_archive,
            can_return: true,
            draft,
        })
    }

    pub(crate) fn decide_acceptance(
        &mut self,
        id: i64,
        request: VersionedAcceptance,
        now: i64,
        actor: &HumanActor,
    ) -> Result<Review, Error> {
        if request.expected_version <= 0
            || !evidence::valid_digest(&request.report_identity)
            || !valid_text(&request.note, 4_096)
        {
            return Err(Error::BadRequest(
                "acceptance requires a report identity, version and note",
            ));
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let current = read_review(&tx, id)?;
        require_single_acceptance(&tx, &current)?;
        separate_acceptor(&tx, &current, actor)?;
        if let Some(prior) = current.acceptance_resolution.as_ref() {
            if prior.acceptance_version == request.expected_version
                && prior.report_identity == request.report_identity
                && prior.decision == request.decision.as_str()
                && prior.note == request.note
                && prior.actor_id == actor.actor_id()
            {
                return Ok(current);
            }
            return Err(Error::Conflict(
                "this report already has a different acceptance decision",
            ));
        }
        let auditor_attempt_id = awaiting_acceptance(&current)?;
        let draft = report::draft(&tx, &current)?;
        if request.expected_version != report::ACCEPTANCE_VERSION
            || request.report_identity != report::identity(&draft)?
        {
            return Err(Error::Conflict(
                "acceptance decision does not match the current report preview",
            ));
        }
        if matches!(request.decision, AcceptanceChoice::Archive) {
            validate_review_proofs(&tx, &self.evidence_dir, &current, auditor_attempt_id)?;
        }
        tx.execute(
            "INSERT INTO report_acceptance_decisions (review_id, acceptance_version, report_identity, decision, note, actor_id, decided_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![id, request.expected_version, request.report_identity, request.decision.as_str(), request.note, actor.actor_id(), now],
        )?;
        let updated = match request.decision {
            AcceptanceChoice::Archive => archive_review(
                &tx,
                &current,
                draft,
                &request.report_identity,
                &request.note,
                now,
                actor,
            )?,
            AcceptanceChoice::Return => {
                tx.execute(
                    "UPDATE reviews SET status = 'rework_requested' WHERE id = ?1",
                    [id],
                )?;
                event(
                    &tx,
                    current.source_task_id,
                    Some(current.source_attempt_id),
                    "report_acceptance_returned",
                    now,
                )?;
                actor.record(&tx, current.source_task_id, "review_acceptance_return", now)?;
                read_review(&tx, id)?
            }
        };
        tx.commit()?;
        Ok(updated)
    }

    pub(crate) fn create_rework(
        &mut self,
        id: i64,
        request: Rework,
        now: i64,
        actor: &HumanActor,
    ) -> Result<(Review, bool), Error> {
        if !valid_text(&request.objective, 16_384) {
            return Err(Error::BadRequest("invalid rework objective"));
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let current = read_review(&tx, id)?;
        if current.status != "rework_requested" {
            return Err(Error::Conflict("the review has not requested rework"));
        }
        if let Some(task) = current.rework_task_id {
            if get_task(&tx, task)?.objective == request.objective {
                return Ok((current, false));
            }
            return Err(Error::Conflict(
                "rework was already created with a different objective",
            ));
        }
        let rework_task_id = create_internal_task(
            &tx,
            &current.project_id,
            &format!("rework-review-{id}"),
            &request.objective,
            RoleId::Worker,
            now,
        )?;
        tx.execute(
            "UPDATE reviews SET rework_task_id = ?1 WHERE id = ?2",
            params![rework_task_id, id],
        )?;
        event(
            &tx,
            current.source_task_id,
            Some(current.source_attempt_id),
            "rework_created",
            now,
        )?;
        actor.record(&tx, current.source_task_id, "review_rework", now)?;
        let review = read_review(&tx, id)?;
        tx.commit()?;
        Ok((review, true))
    }

    pub(crate) fn review_input(
        &mut self,
        attempt_id: i64,
        digest: &str,
        fence: Fence,
        now: i64,
    ) -> Result<Vec<u8>, Error> {
        if !evidence::valid_digest(digest) {
            return Err(Error::BadRequest("invalid evidence digest"));
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let attempt = fenced_attempt(&tx, attempt_id, &fence)?;
        require_active(&attempt, now, &["loaded", "running"])?;
        let current = audit_link(&tx, attempt.task_id)?
            .ok_or(Error::Conflict("attempt has no linked review inputs"))?;
        let workspace_id: Option<String> = tx
            .query_row(
                "SELECT workspace_id FROM attempts WHERE id = ?1 AND role_id = 'test-auditor'",
                [attempt_id],
                |row| row.get(0),
            )
            .optional()?
            .flatten();
        require_separate_workspace(&current, workspace_id.as_deref())?;
        let item = current
            .source_evidence
            .iter()
            .find(|item| item.digest == digest)
            .ok_or(Error::NotFound)?;
        let bytes =
            read_registered_evidence(&tx, &self.evidence_dir, current.source_attempt_id, item)?;
        require_active(&attempt, crate::unix_seconds()?, &["loaded", "running"])?;
        tx.commit()?;
        Ok(bytes)
    }
}

pub(super) fn claim_source(
    tx: &Transaction<'_>,
    task_id: i64,
) -> Result<Option<ReviewSource>, Error> {
    Ok(audit_link(tx, task_id)?.map(|review| ReviewSource {
        task_id: review.source_task_id,
        attempt_id: review.source_attempt_id,
        project_id: review.project_id,
        evidence: review.source_evidence,
        outcome: review.source_outcome,
    }))
}

pub(super) fn check_auditor_workspace(
    tx: &Transaction<'_>,
    task_id: i64,
    workspace_id: Option<&str>,
) -> Result<(), Error> {
    if let Some(review) = audit_link(tx, task_id)? {
        require_separate_workspace(&review, workspace_id)?;
    }
    Ok(())
}

pub(super) fn check_auditor_submission(
    tx: &Transaction<'_>,
    task_id: i64,
    evidence: &[Evidence],
) -> Result<(), Error> {
    if let Some(review) = audit_link(tx, task_id)? {
        require_independent_evidence(&review, evidence)?;
    }
    Ok(())
}

fn require_separate_workspace(review: &Review, workspace_id: Option<&str>) -> Result<(), Error> {
    if workspace_id
        .is_none_or(|workspace| workspace.is_empty() || workspace == review.source_workspace_id)
    {
        return Err(Error::Conflict(
            "auditor must report a workspace separate from the worker's workspace",
        ));
    }
    Ok(())
}

fn audit_link(db: &Connection, task_id: i64) -> Result<Option<Review>, Error> {
    let review_id: Option<i64> = db
        .query_row(
            "SELECT id FROM reviews WHERE auditor_task_id = ?1",
            [task_id],
            |row| row.get(0),
        )
        .optional()?;
    review_id.map(|id| read_review(db, id)).transpose()
}

fn create_internal_task(
    tx: &Transaction<'_>,
    project: &str,
    key: &str,
    objective: &str,
    role: RoleId,
    now: i64,
) -> Result<i64, Error> {
    tx.execute(
        "INSERT INTO tasks (project_id, source, external_id, objective, status, created_at, role_id)
         VALUES (?1, ?2, ?3, ?4, 'received', ?5, ?6)",
        params![project, INTERNAL_SOURCE, key, objective, now, role.as_str()],
    )?;
    let task = tx.last_insert_rowid();
    event(tx, task, None, "review_work_created", now)?;
    Ok(task)
}

pub(super) fn read_review(db: &Connection, id: i64) -> Result<Review, Error> {
    let mut query = db.prepare(
        "SELECT id, project_id, source_task_id, source_attempt_id, auditor_task_id, status, created_at,
                source_evidence, source_outcome, source_workspace_id, auditor_attempt_id, decision,
                review_note, reviewed_at, acceptance_note, accepted_at, rework_task_id FROM reviews WHERE id = ?1",
    )?;
    let mut rows = query.query([id])?;
    let row = rows.next()?.ok_or(Error::NotFound)?;
    let source_evidence: String = row.get(7)?;
    Ok(Review {
        id: row.get(0)?,
        project_id: row.get(1)?,
        source_task_id: row.get(2)?,
        source_attempt_id: row.get(3)?,
        auditor_task_id: row.get(4)?,
        status: row.get(5)?,
        created_at: row.get(6)?,
        source_evidence: serde_json::from_str(&source_evidence)?,
        source_outcome: row.get(8)?,
        source_workspace_id: row.get(9)?,
        auditor_attempt_id: row.get(10)?,
        decision: row.get(11)?,
        review_note: row.get(12)?,
        reviewed_at: row.get(13)?,
        acceptance_note: row.get(14)?,
        accepted_at: row.get(15)?,
        rework_task_id: row.get(16)?,
        acceptance_resolution: report::acceptance_resolution(db, id)?,
    })
}

fn require_single_acceptance(db: &Connection, review: &Review) -> Result<(), Error> {
    if review.status != "archived"
        && super::group_delivery::is_grouped_worker(db, review.source_task_id)?
    {
        return Err(Error::Conflict(
            "this review is accepted with its grouped demand",
        ));
    }
    Ok(())
}

pub(super) fn separate_acceptor(
    tx: &Transaction<'_>,
    review: &Review,
    actor: &HumanActor,
) -> Result<(), Error> {
    if actor.signed_review(tx, review.source_task_id, review.source_attempt_id)? {
        return Err(Error::Forbidden(
            "acceptance requires a project actor separate from the reviewer",
        ));
    }
    Ok(())
}

fn awaiting_acceptance(review: &Review) -> Result<i64, Error> {
    if review.status != "awaiting_acceptance"
        || review.source_outcome == "inconclusive"
        || review.decision.as_deref() != Some("approve")
    {
        return Err(Error::Conflict("this review is not awaiting acceptance"));
    }
    review
        .auditor_attempt_id
        .ok_or_else(|| Error::Internal("approved review is missing its auditor attempt".into()))
}

fn archive_review(
    tx: &Transaction<'_>,
    current: &Review,
    draft: serde_json::Value,
    identity: &str,
    note: &str,
    now: i64,
    actor: &HumanActor,
) -> Result<Review, Error> {
    tx.execute(
        "UPDATE reviews SET status = 'archived', acceptance_note = ?1, accepted_at = ?2 WHERE id = ?3",
        params![note, now, current.id],
    )?;
    event(
        tx,
        current.source_task_id,
        Some(current.source_attempt_id),
        "review_archived",
        now,
    )?;
    actor.record(tx, current.source_task_id, "review_acceptance", now)?;
    let closed = read_review(tx, current.id)?;
    report::archive(tx, &closed, draft, identity, now)?;
    Ok(closed)
}

fn finished_attempt(
    tx: &Transaction<'_>,
    evidence_root: &Path,
    task_id: i64,
    attempt_id: i64,
    role: RoleId,
) -> Result<FinishedAttempt, Error> {
    let data: Option<(Option<String>, Option<String>, Option<String>)> = tx
        .query_row(
            "SELECT workspace_id, outcome, evidence FROM attempts WHERE id = ?1 AND task_id = ?2
         AND status = 'submitted' AND role_id = ?3",
            params![attempt_id, task_id, role.as_str()],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?;
    let Some((Some(workspace_id), Some(outcome), Some(evidence))) = data else {
        return Err(Error::Conflict(
            "matching submitted attempt with an observed workspace is required",
        ));
    };
    let evidence: Vec<Evidence> = serde_json::from_str(&evidence)?;
    if evidence.is_empty() {
        return Err(Error::Conflict(
            "submitted attempt has no evidence for review",
        ));
    }
    for item in &evidence {
        read_registered_evidence(tx, evidence_root, attempt_id, item)?;
    }
    Ok(FinishedAttempt {
        workspace_id,
        outcome,
        evidence,
    })
}

pub(super) fn validate_review_proofs(
    tx: &Transaction<'_>,
    evidence_root: &Path,
    review: &Review,
    auditor_attempt_id: i64,
) -> Result<(), Error> {
    let worker_task = get_task(tx, review.source_task_id)?;
    let auditor_task = get_task(tx, review.auditor_task_id)?;
    if worker_task.project_id != review.project_id || auditor_task.project_id != review.project_id {
        return Err(Error::Conflict(
            "review inputs do not share the frozen project",
        ));
    }
    let audit = finished_attempt(
        tx,
        evidence_root,
        review.auditor_task_id,
        auditor_attempt_id,
        RoleId::Auditor,
    )?;
    require_separate_workspace(review, Some(&audit.workspace_id))?;
    for item in &review.source_evidence {
        read_registered_evidence(tx, evidence_root, review.source_attempt_id, item)?;
    }
    require_independent_evidence(review, &audit.evidence)
}

fn require_independent_evidence(review: &Review, evidence: &[Evidence]) -> Result<(), Error> {
    if !evidence.iter().any(|proof| {
        review
            .source_evidence
            .iter()
            .all(|original| proof.digest != original.digest)
    }) {
        return Err(Error::Conflict(
            "auditor must register evidence independent of the worker's original artifacts",
        ));
    }
    Ok(())
}

fn read_registered_evidence(
    tx: &Transaction<'_>,
    root: &Path,
    attempt_id: i64,
    item: &Evidence,
) -> Result<Vec<u8>, Error> {
    let size: i64 = tx
        .query_row(
            "SELECT size_bytes FROM evidence_uploads WHERE attempt_id = ?1 AND digest = ?2",
            params![attempt_id, item.digest],
            |row| row.get(0),
        )
        .optional()?
        .ok_or(Error::Conflict(
            "review evidence has no matching upload registration",
        ))?;
    let size =
        usize::try_from(size).map_err(|_| Error::Internal("invalid evidence size".into()))?;
    evidence::read(root, attempt_id, item, size)
}
