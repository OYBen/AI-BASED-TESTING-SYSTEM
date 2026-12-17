use std::{collections::HashSet, path::Path};

use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde_json::{Value, json};

use super::{
    Store, event, report, review, valid_text,
    workspace_auth::require_workspace_permission,
    workspace_business_duties::{BusinessDutyTarget, consume_business_duty, require_business_duty},
    workspace_memberships::is_authoritative,
    workspace_scope::task_scope,
};
use crate::{
    evidence::valid_digest,
    group_delivery_api::{
        AcceptanceBlocker, Decision, DefectProgress, FixImpact, FixVerification, ItemProgress,
        Progress,
    },
    human_api::HumanActor,
    model::Error,
    review_api::Review,
};

struct Demand {
    id: i64,
    version: i64,
    project: String,
    source: String,
    external_id: String,
}

struct PlanItem {
    key: String,
    worker: i64,
    waiting: Option<String>,
}

struct ReviewedItem {
    progress: ItemProgress,
    leaf: Option<Review>,
    defects: Vec<Value>,
    blockers: Vec<AcceptanceBlocker>,
}

impl ReviewedItem {
    fn block(&mut self, code: &'static str, defect_id: Option<i64>, status: Option<String>) {
        self.blockers.push(AcceptanceBlocker {
            item_key: self.progress.item_key.clone(),
            task_id: self.progress.current_task_id,
            review_id: self.progress.review_id,
            code,
            defect_id,
            status,
        });
    }
}

fn group_binding(current: &Progress) -> Result<BusinessDutyTarget, Error> {
    let report_digest = current
        .report_digest
        .as_deref()
        .filter(|digest| valid_digest(digest))
        .filter(|_| current.document.is_some() && current.state != "done")
        .ok_or(Error::Conflict("整单验收报告尚未生成或已经归档"))?;
    Ok(BusinessDutyTarget {
        task_id: current.task_id,
        object_kind: "demand_acceptance_report",
        object_id: current.task_id,
        binding_digest: crate::evidence::digest(&serde_json::to_vec(&json!({
            "task":current.task_id,"plan_version":current.plan_version,"report_digest":report_digest,
        }))?),
    })
}

pub(super) fn require_group_scope(db: &Connection, current: &Progress) -> Result<i64, Error> {
    let base = task_scope(db, current.task_id)?.ok_or(Error::NotFound)?;
    for item in &current.items {
        for task in [item.source_task_id, item.current_task_id] {
            let item_scope = task_scope(db, task)?.ok_or(Error::NotFound)?;
            if item_scope.workspace_id != base.workspace_id
                || item_scope.delivery_project_id != base.delivery_project_id
            {
                return Err(Error::Conflict("分支已离开整单验收作用域"));
            }
        }
    }
    Ok(base.scope_version)
}

pub(super) fn demand_acceptance_duty_target(
    db: &Transaction<'_>,
    evidence_root: &Path,
    task: i64,
) -> Result<BusinessDutyTarget, Error> {
    let demand = demand(db, task)?;
    let current = progress(db, evidence_root, &demand)?;
    require_group_scope(db, &current)?;
    group_binding(&current)
}

impl Store {
    pub(crate) fn demand_progress(&self, id: i64) -> Result<Progress, Error> {
        let tx = self.db.unchecked_transaction()?;
        let demand = demand(&tx, id)?;
        progress(&tx, &self.evidence_dir, &demand)
    }

    pub(crate) fn workspace_demand_preview(
        &self, task: i64, principal: &str, now: i64,
    ) -> Result<Value, Error> {
        let tx=self.db.unchecked_transaction()?;
        let scope=task_scope(&tx,task)?.ok_or(Error::NotFound)?;
        let project=scope.delivery_project_id.as_deref();
        let object=task.to_string();
        let can_read=|target: i64, action: &str| require_workspace_permission(
            &tx,principal,action,&scope.workspace_id,project,"task",&target.to_string(),
        ).is_ok();
        require_workspace_permission(&tx,principal,"task.read",&scope.workspace_id,project,"task",&object)?;
        let demand=demand(&tx,task)?;
        let mut current=progress(&tx,&self.evidence_dir,&demand)?;
        require_group_scope(&tx,&current)?;
        let scope_limited=current.items.iter().any(|item| !can_read(item.current_task_id,"task.read")
            || !can_read(item.source_task_id,"task.read"));
        let can_decide=!scope_limited && if is_authoritative(&tx)? {
            group_binding(&current).and_then(|target|
                require_business_duty(&tx,principal,"task.accept",&target,now)).is_ok()
        } else {
            can_read(task,"task.accept")
        };
        let can_read_archive=current.state=="done" && !scope_limited
            && (can_read(task,"workspace.report.archived.read") || can_read(task,"report_snapshot.read"));
        let quality=current.document.as_ref().and_then(|d|d["business_outcome"].as_str()).map(str::to_owned);
        let unverified_scope=current.document.as_ref().and_then(|d|d["unverified_scope"].as_array())
            .map(|values|values.iter().filter_map(Value::as_str).map(str::to_owned).collect::<Vec<_>>());
        if scope_limited {
            current.items.retain(|item|can_read(item.current_task_id,"task.read") && can_read(item.source_task_id,"task.read"));
            current.blockers.retain(|entry|current.items.iter().any(|item|item.item_key==entry.item_key));
            current.defect_progress.retain(|entry|current.items.iter().any(|item|item.item_key==entry.item_key));
        }
        if scope_limited {
            current.returnable_review_ids.retain(|id|current.items.iter().any(|item|item.review_id==Some(*id)));
        }
        let mut item_summaries=Vec::with_capacity(current.items.len());
        for item in &current.items {
            let info=if let Some(id)=item.review_id {
                let leaf=review::read_review(&tx,id)?;
                if leaf.source_task_id!=item.current_task_id {
                    return Err(Error::Conflict("分支报告和工作项不匹配"));
                }
                review::workbench_review_summary(&tx,&self.evidence_dir,principal,&leaf)?
            } else {
                let task=super::get_task(&tx,item.current_task_id)?;
                json!({"task_id":task.id,"objective":task.objective})
            };
            item_summaries.push(json!({"item_key":item.item_key,"report":info}));
        }
        if !can_decide && !can_read_archive { current.document=None; }
        if scope_limited {current.report_digest=None;}
        let task=super::get_task(&tx,task)?;
        Ok(json!({"progress":current,"can_decide":can_decide,
            "summary":{"objective":task.objective,"workspace_id":scope.workspace_id,"project_id":project,
                "scope_version":scope.scope_version,"quality":if scope_limited {None}else{quality},
                "unverified_scope":if scope_limited {None}else{unverified_scope},"items":item_summaries,"scope_limited":scope_limited}}))
    }

    pub(crate) fn workspace_demand_decide(
        &mut self,
        task: i64,
        decision: &Decision,
        now: i64,
        principal: &str,
    ) -> Result<Progress, Error> {
        let action = if is_authoritative(&self.db)? {
            "task.read"
        } else {
            "task.accept"
        };
        let actor = self.direct_actor(task, principal, action, "acceptor")?;
        self.decide_demand_delivery(task, decision, now, &actor)
    }

    pub(crate) fn decide_demand_delivery(
        &mut self,
        id: i64,
        decision: &Decision,
        now: i64,
        actor: &HumanActor,
    ) -> Result<Progress, Error> {
        let (kind, note, returned) = decision.disposition.data();
        if actor.is_fixture() {
            return Err(Error::Forbidden(
                "demand delivery requires a scoped project Acceptor",
            ));
        }
        if decision.expected_plan_version <= 0
            || !valid_digest(&decision.report_digest)
            || !valid_text(note, 4_096)
        {
            return Err(Error::BadRequest(
                "a demand plan version, report digest and note are required",
            ));
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let demand = demand(&tx, id)?;
        if demand.version != decision.expected_plan_version {
            return Err(Error::Conflict("the demand plan version has changed"));
        }
        let prior: Option<(String, String, String, Option<i64>)> = tx
            .query_row(
                "SELECT decision, note, actor_id, returned_review_id FROM demand_delivery_decisions
             WHERE task_id = ?1 AND plan_version = ?2 AND report_digest = ?3",
                params![id, demand.version, decision.report_digest],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .optional()?;
        if let Some((prior_kind, prior_note, prior_actor, prior_returned)) = prior {
            if prior_kind == kind
                && prior_note == note
                && prior_actor == actor.actor_id()
                && prior_returned == returned
            {
                return progress(&tx, &self.evidence_dir, &demand);
            }
            return Err(Error::Conflict(
                "this demand preview already has a different decision",
            ));
        }
        super::task_lifecycle::ensure_dispatch(&tx,id)?;
        let current = progress(&tx, &self.evidence_dir, &demand)?;
        if current.state == "done" {
            return Err(Error::Conflict("the demand report is already archived"));
        }
        let duty = if let Some(scope_version) = actor.workspace_scope_version()
            && is_authoritative(&tx)?
        {
            if scope_version != require_group_scope(&tx, &current)? {
                return Err(Error::Conflict("整单范围已变化"));
            }
            Some(require_business_duty(
                &tx,
                actor.actor_id(),
                "task.accept",
                &group_binding(&current)?,
                now,
            )?)
        } else {
            None
        };
        let mut document = current
            .document
            .ok_or(Error::Conflict("the demand is not ready for acceptance"))?;
        if current.report_digest.as_deref() != Some(decision.report_digest.as_str()) {
            return Err(Error::Conflict("the demand report preview has changed"));
        }
        for review_id in current.returnable_review_ids.iter().copied() {
            review::separate_acceptor(&tx, &review::read_review(&tx, review_id)?, actor)?;
        }
        if let Some(id) = duty {
            consume_business_duty(&tx, id, now)?;
        }
        let outbox = if let Some(review_id) = returned {
            if !current.returnable_review_ids.contains(&review_id) {
                return Err(Error::Conflict(
                    "the returned review is outside this approved demand preview",
                ));
            }
            let leaf = review::read_review(&tx, review_id)?;
            tx.execute(
                "UPDATE reviews SET status = 'rework_requested' WHERE id = ?1",
                [review_id],
            )?;
            event(
                &tx,
                leaf.source_task_id,
                Some(leaf.source_attempt_id),
                "demand_review_returned",
                now,
            )?;
            actor.record(&tx, leaf.source_task_id, "demand_review_return", now)?;
            event(&tx, id, None, "demand_acceptance_returned", now)?;
            actor.record(&tx, id, "demand_acceptance_return", now)?;
            None
        } else {
            if !current.can_archive {
                return Err(Error::Conflict(
                    "the demand report has unresolved acceptance blockers",
                ));
            }
            event(&tx, id, None, "group_report_ready", now)?;
            let outbox = tx.last_insert_rowid();
            actor.record(&tx, id, "demand_acceptance_archive", now)?;
            tx.execute("INSERT INTO outbox (id) VALUES (?1)", [outbox])?;
            let fields = document
                .as_object_mut()
                .ok_or_else(|| Error::Internal("invalid demand report draft".into()))?;
            fields.extend([
                ("outbox_event_id".into(), json!(outbox)),
                ("report_digest".into(), json!(decision.report_digest)),
                ("acceptance_version".into(), json!(demand.version)),
                ("acceptance_note".into(), json!(note)),
                ("acceptor_id".into(), json!(actor.actor_id())),
                ("accepted_at".into(), json!(now)),
            ]);
            Some(outbox)
        };
        tx.execute(
            "INSERT INTO demand_delivery_decisions (task_id, plan_version, report_digest, decision, note, actor_id,
                returned_review_id, outbox_event_id, document, decided_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![id, demand.version, decision.report_digest, kind, note, actor.actor_id(),
                returned, outbox, serde_json::to_string(&document)?, now],
        )?;
        let result = progress(&tx, &self.evidence_dir, &demand)?;
        tx.commit()?;
        Ok(result)
    }
}

pub(super) fn is_grouped_plan(db: &Connection, task: i64, version: i64) -> Result<bool, Error> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM demand_deliveries WHERE task_id = ?1 AND plan_version = ?2)",
        params![task, version],
        |row| row.get(0),
    )?)
}

pub(super) fn is_grouped_worker(db: &Connection, worker: i64) -> Result<bool, Error> {
    Ok(db.query_row(
        "WITH RECURSIVE ancestry(id) AS (
             SELECT ?1 UNION SELECT r.source_task_id FROM reviews r JOIN ancestry a ON r.rework_task_id = a.id
         )
         SELECT EXISTS (
            SELECT 1 FROM ancestry a JOIN leader_plan_items i ON i.worker_task_id = a.id
            JOIN demand_deliveries d ON d.task_id = i.task_id AND d.plan_version = i.version
         )",
        [worker],
        |row| row.get(0),
    )?)
}

fn demand(db: &Connection, id: i64) -> Result<Demand, Error> {
    db.query_row(
        "SELECT d.task_id, d.plan_version, t.project_id, t.source, t.external_id
         FROM demand_deliveries d JOIN tasks t ON t.id = d.task_id
         JOIN leader_plans p ON p.task_id = d.task_id AND p.version = d.plan_version AND p.status = 'accepted'
         WHERE d.task_id = ?1 ORDER BY d.plan_version DESC LIMIT 1",
        [id],
        |row| Ok(Demand { id: row.get(0)?, version: row.get(1)?, project: row.get(2)?,
            source: row.get(3)?, external_id: row.get(4)? }),
    ).optional()?.ok_or(Error::NotFound)
}

fn progress(tx: &Transaction<'_>, evidence_dir: &Path, demand: &Demand) -> Result<Progress, Error> {
    let archive: Option<(String, String)> = tx
        .query_row(
            "SELECT report_digest, document FROM demand_delivery_decisions
         WHERE task_id = ?1 AND plan_version = ?2 AND decision = 'archive'",
            params![demand.id, demand.version],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    if let Some((digest, stored)) = archive {
        let document: Value = serde_json::from_str(&stored)?;
        let items = serde_json::from_value(document["items"].clone())?;
        let mut defect_progress = Vec::new();
        if let Some(rows) = document["items"].as_array() {
            for row in rows {
                if let (Some(key), Some(defects)) =
                    (row["item_key"].as_str(), row["defects"].as_array())
                {
                    for defect in defects {
                        defect_progress.push(fix_progress(key, defect)?);
                    }
                }
            }
        }
        return Ok(Progress {
            task_id: demand.id,
            plan_version: demand.version,
            state: "done",
            items,
            report_digest: Some(digest),
            document: Some(document),
            can_archive: false,
            returnable_review_ids: Vec::new(),
            blockers: Vec::new(),
            defect_progress,
        });
    }
    let items = required_items(tx, demand)?
        .into_iter()
        .map(|item| inspect_item(tx, evidence_dir, demand, item))
        .collect::<Result<Vec<_>, _>>()?;
    let all_reviewed = !items.is_empty() && items.iter().all(|item| item.leaf.is_some());
    let mut result = Progress {
        task_id: demand.id,
        plan_version: demand.version,
        state: "in_progress",
        report_digest: None,
        document: None,
        can_archive: false,
        returnable_review_ids: Vec::new(),
        blockers: Vec::new(),
        defect_progress: Vec::new(),
        items: Vec::with_capacity(items.len()),
    };
    if all_reviewed {
        let mut drafts = Vec::with_capacity(items.len());
        let mut failed = false;
        for item in &items {
            let leaf = item
                .leaf
                .as_ref()
                .ok_or_else(|| Error::Internal("missing grouped review".into()))?;
            let mut draft = report::draft(tx, leaf)?;
            let (objective, expectation): (String, String) = tx.query_row(
                "SELECT objective, expectation FROM tasks WHERE id = ?1 AND project_id = ?2",
                params![leaf.source_task_id, demand.project],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?;
            draft["worker"]["objective"] = json!(objective);
            draft["worker"]["expectation"] = json!(expectation);
            failed |= leaf.source_outcome == "failed";
            let mut row = serde_json::to_value(&item.progress)?;
            row["review"] = draft;
            row["defects"] = json!(item.defects);
            drafts.push(row);
            result.returnable_review_ids.push(leaf.id);
        }
        let draft = json!({
            "schema_version":2, "report_type":"group_demand",
            "report_id":demand.id, "project_id":demand.project,
            "source_task_id":demand.id, "source":demand.source, "source_external_id":demand.external_id,
            "plan_version":demand.version, "business_outcome":if failed { "failed" } else { "passed" },
            "items":drafts,
        });
        result.can_archive = items.iter().all(|item| item.progress.state == "approved");
        result.state = if result.can_archive {
            "awaiting_acceptance"
        } else {
            "acceptance_blocked"
        };
        result.report_digest = Some(report::identity(&draft)?);
        result.document = Some(draft);
    }
    for item in items {
        for defect in &item.defects {
            result
                .defect_progress
                .push(fix_progress(&item.progress.item_key, defect)?);
        }
        result.blockers.extend(item.blockers);
        result.items.push(item.progress);
    }
    Ok(result)
}

fn required_items(db: &Connection, demand: &Demand) -> Result<Vec<PlanItem>, Error> {
    let mut statement = db.prepare(
        "SELECT i.item_key, i.worker_task_id,
                CASE WHEN wr.task_id IS NULL THEN i.item_wait_reason ELSE NULL END
         FROM leader_plan_items i LEFT JOIN plan_item_wait_releases wr ON i.worker_task_id = wr.task_id
         WHERE i.task_id = ?1 AND i.version = ?2 ORDER BY i.ordinal",
    )?;
    let rows = statement.query_map(params![demand.id, demand.version], |row| {
        Ok(PlanItem {
            key: row.get(0)?,
            worker: row.get(1)?,
            waiting: row.get(2)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn inspect_item(
    tx: &Transaction<'_>,
    evidence_dir: &Path,
    demand: &Demand,
    item: PlanItem,
) -> Result<ReviewedItem, Error> {
    let mut result = ReviewedItem {
        progress: ItemProgress {
            item_key: item.key,
            source_task_id: item.worker,
            current_task_id: item.worker,
            state: "in_progress".into(),
            waiting_reason: item.waiting,
            review_id: None,
        },
        leaf: None,
        defects: Vec::new(),
        blockers: Vec::new(),
    };
    let mut seen = HashSet::new();
    loop {
        let worker = result.progress.current_task_id;
        if !seen.insert(worker) {
            return Err(Error::Internal("cycle in demand rework lineage".into()));
        }
        let task = super::get_task(tx, worker)?;
        if task.project_id != demand.project || task.role_id != "test-worker" {
            return Err(Error::Internal(
                "group work item does not belong to its demand project or role".into(),
            ));
        }
        if result.progress.waiting_reason.is_some() {
            result.progress.state = "waiting".into();
            return Ok(result);
        }
        if task.status != "submitted" {
            return Ok(result);
        }
        let review_id = tx
            .query_row(
                "SELECT r.id FROM reviews r
             WHERE r.source_task_id = ?1 AND r.project_id = ?2
             AND r.source_attempt_id = (SELECT a.id FROM attempts a WHERE a.task_id = ?1
                AND a.status = 'submitted' ORDER BY a.generation DESC LIMIT 1)",
                params![worker, demand.project],
                |row| row.get(0),
            )
            .optional()?;
        let Some(review_id) = review_id else {
            result.progress.state = "awaiting_review".into();
            return Ok(result);
        };
        result.progress.review_id = Some(review_id);
        let leaf = review::read_review(tx, review_id)?;
        let defects = defect_history(tx, evidence_dir, worker, &demand.project)?;
        let failed_approved =
            leaf.decision.as_deref() == Some("approve") && leaf.source_outcome == "failed";
        if failed_approved && defects.is_empty() {
            result.block("defect_missing", None, None);
        }
        for defect in &defects {
            let id = defect["id"].as_i64();
            let status = defect["status"].as_str();
            let impact = defect["fix_impact"].as_str();
            if !matches!(status, Some("closed" | "legacy_handoff")) {
                result.block("defect_unresolved", id, status.map(str::to_owned));
            }
            if status == Some("closed") && !matches!(impact, Some("passed" | "no_neighbors")) {
                result.block("fix_impact_pending", id, impact.map(str::to_owned));
            }
        }
        result.defects.extend(defects);
        if leaf.status == "rework_requested" {
            if let Some(rework) = leaf.rework_task_id {
                result.progress.current_task_id = rework;
                result.progress.review_id = None;
                continue;
            }
            result.progress.state = "rework_requested".into();
            return Ok(result);
        }
        if !matches!(leaf.status.as_str(), "awaiting_acceptance" | "archived")
            || leaf.decision.as_deref() != Some("approve")
        {
            result.progress.state = "awaiting_review".into();
            return Ok(result);
        }
        let auditor = leaf.auditor_attempt_id.ok_or_else(|| {
            Error::Internal("approved group member has no Auditor attempt".into())
        })?;
        let proof_problem = match review::validate_review_proofs(tx, evidence_dir, &leaf, auditor) {
            Ok(()) => None,
            Err(Error::Conflict(reason) | Error::BadRequest(reason)) => Some(reason),
            Err(Error::NotFound) => Some("registered evidence was not found"),
            Err(error) => return Err(error),
        };
        result.progress.state = if let Some(reason) = proof_problem {
            result.block("proof_unavailable", None, Some(reason.into()));
            "proof_unavailable"
        } else if result
            .blockers
            .iter()
            .any(|blocker| matches!(blocker.code, "defect_missing" | "defect_unresolved"))
        {
            "defect_open"
        } else if !result.blockers.is_empty() {
            "fix_impact_pending"
        } else {
            "approved"
        }
        .into();
        result.leaf = Some(leaf);
        return Ok(result);
    }
}

fn defect_history(
    db: &Connection,
    evidence_dir: &Path,
    worker: i64,
    project: &str,
) -> Result<Vec<Value>, Error> {
    let mut statement = db.prepare(
        "SELECT d.id, d.external_id, d.status, h.release_version, h.recipient, h.due_at, h.reason
         FROM product_defects d LEFT JOIN defect_handoffs h ON d.id = h.defect_id
         WHERE d.source_task_id = ?1 AND d.project_id = ?2 ORDER BY d.id",
    )?;
    let mut rows = statement.query(params![worker, project])?;
    let mut history = Vec::new();
    while let Some(row) = rows.next()? {
        let version: Option<String> = row.get(3)?;
        let handoff = match version {
            Some(version) => {
                json!({ "release_version":version, "recipient":row.get::<_, String>(4)?,
                "due_at":row.get::<_, i64>(5)?, "reason":row.get::<_, String>(6)? })
            }
            None => Value::Null,
        };
        let defect: i64 = row.get(0)?;
        let status: String = row.get(2)?;
        let (impact, assessment) = if status == "closed" {
            let (state, assessment) = super::fix_impact::completion(db, evidence_dir, defect)?;
            (Some(state), assessment)
        } else {
            (None, None)
        };
        let mut snapshot = json!({ "id":defect, "external_id":row.get::<_, String>(1)?,
            "source_task_id":worker, "status":status, "handoff":handoff, "fix_impact":impact,
            "fix_impact_assessment":assessment });
        if let Some(verification) = latest_verification(db, defect)? {
            snapshot["fix_verification"] = serde_json::to_value(verification)?;
        }
        history.push(snapshot);
    }
    Ok(history)
}

fn latest_verification(db: &Connection, defect_id: i64) -> Result<Option<FixVerification>, Error> {
    Ok(db
        .query_row(
            "SELECT id, target_build_id, verification_task_id, verification_attempt_id, outcome
         FROM defect_builds WHERE defect_id = ?1 ORDER BY id DESC LIMIT 1",
            [defect_id],
            |row| {
                Ok(FixVerification {
                    build_id: row.get(0)?,
                    target_build_id: row.get(1)?,
                    task_id: row.get(2)?,
                    attempt_id: row.get(3)?,
                    outcome: row.get(4)?,
                })
            },
        )
        .optional()?)
}

fn fix_progress(item_key: &str, defect: &Value) -> Result<DefectProgress, Error> {
    Ok(DefectProgress {
        item_key: item_key.into(),
        defect_id: serde_json::from_value(defect["id"].clone())?,
        external_id: serde_json::from_value(defect["external_id"].clone())?,
        source_task_id: serde_json::from_value(defect["source_task_id"].clone())?,
        status: serde_json::from_value(defect["status"].clone())?,
        fix_verification: serde_json::from_value(defect["fix_verification"].clone())?,
        fix_impact: defect["fix_impact"].as_str().map(|state| FixImpact {
            state: state.into(),
            assessment_build_id: defect["fix_impact_assessment"]["build_id"].as_i64(),
        }),
    })
}
