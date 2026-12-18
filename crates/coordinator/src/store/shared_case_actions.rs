use super::{
    Error, Store, digest, master_cases, valid_text,
    workspace_auth::require_workspace_permission as permit,
};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
type Res<T> = Result<T, Error>;
const STALE: Error = Error::Conflict("交付版本或结果适用性已变化");
const BAD: Error = Error::BadRequest("交付动作或范围无效");

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Action {
    operation_id: String,
    expected_version: i64,
    action: String,
    scope: Option<String>,
}
struct Current {
    intake: String,
    workspace: String,
    project: String,
    task: i64,
    revision: i64,
    state: String,
    build: String,
    scope: String,
    report: Option<i64>,
}
fn current(db: &Connection, id: i64, user: &str, now: i64) -> Res<Current> {
    let d=db.query_row("SELECT c.intake_key,i.workspace_id,s.delivery_project_id,d.task_id,d.revision,d.state,d.build,d.scope,d.report_id
    FROM shared_current_delivery d JOIN master_cases c ON d.case_id=c.id JOIN master_intakes i ON i.intake_key=c.intake_key
    JOIN task_scopes s ON s.task_id=d.task_id AND s.workspace_id=i.workspace_id AND s.scope_version=d.task_version AND s.delivery_project_id IS NOT NULL
    JOIN master_conversation_inbound b ON b.intake_key=c.intake_key JOIN conversation_messages m ON m.id=b.message_id
    JOIN conversation_segments g ON g.id=m.segment_id AND g.kind='direct' AND g.body_allowed=1
    WHERE c.id=? AND i.principal_id=? AND i.conflicted=0 AND m.content_state='available' AND m.recorded_at+g.retention_seconds>?",
    params![id,user,now],|r|Ok(Current{intake:r.get(0)?,workspace:r.get(1)?,project:r.get(2)?,task:r.get(3)?,revision:r.get(4)?,state:r.get(5)?,build:r.get(6)?,scope:r.get(7)?,report:r.get(8)?})).optional()?.ok_or(Error::NotFound)?;
    check_access(db,user,d,now)
}
fn check_access(db:&Connection,user:&str,d:Current,now:i64)->Res<Current>{
    if !super::trusted_channel_identities::intake_authorized(db, &d.intake, now)? {
        return Err(Error::NotFound);
    }
    check_permissions(db,user,d)
}
fn check_permissions(db:&Connection,user:&str,d:Current)->Res<Current>{
    permit(
        db,
        user,
        "task.create",
        &d.workspace,
        None,
        "workspace",
        &d.workspace,
    )?;
    super::projects::project_allowed(db, user, false, &d.workspace, &d.project)?;
    permit(
        db,
        user,
        "task.create",
        &d.workspace,
        Some(&d.project),
        "project",
        &d.project,
    )?;
    permit(
        db,
        user,
        "task.read",
        &d.workspace,
        Some(&d.project),
        "task",
        &d.task.to_string(),
    )?;
    Ok(d)
}
pub(super) fn material_access(db:&Connection,id:i64,user:&str,task:i64,now:i64)->Res<Option<bool>>{
    // A direct owner can predate shared delivery. Never fall back for a revoked or withdrawn delivery.
    let owner=db.query_row("SELECT i.intake_key,i.workspace_id,s.delivery_project_id
        FROM master_case_main_tasks t JOIN master_cases c ON c.id=t.case_id JOIN master_intakes i USING(intake_key)
        JOIN task_scopes s ON s.task_id=t.task_id AND s.workspace_id=i.workspace_id
        JOIN master_conversation_inbound b ON b.intake_key=i.intake_key JOIN conversation_messages m ON m.id=b.message_id
        JOIN conversation_segments g ON g.id=m.segment_id AND g.kind='direct' AND g.body_allowed=1 AND g.deactivated_at IS NULL
        WHERE t.case_id=? AND t.task_id=? AND i.principal_id=? AND i.conflicted=0 AND s.delivery_project_id IS NOT NULL
        AND m.content_state='available' AND m.recorded_at+g.retention_seconds>?
        AND NOT EXISTS(SELECT 1 FROM shared_delivery_history h WHERE h.case_id=t.case_id)",
        params![id,task,user,now],|r|Ok(Current{intake:r.get(0)?,workspace:r.get(1)?,project:r.get(2)?,task,
        revision:0,state:"OPEN".into(),build:String::new(),scope:String::new(),report:None})).optional()?;
    let access=match owner{Some(d)=>check_access(db,user,d,now),None=>current(db,id,user,now)};
    let d=match access{
        Ok(v) if v.task==task && v.state!="WITHDRAWN"=>v,
        Ok(_)|Err(Error::Forbidden(_)|Error::NotFound)=>return Ok(None),
        Err(e)=>return Err(e),
    };
    Ok(Some(d.state=="OPEN" && db.query_row("SELECT EXISTS(SELECT 1 FROM tasks WHERE id=? AND status='received')",[task],|r|r.get::<_,bool>(0))?))
}
pub(super) fn material_history_visible(db:&Connection,id:i64,user:&str,task:i64,now:i64)->Res<bool>{
    Ok(material_check(db,id,user,task,now,true)?.is_some())
}
fn material_check(db:&Connection,id:i64,user:&str,task:i64,now:i64,history:bool)->Res<Option<bool>>{
    // A direct owner can predate shared delivery. Never fall back for a revoked or withdrawn delivery.
    let owner=db.query_row("SELECT i.intake_key,i.workspace_id,s.delivery_project_id
        FROM master_case_main_tasks t JOIN master_cases c ON c.id=t.case_id JOIN master_intakes i USING(intake_key)
        JOIN task_scopes s ON s.task_id=t.task_id AND s.workspace_id=i.workspace_id
        JOIN master_conversation_inbound b ON b.intake_key=i.intake_key JOIN conversation_messages m ON m.id=b.message_id
        JOIN conversation_segments g ON g.id=m.segment_id AND g.kind='direct' AND g.body_allowed=1 AND (g.deactivated_at IS NULL OR ?5)
        WHERE t.case_id=?1 AND t.task_id=?2 AND i.principal_id=?3 AND i.conflicted=0 AND s.delivery_project_id IS NOT NULL
        AND m.content_state='available' AND m.recorded_at+g.retention_seconds>?4
        AND NOT EXISTS(SELECT 1 FROM shared_delivery_history h WHERE h.case_id=t.case_id)",
        params![id,task,user,now,history],|r|Ok(Current{intake:r.get(0)?,workspace:r.get(1)?,project:r.get(2)?,task,
        revision:0,state:"OPEN".into(),build:String::new(),scope:String::new(),report:None})).optional()?;
    let access=match owner{
        Some(d) if history && super::trusted_channel_identities::history_visible(db,&d.intake,now)?=>check_permissions(db,user,d),
        Some(d)=>check_access(db,user,d,now),None=>current(db,id,user,now)};
    let d=match access{
        Ok(v) if v.task==task && v.state!="WITHDRAWN"=>v,
        Ok(_)|Err(Error::Forbidden(_)|Error::NotFound)=>return Ok(None),
        Err(e)=>return Err(e),
    };
    Ok(Some(d.state=="OPEN" && db.query_row("SELECT EXISTS(SELECT 1 FROM tasks WHERE id=? AND status='received')",[task],|r|r.get::<_,bool>(0))?))
}
// Only receipt metadata is eligible for review. The link itself stays in the original conversation.
fn link_queue(db:&Connection,task:i64,now:i64)->Res<Vec<Value>>{
    let mut q=db.prepare("SELECT a.case_id,a.receipt_id,i.principal_id,b.intake_key
      FROM master_link_reviews l JOIN master_material_refs a USING(receipt_id)
      JOIN trusted_channel_intake_authority b USING(receipt_id)
      JOIN master_intakes i ON i.intake_key=b.intake_key
      JOIN checklist_case_tasks t ON t.case_id=a.case_id
      JOIN dingtalk_integration_receipts r ON r.id=a.receipt_id
      JOIN master_bot_command_receipts x ON x.receipt_id=a.receipt_id
      JOIN conversation_messages m ON m.id=x.message_id JOIN conversation_segments g ON g.id=m.segment_id
      WHERE t.task_id=? AND l.reviewed_at IS NULL AND r.conflicted_at_ms IS NULL AND g.deactivated_at IS NULL
        AND g.body_allowed=1 AND m.content_state='available' AND m.recorded_at+g.retention_seconds>? ORDER BY a.receipt_id")?;
    let mut rows=q.query(params![task,now])?;
    let mut items=Vec::new();
    while let Some(row)=rows.next()?{
        let id:i64=row.get(0)?;
        if material_access(db,id,&row.get::<_,String>(2)?,task,now)?==Some(true)
           && super::trusted_channel_identities::intake_authorized(db,&row.get::<_,String>(3)?,now)? {
            let receipt=row.get::<_,i64>(1)?;
            let proof:Option<(String,String)>=db.query_row("SELECT version,story FROM agent_material_reads WHERE receipt_id=? AND state='read'",[receipt],|r|Ok((r.get(0)?,r.get(1)?))).optional()?;
            items.push(json!({"case_id":id,"material_receipt":receipt,"read":proof.is_some(),"version":proof.as_ref().map(|p|&p.0),"story":proof.as_ref().map(|p|&p.1)}));
        }
    }
    Ok(items)
}
fn verified(db: &Connection, id: i64, user: &str, d: &Current) -> Res<Option<i64>> {
    let Some(report) = d.report else {
        return Ok(None);
    };
    let worker: Option<i64> = db
        .query_row(
            "SELECT source_task_id FROM shared_verified_reports WHERE case_id=? AND review_id=?",
            params![id, report],
            |r| r.get(0),
        )
        .optional()?;
    let archive_action = if super::workspace_memberships::is_authoritative(db)? {
        "workspace.report.archived.read"
    } else {
        "report_snapshot.read"
    };
    Ok(worker
        .filter(|t| {
            permit(
                db,
                user,
                archive_action,
                &d.workspace,
                Some(&d.project),
                "task",
                &t.to_string(),
            )
            .is_ok()
        })
        .filter(|t| {
            permit(
                db,
                user,
                "task.read",
                &d.workspace,
                Some(&d.project),
                "task",
                &t.to_string(),
            )
            .is_ok()
        })
        .map(|_| report))
}
pub(super) fn projection(db: &Connection, id: i64, user: &str, now: i64) -> Res<Value> {
    let d = match current(db, id, user, now) {
        Ok(d) => d,
        Err(Error::Forbidden(_) | Error::NotFound) => return Ok(Value::Null),
        Err(e) => return Err(e),
    };
    let report = verified(db, id, user, &d)?;
    let additional_reports = export_projection(db, id, user, &d)?;
    let mut changes = Vec::new();
    let mut st=db.prepare("SELECT revision,decision,new_case,new_task FROM shared_scope_decisions WHERE case_id=? ORDER BY revision")?;
    let mut history = st.query([id])?;
    while let Some(r) = history.next()? {
        let linked: Option<i64> = r.get(3)?;
        let visible = linked.is_some_and(|t| {
            permit(
                db,
                user,
                "task.read",
                &d.workspace,
                Some(&d.project),
                "task",
                &t.to_string(),
            )
            .is_ok()
        });
        changes.push(json!({"revision":r.get::<_,i64>(0)?,"decision":r.get::<_,String>(1)?,
            "new_case":if visible{r.get::<_,Option<i64>>(2)?}else{None},"new_task":linked.filter(|_|visible)}));
    }
    Ok(
        json!({"additional_reports":additional_reports,"scope_changes":changes,"revision":d.revision,"state":d.state,"scope":d.scope,"build":d.build,"task_id":d.task,"report_id":report,
    "options":if report.is_some(){vec!["view","supplement","rerun","criteria_change"]}else if d.state=="OPEN"{vec!["withdraw","extend"]}else{vec![]}}),
    )
}
fn perform(
    tx: &Transaction<'_>,
    id: i64,
    user: &str,
    req: &Action,
    now: i64,
    via_channel: bool,
) -> Res<Value> {
    let d = current(tx, id, user, now)?;
    if !valid_text(&req.operation_id, 256)
        || (!via_channel && req.operation_id.starts_with("channel:"))
    {
        return Err(BAD);
    }
    let fp = digest(&serde_json::to_vec(&(
        req.action.as_str(),
        &req.scope,
        if via_channel {
            None
        } else {
            Some(req.expected_version)
        },
    ))?);
    if let Some((stored,response))=tx.query_row("SELECT request_digest,response FROM shared_delivery_actions WHERE case_id=? AND operation_id=? AND actor=?",params![id,req.operation_id,user],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?))).optional()?{
        if stored!=fp{return Err(STALE)}
        let old:Value=serde_json::from_str(&response)?;
        if old["new_task"].is_number() && verified(tx,id,user,&d)?.is_none(){return Err(STALE)}
        if let Some(task)=old["new_task"].as_i64(){permit(tx,user,"task.read",&d.workspace,Some(&d.project),"task",&task.to_string())?}
        return Ok(old)
    }
    if req.expected_version != d.revision {
        return Err(STALE);
    }
    let scope = req.scope.as_deref().map(str::trim);
    if matches!(
        req.action.as_str(),
        "extend" | "supplement" | "criteria_change"
    ) {
        if !scope.is_some_and(|s| valid_text(s, 512) && !s.contains(['\n', '\r', ';', '；'])) {
            return Err(BAD);
        }
    } else if scope.is_some() {
        return Err(BAD);
    }
    let out = match req.action.as_str() {
        "withdraw" | "extend" if d.state == "OPEN" => {
            let withdrawn = req.action == "withdraw";
            let new_scope = if let Some(extra) = scope {
                let next = format!("{}；加测：{extra}", d.scope);
                if !valid_text(&next, 2048)
                    || d.scope
                        .split('；')
                        .any(|part| part.strip_prefix("加测：") == Some(extra))
                {
                    return Err(BAD);
                }
                next
            } else {
                d.scope.clone()
            };
            let state = if withdrawn { "WITHDRAWN" } else { "OPEN" };
            if tx.execute("INSERT INTO shared_delivery_history
             SELECT case_id,revision+1,task_id,task_version,material_version,build,?1,?2,?3,NULL,?4 FROM shared_current_delivery
             WHERE case_id=?5 AND revision=?6 AND state='OPEN'",params![new_scope,state,if withdrawn{"requester_withdrawal"}else{"scope_change_pending_leader"},now,id,d.revision])?!=1{return Err(STALE)}
            let text = if withdrawn {
                format!("受理 #{id} 已撤回你的委托，原任务未取消。")
            } else {
                format!("受理 #{id} 已登记加测，待 Leader 判断能否合并执行。")
            };
            json!({"case_id":id,"version":d.revision+1,"state":state,"task_id":d.task,"message":text})
        }
        "view" | "supplement" | "rerun" | "criteria_change" if d.state == "SETTLED" => {
            let report = verified(tx, id, user, &d)?.ok_or(STALE)?;
            if req.action == "view" {
                return Ok(
                    json!({"case_id":id,"version":d.revision,"state":"SETTLED","task_id":d.task,"report_id":report,
                    "outcome":"passed","message":format!("受理 #{id} 已结案。适用归档报告 #{report}，该范围验证通过。")}),
                );
            }
            let scope = if req.action == "criteria_change" {
                let next = scope.ok_or(BAD)?;
                let retained = d
                    .scope
                    .split(['；', ';'])
                    .filter(|s| {
                        !s.trim().starts_with("验收规则：") && !s.trim().starts_with("验收规则:")
                    })
                    .collect::<Vec<_>>()
                    .join("；");
                let updated = format!("{retained}；验收规则：{next}");
                if updated == d.scope {
                    return Err(BAD);
                }
                updated
            } else if let Some(extra) = scope {
                format!("{}；补测：{extra}", d.scope)
            } else {
                d.scope.clone()
            };
            let key = digest(&serde_json::to_vec(&(id, user, &req.operation_id))?);
            let (case, task) = master_cases::independent_history(
                tx, id, user, &d.intake, &key, &d.project, &d.build, &scope, now,
            )?;
            tx.execute(
                "INSERT INTO shared_history_followups VALUES(?,?,?,?)",
                params![case, id, d.revision, req.action],
            )?;
            json!({"case_id":id,"version":d.revision,"new_case":case,"new_task":task,
             "message":format!("已另立受理 #{case}、任务 #{task}，原受理 #{id} 保持结案。")})
        }
        _ => return Err(STALE),
    };
    tx.execute(
        "INSERT INTO shared_delivery_actions VALUES(?,?,?,?,?,?,?)",
        params![
            id,
            req.operation_id,
            user,
            fp,
            req.action,
            out.to_string(),
            now
        ],
    )?;
    Ok(out)
}
impl Store {
    pub(crate) fn delivery_action(
        &mut self,
        id: i64,
        actor: &str,
        input: Action,
        now: i64,
    ) -> Res<Value> {
        let tx = self
            .db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let result = perform(&tx, id, actor, &input, now, false)?;
        tx.commit()?;
        Ok(result)
    }
}
pub(crate) fn channel(
    tx: &Transaction<'_>,
    actor: &str,
    workspace: &str,
    origin: (&str, &str, &str),
    text: &str,
    operation_id: &str,
    now: i64,
) -> Res<Option<String>> {
    let Some((num, command)) = text
        .trim()
        .strip_prefix("受理 #")
        .and_then(|s| s.split_once(['，', ',']))
    else {
        return Ok(None);
    };
    let Ok(id) = num.trim().parse::<i64>() else {
        return Ok(None);
    };
    let (action, scope) = match command.trim() {
        "撤回我的委托" => ("withdraw", None),
        "查看已有结果" => ("view", None),
        "重新执行" => ("rerun", None),
        s if s.starts_with("变更验收规则 ") => {
            ("criteria_change", s.strip_prefix("变更验收规则 "))
        }
        s if s.starts_with("加测 ") => ("extend", s.strip_prefix("加测 ")),
        s if s.starts_with("补充测试 ") => ("supplement", s.strip_prefix("补充测试 ")),
        _ => return Ok(None),
    };
    let denied = Some("无法确认可办理的原委托或适用结果，请核对受理号和当前权限。".to_owned());
    if master_cases::query_context(tx, id, actor, workspace, origin)?.is_none() {
        return Ok(denied);
    }
    let v: Option<i64> = tx
        .query_row(
            "SELECT revision FROM shared_current_delivery WHERE case_id=?",
            [id],
            |r| r.get(0),
        )
        .optional()?;
    let Some(expected_version) = v else {
        return Ok(denied);
    };
    let req = Action {
        operation_id: format!("channel:{operation_id}"),
        expected_version,
        action: action.to_owned(),
        scope: scope.map(str::to_owned),
    };
    tx.execute_batch("SAVEPOINT shared_action")?;
    match perform(tx, id, actor, &req, now, true) {
        Ok(out) => {
            tx.execute_batch("RELEASE shared_action")?;
            Ok(out["message"].as_str().map(str::to_owned))
        }
        Err(Error::Conflict(_) | Error::BadRequest(_) | Error::NotFound | Error::Forbidden(_)) => {
            tx.execute_batch("ROLLBACK TO shared_action; RELEASE shared_action")?;
            Ok(denied)
        }
        Err(e) => Err(e),
    }
}
pub(crate) fn disclose(
    db: &Connection,
    actor: &str,
    workspace: &str,
    origin: (&str, &str, &str),
    text: &str,
    now: i64,
) -> Res<bool> {
    let Some((num, cmd)) = text
        .trim()
        .strip_prefix("受理 #")
        .and_then(|s| s.split_once(['，', ',']))
    else {
        return Ok(false);
    };
    let Ok(id) = num.trim().parse::<i64>() else {
        return Ok(false);
    };
    if master_cases::query_context(db, id, actor, workspace, origin)?.is_none() {
        return Ok(false);
    }
    let d = match current(db, id, actor, now) {
        Ok(d) => d,
        Err(Error::Forbidden(_) | Error::NotFound) => return Ok(false),
        Err(e) => return Err(e),
    };
    if cmd.trim() == "查看已有结果"
        || cmd.trim() == "重新执行"
        || cmd.trim().starts_with("补充测试 ")
        || cmd.trim().starts_with("变更验收规则 ")
    {
        if verified(db, id, actor, &d)?.is_none() {
            return Ok(false);
        }
        let mut q=db.prepare("SELECT t.task_id FROM shared_history_followups f JOIN checklist_case_tasks t ON t.case_id=f.case_id WHERE f.original_case=?")?;
        for task in q.query_map([id], |r| r.get::<_, i64>(0))? {
            if permit(
                db,
                actor,
                "task.read",
                &d.workspace,
                Some(&d.project),
                "task",
                &task?.to_string(),
            )
            .is_err()
            {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct LeaderRequest {
    generation: i64,
    manifest_digest: String,
    decision: Option<ScopeDecision>,
    assessment: Option<Value>,
    #[serde(default)]
    assist_decision: Option<Value>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ScopeDecision {
    case_id: i64,
    revision: i64,
    choice: String,
    reason: String,
}
impl Store {
    pub(crate) fn decide_shared_scope(
        &mut self,
        principal: &crate::runner_auth::RunnerPrincipal,
        work: i64,
        req: LeaderRequest,
        now: i64,
    ) -> Res<Value> {
        use super::master_project_planning::{PlanningLane, accepted_manifest};
        let binding = principal
            .binding()
            .filter(|b| b.enrolled_planner() && b.expires_at().is_none_or(|expiry| expiry > now))
            .ok_or(Error::Forbidden("需要已登记规划节点"))?;
        let runner = binding.runner_id();
        self.require_runner_valid(binding, now)?;
        self.require_enrolled_production_ready(runner, now)?;
        let tx = self
            .db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let manifest = accepted_manifest(
            &tx,
            binding,
            work,
            req.generation,
            &req.manifest_digest,
            PlanningLane::Project,
            now,
        )?;
        super::master_case_planning::assert_admitted(&tx, work, req.generation, runner, now)?;
        let task = manifest["task_id"].as_i64().ok_or(STALE)?;
        if !manifest["case_basis"].is_object() {
            return Err(STALE);
        }
        let mut pending = vec![];
        {
            let mut q=tx.prepare("SELECT d.case_id,d.revision,i.principal_id,d.scope FROM shared_current_delivery d
                JOIN master_cases c ON c.id=d.case_id JOIN master_intakes i ON i.intake_key=c.intake_key
                WHERE d.task_id=? AND d.state='OPEN' AND d.reason='scope_change_pending_leader' ORDER BY d.case_id")?;
            let mut rows = q.query([task])?;
            while let Some(row) = rows.next()? {
                let case: i64 = row.get(0)?;
                let user: String = row.get(2)?;
                match current(&tx, case, &user, now) {
                    Ok(_) => (),
                    Err(Error::Forbidden(_) | Error::NotFound) => continue,
                    Err(e) => return Err(e),
                }
                let scope: String = row.get(3)?;
                pending.push(
                    json!({"case_id":case,"revision":row.get::<_,i64>(1)?,"requested_scope":scope}),
                );
            }
        }
        if let Some(assist_answer)=req.assist_decision {
            if req.decision.is_some() || req.assessment.is_some() {return Err(STALE)}
            let result=super::runtime_assist::apply_leader_assist_decision(&tx,&manifest,work,task,req.generation,assist_answer,now)?;
            tx.commit()?;
            return Ok(result)
        }
        let feedback=browser_feedback(&tx,&self.evidence_dir,work,runner)?;
        if let Some(answer)=req.assessment {
            if req.decision.is_some() || !pending.is_empty() || !link_queue(&tx,task,now)?.is_empty(){return Err(STALE)}
            let result=review_browser(&tx,&manifest,feedback.ok_or(STALE)?,answer,req.generation,now)?;
            tx.commit()?;
            return Ok(result)
        }
        let Some(decision) = req.decision else {
            let materials=link_queue(&tx,task,now)?;
            let assist_recovery=if pending.is_empty() && materials.is_empty() {
                super::runtime_assist::pending_leader_assist_recovery(&tx,task,work)?
            } else { None };
            let review=if pending.is_empty() && materials.is_empty() && assist_recovery.is_none(){feedback}else{None};
            return Ok(json!({"pending":pending,"materials":materials,"assist_recovery":assist_recovery,"browser_review":review}));
        };
        let ScopeDecision {
            case_id: id,
            revision,
            choice,
            reason,
        } = decision;
        if matches!(choice.as_str(),"await_content"|"adopt_reference"|"partial_reference"|"decline_reference") {
            if !valid_text(reason.trim(),512) || !link_queue(&tx,task,now)?.iter().any(|r|r["case_id"]==id && r["material_receipt"]==revision && r["read"]==(choice!="await_content")){return Err(STALE)}
            tx.execute("UPDATE agent_material_reads SET verdict=?,reason=? WHERE receipt_id=?",params![choice,reason,revision])?;
            tx.execute("UPDATE master_link_reviews SET reviewed_at=?,work_id=?,generation=? WHERE receipt_id=? AND reviewed_at IS NULL",
              params![now,work,req.generation,revision])?;
            tx.execute("INSERT INTO agent_observation_events(event_key,workspace_id,project_id,intake_key,case_id,task_id,generation,agent_id,stage,kind,event_type,input_json,output_json,context_json,reason,config_version,created_at)
              SELECT ?1,workspace_id,?2,intake_key,case_id,task_id,?3,'test-leader','S5','feedback','material_review',
              json_object('receipt_id',?4),json_object('decision',?6,'adopted',?6 IN ('adopt_reference','partial_reference'),'version',(SELECT version FROM agent_material_reads WHERE receipt_id=?4)),'{}',?7,config_version,?5
              FROM agent_observation_events WHERE event_key='semantic:'||?4",params![format!("material_review:{revision}"),manifest["project_id"].as_str(),req.generation,revision,now,choice,reason])?;
            tx.commit()?;
            return Ok(json!({"choice":choice,"case_id":id,"revision":revision}))
        }
        if !matches!(choice.as_str(), "merge" | "independent") || !valid_text(reason.trim(), 512) {
            return Err(BAD);
        }
        let user: String = tx
            .query_row(
                "SELECT i.principal_id FROM master_cases c JOIN master_intakes i USING(intake_key)
            JOIN checklist_case_tasks t ON t.case_id=c.id WHERE c.id=? AND t.task_id=?",
                params![id, task],
                |r| r.get(0),
            )
            .optional()?
            .ok_or(Error::NotFound)?;
        let d = current(&tx, id, &user, now)?;
        if let Some((old,explanation))=tx.query_row("SELECT decision,reason FROM shared_scope_decisions WHERE case_id=? AND revision=? AND work_id=? AND generation=?",
            params![id,revision,work,req.generation],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?))).optional()? {
            if old!=choice||explanation!=reason{return Err(STALE)}
            return Ok(json!({"case_id":id,"revision":revision,"choice":choice,"replay":true}))
        }
        if d.revision != revision || !pending.iter().any(|v| v["case_id"] == id) {
            return Err(STALE);
        }
        let mut effective = d.scope.clone();
        let mut link = None;
        let reason_code = if choice == "independent" {
            let (prior_revision,prior_scope):(i64,String)=tx.query_row("SELECT revision,scope FROM shared_delivery_history WHERE case_id=? AND revision<? AND reason<>'scope_change_pending_leader' ORDER BY revision DESC LIMIT 1",
                params![id,revision],|r|Ok((r.get(0)?,r.get(1)?)))?;
            let added = d
                .scope
                .strip_prefix(&prior_scope)
                .and_then(|s| s.strip_prefix("；加测："))
                .ok_or(STALE)?;
            let key = digest(&serde_json::to_vec(&(
                "scope_change",
                id,
                prior_revision,
                revision,
            ))?);
            let shared_conditions = prior_scope
                .split(['；', ';'])
                .filter(|s| {
                    s.trim().starts_with("环境")
                        || s.trim().starts_with("质量")
                        || s.trim().starts_with("交付")
                })
                .collect::<Vec<_>>()
                .join("；");
            let updated = format!("{shared_conditions}；范围：{added}");
            let (new_case, new_task) = master_cases::independent_history(
                &tx, id, &user, &d.intake, &key, &d.project, &d.build, &updated, now,
            )?;
            tx.execute(
                "INSERT INTO shared_history_followups VALUES(?,?,?,'independent')",
                params![new_case, id, revision],
            )?;
            effective = prior_scope;
            link = Some((new_case, new_task));
            "leader_independent_execution"
        } else {
            "leader_merged_scope"
        };
        tx.execute(
            "INSERT INTO shared_scope_decisions VALUES(?,?,?,?,?,?,?,?,?,?)",
            params![
                id,
                revision,
                work,
                req.generation,
                choice,
                reason,
                runner,
                now,
                link.map(|v| v.0),
                link.map(|v| v.1)
            ],
        )?;
        if tx.execute("INSERT INTO shared_delivery_history SELECT case_id,revision+1,task_id,task_version,material_version,build,?1,state,?2,NULL,?3
            FROM shared_current_delivery WHERE case_id=?4 AND revision=?5 AND state='OPEN' AND reason='scope_change_pending_leader'",
                params![effective,reason_code,now,id,revision])?!=1 {return Err(STALE)}
        if choice == "merge"
            && d.build == "O-241"
            && manifest["case_basis"]["target_build"] == "O-241"
            && manifest["target_environment"] == "synthetic-local"
            && manifest["case_basis"]["test_scope"]
                .as_str()
                .is_some_and(|s| d.scope == format!("{s}；加测：导出权限"))
        {
            issue_export(&tx, id, &user, &d, work, req.generation, now)?;
        }
        tx.commit()?;
        Ok(json!({"case_id":id,"revision":revision,"choice":choice,"replay":false}))
    }
}

// Discovery and claim both run this under the scheduler's write transaction.
pub(super) fn pending_for_task(db: &Connection, task: i64, now: i64) -> Res<bool> {
    if !link_queue(db,task,now)?.is_empty(){return Ok(true)}
    let mut q = db.prepare(
        "SELECT d.case_id,i.principal_id FROM shared_current_delivery d
        JOIN master_cases c ON c.id=d.case_id JOIN master_intakes i ON i.intake_key=c.intake_key
        WHERE d.task_id=? AND d.state='OPEN' AND d.reason='scope_change_pending_leader'",
    )?;
    let mut rows = q.query([task])?;
    while let Some(row) = rows.next()? {
        let actor: String = row.get(1)?;
        match current(db, row.get(0)?, &actor, now) {
            Ok(_) => return Ok(true),
            Err(Error::Forbidden(_) | Error::NotFound) => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(false)
}

// No planner-supplied executable, URL or arbitrary assertion is accepted here.
fn issue_export(
    tx: &Transaction<'_>,
    id: i64,
    user: &str,
    d: &Current,
    work: i64,
    generation: i64,
    now: i64,
) -> Res<()> {
    let (legacy,policy):(String,i64)=tx.query_row(
        "SELECT m.legacy_project_id,p.policy_version FROM workspace_legacy_projects m
         JOIN workspace_projects p ON p.workspace_id=m.workspace_id AND p.id=m.delivery_project_id AND p.status='active'
         WHERE m.workspace_id=? AND m.delivery_project_id=?",
        params![d.workspace,d.project],|r|Ok((r.get(0)?,r.get(1)?))).optional()?.ok_or(STALE)?;
    let assets = vec![crate::model::Asset {
        id: "refund-export-observer".into(),
        version: "1".into(),
        kind: None,
        digest: digest(include_bytes!(
            "../../../../scripts/observe-refund-export.mjs"
        )),
    }];
    if !super::asset_catalog::catalog_manifest_usable(tx, &legacy, &assets)? {
        return Err(STALE);
    }
    let manifest = serde_json::to_string(&crate::model::Manifest {
        digest: digest(&serde_json::to_vec(&assets)?),
        assets,
    })?;
    let expected = json!({"kind":"refund_export_v1","target_build":"O-241"}).to_string();
    let hash = digest(&serde_json::to_vec(&(
        id, d.revision, d.task, work, generation, &expected, &manifest,
    ))?);
    tx.execute("INSERT INTO tasks(project_id,source,external_id,objective,status,created_at,role_id,expectation,manifest)
        VALUES(?1,'master-activity-plan',?2,'核对 O-241 本地合成退款记录导出权限','ready',?3,'test-worker',?4,?5)",
        params![legacy,format!("case:{id}:activity:refund-export"),now,expected,manifest])?;
    let child = tx.last_insert_rowid();
    super::workspace_scope::ensure_new_task_scope(tx, child, &d.workspace, Some(&d.project))?;
    tx.execute("INSERT INTO workspace_task_baselines VALUES(?1,1,?2,?3,?4,'O-241','synthetic-local',?5,?6,?7,?8)",
        params![child,d.workspace,d.project,policy,expected,manifest,user,now])?;
    tx.execute(
        "INSERT INTO shared_export_workers VALUES(?,?,?,?,?,?,?)",
        params![id, d.revision, child, work, generation, d.task, now],
    )?;
    tx.execute(
        "INSERT INTO master_case_activity_workers VALUES(?,'refund-export',?,?,?)",
        params![id, work, child, hash],
    )?;
    tx.execute(
        "INSERT INTO task_lifecycle_exclusive_children VALUES(?,?,?)",
        params![child, d.task, now],
    )?;
    super::event(tx, child, None, "master_activity_work_ready", now)?;
    Ok(())
}

// The dispatch decision did not transfer the requester's authority to the
// worker. Recheck it in the same transaction as each effectful transition.
pub(super) fn export_authorized(db: &Connection, task: i64, now: i64) -> Res<bool> {
    let row:Option<(i64,i64,String,i64)>=db.query_row("SELECT x.case_id,x.revision,i.principal_id,x.parent_task_id
       FROM shared_export_workers x JOIN master_cases c ON c.id=x.case_id JOIN master_intakes i USING(intake_key)
       WHERE x.task_id=?",[task],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).optional()?;
    let Some((case, revision, user, parent)) = row else {
        return Ok(true);
    };
    let d = match current(db, case, &user, now) {
        Ok(d) => d,
        Err(Error::Forbidden(_) | Error::NotFound) => return Ok(false),
        Err(e) => return Err(e),
    };
    if d.state != "OPEN" || d.revision != revision + 1 || d.task != parent || d.build != "O-241" {
        return Ok(false);
    }
    if super::task_lifecycle::ensure_dispatch(db, parent).is_err() {
        return Ok(false);
    }
    Ok(db.prepare("SELECT 1 FROM task_scopes s JOIN workspace_task_baselines b ON b.task_id=s.task_id
       AND b.scope_version=s.scope_version AND b.workspace_id=s.workspace_id AND b.project_id=s.delivery_project_id
       WHERE s.task_id=? AND s.workspace_id=? AND s.delivery_project_id=? AND b.target_build='O-241'
       AND b.target_environment='synthetic-local' AND json_extract(b.expectation,'$.kind')='refund_export_v1'")?
       .exists(params![task,d.workspace,d.project])?)
}
pub(super) fn require_export_authority(db: &Connection, task: i64, now: i64) -> Res<()> {
    if export_authorized(db, task, now)? {
        Ok(())
    } else {
        Err(Error::Forbidden("追加验证的交付版本或授权已失效"))
    }
}

fn export_projection(db: &Connection, id: i64, user: &str, d: &Current) -> Res<Vec<Value>> {
    let row: Option<(i64, i64, String)> = db
        .query_row(
            "SELECT x.task_id,x.revision+1,t.status FROM shared_export_workers x
        JOIN tasks t ON t.id=x.task_id JOIN task_scopes s ON s.task_id=x.task_id
        WHERE x.case_id=? AND x.parent_task_id=? AND s.workspace_id=? AND s.delivery_project_id=?",
            params![id, d.task, d.workspace, d.project],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let Some((task, revision, status)) = row else {
        return Ok(vec![]);
    };
    let can = |task: i64, action: &str| {
        permit(
            db,
            user,
            action,
            &d.workspace,
            Some(&d.project),
            "task",
            &task.to_string(),
        )
        .is_ok()
    };
    if !can(task, "task.read") {
        return Ok(vec![]);
    }
    let archive = if super::workspace_memberships::is_authoritative(db)? {
        "workspace.report.archived.read"
    } else {
        "report_snapshot.read"
    };
    let mut report = None;
    let mut outcome = None;
    let mut original = None;
    if can(task, archive) {
        if let Some((r,o))=db.query_row("SELECT report_id,outcome FROM shared_export_reports WHERE case_id=? AND task_id=? ORDER BY created_at DESC,report_id DESC LIMIT 1",
          params![id,task],|r|Ok((r.get::<_,i64>(0)?,r.get::<_,String>(1)?))).optional()?{
            report=Some(r);outcome=Some(o)
        }
        if let Some((r,worker))=db.query_row("SELECT review_id,source_task_id FROM shared_report_history
            WHERE case_id=? AND task_id=? AND delivery_revision=1 ORDER BY created_at DESC,review_id DESC LIMIT 1",
            params![id,d.task],|r|Ok((r.get::<_,i64>(0)?,r.get::<_,i64>(1)?))).optional()?{
            if can(worker,"task.read") && can(worker,archive){original=Some(r)}
        }
    }
    Ok(vec![
        json!({"task_id":task,"activity_id":"refund-export","delivery_revision":revision,
        "original_task_id":d.task,"original_report_id":original,"report_id":report,"status":status,"outcome":outcome}),
    ])
}
fn browser_feedback(tx:&Transaction<'_>,root:&std::path::Path,work:i64,runner:&str)->Res<Option<Value>>{
    let row=tx.query_row("SELECT task_id,case_id,case_version,child_id,attempt_id,generation,evidence,proposal_digest,proposal,expectation
        FROM browser_result_pending WHERE work_id=? AND runner_id=?",params![work,runner],
        |r|Ok((r.get::<_,i64>(0)?,r.get::<_,i64>(1)?,r.get::<_,i64>(2)?,r.get::<_,i64>(3)?,r.get::<_,i64>(4)?,
            r.get::<_,i64>(5)?,r.get::<_,String>(6)?,r.get::<_,String>(7)?,r.get::<_,String>(8)?,r.get::<_,String>(9)?))).optional()?;
    let Some((task,case,version,child,attempt,generation,evidence,plan,proposal,spec))=row else{return Ok(None)};
    let files:Vec<crate::model::Evidence>=serde_json::from_str(&evidence)?;
    let [file]=files.as_slice() else{return Err(STALE)};
    let bytes=super::review::read_registered_evidence(tx,root,attempt,file)?;
    let report:Value=serde_json::from_slice(&bytes)?;
    let obs=&report["observations"];
    let contract:Value=serde_json::from_str(&spec)?;
    let exec_kind = report["execution_kind"].as_str().unwrap_or("");
    let contract_kind = contract["kind"].as_str().unwrap_or("");
    let kind_ok = match (exec_kind, contract_kind) {
        ("browser_exploration", "workbench-explore-v1") => report["outcome"] == "inconclusive",
        ("agent_exec_v1", "agent-exec-v1") => matches!(report["outcome"].as_str(), Some("inconclusive" | "passed" | "failed")),
        _ => false,
    };
    if !kind_ok || report["task_id"]!=child || report["attempt_id"]!=attempt
        || report["runner_id"]!=runner || report["generation"]!=generation || report["role_id"]!="test-worker"
        || obs["plan_digest"]!=plan || contract["plan_digest"]!=plan
        || contract["work_id"]!=work || digest(&bytes)!=file.digest {return Err(STALE)}
    let prior:Option<String>=tx.query_row("SELECT json_extract(report,'$.decision') FROM browser_assessments WHERE work_id=? ORDER BY generation DESC LIMIT 1",[work],|r|r.get(0)).optional()?;
    let planning_kind = if exec_kind == "agent_exec_v1" { "agent_exec_review" } else { "browser_review" };
    Ok(Some(json!({
        "requirements": contract["requirements"].as_array().cloned().unwrap_or_default(),
        "prior": serde_json::from_str::<Value>(prior.as_deref().unwrap_or("null"))?,
        "planning_kind": planning_kind,
        "execution_kind": exec_kind,
        "contract_kind": contract_kind,
        "objective": contract["objective"],
        "target": contract["target"],
        "reference_urls": contract["reference_urls"],
        "case": case, "version": version, "task": task, "work": work,
        "child": child, "attempt": attempt, "digest": file.digest, "plan_digest": plan,
        "plan": serde_json::from_str::<Value>(&proposal)?,
        "observations": obs,
    })))
}

/// ARCH-01: Zero-black-hole settlement when Leader review lands on `blocked` with no open
/// runtime assist and no active child worker. Transitions task to `status='blocked'`, records
/// explicit `blocked_reason`, and opens a `decision` runtime assist so Workbench & DingTalk
/// surface the blockage cleanly instead of falling into a false `stalled_in_progress` state.
fn settle_leader_blocked(
    tx: &Transaction<'_>,
    task: i64,
    work: i64,
    attempt: i64,
    decision: &Value,
    now: i64,
) -> Res<()> {
    let has_open_assist: bool = tx
        .query_row(
            "SELECT EXISTS(
                SELECT 1 FROM runtime_assist_requests
                WHERE task_id = ?1 AND state IN ('pending', 'in_progress', 'verifying', 'interrupted')
             )",
            [task],
            |r| r.get(0),
        )
        .unwrap_or(false);
    let has_active_child: bool = tx
        .query_row(
            "SELECT EXISTS(
                SELECT 1 FROM master_case_activity_workers a
                JOIN tasks ct ON ct.id = a.task_id
                WHERE a.work_id = ?1 AND ct.status IN ('received', 'ready', 'claimed', 'loaded', 'running')
             )",
            [work],
            |r| r.get(0),
        )
        .unwrap_or(false);
    if has_open_assist || has_active_child {
        return Ok(());
    }
    let detail = decision["gaps"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| decision["summary"].as_str().map(str::trim).filter(|s| !s.is_empty()))
        .unwrap_or("Leader 复核判定当前无法继续推进，需人工确认或调整测试条件");
    let clipped: String = detail.chars().take(280).collect();
    let blocked_reason = format!("Leader 复核阻塞：{clipped}");
    tx.execute(
        "UPDATE tasks SET status = 'blocked', blocked_reason = ?1 WHERE id = ?2 AND status = 'received'",
        params![blocked_reason, task],
    )?;
    super::event(tx, task, None, "leader_result_blocked", now)?;
    let _ = super::runtime_assist::open_or_merge_decision_assist_in_tx(
        tx,
        task,
        Some(attempt),
        &blocked_reason,
        now,
    )?;
    Ok(())
}

/// ARCH-02: Generic Leader review for `agent-exec-v1` (zero hardcoded page routes or action whitelists).
/// Validates objective host-side provenance (`observations.provenance.tool_calls`) and verifiable
/// check evidence rather than hardcoded `#tasks` steps.
fn review_agent_exec(
    tx: &Transaction<'_>,
    manifest: &Value,
    item: Value,
    answer: Value,
    generation: i64,
    now: i64,
) -> Res<Value> {
    let number = |k: &str| item[k].as_i64().ok_or(STALE);
    let (task, work, attempt) = (number("task")?, number("work")?, number("attempt")?);
    let decision = &answer["decision"];
    let choice = decision["choice"].as_str().ok_or(BAD)?;
    if item["attempt"] != answer["attempt"]
        || item["digest"] != answer["digest"]
        || answer["status"] != "completed"
        || !["thread", "turn"].iter().all(|k| answer[*k].as_str().is_some_and(|s| valid_text(s, 160)))
        || !matches!(choice, "report" | "blocked" | "retest")
        || !["summary", "gaps", "next"].iter().all(|k| decision[*k].as_str().is_some_and(|s| valid_text(s, 1600)))
        || decision.as_object().map(|m| m.len()) != Some(6)
    {
        return Err(BAD);
    }
    super::task_lifecycle::ensure_dispatch(tx, task)?;
    super::master_case_planning::verify_work(tx, work, task, manifest)?.ok_or(STALE)?;

    let obs = &item["observations"];
    let checks = obs["checks"].as_array().cloned().unwrap_or_default();
    let reqs = item["requirements"].as_array().cloned().unwrap_or_default();
    let verdicts = decision["verdicts"].as_array().ok_or(BAD)?;
    let next = decision["requirements"].as_array().ok_or(BAD)?;
    if choice != "retest" && !next.is_empty() {
        return Err(BAD);
    }

    // Objective host-side provenance: Worker cannot fabricate a pass without real host-observed tool calls.
    let host_tool_calls = obs["provenance"]["tool_calls"]
        .as_array()
        .map(|a| a.len())
        .unwrap_or(0);
    let has_host_provenance = host_tool_calls > 0;
    let login_required = obs["login_required"] == true || obs["reason"].as_str() == Some("login_required");

    let mut verified = 0usize;
    let mut defect = false;
    let mut any_missing = false;
    if !reqs.is_empty() {
        if verdicts.len() != reqs.len() {
            return Err(BAD);
        }
        for req in &reqs {
            let v = verdicts.iter().find(|v| v["key"] == req["key"]).ok_or(BAD)?;
            if !v["evidence"].as_str().is_some_and(|s| valid_text(s, 1600)) {
                return Err(BAD);
            }
            match v["status"].as_str() {
                Some("missing") => any_missing = true,
                Some("defect") => {
                    defect = true;
                    if has_host_provenance {
                        verified += 1;
                    }
                }
                Some("met") => {
                    if has_host_provenance {
                        verified += 1;
                    }
                }
                _ => return Err(BAD),
            }
        }
    } else {
        for v in verdicts {
            if !v["key"].as_str().is_some_and(|s| valid_text(s, 64))
                || !v["evidence"].as_str().is_some_and(|s| valid_text(s, 1600))
            {
                return Err(BAD);
            }
            match v["status"].as_str() {
                Some("missing") => any_missing = true,
                Some("defect") => {
                    defect = true;
                    if has_host_provenance {
                        verified += 1;
                    }
                }
                Some("met") => {
                    if has_host_provenance {
                        verified += 1;
                    }
                }
                _ => return Err(BAD),
            }
        }
    }

    let total_items = if !reqs.is_empty() { reqs.len() } else { verdicts.len() };
    let ready = has_host_provenance
        && !login_required
        && obs["observed"] == true
        && !checks.is_empty()
        && total_items > 0
        && !any_missing
        && verified == total_items;

    let mut action = if choice == "report" && !ready { "blocked" } else { choice };
    if action == "retest" {
        let mut keys = std::collections::HashSet::new();
        if next.is_empty() || next.len() > 12 {
            return Err(BAD);
        }
        for r in next {
            let key = r["key"].as_str().ok_or(BAD)?;
            if !valid_text(key, 64)
                || !keys.insert(key)
                || !r["aim"].as_str().is_some_and(|s| valid_text(s, 640))
                || !r["guidance"].as_str().is_some_and(|s| valid_text(s, 1200))
            {
                return Err(BAD);
            }
        }
        let prior_children: i64 = tx
            .query_row(
                "SELECT COUNT(*) FROM master_case_activity_workers WHERE work_id = ?1",
                [work],
                |r| r.get(0),
            )
            .unwrap_or(0);
        let redundant_repeat = !reqs.is_empty()
            && reqs.len() == next.len()
            && reqs.iter().all(|r| {
                next.iter()
                    .any(|n| n["key"] == r["key"] && n["aim"] == r["aim"] && n["guidance"] == r["guidance"])
            });
        if login_required || prior_children >= 4 || redundant_repeat {
            action = "blocked";
        } else {
            let spec: String = tx.query_row(
                "SELECT expectation FROM browser_result_pending WHERE work_id=? AND attempt_id=?",
                params![work, attempt],
                |r| r.get(0),
            )?;
            let mut contract: Value = serde_json::from_str(&spec)?;
            contract["retest_of"] = json!(attempt);
            contract["requirements"] = json!(next);
            contract["parent_task"] = json!(task);
            if let Some(ws) = manifest["workspace_id"].as_str()
                && let Ok(skill_manifest) = super::workspace_skills::resolve_workspace_skills(tx, ws)
            {
                contract["workspace_skill_manifest"] = skill_manifest;
            }
            let plan = item["plan_digest"].as_str().ok_or(STALE)?;
            super::master_case_planning::issue_activity_worker(
                tx,
                work,
                manifest,
                &format!("browser-followup-{attempt}"),
                decision["next"].as_str().ok_or(BAD)?,
                &contract.to_string(),
                plan,
                now,
            )?;
        }
    }

    let outcome = if action != "report" {
        "inconclusive"
    } else if defect {
        "failed"
    } else {
        "passed"
    };
    let hash: String = tx.query_row("SELECT digest FROM master_planning_work WHERE id=?", [work], |r| r.get(0))?;
    let mut report = json!({
        "actor": "test-leader",
        "kind": "agent_exec_v1",
        "task_id": task,
        "work_id": work,
        "generation": generation,
        "attempt": attempt,
        "child": item["child"],
        "plan_digest": item["plan_digest"],
        "evidence_digest": item["digest"],
        "turn": answer["turn"],
        "thread": answer["thread"],
        "model": answer["model"],
        "decision": decision,
        "action": action,
        "outcome": outcome,
        "requirements": reqs,
        "verified": verified,
        "total": total_items,
        "checks": checks,
        "skill_receipts": obs["skill_receipts"],
        "provenance_tool_calls": host_tool_calls,
        "reviewed_at": now,
    });
    if action == "report" {
        report["completed_at"] = json!(now);
    }
    tx.execute(
        "INSERT INTO browser_fact_reviews VALUES(?,?,?,?,?,?,?,?)",
        params![work, generation, attempt, hash, item["digest"].as_str(), action, report.to_string(), now],
    )?;
    super::event(tx, task, None, "leader_browser_result_reviewed", now)?;
    if action == "report" {
        if tx.execute("UPDATE tasks SET status='submitted',outcome=? WHERE id=? AND status='received'", params![outcome, task])? != 1 {
            return Err(STALE);
        }
        tx.execute(
            "INSERT INTO master_case_completions VALUES(?,?,?,?,?,?,?)",
            params![number("case")?, number("version")?, task, work, attempt, report.to_string(), now],
        )?;
        super::event(tx, task, None, "leader_browser_report_completed", now)?;
    } else if action == "blocked" {
        settle_leader_blocked(tx, task, work, attempt, decision, now)?;
    }
    Ok(json!({"attempt": attempt, "action": action}))
}

fn review_browser(tx:&Transaction<'_>,manifest:&Value,item:Value,answer:Value,generation:i64,now:i64)->Res<Value>{
    if item["planning_kind"] == "agent_exec_review" {
        return review_agent_exec(tx, manifest, item, answer, generation, now);
    }
    let number=|k:&str|item[k].as_i64().ok_or(STALE);
    let (task,work,attempt)=(number("task")?,number("work")?,number("attempt")?);
    let decision=&answer["decision"];
    let choice=decision["choice"].as_str().ok_or(BAD)?;
    if item["attempt"]!=answer["attempt"] || item["digest"]!=answer["digest"] || answer["status"]!="completed"
        || !["thread","turn"].iter().all(|k|answer[*k].as_str().is_some_and(|s|valid_text(s,160)))
        || !matches!(choice,"report"|"blocked"|"retest")
        || !["summary","gaps","next"].iter().all(|k|decision[*k].as_str().is_some_and(|s|valid_text(s,1600)))
        || decision.as_object().map(|m|m.len())!=Some(6){return Err(BAD)}
    super::task_lifecycle::ensure_dispatch(tx,task)?;
    super::master_case_planning::verify_work(tx,work,task,manifest)?.ok_or(STALE)?;
    let obs=&item["observations"];
    let checks=obs["checks"].as_array().cloned().unwrap_or_default();
    let reqs=item["requirements"].as_array().ok_or(STALE)?;
    let verdicts=decision["verdicts"].as_array().ok_or(BAD)?;
    let next=decision["requirements"].as_array().ok_or(BAD)?;
    if verdicts.len()!=reqs.len() || (choice!="retest" && !next.is_empty()){return Err(BAD)}
    let scenarios=obs["scenarios"].as_array().cloned().unwrap_or_default();
    let mut verified=0;
    let mut defect=false;
    for req in reqs {
        let v=verdicts.iter().find(|v|v["key"]==req["key"]).ok_or(BAD)?;
        if !v["evidence"].as_str().is_some_and(|s|valid_text(s,1600)) {return Err(BAD)}
        match v["status"].as_str(){Some("missing")=>continue,Some("defect")=>defect=true,Some("met")=>(),_=>return Err(BAD)}
        let actions=req["actions"].as_array().ok_or(STALE)?;
        let Some(events)=scenarios.iter().find(|s|s["key"]==req["key"]).and_then(|s|s["events"].as_array()) else{continue};
        if !actions.is_empty() && events.len()==actions.len() && events.iter().zip(actions).all(|(e,a)|
            e["action"]==*a && e["ok"]==true && ["before","after"].iter().all(|f|e[*f]["task_count"].is_number()
                && matches!(e[*f]["route"].as_str(),Some("tasks"|"task")))) {verified+=1;}
    }
    let ready=obs["facts_version"]==2 && obs["authenticated"]==true && !reqs.is_empty() && verified==reqs.len() && scenarios.len()==reqs.len()
        && ["load","reload"].iter().all(|k|checks.iter().any(|c|c["step"]==*k && c["login"]==false && c["table_visible"]==true && c["route_preserved"]==true && c["status"]==200));
    let mut action=if choice=="report" && !ready {"blocked"}else{choice};
    if action=="retest" {
        let mut keys=std::collections::HashSet::new();
        let mut size=0;
        if next.is_empty() || next.len()>8{return Err(BAD)}
        for r in next{
            let key=r["key"].as_str().ok_or(BAD)?;
            let steps=r["actions"].as_array().ok_or(BAD)?;
            size+=steps.len();
            if !valid_text(key,64) || !keys.insert(key) || !r["aim"].as_str().is_some_and(|s|valid_text(s,640))
                || steps.is_empty() || size>32 || !steps.iter().all(|a|matches!(a.as_str(),Some("observe_list"|"sort_created"|"search_missing"|"search_task"|"clear_filter"|"inspect_controls"|"open_detail"|"back"|"refresh"|"observe_detail"))){return Err(BAD)}
        }
        if !reqs.iter().all(|r|next.iter().any(|n|n["key"]==r["key"])) || (!reqs.is_empty()
            && (obs["authenticated"]!=true || (obs["facts_version"]==2 && reqs.iter().all(|r|next.iter().any(|n|n["key"]==r["key"] && n["actions"]==r["actions"])) && reqs.len()==next.len()))){action="blocked";}
        else{
            let spec:String=tx.query_row("SELECT expectation FROM browser_result_pending WHERE work_id=? AND attempt_id=?",params![work,attempt],|r|r.get(0))?;
            let mut contract:Value=serde_json::from_str(&spec)?;
            contract["retest_of"]=json!(attempt);
            let mut updated=next.clone();
            for r in &mut updated{
                if let Some(original)=reqs.iter().find(|q|q["key"]==r["key"]){
                    r["refinement"]=r["aim"].clone();
                    r["aim"]=original["aim"].clone();
                }
            }
            contract["requirements"]=json!(updated);
            contract["parent_task"]=json!(task);
            let plan=item["plan_digest"].as_str().ok_or(STALE)?;
            super::master_case_planning::issue_activity_worker(tx,work,manifest,&format!("browser-followup-{attempt}"),
                decision["next"].as_str().ok_or(BAD)?,&contract.to_string(),plan,now)?;
        }
    }
    let outcome=if action!="report"{"inconclusive"}else if defect{"failed"}else{"passed"};
    let hash:String=tx.query_row("SELECT digest FROM master_planning_work WHERE id=?",[work],|r|r.get(0))?;
    let mut report=json!({"actor":"test-leader","kind":"browser_exploration","task_id":task,"work_id":work,"generation":generation,
        "attempt":attempt,"child":item["child"],"plan_digest":item["plan_digest"],"evidence_digest":item["digest"],
        "turn":answer["turn"],"thread":answer["thread"],"model":answer["model"],"decision":decision,
        "action":action,"outcome":outcome,"requirements":reqs,"verified":verified,"total":reqs.len(),"checks":checks,
        "uncovered":obs["uncovered"],"reviewed_at":now});
    if action=="report"{report["completed_at"]=json!(now);}
    tx.execute("INSERT INTO browser_fact_reviews VALUES(?,?,?,?,?,?,?,?)",
        params![work,generation,attempt,hash,item["digest"].as_str(),action,report.to_string(),now])?;
    super::event(tx,task,None,"leader_browser_result_reviewed",now)?;
    if action=="report" {
        if tx.execute("UPDATE tasks SET status='submitted',outcome=? WHERE id=? AND status='received'",params![outcome,task])?!=1{return Err(STALE)}
        tx.execute("INSERT INTO master_case_completions VALUES(?,?,?,?,?,?,?)",
            params![number("case")?,number("version")?,task,work,attempt,report.to_string(),now])?;
        super::event(tx,task,None,"leader_browser_report_completed",now)?;
    } else if action == "blocked" {
        settle_leader_blocked(tx, task, work, attempt, decision, now)?;
    }
    Ok(json!({"attempt":attempt,"action":action}))
}
