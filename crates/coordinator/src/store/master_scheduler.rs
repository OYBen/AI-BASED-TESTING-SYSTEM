use super::{Error, Store, digest};
use crate::runner_auth::RunnerPrincipal;
use rusqlite::{Connection, OptionalExtension, params};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeSet;

const HEARTBEAT_TTL: i64 = 30;
type Group = (i64, i64); // busy tier, negative configured priority

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Heartbeat {
    environment: String,
    free_slots: i64,
    busy: bool,
    #[serde(default)] model_recovery:bool,
    #[serde(default)] live_routing:bool,
    #[serde(default)] shared_context:bool,
    #[serde(default)] scoped_citations:bool,
    #[serde(default)] corrected_context:bool,
    #[serde(default)] settled_actions:bool,
    #[serde(default)] priority_followup:bool,
    #[serde(default)] context_observer:bool,
    #[serde(default)] evidence_focus:bool,
    #[serde(default)] evidence_finalize:bool,
    #[serde(default)] workbench_origin:Option<String>,
}

impl Store {
    pub(crate) fn set_master_group_window(&mut self, window: i64) -> Result<(), Error> {
        if !(1..=600).contains(&window) {
            return Err(Error::BadRequest("invalid Master group window"));
        }
        self.master_group_window = window;
        Ok(())
    }

    pub(crate) fn configure_master_scheduler(&mut self, window: i64) -> Result<(), Error> {
        self.set_master_group_window(window)?;
        // Trial bindings are scoped to this service instance.
        self.db.execute("DELETE FROM master_planning_nodes", [])?;
        Ok(())
    }

    pub(crate) fn master_planning_heartbeat(
        &mut self,
        runner: &RunnerPrincipal,
        input: Heartbeat,
        now: i64,
    ) -> Result<(), Error> {
        let binding = runner
            .binding()
            .ok_or(Error::Forbidden("planning node binding required"))?;
        if !binding.enrolled_planner() && self.master_fixture_app.is_none() {return Err(Error::NotFound);}
        self.require_runner_valid(binding, now)?;
        if binding.enrolled_planner() {self.require_enrolled_production_ready(binding.runner_id(),now)?;}

        let (projects, direct, priority, capacity) = binding.master_node_config()?;
        if input.environment != "synthetic-local" || !(0..=capacity).contains(&input.free_slots) {
            return Err(Error::BadRequest("invalid planning heartbeat"));
        }
        self.db.execute("INSERT INTO master_planning_nodes VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)
            ON CONFLICT(runner_id) DO UPDATE SET binding_digest=excluded.binding_digest,
              credential_expires_at=excluded.credential_expires_at,project_scopes=excluded.project_scopes,
              direct_scopes=excluded.direct_scopes,environment=excluded.environment,priority=excluded.priority,
              capacity=excluded.capacity,free_slots=excluded.free_slots,busy=excluded.busy,heartbeat_at=excluded.heartbeat_at",
            params![binding.runner_id(),binding.token_sha256(),binding.expires_at(),projects,direct,
                input.environment,priority,capacity,input.free_slots,input.busy,now])?;
        if binding.enrolled_planner() && let Some(origin)=input.workbench_origin {
            let tx=self.db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            if input.live_routing && input.scoped_citations && input.corrected_context && input.settled_actions && input.priority_followup && input.context_observer && input.evidence_focus && input.evidence_finalize && !input.busy && input.free_slots>0 && !super::release_paused(&tx)? {
                if input.shared_context {
                    super::runtime_assist::reconcile_login_context(&tx,Some(binding.runner_id()),None,now)?;
                }
                match super::shared_case_actions::recover_evidence(&tx,&self.evidence_dir,binding.runner_id(),binding.token_sha256(),now,input.model_recovery) {
                    Ok(())=>(),
                    Err(Error::Forbidden(_)|Error::Conflict(_)|Error::NotFound)=>{tx.rollback()?;return Ok(())},
                    Err(e)=>return Err(e)
                }
            }
            match super::master_case_planning::dispatch_browser(&tx,binding.runner_id(),binding.token_sha256(),&origin,now,input.shared_context && input.live_routing && !input.busy && input.free_slots>0){
                Ok(())=>tx.commit()?,
                Err(Error::Forbidden(_)|Error::Conflict(_)|Error::NotFound)=>tx.rollback()?,
                Err(e)=>return Err(e)
            }
        }
        Ok(())
    }
}

struct Dispatch {
    version: i64,
    group: Option<Group>,
    opened: Option<i64>,
    deadline: Option<i64>,
    skipped: BTreeSet<Group>,
    reason: String,
    fingerprint: String,
}

impl Dispatch {
    fn load(db: &Connection, work: i64) -> Result<Option<Self>, Error> {
        let row:Option<(i64,Option<i64>,Option<i64>,Option<i64>,Option<i64>,String,String,String)>=db.query_row(
            "SELECT version,tier,priority,opened_at,deadline,skipped,reason,eligible_fingerprint
             FROM master_planning_dispatch WHERE work_id=?1",[work], |r|
            Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?,r.get(6)?,r.get(7)?))).optional()?;
        row.map(
            |(version, tier, priority, opened, deadline, skipped, reason, fingerprint)| {
                Ok(Self {
                    version,
                    group: tier.zip(priority.map(|v| -v)),
                    opened,
                    deadline,
                    skipped: serde_json::from_str(&skipped)?,
                    reason,
                    fingerprint,
                })
            },
        )
        .transpose()
    }

    fn persist(&self, db: &Connection, work: i64, now: i64) -> Result<(), Error> {
        let tier = self.group.map(|g| g.0);
        let priority = self.group.map(|g| -g.1);
        let skipped = serde_json::to_string(&self.skipped)?;
        db.execute("INSERT INTO master_planning_dispatch VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)
            ON CONFLICT(work_id) DO UPDATE SET version=excluded.version,tier=excluded.tier,priority=excluded.priority,
              opened_at=excluded.opened_at,deadline=excluded.deadline,skipped=excluded.skipped,reason=excluded.reason,
              eligible_fingerprint=excluded.eligible_fingerprint",params![work,self.version,tier,priority,
            self.opened,self.deadline,skipped,self.reason,self.fingerprint])?;
        db.execute(
            "INSERT INTO master_planning_dispatch_events VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
            params![
                work,
                self.version,
                tier,
                priority,
                self.opened,
                self.deadline,
                self.reason,
                now
            ],
        )?;
        Ok(())
    }
}

pub(super) fn projection(db: &Connection, work: i64) -> Result<Value, Error> {
    Ok(match Dispatch::load(db, work)? {
        Some(d) => {
            json!({"version":d.version,"state":if d.group.is_some() {"group_open"} else {"waiting_runner"},
            "tier":d.group.map(|g| if g.0<=0 {"idle"} else {"busy"}), "priority":d.group.map(|g|-g.1),
            "opened_at":d.opened,"deadline":d.deadline,"reason":d.reason})
        }
        None => json!({"version":0,"state":"waiting_runner","tier":null,"priority":null,
            "opened_at":null,"deadline":null,"reason":"awaiting_scheduler"}),
    })
}

pub(super) fn resume_after_reconciliation(
    db: &Connection,
    work: i64,
    now: i64,
) -> Result<(), Error> {
    let held:bool=db.query_row(
        "SELECT EXISTS(SELECT 1 FROM master_planning_work w JOIN task_lifecycle_holds h ON h.task_id=w.task_id WHERE w.id=?1)",
        [work],|row|row.get(0),
    )?;
    if held { return Ok(()); }
    Dispatch {
        version: Dispatch::load(db, work)?.map_or(1, |old| old.version + 1),
        group: None,
        opened: None,
        deadline: None,
        skipped: BTreeSet::new(),
        reason: "exit_reconciled".into(),
        fingerprint: String::new(),
    }
    .persist(db, work, now)
}

pub(super) fn eligible(
    db: &Connection,
    work: i64,
    manifest: &Value,
    now: i64,
) -> Result<Vec<(String, Group)>, Error> {
    let mut query=db.prepare("SELECT n.runner_id,
        CASE WHEN n.busy OR EXISTS(SELECT 1 FROM master_planning_unreconciled_leases l WHERE l.runner_id=n.runner_id
          AND (l.expires_at>?6 OR l.loaded_at IS NOT NULL)) THEN 1 ELSE 0 END,n.priority
      FROM master_planning_nodes n WHERE n.environment=?1 AND n.heartbeat_at>?2
       AND (n.credential_expires_at IS NULL OR n.credential_expires_at>?6) AND n.free_slots>0
       AND NOT EXISTS(SELECT 1 FROM runner_credential_revocations r WHERE r.token_sha256=n.binding_digest)
       AND NOT EXISTS(SELECT 1 FROM master_planning_declines d WHERE d.work_id=?3 AND d.runner_id=n.runner_id)
       AND ((?5 IS NULL AND EXISTS(SELECT 1 FROM json_each(n.direct_scopes) WHERE value=?4))
           OR (?5 IS NOT NULL AND EXISTS(SELECT 1 FROM json_each(n.project_scopes)
                 WHERE json_extract(value,'$.workspace_id')=?4 AND json_extract(value,'$.project_id')=?5)))
       AND (SELECT count(*) FROM master_planning_unreconciled_leases l WHERE l.runner_id=n.runner_id
           AND (l.expires_at>?6 OR l.loaded_at IS NOT NULL)) < n.capacity
       AND NOT EXISTS(SELECT 1 FROM master_planning_unreconciled_leases active JOIN master_planning_work aw ON aw.id=active.work_id
          WHERE active.runner_id=n.runner_id AND aw.task_id<>(SELECT task_id FROM master_planning_work WHERE id=?3)
          AND (active.loaded_at IS NOT NULL OR active.expires_at>?6))
       AND NOT EXISTS(SELECT 1 FROM team_owners o JOIN master_planning_work current ON current.id=?3
         WHERE (o.runner_id=n.runner_id AND o.task_id<>current.task_id)
            OR (o.runner_id<>n.runner_id AND o.task_id=current.task_id))
       AND NOT EXISTS(SELECT 1 FROM master_planning_unreconciled_leases x WHERE x.runner_id=n.runner_id
          AND (x.expires_at>?6 OR x.loaded_at IS NOT NULL))
      ORDER BY n.runner_id")?;
    Ok(query
        .query_map(
            params![
                manifest["target_environment"].as_str(),
                now - HEARTBEAT_TTL,
                work,
                manifest["workspace_id"].as_str(),
                manifest["project_id"].as_str(),
                now
            ],
            |r| Ok((r.get(0)?, (r.get(1)?, -r.get::<_, i64>(2)?))),
        )?
        .collect::<Result<_, _>>()?)
}

pub(super) fn select(
    db: &Connection,
    work: i64,
    manifest: &Value,
    caller: &str,
    now: i64,
    window: i64,
) -> Result<bool, Error> {
    let mut candidates = eligible(db, work, manifest, now)?;
    let project_configured = if let (Some(workspace),Some(project))=
        (manifest["workspace_id"].as_str(),manifest["project_id"].as_str())
    {
        let mut selected=Vec::new();
        for (node,group) in candidates {
            if let Some(rank)=super::project_execution_nodes::rank_planner(db,workspace,project,&node,manifest["case_basis"].is_object(),now)? {
                let busy=group.0!=0 || super::project_execution_nodes::occupied(db,&node,now)?>0;
                selected.push((node,(if busy {rank+1} else {rank-2},group.1)));
            }
        }
        candidates=selected;
        true
    } else {false};
    let original:Option<String>=db.query_row("SELECT h.previous_runner FROM team_resume_pending h JOIN master_planning_work w ON w.task_id=h.task_id WHERE w.id=?",[work],|r|r.get(0)).optional()?;
    if let Some(original)=original {
        let idle:bool=db.query_row("SELECT EXISTS(SELECT 1 FROM master_planning_nodes WHERE runner_id=? AND busy=0)",[&original],|r|r.get(0))?;
        if idle && candidates.iter().any(|(n,_)|n==&original) && super::project_execution_nodes::occupied(db,&original,now)?==0{
            candidates.retain(|(n,_)|n==&original);
        }else if candidates.iter().any(|(n,_)|n!=&original){
            candidates.retain(|(n,_)|n!=&original);
        }
    }
    let fingerprint = digest(&serde_json::to_vec(&candidates)?);
    let mut previous = Dispatch::load(db, work)?;
    let old_group = previous.as_ref().and_then(|d| d.group);
    let old_deadline = previous.as_ref().and_then(|d| d.deadline);
    // A window that produced a real lease succeeded. A failed launch can
    // outlive that window. Do not blacklist peers in the successful tier
    // when a new lease is safe after expiry or reconciled process exit.
    let elapsed = old_deadline.is_some_and(|deadline| deadline <= now);
    let replacing = elapsed && db.query_row(
        "SELECT EXISTS(SELECT 1 FROM master_planning_leases l
         JOIN master_planning_dispatch d ON d.work_id=l.work_id
         WHERE l.work_id=?1 AND l.acquired_at>=d.opened_at AND l.acquired_at<d.deadline
         AND l.generation=(SELECT MAX(generation) FROM master_planning_leases WHERE work_id=?1)
         AND ((l.loaded_at IS NULL AND l.expires_at<=?2) OR NOT EXISTS(
             SELECT 1 FROM master_planning_unreconciled_leases u
             WHERE u.work_id=l.work_id AND u.generation=l.generation)))",
        params![work,now], |row|row.get::<_,bool>(0))?;
    let timed_out = elapsed && !replacing;
    let contains = |group| candidates.iter().any(|(_, g)| *g == group);
    let higher_tier=project_configured && old_group.is_some_and(|current|
        candidates.iter().any(|(_,candidate)|candidate.0<current.0));
    if let Some(group) = old_group.filter(|group| !elapsed && !higher_tier && contains(*group)) {
        return Ok(candidates.iter().any(|(id, g)| id == caller && *g == group));
    }
    let mut skipped = previous
        .as_mut()
        .map(|d| std::mem::take(&mut d.skipped))
        .unwrap_or_default();
    if replacing { skipped.clear(); }
    if let Some(group) = old_group.filter(|_| timed_out) {
        skipped.insert(group);
    }
    if old_group.is_none()
        && previous
            .as_ref()
            .is_some_and(|d| d.fingerprint != fingerprint)
    {
        skipped.clear();
    }
    let group = candidates
        .iter()
        .map(|(_, g)| *g)
        .filter(|g| !skipped.contains(g))
        .min();
    let default_unavailable=match (manifest["workspace_id"].as_str(),manifest["project_id"].as_str(),group) {
        (Some(workspace),Some(project),Some((tier,_))) if project_configured && matches!(tier,0|3) =>
            super::project_execution_nodes::default_configured(db,workspace,project)?,
        _=>false,
    };
    let reason = match (group, timed_out, old_group) {
        (Some(_),_,_) if default_unavailable => "project_default_busy_or_unavailable",
        (Some((tier,_)),_,_) if tier<0 => "project_default_idle",
        (Some((tier,_)),_,_) if project_configured && matches!(tier,1|2) => "project_default_busy_capacity",
        (Some(_), _, _) if replacing => "lease_replacement",
        (Some(_), true, _) => "window_expired",
        (Some(_), false, Some(_)) if higher_tier => "project_preferred_tier_available",
        (Some(_), false, Some(_)) => "group_no_longer_eligible",
        (Some(_), false, None) => "group_opened",
        (None, _, _) if candidates.is_empty() => "no_eligible_runner",
        (None, _, _) => "all_groups_exhausted",
    };
    if previous
        .as_ref()
        .is_none_or(|d| old_group.is_some() || group.is_some() || d.fingerprint != fingerprint)
    {
        Dispatch {
            version: previous.map_or(1, |d| d.version + 1),
            group,
            opened: group.map(|_| now),
            deadline: group.map(|_| now + window),
            skipped,
            reason: reason.to_string(),
            fingerprint,
        }
        .persist(db, work, now)?;
    }
    Ok(candidates
        .iter()
        .any(|(id, g)| id == caller && Some(*g) == group))
}
