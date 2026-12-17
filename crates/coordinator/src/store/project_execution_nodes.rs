use super::{Error, Store, valid_text, workbench_accounts::AccountIdentity, workspace_auth::require_workspace_permission};
use crate::model::ClaimRequest;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::Deserialize;
use serde_json::{Value,json};
use std::collections::{HashSet,BTreeMap};

// A normal authenticated enrolled claim poll is the Runner liveness signal.
const POLL_TTL: i64 = 30;


#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Change {
    expected_version: i64,
    #[serde(default)]
    node_ids: Vec<String>,
    mode: Option<String>,
    role_defaults: Option<BTreeMap<String,String>>,
    default_node_id: Option<String>,
}

fn permit(db:&Connection,actor:&AccountIdentity,space:&str,project:&str,action:&str)->Result<(),Error>{
    require_workspace_permission(db,&actor.principal_id,action,space,Some(project),"project",project)
}

fn version(db:&Connection,space:&str,project:&str)->Result<i64,Error>{
    Ok(db.query_row("SELECT version FROM project_execution_node_settings WHERE workspace_id=?1 AND project_id=?2",
        params![space,project],|r|r.get(0)).optional()?.unwrap_or(0))
}

fn members(db:&Connection,space:&str,project:&str)->Result<Vec<(String,bool)>,Error>{
    Ok(db.prepare("SELECT node_id,is_default FROM project_execution_node_members
        WHERE workspace_id=?1 AND project_id=?2 ORDER BY node_id")?
        .query_map(params![space,project],|r|Ok((r.get(0)?,r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?)
}

/// Resolve a task (worker child, auditor/rework review task, or root task) to its top-level root task ID (2-hop rollup).
pub(super) fn root_task_id(db: &Connection, task_id: i64) -> Result<i64, Error> {
    let source_or_self: i64 = db
        .query_row(
            "SELECT source_task_id FROM reviews WHERE auditor_task_id = ?1 OR rework_task_id = ?1 LIMIT 1",
            [task_id],
            |r| r.get(0),
        )
        .optional()?
        .unwrap_or(task_id);
    Ok(db
        .query_row(
            "SELECT parent_task_id FROM task_lifecycle_exclusive_children WHERE child_task_id = ?1 LIMIT 1",
            [source_or_self],
            |r| r.get(0),
        )
        .optional()?
        .unwrap_or(source_or_self))
}

/// W3-R1: Count occupied runner slots at the TOP-LEVEL TEST TASK granularity (`COUNT(DISTINCT root_task_id)`).
/// Sub-agents (test-leader, test-worker, test-auditor) collaborating on the same root task share 1 logical task slot.
/// Tasks in `waiting` or `paused` with no active running attempts/leases occupy 0 slots.
pub(super) fn occupied(db: &Connection, node: &str, now: i64) -> Result<i64, Error> {
    Ok(db.query_row(
        "SELECT COUNT(DISTINCT root_id) FROM (
            SELECT COALESCE(
                (SELECT ec.parent_task_id FROM task_lifecycle_exclusive_children ec
                 WHERE ec.child_task_id = COALESCE(
                     (SELECT rev.source_task_id FROM reviews rev
                      WHERE rev.auditor_task_id = a.task_id OR rev.rework_task_id = a.task_id LIMIT 1),
                     a.task_id
                 ) LIMIT 1),
                COALESCE(
                    (SELECT rev.source_task_id FROM reviews rev
                     WHERE rev.auditor_task_id = a.task_id OR rev.rework_task_id = a.task_id LIMIT 1),
                    a.task_id
                )
            ) AS root_id
            FROM attempts a
            WHERE a.runner_id = ?1 AND a.status IN ('claimed','loaded','running','stop_pending')
            UNION
            SELECT w.task_id AS root_id
            FROM master_planning_unreconciled_leases l
            JOIN master_planning_work w ON w.id = l.work_id
            WHERE l.runner_id = ?1 AND (l.expires_at > ?2 OR l.loaded_at IS NOT NULL)
        )",
        params![node, now],
        |r| r.get(0),
    )?)
}

/// Unified two-layer admission check (W3-R1):
/// - Layer 1 (logical task slot): same root task already active on this node => slot delta 0; new root requires `occupied < max_slots`.
/// - Layer 2 (physical heavy-worker protection): at most 1 concurrent active worker attempt per node by default when sharing a slot.
pub(super) fn can_node_accept_task(
    db: &Connection,
    node: &str,
    task_id: i64,
    is_worker_attempt: bool,
    now: i64,
) -> Result<bool, Error> {
    let target_root = root_task_id(db, task_id)?;
    let (capacity, _) = limits(db, node)?;
    let already_active_root: bool = db.query_row(
        "SELECT EXISTS(
            SELECT 1 FROM attempts a
            WHERE a.runner_id = ?1 AND a.status IN ('claimed','loaded','running','stop_pending')
              AND COALESCE(
                  (SELECT ec.parent_task_id FROM task_lifecycle_exclusive_children ec
                   WHERE ec.child_task_id = COALESCE(
                       (SELECT rev.source_task_id FROM reviews rev
                        WHERE rev.auditor_task_id = a.task_id OR rev.rework_task_id = a.task_id LIMIT 1),
                       a.task_id
                   ) LIMIT 1),
                  COALESCE(
                      (SELECT rev.source_task_id FROM reviews rev
                       WHERE rev.auditor_task_id = a.task_id OR rev.rework_task_id = a.task_id LIMIT 1),
                      a.task_id
                  )
              ) = ?2
            UNION ALL
            SELECT 1 FROM master_planning_unreconciled_leases l
            JOIN master_planning_work w ON w.id = l.work_id
            WHERE l.runner_id = ?1 AND w.task_id = ?2 AND (l.expires_at > ?3 OR l.loaded_at IS NOT NULL)
        )",
        params![node, target_root, now],
        |r| r.get(0),
    )?;
    if already_active_root {
        if is_worker_attempt {
            let active_workers: i64 = db.query_row(
                "SELECT COUNT(*) FROM attempts WHERE runner_id = ?1 AND status IN ('claimed','loaded','running','stop_pending')",
                [node],
                |r| r.get(0),
            )?;
            return Ok(active_workers < capacity.max(1));
        }
        return Ok(true);
    }
    Ok(occupied(db, node, now)? < capacity)
}

/// Check if a workspace currently has at least one active online execution node with a free task slot (W3-R2 honest banner).
pub(super) fn workspace_has_idle_node(db: &Connection, workspace_id: &str, now: i64) -> Result<bool, Error> {
    let mut stmt = db.prepare(
        "SELECT id, state FROM execution_nodes WHERE workspace_id = ?1 AND state = 'active'",
    )?;
    let nodes: Vec<(String, String)> = stmt
        .query_map([workspace_id], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    for (id, reg) in nodes {
        if let Ok((_, _, Some(free))) = status(db, &id, &reg, now)
            && free > 0
        {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(super) fn record_poll(db:&Connection,node:&str,digest:&str,req:&ClaimRequest,now:i64)->Result<(),Error>{
    db.execute("INSERT INTO project_execution_node_polls VALUES(?1,?2,?3,?4,?5,?6)
        ON CONFLICT(node_id) DO UPDATE SET binding_digest=excluded.binding_digest,seen_at=excluded.seen_at,
          defect=excluded.defect,seal=excluded.seal,impact=excluded.impact",
        params![node,digest,now,req.defect_verification,req.seal_verification,req.impact_verification])?;
    Ok(())
}

fn status(db:&Connection,node:&str,registration:&str,now:i64)->Result<(&'static str,&'static str,Option<i64>),Error>{
    if registration!="active" {return Ok(("disabled","registration_not_active",None));}
    let seen:Option<i64>=db.query_row(
        "SELECT max(observed) FROM (
           SELECT p.seen_at observed FROM project_execution_node_polls p JOIN execution_node_credentials c
             ON c.node_id=p.node_id AND c.token_sha256=p.binding_digest AND c.component='runner' AND c.revoked_at IS NULL
             WHERE p.node_id=?1
           UNION ALL
           SELECT p.heartbeat_at FROM master_planning_nodes p JOIN execution_nodes n ON n.id=p.runner_id AND n.planner_manifest=1
             JOIN execution_node_credentials c ON c.node_id=n.id AND c.token_sha256=p.binding_digest
                 AND c.component='runner' AND c.revoked_at IS NULL WHERE n.id=?1)",
        [node],|r|r.get(0),
    )?;
    match seen {
        None => Ok(("unknown","worker_poll_unobserved",None)),
        Some(seen) if seen < now-POLL_TTL || seen > now => Ok(("offline","worker_poll_stale",None)),
        _ if !super::enrolled_inspector::production_available(db,node,now)? =>
            Ok(("unavailable","inspector_or_production_not_ready",None)),
        _ => {
            let capacity=limits(db,node)?.0;
            let slots=(capacity-occupied(db,node,now)?).max(0);
            Ok(if slots==0{("full","capacity_full",Some(0))}else if slots<capacity{("busy","capacity_available",Some(slots))}else{("idle","capacity_available",Some(slots))})
        }
    }
}

fn scoped_node(db:&Connection,space:&str,project:&str,id:&str)->Result<bool,Error>{
    Ok(db.query_row("SELECT EXISTS(SELECT 1 FROM enrolled_project_scopes WHERE workspace_id=? AND project_id=? AND node_id=?)",
        params![space,project,id],|r|r.get(0))?)
}

#[derive(Default)]
struct Policy { explicit:bool, default:Option<String>, roles:BTreeMap<String,String> }
impl Policy {
    fn rank(&self,node:&str,role:&str)->i64 {
        if self.roles.get(role).is_some_and(|id|id==node){0}
        else if self.default.as_deref()==Some(node){1}else{2}
    }
    fn mode(&self)->&'static str {if self.explicit{"explicit"}else{"automatic"}}
}
fn policy(db:&Connection,s:&str,p:&str)->Result<Policy,Error>{
    let row:Option<(bool,Option<String>,String)>=db.query_row(
        "SELECT mode='explicit',default_node_id,role_defaults FROM node_preferences WHERE workspace_id=? AND project_id=?",
        params![s,p],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?;
    match row {
        Some((explicit,default,roles))=>Ok(Policy{explicit,default,roles:serde_json::from_str(&roles)?}),
        None=>Ok(Policy::default()),
    }
}
fn limits(db:&Connection,node:&str)->Result<(i64,i64),Error>{
    Ok(db.query_row("SELECT max_slots,node_priority FROM execution_nodes WHERE id=?",[node],|r|Ok((r.get(0)?,r.get(1)?)))?)
}
fn pool(db:&Connection,s:&str,p:&str)->Result<Vec<String>,Error>{
    Ok(db.prepare("SELECT DISTINCT node_id FROM enrolled_project_scopes WHERE workspace_id=? AND project_id=? ORDER BY node_id")?
    .query_map(params![s,p],|r|r.get(0))?.collect::<rusqlite::Result<_>>()?)
}

fn view(db:&Connection,actor:&AccountIdentity,space:&str,project:&str,now:i64)->Result<Value,Error>{
    permit(db,actor,space,project,"project.read")?;
    let can_view=permit(db,actor,space,project,"operations.read").is_ok();
    let can_manage=can_view && permit(db,actor,space,project,"project.manage").is_ok();
    let rev=version(db,space,project)?;
    let configured=members(db,space,project)?;
    let pref=policy(db,space,project)?;
    if !can_view {
        return Ok(json!({"version":rev,"mode":pref.mode(),
            "default_node_id":null,"can_manage":false,"empty_reason":"node_visibility_restricted","nodes":[]}));
    }
    let mut nodes=Vec::new();
    let mut any_eligible=false;
    let mut any_selectable=false;
    let mut query=db.prepare("SELECT id,node_name,project_id,state,roles,capabilities,registration_scope FROM execution_nodes n
        WHERE (n.workspace_id=?1 AND (n.project_id=?2 OR n.registration_scope='workspace')) OR EXISTS(
          SELECT 1 FROM project_execution_node_members m WHERE m.workspace_id=?1 AND m.project_id=?2 AND m.node_id=n.id)
        ORDER BY n.node_name,n.id")?;
    let mut result=query.query(params![space,project])?;
    while let Some(row)=result.next()? {
        let id:String=row.get(0)?;
        let shown=configured.iter().any(|(candidate,_)|candidate==&id);
        let selectable=scoped_node(db,space,project,&id)?;
        any_selectable|=selectable;
        if !selectable {
            if shown {
                nodes.push(json!({"node_id":id,"node_name":null,"configured":true,"selectable":false,
                    "state":"unavailable","reason":"node_scope_unavailable","roles":[],"capabilities":[],"free_slots":null}));
            }
            continue;
        }
        let registration:String=row.get(3)?;
        let (state,reason,free)=status(db,&id,&registration,now)?;
        let (capacity,priority)=limits(db,&id)?;
        any_eligible|=(!pref.explicit || shown) && free.is_some_and(|count|count>0);
        nodes.push(json!({"node_id":id,"node_name":row.get::<_,String>(1)?,
            "configured":shown,"selected":!pref.explicit||shown,"capacity":capacity,"priority":priority,
            "registration_scope":row.get::<_,String>(6)?,"occupied":occupied(db,&id,now)?,"selectable":true,"state":state,"reason":reason,
            "roles":serde_json::from_str::<Value>(&row.get::<_,String>(4)?)?,
            "capabilities":serde_json::from_str::<Value>(&row.get::<_,String>(5)?)?,"free_slots":free}));
    }
    let workspace_registry:bool=db.query_row("SELECT EXISTS(SELECT 1 FROM execution_nodes n
        WHERE n.workspace_id=?1 AND n.project_id=?2)",params![space,project],|r|r.get(0))?;
    let no_other_workspace_registry = actor.superadministrator &&
        !db.query_row("SELECT EXISTS(SELECT 1 FROM execution_nodes WHERE workspace_id=?1)",[space],|r|r.get::<_,bool>(0))?;
    let empty=if pref.explicit && configured.is_empty() {Some("explicit_empty")}
        else if !workspace_registry && no_other_workspace_registry {Some("workspace_has_no_registered_nodes")}
        else if !any_selectable && configured.is_empty() {Some("no_authorized_project_nodes")}
        else if !any_eligible {Some("no_currently_eligible_node")} else {None};
    Ok(json!({"version":rev,"mode":pref.mode(),"default_node_id":pref.default,"role_defaults":pref.roles,
        "can_manage":can_manage,"empty_reason":empty,"nodes":nodes}))
}

impl Store {
    pub(crate) fn project_execution_nodes(&self,actor:&AccountIdentity,space:&str,project:&str,now:i64)->Result<Value,Error>{
        view(&self.db,actor,space,project,now)
    }

    pub(crate) fn change_project_execution_nodes(&mut self,actor:&AccountIdentity,space:&str,project:&str,
        change:Change,now:i64)->Result<Value,Error>{
        let mode=change.mode.as_deref().unwrap_or("explicit");
        let ids:HashSet<_>=change.node_ids.iter().collect();
        if change.expected_version<0 || ids.len()!=change.node_ids.len() || ids.len()>128
            || ids.iter().any(|id|!valid_text(id,128))
            || !matches!(mode,"automatic"|"explicit") {
            return Err(Error::BadRequest("invalid project execution node configuration"));
        }
        let tx=self.db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        for action in ["project.read","project.manage","operations.read"] {permit(&tx,actor,space,project,action)?;}
        let rev=version(&tx,space,project)?;
        if rev!=change.expected_version {return Err(Error::Conflict("project execution node configuration version changed"));}
        let previous=members(&tx,space,project)?;
        let old=policy(&tx,space,project)?;
        let mut roles=change.role_defaults.unwrap_or(old.roles);
        if mode=="explicit" {roles.retain(|_,id|ids.contains(id));}
        let default=change.default_node_id.filter(|id|mode=="automatic" || ids.contains(id));
        if let Some(id)=&default {
            if !scoped_node(&tx,space,project,id)? {return Err(Error::Forbidden("default outside node scope"));}
        }
        for (role,id) in &roles {
            if !matches!(role.as_str(),"test-worker"|"test-leader"|"test-auditor")
                || !scoped_node(&tx,space,project,id)? {
                return Err(Error::BadRequest("invalid role preference"));
            }
        }
        for id in &change.node_ids {
            let retained=previous.iter().find(|(node,_)|node==id);
            if !scoped_node(&tx,space,project,id)? && (retained.is_none() ||
                 default.as_ref()==Some(id) && !retained.is_some_and(|(_,is_default)|*is_default)) {
                return Err(Error::Forbidden("execution node has no current authorization for this project"));
            }
        }
        tx.execute("INSERT INTO project_execution_node_settings VALUES(?1,?2,?3)
            ON CONFLICT(workspace_id,project_id) DO UPDATE SET version=excluded.version",params![space,project,rev+1])?;
        tx.execute("INSERT INTO node_preferences VALUES(?,?,?,?,?) ON CONFLICT(workspace_id,project_id) DO UPDATE SET
            mode=excluded.mode,default_node_id=excluded.default_node_id,role_defaults=excluded.role_defaults",
            params![space,project,mode,default,serde_json::to_string(&roles)?])?;
        tx.execute("DELETE FROM project_execution_node_members WHERE workspace_id=?1 AND project_id=?2",params![space,project])?;
        for id in change.node_ids.iter().filter(|_| mode=="explicit") {
            tx.execute("INSERT INTO project_execution_node_members VALUES(?1,?2,?3,?4)",
                params![space,project,id,default.as_ref()==Some(id)])?;
        }
        tx.execute("INSERT INTO workspace_authorization_audit(at,principal_id,channel,workspace_id,project_id,
            object_kind,object_id,object_version,action,outcome,reason)
            VALUES(?1,?2,'workbench',?3,?4,'project',?4,?5,'project.execution_nodes.update','allowed','project candidate preference')",
            params![now,actor.principal_id,space,project,rev+1])?;
        let response=view(&tx,actor,space,project,now)?;
        tx.commit()?;
        Ok(response)
    }
}

pub(super) enum Selection {
    Wait,
    Unconfigured,
    Configured(i64,&'static str),
}

pub(super) fn select(db:&Connection,task:i64,space:Option<&str>,project:Option<&str>,enrolled:bool,
    runner:&str,now:i64)->Result<Selection,Error>{
    let role:String=db.query_row("SELECT role_id FROM tasks WHERE id=?",[task],|r|r.get(0))?;
    if db.query_row("SELECT EXISTS(SELECT 1 FROM master_case_activity_workers a JOIN master_planning_work w ON w.id=a.work_id
        WHERE (a.task_id=?1 OR EXISTS(SELECT 1 FROM reviews r WHERE r.source_task_id=a.task_id AND (r.auditor_task_id=?1 OR r.rework_task_id=?1)))
        AND (EXISTS(SELECT 1 FROM task_lifecycle_holds h WHERE h.task_id=w.task_id) OR EXISTS(SELECT 1 FROM team_resume_pending h WHERE h.task_id=w.task_id)))",[task],|r|r.get::<_,bool>(0))?{return Ok(Selection::Wait)}
    let team:Option<String>=db.query_row("SELECT a.runner_id FROM team_assignments a
        WHERE a.task_id=?1 OR EXISTS(SELECT 1 FROM reviews r WHERE r.source_task_id=a.task_id
        AND (r.auditor_task_id=?1 OR r.rework_task_id=?1))",[task],|r|r.get(0)).optional()?;
    if enrolled && role=="test-auditor" && team.is_none(){return Ok(Selection::Wait);}
    if team.as_deref().is_some_and(|n| !enrolled || n!=runner){return Ok(Selection::Wait)}
    if enrolled && !can_node_accept_task(db, runner, task, true, now)? {
        return Ok(Selection::Wait);
    }
    // W3-R4: Multi-node anti-affinity for test-auditor (avoid same node as source worker when another online node is free; single-node falls back to isolated sandbox)
    if enrolled && role == "test-auditor" {
        let same_as_source_worker: bool = db
            .query_row(
                "SELECT EXISTS(
                    SELECT 1 FROM reviews r
                    JOIN attempts a ON a.id = r.source_attempt_id
                    WHERE r.auditor_task_id = ?1 AND a.runner_id = ?2
                 )",
                params![task, runner],
                |r| r.get(0),
            )
            .unwrap_or(false);
        if same_as_source_worker
            && let Some(ws) = space
        {
            let other_online_free: bool = {
                let mut stmt = db.prepare(
                    "SELECT id, state FROM execution_nodes WHERE workspace_id = ?1 AND id <> ?2 AND state = 'active'",
                )?;
                let others: Vec<(String, String)> = stmt
                    .query_map(params![ws, runner], |r| Ok((r.get(0)?, r.get(1)?)))?
                    .collect::<rusqlite::Result<_>>()?;
                others
                    .into_iter()
                    .any(|(oid, reg)| status(db, &oid, &reg, now).is_ok_and(|(_, _, free)| free.is_some_and(|f| f > 0)))
            };
            if other_online_free {
                return Ok(Selection::Wait);
            }
        }
    }
    let Some(space)=space else{return Ok(Selection::Unconfigured)};
    let direct=project.is_none();
    if direct && !enrolled{return Ok(Selection::Unconfigured)}
    let project=project.unwrap_or("");
    let current=version(db,space,project)?;
    let pref=policy(db,space,project)?;
    if !enrolled {return Ok(if pref.explicit{Selection::Wait}else{Selection::Unconfigured});}
    let plan=if direct{
        db.prepare("SELECT id FROM execution_nodes WHERE workspace_id=? AND state='active' AND registration_scope='workspace'")?
        .query_map([space],|r|r.get::<_,String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?
    }else if pref.explicit {members(db,space,project)?.into_iter().map(|x|x.0).collect()}else{pool(db,space,project)?};
    if !plan.iter().any(|node|node==runner) {return Ok(Selection::Wait);}
    let required:(bool,bool,bool,Option<String>)=db.query_row(
        "SELECT EXISTS(SELECT 1 FROM defect_builds WHERE verification_task_id=?1),
          EXISTS(SELECT 1 FROM seal_regression_members WHERE verification_task_id=?1),
          EXISTS(SELECT 1 FROM fix_impact_cases WHERE task_id=?1),
          (SELECT b.target_environment FROM workspace_task_baselines b JOIN task_scopes s
            ON s.task_id=b.task_id AND s.scope_version=b.scope_version WHERE s.task_id=?1)",
        [task],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?)),
    )?;
    if required.3.as_deref().is_some_and(|environment|environment!="synthetic-local") {
        return Ok(Selection::Wait);
    }
    let mut eligible=Vec::new();
    for node in &plan {
        if team.as_ref().is_some_and(|n|n!=node){continue;}
        let (capacity,priority)=limits(db,node)?;
        let used=occupied(db,node,now)?;
        if (!direct && !scoped_node(db,space,project,node)?) ||
            !super::enrolled_inspector::production_available(db,node,now)? ||
            used >= capacity {continue;}
        let poll:bool=db.query_row("SELECT EXISTS(SELECT 1 FROM project_execution_node_polls p
          JOIN execution_node_credentials c ON c.node_id=p.node_id AND c.token_sha256=p.binding_digest
            AND c.component='runner' AND c.revoked_at IS NULL
          JOIN execution_nodes n ON n.id=p.node_id AND n.production_manifest=1
          WHERE p.node_id=?1 AND p.seen_at BETWEEN ?2 AND ?3 AND (NOT ?4 OR p.defect)
              AND (NOT ?5 OR p.seal) AND (NOT ?6 OR p.impact))",
          params![node,now-POLL_TTL,now,required.0,required.1,required.2],|r|r.get(0))?;
        if poll {eligible.push((node.as_str(),(used>0,pref.rank(node,&role),-priority)));}
    }
    let Some(best)=eligible.iter().map(|x|x.1).min() else{return Ok(Selection::Wait)};
    if !eligible.contains(&(runner,best)){return Ok(Selection::Wait);}
    if current==0{return Ok(Selection::Unconfigured);}
    let reason=if best.1>0 && pref.roles.contains_key(&role) {"role_default_busy_or_unavailable"}
        else if best.1==2 && pref.default.is_some() {"configured_default_unavailable"}
        else if best.0 {"configured_busy_capacity"}
        else if best.1==0 {"role_default_idle"}
        else if best.1==1 {"configured_default_idle"}
        else {"configured_first_idle"};
    Ok(Selection::Configured(current,reason))
}

pub(super) fn automatic_planner(db:&Connection,space:&str,project:&str,node:&str,now:i64)->Result<bool,Error>{
    if !scoped_node(db,space,project,node)?
        || !super::enrolled_inspector::production_available(db,node,now)?
        || occupied(db,node,now)?>=limits(db,node)?.0 {return Ok(false);}
    Ok(db.query_row("SELECT EXISTS(SELECT 1 FROM execution_nodes n JOIN master_planning_nodes p ON p.runner_id=n.id
        JOIN execution_node_credentials c ON c.node_id=n.id AND c.token_sha256=p.binding_digest
            AND c.component='runner' AND c.revoked_at IS NULL
        WHERE n.id=?1 AND n.planner_manifest=1)",
        [node],|r|r.get(0))?)
}

pub(super) fn rank_planner(db:&Connection,s:&str,p:&str,node:&str,formal:bool,now:i64)->Result<Option<i64>,Error>{
    let pref=policy(db,s,p)?;
    if pref.explicit && !members(db,s,p)?.iter().any(|v|v.0==node){return Ok(None);}
    let registered:bool=db.query_row("SELECT EXISTS(SELECT 1 FROM execution_nodes WHERE id=?)",[node],|r|r.get(0))?;
    if registered || formal || pref.explicit {
        if !automatic_planner(db,s,p,node,now)? {return Ok(None);}
    }
    Ok(Some(pref.rank(node,"test-leader")))
}
pub(super) fn default_configured(db:&Connection,s:&str,p:&str)->Result<bool,Error>{
    let pref=policy(db,s,p)?;
    Ok(pref.default.is_some() || pref.roles.contains_key("test-leader"))
}

pub(super) fn planner_counts(db:&Connection,space:&str,project:&str,work:i64,manifest:&Value,now:i64)->Result<(String,i64,i64,String),Error>{
    let pref=policy(db,space,project)?;
    let configured=members(db,space,project)?;
    let candidates=super::master_scheduler::eligible(db,work,manifest,now)?;
    let (mut matched,mut available)=(0,0);
    let mut reasons=std::collections::BTreeSet::new();
    for node in pool(db,space,project)? {
        if pref.explicit && !configured.iter().any(|x|x.0==node){continue;}
        if !db.query_row("SELECT EXISTS(SELECT 1 FROM execution_nodes n WHERE n.id=? AND n.planner_manifest=1)",[&node],|r|r.get::<_,bool>(0))? {continue;}
        matched+=1;
        if db.query_row("SELECT EXISTS(SELECT 1 FROM team_owners o JOIN master_planning_work w ON w.id=?1
            WHERE (o.runner_id=?2)<>(o.task_id=w.task_id))",params![work,node],|r|r.get::<_,bool>(0))?{
            reasons.insert("Leader 已负责其他主任务或本任务须由原 Leader 续办");continue;
        }
        if candidates.iter().any(|x|x.0==node) && automatic_planner(db,space,project,&node,now)? {available+=1;continue;}
        let info=db.query_row("SELECT environment,heartbeat_at,free_slots FROM master_planning_nodes WHERE runner_id=?",[&node],|r|Ok((r.get::<_,String>(0)?,r.get::<_,i64>(1)?,r.get::<_,i64>(2)?))).optional()?;
        reasons.insert(match info {
          None=>"尚未收到规划心跳",
          Some((_,at,_)) if at<=now-30=>"匹配的执行机离线",
          Some((env,_,_)) if Some(env.as_str())!=manifest["target_environment"].as_str()=>"执行环境不匹配",
          Some((_,_,slots)) if slots<=0 || occupied(db,&node,now)?>=limits(db,&node)?.0=>"执行机容量已满",
          _ if !super::enrolled_inspector::production_available(db,&node,now)?=>"监督或验证未就绪",
          _=>"节点当前不可领取，资格待核实"
        });
    }
    let reason=if pref.explicit && configured.is_empty(){String::from("指定清单为空")}
        else if !db.query_row("SELECT EXISTS(SELECT 1 FROM execution_nodes WHERE workspace_id=?)",[space],|r|r.get::<_,bool>(0))?{String::from("工作空间暂无执行机")}
        else if matched==0{String::from("当前项目没有可领取规划任务的执行机")}
        else if available==0{reasons.into_iter().collect::<Vec<_>>().join("、")}else{String::from("等待合规执行机领取")};
    Ok((pref.mode().into(),matched,available,reason.into()))
}
