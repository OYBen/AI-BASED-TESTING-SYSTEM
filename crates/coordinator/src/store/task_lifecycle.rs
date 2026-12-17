use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{Error, Store, digest, event, get_task, inspector, valid_text, valid_workspace_id,
    workspace_auth::require_workspace_permission, workspace_scope::{WorkspaceScope, task_scope}};

const ACTION: &str = "workspace.task.lifecycle.control";
const CHANGED: Error = Error::Conflict("任务状态或受影响范围已变化，请刷新后重试");

#[derive(Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all="snake_case")]
enum Action { Pause, Resume, Stop, Restart, Cancel }

impl Action {
    fn key(self) -> &'static str {
        match self { Self::Pause=>"pause", Self::Resume=>"resume", Self::Stop=>"stop",
            Self::Restart=>"restart", Self::Cancel=>"cancel" }
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Decision {
    request_key: String,
    expected_version: i64,
    expected_scope_version: i64,
    expected_task_version: i64,
    action: Action,
    reason: Option<String>,
    impact_digest: Option<String>,
    manifest_digest: Option<String>,
}

struct Control {
    version: i64,
    scope_version: i64,
    action: String,
    previous: String,
    requested: i64,
    actor: String,
    request: String,
    manifest_digest: Option<String>,
}

fn current(db: &Connection, task: i64) -> Result<Option<Control>, Error> {
    Ok(db.query_row(
        "SELECT version,scope_version,action,previous_status,requested_at,actor_id,request,manifest_digest
         FROM task_lifecycle_current WHERE task_id=?1",
        [task],|r|Ok(Control{version:r.get(0)?,scope_version:r.get(1)?,action:r.get(2)?,previous:r.get(3)?,
            requested:r.get(4)?,actor:r.get(5)?,request:r.get(6)?,manifest_digest:r.get(7)?}),
    ).optional()?)
}

fn allows(db: &Connection, actor: &str, action: &str, scope: &WorkspaceScope, task: i64) -> Result<(),Error> {
    if action==ACTION {
        if !super::workspace_roles::role_authority(db)? || !super::workspace_memberships::is_authoritative(db)? {
            return Err(Error::Forbidden("当前授权模式未启用任务级控制"));
        }
        // An exact explicit deny remains effective even when a role supplies a default.
        let denied: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM workspace_permissions WHERE principal_id=?1
             AND workspace_id=?2 AND project_id IS ?3 AND action=?4 AND object_kind='task'
             AND (object_id=?5 OR object_id='*') AND active=0)",
            params![actor,scope.workspace_id,scope.delivery_project_id,ACTION,task.to_string()],|r|r.get(0),
        )?;
        if denied { return Err(Error::Forbidden("任务控制权限已停用")); }
    }
    require_workspace_permission(db,actor,action,&scope.workspace_id,scope.delivery_project_id.as_deref(),
                                 "task",&task.to_string())
}

pub(super) fn worker_was_controlled(db:&Connection,task:i64,attempt:i64)->Result<bool,Error> {
    Ok(db.query_row("SELECT EXISTS(SELECT 1 FROM task_lifecycle_worker_targets WHERE task_id=?1 AND attempt_id=?2)",
        params![task,attempt],|row|row.get(0))?)
}

pub(super) fn record_worker_late(db:&Connection,task:i64,attempt:i64,outcome:&str,evidence:&str,now:i64)
    ->Result<(),Error> {
    db.execute("INSERT INTO task_lifecycle_late_worker_results VALUES(?1,?2,?3,?4,?5)
        ON CONFLICT(attempt_id) DO NOTHING",params![attempt,task,outcome,evidence,now])?;
    let same:bool=db.query_row(
        "SELECT outcome=?2 AND evidence=?3 FROM task_lifecycle_late_worker_results WHERE attempt_id=?1",
        params![attempt,outcome,evidence],|row|row.get(0),
    )?;
    if same {Ok(())} else {Err(Error::Conflict("旧执行结果已登记"))}
}

pub(super) fn planner_was_controlled(db:&Connection,work:i64,generation:i64)->Result<bool,Error> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM task_lifecycle_planner_targets WHERE work_id=?1 AND generation=?2)",
        params![work,generation],|r|r.get(0),
    )?)
}

pub(super) fn record_planner_late(db:&Connection,work:i64,generation:i64,digest:&str,proposal:&str,now:i64)
    ->Result<(),Error> {
    db.execute("INSERT INTO task_lifecycle_late_planner_results VALUES(?1,?2,?3,?4,?5)
        ON CONFLICT(work_id,generation) DO NOTHING",params![work,generation,digest,proposal,now])?;
    let same:bool=db.query_row(
        "SELECT proposal_digest=?3 AND proposal=?4 FROM task_lifecycle_late_planner_results WHERE work_id=?1 AND generation=?2",
        params![work,generation,digest,proposal],|r|r.get(0),
    )?;
    if same {Ok(())} else {Err(Error::Conflict("旧规划结果已登记"))}
}

pub(super) fn is_held(db:&Connection,task:i64)->Result<bool,Error> {
    Ok(db.query_row("SELECT EXISTS(SELECT 1 FROM task_lifecycle_holds WHERE task_id=?1)",
        [task],|r|r.get(0))?)
}

pub(super) fn ensure_dispatch(db: &Connection, task: i64) -> Result<(),Error> {
    if is_held(db,task)? { Err(Error::Conflict("任务控制已暂停新工作")) } else { Ok(()) }
}

fn terminal(db: &Connection, task: i64) -> Result<bool,Error> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM master_case_completions WHERE task_id=?1)
         OR EXISTS(SELECT 1 FROM demand_delivery_decisions d WHERE d.task_id=?1 AND d.decision='archive'
                 AND d.plan_version=(SELECT max(p.version) FROM leader_plans p WHERE p.task_id=?1))
         OR EXISTS(SELECT 1 FROM reviews r JOIN report_snapshots snapshot ON snapshot.review_id=r.id
            JOIN attempts a ON a.id=r.source_attempt_id
            WHERE r.source_task_id=?1 AND r.status='archived' AND a.task_id=?1
              AND a.generation=(SELECT max(generation) FROM attempts WHERE task_id=?1))
         OR EXISTS(SELECT 1 FROM reviews r JOIN tasks t ON t.id=r.auditor_task_id
               WHERE t.id=?1 AND t.status='submitted')",
        [task],|r|r.get(0),
    )?)
}

fn worker_targets(db: &Connection, task: i64) -> Result<Vec<(i64,i64,String)>,Error> {
    let mut q=db.prepare(
        "SELECT id,generation,status FROM attempts WHERE task_id=?1
          AND status IN ('claimed','loaded','running','stop_pending') ORDER BY id")?;
    Ok(q.query_map([task],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?.collect::<Result<_,_>>()?)
}

fn planner_targets(db: &Connection, task: i64, now: i64) -> Result<Vec<(i64,i64,bool)>,Error> {
    let mut q=db.prepare(
        "SELECT l.work_id,l.generation,l.loaded_at IS NOT NULL
         FROM master_planning_unreconciled_leases l JOIN master_planning_work w ON w.id=l.work_id
         WHERE w.task_id=?1 AND (l.loaded_at IS NOT NULL OR l.expires_at>?2)
           AND NOT EXISTS(SELECT 1 FROM team_plan_proof r WHERE r.work_id=l.work_id AND r.generation=l.generation)
         ORDER BY l.work_id,l.generation")?;
    Ok(q.query_map(params![task,now],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?.collect::<Result<_,_>>()?)
}

fn pending(db: &Connection, task: i64, version: i64) -> Result<bool,Error> {
    Ok(db.query_row("SELECT EXISTS(SELECT 1 FROM lifecycle_effective WHERE task_id=? AND version=? AND draining)",params![task,version],|r|r.get(0))?)
}

pub(super) fn resume_pending(db:&Connection,task:i64)->Result<bool,Error>{
    Ok(db.query_row("SELECT EXISTS(SELECT 1 FROM team_resume_pending WHERE task_id=?)",[task],|r|r.get(0))?)
}

fn cancellation_impact(db:&Connection, actor:&str, task:i64, scope:&WorkspaceScope, now:i64) -> Result<(Value,Vec<i64>),Error> {
    let mut stmt=db.prepare(
        "SELECT DISTINCT i.worker_task_id FROM leader_plan_items i WHERE i.task_id=?1 AND i.worker_task_id IS NOT NULL
         UNION SELECT m.task_id FROM master_planning_worker_tasks m JOIN master_planning_work w ON w.id=m.work_id
         WHERE w.task_id=?1
         UNION SELECT child_task_id FROM task_lifecycle_exclusive_children WHERE parent_task_id=?1 ORDER BY 1")?;
    let children=stmt.query_map([task],|r|r.get::<_,i64>(0))?.collect::<Result<Vec<_>,_>>()?;
    let mut details=Vec::new();
    let mut eligible=Vec::new();
    for child in children {
        if let Some(child_scope)=task_scope(db,child)? {
            if allows(db,actor,"task.read",&child_scope,child).is_ok() {
                let status=get_task(db,child)?.status;
                let exclusive:bool=db.query_row(
                    "SELECT EXISTS(SELECT 1 FROM task_lifecycle_exclusive_children WHERE child_task_id=?1 AND parent_task_id=?2)
                     AND NOT EXISTS(SELECT 1 FROM attempts WHERE task_id=?1)
                     AND NOT EXISTS(SELECT 1 FROM task_lifecycle_current WHERE task_id=?1)
                     AND NOT EXISTS(SELECT 1 FROM reviews WHERE source_task_id=?1 OR auditor_task_id=?1 OR rework_task_id=?1)
                     AND NOT EXISTS(SELECT 1 FROM leader_plans WHERE task_id=?1 OR leader_task_id=?1)
                     AND NOT EXISTS(SELECT 1 FROM leader_plan_items WHERE worker_task_id=?1 AND task_id<>?2)
                     AND NOT EXISTS(SELECT 1 FROM master_planning_worker_tasks mw JOIN master_planning_work w ON w.id=mw.work_id
                         WHERE mw.task_id=?1 AND w.task_id<>?2)
                     AND NOT EXISTS(SELECT 1 FROM master_planning_work WHERE task_id=?1)
                     AND NOT EXISTS(SELECT 1 FROM workspace_scope_transfers WHERE task_id=?1)",
                    params![child,task],|row|row.get(0),
                )?;
                let auto=exclusive && matches!(status.as_str(),"received"|"ready")
                    && child_scope.workspace_id==scope.workspace_id && child_scope.delivery_project_id==scope.delivery_project_id
                    && allows(db,actor,ACTION,&child_scope,child).is_ok();
                if auto {eligible.push(child);}
                details.push(json!({"task_id":child,"status":status,"scope_version":child_scope.scope_version,
                    "disposition":if auto {"cancel_with_parent"} else {"retained"}}));
            }
        }
    }
    let work=worker_targets(db,task)?;
    let planner=planner_targets(db,task,now)?;
    let projection=json!({"scope_version":scope.scope_version,"children":details,"worker_attempts":work,
        "planner_leases":planner,"external_effects_pending":super::work_control::ensure_reconciled(db,task).is_err()});
    Ok((projection,eligible))
}

fn frozen_manifest(db:&Connection,task:i64)->Result<Option<String>,Error> {
    let encoded:Option<String>=db.query_row("SELECT manifest FROM tasks WHERE id=?1",[task],|r|r.get(0))?;
    Ok(encoded.as_deref().map(|manifest|digest(manifest.as_bytes())))
}

fn task_version(db:&Connection,task:i64)->Result<i64,Error> {
    Ok(db.query_row("SELECT coalesce(max(id),0) FROM events WHERE task_id=?1",[task],|r|r.get(0))?)
}

fn view(db:&Connection,actor:&str,task:i64,scope:&WorkspaceScope,now:i64)->Result<Value,Error> {
    let carried=current(db,task)?;
    let raw=get_task(db,task)?.status;
    let version=carried.as_ref().map_or(0,|r|r.version);
    let stale_scope=carried.as_ref().is_some_and(|r|r.scope_version!=scope.scope_version);
    let draining=pending(db,task,version)?;
    let (state,board)=match (carried.as_ref().map(|r|r.action.as_str()),draining) {
        (Some("pause"),true)=>("pausing",None),
        (Some("pause"),false)=>("suspended",Some("suspended")),
        (Some("stop"),true)=>("stopping",None),
        (Some("stop"),false)=>("execution_stopped",Some("waiting")),
        (Some("cancel"),true)=>("cancelling",None),
        (Some("cancel"),false)=>("cancelled",Some("cancelled")),
        _=>("active",None),
    };
    let controlled=allows(db,actor,ACTION,scope,task).is_ok();
    let work_exists=!worker_targets(db,task)?.is_empty() || !planner_targets(db,task,now)?.is_empty();
    let manifest=match carried.as_ref() {
        Some(control) if matches!(control.action.as_str(),"pause"|"stop"|"cancel")=>control.manifest_digest.clone(),
        _=>frozen_manifest(db,task)?,
    };
    let (impact,_)=cancellation_impact(db,actor,task,scope,now)?;
    let mut actions=Vec::new();
    if controlled && !stale_scope && !terminal(db,task)? {
        match state {
            "active" => { actions.extend(["pause","cancel"]); if work_exists {actions.push("stop");} }
            "pausing" => { actions.push("cancel"); if work_exists {actions.push("stop");} }
            "suspended" => actions.extend(["resume","cancel"]),
            "stopping" => actions.push("cancel"),
            "execution_stopped" => actions.extend(["cancel","restart"]),
            _=>{}
        }
    }
    let effective_at = if draining {None} else if let Some(control)=carried.as_ref() {
        Some(db.query_row(
            "SELECT max(?3,
                coalesce((SELECT max(x.recorded_at) FROM team_normal_exits x JOIN master_planning_work w ON w.id=x.work_id WHERE w.task_id=?1 AND x.recorded_at>=?3 AND ?2=(SELECT version FROM task_lifecycle_current WHERE task_id=?1 AND action IN ('pause','cancel','stop'))),?3),
                coalesce((SELECT max(e.at) FROM task_lifecycle_worker_targets w
                    JOIN events e ON e.attempt_id=w.attempt_id AND e.kind='stopped'
                    WHERE w.task_id=?1 AND w.version=?2),?3),
                coalesce((SELECT max(r.recorded_at) FROM task_lifecycle_planner_targets p
                    JOIN master_planning_stop_commands c ON c.work_id=p.work_id AND c.generation=p.generation
                    JOIN master_planning_exit_receipts r ON r.command_id=c.id
                    WHERE p.task_id=?1 AND p.version=?2),?3))",
            params![task,version,control.requested],|row|row.get::<_,i64>(0),
        )?)
    } else { None };
    let mut evidence_query=db.prepare(
        "SELECT a.id,a.generation,a.status,a.outcome,late.outcome,late.recorded_at
           FROM attempts a LEFT JOIN task_lifecycle_late_worker_results late ON late.attempt_id=a.id
           LEFT JOIN attempt_delivery_scopes scope ON scope.attempt_id=a.id
          WHERE a.task_id=?1 AND
                (scope.scope_version=?2 AND scope.workspace_id=?3 AND scope.project_id IS ?4 OR scope.attempt_id IS NULL AND ?2=1)
          ORDER BY a.generation DESC LIMIT 100"
    )?;
    let attempts=evidence_query.query_map(params![task,scope.scope_version,scope.workspace_id,scope.delivery_project_id],|row|Ok(json!({
        "attempt_id":row.get::<_,i64>(0)?,"generation":row.get::<_,i64>(1)?,"status":row.get::<_,String>(2)?,
        "outcome":row.get::<_,Option<String>>(3)?,"late_outcome":row.get::<_,Option<String>>(4)?,
        "late_recorded_at":row.get::<_,Option<i64>>(5)?,
    })))?.collect::<Result<Vec<_>,_>>()?;
    let reason=carried.as_ref().and_then(|r|serde_json::from_str::<Decision>(&r.request).ok()).and_then(|d|d.reason);
    Ok(json!({"task_id":task,"version":version,"scope_version":scope.scope_version,
        "resume_pending":resume_pending(db,task)?,"state":state,"board_status":board,"task_status":raw,"exit_pending":draining,
        "allowed_actions":actions,"task_version":task_version(db,task)?,"reason":reason,"actor_id":carried.as_ref().map(|r|&r.actor),
        "requested_at":carried.as_ref().map(|r|r.requested),"effective_at":effective_at,
        "attempt_results":attempts,"checkpoint_resume_available":false,"restart_manifest_digest":manifest,
        "impact_digest":digest(&serde_json::to_vec(&impact)?),"impact":impact}))
}

impl Store {
    pub(crate) fn task_lifecycle(&self,actor:&str,task:i64,now:i64)->Result<Value,Error> {
        let scope=task_scope(&self.db,task)?.ok_or(Error::NotFound)?;
        allows(&self.db,actor,"task.read",&scope,task)?;
        view(&self.db,actor,task,&scope,now)
    }

    pub(crate) fn change_task_lifecycle(&mut self,actor:&str,task:i64,input:Decision,now:i64)->Result<Value,Error> {
        if !valid_workspace_id(&input.request_key) || input.expected_version<0 || input.expected_scope_version<1
            || input.reason.as_deref().is_some_and(|text|!valid_text(text,2048))
            || input.action==Action::Cancel && input.reason.is_none() {
            return Err(Error::BadRequest("无效任务控制请求"));
        }
        let evidence_root=self.evidence_dir.clone();
        let tx=self.db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let scope=task_scope(&tx,task)?.ok_or(Error::NotFound)?;
        allows(&tx,actor,ACTION,&scope,task)?;
        let encoded=serde_json::to_string(&input)?;
        if let Some((prior,request))=tx.query_row(
            "SELECT actor_id,request FROM task_lifecycle_requests WHERE task_id=?1 AND request_key=?2",
            params![task,input.request_key],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?)),
        ).optional()? {
            if prior==actor && request==encoded { return view(&tx,actor,task,&scope,now); }
            return Err(CHANGED);
        }
        let transferring:bool=tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM workspace_scope_transfers WHERE task_id=?1 AND completed_at IS NULL)",
            [task],|r|r.get(0),
        )?;
        if transferring {return Err(CHANGED);}
        let from=current(&tx,task)?;
        let before=view(&tx,actor,task,&scope,now)?;
        if before["version"]!=input.expected_version || scope.scope_version!=input.expected_scope_version
            || before["task_version"]!=input.expected_task_version
            || !before["allowed_actions"].as_array().is_some_and(|actions|actions.iter().any(|action|action==input.action.key())) {
            return Err(CHANGED);
        }
        let affected_children=if input.action==Action::Cancel {
            let (impact,children)=cancellation_impact(&tx,actor,task,&scope,now)?;
            let confirmed=digest(&serde_json::to_vec(&impact)?);
            if Some(confirmed.as_str())!=input.impact_digest.as_deref() {return Err(CHANGED);}
            children
        }else{Vec::new()};
        let raw=get_task(&tx,task)?.status;
        let previous=from.as_ref().filter(|r|matches!(r.action.as_str(),"pause"|"stop")).map_or(raw.as_str(),|r|r.previous.as_str());
        let version=input.expected_version+1;
        let manifest=frozen_manifest(&tx,task)?;
        let frozen=from.as_ref().filter(|r|matches!(r.action.as_str(),"pause"|"stop"|"cancel"));
        let intended=frozen.map_or(manifest.as_deref(),|old|old.manifest_digest.as_deref());
        if matches!(input.action,Action::Resume|Action::Restart) {
            super::work_control::ensure_reconciled(&tx,task)?;
            if manifest.as_deref()!=intended ||
                input.action==Action::Restart && input.manifest_digest.as_deref()!=intended {
                return Err(CHANGED);
            }
        }
        let authority=if super::workbench_accounts::browser_system_authority(actor) {"system_superadministrator"} else {"editor"};
        tx.execute(
            "INSERT INTO task_lifecycle_requests(task_id,version,scope_version,request_key,action,previous_status,actor_id,authority,requested_at,request,manifest_digest)
            VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
            params![task,version,scope.scope_version,input.request_key,input.action.key(),previous,actor,authority,now,encoded,intended],
        )?;
        match input.action {
            Action::Pause | Action::Stop | Action::Cancel => fence(&tx,task,&scope,version,now)?,
            Action::Resume | Action::Restart => {
                if input.action==Action::Resume {
                    tx.execute("INSERT INTO team_resumes(task_id,version,work_id,previous_runner,previous_generation,proposal_digest)
                     SELECT ?1,?2,w.id,l.runner_id,l.generation,(SELECT proposal_digest FROM master_planning_results WHERE work_id=w.id) FROM master_planning_work w
                     JOIN master_planning_leases l ON l.work_id=w.id
                     WHERE w.task_id=?1 AND l.accepted_at IS NOT NULL AND w.scope_version=?3
                     ORDER BY l.rowid DESC LIMIT 1",params![task,version,scope.scope_version])?;
                }
                if raw=="stopped" || input.action==Action::Restart {
                    let next=if matches!(previous,"claimed"|"loaded"|"running"|"stop_pending"|"ready") {
                        "ready"
                    }else{previous};
                    super::set_task_status(&tx,task,next)?;
                    super::block_withdrawn_ready_tasks(&tx,now)?;
                }
            }
        }
        if input.action==Action::Resume {
            super::master_auto_review::resume_deferred(&tx,&evidence_root,task,now)?;
        }
        for child in affected_children {
            let child_scope=task_scope(&tx,child)?.ok_or(Error::NotFound)?;
            allows(&tx,actor,ACTION,&child_scope,child)?;
            let child_status=get_task(&tx,child)?.status;
            tx.execute("INSERT INTO task_lifecycle_requests(task_id,version,scope_version,request_key,action,
                         previous_status,actor_id,authority,parent_task_id,requested_at,request)
                        VALUES(?1,1,?2,?3,'cancel',?4,?5,?6,?7,?8,?9)",
                params![child,child_scope.scope_version,input.request_key,child_status,actor,authority,task,now,encoded])?;
            event(&tx,child,None,"task_lifecycle_cancelled_with_parent",now)?;
        }
        event(&tx,task,None,&format!("task_lifecycle_{}",input.action.key()),now)?;
        let result=view(&tx,actor,task,&scope,now)?;
        tx.commit()?;
        Ok(result)
    }
}

pub(super) fn projection(db:&Connection,actor:&str,task:i64,now:i64)->Result<Value,Error> {
    let Some(scope)=task_scope(db,task)? else{return Ok(Value::Null);};
    match allows(db,actor,"task.read",&scope,task) {
        Ok(())=>view(db,actor,task,&scope,now),
        Err(Error::Forbidden(_) | Error::NotFound)=>Ok(Value::Null),
        Err(error)=>Err(error),
    }
}

pub(super) fn board_state(db:&Connection,task:i64)->Result<Option<&'static str>,Error> {
    if resume_pending(db,task)? {return Ok(Some("waiting"))}
    let Some(control)=current(db,task)? else {return Ok(None);};
    if pending(db,task,control.version)? {return Ok(Some("waiting"));}
    Ok(match control.action.as_str() {
        "pause"=>Some("suspended"),"stop"=>Some("waiting"),"cancel"=>Some("cancelled"),_=>None,
    })
}

fn fence(tx:&Transaction<'_>,task:i64,scope:&WorkspaceScope,version:i64,now:i64)->Result<(),Error> {
    for (attempt,_,status) in worker_targets(tx,task)? {
        if super::workspace_direct::evidence_scope(tx,task,attempt)?!=*scope { return Err(CHANGED); }
        tx.execute("INSERT INTO task_lifecycle_worker_targets VALUES(?1,?2,?3)",params![task,version,attempt])?;
        if matches!(status.as_str(),"claimed"|"loaded") {
            // Runner.start and this fence share the same writer lock; no accepted start can be lost.
            super::transition(tx,attempt,task,"stopped",now)?;
            event(tx,task,Some(attempt),"lifecycle_revoked_before_start",now)?;
        } else if status=="running" {
            super::transition(tx,attempt,task,"stop_pending",now)?;
            inspector::enqueue_stop(tx,attempt,now)?;
        }
    }
    for (work,generation,loaded) in planner_targets(tx,task,now)? {
        let matches:bool=tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM master_planning_work WHERE id=?1 AND scope_version=?2 AND task_id=?3
             AND json_extract(manifest,'$.workspace_id')=?4 AND json_extract(manifest,'$.project_id') IS ?5)",
            params![work,scope.scope_version,task,scope.workspace_id,scope.delivery_project_id],|row|row.get(0),
        )?;
        if !matches { return Err(CHANGED); }
        tx.execute("INSERT INTO task_lifecycle_planner_targets VALUES(?1,?2,?3,?4)",params![task,version,work,generation])?;
        tx.execute("UPDATE master_planning_leases SET expires_at=min(expires_at,?3)
            WHERE work_id=?1 AND generation=?2",params![work,generation,now])?;
        if loaded {
            tx.execute("INSERT OR IGNORE INTO master_planning_stop_commands
                (work_id,generation,runner_id,inspector_id,manifest_digest,requested_at)
                SELECT l.work_id,l.generation,l.runner_id,i.inspector_id,l.manifest_digest,?3
                FROM master_planning_leases l JOIN inspector_nodes i ON i.runner_id=l.runner_id
                WHERE l.work_id=?1 AND l.generation=?2 ORDER BY i.inspector_id LIMIT 1",
                params![work,generation,now])?;
        }
    }
    Ok(())
}
