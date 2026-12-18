use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{
    Store, asset_catalog, event, get_task,
    human::HumanActor,
    inspector, transition, valid_asset, valid_text, valid_workspace_id, work_control,
    workspace_auth::require_workspace_permission,
    workspace_business_duties::BusinessDutyTarget,
    workspace_scope::{WorkspaceScope, task_scope},
};
use crate::model::{Error, Manifest, RoleId};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DirectRelease {
    pub expected_scope_version: i64,
    pub target_build: String,
    pub target_environment: String,
    pub expectation: String,
    pub manifest: Manifest,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TransferRequest {
    pub expected_scope_version: i64,
    pub target_project_id: String,
    pub request_key: String,
    pub reason: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TransferCompletion {
    pub expected_scope_version: i64,
    pub request_key: String,
    pub reconciliation_reference: Option<String>,
}

pub(super) fn scoped_leader_plan_source(
    db: &Connection,
    root_scope: &WorkspaceScope,
    legacy_project: &str,
    leader: i64,
    attempt: i64,
) -> Result<WorkspaceScope, Error> {
    let project_matches: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM workspace_legacy_projects
         WHERE legacy_project_id=?1 AND workspace_id=?2 AND delivery_project_id=?3)",
        params![legacy_project, root_scope.workspace_id, root_scope.delivery_project_id],
        |row| row.get(0),
    )?;
    let current = task_scope(db, leader)?.ok_or(Error::NotFound)?;
    let source = evidence_scope(db, leader, attempt)?;
    if !project_matches
        || current != source
        || source.workspace_id != root_scope.workspace_id
        || source.delivery_project_id != root_scope.delivery_project_id
    {
        return Err(Error::Conflict("release proposal belongs to a different task scope"));
    }
    Ok(source)
}

pub(super) fn release_duty_target(
    db: &Connection,
    task: i64,
    demand_delivery: bool,
) -> Result<BusinessDutyTarget, Error> {
    let scope = task_scope(db, task)?.ok_or(Error::NotFound)?;
    let (version, leader, attempt, project, proposal): (i64, i64, i64, String, String) = db.query_row(
        "SELECT p.version,p.leader_task_id,p.leader_attempt_id,p.project_id,p.proposal_digest
         FROM leader_plans p JOIN tasks root ON root.id=p.task_id AND root.role_id='test-leader'
         JOIN attempts a ON a.id=p.leader_attempt_id AND a.task_id=p.leader_task_id
         JOIN evidence_uploads u ON u.attempt_id=a.id AND u.digest=p.proposal_digest
         WHERE p.task_id=?1 AND p.version=(SELECT max(version) FROM leader_plans WHERE task_id=p.task_id)
           AND p.status='proposed' AND a.status='submitted' AND a.role_id='test-leader'",
        [task],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)),
    ).optional()?.ok_or(Error::Conflict("there is no current submitted release proposal"))?;
    // A clarification can produce a proposal from a separate Leader task.
    let source = scoped_leader_plan_source(db, &scope, &project, leader, attempt)?;
    if !crate::evidence::valid_digest(&proposal) {
        return Err(Error::Conflict("invalid frozen proposal digest"));
    }
    let binding = json!({
        "root":task, "scope":scope, "version":version, "leader_task":leader,
        "leader_attempt":attempt, "leader_scope":source,
        "proposal_digest":proposal, "demand_delivery":demand_delivery,
    });
    Ok(BusinessDutyTarget {
        task_id: task,
        object_kind: "leader_plan",
        object_id: task,
        binding_digest: crate::evidence::digest(&serde_json::to_vec(&binding)?),
    })
}

pub(super) fn frozen_attempt_scope(
    db: &Connection,
    attempt: i64,
) -> Result<Option<WorkspaceScope>, Error> {
    Ok(db.query_row(
        "SELECT workspace_id,project_id,scope_version FROM attempt_delivery_scopes WHERE attempt_id=?1",
        [attempt], |row| Ok(WorkspaceScope {workspace_id:row.get(0)?, delivery_project_id:row.get(1)?, scope_version:row.get(2)?}),
    ).optional()?)
}

pub(super) fn evidence_scope(
    db: &Connection,
    task: i64,
    attempt: i64,
) -> Result<WorkspaceScope, Error> {
    if !db.query_row(
        "SELECT EXISTS(SELECT 1 FROM attempts WHERE task_id=?1 AND id=?2)",
        params![task, attempt],
        |r| r.get::<_, bool>(0),
    )? {
        return Err(Error::NotFound);
    }
    if let Some(frozen) = frozen_attempt_scope(db, attempt)? {
        return Ok(frozen);
    }
    task_scope(db, task)?
        .filter(|scope| scope.scope_version == 1)
        .ok_or(Error::NotFound)
}
fn direct_scope(db: &Connection, task: i64) -> Result<WorkspaceScope, Error> {
    let origin_is_direct: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM tasks WHERE id=?1 AND project_id IS NULL)",
        [task],
        |row| row.get(0),
    )?;
    if !origin_is_direct {
        return Err(Error::NotFound);
    }
    task_scope(db, task)?.ok_or(Error::NotFound)
}

fn permit_task(
    db: &Connection,
    actor: &str,
    action: &str,
    task: i64,
    scope: &WorkspaceScope,
) -> Result<(), Error> {
    require_workspace_permission(
        db,
        actor,
        action,
        &scope.workspace_id,
        scope.delivery_project_id.as_deref(),
        "task",
        &task.to_string(),
    )
}

fn target_policy(
    db: &Connection,
    actor: &str,
    scope: &WorkspaceScope,
    target: &str,
) -> Result<i64, Error> {
    require_workspace_permission(
        db,
        actor,
        "task.transfer_in",
        &scope.workspace_id,
        Some(target),
        "project",
        target,
    )?;
    db.query_row(
        "SELECT policy_version FROM workspace_projects WHERE workspace_id=?1 AND id=?2
        AND status='active' AND delivery_type='iteration'",
        params![scope.workspace_id, target],
        |row| row.get(0),
    )
    .optional()?
    .ok_or(Error::Conflict(
        "target must be an active iteration in the same workspace",
    ))
}

fn transfer_status(db: &Connection, task: i64, key: &str) -> Result<Value, Error> {
    db.query_row("SELECT source_version,target_project_id,attempt_id,generation,requested_at,completed_at,
                         requested_by,reason,completed_by,reconciliation_reference
                  FROM workspace_scope_transfers WHERE task_id=?1 AND request_key=?2", params![task,key], |row| {
        let done: Option<i64> = row.get(5)?;
        let source: i64 = row.get(0)?;
        Ok(json!({"task_id":task,"request_key":key,"source_version":source,
          "target_project_id":row.get::<_,String>(1)?,"attempt_id":row.get::<_,Option<i64>>(2)?,
          "generation":row.get::<_,Option<i64>>(3)?,"requested_at":row.get::<_,i64>(4)?,
          "completed_at":done,"requested_by":row.get::<_,String>(6)?,"reason":row.get::<_,String>(7)?,
          "completed_by":row.get::<_,Option<String>>(8)?,"reconciliation_reference":row.get::<_,Option<String>>(9)?,
          "state":if done.is_some() {"completed"} else {"pending"} }))
    }).optional()?.ok_or(Error::NotFound)
}

impl Store {
    pub(crate) fn set_workspace_direct(&mut self, enabled: bool) {
        self.workspace_direct_enabled = enabled;
    }

    pub(crate) fn require_workspace_direct(&self) -> Result<(), Error> {
        if self.workspace_direct_enabled {
            Ok(())
        } else {
            Err(Error::NotFound)
        }
    }

    pub(crate) fn direct_actor(
        &self,
        task: i64,
        actor: &str,
        action: &str,
        role: &str,
    ) -> Result<HumanActor, Error> {
        self.require_workspace_direct()?;
        let scope = task_scope(&self.db, task)?.ok_or(Error::NotFound)?;
        permit_task(&self.db, actor, action, task, &scope)?;
        Ok(HumanActor::workspace(actor, role, scope.scope_version))
    }

    pub(crate) fn workspace_control_actor(&self, task:i64, actor:&str) -> Result<HumanActor,Error> {
        let base=if super::workspace_memberships::is_authoritative(&self.db)? {"task.read"} else {"task.control"};
        self.direct_actor(task,actor,base,"leader")
    }

    pub(crate) fn require_current_attempt_scope(
        &self,
        task: i64,
        attempt: i64,
    ) -> Result<(), Error> {
        let frozen = evidence_scope(&self.db, task, attempt)?;
        if task_scope(&self.db, task)?.as_ref() != Some(&frozen) {
            return Err(Error::Conflict(
                "attempt belongs to a historical task scope",
            ));
        }
        Ok(())
    }
    pub(crate) fn direct_review_task(&self, review: i64) -> Result<i64, Error> {
        let record = super::review::read_review(&self.db, review)?;
        let original = evidence_scope(&self.db, record.source_task_id, record.source_attempt_id)?;
        if task_scope(&self.db, record.source_task_id)?.as_ref() != Some(&original) {
            return Err(Error::Conflict("review belongs to a historical task scope"));
        }
        Ok(record.source_task_id)
    }

    pub(crate) fn workspace_archived_report(
        &self,
        review: i64,
        actor: &str,
    ) -> Result<Value, Error> {
        let record = super::review::read_review(&self.db, review)?;
        let scope = evidence_scope(&self.db, record.source_task_id, record.source_attempt_id)?;
        permit_task(
            &self.db,
            actor,
            if super::workspace_memberships::is_authoritative(&self.db)? { "workspace.report.archived.read" } else { "report_snapshot.read" },
            record.source_task_id,
            &scope,
        )?;
        self.report_snapshot(review)
    }

    pub(crate) fn release_direct(
        &mut self,
        task: i64,
        actor: &str,
        input: DirectRelease,
        now: i64,
    ) -> Result<Value, Error> {
        self.require_workspace_direct()?;
        if !valid_text(&input.target_build, 128)
            || !valid_text(&input.target_environment, 128)
            || !valid_text(&input.expectation, 16_384)
            || input.manifest.assets.len() > 64
            || !input.manifest.assets.iter().all(valid_asset)
            || crate::evidence::digest(&serde_json::to_vec(&input.manifest.assets)?)
                != input.manifest.digest
        {
            return Err(Error::BadRequest("invalid frozen target or manifest"));
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let scope = task_scope(&tx, task)?.ok_or(Error::NotFound)?;
        permit_task(&tx, actor, "task.release", task, &scope)?;
        if scope.scope_version != input.expected_scope_version {
            return Err(Error::Conflict("workspace scope version changed"));
        }
        if tx.query_row("SELECT EXISTS(SELECT 1 FROM workspace_scope_transfers WHERE task_id=?1 AND completed_at IS NULL)", [task], |row|row.get::<_,bool>(0))? {
            return Err(Error::Conflict("task transfer is pending"));
        }
        let current = get_task(&tx, task)?;
        if !matches!(current.role_id.as_str(), "test-worker" | "test-auditor") {
            return Err(Error::Conflict(
                "local workspace execution requires a worker or auditor",
            ));
        }
        let manifest = serde_json::to_string(&input.manifest)?;
        let prior: Option<(String,String,String,String)> = tx.query_row(
            "SELECT target_build,target_environment,expectation,manifest FROM workspace_task_baselines
             WHERE task_id=?1 AND scope_version=?2", params![task,scope.scope_version],
            |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?)),
        ).optional()?;
        let candidate = (
            input.target_build,
            input.target_environment,
            input.expectation,
            manifest,
        );
        if let Some(prior) = prior {
            return if prior == candidate {
                Ok(
                    json!({"task_id":task,"scope_version":scope.scope_version,"status":current.status}),
                )
            } else {
                Err(Error::Conflict(
                    "scope already has a different frozen release",
                ))
            };
        }
        if current.status != "received" {
            return Err(Error::Conflict(
                "only a received task can freeze a new release",
            ));
        }
        let project: Option<(i64, String)> = if let Some(id) = &scope.delivery_project_id {
            Some(tx.query_row(
                "SELECT p.policy_version,m.legacy_project_id FROM workspace_projects p JOIN workspace_legacy_projects m
                 ON m.workspace_id=p.workspace_id AND m.delivery_project_id=p.id WHERE p.workspace_id=?1 AND p.id=?2",
                 params![scope.workspace_id,id], |r|Ok((r.get(0)?,r.get(1)?)),
            ).optional()?.ok_or(Error::Conflict("project has no registered execution mapping"))?)
        } else {
            None
        };
        if !asset_catalog::catalog_manifest_usable(
            &tx,
            project.as_ref().map_or("", |p| p.1.as_str()),
            &input.manifest.assets,
        )? {
            return Err(Error::Conflict(
                "selected assets are unavailable under this scope",
            ));
        }
        tx.execute(
            "INSERT INTO workspace_task_baselines VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
            params![
                task,
                scope.scope_version,
                scope.workspace_id,
                scope.delivery_project_id,
                project.map(|p| p.0),
                candidate.0,
                candidate.1,
                candidate.2,
                candidate.3,
                actor,
                now
            ],
        )?;
        tx.execute("UPDATE tasks SET status='ready',expectation=?2,manifest=?3,blocked_reason=NULL WHERE id=?1",
            params![task,candidate.2,candidate.3])?;
        if tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM tasks_with_withdrawn_assets WHERE id=?1)
              OR EXISTS(SELECT 1 FROM tasks_with_unavailable_catalog_assets WHERE id=?1)",
            [task],
            |r| r.get::<_, bool>(0),
        )? {
            return Err(Error::Conflict(
                "assets cannot be assigned under the current release scope",
            ));
        }
        event(&tx, task, None, "workspace_task_released", now)?;
        HumanActor::workspace(actor, "leader", scope.scope_version)
            .record(&tx, task, "release", now)?;
        tx.commit()?;
        Ok(json!({"task_id":task,"scope_version":scope.scope_version,"status":"ready"}))
    }

    pub(crate) fn request_scope_transfer(
        &mut self,
        task: i64,
        actor: &str,
        input: TransferRequest,
        now: i64,
    ) -> Result<Value, Error> {
        self.require_workspace_direct()?;
        if !valid_workspace_id(&input.request_key) || !valid_text(&input.reason, 2048) {
            return Err(Error::BadRequest("a transfer key and reason are required"));
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        super::task_lifecycle::ensure_dispatch(&tx,task)?;
        let scope = direct_scope(&tx, task)?;
        let origin = WorkspaceScope {
            delivery_project_id: None,
            scope_version: input.expected_scope_version,
            ..scope.clone()
        };
        permit_task(&tx, actor, "task.transfer_out", task, &origin)?;
        let policy = target_policy(&tx, actor, &origin, &input.target_project_id)?;
        match transfer_status(&tx, task, &input.request_key) {
            Ok(record)
                if record["target_project_id"] == input.target_project_id
                    && record["requested_by"] == actor
                    && record["reason"] == input.reason
                    && record["source_version"] == input.expected_scope_version =>
            {
                return Ok(record);
            }
            Ok(_) => {
                return Err(Error::Conflict(
                    "transfer key already has different parameters",
                ));
            }
            Err(Error::NotFound) => (),
            Err(error) => return Err(error),
        }
        if scope.scope_version != input.expected_scope_version
            || scope.delivery_project_id.is_some()
        {
            return Err(Error::Conflict("workspace source scope changed"));
        }
        let running = self_transfer_attempt(&tx, task)?;
        let current = get_task(&tx, task)?;
        if current.role_id != RoleId::Worker.as_str() || current.status == "submitted" {
            return Err(Error::Conflict(
                "completed work is shared by its frozen report; only in-flight worker tasks can transfer",
            ));
        }
        if tx.query_row("SELECT EXISTS(SELECT 1 FROM workspace_scope_transfers WHERE task_id=?1 AND completed_at IS NULL)",[task],|r|r.get::<_,bool>(0))? {
            return Err(Error::Conflict("another transfer is pending"));
        }
        if let Some((attempt, _, ref status)) = running {
            if matches!(status.as_str(), "claimed" | "loaded" | "running") {
                transition(&tx, attempt, task, "stop_pending", now)?;
                inspector::enqueue_stop(&tx, attempt, now)?;
            } else if !matches!(status.as_str(), "stop_pending" | "stopped") {
                return Err(Error::Conflict(
                    "prior attempt needs physical stop reconciliation",
                ));
            }
        }
        tx.execute("INSERT INTO workspace_scope_transfers(task_id,source_version,workspace_id,target_project_id,
            target_policy_version,request_key,requested_by,reason,attempt_id,generation,requested_at)
            VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
            params![task,scope.scope_version,scope.workspace_id,input.target_project_id,policy,input.request_key,actor,input.reason,
                running.as_ref().map(|r|r.0),running.as_ref().map(|r|r.1),now])?;
        event(
            &tx,
            task,
            running.as_ref().map(|r| r.0),
            "workspace_transfer_requested",
            now,
        )?;
        HumanActor::workspace(actor, "leader", scope.scope_version).record(
            &tx,
            task,
            "transfer_requested",
            now,
        )?;
        let response = transfer_status(&tx, task, &input.request_key)?;
        tx.commit()?;
        Ok(response)
    }

    pub(crate) fn complete_scope_transfer(
        &mut self,
        task: i64,
        actor: &str,
        input: TransferCompletion,
        now: i64,
    ) -> Result<Value, Error> {
        self.require_workspace_direct()?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        super::task_lifecycle::ensure_dispatch(&tx,task)?;
        let current = direct_scope(&tx, task)?;
        let record = transfer_status(&tx, task, &input.request_key)?;
        let origin = WorkspaceScope {
            delivery_project_id: None,
            scope_version: input.expected_scope_version,
            ..current.clone()
        };
        permit_task(&tx, actor, "task.transfer_out", task, &origin)?;
        let target = record["target_project_id"]
            .as_str()
            .ok_or(Error::NotFound)?;
        let current_policy = target_policy(&tx, actor, &origin, target)?;
        if record["source_version"] != input.expected_scope_version {
            return Err(Error::Conflict("transfer source version changed"));
        }
        if record["state"] == "completed" {
            return if record["completed_by"] == actor
                && record["reconciliation_reference"] == json!(input.reconciliation_reference)
            {
                Ok(record)
            } else {
                Err(Error::Conflict(
                    "transfer completion differs from the committed decision",
                ))
            };
        }
        let saved_policy: i64 = tx.query_row("SELECT target_policy_version FROM workspace_scope_transfers WHERE task_id=?1 AND source_version=?2",
            params![task,origin.scope_version], |r|r.get(0))?;
        if current.scope_version != origin.scope_version
            || current.delivery_project_id.is_some()
            || saved_policy != current_policy
        {
            return Err(Error::Conflict("source scope or target policy changed"));
        }
        let attempt = record["attempt_id"].as_i64();
        if let Some(id) = attempt {
            let confirmed: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM attempts WHERE id=?1 AND task_id=?2
                 AND generation=?3 AND status='stopped' AND stop_receipt IS NOT NULL AND
                 generation=(SELECT MAX(generation) FROM attempts WHERE task_id=?2))",
                params![id, task, record["generation"].as_i64()],
                |row| row.get(0),
            )?;
            if !confirmed {
                return Err(Error::Conflict("wait for the independent stop receipt"));
            }
            if !input
                .reconciliation_reference
                .as_deref()
                .is_some_and(|s| valid_text(s, 2048))
            {
                return Err(Error::BadRequest(
                    "an external-effect reconciliation reference is required",
                ));
            }
        }
        work_control::ensure_reconciled(&tx, task)?;
        let next = current.scope_version + 1;
        tx.execute(
            "UPDATE task_scopes SET delivery_project_id=?2,scope_version=?3 WHERE task_id=?1",
            params![task, target, next],
        )?;
        tx.execute(
            "INSERT INTO task_scope_history VALUES(?1,?2,?3,NULL,?3,?4,?5,?6,?7)",
            params![
                task,
                next,
                current.workspace_id,
                target,
                actor,
                record["reason"].as_str(),
                now
            ],
        )?;
        tx.execute("UPDATE tasks SET status='received',expectation=NULL,manifest=NULL,blocked_reason=NULL WHERE id=?1",[task])?;
        tx.execute("UPDATE workspace_scope_transfers SET completed_by=?3,reconciliation_reference=?4,completed_at=?5
             WHERE task_id=?1 AND source_version=?2",params![task,current.scope_version,actor,input.reconciliation_reference,now])?;
        event(&tx, task, attempt, "workspace_transfer_completed", now)?;
        HumanActor::workspace(actor, "leader", next).record(
            &tx,
            task,
            "transfer_completed",
            now,
        )?;
        let result = transfer_status(&tx, task, &input.request_key)?;
        tx.commit()?;
        Ok(result)
    }

    pub(crate) fn direct_details(
        &self,
        task: i64,
        actor: &str,
        platform_reader: bool,
    ) -> Result<Value, Error> {
        self.require_workspace_direct()?;
        let scope = task_scope(&self.db, task)?;
        if !platform_reader {
            permit_task(
                &self.db,
                actor,
                "task.read",
                task,
                scope.as_ref().ok_or(Error::NotFound)?,
            )?;
        }
        let view = self.workbench_task_view(actor, task, platform_reader)?;
        let Some(scope) = scope else {
            return Ok(
                json!({"task":view,"attempts":[],"baselines":[],"reviews":[],"execution_state":"automation"}),
            );
        };
        let grouped_demand = view["role_id"] == "test-leader" && self.db.query_row(
            "SELECT NOT EXISTS(SELECT 1 FROM leader_plans WHERE leader_task_id=?1 AND task_id<>?1)
                AND NOT EXISTS(SELECT 1 FROM leader_plan_clarifications WHERE followup_leader_task_id=?1)",
            [task], |row| row.get::<_, bool>(0),
        )?;
        let progress = if let Some(progress) = super::projects::master_progress(&self.db,task)? {
            progress
        } else if grouped_demand {
            self.workspace_demand_stages(task)?
        } else {
            self.workspace_stage_records(task, &scope, view["role_id"] == "test-worker")?
        };
        let mut baselines = Vec::new();
        let attempts = self.history(task)?;
        let mut visible_attempts = Vec::new();
        for mut attempt in attempts {
            let frozen = match evidence_scope(&self.db, task, attempt.id) {
                Ok(frozen) => frozen,
                Err(Error::NotFound) => continue,
                Err(error) => return Err(error),
            };
            let raw = permit_task(&self.db, actor, "task.evidence.read", task, &frozen).is_ok();
            let summary = permit_task(&self.db, actor, "workspace.evidence.summary.read", task, &frozen).is_ok();
            if raw || summary {
                if raw && attempt.status == "stopped" {
                    let mut stmt=self.db.prepare("SELECT digest FROM evidence_uploads WHERE attempt_id=?1 ORDER BY uploaded_at,digest LIMIT 16")?;
                    let references = stmt.query_map([attempt.id], |row| {
                        let digest: String = row.get(0)?;
                        Ok(crate::model::Evidence {
                            reference: format!("{digest}.json"),
                            digest,
                        })
                    })?;
                    attempt.evidence = references.collect::<Result<_, _>>()?;
                }
                let baseline = if raw {
                    "SELECT json_object('scope_version',scope_version,'project_id',project_id,
                      'target_build',target_build,'target_environment',target_environment,'expectation',expectation,'manifest',json(manifest))
                      FROM workspace_task_baselines WHERE task_id=?1 AND scope_version=?2"
                } else {
                    "SELECT json_object('scope_version',scope_version,'project_id',project_id,
                      'target_build',target_build)
                      FROM workspace_task_baselines WHERE task_id=?1 AND scope_version=?2"
                };
                baselines.push(self.db.query_row(baseline,params![task,frozen.scope_version],|r|r.get::<_,String>(0))
                    .optional()?.map(|data|serde_json::from_str::<Value>(&data)).transpose()?);
                let mut observed: Vec<Value> = Vec::new();
                for proof in &attempt.evidence {
                    let compact: bool = self.db.query_row(
                        "SELECT EXISTS(SELECT 1 FROM evidence_uploads WHERE attempt_id=?1 AND digest=?2 AND size_bytes<=65536)",
                        params![attempt.id,proof.digest], |row| row.get(0)
                    )?;
                    if compact {
                        let document = self
                            .workspace_scoped_evidence(task, attempt.id, &proof.digest)
                            .ok()
                            .and_then(|raw| serde_json::from_slice::<Value>(&raw).ok());
                        if let Some(build) = document
                            .as_ref()
                            .and_then(super::projects::observed_build)
                        {
                            if raw {
                                observed.push(json!({"build":build,"digest":proof.digest}));
                            } else if !observed.iter().any(|item|item["build"]==build) {
                                observed.push(json!({"build":build}));
                            }
                        }
                    }
                }
                let attempt = if raw { serde_json::to_value(attempt)? } else {
                    json!({"id":attempt.id,"generation":attempt.generation,"status":attempt.status,
                      "outcome":attempt.outcome,"evidence":[]})
                };
                visible_attempts.push(json!({"scope":frozen,"attempt":attempt,"observed_builds":observed,"summary_only":!raw}));
            }
        }
        let full_review_access = ["report_snapshot.read","task.review.create","task.review.decide","task.accept"]
            .into_iter().any(|action| permit_task(&self.db, actor, action, task, &scope).is_ok());
        let summary_review_access = ["workspace.report.archived.read","workspace.evidence.summary.read"].into_iter()
            .any(|action|permit_task(&self.db, actor, action, task, &scope).is_ok());
        let now=crate::unix_seconds()?;
        let member_authority = super::workspace_memberships::is_authoritative(&self.db)?;
        let reviews = if full_review_access || summary_review_access {
            let mut stmt = self
                .db
                .prepare("SELECT id FROM reviews WHERE source_task_id=?1 ORDER BY id")?;
            let ids = stmt.query_map([task], |r| r.get(0))?;
            let mut visible = Vec::new();
            for id in ids {
                let mut review = self.review(id?)?;
                let evidence = match evidence_scope(&self.db, task, review.source_attempt_id) {
                    Ok(scope) => scope,
                    Err(Error::NotFound) => continue,
                    Err(error) => return Err(error),
                };
                if !full_review_access {
                    if evidence != scope || !matches!(review.status.as_str(),
                        "awaiting_acceptance" | "rework_requested" | "archived")
                    { continue; }
                    review.source_evidence.clear();
                    review.review_note=None;
                    review.acceptance_note=None;
                    review.acceptance_resolution=None;
                } else if permit_task(&self.db, actor, "task.evidence.read", task, &evidence).is_err() {
                    if evidence.scope_version != scope.scope_version { continue; }
                    review.source_evidence.clear();
                } else if member_authority {
                    review.source_evidence.retain(|proof|
                        super::workspace_duties::require_evidence_duty(
                            &self.db, actor, task, review.source_attempt_id, &proof.digest, now,
                        ).is_ok());
                }
                visible.push(review);
            }
            visible
        } else {
            Vec::new()
        };
        let pending:Option<String> = self.db.query_row("SELECT request_key FROM workspace_scope_transfers WHERE task_id=?1 AND completed_at IS NULL",[task],|r|r.get(0)).optional()?;
        let transfer = if permit_task(&self.db, actor, "task.transfer_out", task, &scope).is_ok() {
            pending
                .map(|key| transfer_status(&self.db, task, &key))
                .transpose()?
        } else {
            None
        };
        let latest_review = reviews.last();
        let auditor_submitted = latest_review
            .map(|review| {
                self.get(review.auditor_task_id)
                    .map(|audit| audit.status == "submitted")
            })
            .transpose()?
            .unwrap_or(false);
        let audit = {
            let mut stmt=self.db.prepare("SELECT actor_id,action,at FROM workspace_task_decisions WHERE task_id=?1 AND scope_version=?2 ORDER BY event_id")?;
            stmt.query_map(params![task, scope.scope_version], |r| {
                Ok(json!({"actor_id":r.get::<_,String>(0)?,
                "action":r.get::<_,String>(1)?,"at":r.get::<_,i64>(2)?}))
            })?
            .collect::<Result<Vec<_>, _>>()?
        };
        let defect_ids = {
            let mut stmt = self
                .db
                .prepare("SELECT id FROM product_defects WHERE source_task_id=?1 ORDER BY id")?;
            stmt.query_map([task], |r| r.get::<_, i64>(0))?
                .collect::<Result<Vec<_>, _>>()?
        };
        let defects = if scope.scope_version == 1 {
            defect_ids
                .into_iter()
                .map(|id| self.defect(id))
                .collect::<Result<Vec<_>, _>>()?
        } else {
            Vec::new()
        };
        let mut control = self.execution_control(task)?;
        if let Some(attempt) = &control.attempt {
            let source = evidence_scope(&self.db, task, attempt.attempt_id);
            let visible = match source {
                Ok(frozen) => {
                    permit_task(&self.db, actor, "task.evidence.read", task, &frozen).is_ok()
                        || (frozen.scope_version == scope.scope_version
                            && ["task.control","workspace.control.pause","workspace.control.take_over","workspace.control.hand_back"]
                                .iter().any(|action| permit_task(&self.db,actor,action,task,&scope).is_ok()))
                }
                Err(Error::NotFound) => false,
                Err(error) => return Err(error),
            };
            if !visible {
                control.attempt = None;
            }
        }
        let blocked_reason: Option<String> = self.db.query_row(
            "SELECT blocked_reason FROM tasks WHERE id=?1",
            [task],
            |row| row.get(0),
        )?;
        let (origin_workspace,origin_project):(String,Option<String>)=self.db.query_row(
            "SELECT origin_workspace_id,origin_delivery_project_id FROM task_scopes WHERE task_id=?1",
            [task], |row| Ok((row.get(0)?,row.get(1)?)))?;
        let mut deliveries = Vec::new();
        if require_workspace_permission(
            &self.db,
            actor,
            "task.read",
            &origin_workspace,
            origin_project.as_deref(),
            "task",
            &task.to_string(),
        )
        .is_ok()
        {
            let mut stmt = self.db.prepare(
                "SELECT d.channel,d.state,d.external_reference,d.updated_at,e.attempt_id,d.event_id
                FROM outbox_deliveries d JOIN events e ON e.id=d.event_id
                WHERE e.task_id=?1 ORDER BY d.updated_at DESC,d.id DESC LIMIT 50",
            )?;
            let rows = stmt.query_map([task], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, Option<i64>>(4)?,
                    r.get::<_, i64>(5)?,
                ))
            })?;
            for row in rows {
                let (channel, state, receipt, at, attempt, outbox_event_id) = row?;
                if let Some(attempt) = attempt {
                    match evidence_scope(&self.db, task, attempt) {
                        Ok(source)
                            if permit_task(&self.db, actor, "task.read", task, &source).is_ok() =>
                        {
                            ()
                        }
                        Ok(_) | Err(Error::NotFound) => continue,
                        Err(error) => return Err(error),
                    }
                }
                deliveries.push(json!({"channel":channel,"state":state,"receipt":receipt,"at":at,"outbox_event_id":outbox_event_id}));
            }
        }
        let plan_item_wait: Option<String> = self.db.query_row(
            &format!("SELECT i.item_wait_reason FROM leader_plan_items i {}
                AND i.worker_task_id=?1 AND EXISTS(SELECT 1 FROM tasks t WHERE t.id=?1 AND t.status='received')",
                super::workbench_overview::CURRENT_PLAN_ITEM_WAIT),
            [task], |row| row.get(0),
        ).optional()?;
        let project_relations = if let Some(project) = scope.delivery_project_id.as_deref() {
            self.project_agent_relations(&self.db,actor,super::workbench_accounts::browser_system_authority(actor),
                &scope.workspace_id,Some(project),super::projects::AgentQuery { task_id:Some(task), linked_task:true,..Default::default() },now)
                .or_else(|error| if matches!(error,Error::NotFound) {Ok(Value::Null)} else {Err(error)})?
        } else {
            Value::Null
        };
        let runtime_requests=super::runtime_authorization::task_references(&self.db,actor,platform_reader,
            &serde_json::to_string(&[task])?)?;
        let raw_assignee = (control.state == "manual")
            .then_some(control.decided_by.as_deref())
            .flatten();
        let projection = super::object_projection::project_task_summary(
            &self.db,
            task,
            view["objective"].as_str().unwrap_or(""),
            raw_assignee,
            now,
        )?;
        let superadmin = super::workbench_accounts::browser_system_authority(actor);
        let origin_intake = super::object_projection::project_origin_intake(
            &self.db,
            task,
            actor,
            superadmin,
            self.conversation_body_enabled,
            now,
        )?;
        let subtasks = super::object_projection::project_task_subtasks(&self.db, task, now)?;
        let runtime_assists = self.list_runtime_assists(Some(&scope.workspace_id), Some(task))?;
        let task_logs = super::runtime_assist::collect_task_timeline(&self.db, &self.evidence_dir, task)
            .unwrap_or_default();
        let external_inspector_alerts = self
            .list_external_inspector_alerts(&scope.workspace_id, Some(task))
            .unwrap_or_default();
        let evidence_drawer = json!({
            "attempts_count": visible_attempts.len(),
            "deliveries_count": deliveries.len(),
            "reviews_count": reviews.len(),
            "defects_count": defects.len(),
            "public_id": projection["public_id"],
            "display_code": projection["display_code"],
            "origin_case": projection["origin_case"],
        });
        Ok(
            json!({"task":view,"task_control":super::task_lifecycle::projection(&self.db,actor,task,now)?,
            "projection":projection,"subtasks":subtasks,"runtime_assists":runtime_assists,"task_logs":task_logs,
            "external_inspector_alerts":external_inspector_alerts,"origin_intake":origin_intake,"evidence_drawer":evidence_drawer,
            "runtime_authorization_requests":runtime_requests,"progress":progress,"project_relations":project_relations,"attempts":visible_attempts,"baselines":baselines,
            "reviews":reviews,"transfer":transfer,"execution_state":control.state,
            "control_owner":control.decided_by,"execution_blockers":control.recovery_blockers,
            "blocked_reason":blocked_reason,"plan_item_wait":plan_item_wait,"auditor_submitted":auditor_submitted,"control":control,"audit":audit,
            "defects":defects,"deliveries":deliveries}),
        )
    }

    fn workspace_demand_stages(&self, task: i64) -> Result<Value, Error> {
        // Parent read access exposes milestones only. Child evidence and reports keep their own checks.
        let group = match self.demand_progress(task) {
            Ok(progress) => progress,
            Err(Error::NotFound) => {
                let state = match self.plan(task, None) {
                    Ok(plan) if plan.clarification_state.as_deref() == Some("open") => "needs_clarification",
                    Ok(plan) if plan.status == "proposed" => "plan_proposed",
                    Ok(_) | Err(Error::NotFound) => "planning",
                    Err(error) => return Err(error),
                };
                return Ok(json!({"kind":"demand","state":state}));
            }
            Err(error) => return Err(error),
        };
        let archived = group.state == "done";
        let reviewed = archived || matches!(group.state, "awaiting_acceptance" | "acceptance_blocked");
        let executed = reviewed || (!group.items.is_empty() && group.items.iter().all(|item|
            !matches!(item.state.as_str(), "waiting" | "in_progress")));
        let state = match group.state {
            "in_progress" if group.items.iter().any(|item|
                item.state == "rework_requested" || item.current_task_id != item.source_task_id) => "rework",
            "in_progress" if group.items.iter().any(|item| item.state == "waiting") => "waiting",
            state => state,
        };
        Ok(json!({"kind":"demand","state":state,"plan_accepted":true,
            "execution_submitted":executed,"review_approved":reviewed,
            "acceptance_recorded":archived,"report_archived":archived}))
    }

    fn workspace_stage_records(
        &self,
        task: i64,
        scope: &WorkspaceScope,
        worker: bool,
    ) -> Result<Value, Error> {
        // A prior attempt in a frozen scope cannot advance the current task.
        let latest: Option<(i64, String, Option<String>)> = self
            .db
            .query_row(
                "SELECT a.id,a.status,a.outcome FROM attempts a
             LEFT JOIN attempt_delivery_scopes f ON f.attempt_id=a.id
             WHERE a.task_id=?1 AND ((f.attempt_id IS NULL AND ?4=1)
               OR (f.workspace_id=?2 AND f.project_id IS ?3 AND f.scope_version=?4))
             ORDER BY a.generation DESC LIMIT 1",
                params![
                    task,
                    scope.workspace_id,
                    scope.delivery_project_id,
                    scope.scope_version
                ],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?;
        let submitted = latest
            .as_ref()
            .filter(|(_, status, _)| status == "submitted");
        let mut records = json!({"execution_submitted":submitted.is_some(),
            "execution_outcome":submitted.and_then(|(_,_,outcome)|outcome.as_deref())});
        if let Some((attempt, _, _)) = submitted.filter(|_| worker) {
            let review = self.db.query_row(
                "SELECT r.status,COALESCE(r.decision='approve' AND r.reviewed_at IS NOT NULL AND a.status='submitted',0),
                   d.decision,r.accepted_at IS NOT NULL,s.review_id IS NOT NULL
                 FROM reviews r
                 LEFT JOIN attempts a ON a.id=r.auditor_attempt_id AND a.task_id=r.auditor_task_id
                 LEFT JOIN report_acceptance_decisions d ON d.review_id=r.id
                 LEFT JOIN report_snapshots s ON s.review_id=r.id
                 WHERE r.source_task_id=?1 AND r.source_attempt_id=?2 ORDER BY r.id DESC LIMIT 1",
                params![task,attempt],
                |row| Ok((row.get::<_,String>(0)?,row.get::<_,bool>(1)?,row.get::<_,Option<String>>(2)?,
                    row.get::<_,bool>(3)?,row.get::<_,bool>(4)?)),
            ).optional()?;
            if let Some((status, approved, decision, accepted, snapshot)) = review {
                let accepted = accepted || decision.as_deref() == Some("archive");
                records["review_state"] = json!(status);
                let automatic = status=="archived" && snapshot && self.db.query_row(
                    "SELECT EXISTS(SELECT 1 FROM events WHERE task_id=?1 AND attempt_id=?2 AND kind=\'master_review_auto_archived\')",
                    params![task,attempt], |row| row.get::<_, bool>(0),
                )?;
                let approved = approved || automatic;
                records["review_approved"] = json!(approved);
                records["acceptance_returned"] = json!(decision.as_deref() == Some("return"));
                records["acceptance_recorded"] = json!(approved && accepted);
                records["report_archived"] = json!(approved && accepted && snapshot);
            }
        }
        Ok(records)
    }

    pub(crate) fn workspace_scoped_evidence(
        &self,
        task: i64,
        attempt: i64,
        digest: &str,
    ) -> Result<Vec<u8>, Error> {
        if !crate::evidence::valid_digest(digest) {
            return Err(Error::BadRequest("invalid evidence digest"));
        }
        let staged_size: Option<i64> = self
            .db
            .query_row(
                "SELECT u.size_bytes FROM evidence_uploads u JOIN attempts a ON a.id=u.attempt_id
             JOIN tasks t ON t.id=a.task_id WHERE t.project_id IS NULL AND a.task_id=?1
             AND a.id=?2 AND u.digest=?3 AND a.status='stopped' AND a.stop_receipt IS NOT NULL",
                params![task, attempt, digest],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(size) = staged_size {
            let item = crate::model::Evidence {
                reference: format!("{digest}.json"),
                digest: digest.into(),
            };
            return crate::evidence::read(
                &self.evidence_dir,
                attempt,
                &item,
                usize::try_from(size)
                    .map_err(|_| Error::Internal("invalid evidence size".into()))?,
            );
        }
        self.workbench_evidence(task, attempt, digest)
    }
}

fn self_transfer_attempt(db: &Connection, task: i64) -> Result<Option<(i64, i64, String)>, Error> {
    Ok(db.query_row("SELECT id,generation,status FROM attempts WHERE task_id=?1 ORDER BY generation DESC LIMIT 1",
        [task],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?)
}
