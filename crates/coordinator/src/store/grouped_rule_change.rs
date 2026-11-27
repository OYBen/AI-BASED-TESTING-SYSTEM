use serde_json::Value;

use crate::{
    evidence::valid_digest,
    rule_change_api::{CreateGroupedRuleChange, GroupedRuleChange},
};

use super::super::group_repeat::{self, FrozenArchive};
use super::{
    Connection, CreateRuleChange, Error, HumanActor, OptionalExtension, Row, Store,
    TransactionBehavior, insert_linked_task, params, read_change, record_registration,
    require_changed_expectation, require_identical_terms, valid_text, validate_terms,
};

const SELECT_CHANGE: &str =
    "SELECT c.source_review_id, c.source_task_id, c.source_attempt_id, c.change_key, c.new_basis_version,
            c.new_basis_reference, c.original_expectation, c.new_expectation, c.reason,
            c.authorized_by, c.authorized_at, c.new_task_id, child.status,
            d.task_id, d.plan_version, d.report_digest, c.item_key
     FROM grouped_formal_rule_changes c JOIN demand_delivery_decisions d ON d.id = c.source_decision_id
     JOIN tasks root ON root.id = d.task_id
     JOIN tasks child ON child.id = c.new_task_id AND child.project_id = root.project_id";

impl Store {
    pub(crate) fn create_grouped_rule_change(
        &mut self,
        demand: i64,
        input: CreateGroupedRuleChange,
        now: i64,
        actor: &HumanActor,
    ) -> Result<(GroupedRuleChange, bool), Error> {
        if actor.is_fixture() {
            return Err(Error::Forbidden(
                "grouped rule changes require a scoped project Leader",
            ));
        }
        if input.expected_plan_version <= 0
            || !valid_digest(&input.report_digest)
            || !valid_text(&input.item_key, 128)
        {
            return Err(Error::BadRequest(
                "an archived demand plan version, digest and affected item key are required",
            ));
        }
        let terms = CreateRuleChange {
            change_key: input.change_key,
            new_basis_version: input.new_basis_version,
            new_basis_reference: input.new_basis_reference,
            new_expectation: input.new_expectation,
            reason: input.reason,
        };
        validate_terms(&terms)?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let archive = group_repeat::archive(&tx, demand, &input.report_digest)?;
        if archive.plan_version != input.expected_plan_version {
            return Err(Error::Conflict(
                "archived demand plan version does not match",
            ));
        }
        let existing = tx.query_row(
            &format!("{SELECT_CHANGE}
              WHERE d.id = ?1 AND (c.change_key = ?2 OR (c.item_key = ?3 AND c.new_basis_version = ?4))
              ORDER BY c.change_key = ?2 DESC LIMIT 1"),
            params![archive.decision_id, terms.change_key, input.item_key, terms.new_basis_version],
            read_grouped_change,
        ).optional()?;
        if let Some(existing) = existing {
            if existing.item_key != input.item_key {
                return Err(Error::Conflict(
                    "formal rule change key is already bound to a different item",
                ));
            }
            require_identical_terms(&terms, &existing.change, actor)?;
            return Ok((existing, false));
        }
        let (review, worker, attempt, original) =
            archived_item_basis(&tx, &archive, &input.item_key)?;
        require_changed_expectation(&original, &terms.new_expectation)?;
        let task = insert_linked_task(
            &tx,
            &archive.project_id,
            &format!("group:{}:{}", archive.decision_id, terms.change_key),
            &format!(
                "archived demand {demand}, plan {}, item {}",
                archive.plan_version, input.item_key
            ),
            &terms,
            now,
        )?;
        tx.execute(
            "INSERT INTO grouped_formal_rule_changes (
                source_decision_id, item_key, source_review_id, source_task_id, source_attempt_id, change_key,
                new_basis_version, new_basis_reference, original_expectation, new_expectation, reason, new_task_id,
                authorized_by, authorized_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
            params![archive.decision_id, input.item_key, review, worker, attempt, terms.change_key,
                    terms.new_basis_version, terms.new_basis_reference, original, terms.new_expectation,
                    terms.reason, task, actor.actor_id(), now],
        )?;
        record_registration(&tx, task, actor, now)?;
        let change = tx.query_row(
            &format!("{SELECT_CHANGE} WHERE c.new_task_id = ?1"),
            [task],
            read_grouped_change,
        )?;
        tx.commit()?;
        Ok((change, true))
    }

    pub(crate) fn grouped_rule_changes(
        &self,
        demand: i64,
    ) -> Result<Vec<GroupedRuleChange>, Error> {
        let mut query = self.db.prepare(&format!(
            "{SELECT_CHANGE} WHERE d.task_id = ?1 ORDER BY c.new_task_id"
        ))?;
        let rows = query.query_map([demand], read_grouped_change)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
}

fn archived_item_basis(
    db: &Connection,
    archive: &FrozenArchive,
    key: &str,
) -> Result<(i64, i64, i64, String), Error> {
    let inconsistent =
        || Error::Conflict("archived group item lacks its exact submitted Worker and rule binding");
    let items = archive.document["items"]
        .as_array()
        .ok_or_else(inconsistent)?;
    let mut matching = items
        .iter()
        .filter(|item| item["item_key"].as_str() == Some(key));
    let item = matching.next().ok_or(Error::NotFound)?;
    if matching.next().is_some() || item["state"].as_str() != Some("approved") {
        return Err(inconsistent());
    }
    let review = item["review_id"].as_i64().ok_or_else(inconsistent)?;
    let planned_worker = item["source_task_id"].as_i64().ok_or_else(inconsistent)?;
    let worker = item["current_task_id"].as_i64().ok_or_else(inconsistent)?;
    let report = &item["review"];
    let execution = &report["worker"];
    let attempt = execution["attempt_id"].as_i64().ok_or_else(inconsistent)?;
    if report["report_id"].as_i64() != Some(review)
        || report["source_task_id"].as_i64() != Some(worker)
        || report["project_id"].as_str() != Some(archive.project_id.as_str())
        || execution["task_id"].as_i64() != Some(worker)
        || execution["role_id"].as_str() != Some("test-worker")
        || !group_repeat::same_branch(db, &archive.project_id, worker, planned_worker)?
    {
        return Err(inconsistent());
    }
    let (current, manifest, evidence, outcome, workspace, prior): (String, String, String, String, String, String) =
        db.query_row(
            "SELECT t.expectation, a.manifest, a.evidence, a.outcome, a.workspace_id, i.expectation
             FROM tasks t JOIN attempts a ON a.task_id = t.id AND a.id = ?2
             JOIN reviews r ON r.source_task_id = t.id AND r.source_attempt_id = a.id AND r.id = ?3
             JOIN leader_plan_items i ON i.task_id = ?4 AND i.version = ?5 AND i.item_key = ?6 AND i.worker_task_id = ?7
             JOIN leader_plans p ON p.task_id = i.task_id AND p.version = i.version
             WHERE t.id = ?1 AND t.project_id = ?8 AND r.project_id = t.project_id AND r.decision = 'approve'
               AND p.project_id = t.project_id AND p.status = 'accepted'
               AND t.role_id = 'test-worker' AND t.status = 'submitted'
               AND a.role_id = 'test-worker' AND a.status = 'submitted'
               AND t.expectation IS NOT NULL AND a.manifest IS NOT NULL AND a.evidence IS NOT NULL
               AND a.outcome IS NOT NULL AND a.workspace_id IS NOT NULL",
            params![worker, attempt, review, archive.demand_task_id, archive.plan_version, key, planned_worker, archive.project_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?)),
        ).optional()?.ok_or_else(inconsistent)?;
    if execution["manifest"] != serde_json::from_str::<Value>(&manifest)?
        || execution["evidence"] != serde_json::from_str::<Value>(&evidence)?
        || execution["outcome"].as_str() != Some(outcome.as_str())
        || execution["workspace_id"].as_str() != Some(workspace.as_str())
        || !valid_text(&current, 16_384)
    {
        return Err(inconsistent());
    }
    match execution.get("expectation") {
        Some(value) if value.as_str() == Some(current.as_str()) => {}
        // Early v2 archives supply the Worker identity but omit its expectation.
        // The accepted original plan can supply the exact immutable direct Worker rule.
        None if worker == planned_worker && prior == current => {}
        _ => return Err(inconsistent()),
    }
    Ok((review, worker, attempt, current))
}

fn read_grouped_change(row: &Row<'_>) -> rusqlite::Result<GroupedRuleChange> {
    Ok(GroupedRuleChange {
        source_demand_task_id: row.get(13)?,
        source_plan_version: row.get(14)?,
        source_report_digest: row.get(15)?,
        item_key: row.get(16)?,
        change: read_change(row)?,
    })
}
