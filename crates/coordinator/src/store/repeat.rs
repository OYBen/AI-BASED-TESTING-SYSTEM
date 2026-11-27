use rusqlite::{Connection, OptionalExtension, Row, Transaction, TransactionBehavior, params};

use crate::{
    model::{Error, RoleId},
    repeat_api::{
        CreateRepeatPlan, RepeatContext, RepeatDefectWait, RepeatOccurrence, RepeatPlan,
        RepeatQuery,
    },
};

use super::{Store, event, valid_text};

pub(super) const INTERNAL_SOURCE: &str = "coordinator-repeat";
const MAX_INTERVAL_SECONDS: i64 = 366 * 24 * 60 * 60;
const SWEEP_LIMIT: i64 = 64;

pub(super) struct FrozenSource {
    pub(super) project_id: String,
    pub(super) task_id: i64,
    pub(super) attempt_id: i64,
    pub(super) runner_id: String,
    pub(super) workspace_id: String,
    pub(super) outcome: String,
    pub(super) accepted_at: i64,
    pub(super) objective: String,
    pub(super) expectation: String,
    pub(super) manifest: String,
}

impl Store {
    pub(crate) fn repeat_quality(
        &self,
        task_id: i64,
    ) -> Result<crate::repeat_api::RepeatQuality, Error> {
        use crate::repeat_api::{RepeatQuality, ReplayConclusion};
        let (source_attempt_id, original_outcome): (i64, String) = self
            .db
            .query_row(
                "SELECT source_attempt_id, source_outcome FROM reviews
             WHERE source_task_id = ?1 AND status = 'archived'
             ORDER BY accepted_at DESC, id DESC LIMIT 1",
                [task_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?
            .ok_or(Error::NotFound)?;
        let latest_replay: Option<ReplayConclusion> = self
            .db
            .query_row(
                "SELECT o.repeat_task_id, a.id, o.due_at, a.outcome
             FROM repeat_plans p JOIN repeat_occurrences o ON p.id = o.plan_id
             JOIN attempts a ON a.task_id = o.repeat_task_id
             WHERE p.source_task_id = ?1 AND p.source_attempt_id = ?2
               AND a.status = 'submitted' AND a.outcome IS NOT NULL
             ORDER BY o.due_at DESC, p.id DESC, a.generation DESC LIMIT 1",
                params![task_id, source_attempt_id],
                |row| {
                    Ok(ReplayConclusion {
                        task_id: row.get(0)?,
                        attempt_id: row.get(1)?,
                        due_at: row.get(2)?,
                        outcome: row.get(3)?,
                    })
                },
            )
            .optional()?;
        let current_outcome = latest_replay
            .as_ref()
            .map_or_else(|| original_outcome.clone(), |replay| replay.outcome.clone());
        Ok(RepeatQuality {
            source_task_id: task_id,
            source_attempt_id,
            original_outcome,
            current_outcome,
            latest_replay,
        })
    }

    pub(crate) fn create_repeat_plan(
        &mut self,
        review_id: i64,
        request: CreateRepeatPlan,
        now: i64,
    ) -> Result<(RepeatPlan, bool), Error> {
        validate_schedule(&request)?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let prior = tx
            .query_row(
                "SELECT id FROM repeat_plans WHERE source_review_id = ?1 AND plan_key = ?2",
                params![review_id, request.plan_key],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(id) = prior {
            let plan = read_plan(&tx, id)?;
            if plan.first_due_at != request.first_due_at
                || plan.interval_seconds != request.interval_seconds
                || plan.overlap != request.overlap.as_str()
            {
                return Err(Error::Conflict(
                    "repeat plan key is attached to a different schedule",
                ));
            }
            return Ok((plan, false));
        }
        let source = archived_worker_source(&tx, review_id)?;
        let plan = insert_plan(&tx, review_id, &source, &request, &request.plan_key, now)?;
        tx.commit()?;
        Ok((plan, true))
    }

    pub(crate) fn repeat_plan(&self, id: i64) -> Result<RepeatPlan, Error> {
        require_standalone(&self.db, id)?;
        read_plan(&self.db, id)
    }

    pub(crate) fn retire_repeat_plan(&mut self, id: i64, now: i64) -> Result<RepeatPlan, Error> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        require_standalone(&tx, id)?;
        let updated = tx.execute(
            "UPDATE repeat_plans SET retired_at = coalesce(retired_at, ?2) WHERE id = ?1",
            params![id, now],
        )?;
        if updated == 0 {
            return Err(Error::NotFound);
        }
        tx.execute(
            "UPDATE repeat_occurrences SET state = 'invalidated', reason = 'plan_retired'
             WHERE plan_id = ?1 AND state = 'waiting'",
            [id],
        )?;
        let plan = read_plan(&tx, id)?;
        tx.commit()?;
        Ok(plan)
    }

    pub(crate) fn repeat_occurrences(
        &self,
        id: i64,
        page: RepeatQuery,
    ) -> Result<Vec<RepeatOccurrence>, Error> {
        self.repeat_plan(id)?;
        read_occurrences(&self.db, id, &page, false)
    }

    /// A coordinator maintenance tick. It does not consume client-supplied time or triggers.
    pub(crate) fn tick_repeats(&mut self, now: i64) -> Result<(), Error> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        invalidate_withdrawn(&tx)?;
        for _ in 0..SWEEP_LIMIT {
            let next = tx
                .query_row(
                    "SELECT id FROM repeat_plans
                 WHERE next_due_at <= ?1 AND (retired_at IS NULL OR next_due_at <= retired_at)
                 ORDER BY next_due_at, id LIMIT 1",
                    [now],
                    |row| row.get(0),
                )
                .optional()?;
            let Some(id) = next else {
                break;
            };
            record_due(&tx, &read_plan(&tx, id)?, now)?;
        }
        refresh_defect_waits(&tx, now)?;
        let ready = {
            let mut query = tx.prepare(
                "SELECT p.id, MIN(o.due_at) FROM repeat_occurrences o JOIN repeat_plans p ON p.id = o.plan_id
                 WHERE o.state = 'waiting' AND p.retired_at IS NULL
                   AND (p.source_outcome = 'passed' OR (p.source_outcome = 'failed' AND EXISTS (
                       SELECT 1 FROM repeat_plan_defects d WHERE d.plan_id = p.id AND d.verified_build_id IS NOT NULL
                   )))
                   AND NOT EXISTS (
                       SELECT 1 FROM repeat_plan_defects d WHERE d.plan_id = p.id AND d.verified_build_id IS NULL
                   )
                   AND NOT EXISTS (
                       SELECT 1 FROM repeat_occurrences prior JOIN tasks t ON t.id = prior.repeat_task_id
                       WHERE prior.plan_id = p.id AND prior.state = 'issued' AND t.status != 'submitted'
                   )
                 GROUP BY p.id ORDER BY MIN(o.due_at), p.id LIMIT ?1",
            )?;
            let rows = query.query_map([SWEEP_LIMIT], |row| Ok((row.get(0)?, row.get(1)?)))?;
            rows.collect::<rusqlite::Result<Vec<(i64, i64)>>>()?
        };
        for (plan_id, due_at) in ready {
            issue_repeat(&tx, plan_id, due_at, now)?;
        }
        tx.commit()?;
        Ok(())
    }
}

pub(super) fn validate_schedule(request: &CreateRepeatPlan) -> Result<(), Error> {
    if !valid_text(&request.plan_key, 128)
        || request.first_due_at < 0
        || !(1..=MAX_INTERVAL_SECONDS).contains(&request.interval_seconds)
        || request
            .first_due_at
            .checked_add(request.interval_seconds)
            .is_none()
    {
        return Err(Error::BadRequest("invalid repeat plan"));
    }
    Ok(())
}

pub(super) fn insert_plan(
    tx: &Transaction<'_>,
    review_id: i64,
    source: &FrozenSource,
    request: &CreateRepeatPlan,
    ledger_key: &str,
    now: i64,
) -> Result<RepeatPlan, Error> {
    if request.first_due_at < now || request.first_due_at < source.accepted_at {
        return Err(Error::BadRequest(
            "first repeat may not precede acceptance or schedule creation",
        ));
    }
    tx.execute(
        "INSERT INTO repeat_plans (
            source_review_id, source_task_id, source_attempt_id, source_runner_id, source_workspace_id,
            source_outcome, project_id, plan_key, objective, expectation, manifest, first_due_at,
            next_due_at, interval_seconds, overlap, created_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?12, ?13, ?14, ?15)",
        params![
            review_id, source.task_id, source.attempt_id, source.runner_id, source.workspace_id,
            source.outcome, source.project_id, ledger_key, source.objective, source.expectation,
            source.manifest, request.first_due_at, request.interval_seconds, request.overlap.as_str(), now,
        ],
    )?;
    read_plan(tx, tx.last_insert_rowid())
}

fn require_standalone(db: &Connection, plan_id: i64) -> Result<(), Error> {
    let grouped = db.query_row(
        "SELECT EXISTS (SELECT 1 FROM group_repeat_members WHERE repeat_plan_id = ?1)",
        [plan_id],
        |row| row.get::<_, bool>(0),
    )?;
    if grouped {
        return Err(Error::NotFound);
    }
    Ok(())
}

pub(super) fn occurrence_bounds(page: &RepeatQuery) -> Result<(i64, i64), Error> {
    let after = page.after_due_at.unwrap_or(-1);
    let limit = page.limit.unwrap_or(100);
    if after < -1 || !(1..=100).contains(&limit) {
        return Err(Error::BadRequest("invalid repeat occurrence page"));
    }
    Ok((after, limit))
}

pub(super) fn read_occurrences(
    db: &Connection,
    id: i64,
    page: &RepeatQuery,
    latest: bool,
) -> Result<Vec<RepeatOccurrence>, Error> {
    let (after, limit) = occurrence_bounds(page)?;
    let order = if latest { "DESC" } else { "ASC" };
    let mut query = db.prepare(&format!(
        "SELECT o.due_at, o.recorded_at, o.state, o.reason, o.repeat_task_id, o.coalesced_into_due_at,
                t.status, CASE WHEN o.state = 'issued' AND t.status = 'submitted' THEN t.outcome END
         FROM repeat_occurrences o LEFT JOIN tasks t ON t.id = o.repeat_task_id
         WHERE o.plan_id = ?1 AND o.due_at > ?2 ORDER BY o.due_at {order} LIMIT ?3",
    ))?;
    let rows = query.query_map(params![id, after, limit], |row| {
        Ok(RepeatOccurrence {
            due_at: row.get(0)?,
            recorded_at: row.get(1)?,
            state: row.get(2)?,
            reason: row.get(3)?,
            repeat_task_id: row.get(4)?,
            coalesced_into_due_at: row.get(5)?,
            task_status: row.get(6)?,
            task_outcome: row.get(7)?,
            defect_waits: Vec::new(),
        })
    })?;
    let mut occurrences = rows.collect::<rusqlite::Result<Vec<_>>>()?;
    let mut waits = db.prepare(
        "SELECT w.defect_id, w.first_blocked_at, w.initial_status, d.status,
                w.verified_build_id, w.verified_at
         FROM repeat_occurrence_defects w JOIN product_defects d ON d.id = w.defect_id
         WHERE w.plan_id = ?1 AND w.due_at = ?2 ORDER BY w.defect_id",
    )?;
    for occurrence in &mut occurrences {
        occurrence.defect_waits = waits
            .query_map(params![id, occurrence.due_at], |row| {
                Ok(RepeatDefectWait {
                    defect_id: row.get(0)?,
                    first_blocked_at: row.get(1)?,
                    initial_status: row.get(2)?,
                    current_status: row.get(3)?,
                    verified_build_id: row.get(4)?,
                    verified_at: row.get(5)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
    }
    Ok(occurrences)
}

pub(super) fn require_dispatchable(db: &Connection, task_id: i64) -> Result<(), Error> {
    let blocked = db.query_row(
        "SELECT EXISTS (SELECT 1 FROM repeat_dispatch_blocks WHERE task_id = ?1)",
        [task_id],
        |row| row.get::<_, bool>(0),
    )?;
    if blocked {
        return Err(Error::Conflict("repeat period is waiting for eligibility"));
    }
    Ok(())
}

pub(super) fn issued_context(
    db: &Connection,
    task_id: i64,
) -> Result<Option<RepeatContext>, Error> {
    Ok(db
        .query_row(
            "SELECT p.source_task_id, p.source_attempt_id, o.due_at FROM repeat_occurrences o
         JOIN repeat_plans p ON p.id = o.plan_id WHERE o.repeat_task_id = ?1",
            [task_id],
            |row| {
                Ok(RepeatContext {
                    source_task_id: row.get(0)?,
                    source_attempt_id: row.get(1)?,
                    period_due_at: row.get(2)?,
                })
            },
        )
        .optional()?)
}

pub(super) fn uses_source_workspace(
    db: &Connection,
    task_id: i64,
    workspace_id: &str,
) -> Result<bool, Error> {
    Ok(db.query_row(
        "SELECT EXISTS (SELECT 1 FROM repeat_occurrences o JOIN repeat_plans p ON p.id = o.plan_id
         WHERE o.repeat_task_id = ?1 AND p.source_workspace_id = ?2)",
        params![task_id, workspace_id],
        |row| row.get(0),
    )?)
}

fn archived_worker_source(db: &Connection, id: i64) -> Result<FrozenSource, Error> {
    db.query_row(
        "SELECT r.project_id, t.id, a.id, a.runner_id, a.workspace_id, r.source_outcome, r.accepted_at,
                t.objective, t.expectation, a.manifest
         FROM reviews r JOIN tasks t ON t.id = r.source_task_id AND t.project_id = r.project_id
         JOIN attempts a ON a.id = r.source_attempt_id AND a.task_id = t.id
         WHERE r.id = ?1 AND r.status = 'archived' AND r.accepted_at IS NOT NULL
           AND t.role_id = 'test-worker' AND t.status = 'submitted' AND t.expectation IS NOT NULL
           AND a.role_id = 'test-worker' AND a.status = 'submitted' AND a.outcome = r.source_outcome
           AND a.workspace_id = r.source_workspace_id AND a.manifest IS NOT NULL",
        [id],
        |row| Ok(FrozenSource {
            project_id: row.get(0)?, task_id: row.get(1)?, attempt_id: row.get(2)?, runner_id: row.get(3)?,
            workspace_id: row.get(4)?, outcome: row.get(5)?, accepted_at: row.get(6)?, objective: row.get(7)?,
            expectation: row.get(8)?, manifest: row.get(9)?,
        }),
    ).optional()?.ok_or(Error::Conflict("an archived worker result with frozen execution inputs is required"))
}

pub(super) fn read_plan(db: &Connection, id: i64) -> Result<RepeatPlan, Error> {
    db.query_row(
        "SELECT id, source_review_id, source_task_id, source_attempt_id, source_outcome, project_id,
            plan_key, first_due_at, next_due_at, interval_seconds, overlap, created_at, retired_at
         FROM repeat_plans WHERE id = ?1",
        [id],
        |row: &Row<'_>| Ok(RepeatPlan {
            id: row.get(0)?, source_review_id: row.get(1)?, source_task_id: row.get(2)?, source_attempt_id: row.get(3)?,
            source_outcome: row.get(4)?, project_id: row.get(5)?, plan_key: row.get(6)?, first_due_at: row.get(7)?,
            next_due_at: row.get(8)?, interval_seconds: row.get(9)?, overlap: row.get(10)?, created_at: row.get(11)?,
            retired_at: row.get(12)?,
        }),
    ).optional()?.ok_or(Error::NotFound)
}

fn manifest_withdrawn(db: &Connection, plan_id: i64) -> Result<bool, Error> {
    let local: bool = db.query_row(
        "SELECT EXISTS (SELECT 1 FROM repeat_plans p, json_each(p.manifest, '$.assets') asset
         JOIN asset_withdrawals w ON w.project_id = p.project_id
           AND w.asset_id = json_extract(asset.value, '$.id')
           AND w.version = json_extract(asset.value, '$.version')
           AND w.digest = json_extract(asset.value, '$.digest')
         WHERE p.id = ?1)",
        [plan_id],
        |row| row.get(0),
    )?;
    if local {
        return Ok(true);
    }
    let (project, frozen): (String, String) = db.query_row(
        "SELECT project_id, manifest FROM repeat_plans WHERE id = ?1",
        [plan_id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let manifest: crate::model::Manifest = serde_json::from_str(&frozen)?;
    Ok(!super::asset_catalog::catalog_manifest_usable(
        db,
        &project,
        &manifest.assets,
    )?)
}

fn invalidate_withdrawn(tx: &Transaction<'_>) -> Result<(), Error> {
    tx.execute(
        "UPDATE repeat_occurrences SET state = 'invalidated', reason = 'asset_withdrawn'
         WHERE state = 'issued' AND repeat_task_id IN (
             SELECT id FROM tasks WHERE status = 'blocked' AND blocked_reason = 'asset_withdrawn'
         )",
        [],
    )?;
    let waiting = {
        let mut statement =
            tx.prepare("SELECT DISTINCT plan_id FROM repeat_occurrences WHERE state = 'waiting'")?;
        statement
            .query_map([], |row| row.get::<_, i64>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?
    };
    for plan_id in waiting {
        if manifest_withdrawn(tx, plan_id)? {
            tx.execute(
                "UPDATE repeat_occurrences SET state = 'invalidated', reason = 'asset_withdrawn'
                 WHERE state = 'waiting' AND plan_id = ?1",
                [plan_id],
            )?;
        }
    }
    Ok(())
}

fn record_due(tx: &Transaction<'_>, plan: &RepeatPlan, now: i64) -> Result<(), Error> {
    let withdrawn = manifest_withdrawn(tx, plan.id)?;
    let blocked: bool = tx.query_row(
        "SELECT EXISTS (SELECT 1 FROM repeat_plan_defects
         WHERE plan_id = ?1 AND (verified_build_id IS NULL OR (filed_at <= ?2 AND status_updated_at > ?2)))",
        params![plan.id, plan.next_due_at],
        |row| row.get(0),
    )?;
    let mut primary_due_at = None;
    let (state, reason) = if plan.retired_at.is_some() {
        ("invalidated", "plan_retired")
    } else if withdrawn {
        ("invalidated", "asset_withdrawn")
    } else if blocked {
        ("waiting", "waiting_defect_verification")
    } else if plan.source_outcome != "passed" {
        ("waiting", "waiting_source_resolution")
    } else {
        if plan.overlap == "merge_waiting" {
            primary_due_at = tx.query_row(
                "SELECT MIN(due_at) FROM repeat_occurrences WHERE plan_id = ?1 AND state = 'waiting'",
                [plan.id],
                |row| row.get::<_, Option<i64>>(0),
            )?;
        }
        if primary_due_at.is_some() {
            ("coalesced", "same_frozen_plan_pending")
        } else {
            ("waiting", "waiting_serial_slot")
        }
    };
    tx.execute(
        "INSERT INTO repeat_occurrences (plan_id, due_at, recorded_at, state, reason, coalesced_into_due_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![plan.id, plan.next_due_at, now, state, reason, primary_due_at],
    )?;
    let following = plan
        .next_due_at
        .checked_add(plan.interval_seconds)
        .ok_or_else(|| Error::Internal("repeat schedule overflow".into()))?;
    tx.execute(
        "UPDATE repeat_plans SET next_due_at = ?2 WHERE id = ?1",
        params![plan.id, following],
    )?;
    Ok(())
}

fn refresh_defect_waits(tx: &Transaction<'_>, now: i64) -> Result<(), Error> {
    tx.execute(
        "UPDATE repeat_occurrences AS o SET state = 'waiting', reason = 'waiting_defect_verification'
         WHERE (o.state = 'waiting' OR (o.state = 'issued' AND EXISTS (
                SELECT 1 FROM tasks t WHERE t.id = o.repeat_task_id AND t.status IN ('ready','claimed','loaded')
            )))
           AND EXISTS (
                SELECT 1 FROM repeat_plans p WHERE p.id = o.plan_id AND p.retired_at IS NULL
            )
           AND EXISTS (
                SELECT 1 FROM repeat_plan_defects d WHERE d.plan_id = o.plan_id AND d.verified_build_id IS NULL
            )",
        [],
    )?;
    tx.execute(
        "INSERT INTO repeat_occurrence_defects (plan_id, due_at, defect_id, first_blocked_at, initial_status)
         SELECT o.plan_id, o.due_at, d.defect_id, ?1, d.status
         FROM repeat_occurrences o JOIN repeat_plan_defects d ON d.plan_id = o.plan_id
         WHERE o.state = 'waiting' AND o.reason = 'waiting_defect_verification' AND d.verified_build_id IS NULL
         ON CONFLICT (plan_id, due_at, defect_id) DO NOTHING",
        [now],
    )?;
    tx.execute(
        "INSERT INTO repeat_occurrence_defects
         (plan_id, due_at, defect_id, first_blocked_at, initial_status, verified_build_id, verified_at)
         SELECT o.plan_id, o.due_at, d.defect_id, o.due_at, 'historical_wait', d.verified_build_id, d.status_updated_at
         FROM repeat_occurrences o JOIN repeat_plan_defects d ON d.plan_id = o.plan_id
         WHERE o.state = 'waiting' AND o.reason = 'waiting_defect_verification' AND d.verified_build_id IS NOT NULL
           AND d.filed_at <= o.due_at AND o.due_at < d.status_updated_at
         ON CONFLICT (plan_id, due_at, defect_id) DO NOTHING",
        [],
    )?;
    tx.execute(
        "UPDATE repeat_occurrence_defects AS w
         SET (verified_build_id, verified_at) = (d.verified_build_id, d.status_updated_at)
         FROM repeat_plan_defects d
         WHERE d.plan_id = w.plan_id AND d.defect_id = w.defect_id
           AND w.verified_build_id IS NULL AND d.verified_build_id IS NOT NULL",
        [],
    )?;
    Ok(())
}

fn issue_repeat(tx: &Transaction<'_>, plan_id: i64, due_at: i64, now: i64) -> Result<(), Error> {
    let issued_task: Option<i64> = tx.query_row(
        "SELECT repeat_task_id FROM repeat_occurrences WHERE plan_id = ?1 AND due_at = ?2",
        params![plan_id, due_at],
        |row| row.get(0),
    )?;
    if let Some(task_id) = issued_task {
        tx.execute(
            "UPDATE repeat_occurrences SET state = 'issued', reason = NULL WHERE plan_id = ?1 AND due_at = ?2",
            params![plan_id, due_at],
        )?;
        return event(tx, task_id, None, "repeat_resumed", now);
    }
    tx.execute(
        "INSERT INTO tasks (project_id, source, external_id, objective, status, created_at, expectation, manifest, role_id)
         SELECT project_id, ?2, ?3, objective, 'ready', ?4, expectation, manifest, ?5 FROM repeat_plans WHERE id = ?1",
        params![plan_id, INTERNAL_SOURCE, format!("{plan_id}:{due_at}"), now, RoleId::Repeator.as_str()],
    )?;
    let task_id = tx.last_insert_rowid();
    tx.execute(
        "UPDATE repeat_occurrences SET state = 'issued', reason = NULL, repeat_task_id = ?3
         WHERE plan_id = ?1 AND due_at = ?2 AND state = 'waiting'",
        params![plan_id, due_at, task_id],
    )?;
    event(tx, task_id, None, "repeat_issued", now)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        model::{AssetRevision, ClaimRequest, Fence},
        repeat_api::RepeatOverlap,
        runner_auth::RunnerPrincipal,
    };

    const ASSET_DIGEST: &str = "1111111111111111111111111111111111111111111111111111111111111111";

    struct Source {
        review_id: i64,
        task_id: i64,
        attempt_id: i64,
        manifest: String,
    }

    // Seed the already accepted synthetic source that v8 normally produces.
    // Give the mutable task row a different manifest to catch an incorrect replay source.
    fn seed_source(store: &Store, key: &str, status: &str, outcome: &str) -> Source {
        let manifest = format!(
            r#"{{"digest":"{ASSET_DIGEST}","assets":[{{"id":"refund-spec","version":"1","digest":"{ASSET_DIGEST}"}}]}}"#
        );
        store.db.execute(
            "INSERT INTO tasks (project_id,source,external_id,objective,created_at,status,expectation,manifest)
             VALUES ('fixture','test',?1,'repeat synthetic refund',10,'submitted','exact approved refund','{}')",
            [key],
        ).unwrap();
        let task_id = store.db.last_insert_rowid();
        store.db.execute(
            "INSERT INTO attempts (task_id,runner_id,generation,lease_expires_at,status,outcome,manifest,workspace_id)
             VALUES (?1,'same-physical-runner',1,15,'submitted',?2,?3,'original-workspace')",
            params![task_id, outcome, manifest],
        ).unwrap();
        let attempt_id = store.db.last_insert_rowid();
        store.db.execute(
            "INSERT INTO tasks (project_id,source,external_id,objective,created_at,status,role_id)
             VALUES ('fixture','audit-fixture',?1,'audit refund',10,'submitted','test-auditor')",
            [key],
        ).unwrap();
        let auditor_task_id = store.db.last_insert_rowid();
        store
            .db
            .execute(
                "INSERT INTO reviews (project_id,source_task_id,source_attempt_id,source_evidence,
               source_outcome,source_workspace_id,auditor_task_id,status,created_at,accepted_at)
             VALUES ('fixture',?1,?2,'[]',?3,'original-workspace',?4,?5,11,15)",
                params![task_id, attempt_id, outcome, auditor_task_id, status],
            )
            .unwrap();
        Source {
            review_id: store.db.last_insert_rowid(),
            task_id,
            attempt_id,
            manifest,
        }
    }

    fn schedule(overlap: RepeatOverlap) -> CreateRepeatPlan {
        CreateRepeatPlan {
            plan_key: "synthetic-nightly".into(),
            first_due_at: 110,
            interval_seconds: 10,
            overlap,
        }
    }

    fn seed_defect(store: &Store, source: &Source, status: &str, now: i64) -> i64 {
        store
            .db
            .execute(
                "INSERT INTO evidence_uploads VALUES (?1, ?2, 1, ?3)",
                params![source.attempt_id, ASSET_DIGEST, now],
            )
            .unwrap();
        store.db.execute(
            "INSERT INTO product_defects (project_id, external_id, source_review_id, source_task_id,
                source_attempt_id, source_evidence_digest, source_build_id, source_workspace_id, expectation,
                manifest, status, created_at, updated_at)
             VALUES ('fixture', 'fixture-defect-' || ?1, ?1, ?2, ?3, ?4, 'original-build', 'original-workspace',
                     'exact approved refund', ?5, ?6, ?7, ?7)",
            params![source.review_id, source.task_id, source.attempt_id, ASSET_DIGEST, source.manifest, status, now],
        ).unwrap();
        store.db.last_insert_rowid()
    }

    fn seed_build(store: &Store, defect: i64, source: &Source, now: i64) -> i64 {
        let verifier = seed_source(store, "verified-build", "archived", "passed");
        store
            .db
            .execute(
                "INSERT INTO evidence_uploads VALUES (?1, ?2, 1, ?3)",
                params![verifier.attempt_id, ASSET_DIGEST, now],
            )
            .unwrap();
        store
            .db
            .execute(
                "INSERT INTO defect_builds (defect_id, target_build_id, deployment_attempt_id,
                deployment_evidence_digest, verification_task_id, registered_at)
             VALUES (?1, 'target-build', ?2, ?3, ?4, ?5)",
                params![
                    defect,
                    source.attempt_id,
                    ASSET_DIGEST,
                    verifier.task_id,
                    now
                ],
            )
            .unwrap();
        store.db.last_insert_rowid()
    }

    fn close_with_pass(store: &Store, defect: i64, build: i64, now: i64) {
        store.db.execute(
            "UPDATE defect_builds
             SET outcome = 'passed', verification_evidence_digest = ?2,
                 verification_attempt_id = (SELECT id FROM attempts WHERE task_id = verification_task_id)
             WHERE id = ?1",
            params![build, ASSET_DIGEST],
        ).unwrap();
        store
            .db
            .execute(
                "UPDATE product_defects SET status = 'closed', updated_at = ?2 WHERE id = ?1",
                params![defect, now],
            )
            .unwrap();
    }

    fn claim_repeat(store: &mut Store, now: i64) -> Option<crate::model::Claim> {
        store
            .claim(
                ClaimRequest {
                    runner_id: "independent-runner".into(),
                    role_ids: vec![RoleId::Repeator],
                    manifest_envelope_version: None,
                    defect_verification: false,
                    seal_verification: false,
                    impact_verification: false,
                },
                now,
                &RunnerPrincipal::Fixture,
            )
            .unwrap()
    }

    fn occurrences(store: &Store, id: i64) -> Vec<RepeatOccurrence> {
        store
            .repeat_occurrences(
                id,
                RepeatQuery {
                    after_due_at: None,
                    limit: None,
                },
            )
            .unwrap()
    }

    #[test]
    fn scheduler_restores_elapsed_periods_and_replays_the_frozen_source_serially() {
        let temporary = tempfile::tempdir().unwrap();
        let path = temporary.path().join("coordinator.sqlite");
        let evidence = temporary.path().join("evidence");
        let mut store = Store::open(&path, evidence.clone()).unwrap();
        let source = seed_source(&store, "original", "archived", "passed");
        let (plan, created) = store
            .create_repeat_plan(source.review_id, schedule(RepeatOverlap::Queue), 100)
            .unwrap();
        assert!(created);
        store.tick_repeats(109).unwrap();
        assert!(occurrences(&store, plan.id).is_empty());
        drop(store);

        let mut store = Store::open(&path, evidence).unwrap();
        let (duplicate, created) = store
            .create_repeat_plan(source.review_id, schedule(RepeatOverlap::Queue), 135)
            .unwrap();
        assert!(!created);
        assert_eq!(duplicate.id, plan.id);
        store.tick_repeats(135).unwrap();
        store.tick_repeats(135).unwrap();
        let rows = occurrences(&store, plan.id);
        assert_eq!(
            rows.iter().map(|row| row.due_at).collect::<Vec<_>>(),
            [110, 120, 130]
        );
        assert_eq!(rows[0].state, "issued");
        assert_eq!(rows[1].reason.as_deref(), Some("waiting_serial_slot"));
        assert!(rows.iter().all(|row| row.task_outcome.is_none()));
        let repeated = rows[0].repeat_task_id.unwrap();
        let context = issued_context(&store.db, repeated).unwrap().unwrap();
        assert_eq!(
            (
                context.source_task_id,
                context.source_attempt_id,
                context.period_due_at
            ),
            (source.task_id, source.attempt_id, 110)
        );
        assert!(uses_source_workspace(&store.db, repeated, "original-workspace").unwrap());
        assert!(!uses_source_workspace(&store.db, repeated, "independent-workspace").unwrap());
        let (role, expectation, manifest): (String, String, String) = store
            .db
            .query_row(
                "SELECT role_id,expectation,manifest FROM tasks WHERE id = ?1",
                [repeated],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!(role, "test-repeator");
        assert_eq!(expectation, "exact approved refund");
        assert_eq!(manifest, source.manifest);

        store
            .db
            .execute(
                "UPDATE tasks SET status = 'submitted', outcome = 'passed' WHERE id = ?1",
                [repeated],
            )
            .unwrap();
        store.tick_repeats(135).unwrap();
        let rows = occurrences(&store, plan.id);
        assert_eq!(rows[0].task_outcome.as_deref(), Some("passed"));
        assert_eq!(rows[1].state, "issued");
        assert_eq!(rows[2].state, "waiting");
    }

    #[test]
    fn coalescing_preserves_periods_and_withdrawal_invalidates_unstarted_work() {
        let temporary = tempfile::tempdir().unwrap();
        let mut store = Store::open(
            &temporary.path().join("db"),
            temporary.path().join("evidence"),
        )
        .unwrap();
        let source = seed_source(&store, "original", "archived", "passed");
        let (plan, _) = store
            .create_repeat_plan(source.review_id, schedule(RepeatOverlap::MergeWaiting), 100)
            .unwrap();
        store.tick_repeats(130).unwrap();
        let rows = occurrences(&store, plan.id);
        assert_eq!(rows[0].state, "issued");
        for row in &rows[1..] {
            assert_eq!(row.state, "coalesced");
            assert_eq!(row.coalesced_into_due_at, Some(110));
            assert!(row.repeat_task_id.is_none() && row.task_outcome.is_none());
        }
        store
            .withdraw_asset(
                AssetRevision {
                    project_id: "fixture".into(),
                    asset_id: "refund-spec".into(),
                    version: "1".into(),
                    digest: ASSET_DIGEST.into(),
                },
                134,
            )
            .unwrap();
        store.tick_repeats(140).unwrap();
        let rows = occurrences(&store, plan.id);
        assert_eq!(rows[0].state, "invalidated");
        assert_eq!(rows[0].task_status.as_deref(), Some("blocked"));
        assert_eq!(rows[1].coalesced_into_due_at, Some(110));
        assert_eq!(rows[3].reason.as_deref(), Some("asset_withdrawn"));
        assert!(rows[3].repeat_task_id.is_none());
    }

    #[test]
    fn archive_gate_and_failed_source_leave_no_fake_execution() {
        let temporary = tempfile::tempdir().unwrap();
        let mut store = Store::open(
            &temporary.path().join("db"),
            temporary.path().join("evidence"),
        )
        .unwrap();
        let draft = seed_source(&store, "draft", "awaiting_acceptance", "passed");
        assert!(matches!(
            store.create_repeat_plan(draft.review_id, schedule(RepeatOverlap::Queue), 100),
            Err(Error::Conflict(_))
        ));
        let failed = seed_source(&store, "failed", "archived", "failed");
        let (plan, _) = store
            .create_repeat_plan(failed.review_id, schedule(RepeatOverlap::Queue), 100)
            .unwrap();
        store.tick_repeats(115).unwrap();
        let rows = occurrences(&store, plan.id);
        assert_eq!(rows[0].reason.as_deref(), Some("waiting_source_resolution"));
        assert!(rows[0].repeat_task_id.is_none() && rows[0].task_outcome.is_none());
        assert_eq!(
            store.retire_repeat_plan(plan.id, 125).unwrap().retired_at,
            Some(125)
        );
        store.tick_repeats(145).unwrap();
        let rows = occurrences(&store, plan.id);
        assert_eq!(
            rows.iter().map(|row| row.due_at).collect::<Vec<_>>(),
            [110, 120]
        );
        assert!(
            rows.iter()
                .all(|row| row.reason.as_deref() == Some("plan_retired"))
        );
    }

    #[test]
    fn defect_handoff_waits_across_restart_and_preserves_missed_periods_after_verified_repair() {
        let temporary = tempfile::tempdir().unwrap();
        let path = temporary.path().join("db");
        let evidence = temporary.path().join("evidence");
        let mut store = Store::open(&path, evidence.clone()).unwrap();
        let source = seed_source(&store, "original", "archived", "failed");
        let unrelated = seed_source(&store, "unrelated", "archived", "failed");
        let defect = seed_defect(&store, &source, "legacy_handoff", 105);
        seed_defect(&store, &unrelated, "waiting_for_target_build", 106);
        store.db.execute(
            "INSERT INTO defect_handoffs VALUES (?1, 'release-1', 'fixture-team', 140, 'carryover', 105)",
            [defect],
        ).unwrap();
        let (plan, _) = store
            .create_repeat_plan(source.review_id, schedule(RepeatOverlap::MergeWaiting), 106)
            .unwrap();
        store.tick_repeats(120).unwrap();
        assert!(claim_repeat(&mut store, 120).is_none());
        for row in occurrences(&store, plan.id) {
            assert_eq!(row.reason.as_deref(), Some("waiting_defect_verification"));
            assert_eq!(row.defect_waits[0].defect_id, defect);
            assert_eq!(row.defect_waits[0].initial_status, "legacy_handoff");
            assert!(row.repeat_task_id.is_none());
        }
        let build = seed_build(&store, defect, &source, 123);
        // A terminal label alone cannot establish that this deployment was verified.
        store
            .db
            .execute(
                "UPDATE product_defects SET status = 'closed' WHERE id = ?1",
                [defect],
            )
            .unwrap();
        store.tick_repeats(126).unwrap();
        assert!(claim_repeat(&mut store, 126).is_none());
        close_with_pass(&store, defect, build, 135);
        drop(store);

        let mut store = Store::open(&path, evidence).unwrap();
        store.tick_repeats(136).unwrap();
        store.tick_repeats(136).unwrap();
        let rows = occurrences(&store, plan.id);
        assert_eq!(
            rows.iter().map(|row| row.due_at).collect::<Vec<_>>(),
            [110, 120, 130]
        );
        assert_eq!(rows[0].state, "issued");
        assert_eq!(rows[1].state, "waiting");
        assert_eq!(rows[2].state, "waiting");
        for row in &rows {
            assert_eq!(row.defect_waits.len(), 1);
            assert_eq!(row.defect_waits[0].verified_build_id, Some(build));
            assert_eq!(row.defect_waits[0].verified_at, Some(135));
            assert!(row.task_outcome.is_none());
        }
        assert_eq!(rows[2].defect_waits[0].initial_status, "historical_wait");
        assert_eq!(
            store
                .repeat_quality(source.task_id)
                .unwrap()
                .current_outcome,
            "failed"
        );
        assert!(claim_repeat(&mut store, 136).is_some());
        assert!(claim_repeat(&mut store, 136).is_none());
    }

    #[test]
    fn newly_blocking_defect_fences_claim_and_loaded_start_without_issuing_another_task() {
        let temporary = tempfile::tempdir().unwrap();
        let mut store = Store::open(
            &temporary.path().join("db"),
            temporary.path().join("evidence"),
        )
        .unwrap();
        let source = seed_source(&store, "original", "archived", "failed");
        let defect = seed_defect(&store, &source, "waiting_for_target_build", 105);
        let build = seed_build(&store, defect, &source, 107);
        close_with_pass(&store, defect, build, 109);
        let (plan, _) = store
            .create_repeat_plan(source.review_id, schedule(RepeatOverlap::Queue), 106)
            .unwrap();
        store.tick_repeats(110).unwrap();
        let task = occurrences(&store, plan.id)[0].repeat_task_id.unwrap();

        // Inject an adverse defect state at the database boundary to isolate the dispatch fence.
        store
            .db
            .execute(
                "UPDATE product_defects SET status = 'reopened' WHERE id = ?1",
                [defect],
            )
            .unwrap();
        assert!(claim_repeat(&mut store, 111).is_none());
        close_with_pass(&store, defect, build, 112);
        let claim = claim_repeat(&mut store, 112).unwrap();
        store
            .db
            .execute(
                "UPDATE attempts SET status = 'loaded' WHERE id = ?1",
                [claim.attempt_id],
            )
            .unwrap();
        store
            .db
            .execute("UPDATE tasks SET status = 'loaded' WHERE id = ?1", [task])
            .unwrap();
        store
            .db
            .execute(
                "UPDATE product_defects SET status = 'reopened' WHERE id = ?1",
                [defect],
            )
            .unwrap();
        let fence = Fence {
            runner_id: "independent-runner".into(),
            generation: claim.generation,
            role_id: Some(RoleId::Repeator),
        };
        assert!(matches!(
            store.start(claim.attempt_id, fence.clone(), 113),
            Err(Error::Conflict(_))
        ));
        store.tick_repeats(114).unwrap();
        let rows = occurrences(&store, plan.id);
        assert_eq!(rows[0].state, "waiting");
        assert_eq!(rows[0].repeat_task_id, Some(task));
        assert_eq!(rows[0].defect_waits[0].defect_id, defect);
        close_with_pass(&store, defect, build, 116);
        store.tick_repeats(117).unwrap();
        let rows = occurrences(&store, plan.id);
        assert_eq!(rows[0].state, "issued");
        assert_eq!(rows[0].repeat_task_id, Some(task));
        store.start(claim.attempt_id, fence, 117).unwrap();
    }
}
