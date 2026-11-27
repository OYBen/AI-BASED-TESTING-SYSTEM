pub(crate) mod asset_catalog;
pub(crate) mod asset_tasks;
pub(crate) mod defects;
pub(crate) mod delivery;
pub(crate) mod fix_impact;
pub(crate) mod group_delivery;
pub(crate) mod group_repeat;
pub(crate) mod human;
mod inspector;
mod plan;
mod repeat;
mod report;
mod review;
mod rule_change;
pub(crate) mod runner_auth;
pub(crate) mod seal_regression;
mod tool_broker;
mod work_control;
pub(crate) mod workbench;

use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    time::Duration,
};

use crate::evidence::{self, digest, valid_digest};
use crate::human_api::HumanActor;
use crate::model::{
    Asset, AssetRevision, AssetWithdrawal, AttemptHistory, Checkpoint, Claim, ClaimRequest, Error,
    EvidenceUpload, Fence, Intake, IssuedManifest, LoadFailed, Loaded, OutboxEntry, OutboxQuery,
    Outcome, Release, Requeue, Revoke, Submission, Task,
};
use rusqlite::{Connection, OptionalExtension, Row, Transaction, TransactionBehavior, params};

const LEASE_SECONDS: i64 = 30;

pub(crate) struct Store {
    db: Connection,
    evidence_dir: PathBuf,
}

struct Attempt {
    task_id: i64,
    status: String,
    lease_expires_at: i64,
    outcome: Option<String>,
    evidence: Option<String>,
}

impl Store {
    pub(crate) fn open(path: &Path, evidence_dir: PathBuf) -> Result<Self, Error> {
        let mut db = Connection::open(path)?;
        db.busy_timeout(Duration::from_secs(5))?;
        db.pragma_update(None, "foreign_keys", true)?;
        db.query_row("PRAGMA journal_mode = WAL", [], |r| r.get::<_, String>(0))?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let version = tx.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))?;
        if !matches!(version, 0..=30) {
            return Err(Error::Internal(format!(
                "unsupported schema version {version}"
            )));
        }
        if version == 0 {
            tx.execute_batch(include_str!("schema.sql"))?;
        }
        if version < 2 {
            tx.execute_batch(include_str!("outbox.sql"))?;
        }
        if version < 3 {
            tx.execute_batch(include_str!("evidence_uploads.sql"))?;
        }
        if version < 4 {
            tx.execute_batch(include_str!("asset_withdrawals.sql"))?;
        }
        if version < 5 {
            tx.execute_batch(include_str!("roles.sql"))?;
        }
        if version < 6 {
            tx.execute_batch(include_str!("inspector.sql"))?;
        }
        if version < 7 {
            tx.execute_batch(include_str!("delivery.sql"))?;
        }
        if version < 8 {
            tx.execute_batch(include_str!("review.sql"))?;
        }
        if version < 9 {
            tx.execute_batch(include_str!("repeats.sql"))?;
        }
        if version < 10 {
            tx.execute_batch(include_str!("asset_catalog.sql"))?;
        }
        if version < 11 {
            tx.execute_batch(include_str!("plans.sql"))?;
        }
        if version < 12 {
            tx.execute_batch(include_str!("report.sql"))?;
        }
        if version < 13 {
            tx.execute_batch(include_str!("asset_tasks.sql"))?;
        }
        if version < 14 {
            tx.execute_batch(include_str!("human_auth.sql"))?;
        }
        if version < 15 {
            tx.execute_batch(include_str!("plan_clarifications.sql"))?;
        }
        if version < 16 {
            tx.execute_batch(include_str!("role_assets.sql"))?;
        }
        if version < 17 {
            tx.execute_batch(include_str!("manifest_contract.sql"))?;
        }
        if version < 18 {
            tx.execute_batch(include_str!("work_control.sql"))?;
        }
        if version < 19 {
            tx.execute_batch(include_str!("defects.sql"))?;
        }
        if version < 20 {
            tx.execute_batch(include_str!("acceptance_decisions.sql"))?;
        }
        if version < 21 {
            tx.execute_batch(include_str!("tool_broker.sql"))?;
        }
        if version < 22 {
            tx.execute_batch(include_str!("repeat_defect_waits.sql"))?;
        }
        if version < 23 {
            tx.execute_batch(include_str!("runner_revocations.sql"))?;
        }
        if version < 24 {
            tx.execute_batch(include_str!("plan_item_waits.sql"))?;
        }
        if version < 25 {
            tx.execute_batch(include_str!("formal_rule_changes.sql"))?;
        }
        if version < 26 {
            tx.execute_batch(include_str!("group_delivery.sql"))?;
        }
        if version < 27 {
            tx.execute_batch(include_str!("seal_regressions.sql"))?;
        }
        if version < 28 {
            tx.execute_batch(include_str!("group_repeats.sql"))?;
        }
        if version < 29 {
            tx.execute_batch(include_str!("fix_impact.sql"))?;
        }
        if version < 30 {
            tx.execute_batch(include_str!("grouped_formal_rule_changes.sql"))?;
            tx.pragma_update(None, "user_version", 30)?;
        }
        tx.execute(
            "UPDATE tool_operations SET state = 'unknown' WHERE state = 'dispatching'",
            [],
        )?;
        tx.commit()?;
        Ok(Self { db, evidence_dir })
    }

    pub(crate) fn intake(&mut self, request: Intake, now: i64) -> Result<(Task, bool), Error> {
        if !valid_text(&request.project_id, 128)
            || !valid_text(&request.source, 128)
            || request.source == review::INTERNAL_SOURCE
            || request.source == repeat::INTERNAL_SOURCE
            || request.source == plan::INTERNAL_SOURCE
            || request.source == asset_tasks::INTERNAL_SOURCE
            || request.source == defects::INTERNAL_SOURCE
            || request.source == rule_change::INTERNAL_SOURCE
            || request.source == seal_regression::INTERNAL_SOURCE
            || request.source == fix_impact::INTERNAL_SOURCE
            || request.role_id == crate::model::RoleId::Repeator
            || request.role_id == crate::model::RoleId::Asset
            || !valid_text(&request.external_id, 256)
            || !valid_text(&request.objective, 16_384)
        {
            return Err(Error::BadRequest("invalid intake fields"));
        }

        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let created = tx.execute(
            "INSERT INTO tasks (project_id, source, external_id, objective, status, created_at, role_id)
             VALUES (?1, ?2, ?3, ?4, 'received', ?5, ?6)
             ON CONFLICT (source, external_id) DO NOTHING",
            params![
                request.project_id,
                request.source,
                request.external_id,
                request.objective,
                now,
                request.role_id.as_str(),
            ],
        )? == 1;
        let task = tx.query_row(
            "SELECT id, project_id, objective, status, created_at, outcome, blocked_reason, role_id FROM tasks
             WHERE source = ?1 AND external_id = ?2",
            params![request.source, request.external_id],
            read_task,
        )?;
        if task.project_id != request.project_id
            || task.objective != request.objective
            || task.role_id != request.role_id.as_str()
        {
            return Err(Error::Conflict(
                "intake identity already has different content",
            ));
        }
        if created {
            event(&tx, task.id, None, "received", now)?;
        }
        tx.commit()?;
        Ok((task, created))
    }

    pub(crate) fn get(&self, id: i64) -> Result<Task, Error> {
        get_task(&self.db, id)
    }

    pub(crate) fn get_mcp_synthetic_task(&self, id: i64, project_id: &str) -> Result<Task, Error> {
        self.db.query_row(
            "SELECT id, project_id, objective, status, created_at, outcome, blocked_reason, role_id
             FROM tasks WHERE id = ?1 AND project_id = ?2 AND source = ?3 AND role_id = 'test-worker'",
            params![id, project_id, crate::mcp_api::INTERNAL_SOURCE], read_task,
        ).optional()?.ok_or(Error::NotFound)
    }

    pub(crate) fn history(&self, task: i64) -> Result<Vec<AttemptHistory>, Error> {
        self.get(task)?;
        let mut query = self.db.prepare(
            "SELECT id, runner_id, generation, status, lease_expires_at, outcome, evidence, load_failure, manifest, role_id, workspace_id, load_provenance, manifest_envelope
             FROM attempts WHERE task_id = ?1 ORDER BY generation",
        )?;
        let mut rows = query.query([task])?;
        let mut attempts = Vec::new();
        while let Some(row) = rows.next()? {
            let evidence = row.get::<_, Option<String>>(6)?;
            let manifest = row.get::<_, Option<String>>(8)?;
            let role_id: String = row.get(9)?;
            let envelope: Option<String> = row.get(12)?;
            let envelope = envelope.as_deref().map(serde_json::from_str).transpose()?;
            let manifest = manifest
                .as_deref()
                .map(serde_json::from_str)
                .transpose()?
                .map(|assets_manifest| IssuedManifest {
                    assets_manifest,
                    role_id: role_id.clone(),
                    envelope,
                });
            attempts.push(AttemptHistory {
                id: row.get(0)?,
                runner_id: row.get(1)?,
                generation: row.get(2)?,
                status: row.get(3)?,
                lease_expires_at: row.get(4)?,
                outcome: row.get(5)?,
                evidence: serde_json::from_str(evidence.as_deref().unwrap_or("[]"))?,
                load_failure: row.get(7)?,
                role_id,
                workspace_id: row.get(10)?,
                manifest,
                load_provenance: serde_json::from_str(&row.get::<_, String>(11)?)?,
            });
        }
        Ok(attempts)
    }

    pub(crate) fn outbox(&self, query: OutboxQuery) -> Result<Vec<OutboxEntry>, Error> {
        let after = query.after.unwrap_or(0);
        let limit = query.limit.unwrap_or(100);
        if after < 0 || !(1..=100).contains(&limit) {
            return Err(Error::BadRequest("invalid outbox page parameters"));
        }
        let mut statement = self.db.prepare(
            "SELECT o.id, e.kind, t.id, t.project_id, e.attempt_id, e.at, o.status
             FROM outbox o JOIN events e ON e.id = o.id JOIN tasks t ON t.id = e.task_id
             WHERE o.id > ?1 ORDER BY o.id LIMIT ?2",
        )?;
        let rows = statement.query_map(params![after, limit], |row| {
            Ok(OutboxEntry {
                id: row.get(0)?,
                kind: row.get(1)?,
                task_id: row.get(2)?,
                project_id: row.get(3)?,
                attempt_id: row.get(4)?,
                created_at: row.get(5)?,
                status: row.get(6)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub(crate) fn release(
        &mut self,
        id: i64,
        request: Release,
        now: i64,
        actor: &HumanActor,
    ) -> Result<Task, Error> {
        self.release_with_basis(id, request, now, actor, None)
    }

    pub(crate) fn release_with_basis(
        &mut self,
        id: i64,
        request: Release,
        now: i64,
        actor: &HumanActor,
        waiting_basis: Option<(i64, String)>,
    ) -> Result<Task, Error> {
        if !valid_text(&request.expectation, 16_384) || request.manifest.assets.len() > 128 {
            return Err(Error::BadRequest("invalid release fields"));
        }
        let mut seen = HashSet::new();
        for asset in &request.manifest.assets {
            if !valid_asset(asset) || !seen.insert(&asset.id) {
                return Err(Error::BadRequest("invalid or duplicate asset"));
            }
        }
        crate::role_assets::validate_manifest(&request.manifest.assets)?;
        let assets_json = serde_json::to_vec(&request.manifest.assets)?;
        if !valid_digest(&request.manifest.digest)
            || digest(&assets_json) != request.manifest.digest
        {
            return Err(Error::BadRequest(
                "manifest digest must match the serialized asset list",
            ));
        }
        let manifest = serde_json::to_string(&request.manifest)?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let task = get_task(&tx, id)?;
        rule_change::require_frozen_expectation(&tx, id, &request.expectation)?;
        let waiting_plan: Option<(i64, i64)> = tx.query_row(
            "SELECT i.version, (SELECT max(p.version) FROM leader_plans p WHERE p.task_id = i.task_id)
             FROM leader_plan_items i WHERE i.worker_task_id = ?1 AND i.item_wait_reason IS NOT NULL",
            [id], |row| Ok((row.get(0)?, row.get(1)?)),
        ).optional()?;
        match (waiting_plan, waiting_basis.as_ref()) {
            (Some((version, current)), Some((expected, basis)))
                if version == *expected && version == current && valid_text(basis, 2_048) =>
            {
                let prior: Option<String> = tx
                    .query_row(
                        "SELECT basis_reference FROM plan_item_wait_releases WHERE task_id = ?1",
                        [id],
                        |row| row.get(0),
                    )
                    .optional()?;
                if prior.as_ref().is_some_and(|prior| prior != basis) {
                    return Err(Error::Conflict(
                        "the waiting work item was released with a different basis",
                    ));
                }
            }
            (None, None) => {}
            _ => {
                return Err(Error::Conflict(
                    "waiting work item release requires its current plan version and new basis",
                ));
            }
        }
        if repeat::issued_context(&tx, id)?.is_some() {
            return Err(Error::Conflict(
                "repeat dispatch inputs are frozen by its schedule",
            ));
        }
        if seal_regression::claim_context(&tx, id)?.is_some() {
            return Err(Error::Conflict(
                "sealed regression dispatch inputs are frozen",
            ));
        }
        if defects::claim_context(&tx, id)?.is_some() {
            return Err(Error::Conflict(
                "defect verification dispatch inputs are frozen",
            ));
        }
        if fix_impact::claim_context(&tx, id)?.is_some() {
            return Err(Error::Conflict("fix impact dispatch inputs are frozen"));
        }
        if !asset_catalog::catalog_manifest_usable(&tx, &task.project_id, &request.manifest.assets)?
        {
            return Err(Error::Conflict(
                "release contains an unavailable catalog asset",
            ));
        }
        if task.status != "received" && task.blocked_reason.as_deref() != Some("asset_withdrawn") {
            let current: (Option<String>, Option<String>) = tx.query_row(
                "SELECT expectation, manifest FROM tasks WHERE id = ?1",
                [id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?;
            if current.0.as_deref() != Some(request.expectation.as_str())
                || current.1.as_deref() != Some(manifest.as_str())
            {
                return Err(Error::Conflict("task already has a different release"));
            }
            return Ok(task);
        }
        if tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM json_each(?1, '$.assets') asset
              JOIN asset_withdrawals w ON w.project_id = ?2
                AND w.asset_id = json_extract(asset.value, '$.id')
                AND w.version = json_extract(asset.value, '$.version')
                AND w.digest = json_extract(asset.value, '$.digest'))",
            params![manifest, task.project_id],
            |row| row.get::<_, bool>(0),
        )? {
            return Err(Error::Conflict(
                "release contains an asset withdrawn for this project",
            ));
        }
        tx.execute(
            "UPDATE tasks SET status = 'ready', blocked_reason = NULL, expectation = ?1, manifest = ?2
             WHERE id = ?3",
            params![request.expectation, manifest, id],
        )?;
        if let Some((version, basis)) = waiting_basis {
            tx.execute("INSERT INTO plan_item_wait_releases (task_id, plan_version, basis_reference, released_at)
                VALUES (?1, ?2, ?3, ?4) ON CONFLICT(task_id) DO NOTHING", params![id, version, basis, now])?;
            event(&tx, id, None, "planned_wait_released", now)?;
            actor.record(&tx, id, "planned_wait_released", now)?;
        } else {
            event(&tx, id, None, "released", now)?;
            actor.record(&tx, id, "release", now)?;
        }
        let task = get_task(&tx, id)?;
        tx.commit()?;
        Ok(task)
    }

    pub(crate) fn withdraw_asset(
        &mut self,
        asset: AssetRevision,
        now: i64,
    ) -> Result<(AssetWithdrawal, bool), Error> {
        if !valid_text(&asset.project_id, 128)
            || !valid_text(&asset.asset_id, 128)
            || !valid_text(&asset.version, 128)
            || !valid_digest(&asset.digest)
        {
            return Err(Error::BadRequest("invalid asset revision"));
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let identity = params![
            asset.project_id,
            asset.asset_id,
            asset.version,
            asset.digest
        ];
        let created = tx.execute(
            "INSERT INTO asset_withdrawals (project_id, asset_id, version, digest, withdrawn_at)
             VALUES (?1, ?2, ?3, ?4, ?5) ON CONFLICT DO NOTHING",
            params![
                asset.project_id,
                asset.asset_id,
                asset.version,
                asset.digest,
                now
            ],
        )? == 1;
        let withdrawn_at = if created {
            block_withdrawn_ready_tasks(&tx, now)?;
            now
        } else {
            tx.query_row(
                "SELECT withdrawn_at FROM asset_withdrawals
                 WHERE project_id = ?1 AND asset_id = ?2 AND version = ?3 AND digest = ?4",
                identity,
                |row| row.get(0),
            )?
        };
        tx.commit()?;
        Ok((
            AssetWithdrawal {
                asset,
                withdrawn_at,
            },
            created,
        ))
    }

    pub(crate) fn expire_leases(&mut self, now: i64) -> Result<(), Error> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        inspector::enqueue_expired_stops(&tx, now)?;
        tx.execute(
            "INSERT INTO events (task_id, attempt_id, kind, at)
             SELECT task_id, id, CASE WHEN status = 'running' THEN 'stop_pending' ELSE 'lease_expired' END, ?1
             FROM attempts WHERE status IN ('claimed', 'loaded', 'running') AND lease_expires_at <= ?1",
            [now],
        )?;
        let affected_tasks = tx.execute(
            "UPDATE tasks SET status = CASE WHEN status = 'running' THEN 'stop_pending' ELSE 'ready' END
             WHERE id IN (SELECT task_id FROM attempts
                          WHERE status IN ('claimed', 'loaded', 'running') AND lease_expires_at <= ?1)",
            [now],
        )?;
        tx.execute(
            "UPDATE attempts SET status = CASE WHEN status = 'running' THEN 'stop_pending' ELSE 'expired' END
             WHERE status IN ('claimed', 'loaded', 'running') AND lease_expires_at <= ?1",
            [now],
        )?;
        if affected_tasks != 0 {
            block_withdrawn_ready_tasks(&tx, now)?;
        }
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn claim(
        &mut self,
        request: ClaimRequest,
        now: i64,
        principal: &crate::runner_auth::RunnerPrincipal,
    ) -> Result<Option<Claim>, Error> {
        if !valid_text(&request.runner_id, 128) {
            return Err(Error::BadRequest("invalid runner id"));
        }
        if request
            .manifest_envelope_version
            .is_some_and(|version| version != crate::manifest_contract::VERSION)
        {
            return Err(Error::BadRequest(
                "unsupported issued manifest envelope version",
            ));
        }
        let unique: HashSet<_> = request.role_ids.iter().collect();
        if unique.is_empty() || unique.len() != request.role_ids.len() {
            return Err(Error::BadRequest(
                "runner roles must be nonempty and unique",
            ));
        }
        let binding = principal.binding();
        if let Some(binding) = binding {
            self.require_runner_valid(binding, now)?;
        }
        let projects = principal
            .claim_projects(&request)?
            .map(serde_json::to_string)
            .transpose()?;
        // Self-reported capabilities filter assignment only within the credential binding.
        let roles = serde_json::to_string(&request.role_ids)?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let task = tx
            .query_row(
                "SELECT id, project_id, objective, expectation, manifest, role_id FROM tasks
             WHERE status = 'ready' AND role_id IN (SELECT value FROM json_each(?1))
               AND (?2 IS NULL OR project_id IN (SELECT value FROM json_each(?2)))
               AND (?3 OR NOT EXISTS (SELECT 1 FROM defect_builds WHERE verification_task_id = tasks.id))
               AND (?4 OR NOT EXISTS (SELECT 1 FROM fixture_tool_scopes WHERE task_id = tasks.id))
               AND (?5 OR NOT EXISTS (SELECT 1 FROM seal_regression_members WHERE verification_task_id = tasks.id))
               AND (?6 OR NOT EXISTS (SELECT 1 FROM fix_impact_cases WHERE task_id = tasks.id))
               AND NOT EXISTS (SELECT 1 FROM seal_regression_disabled_tasks s WHERE s.task_id = tasks.id)
               AND NOT EXISTS (SELECT 1 FROM repeat_dispatch_blocks b WHERE b.task_id = tasks.id)
               AND id NOT IN (SELECT id FROM tasks_with_withdrawn_assets WHERE id = tasks.id)
               AND id NOT IN (SELECT id FROM tasks_with_unavailable_catalog_assets WHERE id = tasks.id)
             ORDER BY id LIMIT 1",
                params![roles, projects, request.defect_verification, request.manifest_envelope_version.is_some(), request.seal_verification, request.impact_verification],
                |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, String>(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get::<_, String>(4)?,
                        row.get::<_, String>(5)?,
                    ))
                },
            )
            .optional()?;
        let Some((task_id, project_id, objective, expectation, manifest, role_id)) = task else {
            return Ok(None);
        };
        let frozen_manifest: crate::model::Manifest = serde_json::from_str(&manifest)?;
        let review_source = review::claim_source(&tx, task_id)?;
        let repeat_context = repeat::issued_context(&tx, task_id)?;
        let defect_context = defects::claim_context(&tx, task_id)?;
        let seal_context = seal_regression::claim_context(&tx, task_id)?;
        let impact_context = fix_impact::claim_context(&tx, task_id)?;
        let tool_scope = tool_broker::issued_scope(&tx, task_id)?;
        let generation = tx.query_row(
            "SELECT coalesce(max(generation), 0) + 1 FROM attempts WHERE task_id = ?1",
            [task_id],
            |row| row.get(0),
        )?;
        let credential_expires_at = binding.and_then(|binding| binding.expires_at());
        let lease_expires_at = credential_expires_at.map_or(now + LEASE_SECONDS, |expires_at| {
            expires_at.min(now + LEASE_SECONDS)
        });
        tx.execute(
            "INSERT INTO attempts (task_id, runner_id, generation, lease_expires_at, status, manifest, role_id,
                                   runner_token_sha256, runner_credential_expires_at)
             VALUES (?1, ?2, ?3, ?4, 'claimed', ?5, ?6, ?7, ?8)",
            params![task_id, request.runner_id, generation, lease_expires_at, manifest, role_id,
                binding.map(|binding| binding.token_sha256()), credential_expires_at],
        )?;
        let attempt_id = tx.last_insert_rowid();
        let envelope = if request.manifest_envelope_version.is_some() {
            let issued = crate::manifest_contract::Envelope::issue(
                &project_id,
                task_id,
                attempt_id,
                &role_id,
                generation,
                &frozen_manifest.digest,
            )?;
            tx.execute(
                "UPDATE attempts SET manifest_envelope = ?1 WHERE id = ?2",
                params![serde_json::to_string(&issued)?, attempt_id],
            )?;
            Some(issued)
        } else {
            None
        };
        set_task_status(&tx, task_id, "claimed")?;
        event(&tx, task_id, Some(attempt_id), "claimed", now)?;
        tx.commit()?;
        Ok(Some(Claim {
            task_id,
            project_id,
            objective,
            expectation,
            attempt_id,
            generation,
            lease_expires_at,
            role_id: role_id.clone(),
            manifest: IssuedManifest {
                assets_manifest: frozen_manifest,
                role_id,
                envelope,
            },
            review_source,
            repeat_context,
            defect_context,
            seal_context,
            impact_context,
            tool_scope,
        }))
    }

    pub(crate) fn renew(&mut self, id: i64, fence: Fence, now: i64) -> Result<i64, Error> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let attempt = fenced_attempt(&tx, id, &fence)?;
        require_active(&attempt, now, &["claimed", "loaded", "running"])?;
        let credential_expires_at: Option<i64> = tx.query_row(
            "SELECT runner_credential_expires_at FROM attempts WHERE id = ?1",
            [id],
            |row| row.get(0),
        )?;
        let extended = attempt.lease_expires_at.max(now + LEASE_SECONDS);
        let expires = credential_expires_at.map_or(extended, |cap| cap.min(extended));
        tx.execute(
            "UPDATE attempts SET lease_expires_at = ?1 WHERE id = ?2",
            params![expires, id],
        )?;
        tx.commit()?;
        Ok(expires)
    }

    pub(crate) fn loaded(&mut self, id: i64, report: Loaded, now: i64) -> Result<(), Error> {
        if report
            .workspace_id
            .as_deref()
            .is_some_and(|id| !valid_workspace_id(id))
        {
            return Err(Error::BadRequest("invalid workspace id"));
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let attempt = fenced_attempt(&tx, id, &report.fence)?;
        require_active(&attempt, now, &["claimed", "loaded", "running"])?;
        let (serialized, workspace_id, role_id, recorded_provenance, envelope): (String, Option<String>, String, String, Option<String>) = tx.query_row(
            "SELECT manifest, workspace_id, role_id, load_provenance, manifest_envelope FROM attempts WHERE id = ?1",
            [id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)),
        )?;
        let manifest: crate::model::Manifest = serde_json::from_str(&serialized)?;
        if manifest.digest != report.manifest_digest || manifest.assets != report.assets {
            return Err(Error::Conflict(
                "loaded assets do not match the frozen manifest",
            ));
        }
        let envelope_matches = if let Some(envelope) = envelope {
            let envelope: crate::manifest_contract::Envelope = serde_json::from_str(&envelope)?;
            envelope.matches_receipt(
                report.manifest_id.as_deref(),
                report.manifest_envelope_digest.as_deref(),
            ) && report.workspace_id.is_some()
        } else {
            report.manifest_id.is_none() && report.manifest_envelope_digest.is_none()
        };
        if !envelope_matches {
            return Err(Error::Conflict(
                "receipt does not match the issued manifest envelope",
            ));
        }
        crate::role_assets::validate_loaded(
            &manifest.assets,
            &role_id,
            report.workspace_id.as_deref(),
            &report.load_provenance,
        )?;
        let provenance = serde_json::to_string(&report.load_provenance)?;
        if attempt.status == "claimed" {
            review::check_auditor_workspace(&tx, attempt.task_id, report.workspace_id.as_deref())?;
            asset_tasks::check_workspace(&tx, attempt.task_id, report.workspace_id.as_deref())?;
            if repeat::issued_context(&tx, attempt.task_id)?.is_some() {
                let new_workspace = report.workspace_id.as_deref().ok_or(Error::Conflict(
                    "repeat dispatch requires an independent workspace",
                ))?;
                if repeat::uses_source_workspace(&tx, attempt.task_id, new_workspace)? {
                    return Err(Error::Conflict(
                        "repeat dispatch cannot reuse its source workspace",
                    ));
                }
            }
            tx.execute(
                "UPDATE attempts SET loaded_assets = ?1, workspace_id = ?2, load_provenance = ?3 WHERE id = ?4",
                params![
                    serde_json::to_string(&report.assets)?,
                    report.workspace_id,
                    provenance,
                    id
                ],
            )?;
            transition(&tx, id, attempt.task_id, "loaded", now)?;
        } else if (report.workspace_id.is_some() && report.workspace_id != workspace_id)
            || provenance != recorded_provenance
        {
            return Err(Error::Conflict("receipt does not match the recorded load"));
        }
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn load_failed(
        &mut self,
        id: i64,
        report: LoadFailed,
        now: i64,
    ) -> Result<(), Error> {
        if !valid_text(&report.reason, 2_048) {
            return Err(Error::BadRequest("invalid load failure reason"));
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let attempt = fenced_attempt(&tx, id, &report.fence)?;
        if attempt.status == "blocked" {
            let reason: String = tx.query_row(
                "SELECT load_failure FROM attempts WHERE id = ?1",
                [id],
                |r| r.get(0),
            )?;
            return if report.reason == reason {
                Ok(())
            } else {
                Err(Error::Conflict("load failure already recorded"))
            };
        }
        require_active(&attempt, now, &["claimed"])?;
        tx.execute(
            "UPDATE attempts SET load_failure = ?1 WHERE id = ?2",
            params![report.reason, id],
        )?;
        transition(&tx, id, attempt.task_id, "blocked", now)?;
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn start(&mut self, id: i64, fence: Fence, now: i64) -> Result<(), Error> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let attempt = fenced_attempt(&tx, id, &fence)?;
        require_active(&attempt, now, &["loaded", "running"])?;
        if attempt.status == "loaded" {
            repeat::require_dispatchable(&tx, attempt.task_id)?;
            seal_regression::require_dispatchable(&tx, attempt.task_id)?;
            transition(&tx, id, attempt.task_id, "running", now)?;
        }
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn checkpoint(
        &mut self,
        id: i64,
        report: Checkpoint,
        now: i64,
    ) -> Result<(), Error> {
        let checkpoint = serde_json::to_string(&report.checkpoint)?;
        if checkpoint.len() > 32_768 {
            return Err(Error::BadRequest("checkpoint exceeds size limit"));
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let attempt = fenced_attempt(&tx, id, &report.fence)?;
        require_active(&attempt, now, &["running"])?;
        if tx.execute(
            "UPDATE attempts SET checkpoint = ?1 WHERE id = ?2 AND checkpoint IS NOT ?1",
            params![checkpoint, id],
        )? == 1
        {
            event(&tx, attempt.task_id, Some(id), "checkpoint", now)?;
        }
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn upload_evidence(
        &mut self,
        id: i64,
        report: EvidenceUpload,
        now: i64,
    ) -> Result<(), Error> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let attempt = fenced_attempt(&tx, id, &report.fence)?;
        require_active(&attempt, now, &["running"])?;
        evidence::validate_content(&report.content, &report.digest)?;
        let bytes = report.content.as_bytes();
        // A file published before a failed commit stays invisible to submission until a valid retry registers it.
        evidence::publish(&self.evidence_dir, id, &report.digest, bytes)?;
        let uploaded_at = crate::unix_seconds()?;
        require_active(&attempt, uploaded_at, &["running"])?;
        tx.execute(
            "INSERT INTO evidence_uploads (attempt_id, digest, size_bytes, uploaded_at)
             VALUES (?1, ?2, ?3, ?4) ON CONFLICT (attempt_id, digest) DO NOTHING",
            params![id, report.digest, bytes.len() as i64, uploaded_at],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn submit(&mut self, id: i64, report: Submission, now: i64) -> Result<Task, Error> {
        if report.evidence.len() > 16
            || (report.outcome != Outcome::Inconclusive && report.evidence.is_empty())
        {
            return Err(Error::BadRequest(
                "invalid evidence count for the given outcome",
            ));
        }
        let evidence = serde_json::to_string(&report.evidence)?;
        let outcome = report.outcome.as_str();
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let attempt = fenced_attempt(&tx, id, &report.fence)?;
        if attempt.status == "submitted" {
            if attempt.outcome.as_deref() != Some(outcome)
                || attempt.evidence.as_deref() != Some(evidence.as_str())
            {
                return Err(Error::Conflict("attempt has a different submission"));
            }
            return get_task(&tx, attempt.task_id);
        }
        require_active(&attempt, now, &["running"])?;
        review::check_auditor_submission(&tx, attempt.task_id, &report.evidence)?;
        for item in &report.evidence {
            let size: i64 = tx
                .query_row(
                    "SELECT size_bytes FROM evidence_uploads WHERE attempt_id = ?1 AND digest = ?2",
                    params![id, item.digest],
                    |row| row.get(0),
                )
                .optional()?
                .ok_or(Error::BadRequest(
                    "evidence was not uploaded for this attempt",
                ))?;
            let size = usize::try_from(size)
                .map_err(|_| Error::Internal("invalid evidence size".into()))?;
            evidence::verify(&self.evidence_dir, id, item, size)?;
        }
        let now = crate::unix_seconds()?;
        require_active(&attempt, now, &["running"])?;
        tx.execute(
            "UPDATE attempts SET evidence = ?1, outcome = ?2 WHERE id = ?3",
            params![evidence, outcome, id],
        )?;
        tx.execute(
            "UPDATE tasks SET outcome = ?1 WHERE id = ?2",
            params![outcome, attempt.task_id],
        )?;
        transition(&tx, id, attempt.task_id, "submitted", now)?;
        asset_tasks::capture_candidate(
            &tx,
            &self.evidence_dir,
            attempt.task_id,
            id,
            outcome,
            &report.evidence,
            now,
        )?;
        defects::capture_verification(
            &tx,
            &self.evidence_dir,
            attempt.task_id,
            id,
            outcome,
            &report.evidence,
            now,
        )?;
        seal_regression::capture_result(
            &tx,
            &self.evidence_dir,
            attempt.task_id,
            id,
            outcome,
            &report.evidence,
            now,
        )?;
        fix_impact::capture_result(
            &tx,
            &self.evidence_dir,
            attempt.task_id,
            id,
            outcome,
            &report.evidence,
            now,
        )?;
        let task = get_task(&tx, attempt.task_id)?;
        tx.commit()?;
        Ok(task)
    }

    pub(crate) fn revoke(&mut self, task: i64, request: Revoke, now: i64) -> Result<Task, Error> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let current = get_task(&tx, task)?;
        let attempt = tx
            .query_row(
                "SELECT status FROM attempts WHERE id = ?1 AND task_id = ?2",
                params![request.attempt_id, task],
                |row| row.get::<_, String>(0),
            )
            .optional()?;
        match attempt.as_deref() {
            Some("claimed" | "loaded" | "running") => {
                transition(&tx, request.attempt_id, task, "stop_pending", now)?;
                inspector::enqueue_stop(&tx, request.attempt_id, now)?;
            }
            Some("stop_pending") => return Ok(current),
            _ => {
                return Err(Error::Conflict(
                    "specified attempt has no active execution authority to revoke",
                ));
            }
        }
        let task = get_task(&tx, task)?;
        tx.commit()?;
        Ok(task)
    }

    pub(crate) fn requeue(&mut self, task: i64, report: Requeue, now: i64) -> Result<Task, Error> {
        if !report.side_effects_confirmed || !valid_text(&report.reconciliation_reference, 2_048) {
            return Err(Error::BadRequest(
                "requeue requires a positive external-effect check and its reference",
            ));
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if get_task(&tx, task)?.status != "stopped" {
            return Err(Error::Conflict(
                "task must have a confirmed stop before requeue",
            ));
        }
        if work_control::is_controlled(&tx, task)? {
            return Err(Error::Conflict("task requires a scoped execution handback"));
        }
        work_control::ensure_reconciled(&tx, task)?;
        let latest: i64 = tx.query_row(
            "SELECT id FROM attempts WHERE task_id = ?1 ORDER BY generation DESC LIMIT 1",
            [task],
            |row| row.get(0),
        )?;
        if latest != report.attempt_id {
            return Err(Error::Conflict(
                "reconciliation was not for the latest stopped attempt",
            ));
        }
        tx.execute(
            "UPDATE attempts SET reconciliation_reference = ?1 WHERE id = ?2",
            params![report.reconciliation_reference, latest],
        )?;
        event(
            &tx,
            task,
            Some(latest),
            "requeued_after_reconciliation",
            now,
        )?;
        set_task_status(&tx, task, "ready")?;
        block_withdrawn_ready_tasks(&tx, now)?;
        let task = get_task(&tx, task)?;
        tx.commit()?;
        Ok(task)
    }
}

fn valid_text(value: &str, max: usize) -> bool {
    !value.trim().is_empty() && value.len() <= max && !value.contains('\0')
}

fn valid_workspace_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

fn valid_asset(asset: &Asset) -> bool {
    valid_text(&asset.id, 128) && valid_text(&asset.version, 128) && valid_digest(&asset.digest)
}

fn read_task(row: &Row<'_>) -> rusqlite::Result<Task> {
    Ok(Task {
        id: row.get(0)?,
        project_id: row.get(1)?,
        objective: row.get(2)?,
        status: row.get(3)?,
        created_at: row.get(4)?,
        outcome: row.get(5)?,
        blocked_reason: row.get(6)?,
        role_id: row.get(7)?,
    })
}

fn get_task(db: &Connection, id: i64) -> Result<Task, Error> {
    db.query_row(
        "SELECT id, project_id, objective, status, created_at, outcome, blocked_reason, role_id FROM tasks WHERE id = ?1",
        [id],
        read_task,
    )
    .optional()?
    .ok_or(Error::NotFound)
}

fn event(
    tx: &Transaction<'_>,
    task: i64,
    attempt: Option<i64>,
    kind: &str,
    now: i64,
) -> Result<(), Error> {
    tx.execute(
        "INSERT INTO events (task_id, attempt_id, kind, at) VALUES (?1, ?2, ?3, ?4)",
        params![task, attempt, kind, now],
    )?;
    if matches!(kind, "received" | "submitted") {
        tx.execute(
            "INSERT INTO outbox (id) SELECT ?1 WHERE NOT EXISTS
             (SELECT 1 FROM reviews WHERE auditor_task_id = ?2 OR rework_task_id = ?2)
             AND NOT EXISTS (SELECT 1 FROM tasks WHERE id = ?2 AND source IN (?3, ?4))",
            params![
                tx.last_insert_rowid(),
                task,
                repeat::INTERNAL_SOURCE,
                plan::INTERNAL_SOURCE
            ],
        )?;
    }
    Ok(())
}

fn set_task_status(tx: &Transaction<'_>, task: i64, status: &str) -> Result<(), Error> {
    tx.execute(
        "UPDATE tasks SET status = ?1 WHERE id = ?2",
        params![status, task],
    )?;
    Ok(())
}

fn block_withdrawn_ready_tasks(tx: &Transaction<'_>, now: i64) -> Result<(), Error> {
    tx.execute(
        "INSERT INTO events (task_id, kind, at)
         SELECT t.id, 'blocked_asset_withdrawn', ?1 FROM tasks t
         WHERE t.status = 'ready' AND (
            EXISTS (SELECT 1 FROM tasks_with_withdrawn_assets w WHERE w.id = t.id)
            OR EXISTS (SELECT 1 FROM tasks_with_unavailable_catalog_assets c WHERE c.id = t.id))",
        [now],
    )?;
    tx.execute(
        "UPDATE tasks SET status = 'blocked', blocked_reason = 'asset_withdrawn'
         WHERE status = 'ready' AND (
            EXISTS (SELECT 1 FROM tasks_with_withdrawn_assets w WHERE w.id = tasks.id)
            OR EXISTS (SELECT 1 FROM tasks_with_unavailable_catalog_assets c WHERE c.id = tasks.id))",
        [],
    )?;
    Ok(())
}

fn transition(
    tx: &Transaction<'_>,
    id: i64,
    task: i64,
    status: &str,
    now: i64,
) -> Result<(), Error> {
    tx.execute(
        "UPDATE attempts SET status = ?1 WHERE id = ?2",
        params![status, id],
    )?;
    set_task_status(tx, task, status)?;
    event(tx, task, Some(id), status, now)
}

fn fenced_attempt(tx: &Transaction<'_>, id: i64, fence: &Fence) -> Result<Attempt, Error> {
    let row = tx
        .query_row(
            "SELECT task_id, status, lease_expires_at, outcome, evidence, runner_id, generation, role_id
         FROM attempts WHERE id = ?1",
            [id],
            |row| {
                Ok((
                    Attempt {
                        task_id: row.get(0)?,
                        status: row.get(1)?,
                        lease_expires_at: row.get(2)?,
                        outcome: row.get(3)?,
                        evidence: row.get(4)?,
                    },
                    row.get::<_, String>(5)?,
                    row.get::<_, i64>(6)?,
                    row.get::<_, String>(7)?,
                ))
            },
        )
        .optional()?
        .ok_or(Error::NotFound)?;
    if row.1 != fence.runner_id
        || row.2 != fence.generation
        || fence.role_id.is_some_and(|role| role.as_str() != row.3)
    {
        return Err(Error::Conflict(
            "execution authority does not match this attempt",
        ));
    }
    Ok(row.0)
}

fn require_active(attempt: &Attempt, now: i64, statuses: &[&str]) -> Result<(), Error> {
    if attempt.lease_expires_at <= now || !statuses.contains(&attempt.status.as_str()) {
        return Err(Error::Conflict(
            "attempt is expired or has an incompatible state",
        ));
    }
    Ok(())
}
