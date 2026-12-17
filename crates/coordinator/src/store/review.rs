use std::path::Path;

use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde_json::{Value, json};

use crate::{
    evidence,
    human_api::HumanActor,
    model::{Error, Evidence, Fence, RoleId},
    review_api::{
        Acceptance, AcceptanceChoice, AcceptancePreview, CreateReview, Decision, Review,
        ReviewDecision, ReviewSource, Rework, VersionedAcceptance,
    },
};

use super::{
    Store, event, fenced_attempt, get_task, report, require_active, valid_text,
    workspace_auth::require_workspace_permission,
    workspace_business_duties::{BusinessDutyTarget, consume_business_duty, require_business_duty},
    workspace_direct::evidence_scope,
    workspace_memberships::is_authoritative,
    workspace_scope::task_scope,
};

pub(super) const INTERNAL_SOURCE: &str = "coordinator-review-workflow";

#[cfg(test)]
#[path = "acceptance_tests.rs"]
mod acceptance_tests;

struct FinishedAttempt {
    workspace_id: String,
    outcome: String,
    evidence: Vec<Evidence>,
}

pub(super) fn workbench_review_summary(
    db: &Connection, evidence_dir: &Path, principal: &str, review: &Review,
) -> Result<Value, Error> {
    let scope = evidence_scope(db, review.source_task_id, review.source_attempt_id)?;
    let object = review.source_task_id.to_string();
    let target: Option<String> = db.query_row(
        "SELECT target_build FROM workspace_task_baselines WHERE task_id=?1 AND scope_version=?2",
        params![review.source_task_id, scope.scope_version], |row| row.get(0),
    ).optional()?;
    let may_read_builds = ["workspace.evidence.summary.read", "task.evidence.read"].into_iter().any(|action|
        require_workspace_permission(db,principal,action,&scope.workspace_id,scope.delivery_project_id.as_deref(),"task",&object)
            .is_ok());
    let mut builds = Vec::new();
    if may_read_builds {
        for proof in review.source_evidence.iter().take(16) {
            let size: Option<i64> = db.query_row(
                "SELECT size_bytes FROM evidence_uploads WHERE attempt_id=?1 AND digest=?2 AND size_bytes<=65536",
                params![review.source_attempt_id,proof.digest], |row| row.get(0),
            ).optional()?;
            let Some(size) = size.and_then(|size| usize::try_from(size).ok()) else { continue; };
            let Some(source) = evidence::read(evidence_dir,review.source_attempt_id,proof,size)
                .ok().and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok()) else { continue; };
            if let Some(build) = super::projects::observed_build(&source) {
                if !builds.iter().any(|existing| existing == build) { builds.push(build.to_owned()); }
            }
        }
    }
    let task = get_task(db, review.source_task_id)?;
    Ok(json!({"task_id":review.source_task_id,"objective":task.objective,
        "workspace_id":scope.workspace_id,"project_id":scope.delivery_project_id,
        "scope_version":scope.scope_version,"review_id":review.id,"status":review.status,
        "quality":review.source_outcome,"target_build":target,"observed_builds":builds,
        "attempt_id":review.source_attempt_id,"auditor_task_id":review.auditor_task_id,
        "auditor_attempt_id":review.auditor_attempt_id,"review_note":review.review_note,
        "returned_note":review.acceptance_resolution.as_ref().filter(|r|r.decision=="return").map(|r|&r.note),
        "rework_task_id":review.rework_task_id}))
}

impl Store {
    pub(crate) fn workbench_single_acceptance(
        &self, id: i64, principal: &str, now: i64,
    ) -> Result<Value, Error> {
        self.require_workspace_direct()?;
        let tx=self.db.unchecked_transaction()?;
        let current=read_review(&tx,id)?;
        let scope=task_scope(&tx,current.source_task_id)?.ok_or(Error::NotFound)?;
        let project=scope.delivery_project_id.as_deref();
        let object=current.source_task_id.to_string();
        require_workspace_permission(&tx,principal,"task.read",&scope.workspace_id,project,"task",&object)?;
        if evidence_scope(&tx,current.source_task_id,current.source_attempt_id)?!=scope {
            return Err(Error::Conflict("the review belongs to a historical task scope"));
        }
        let summary=workbench_review_summary(&tx,&self.evidence_dir,principal,&current)?;
        let grouped=super::group_delivery::is_grouped_worker(&tx,current.source_task_id)?;
        let actor=HumanActor::workspace(principal,"acceptor",scope.scope_version);
        let auditor=awaiting_acceptance(&current).ok();
        let draft=auditor.map(|_|report::draft(&tx,&current)).transpose()?;
        let report_identity=draft.as_ref().map(report::identity).transpose()?;
        let separated=separate_acceptor(&tx,&current,&actor).is_ok();
        let can_decide=if let (Some(auditor),Some(digest))=(auditor,report_identity.as_deref()) {
            !grouped && separated && if is_authoritative(&tx)? {
                separate_worker(&tx,&current,&actor).is_ok() && acceptance_target(&tx,&current,auditor,digest)
                    .and_then(|target|require_business_duty(&tx,principal,"task.accept",&target,now)).is_ok()
            } else {
                require_workspace_permission(&tx,principal,"task.accept",&scope.workspace_id,project,"task",&object).is_ok()
            }
        } else {
            false
        };
        let verified=auditor.map(|attempt|validate_review_proofs(&tx,&self.evidence_dir,&current,attempt).is_ok());
        let blocker=match (current.status.as_str(),verified) {
            ("awaiting_acceptance",Some(false))=>Some("review_evidence_unverified"),
            ("review_pending",_)=>Some("waiting_review"),
            ("rework_requested",_)=>Some("rework_requested"),
            _=>None,
        };
        let visible_draft=if can_decide {draft.as_ref()} else {None};
        let unverified_scope=draft.as_ref().and_then(|d|d.get("unverified_scope"))
            .and_then(Value::as_array).map(|values|values.iter().filter_map(Value::as_str).collect::<Vec<_>>());
        Ok(json!({"review_id":id,"acceptance_version":report::ACCEPTANCE_VERSION,
            "report_identity":report_identity,"status":current.status,"can_decide":can_decide,
            "can_archive":can_decide && verified==Some(true),"can_return":can_decide,
            "draft":visible_draft,"summary":summary,"blocker":blocker,
            "task_control":super::task_lifecycle::projection(&tx,principal,current.source_task_id,now)?,
            "unverified_scope":unverified_scope,"group_managed":grouped}))
    }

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
        if task.project_id.is_empty() {
            tx.execute(
                "INSERT INTO task_scopes(task_id,workspace_id,delivery_project_id,scope_version,origin_workspace_id,origin_delivery_project_id)
                 SELECT ?1,workspace_id,delivery_project_id,1,workspace_id,delivery_project_id FROM task_scopes WHERE task_id=?2",
                params![auditor_task_id,task_id],
            )?;
        }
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
        let member_flow = member_review_flow(&tx, &current, actor)?;
        if current.status != "review_pending" {
            if current.auditor_attempt_id == Some(decision.auditor_attempt_id)
                && current.decision.as_deref() == Some(decision.decision.as_str())
                && current.review_note.as_deref() == Some(decision.note.as_str())
                && (!member_flow
                    || actor.signed_review(
                        &tx,
                        current.source_task_id,
                        current.source_attempt_id,
                    )?)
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
        let duty = if member_flow {
            separate_worker(&tx, &current, actor)?;
            let audit = current_auditor_attempt(&tx, &current)?;
            if audit.id != decision.auditor_attempt_id {
                return Err(Error::Conflict("审核尝试已变化，请打开当前独立审核尝试"));
            }
            let target = review_decision_target(&tx, &current, audit)?;
            Some(require_business_duty(
                &tx,
                actor.actor_id(),
                "task.review.decide",
                &target,
                now,
            )?)
        } else {
            None
        };
        validate_review_proofs(
            &tx,
            &self.evidence_dir,
            &current,
            decision.auditor_attempt_id,
        )?;
        if let Some(duty) = duty {
            consume_business_duty(&tx, duty, now)?;
        }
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
        if member_review_flow(&tx, &current, actor)? {
            separate_worker(&tx, &current, actor)?;
            let target = acceptance_target(&tx, &current, auditor_attempt_id, &report_identity)?;
            require_business_duty(
                &tx,
                actor.actor_id(),
                "task.accept",
                &target,
                crate::unix_seconds()?,
            )?;
        }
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
        let member_flow = member_review_flow(&tx, &current, actor)?;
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
        let duty = if member_flow {
            separate_worker(&tx, &current, actor)?;
            let target =
                acceptance_target(&tx, &current, auditor_attempt_id, &request.report_identity)?;
            Some(require_business_duty(
                &tx,
                actor.actor_id(),
                "task.accept",
                &target,
                now,
            )?)
        } else {
            None
        };
        if matches!(request.decision, AcceptanceChoice::Archive) {
            validate_review_proofs(&tx, &self.evidence_dir, &current, auditor_attempt_id)?;
        }
        if let Some(duty) = duty {
            consume_business_duty(&tx, duty, now)?;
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
         VALUES (NULLIF(?1,''), ?2, ?3, ?4, 'received', ?5, ?6)",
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

struct ReviewAttempt {
    id: i64,
    generation: i64,
}

fn current_auditor_attempt(db: &Connection, review: &Review) -> Result<ReviewAttempt, Error> {
    let latest = db
        .query_row(
            "SELECT id,generation,status,role_id FROM attempts WHERE task_id=?1
         ORDER BY generation DESC,id DESC LIMIT 1",
            [review.auditor_task_id],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                ))
            },
        )
        .optional()?;
    match latest {
        Some((id, generation, status, role))
            if status == "submitted" && role == RoleId::Auditor.as_str() =>
        {
            Ok(ReviewAttempt { id, generation })
        }
        _ => Err(Error::Conflict("当前独立审核尝试尚未提交")),
    }
}

fn review_decision_target(
    db: &Connection,
    review: &Review,
    audit: ReviewAttempt,
) -> Result<BusinessDutyTarget, Error> {
    let source_generation = db.query_row(
        "SELECT generation FROM attempts WHERE id=?1 AND task_id=?2 AND status='submitted' AND role_id=?3",
        params![review.source_attempt_id, review.source_task_id, RoleId::Worker.as_str()],
        |row| row.get::<_,i64>(0),
    ).optional()?.ok_or(Error::Conflict("源执行尝试尚未提交"))?;
    check_review_scopes(db, review, audit.id)?;
    Ok(BusinessDutyTarget {
        task_id: review.source_task_id,
        object_kind: "review",
        object_id: review.id,
        binding_digest: report::identity(&serde_json::json!({
            "review_id":review.id, "worker_task_id":review.source_task_id,
            "worker_attempt_id":review.source_attempt_id, "worker_generation":source_generation,
            "auditor_task_id":review.auditor_task_id, "auditor_attempt_id":audit.id,
            "auditor_generation":audit.generation,
        }))?,
    })
}

fn acceptance_target(
    db: &Connection,
    review: &Review,
    auditor_attempt: i64,
    report_identity: &str,
) -> Result<BusinessDutyTarget, Error> {
    check_review_scopes(db, review, auditor_attempt)?;
    Ok(BusinessDutyTarget {
        task_id: review.source_task_id,
        object_kind: "acceptance_report",
        object_id: review.id,
        binding_digest: report::identity(&serde_json::json!({
            "review_id":review.id, "acceptance_version":report::ACCEPTANCE_VERSION,
            "report_identity":report_identity,
        }))?,
    })
}

pub(super) fn review_duty_target(
    db: &Connection,
    review_id: i64,
    action: &str,
) -> Result<BusinessDutyTarget, Error> {
    let review = read_review(db, review_id)?;
    match action {
        "task.review.decide" => {
            if review.status != "review_pending" {
                return Err(Error::Conflict("当前审核已办理"));
            }
            let audit = current_auditor_attempt(db, &review)?;
            review_decision_target(db, &review, audit)
        }
        "task.accept" => {
            require_single_acceptance(db, &review)?;
            let audit = awaiting_acceptance(&review)?;
            let report_identity = report::identity(&report::draft(db, &review)?)?;
            acceptance_target(db, &review, audit, &report_identity)
        }
        _ => Err(Error::BadRequest("未知审核或验收职责")),
    }
}

pub(super) fn check_review_scopes(
    db: &Connection,
    review: &Review,
    auditor_attempt: i64,
) -> Result<(), Error> {
    let source = evidence_scope(db, review.source_task_id, review.source_attempt_id)?;
    let audit = evidence_scope(db, review.auditor_task_id, auditor_attempt)?;
    // Auditor and Worker have different execution workspaces in evidence but must share
    // the frozen delivery workspace and project.
    if task_scope(db, review.source_task_id)? != Some(source.clone())
        || task_scope(db, review.auditor_task_id)? != Some(audit.clone())
        || audit.workspace_id != source.workspace_id
        || audit.delivery_project_id != source.delivery_project_id
    {
        return Err(Error::Conflict("审核尝试或源尝试不再属于当前交付范围"));
    }
    Ok(())
}

fn member_review_flow(db: &Connection, review: &Review, actor: &HumanActor) -> Result<bool, Error> {
    let Some(version) = actor.workspace_scope_version() else {
        return Ok(false);
    };
    if !is_authoritative(db)? {
        return Ok(false);
    }
    if task_scope(db, review.source_task_id)?.map(|scope| scope.scope_version) != Some(version) {
        return Err(Error::Conflict("任务范围已变化，请刷新后重新办理"));
    }
    Ok(true)
}

fn separate_worker(db: &Connection, review: &Review, actor: &HumanActor) -> Result<(), Error> {
    let participated: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM workspace_manual_artifacts
         WHERE task_id=?1 AND attempt_id=?2 AND submitter_id=?3)",
        params![
            review.source_task_id,
            review.source_attempt_id,
            actor.actor_id()
        ],
        |row| row.get(0),
    )?;
    if participated {
        return Err(Error::Forbidden("执行人员不得审核或验收自己提交的执行结果"));
    }
    Ok(())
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

pub(super) fn read_registered_evidence(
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
