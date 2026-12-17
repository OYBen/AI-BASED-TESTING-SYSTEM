use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::{Value, json};

use super::Store;
use crate::{
    evidence,
    model::Error,
    review_api::{AcceptanceResolution, Review},
};

pub(super) const ACCEPTANCE_VERSION: i64 = 1;

impl Store {
    pub(crate) fn report_snapshot(&self, review_id: i64) -> Result<Value, Error> {
        let document = self
            .db
            .query_row(
                "SELECT document FROM report_snapshots WHERE review_id = ?1",
                [review_id],
                |row| row.get::<_, String>(0),
            )
            .optional()?
            .ok_or(Error::NotFound)?;
        Ok(serde_json::from_str(&document)?)
    }

    pub(crate) fn delivery_report(
        &self,
        event_id: i64,
        delivery_id: i64,
        generation: i64,
        now: i64,
    ) -> Result<Value, Error> {
        let document = self
            .db
            .query_row(
                "SELECT snapshots.document FROM outbox_deliveries d
             JOIN (SELECT outbox_event_id, document FROM report_snapshots
                 UNION ALL SELECT outbox_event_id, document FROM demand_delivery_decisions WHERE decision = 'archive'
             ) snapshots ON snapshots.outbox_event_id = d.event_id
             WHERE d.event_id = ?1 AND d.id = ?2 AND d.generation = ?3
               AND d.state = 'dispatching' AND d.deadline > ?4",
                params![event_id, delivery_id, generation, now],
                |row| row.get::<_, String>(0),
            )
            .optional()?
            .ok_or(Error::NotFound)?;
        Ok(serde_json::from_str(&document)?)
    }
}

pub(super) fn acceptance_resolution(
    db: &Connection,
    review_id: i64,
) -> Result<Option<AcceptanceResolution>, Error> {
    Ok(db
        .query_row(
            "SELECT decision, acceptance_version, report_identity, note, actor_id, decided_at
         FROM report_acceptance_decisions WHERE review_id = ?1",
            [review_id],
            |row| {
                Ok(AcceptanceResolution {
                    decision: row.get(0)?,
                    acceptance_version: row.get(1)?,
                    report_identity: row.get(2)?,
                    note: row.get(3)?,
                    actor_id: row.get(4)?,
                    decided_at: row.get(5)?,
                })
            },
        )
        .optional()?)
}

pub(super) fn identity(draft: &Value) -> Result<String, Error> {
    Ok(evidence::digest(&serde_json::to_vec(draft)?))
}

pub(super) fn draft(db: &Connection, review: &Review) -> Result<Value, Error> {
    if review.auditor_attempt_id.is_none() {
        return Err(Error::Internal("approved review is missing an auditor attempt".into()));
    }
    draft_with_optional_auditor(db,review)
}

pub(super) fn draft_with_optional_auditor(db: &Connection, review: &Review) -> Result<Value, Error> {
    let worker = execution_snapshot(db, review.source_attempt_id)?;
    let auditor = review.auditor_attempt_id.map(|id|execution_snapshot(db,id)).transpose()?;
    let (source, source_external_id): (String, String) = db.query_row(
        "WITH RECURSIVE
         links(child_id, parent_id) AS (
             SELECT worker_task_id, task_id FROM leader_plan_items WHERE worker_task_id IS NOT NULL
             UNION ALL SELECT rework_task_id, source_task_id FROM reviews WHERE rework_task_id IS NOT NULL
         ),
         lineage(id) AS (
             SELECT ?1 UNION SELECT l.parent_id FROM links l JOIN lineage ON l.child_id = lineage.id
         )
         SELECT t.source, t.external_id FROM tasks t JOIN lineage ON lineage.id = t.id
         WHERE NOT EXISTS (SELECT 1 FROM links WHERE child_id = t.id)",
        [review.source_task_id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let reviewer: Option<String> = db
        .query_row(
            "SELECT h.actor_id FROM (
              SELECT event_id,task_id,actor_id,action FROM human_action_audit
              UNION ALL SELECT event_id,task_id,actor_id,action FROM workspace_task_decisions
            ) h JOIN events e ON e.id = h.event_id
         WHERE h.task_id = ?1 AND e.attempt_id = ?2 AND h.action = 'review_decision'
         ORDER BY h.event_id DESC LIMIT 1",
            params![review.source_task_id, review.source_attempt_id],
            |row| row.get(0),
        )
        .optional()?;
    let mut document = json!({
        "schema_version": 1,
        "report_id": review.id,
        "project_id": review.project_id,
        "source_task_id": review.source_task_id,
        "source": source,
        "source_external_id": source_external_id,
        "business_outcome": review.source_outcome,
        "worker": worker,
        "auditor": auditor,
        "decision": review.decision,
        "review_note": review.review_note,
        "reviewer_id": reviewer,
        "reviewed_at": review.reviewed_at,
    });
    let scope: Option<(String, Option<String>, i64, String, String, Option<i64>)> = db.query_row(
        "SELECT b.workspace_id,b.project_id,b.scope_version,b.target_build,b.target_environment,b.policy_version
         FROM workspace_task_baselines b JOIN attempt_delivery_scopes s
           ON s.scope_version=b.scope_version
         JOIN attempts a ON a.id=s.attempt_id AND a.task_id=b.task_id WHERE a.id=?1",
        [review.source_attempt_id], |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?,row.get(4)?,row.get(5)?))
    ).optional()?;
    if let Some((workspace, project, version, build, environment, policy)) = scope {
        document["workspace_id"] = json!(workspace);
        document["project_id"] = json!(project);
        document["scope_version"] = json!(version);
        document["target_build_id"] = json!(build);
        document["target_environment"] = json!(environment);
        document["policy_version"] = json!(policy);
    }
    Ok(document)
}

pub(super) fn archive(
    tx: &Transaction<'_>,
    review: &Review,
    mut document: Value,
    report_identity: &str,
    now: i64,
) -> Result<(), Error> {
    super::task_lifecycle::ensure_dispatch(tx,review.source_task_id)?;
    tx.execute(
        "INSERT INTO events (task_id, attempt_id, kind, at) VALUES (?1, ?2, 'report_ready', ?3)",
        params![review.source_task_id, review.source_attempt_id, now],
    )?;
    let outbox_event_id = tx.last_insert_rowid();
    tx.execute("INSERT INTO outbox (id) VALUES (?1)", [outbox_event_id])?;
    let fields = document
        .as_object_mut()
        .ok_or_else(|| Error::Internal("invalid approved report draft".into()))?;
    fields.extend([
        ("outbox_event_id".into(), json!(outbox_event_id)),
        ("report_identity".into(), json!(report_identity)),
        ("acceptance_version".into(), json!(ACCEPTANCE_VERSION)),
        ("acceptance_note".into(), json!(review.acceptance_note)),
        ("accepted_at".into(), json!(review.accepted_at)),
    ]);
    tx.execute(
        "INSERT INTO report_snapshots (review_id, outbox_event_id, created_at, document)
         VALUES (?1, ?2, ?3, ?4)",
        params![
            review.id,
            outbox_event_id,
            now,
            serde_json::to_string(&document)?
        ],
    )?;
    super::master_notifications::enqueue_archive(tx,review.source_task_id,now)?;
    Ok(())
}

fn execution_snapshot(db: &Connection, id: i64) -> Result<Value, Error> {
    let (task_id, role_id, outcome, workspace, manifest, evidence, role_artifacts, envelope): (
        i64,
        String,
        String,
        String,
        String,
        String,
        String,
        Option<String>,
    ) = db
        .query_row(
            "SELECT task_id, role_id, outcome, workspace_id, manifest, evidence, load_provenance, manifest_envelope FROM attempts
             WHERE id = ?1 AND status = 'submitted'",
            [id],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                    r.get(7)?,
                ))
            },
        )
        .optional()?
        .ok_or(Error::Conflict(
            "a report requires both submitted execution records",
        ))?;
    let mut snapshot = json!({
        "task_id": task_id,
        "attempt_id": id,
        "role_id": role_id,
        "outcome": outcome,
        "workspace_id": workspace,
        "manifest": serde_json::from_str::<Value>(&manifest)?,
        "evidence": serde_json::from_str::<Value>(&evidence)?,
    });
    let artifacts: Vec<Value> = serde_json::from_str(&role_artifacts)?;
    if !artifacts.is_empty() {
        snapshot["load_provenance"] = json!(artifacts);
    }
    if let Some(envelope) = envelope {
        snapshot["manifest_envelope"] = serde_json::from_str(&envelope)?;
    }
    Ok(snapshot)
}
