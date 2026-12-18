use super::{Error, Store, digest, valid_digest, valid_text};
use crate::runner_auth::{RunnerBinding, RunnerPrincipal};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

const STALE: Error = Error::Conflict("planning work, lease or manifest is no longer current");
const DENIED: Error = Error::Forbidden("runner lacks Leader planning authority for this scope");
const LEASE_SECONDS: i64 = 120;
const WAITING: Error = Error::Conflict("waiting for eligible Runner group or resources");

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PlanningClaim {
    work_id: i64,
    workspace_id: String,
    project_id: Option<String>,
    manifest_digest: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PlanningReceipt {
    resume_digest: Option<String>,
    generation: i64,
    manifest_digest: String,
}

pub(super) fn accepted_manifest(
    db: &Connection,
    binding: &RunnerBinding,
    id: i64,
    generation: i64,
    digest_: &str,
    lane: PlanningLane,
    now: i64,
) -> Result<Value, Error> {
    let manifest = Work::load(db, id)?.verify(db, binding, digest_, lane)?;
    let lease = Lease::latest(db, id)?.ok_or(STALE)?;
    if lease.runner != binding.runner_id() || lease.binding != binding.token_sha256() {
        return Err(DENIED);
    }
    if lease.generation != generation
        || lease.accepted.is_none()
        || lease.expires <= now
        || lease.reconciled
    {
        return Err(STALE);
    }
    Ok(manifest)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PlanningResult {
    evidence_read:Option<Value>,
    skill_use:Option<Value>,
    generation: i64,
    manifest_digest: String,
    items: Vec<PlanItem>,
}

#[derive(Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct PlanItem {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    checks:Vec<String>,
    key: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    story_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    activity_id: Option<String>,
    objective: String,
    expectation: String,
}

#[derive(Clone, Copy)]
pub(crate) enum PlanningLane {
    Project,
    Direct,
}

impl PlanningLane {
    fn can_claim(self, binding: &RunnerBinding, workspace: &str, project: Option<&str>) -> bool {
        match (self, project) {
            (Self::Project, Some(project)) if !project.is_empty() => {
                binding.can_plan_master(workspace, project)
            }
            (Self::Direct, None) => binding.can_plan_master_direct(workspace),
            _ => false,
        }
    }

    fn work_type(self) -> &'static str {
        match self {
            Self::Project => "leader_planning",
            Self::Direct => "workspace_direct_leader_planning",
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum ReceiptStage {
    Loaded,
    Accepted,
}

struct Work {
    id:i64,
    key: String,
    ordinal: i64,
    version: i64,
    task: i64,
    scope_version: i64,
    manifest: String,
    digest: String,
    state: String,
}

impl Work {
    fn load(db: &Connection, id: i64) -> Result<Self, Error> {
        Ok(db.query_row(
            "SELECT intake_key,ordinal,attribution_version,task_id,scope_version,manifest,digest,state
             FROM master_planning_work WHERE id=?1", [id],
            |r| Ok(Self { id, key:r.get(0)?, ordinal:r.get(1)?, version:r.get(2)?, task:r.get(3)?,
                scope_version:r.get(4)?, manifest:r.get(5)?, digest:r.get(6)?, state:r.get(7)? }),
        ).optional()?.ok_or(Error::NotFound)?)
    }

    fn verify(
        &self,
        db: &Connection,
        runner: &RunnerBinding,
        expected: &str,
        lane: PlanningLane,
    ) -> Result<Value, Error> {
        super::task_lifecycle::ensure_dispatch(db,self.task)?;
        self.verify_scope(db,runner,expected,lane)
    }

    fn verify_scope(
        &self,
        db: &Connection,
        runner: &RunnerBinding,
        expected: &str,
        lane: PlanningLane,
    ) -> Result<Value, Error> {
        let manifest: Value = serde_json::from_str(&self.manifest)?;
        let workspace = manifest["workspace_id"].as_str().ok_or(STALE)?;
        let project = manifest["project_id"].as_str();
        if !lane.can_claim(runner, workspace, project)
            || (project.is_none() && !manifest["project_id"].is_null())
        {
            return Err(DENIED);
        }
        if self.state != "ready"
            || manifest["work_type"] != lane.work_type()
            || manifest["target_environment"] != "synthetic-local"
            || !valid_digest(expected)
            || expected != self.digest
            || self.digest != digest(self.manifest.as_bytes())
            || manifest["limits"]["planning_only"] != true
            || manifest["limits"]["execution_authority"] != false
        {
            return Err(STALE);
        }
        // Recheck source access before delivery and late writes. A template change alone
        // never replaces the frozen entry.
        if let Some(skill)=manifest.get("role_skill").filter(|s|s.get("manifest_id").is_some()) {
            if !super::role_skills::allowed(db,workspace,project,skill){ return Err(DENIED); }
        }
        let formal=super::master_case_planning::verify_work(db,self.id,self.task,&manifest)?.is_some();
        if !super::native_read::eligible(runner.runner_id(), &manifest){return Err(DENIED);}
        if formal!=runner.enrolled_planner() {return Err(DENIED);}
        if !formal {
            super::master_attribution::validate_planning_work(
            db,
            &self.key,
            self.ordinal,
            self.version,
            self.task,
            self.scope_version,
            workspace,
            project,
            )?;
        }
        let available = db
            .query_row(
                "SELECT status='received' AND role_id='test-leader' FROM tasks WHERE id=?1",
                [self.task],
                |r| r.get::<_, bool>(0),
            )
            .optional()?
            .unwrap_or(false);
        if !available {
            return Err(STALE);
        }
        Ok(manifest)
    }
}

struct Lease {
    generation: i64,
    runner: String,
    binding: String,
    digest: String,
    expires: i64,
    loaded: Option<i64>,
    accepted: Option<i64>,
    reconciled: bool,
}

impl Lease {
    fn latest(db: &Connection, id: i64) -> Result<Option<Self>, Error> {
        Ok(db.query_row(
            "SELECT l.generation,l.runner_id,l.binding_digest,l.manifest_digest,l.expires_at,l.loaded_at,l.accepted_at,
             NOT EXISTS(SELECT 1 FROM master_planning_unreconciled_leases u WHERE u.work_id=l.work_id AND u.generation=l.generation)
             FROM master_planning_leases l WHERE l.work_id=?1 ORDER BY l.generation DESC LIMIT 1",
            [id], |r| Ok(Self { generation:r.get(0)?, runner:r.get(1)?, binding:r.get(2)?,
                digest:r.get(3)?, expires:r.get(4)?, loaded:r.get(5)?, accepted:r.get(6)?,reconciled:r.get(7)? }),
        ).optional()?)
    }

    fn state(&self, now: i64) -> &'static str {
        if self.reconciled {
            "queued"
        } else if self.expires <= now && self.loaded.is_some() {
            "reconciliation_required"
        } else if self.expires <= now {
            "queued"
        } else if self.accepted.is_some() {
            "accepted"
        } else if self.loaded.is_some() {
            "loaded"
        } else {
            "leased"
        }
    }

    fn receipt(&self, id: i64, now: i64) -> Value {
        json!({"work_id":id,"generation":self.generation,"runner_id":self.runner,
            "manifest_digest":self.digest,"lease_expires_at":self.expires,"state":self.state(now),
            "loaded_at":self.loaded,"accepted_at":self.accepted,
            "planning_only":true,"execution_authority":false})
    }
}

pub(super) fn claim_state(
    db: &Connection,
    id: Option<i64>,
    now: i64,
) -> Result<Option<&'static str>, Error> {
    id.map(|id| Lease::latest(db, id).map(|lease| lease.map_or("queued", |lease| lease.state(now))))
        .transpose()
}

fn planning_binding(principal: &RunnerPrincipal, now: i64) -> Result<&RunnerBinding, Error> {
    principal
        .binding()
        .filter(|b| b.expires_at().is_none_or(|expiry| expiry > now))
        .ok_or(DENIED)
}

// A legacy frozen case without activities cannot produce a formal proposal.
// Keep its original assignment and history, but never mint another empty lease.
pub(super) fn missing_activity_list(m: &Value) -> bool {
    m["case_basis"].is_object() && !m["activities"].is_array()
}

fn runtime_assist_wakeup_pending(tx: &rusqlite::Transaction<'_>, work_id: i64) -> Result<bool, Error> {
    Ok(tx
        .query_row(
            "SELECT EXISTS(
                SELECT 1 FROM runtime_assist_requests ra
                JOIN master_planning_work w ON w.task_id = ra.task_id
                JOIN tasks t ON t.id = ra.task_id
                WHERE w.id = ?1
                  AND t.status = 'received'
                  AND ra.resumed_work_generation IS NOT NULL
                  AND (ra.state IN ('resolved', 'in_progress') OR (ra.state = 'closed' AND ra.resolution_mode = 'skip'))
                  AND NOT EXISTS(
                      SELECT 1 FROM runtime_assist_events e
                      WHERE e.assist_id = ra.id
                        AND e.event IN ('leader_dispatched_worker', 'leader_completed_skipped', 'leader_blocked_recovery')
                        AND json_extract(e.detail, '$.assist_version') = ra.version
                  )
                  AND NOT EXISTS(
                      SELECT 1 FROM master_case_activity_workers aw
                      JOIN tasks ct ON ct.id = aw.task_id
                      WHERE aw.work_id = w.id AND ct.status IN ('received','ready','claimed','loaded','running')
                  )
                  AND COALESCE((SELECT MAX(l.generation) FROM master_planning_leases l WHERE l.work_id = w.id), 0)
                      < ra.resumed_work_generation + 3
            )",
            [work_id],
            |r| r.get::<_, bool>(0),
        )
        .unwrap_or(false))
}

#[test]
fn reject_only_incompatible_case_manifests() {
    assert!(missing_activity_list(&json!({"case_basis":{}})));
    assert!(missing_activity_list(&json!({"case_basis":{},"activities":null})));
    assert!(!missing_activity_list(&json!({"case_basis":{},"activities":[{"state":"ready"}]})));
    assert!(!missing_activity_list(&json!({"objective":"ordinary"})));
}

impl Store {
    pub(crate) fn available_master_planning_work(
        &mut self,
        principal: &RunnerPrincipal,
        now: i64,
    ) -> Result<Value, Error> {
        let binding = planning_binding(principal, now)?;
        if !binding.enrolled_planner() && self.master_fixture_app.is_none() {return Err(Error::NotFound);}
        self.require_runner_valid(binding, now)?;
        if binding.enrolled_planner() {self.require_enrolled_production_ready(binding.runner_id(),now)?;}
        let (projects, spaces, _, _) = binding.master_node_config()?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if super::release_paused(&tx)? {return Ok(Value::Null)}
        let found = {
            let mut stmt=tx.prepare("SELECT w.id,EXISTS(SELECT 1 FROM master_planning_results r WHERE r.work_id=w.id) FROM master_planning_work w JOIN tasks t ON t.id=w.task_id
                WHERE w.state='ready' AND t.status='received' AND t.role_id='test-leader'
                  AND NOT EXISTS(SELECT 1 FROM task_lifecycle_holds h WHERE h.task_id=t.id)
                  AND (NOT EXISTS(SELECT 1 FROM master_planning_results r WHERE r.work_id=w.id)
                      OR EXISTS(SELECT 1 FROM browser_result_pending WHERE work_id=w.id)
                      OR EXISTS(SELECT 1 FROM team_resume_pending h WHERE h.work_id=w.id)
                      OR EXISTS(SELECT 1 FROM runtime_assist_requests ra
                        WHERE ra.task_id=w.task_id AND ra.resumed_work_generation IS NOT NULL
                          AND (ra.state IN ('resolved','in_progress') OR (ra.state='closed' AND ra.resolution_mode='skip'))
                          AND NOT EXISTS(SELECT 1 FROM runtime_assist_events e WHERE e.assist_id=ra.id
                            AND e.event IN ('leader_dispatched_worker','leader_completed_skipped','leader_blocked_recovery')
                            AND json_extract(e.detail,'$.assist_version')=ra.version)
                          AND NOT EXISTS(SELECT 1 FROM master_case_activity_workers aw JOIN tasks ct ON ct.id=aw.task_id
                            WHERE aw.work_id=w.id AND ct.status IN ('received','ready','claimed','loaded','running'))
                          AND COALESCE((SELECT MAX(l.generation) FROM master_planning_leases l WHERE l.work_id=w.id), 0)
                              < ra.resumed_work_generation + 3)
                      OR EXISTS(SELECT 1 FROM shared_current_delivery d WHERE d.task_id=w.task_id
                        AND d.state='OPEN' AND d.reason='scope_change_pending_leader'))
                  AND NOT EXISTS(SELECT 1 FROM master_planning_unreconciled_leases l JOIN master_planning_work previous ON previous.id=l.work_id
                     WHERE previous.task_id=w.task_id AND (l.expires_at>?3 OR l.loaded_at IS NOT NULL))
                  AND ((?4 AND json_extract(w.manifest,'$.project_id') IS NULL AND EXISTS(SELECT 1 FROM json_each(?2)
                       WHERE value=json_extract(w.manifest,'$.workspace_id')))
                      OR EXISTS(SELECT 1 FROM json_each(?1)
                         WHERE json_extract(value,'$.workspace_id')=json_extract(w.manifest,'$.workspace_id')
                           AND json_extract(value,'$.project_id')=json_extract(w.manifest,'$.project_id')))
                  ORDER BY w.id")?;
            let mut rows = stmt.query(params![
                projects,
                spaces,
                now,
                self.workspace_direct_enabled
            ])?;
            let mut result = Value::Null;
            while let Some(row) = rows.next()? {
                let id: i64 = row.get(0)?;
                let work = Work::load(&tx, id)?;
                let frozen: Value = serde_json::from_str(&work.manifest)?;
                if binding.enrolled_planner() && missing_activity_list(&frozen) {continue;}
                if row.get::<_,bool>(1)? && (!binding.enrolled_planner() || !frozen["case_basis"].is_object()
                    || !(super::shared_case_actions::pending_for_task(&tx,work.task,now)? || runtime_assist_wakeup_pending(&tx, id)? || tx.query_row("SELECT EXISTS(SELECT 1 FROM team_resume_pending WHERE work_id=?1 UNION ALL SELECT 1 FROM browser_result_pending WHERE work_id=?1)",[id],|r|r.get::<_,bool>(0))?)) { continue; }
                let lane = if frozen["project_id"].is_null() {
                    PlanningLane::Direct
                } else {
                    PlanningLane::Project
                };
                match work.verify(&tx, binding, &work.digest, lane) {
                    Ok(_) => {}
                    Err(Error::NotFound | Error::Forbidden(_) | Error::Conflict(_)) => continue,
                    Err(error) => return Err(error),
                }
                let workspace = frozen["workspace_id"].as_str().ok_or(STALE)?;
                if resource_occupied(&tx, &frozen, workspace, now)? {
                    continue;
                }
                if super::master_scheduler::select(
                    &tx,
                    id,
                    &frozen,
                    binding.runner_id(),
                    now,
                    self.master_group_window,
                )? {
                    result = json!({"work_id":id,"workspace_id":workspace,"project_id":frozen["project_id"],
                        "manifest_digest":work.digest});
                    break;
                }
            }
            result
        };
        tx.commit()?;
        Ok(json!({"work":found}))
    }

    pub(crate) fn claim_master_planning_work(
        &mut self,
        principal: &RunnerPrincipal,
        input: PlanningClaim,
        lane: PlanningLane,
        now: i64,
    ) -> Result<Value, Error> {
        if self.master_fixture_app.is_none() && !principal.binding().is_some_and(RunnerBinding::enrolled_planner)
            || (matches!(lane, PlanningLane::Direct) && !self.workspace_direct_enabled)
        {
            return Err(Error::NotFound);
        }
        let binding = planning_binding(principal, now)?;
        self.require_runner_valid(binding, now)?;
        if binding.enrolled_planner() {self.require_enrolled_production_ready(binding.runner_id(),now)?;}
        if !lane.can_claim(binding, &input.workspace_id, input.project_id.as_deref()) {
            return Err(DENIED);
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let work = Work::load(&tx, input.work_id)?;
        let manifest = work.verify(&tx, binding, &input.manifest_digest, lane)?;
        if manifest["workspace_id"] != input.workspace_id
            || manifest["project_id"] != json!(input.project_id)
        {
            return Err(DENIED);
        }
        let prior = Lease::latest(&tx, input.work_id)?;
        if let Some(lease) = prior.as_ref().filter(|lease| lease.state(now) != "queued") {
            if lease.expires <= now
                || lease.runner != binding.runner_id()
                || lease.binding != binding.token_sha256()
            {
                return Err(STALE);
            }
            let mut value = lease.receipt(input.work_id, now);
            let continuing=tx.query_row("SELECT EXISTS(SELECT 1 FROM team_resume_pending WHERE work_id=?)",[input.work_id],|r|r.get::<_,bool>(0))?;
            if continuing{value["scope_only"]=json!(result_projection(&tx,input.work_id)?.is_some());}
            if !continuing && manifest.get("activities").is_some() && let Some(result)=result_projection(&tx,input.work_id)? {
                value["planning_result"]=result;
            }
            value["manifest_json"] = json!(work.manifest);
            return Ok(value);
        }
        if binding.enrolled_planner() && missing_activity_list(&manifest) {return Err(STALE);}
        let scope_only=result_projection(&tx,input.work_id)?.is_some();
        if scope_only && (!binding.enrolled_planner() || !manifest["case_basis"].is_object()
            || !(super::shared_case_actions::pending_for_task(&tx,work.task,now)? || runtime_assist_wakeup_pending(&tx, input.work_id)? || tx.query_row("SELECT EXISTS(SELECT 1 FROM team_resume_pending WHERE work_id=?1 UNION ALL SELECT 1 FROM browser_result_pending WHERE work_id=?1)",[input.work_id],|r|r.get::<_,bool>(0))?)) {
            return Err(STALE);
        }
        let blocked: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM master_planning_unreconciled_leases l JOIN master_planning_work w ON l.work_id=w.id
             WHERE w.task_id=?1 AND w.id<>?2 AND (l.expires_at>?3 OR l.loaded_at IS NOT NULL))",
            params![work.task, input.work_id, now], |r| r.get(0),
        )?;
        if blocked {
            return Err(STALE);
        }
        let window = self.master_group_window;
        if !super::master_scheduler::select(
            &tx,
            input.work_id,
            &manifest,
            binding.runner_id(),
            now,
            window,
        )? {
            tx.commit()?;
            return Err(WAITING);
        }
        let resource = resource_key(&manifest, &input.workspace_id);
        if resource_occupied(&tx, &manifest, &input.workspace_id, now)? {
            tx.commit()?;
            return Err(WAITING);
        }
        let generation = prior.map_or(1, |lease| lease.generation + 1);
        let expires = (now + LEASE_SECONDS).min(binding.expires_at().unwrap_or(i64::MAX));
        if super::release_paused(&tx)?{return Err(Error::Conflict("release in progress, retry discovery"))}
        tx.execute(
            "INSERT INTO master_planning_leases VALUES(?1,?2,?3,?4,?5,?6,?7,NULL,NULL)",
            params![
                input.work_id,
                generation,
                binding.runner_id(),
                binding.token_sha256(),
                work.digest,
                now,
                expires
            ],
        )?;
        tx.execute(
            "INSERT INTO master_planning_reservations VALUES(?1,?2,?3)",
            params![input.work_id, generation, resource],
        )?;
        super::task_agent_assignment::snapshot(&tx,binding,super::task_agent_assignment::Assignment {
            task:work.task,source:"planning_lease",source_id:input.work_id,generation,role:"test-leader",
        })?;
        let lease = Lease::latest(&tx, input.work_id)?.ok_or(STALE)?;
        let mut value = lease.receipt(input.work_id, now);
        value["manifest_json"] = json!(work.manifest);
        value["scope_only"]=json!(scope_only);
        tx.commit()?;
        Ok(value)
    }

    pub(crate) fn submit_master_planning_result(
        &mut self,
        principal: &RunnerPrincipal,
        id: i64,
        input: PlanningResult,
        lane: PlanningLane,
        now: i64,
    ) -> Result<Value, Error> {
        let binding = planning_binding(principal, now)?;
        if (self.master_fixture_app.is_none() && !binding.enrolled_planner())
            || (matches!(lane, PlanningLane::Direct) && !self.workspace_direct_enabled)
        {
            return Err(Error::NotFound);
        }
        self.require_runner_valid(binding, now)?;
        if binding.enrolled_planner() {self.require_enrolled_production_ready(binding.runner_id(),now)?;}
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let work=Work::load(&tx,id)?;
        let late=super::task_lifecycle::planner_was_controlled(&tx,id,input.generation)?;
        let manifest = if late {
            let owner:bool=tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM master_planning_leases
                  WHERE work_id=?1 AND generation=?2 AND runner_id=?3 AND binding_digest=?4 AND accepted_at IS NOT NULL)",
                params![id,input.generation,binding.runner_id(),binding.token_sha256()],|row|row.get(0),
            )?;
            if !owner {return Err(DENIED);}
            work.verify_scope(&tx,binding,&input.manifest_digest,lane)?
        }else{
            let manifest=work.verify(&tx,binding,&input.manifest_digest,lane)?;
            let lease=Lease::latest(&tx,id)?.ok_or(STALE)?;
            if lease.runner!=binding.runner_id() || lease.binding!=binding.token_sha256() {return Err(DENIED);}
            if lease.generation!=input.generation || lease.accepted.is_none() || lease.expires<=now {return Err(STALE);}
            if lease.reconciled && !tx.query_row("SELECT EXISTS(SELECT 1 FROM team_normal_exits WHERE work_id=? AND generation=?)",params![id,input.generation],|r|r.get::<_,bool>(0))?{return Err(STALE)}
            if binding.enrolled_planner() {
                super::master_case_planning::assert_admitted(&tx,id,input.generation,binding.runner_id(),now)?;
            }
            manifest
        };
        let story_ids: std::collections::HashSet<&str> = manifest["stories"]
            .as_array()
            .ok_or(STALE)?
            .iter()
            .filter_map(|story| story["id"].as_str())
            .collect();
        let formal=binding.enrolled_planner();
        let mut proposed_activities=std::collections::HashSet::new();
        let ready_activities:std::collections::HashSet<&str>=manifest["activities"].as_array().into_iter().flatten()
            .filter(|activity|activity["state"]=="ready").filter_map(|activity|activity["id"].as_str()).collect();
        let mut item_keys = std::collections::HashSet::new();
        if input.items.is_empty()
            || input.items.len() > 32
            || input.items.iter().any(|item| {
                !valid_text(&item.key, 128)
                    || !item_keys.insert(item.key.as_str())
                    || !valid_text(&item.objective, 4096)
                    || !valid_text(&item.expectation, 4096)
                    || if formal {
                        !item.story_ids.is_empty() || !item.activity_id.as_deref().is_some_and(|activity|
                            ready_activities.contains(activity) && proposed_activities.insert(activity))
                    } else {
                        item.activity_id.is_some() || item.story_ids.is_empty()
                    }
                    || item.story_ids.len() > 32
                    || item
                        .story_ids
                        .iter()
                        .collect::<std::collections::HashSet<_>>()
                        .len()
                        != item.story_ids.len()
                    || item
                        .story_ids
                        .iter()
                        .any(|story| !story_ids.contains(story.as_str()))
            })
        {
            return Err(Error::BadRequest(
                "invalid plan or Story outside the frozen planning manifest",
            ));
        }
        let json = serde_json::to_string(&input.items)?;
        if late {
            let hash=digest(&serde_json::to_vec(&(id,input.generation,&input.manifest_digest,&input.items))?);
            super::task_lifecycle::record_planner_late(&tx,id,input.generation,&hash,&json,now)?;
            tx.commit()?;
            return Err(Error::Conflict("旧规划结果已保留，当前任务未推进"));
        }
        let blocked = super::master_questions::blocked_stories(&tx, id)?;
        if input
            .items
            .iter()
            .any(|item| item.story_ids.iter().any(|story| blocked.contains(story)))
        {
            return Err(Error::Conflict(
                "an affected Story is awaiting its current question",
            ));
        }
        let proposal_digest = digest(&serde_json::to_vec(&(
            id,
            input.generation,
            &input.manifest_digest,
            &input.items,
        ))?);
        let previous:Option<(String,String,i64)>=tx.query_row(
             "SELECT proposal_digest,proposal,generation FROM master_planning_results WHERE work_id=?1",
             [id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?;
        if let Some((prior_digest, prior_items, generation)) = previous {
            if prior_digest == proposal_digest {
                if formal && generation==input.generation {
                    issue_missing(&tx,id,&manifest,&input.items,&proposal_digest,now)?;
                }
                let reply=result_projection(&tx,id)?.ok_or(STALE)?;
                tx.commit()?;
                return Ok(reply);
            }
            let prepared: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM master_planning_release_inputs WHERE work_id=?1)",
                [id],
                |r| r.get(0),
            )?;
            let old: Vec<PlanItem> = serde_json::from_str(&prior_items)?;
            if formal || prepared
                || generation != input.generation
                || input.items.len() <= old.len()
                || old.iter().any(|existing| !input.items.contains(existing))
            {
                return Err(Error::Conflict(
                    "planning may only append new items before release preparation",
                ));
            }
            tx.execute("UPDATE master_planning_results SET proposal_digest=?2,proposal=?3,submitted_at=?4 WHERE work_id=?1",
                params![id,proposal_digest,json,now])?;
        } else {
            tx.execute(
                "INSERT INTO master_planning_results VALUES(?1,?2,?3,?4,?5,?6)",
                params![
                    id,
                    input.generation,
                    input.manifest_digest,
                    proposal_digest,
                    json,
                    now
                ],
            )?;
        }
        if formal {
            issue_missing(&tx,id,&manifest,&input.items,&proposal_digest,now)?;
        }
        tx.execute(
            "INSERT INTO master_planning_proposal_history VALUES(?1,?2,?3,?4,?5)",
            params![id, proposal_digest, json, input.generation, now],
        )?;
        if formal && !late && let Some(skill)=manifest.get("role_skill"){
            if let Ok(key)=tx.query_row("SELECT c.intake_key FROM master_case_planning_basis b JOIN master_cases c ON c.id=b.case_id WHERE b.work_id=?",[id],|r|r.get::<_,String>(0)){
                super::role_skills::trace(&tx,&key,"test-leader",input.generation,Some(id),skill,&input.skill_use.unwrap_or(Value::Null),now);
            }
        }
        if manifest["linked_story"].is_string() && input.evidence_read.is_none(){return Err(STALE)}
        if let Some(read)=input.evidence_read.as_ref(){
            if !formal || late || manifest["linked_story"]!=read["linked"] {return Err(STALE)}
            let case=tx.query_row("SELECT case_id FROM master_case_planning_basis WHERE work_id=?",[id],|r|r.get(0))?;
            super::native_read::save(&tx,case,input.generation,&manifest["role_skill"],read,Some((id,&proposal_digest)),now)?;
        }
        let result = result_projection(&tx, id)?.ok_or(STALE)?;
        if formal {super::master_case_planning::resume_increment(&tx,id,now)?;}
        tx.commit()?;
        Ok(result)
    }

    pub(crate) fn decline_master_planning_work(
        &mut self,
        principal: &RunnerPrincipal,
        id: i64,
        input: PlanningClaim,
        lane: PlanningLane,
        now: i64,
    ) -> Result<(), Error> {
        if self.master_fixture_app.is_none() && !principal.binding().is_some_and(RunnerBinding::enrolled_planner)
            || (matches!(lane, PlanningLane::Direct) && !self.workspace_direct_enabled)
        {
            return Err(Error::NotFound);
        }
        let binding = planning_binding(principal, now)?;
        self.require_runner_valid(binding, now)?;
        if binding.enrolled_planner() {self.require_enrolled_production_ready(binding.runner_id(),now)?;}
        if input.work_id != id
            || !lane.can_claim(binding, &input.workspace_id, input.project_id.as_deref())
        {
            return Err(DENIED);
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let work = Work::load(&tx, id)?;
        let manifest = work.verify(&tx, binding, &input.manifest_digest, lane)?;
        if manifest["workspace_id"] != input.workspace_id
            || manifest["project_id"] != json!(input.project_id)
        {
            return Err(DENIED);
        }
        if Lease::latest(&tx, id)?.is_some_and(|lease| lease.state(now) != "queued") {
            return Err(STALE);
        }
        tx.execute(
            "INSERT OR IGNORE INTO master_planning_declines VALUES(?1,?2)",
            params![id, binding.runner_id()],
        )?;
        super::master_scheduler::select(
            &tx,
            id,
            &manifest,
            binding.runner_id(),
            now,
            self.master_group_window,
        )?;
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn master_planning_receipt(
        &mut self,
        principal: &RunnerPrincipal,
        id: i64,
        input: PlanningReceipt,
        stage: ReceiptStage,
        lane: PlanningLane,
        now: i64,
    ) -> Result<Value, Error> {
        if self.master_fixture_app.is_none() && !principal.binding().is_some_and(RunnerBinding::enrolled_planner)
            || (matches!(lane, PlanningLane::Direct) && !self.workspace_direct_enabled)
        {
            return Err(Error::NotFound);
        }
        let binding = planning_binding(principal, now)?;
        self.require_runner_valid(binding, now)?;
        if binding.enrolled_planner() {self.require_enrolled_production_ready(binding.runner_id(),now)?;}
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        Work::load(&tx, id)?.verify(&tx, binding, &input.manifest_digest, lane)?;
        let lease = Lease::latest(&tx, id)?.ok_or(STALE)?;
        if lease.runner != binding.runner_id() || lease.binding != binding.token_sha256() {
            return Err(DENIED);
        }
        if lease.generation != input.generation
            || lease.expires <= now
            || lease.digest != input.manifest_digest
        {
            return Err(STALE);
        }
        if binding.enrolled_planner() {
            super::master_case_planning::assert_admitted(&tx,id,input.generation,binding.runner_id(),now)?;
        }
        let sql = match stage {
            ReceiptStage::Loaded => {
                "UPDATE master_planning_leases SET loaded_at=COALESCE(loaded_at,?3) WHERE work_id=?1 AND generation=?2"
            }
            ReceiptStage::Accepted if lease.loaded.is_some() => {
                "UPDATE master_planning_leases SET accepted_at=COALESCE(accepted_at,?3) WHERE work_id=?1 AND generation=?2"
            }
            ReceiptStage::Accepted => {
                return Err(Error::Conflict(
                    "Leader must load the frozen manifest first",
                ));
            }
        };
        tx.execute(sql, params![id, input.generation, now])?;
        let mut value = Lease::latest(&tx, id)?.ok_or(STALE)?.receipt(id, now);
        if let Some(echo)=input.resume_digest {
            if !matches!(stage,ReceiptStage::Accepted) || tx.execute(
                "UPDATE team_resume_reads SET acknowledged=coalesce(acknowledged,?4)
                 WHERE work_id=?1 AND generation=?2 AND context_digest=?3",
                params![id,input.generation,echo,now])?!=1{return Err(STALE)}
        }
        if matches!(stage,ReceiptStage::Loaded) {
            // Only the admitted, scoped lease can read this handoff. Exclude private chat and raw evidence.
            let context:Option<(i64,String)>=tx.query_row(
              "SELECT h.version,json_object('task_uuid',u.public_id,'work_id',w.id,'generation',?2,
                 'manifest_digest',w.digest,'version',h.version,'previous_generation',h.previous_generation,
                 'plan_digest',h.proposal_digest,'plan',json(r.proposal),'activities',
                 (SELECT json_group_array(json_object('id',a.activity_id,'status',t.status,'outcome',t.outcome,
                    'evidence_digests',(SELECT json_group_array(e.digest) FROM attempts b JOIN evidence_uploads e ON e.attempt_id=b.id WHERE b.task_id=t.id)))
                  FROM master_case_activity_workers a JOIN tasks t ON t.id=a.task_id JOIN task_scopes cs ON cs.task_id=t.id
                  WHERE a.work_id=w.id AND cs.workspace_id=s.workspace_id AND cs.delivery_project_id IS s.delivery_project_id))
               FROM team_resume_pending h JOIN master_planning_work w ON w.id=h.work_id
               JOIN task_scopes s ON s.task_id=w.task_id AND s.scope_version=w.scope_version
               JOIN master_public_ids u ON u.kind='task' AND u.local_id=w.task_id
               LEFT JOIN master_planning_results r ON r.work_id=w.id AND r.proposal_digest=h.proposal_digest
               WHERE h.work_id=?1",params![id,input.generation],|r|Ok((r.get(0)?,r.get(1)?))).optional()?;
            if let Some((version,encoded))=context {
                let key=digest(encoded.as_bytes());
                tx.execute("INSERT INTO team_resume_reads VALUES(?1,?2,?3,?4,?5,NULL)
                    ON CONFLICT(work_id,generation) DO UPDATE SET context_digest=excluded.context_digest WHERE acknowledged IS NULL",
                    params![id,input.generation,version,key,now])?;
                value["resume_context"]=json!(encoded);
                value["resume_digest"]=json!(key);
            }
        }
        tx.commit()?;
        Ok(value)
    }
}

fn resource_key(manifest: &Value, workspace: &str) -> Option<String> {
    manifest["exclusive_resource"]
        .as_str()
        .map(|key| format!("{workspace}:{key}"))
}

fn resource_occupied(
    db: &Connection,
    manifest: &Value,
    workspace: &str,
    now: i64,
) -> Result<bool, Error> {
    let Some(resource) = resource_key(manifest, workspace) else {
        return Ok(false);
    };
    Ok(db.query_row("SELECT EXISTS(
        SELECT 1 FROM master_planning_reservations r JOIN master_planning_unreconciled_leases l USING(work_id,generation)
        WHERE r.resource_key=?1 AND (l.expires_at>?2 OR l.loaded_at IS NOT NULL))",
        params![resource,now],|row|row.get(0))?)
}

pub(super) fn result_projection(db: &Connection, id: i64) -> Result<Option<Value>, Error> {
    let row: Option<(i64, String, String, i64, String)> = db
        .query_row(
            "SELECT r.generation,r.proposal_digest,r.proposal,r.submitted_at,w.manifest
        FROM master_planning_results r JOIN master_planning_work w ON w.id=r.work_id WHERE r.work_id=?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .optional()?;
    row.map(|(generation,digest,proposal,submitted,manifest)| {
        let manifest:Value=serde_json::from_str(&manifest)?;
        let mut result=json!({"state":"awaiting_release","generation":generation,"proposal_digest":digest,
            "submitted_at":submitted,"items":serde_json::from_str::<Value>(&proposal)?});
        if let Some(activities)=manifest.get("activities"){
            result["state"]=json!("planned");
            result["activities"]=activities.clone();
        }
        Ok(result)
    }).transpose()
}

pub(super) fn checked_proposal(work:i64,generation:i64,hash:&str,raw:&str,plan:&str)->Result<Vec<Value>,Error>{
    let items:Vec<PlanItem>=serde_json::from_str(raw)?;
    if digest(&serde_json::to_vec(&(work,generation,hash,&items))?)!=plan{return Err(STALE)}
    Ok(serde_json::from_str(raw)?)
}

fn issue_missing(tx:&rusqlite::Transaction<'_>,id:i64,manifest:&Value,items:&[PlanItem],proposal_digest:&str,now:i64)->Result<(),Error>{
            for item in items {
                if tx.query_row("SELECT EXISTS(SELECT 1 FROM master_case_activity_workers WHERE work_id=? AND activity_id=? AND proposal_digest=?)",
                    params![id,item.activity_id,proposal_digest],|r|r.get::<_,bool>(0))?{continue;}
                if item.activity_id.as_deref()==Some("case-scope"){
                    super::master_case_planning::auto_dispatch(tx,id,manifest,&item.objective,&item.expectation,item.checks.clone(),proposal_digest,now,false)?;
                    continue
                }
                if !item.checks.is_empty(){return Err(STALE)}
                super::master_case_planning::issue_activity_worker(
                    tx,id,manifest,item.activity_id.as_deref().ok_or(STALE)?,
                    &item.objective,&item.expectation,proposal_digest,now,
                )?;
            }
 Ok(())
}

pub(super) fn reconcile_team_plan(tx:&rusqlite::Transaction<'_>,work:i64,generation:i64,now:i64)->Result<(),Error>{
    let row:Option<(i64,String,String,String,String)>=tx.query_row(
        "SELECT w.task_id,w.manifest,w.digest,r.proposal,r.proposal_digest FROM master_planning_work w
         JOIN master_planning_results r ON r.work_id=w.id AND r.manifest_digest=w.digest
         JOIN team_current_rounds x ON x.work_id=r.work_id AND x.generation=r.generation
         JOIN tasks t ON t.id=w.task_id AND t.status='received'
         JOIN master_planning_leases l ON l.work_id=w.id AND l.generation=r.generation
         JOIN execution_node_credentials c ON c.token_sha256=l.binding_digest AND c.revoked_at IS NULL AND c.component='runner'
         JOIN execution_nodes n ON n.id=c.node_id AND n.id=l.runner_id AND n.state='active'
         JOIN enrolled_project_scopes p ON p.node_id=n.id AND p.workspace_id=json_extract(w.manifest,'$.workspace_id')
           AND p.project_id=json_extract(w.manifest,'$.project_id')
         WHERE w.id=? AND r.generation=? AND w.state='ready'
           AND NOT EXISTS(SELECT 1 FROM task_lifecycle_holds WHERE task_id=t.id)
           AND EXISTS(SELECT 1 FROM json_each(r.proposal) j WHERE NOT EXISTS(
            SELECT 1 FROM master_case_activity_workers a WHERE a.work_id=w.id AND a.activity_id=json_extract(j.value,'$.activity_id')))",
         params![work,generation],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?))).optional()?;
    if let Some((task,raw,hash,proposal,plan))=row{
        let manifest:Value=serde_json::from_str(&raw)?;
        let items:Vec<PlanItem>=serde_json::from_str(&proposal)?;
        if digest(raw.as_bytes())!=hash || digest(&serde_json::to_vec(&(work,generation,&hash,&items))?)!=plan
            || super::master_case_planning::verify_work(tx,work,task,&manifest)?.is_none(){return Err(STALE)}
        issue_missing(tx,work,&manifest,&items,&plan,now)?;
    }
    Ok(())
}
