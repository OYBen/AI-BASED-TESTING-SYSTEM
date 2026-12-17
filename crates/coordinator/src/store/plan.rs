use std::{collections::HashSet, path::Path};

use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde::{Deserialize, Serialize};

use crate::{
    evidence,
    human_api::HumanActor,
    model::{Error, Evidence, RoleId},
    plan_api::{
        Approve, Clarify, Plan, PlanClarification, PlanItem, ProposalDisposition, ProposalDocument,
        Propose, WaitReason,
    },
    refund_rule::{FormalRuleBasis, assertion},
};

use super::asset_catalog::catalog_manifest_usable;
use super::{
    Store, event, get_task, valid_asset, valid_text, valid_workspace_id,
    workspace_auth::require_workspace_permission,
    workspace_business_duties::{consume_business_duty, require_business_duty},
    workspace_direct::{release_duty_target, scoped_leader_plan_source},
    workspace_memberships::is_authoritative,
    workspace_scope::task_scope,
};

pub(super) const INTERNAL_SOURCE: &str = "coordinator-leader-plan";

#[derive(Serialize, Deserialize)]
struct PlanningInput {
    kind: String,
    root_task_id: i64,
    expected_version: i64,
    objective: String,
    clarifications: Vec<PlanningAnswer>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    formal_rule: Option<FormalRuleBasis>,
}

#[derive(Serialize, Deserialize)]
struct PlanningAnswer {
    question: String,
    basis_reference: String,
    note: String,
}

fn automatic_input(db: &Connection, task: i64) -> Result<Option<PlanningInput>, Error> {
    let stored: Option<(String,String,String)> = db
        .query_row(
            "SELECT expectation,objective,manifest FROM tasks WHERE id = ?1 AND role_id = 'test-leader'
              AND expectation IS NOT NULL AND manifest IS NOT NULL",
            [task],
            |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?)),
        )
        .optional()?;
    let Some((raw, objective, manifest)) = stored else {
        return Ok(None);
    };
    if let Ok(input) = serde_json::from_str::<PlanningInput>(&raw)
        && input.kind == "leader_input"
    {
        return Ok(Some(input));
    }
    let manifest: crate::model::Manifest = serde_json::from_str(&manifest)?;
    let Some(basis) = super::rule_change::planning_basis(db, task, &manifest.digest)? else {
        return Ok(None);
    };
    if raw != basis.new_expectation {
        return Err(Error::Conflict(
            "stored formal rule release differs from its frozen basis",
        ));
    }
    Ok(Some(formal_rule_input(task, &objective, basis)))
}

fn formal_rule_input(task: i64, objective: &str, basis: FormalRuleBasis) -> PlanningInput {
    PlanningInput {
        kind: "leader_input".into(),
        root_task_id: task,
        expected_version: 0,
        objective: objective.into(),
        clarifications: Vec::new(),
        formal_rule: Some(basis),
    }
}

pub(super) fn rule_release_input(
    db: &Connection,
    task: i64,
    objective: &str,
    manifest_digest: &str,
) -> Result<Option<String>, Error> {
    super::rule_change::planning_basis(db, task, manifest_digest)?
        .map(|basis| {
            Ok(serde_json::to_string(&formal_rule_input(
                task, objective, basis,
            ))?)
        })
        .transpose()
}

pub(super) fn claim_input(db: &Connection, task: i64, released: String) -> Result<String, Error> {
    let Some(input) = automatic_input(db, task)? else {
        return Ok(released);
    };
    if input.formal_rule.is_none() {
        return Ok(released);
    }
    Ok(serde_json::to_string(&input)?)
}

pub(super) fn bound_formal_worker(db: &Connection, task: i64) -> Result<bool, Error> {
    let leader = db
        .query_row(
            "SELECT p.leader_task_id FROM leader_plan_items i JOIN leader_plans p
         ON p.task_id=i.task_id AND p.version=i.version WHERE i.worker_task_id=?1",
            [task],
            |row| row.get::<_, i64>(0),
        )
        .optional()?;
    let Some(leader) = leader else {
        return Ok(false);
    };
    Ok(automatic_input(db, leader)?.is_some_and(|input| input.formal_rule.is_some()))
}

fn schedule(db: &Transaction<'_>, task: i64, input: &PlanningInput, now: i64) -> Result<(), Error> {
    let manifest = crate::model::Manifest {
        digest: evidence::digest(b"[]"),
        assets: Vec::new(),
    };
    db.execute(
        "UPDATE tasks SET status = 'ready', expectation = ?1, manifest = ?2 WHERE id = ?3 AND status = 'received'",
        params![serde_json::to_string(input)?, serde_json::to_string(&manifest)?, task],
    )?;
    event(db, task, None, "leader_planning_ready", now)?;
    Ok(())
}

pub(super) fn schedule_initial(
    db: &Transaction<'_>,
    task: i64,
    objective: &str,
    now: i64,
) -> Result<(), Error> {
    schedule(
        db,
        task,
        &PlanningInput {
            kind: "leader_input".into(),
            root_task_id: task,
            expected_version: 0,
            objective: objective.to_owned(),
            clarifications: Vec::new(),
            formal_rule: None,
        },
        now,
    )
}

#[cfg(test)]
#[path = "plan_clarification_tests.rs"]
mod clarification_tests;

impl Store {
    pub(crate) fn plan(&self, root: i64, version: Option<i64>) -> Result<Plan, Error> {
        let version = match version {
            Some(version) if version > 0 => version,
            Some(_) => return Err(Error::BadRequest("plan version must be positive")),
            None => latest_version(&self.db, root)?.ok_or(Error::NotFound)?,
        };
        read_plan(&self.db, root, version)
    }

    pub(crate) fn propose_plan(
        &mut self,
        root: i64,
        request: Propose,
        now: i64,
        actor: &HumanActor,
    ) -> Result<(Plan, bool), Error> {
        if request.expected_version < 0 || !evidence::valid_digest(&request.proposal_digest) {
            return Err(Error::BadRequest("invalid proposal version or digest"));
        }
        let next = request
            .expected_version
            .checked_add(1)
            .ok_or(Error::BadRequest("plan version cannot advance"))?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (plan, created) = record_proposal(&tx, &self.evidence_dir, root, request, next, now)?;
        if created {
            actor.record(&tx, root, "plan_proposal", now)?;
        }
        tx.commit()?;
        Ok((plan, created))
    }

    pub(crate) fn workspace_plan_approval_preview(
        &mut self,
        root: i64,
        principal: &str,
        demand_delivery: bool,
        now: i64,
    ) -> Result<serde_json::Value, Error> {
        let tx = self.db.transaction_with_behavior(TransactionBehavior::Deferred)?;
        if !is_authoritative(&tx)? {
            return Err(Error::Forbidden("current workspace member authority is required"));
        }
        let scope = task_scope(&tx, root)?.ok_or(Error::NotFound)?;
        require_workspace_permission(
            &tx, principal, "task.read", &scope.workspace_id,
            scope.delivery_project_id.as_deref(), "task", &root.to_string(),
        )?;
        let version = latest_version(&tx, root)?.ok_or(Error::NotFound)?;
        let plan = read_plan(&tx, root, version)?;
        scoped_leader_plan_source(&tx, &scope, &plan.project_id, plan.leader_task_id, plan.leader_attempt_id)?;
        let can_release = if plan.status == "proposed" {
            match release_duty_target(&tx, root, demand_delivery)
                .and_then(|target| require_business_duty(&tx, principal, "task.release", &target, now))
            {
                Ok(_) => true,
                Err(Error::Forbidden(_) | Error::Conflict(_) | Error::NotFound) => false,
                Err(error) => return Err(error),
            }
        } else {
            false
        };
        let items: Vec<_> = plan.items.iter().map(|item| serde_json::json!({
            "key":item.key, "objective":item.objective, "waiting_reason":item.wait_reason,
        })).collect();
        Ok(serde_json::json!({
            "task_id":root, "expected_version":version, "status":plan.status,
            "leader_task_id":plan.leader_task_id, "leader_attempt_id":plan.leader_attempt_id,
            "proposal_digest":plan.proposal_digest, "demand_delivery":demand_delivery,
            "scope_version":scope.scope_version, "can_release":can_release, "items":items,
        }))
    }

    pub(crate) fn workspace_approve_plan(
        &mut self,
        root: i64,
        request: Approve,
        now: i64,
        principal: &str,
    ) -> Result<Plan, Error> {
        if !is_authoritative(&self.db)? {
            return Err(Error::Forbidden("current workspace member authority is required"));
        }
        let scope = task_scope(&self.db, root)?.ok_or(Error::NotFound)?;
        require_workspace_permission(
            &self.db, principal, "task.read", &scope.workspace_id,
            scope.delivery_project_id.as_deref(), "task", &root.to_string(),
        )?;
        let actor = HumanActor::workspace(principal, "leader", scope.scope_version);
        self.approve_plan(root, request, now, &actor)
    }

    pub(crate) fn approve_plan(
        &mut self,
        root: i64,
        request: Approve,
        now: i64,
        actor: &HumanActor,
    ) -> Result<Plan, Error> {
        if request.expected_version <= 0
            || !evidence::valid_digest(&request.proposal_digest)
            || !valid_text(&request.note, 4_096)
        {
            return Err(Error::BadRequest(
                "approval requires a version, proposal digest and note",
            ));
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        super::task_lifecycle::ensure_dispatch(&tx,root)?;
        let plan = current_plan(&tx, root, request.expected_version)?;
        if request.demand_delivery && actor.is_fixture() {
            return Err(Error::Forbidden(
                "demand delivery requires a scoped project Leader",
            ));
        }
        if plan.leader_attempt_id != request.leader_attempt_id
            || plan.proposal_digest != request.proposal_digest
        {
            return Err(Error::Conflict(
                "approval does not match the frozen proposal",
            ));
        }
        let duty = if is_authoritative(&tx)? {
            let target = release_duty_target(&tx,root,request.demand_delivery)?;
            Some(require_business_duty(&tx,actor.actor_id(),"task.release",&target,now)?)
        } else {
            None
        };
        if plan.status == "accepted" && plan.approval_note.as_deref() == Some(request.note.as_str())
        {
            if super::group_delivery::is_grouped_plan(&tx, root, plan.version)?
                != request.demand_delivery
            {
                return Err(Error::Conflict(
                    "approved plan delivery mode cannot be changed",
                ));
            }
            return Ok(plan);
        }
        if plan.status != "proposed" {
            return Err(Error::Conflict("only a ready proposal can be accepted"));
        }
        let draft = read_draft(
            &tx,
            &self.evidence_dir,
            &plan.project_id,
            plan.leader_task_id,
            plan.leader_attempt_id,
            &plan.proposal_digest,
        )?;
        validate_formal_rule_plan(&tx, root, plan.leader_task_id, plan.version - 1, &draft)?;
        for item in &plan.items {
            let manifest = serde_json::to_string(&item.manifest)?;
            let waiting = item.wait_reason.is_some();
            if !waiting && manifest_contains_withdrawn_asset(&tx, &plan.project_id, &manifest)? {
                return Err(Error::Conflict(
                    "an item requires an asset withdrawn for this project",
                ));
            }
            if !waiting && !catalog_manifest_usable(&tx, &plan.project_id, &item.manifest.assets)? {
                return Err(Error::Conflict(
                    "an item requires a shared asset unavailable to this project",
                ));
            }
            tx.execute(
                "INSERT INTO tasks (project_id, source, external_id, objective, status, created_at, role_id, expectation, manifest)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![plan.project_id, INTERNAL_SOURCE, format!("work-{root}-{}-{}", plan.version, item.key),
                        item.objective, if waiting { "received" } else { "ready" }, now, RoleId::Worker.as_str(),
                        (!waiting).then_some(item.expectation.as_str()), (!waiting).then_some(manifest)],
            )?;
            let child = tx.last_insert_rowid();
            tx.execute(
                "UPDATE leader_plan_items SET worker_task_id = ?1 WHERE task_id = ?2 AND version = ?3 AND item_key = ?4",
                params![child, root, plan.version, item.key],
            )?;
            tx.execute("INSERT INTO task_lifecycle_exclusive_children VALUES(?1,?2,?3)",
                params![child,root,now])?;
            event(
                &tx,
                child,
                None,
                if waiting {
                    "leader_plan_work_waiting"
                } else {
                    "leader_plan_work_released"
                },
                now,
            )?;
        }
        tx.execute(
            "UPDATE leader_plans SET status = 'accepted', approved_at = ?1, approval_note = ?2 WHERE task_id = ?3 AND version = ?4",
            params![now, request.note, root, plan.version],
        )?;
        if request.demand_delivery {
            tx.execute(
                "INSERT INTO demand_deliveries (task_id, plan_version) VALUES (?1, ?2)",
                params![root, plan.version],
            )?;
        }
        event(
            &tx,
            plan.leader_task_id,
            Some(plan.leader_attempt_id),
            "leader_plan_accepted",
            now,
        )?;
        // The Workbench audit refers to the root. A clarification can submit the
        // frozen proposal from an independently numbered follow-up Leader task.
        if duty.is_some() && plan.leader_task_id != root {
            event(&tx, root, None, "workspace_plan_released", now)?;
        }
        actor.record(&tx, root, "plan_approval", now)?;
        if let Some(duty_id) = duty {
            consume_business_duty(&tx,duty_id,now)?;
        }
        let accepted = read_plan(&tx, root, plan.version)?;
        tx.commit()?;
        Ok(accepted)
    }

    pub(crate) fn clarify_plan(
        &mut self,
        root: i64,
        request: Clarify,
        now: i64,
        actor: &HumanActor,
    ) -> Result<(Plan, bool), Error> {
        let decision = &request.decision;
        if request.expected_version <= 0
            || !valid_text(&request.reply_key, 128)
            || request.reply_key.trim() != request.reply_key
            || !valid_text(decision.note(), 4_096)
            || decision
                .basis_reference()
                .is_some_and(|basis| !valid_text(basis, 512))
        {
            return Err(Error::BadRequest(
                "clarification requires a version, stable reply key and valid decision fields",
            ));
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let latest = latest_version(&tx, root)?.ok_or(Error::NotFound)?;
        if request.expected_version > latest {
            return Err(Error::Conflict("plan version has changed"));
        }
        let plan = read_plan(&tx, root, request.expected_version)?;
        if plan.status != "needs_clarification" {
            return Err(Error::Conflict(
                "the current proposal does not require clarification",
            ));
        }
        if let Some(stored) = plan.clarification.as_ref() {
            if stored.reply_key.as_deref() == Some(request.reply_key.as_str())
                && stored.resolver_id.as_deref() == Some(actor.actor_id())
                && stored.kind == decision.kind()
                && stored.note == decision.note()
                && stored.basis_reference.as_deref() == decision.basis_reference()
            {
                return Ok((plan, false));
            }
            return Err(Error::Conflict(
                "this proposal already has a different clarification",
            ));
        }
        if latest != plan.version {
            return Err(Error::Conflict("plan version has changed"));
        }
        if tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM leader_plan_clarifications WHERE project_id = ?1 AND reply_key = ?2)",
            params![plan.project_id, request.reply_key],
            |row| row.get::<_, bool>(0),
        )? {
            return Err(Error::Conflict("this reply key is already bound to a different question"));
        }
        let child = if let Some(basis) = decision.basis_reference() {
            let question = plan
                .question
                .as_deref()
                .ok_or_else(|| Error::Internal("clarification question missing".into()))?;
            let objective = format!(
                "Revise plan {root} version {}. Question: {question}\nHuman-supplied basis reference: {basis}\nSupplementary input: {}",
                plan.version,
                decision.note(),
            );
            tx.execute(
                "INSERT INTO tasks (project_id, source, external_id, objective, status, created_at, role_id)
                 VALUES (?1, ?2, ?3, ?4, 'received', ?5, ?6)",
                params![plan.project_id, INTERNAL_SOURCE, format!("clarify-{root}-{}", plan.version),
                        objective, now, RoleId::Leader.as_str()],
            )?;
            let child = tx.last_insert_rowid();
            if let Some(mut input) = automatic_input(&tx, plan.leader_task_id)? {
                input.expected_version = plan.version;
                input.clarifications.push(PlanningAnswer {
                    question: question.into(),
                    basis_reference: basis.into(),
                    note: decision.note().into(),
                });
                schedule(&tx, child, &input, now)?;
            }
            Some(child)
        } else {
            None
        };
        tx.execute(
            "INSERT INTO leader_plan_clarifications (task_id, version, project_id, reply_key, resolver_id,
                decision, basis_reference, note, followup_leader_task_id, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![root, plan.version, plan.project_id, request.reply_key, actor.actor_id(),
                    decision.kind(), decision.basis_reference(), decision.note(), child, now],
        )?;
        if let Some(child) = child {
            event(&tx, child, None, "leader_plan_clarification_received", now)?;
            actor.record(&tx, root, "plan_clarification", now)?;
        } else {
            event(
                &tx,
                root,
                Some(plan.leader_attempt_id),
                "leader_plan_clarification_declined",
                now,
            )?;
            actor.record(&tx, root, "plan_clarification_declined", now)?;
        }
        let updated = read_plan(&tx, root, plan.version)?;
        tx.commit()?;
        Ok((updated, true))
    }
}

pub(super) fn capture_automatic_proposal(
    tx: &Transaction<'_>,
    evidence_dir: &Path,
    task: i64,
    attempt: i64,
    submitted: &[Evidence],
    now: i64,
) -> Result<(), Error> {
    let Some(input) = automatic_input(tx, task)? else {
        return Ok(());
    };
    let Some(proof) = submitted.first() else {
        return Err(Error::BadRequest(
            "automatic Leader must submit a planning result",
        ));
    };
    let size: i64 = tx.query_row(
        "SELECT size_bytes FROM evidence_uploads WHERE attempt_id = ?1 AND digest = ?2",
        params![attempt, proof.digest],
        |row| row.get(0),
    )?;
    let size =
        usize::try_from(size).map_err(|_| Error::Internal("invalid proposal size".into()))?;
    let raw = evidence::read(evidence_dir, attempt, proof, size)?;
    let value: serde_json::Value = serde_json::from_slice(&raw)
        .map_err(|_| Error::BadRequest("Leader evidence is not a planning result"))?;
    if value["kind"] == "leader_planning_error" {
        let reason = match value["reason"].as_str() {
            Some("planner_unavailable") => "leader_planner_unavailable",
            Some("planner_output_invalid") => "leader_planner_output_invalid",
            Some("formal_rule_target_unsupported") => "formal_rule_target_unsupported",
            _ => return Err(Error::BadRequest("invalid Leader planning failure")),
        };
        tx.execute(
            "UPDATE tasks SET blocked_reason = ?1 WHERE id = ?2",
            params![reason, task],
        )?;
        event(tx, task, Some(attempt), "leader_planning_blocked", now)?;
        return Ok(());
    }
    let next = input
        .expected_version
        .checked_add(1)
        .ok_or(Error::BadRequest("plan version cannot advance"))?;
    record_proposal(
        tx,
        evidence_dir,
        input.root_task_id,
        Propose {
            leader_attempt_id: attempt,
            proposal_digest: proof.digest.clone(),
            expected_version: input.expected_version,
        },
        next,
        now,
    )?;
    Ok(())
}

fn record_proposal(
    tx: &Transaction<'_>,
    evidence_dir: &Path,
    root: i64,
    request: Propose,
    next: i64,
    now: i64,
) -> Result<(Plan, bool), Error> {
    let root_task = get_task(tx, root)?;
    if root_task.role_id != RoleId::Leader.as_str() || root_task.status != "submitted" {
        return Err(Error::Conflict(
            "plan requires a submitted Leader root task",
        ));
    }
    let current = latest_version(tx, root)?.unwrap_or(0);
    if next <= current {
        let known = read_plan(tx, root, next)?;
        if known.leader_attempt_id == request.leader_attempt_id
            && known.proposal_digest == request.proposal_digest
        {
            return Ok((known, false));
        }
    }
    if request.expected_version != current {
        return Err(Error::Conflict("plan version has changed"));
    }
    let leader_task = if current == 0 {
        root
    } else {
        let prior = read_plan(tx, root, current)?;
        match prior.status.as_str() {
            "accepted" => return Err(Error::Conflict("an accepted plan cannot be replaced")),
            "needs_clarification" if prior.clarification_state.as_deref() == Some("declined") => {
                return Err(Error::Conflict(
                    "a declined clarification cannot be reopened",
                ));
            }
            "needs_clarification" => prior.followup_leader_task_id.ok_or(Error::Conflict(
                "the current plan needs an authorized clarification",
            ))?,
            _ => prior.leader_task_id,
        }
    };
    let draft = read_draft(
        tx,
        evidence_dir,
        &root_task.project_id,
        leader_task,
        request.leader_attempt_id,
        &request.proposal_digest,
    )?;
    let status = validate_document(&draft)?;
    validate_formal_rule_plan(tx, root, leader_task, request.expected_version, &draft)?;
    tx.execute(
            "INSERT INTO leader_plans (task_id, version, project_id, leader_task_id, leader_attempt_id, proposal_digest, status, question, created_at, wait_reason)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![root, next, root_task.project_id, leader_task, request.leader_attempt_id, request.proposal_digest,
                    status, draft.question, now, draft.wait_reason.as_ref().map(WaitReason::as_str)],
        )?;
    for (ordinal, item) in draft.items.iter().enumerate() {
        tx.execute(
                "INSERT INTO leader_plan_items (task_id, version, item_key, ordinal, objective, expectation, manifest, item_wait_reason)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![root, next, item.key, ordinal as i64, item.objective, item.expectation,
                        serde_json::to_string(&item.manifest)?, item.wait_reason.as_ref().map(WaitReason::as_str)],
            )?;
    }
    event(
        tx,
        leader_task,
        Some(request.leader_attempt_id),
        "leader_plan_proposed",
        now,
    )?;
    Ok((read_plan(tx, root, next)?, true))
}

fn validate_formal_rule_plan(
    db: &Connection,
    root: i64,
    leader_task: i64,
    expected_plan_version: i64,
    draft: &ProposalDocument,
) -> Result<(), Error> {
    let Some(input) = automatic_input(db, leader_task)? else {
        return Ok(());
    };
    let Some(basis) = input.formal_rule else {
        return Ok(());
    };
    let manifest: String =
        db.query_row("SELECT manifest FROM tasks WHERE id = ?1", [root], |row| {
            row.get(0)
        })?;
    let manifest: crate::model::Manifest = serde_json::from_str(&manifest)?;
    let expected = super::rule_change::planning_basis(db, root, &manifest.digest)?.ok_or(
        Error::Conflict("formal rule proposal has no registered basis"),
    )?;
    if input.root_task_id != root
        || input.expected_version != expected_plan_version
        || serde_json::to_value(&basis)? != serde_json::to_value(expected)?
    {
        return Err(Error::Conflict(
            "formal rule proposal differs from its registered basis",
        ));
    }
    if matches!(draft.disposition, ProposalDisposition::NeedsClarification) {
        return Ok(());
    }
    let [item] = draft.items.as_slice() else {
        return Err(Error::Conflict(
            "a formal rule proposal must cover the authorized case",
        ));
    };
    let assertion = assertion(&basis.new_expectation)
        .map_err(Error::BadRequest)?
        .ok_or(Error::Conflict(
            "formal rule work item has no supported assertion",
        ))?;
    let original = assertion_from_archive(&basis.original_expectation)?;
    let canonical = serde_json::to_string(&assertion)?;
    let digest = evidence::digest(canonical.as_bytes());
    if !original.same_target(&assertion)
        || item.expectation != canonical
        || basis.assertion_sha256.as_deref() != Some(digest.as_str())
        || item.wait_reason.is_some()
        || !item
            .manifest
            .assets
            .iter()
            .any(|asset| asset.id == "refund-web-observer")
        || item.manifest.digest != basis.release_manifest_sha256
    {
        return Err(Error::Conflict(
            "formal rule work item changed its frozen assertion or assets",
        ));
    }
    Ok(())
}

fn assertion_from_archive(raw: &str) -> Result<crate::refund_rule::RefundAssertion, Error> {
    assertion(raw).ok().flatten().ok_or(Error::Conflict(
        "formal rule proposal has no supported archived target",
    ))
}

fn latest_version(db: &Connection, root: i64) -> Result<Option<i64>, Error> {
    Ok(db.query_row(
        "SELECT max(version) FROM leader_plans WHERE task_id = ?1",
        [root],
        |row| row.get(0),
    )?)
}

fn current_plan(tx: &Transaction<'_>, root: i64, expected: i64) -> Result<Plan, Error> {
    let latest = latest_version(tx, root)?.ok_or(Error::NotFound)?;
    if latest != expected {
        return Err(Error::Conflict("plan version has changed"));
    }
    read_plan(tx, root, latest)
}

fn read_plan(db: &Connection, root: i64, version: i64) -> Result<Plan, Error> {
    let mut plan = db.query_row(
        "SELECT p.project_id, p.leader_task_id, p.leader_attempt_id, p.proposal_digest, p.status, p.question,
                p.created_at, p.approved_at, p.approval_note, c.followup_leader_task_id, p.wait_reason,
                c.decision, c.reply_key, c.resolver_id, c.basis_reference, c.note, c.created_at
         FROM leader_plans p LEFT JOIN leader_plan_clarifications c ON p.task_id = c.task_id AND p.version = c.version
         WHERE p.task_id = ?1 AND p.version = ?2",
        params![root, version],
        |row| {
            let status: String = row.get(4)?;
            let reason: Option<String> = row.get(10)?;
            let clarification = if let Some(kind) = row.get::<_, Option<String>>(11)? {
                Some(PlanClarification {
                    kind, reply_key: row.get(12)?, resolver_id: row.get(13)?, basis_reference: row.get(14)?,
                    note: row.get(15)?, created_at: row.get(16)?,
                })
            } else { None };
            let (wait_reason, clarification_state) = if status == "needs_clarification" {
                let state = match clarification.as_ref().map(|decision| decision.kind.as_str()) {
                    Some("decline") => "declined",
                    Some(_) => "supplemented",
                    None => "open",
                };
                (Some(reason.unwrap_or_else(|| "unspecified".into())), Some(state.into()))
            } else { (None, None) };
            Ok(Plan {
                task_id: root, project_id: row.get(0)?, version, leader_task_id: row.get(1)?, leader_attempt_id: row.get(2)?,
                proposal_digest: row.get(3)?, status, question: row.get(5)?, items: Vec::new(),
                created_at: row.get(6)?, approved_at: row.get(7)?, approval_note: row.get(8)?, followup_leader_task_id: row.get(9)?,
                wait_reason, clarification_state, clarification,
            })
        },
    ).optional()?.ok_or(Error::NotFound)?;
    let mut query = db.prepare(
        "SELECT item_key, objective, expectation, manifest, worker_task_id, item_wait_reason FROM leader_plan_items
         WHERE task_id = ?1 AND version = ?2 ORDER BY ordinal",
    )?;
    let mut rows = query.query(params![root, version])?;
    while let Some(row) = rows.next()? {
        let manifest: String = row.get(3)?;
        plan.items.push(PlanItem {
            key: row.get(0)?,
            objective: row.get(1)?,
            expectation: row.get(2)?,
            manifest: serde_json::from_str(&manifest)?,
            worker_task_id: row.get(4)?,
            wait_reason: row.get(5)?,
        });
    }
    Ok(plan)
}

fn read_draft(
    db: &Connection,
    root: &Path,
    project_id: &str,
    task: i64,
    attempt: i64,
    digest: &str,
) -> Result<ProposalDocument, Error> {
    let proof: Option<(String, i64)> = db.query_row(
        "SELECT a.evidence, u.size_bytes FROM attempts a
         JOIN tasks t ON a.task_id = t.id
         JOIN evidence_uploads u ON a.id = u.attempt_id AND u.digest = ?1
         WHERE a.id = ?2 AND t.id = ?3 AND t.project_id = ?4 AND t.status = 'submitted' AND t.role_id = 'test-leader'
           AND a.status = 'submitted' AND a.role_id = 'test-leader' AND a.workspace_id IS NOT NULL AND a.evidence IS NOT NULL",
        params![digest, attempt, task, project_id], |row| Ok((row.get(0)?, row.get(1)?)),
    ).optional()?;
    let Some((evidence_json, size)) = proof else {
        return Err(Error::Conflict(
            "proposal is not from a submitted Leader attempt in this project",
        ));
    };
    let registered: Vec<Evidence> = serde_json::from_str(&evidence_json)?;
    let item = registered
        .iter()
        .find(|item| item.digest == digest)
        .ok_or(Error::Conflict(
            "proposal was not part of the Leader's submission",
        ))?;
    let size =
        usize::try_from(size).map_err(|_| Error::Internal("invalid proposal size".into()))?;
    let raw = evidence::read(root, attempt, item, size)?;
    serde_json::from_slice(&raw)
        .map_err(|_| Error::BadRequest("Leader evidence is not a supported plan document"))
}

fn validate_document(draft: &ProposalDocument) -> Result<&'static str, Error> {
    if matches!(draft.disposition, ProposalDisposition::NeedsClarification) {
        if !draft.items.is_empty()
            || !draft
                .question
                .as_deref()
                .is_some_and(|question| valid_text(question, 4_096))
        {
            return Err(Error::BadRequest(
                "a clarification proposal needs one question and no work items",
            ));
        }
        return Ok("needs_clarification");
    }
    if draft.items.is_empty()
        || draft.items.len() > 32
        || draft.question.is_some()
        || draft.wait_reason.is_some()
    {
        return Err(Error::BadRequest(
            "a ready proposal needs 1 to 32 items and no clarification question",
        ));
    }
    let mut keys = HashSet::new();
    for item in &draft.items {
        if !valid_workspace_id(&item.key)
            || !keys.insert(&item.key)
            || !valid_text(&item.objective, 16_384)
            || !(valid_text(&item.expectation, 16_384)
                || (item.expectation.is_empty() && item.wait_reason.is_some()))
            || item.manifest.assets.len() > 128
        {
            return Err(Error::BadRequest("invalid or duplicate planned work item"));
        }
        let mut assets = HashSet::new();
        if item
            .manifest
            .assets
            .iter()
            .any(|asset| !valid_asset(asset) || !assets.insert(&asset.id))
        {
            return Err(Error::BadRequest("invalid or duplicate planned asset"));
        }
        crate::role_assets::validate_manifest(&item.manifest.assets)?;
        if evidence::digest(&serde_json::to_vec(&item.manifest.assets)?) != item.manifest.digest {
            return Err(Error::BadRequest(
                "one planned manifest has a mismatched asset digest",
            ));
        }
    }
    Ok("proposed")
}

fn manifest_contains_withdrawn_asset(
    tx: &Transaction<'_>,
    project: &str,
    manifest: &str,
) -> Result<bool, Error> {
    Ok(tx.query_row(
        "SELECT EXISTS (SELECT 1 FROM json_each(?1, '$.assets') asset
            JOIN asset_withdrawals w ON w.project_id = ?2
             AND w.asset_id = json_extract(asset.value, '$.id')
             AND w.version = json_extract(asset.value, '$.version')
             AND w.digest = json_extract(asset.value, '$.digest'))",
        params![manifest, project],
        |row| row.get(0),
    )?)
}
