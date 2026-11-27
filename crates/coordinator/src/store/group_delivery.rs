use std::{collections::HashSet, path::Path};

use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde_json::{Value, json};

use super::{Store, event, report, review, valid_text};
use crate::{
    evidence::valid_digest,
    group_delivery_api::{Decision, ItemProgress, Progress},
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
}

impl Store {
    pub(crate) fn demand_progress(&mut self, id: i64) -> Result<Progress, Error> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Deferred)?;
        let demand = demand(&tx, id)?;
        progress(&tx, &self.evidence_dir, &demand)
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
        let current = progress(&tx, &self.evidence_dir, &demand)?;
        if current.state == "done" {
            return Err(Error::Conflict("the demand report is already archived"));
        }
        let mut document = current
            .document
            .ok_or(Error::Conflict("the demand is not ready for acceptance"))?;
        if current.report_digest.as_deref() != Some(decision.report_digest.as_str()) {
            return Err(Error::Conflict("the demand report preview has changed"));
        }
        for review_id in current.returnable_review_ids.iter().copied() {
            review::separate_acceptor(&tx, &review::read_review(&tx, review_id)?, actor)?;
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
                    "required evidence or an unresolved defect blocks demand archive",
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
        return Ok(Progress {
            task_id: demand.id,
            plan_version: demand.version,
            state: "done",
            items,
            report_digest: Some(digest),
            document: Some(document),
            can_archive: false,
            returnable_review_ids: Vec::new(),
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
        result.state = "awaiting_acceptance";
        result.can_archive = items.iter().all(|item| item.progress.state == "approved");
        result.report_digest = Some(report::identity(&draft)?);
        result.document = Some(draft);
    }
    result.items = items.into_iter().map(|item| item.progress).collect();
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
    };
    let mut seen = HashSet::new();
    let mut unresolved_defect = false;
    let mut unresolved_impact = false;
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
        unresolved_defect |= (failed_approved && defects.is_empty())
            || defects
                .iter()
                .any(|item| !matches!(item["status"].as_str(), Some("closed" | "legacy_handoff")));
        unresolved_impact |= defects.iter().any(|item| {
            item["status"] == "closed"
                && !matches!(item["fix_impact"].as_str(), Some("passed" | "no_neighbors"))
        });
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
        let proof_valid = match review::validate_review_proofs(tx, evidence_dir, &leaf, auditor) {
            Ok(()) => true,
            Err(Error::Conflict(_) | Error::BadRequest(_) | Error::NotFound) => false,
            Err(error) => return Err(error),
        };
        result.progress.state = if !proof_valid {
            "proof_unavailable"
        } else if unresolved_defect {
            "defect_open"
        } else if unresolved_impact {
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
        history.push(json!({ "id":defect, "external_id":row.get::<_, String>(1)?,
            "source_task_id":worker, "status":status, "handoff":handoff, "fix_impact":impact,
            "fix_impact_assessment":assessment }));
    }
    Ok(history)
}
