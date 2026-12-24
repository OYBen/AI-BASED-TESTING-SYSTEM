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
            if let Some(proof)=assist_answer.get("document_read").filter(|v|v.is_object()){
                let doc=super::master_case_project_questions::semantic::continuation_doc(&tx,task,now)?.ok_or(STALE)?;
                let rid=doc["receipt"].as_i64().ok_or(STALE)?;
                let hash=proof["version"].as_str().ok_or(STALE)?;
                let reason=assist_answer["decision"]["reason"].as_str().ok_or(STALE)?;
                if assist_answer["turn"].as_str().is_none_or(str::is_empty) || assist_answer["thread"].as_str().is_none_or(str::is_empty) || proof["source"]!=doc || hash.len()!=64 || !hash.bytes().all(|c|c.is_ascii_hexdigit()) || !valid_text(reason,800) {return Err(STALE)}
                tx.execute("INSERT OR IGNORE INTO master_material_refs VALUES(?,?)",params![rid,doc["case"].as_i64()])?;
                if tx.execute("INSERT INTO master_link_reviews VALUES(?,?,?,?) ON CONFLICT(receipt_id) DO UPDATE SET work_id=excluded.work_id,generation=excluded.generation,reviewed_at=excluded.reviewed_at WHERE reviewed_at IS NULL",params![rid,work,req.generation,now])?!=1{return Err(STALE)}
                tx.execute("INSERT INTO agent_material_reads(receipt_id,state,version,tool_receipt,observed_at,verdict,reason) VALUES(?,'read',?,?,?,'assessed',?)",
                    params![rid,hash,json!(["leader",work,req.generation,assist_answer["thread"],assist_answer["turn"],"dws.doc.read",rid]).to_string(),now,reason])?;
            }
            let result=super::runtime_assist::apply_leader_assist_decision(&tx,&manifest,work,task,req.generation,assist_answer,now)?;
            tx.commit()?;
            return Ok(result)
        }
        let feedback=browser_feedback(&tx,&self.evidence_dir,work,runner)?;
        if let Some(answer)=req.assessment {
            if req.decision.is_some() || !pending.is_empty() || !link_queue(&tx,task,now)?.is_empty(){return Err(STALE)}
            let result=review_agent_exec(&tx,&manifest,feedback.ok_or(STALE)?,answer,req.generation,now)?;
            tx.commit()?;
            return Ok(result)
        }
        let Some(decision) = req.decision else {
            let materials=link_queue(&tx,task,now)?;
            let mut assist_recovery=if pending.is_empty() && materials.is_empty() {
                super::runtime_assist::pending_leader_assist_recovery(&tx,task,work)?
            } else { None };
            if let Some(item)=assist_recovery.as_mut() && item["technical_recovery"]==true
                && let Some(doc)=super::master_case_project_questions::semantic::continuation_doc(&tx,task,now)? {
                item["document_source"]=doc;
            }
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
        #[cfg(test)]
        include!("../../fixtures/legacy_merge.rs");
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
#[cfg(test)]
include!("../../fixtures/legacy_export.rs");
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
    if d.state != "OPEN" || d.revision != revision + 1 || d.task != parent {
        return Ok(false);
    }
    if super::task_lifecycle::ensure_dispatch(db, parent).is_err() {
        return Ok(false);
    }
    Ok(db.prepare("SELECT 1 FROM task_scopes s JOIN workspace_task_baselines b ON b.task_id=s.task_id
       AND b.scope_version=s.scope_version AND b.workspace_id=s.workspace_id AND b.project_id=s.delivery_project_id
       WHERE s.task_id=? AND s.workspace_id=? AND s.delivery_project_id=? AND b.target_build=?4
       AND b.target_environment='synthetic-local' AND json_extract(b.expectation,'$.kind')='refund_export_v1'")?
       .exists(params![task,d.workspace,d.project,d.build])?)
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
pub(super) fn prior_checks(tx:&Transaction<'_>,work:i64,spec:&Value)->Res<Vec<Value>> {
    let mut stmt=tx.prepare("SELECT r.attempt_id,r.evidence_digest,r.report,t.expectation FROM agent_reviews r
        JOIN master_planning_work w ON w.id=r.work_id AND w.digest=r.manifest_digest
        JOIN attempts a ON a.id=r.attempt_id AND a.status='submitted'
        JOIN master_case_activity_workers x ON x.task_id=a.task_id AND x.work_id=w.id
        JOIN tasks t ON t.id=x.task_id WHERE r.work_id=? ORDER BY r.generation DESC")?;
    let mut result=Vec::<Value>::new();
    let mut seen=Vec::new();
    let mut rows=stmt.query([work])?;
    while let Some(row)=rows.next()? {
        let old:Value=serde_json::from_str(&row.get::<_,String>(3)?)?;
        if old["leader_guidance"]["conditions"]!=spec["leader_guidance"]["conditions"]
            || old["shared_context"]["source"]["basis_digest"]!=spec["shared_context"]["source"]["basis_digest"] {continue}
        if !spec["plan_digest"].is_string() || !spec["target"].is_string()
          || ["plan_digest","target","reference_urls","test_scope","parent_task","workspace","project_id"].iter().any(|k|old[*k]!=spec[*k]) {continue}
        let r:Value=serde_json::from_str(&row.get::<_,String>(2)?)?;
        for check in r["checks"].as_array().into_iter().flatten() {
            let key=&check["key"];
            if seen.contains(key) || check["status"]=="missing" || !check["source_attempt"].is_null() {continue}
            if !check["call"].as_u64().is_some_and(|id|id>0 && id<=r["provenance_tool_calls"].as_u64().unwrap_or(0)){continue}
            seen.push(key.clone());
            let exploratory=r["requirements"].as_array().is_some_and(Vec::is_empty)
                && !spec["requirements"].as_array().into_iter().flatten().any(|x|x["key"]==*key);
            if !matches!(check["status"].as_str(),Some("met"|"defect")) || !exploratory && !spec["requirements"].as_array().into_iter().flatten().any(|q|q["key"]==*key && r["requirements"].as_array().is_some_and(|xs|xs.contains(q))) {continue}
            if let Some(v)=r["decision"]["verdicts"].as_array().into_iter().flatten().find(|v|v["key"]==*key && v["status"]==check["status"]) {
                result.push(json!({"attempt":row.get::<_,i64>(0)?,"digest":row.get::<_,String>(1)?,"check":check,"verdict":v}));
            }
        }
    }
    Ok(result)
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
    if contract["context_digest"].is_string() && obs["context_digest"]!=contract["context_digest"] {return Err(STALE)}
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
    let mut combined=obs.clone();
    let mut reused=Vec::new();
    if obs["authenticated"]==true && obs["observed"]==true && (obs["reference_digest"].is_string() || (obs["reference_digest"].is_null() && contract["reference_urls"].as_array().is_some_and(Vec::is_empty))) {
        for mut candidate in prior_checks(tx,work,&contract)? {
            let pos=obs["checks"].as_array().and_then(|xs|xs.iter().position(|c|c["key"]==candidate["check"]["key"]));
            let Some(source)=candidate["attempt"].as_i64().filter(|s|*s<attempt) else {continue};
            let raw:String=tx.query_row("SELECT evidence FROM attempts WHERE id=?",[source],|r|r.get(0))?;
            let fs:Vec<crate::model::Evidence>=serde_json::from_str(&raw)?;
            let [f]=fs.as_slice() else{continue};
            if candidate["digest"]!=f.digest {continue}
            let Ok(data)=super::review::read_registered_evidence(tx,root,source,f) else{continue};
            if digest(&data)!=f.digest {continue}
            let prior:Value=serde_json::from_slice(&data)?;
            let po=&prior["observations"];
            if prior["attempt_id"]!=source || prior["runner_id"]!=runner || po["plan_digest"]!=plan
              || po["reference_digest"]!=obs["reference_digest"] || po["authenticated"]!=true
              || !po["checks"].as_array().is_some_and(|xs|xs.contains(&candidate["check"])) {continue}
            let Some(call)=po["provenance"]["tool_calls"].as_array().into_iter().flatten().find(|x|x["id"]==candidate["check"]["call"] && x["artifact"]["ready"]==true && x["sha256"]==digest(x["artifact"].to_string().as_bytes())) else{continue};
            if !call["environment"].is_string() || !obs["provenance"]["tool_calls"].as_array().is_some_and(|xs|xs.iter().any(|x|x["environment"]==call["environment"] && x["artifact"]["ready"]==true)){continue}
            candidate["source_call"]=call.clone();
            candidate["used_for_gap"]=json!(false);
            if let Some(pos)=pos && obs["checks"][pos]["status"]=="missing" {
                candidate["current_gap"]=obs["checks"][pos].clone();
                candidate["used_for_gap"]=json!(true);
                combined["checks"][pos]=candidate["check"].clone();
                combined["checks"][pos]["source_attempt"]=json!(source);
            }
            // Carry distinct, independently attested exploratory checks for fresh adjudication.
            let required=contract["requirements"].as_array().is_some_and(|rs|rs.iter().any(|r|r["key"]==candidate["check"]["key"]));
            if pos.is_none() && (required || contract["requirements"].as_array().is_none_or(Vec::is_empty))
                && let Some(xs)=combined["checks"].as_array_mut() && xs.len()<if required{12}else{5} {
                let mut retained=candidate["check"].clone();
                retained["source_attempt"]=json!(source);
                xs.push(retained);
            }
            reused.push(candidate);
        }
    }
    let planning_kind="agent_exec_review";
    let legacy=exec_kind=="browser_exploration";
    let raw:String=tx.query_row("SELECT manifest FROM master_planning_work WHERE id=?",[work],|r|r.get(0))?;
    let frozen:Value=serde_json::from_str(&raw)?;
    let refs=super::master_case_planning::agent_exec_targets(&frozen).map(|x|x.1).unwrap_or_default();
    Ok(Some(json!({
        "requirements": if legacy {vec![]} else {contract["requirements"].as_array().cloned().unwrap_or_default()},
        "focus":contract["focus"],"guidance":contract["leader_guidance"],"legacy_incomplete": legacy,
        "prior": serde_json::from_str::<Value>(prior.as_deref().unwrap_or("null"))?,
        "planning_kind": planning_kind,
        "execution_kind": exec_kind,
        "contract_kind": contract_kind,
        "objective": frozen["case_basis"]["objective"],
        "target": contract["target"],
        "reference_urls": refs,
        "case": case, "version": version, "task": task, "work": work,
        "child": child, "attempt": attempt, "digest": file.digest, "plan_digest": plan,
        "plan": serde_json::from_str::<Value>(&proposal)?,
        "observations": combined,"previously_verified":reused,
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
    // A prior decision is consumed only when its matching dispatch and submitted child are durable.
    tx.execute("UPDATE runtime_assist_requests AS ra SET state='resumed',updated_at=?3
      WHERE ra.task_id=?1 AND ra.state='resolved' AND ra.activity_id='leader_review_blocked'
      AND ra.resolution_mode IN ('provide_decision','provide_material') AND EXISTS(
        SELECT 1 FROM runtime_assist_events e JOIN master_case_activity_workers w
        ON w.work_id=?2 AND w.task_id=json_extract(e.detail,'$.child_task_id')
        JOIN tasks t ON t.id=w.task_id AND t.status='submitted'
        WHERE e.assist_id=ra.id AND e.actor_id='test-leader' AND e.event='leader_dispatched_worker'
        AND json_extract(e.detail,'$.leader_generation')=ra.resumed_work_generation
        AND json_extract(e.detail,'$.assist_version')=ra.version)",params![task,work,now])?;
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
    let gate=decision["choice"].as_str().unwrap_or("unknown");
    let code=if has_open_assist{"awaiting_assist"}else if has_active_child{"awaiting_child"}else{match gate{"report"=>"unverified_evidence","retest"=>"no_progress",_=>"leader_blocked"}};
    tx.execute("INSERT OR IGNORE INTO agent_block_events VALUES(?,?,?,?,?,?)",params![task,work,attempt,code,decision["gaps"].as_str().unwrap_or(""),now])?;
    if has_open_assist || has_active_child {
        return Ok(());
    }
    let detail = decision["gaps"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| decision["summary"].as_str().map(str::trim).filter(|s| !s.is_empty()))
        .unwrap_or("Leader 复核判定当前无法继续推进，需人工确认或调整测试条件");
    let missing:String=tx.query_row("SELECT group_concat(json_extract(c.value,'$.key'),', ') FROM agent_reviews r,json_each(r.report,'$.checks') c WHERE r.attempt_id=? AND json_extract(c.value,'$.status')='missing'",[attempt],|r|r.get::<_,Option<String>>(0))?.unwrap_or_default();
    let clipped: String = if !missing.is_empty(){format!("执行证据不足（{missing}）。复核意见尚不能定案。可继续追问或补充依据。")}else{detail.chars().take(280).collect()};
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
        || !decision["summary"].as_str().is_some_and(|s|valid_text(s,1600))
        || !["gaps","next"].iter().all(|k| decision[*k].as_str().is_some_and(|s| s.len()<=1600 && !s.contains('\0') && (s.trim().len()>0 || (*k=="next" && choice!="retest") || (*k=="gaps" && choice=="report"))))
        || decision.as_object().map(|m| m.len()) != Some(6)
    {
        return Err(BAD);
    }
    super::task_lifecycle::ensure_dispatch(tx, task)?;
    super::master_case_planning::verify_work(tx, work, task, manifest)?.ok_or(STALE)?;

    let obs = &item["observations"];
    let mut checks = obs["checks"].as_array().cloned().unwrap_or_default();
    let reqs = item["requirements"].as_array().cloned().unwrap_or_default();
    let verdicts = decision["verdicts"].as_array().ok_or(BAD)?;
    // Exploratory labels can vary. A semantic mapping needs a fresh Leader verdict
    // and one unambiguous, already authenticated prior observation.
    if reqs.is_empty() {
        for check in checks.iter_mut().filter(|x|x["status"]=="missing"){
            let Some(v)=verdicts.iter().find(|v|v["key"]==check["key"] && matches!(v["status"].as_str(),Some("met"|"defect"))) else{continue};
            let Some(note)=v["evidence"].as_str() else{continue};
            let mut candidates=item["previously_verified"].as_array().into_iter().flatten().filter(|x|
                x["check"]["status"]==v["status"] && note.starts_with(&format!("[reuse:{}:{}] ",x["attempt"],x["source_call"]["id"])));
            let Some(prior)=candidates.next() else{continue};
            if candidates.next().is_some(){continue}
            let key=check["key"].clone();
            *check=prior["check"].clone();
            check["source_key"]=check["key"].clone();
            check["key"]=key;
            check["source_attempt"]=prior["attempt"].clone();
        }
    }
    let next = decision["requirements"].as_array().ok_or(BAD)?;
    if choice != "retest" && !next.is_empty() {
        return Err(BAD);
    }

    // Objective host-side provenance: Worker cannot fabricate a pass without real host-observed tool calls.
    let host_tool_calls = obs["provenance"]["tool_calls"]
        .as_array()
        .map(|a| a.len())
        .unwrap_or(0);
    let has_host_provenance = host_tool_calls > 0 && obs["provenance"]["tool_calls"].as_array().is_some_and(|calls|
        calls.iter().all(|e|e["sha256"]==digest(e["artifact"].to_string().as_bytes()) && e["environment"].is_string())
        && calls.iter().any(|e|e["artifact"]["ready"]==true));
    let login_required = obs["login_required"] == true || obs["reason"].as_str() == Some("login_required");

    let mut verified = 0usize;
    let mut defect = false;
    let mut any_missing = false;
    let mut outside=0usize;
    if !reqs.is_empty() {
        if verdicts.len() != reqs.len() {
            return Err(Error::BadRequest("review_verdict_count_mismatch"));
        }
        for req in &reqs {
            let v = verdicts.iter().find(|v| v["key"] == req["key"]).ok_or(Error::BadRequest("review_verdict_key_mismatch"))?;
            if !v["evidence"].as_str().is_some_and(|s| valid_text(s, 1600)) {
                return Err(BAD);
            }
            match v["status"].as_str() {
                Some("missing"|"inapplicable") => any_missing = true,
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
                Some("inapplicable") if checks.iter().any(|c|c["key"]==v["key"] && c["status"]=="inapplicable") => outside+=1,
                Some("missing"|"inapplicable") => any_missing = true,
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

    let total_items = if !reqs.is_empty() { reqs.len() } else { verdicts.len()-outside };
    verified=verified.min(checks.iter().filter(|x|matches!(x["status"].as_str(),Some("met"|"defect"))).count());
    let ready = has_host_provenance
        && !login_required
        && obs["observed"] == true
        && !checks.is_empty() && checks.iter().all(|check|if check["source_attempt"].is_null(){check["call"].as_u64().is_some_and(|id|id>0 && id<=host_tool_calls as u64)}else{
            item["previously_verified"].as_array().is_some_and(|xs|xs.iter().any(|x|x["attempt"]==check["source_attempt"] && x["source_call"]["id"]==check["call"] && x["check"]["key"]==*check.get("source_key").unwrap_or(&check["key"])))})
        && checks.iter().all(|check|(matches!(check["status"].as_str(),Some("met"|"defect")) || (reqs.is_empty() && check["status"]=="inapplicable" && verdicts.iter().any(|v|v["key"]==check["key"] && v["status"]=="inapplicable"))) && check["fact"].as_str().is_some_and(|s| !s.trim().is_empty()))
        && reqs.iter().all(|req|checks.iter().any(|check|check["key"]==req["key"]))
        && (reqs.len()>0 || (checks.len()==verdicts.len() && checks.iter().all(|c|verdicts.iter().filter(|v|v["key"]==c["key"]).count()==1)))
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
                "SELECT COUNT(*) FROM master_case_activity_workers x JOIN tasks t ON t.id=x.task_id WHERE x.work_id=?1 AND CASE WHEN json_valid(t.expectation) THEN json_extract(t.expectation,'$.kind')='agent-exec-v1' ELSE 0 END
                    AND NOT EXISTS(SELECT 1 FROM attempts a WHERE a.task_id=t.id AND
                       ((a.status='blocked' AND a.load_failure IS NOT NULL AND a.checkpoint IS NULL AND a.evidence IS NULL)
                        OR (a.status='submitted' AND json_extract(a.checkpoint,'$.browser_observation')='login_required'
                          AND json_extract(a.checkpoint,'$.business_execution_performed')=0)))",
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
        let focused=!reqs.is_empty() && next.len()<reqs.len() && next.iter().all(|n|reqs.iter().any(|r|n["key"]==r["key"]))
            && checks.iter().any(|x|matches!(x["status"].as_str(),Some("met"|"defect")))
            && checks.iter().filter(|x|x["status"]=="missing").all(|x|next.iter().any(|n|x["key"]==n["key"]));
        if login_required || (item["legacy_incomplete"]!=true && ((prior_children >= 4 && (!focused || item["focus"].is_array())) || redundant_repeat)) {
            action = "blocked";
        } else {
            let spec: String = tx.query_row(
                "SELECT expectation FROM browser_result_pending WHERE work_id=? AND attempt_id=?",
                params![work, attempt],
                |r| r.get(0),
            )?;
            let mut contract: Value = serde_json::from_str(&spec)?;
            contract["kind"]=json!("agent-exec-v1");
            contract["schema_version"]=json!(1);
            contract["project_id"]=manifest["project_id"].clone();
            contract["workspace"]=manifest["workspace_id"].clone();
            contract["objective"]=item["objective"].clone();
            contract["reference_urls"]=item["reference_urls"].clone();
            contract["test_scope"]=manifest["case_basis"]["test_scope"].clone();
            contract["retest_of"] = json!(attempt);
            contract["previously_verified"]=json!([]);
            if focused {contract["focus"]=json!(next);}else{contract["requirements"] = json!(next);}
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
    // Different formal retest requirements must not erase earlier verified observations.
    // Count comparable earlier evidence separately, never as a fresh attempt.
    let mut retained=Vec::new();
    for x in item["previously_verified"].as_array().into_iter().flatten(){
        let old=&x["check"];
        if checks.iter().any(|k|k["key"]==old["key"] || k["source_key"]==old["key"]) ||
            reqs.iter().any(|k|k["key"]==old["key"]) || x["verdict"]["status"]!=old["status"] {continue}
        let mut prior=old.clone();
        prior["source_attempt"]=x["attempt"].clone();
        prior["source_digest"]=x["digest"].clone();
        retained.push(prior);
    }
    let outcome=if outcome=="passed" && retained.iter().any(|x|x["status"]=="defect"){"inconclusive"}else{outcome};
    let mut report = json!({
        "actor": "test-leader",
        "kind": "agent_exec_v1",
        "prior_coverage":retained,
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
        "focus":item["focus"],"assist_version":item["guidance"]["assist_version"],"requirements": reqs,
        "previously_verified":item["previously_verified"].as_array().into_iter().flatten().map(|x|json!({"used_for_gap":x["used_for_gap"],"attempt":x["attempt"],"digest":x["digest"],"call":x["source_call"]["id"],"sha256":x["source_call"]["sha256"],"key":x["check"]["key"]})).collect::<Vec<_>>(),
        "verified": verified,
        "total": total_items,"inapplicable":outside,
        "checks": checks,
        "skill_receipts": obs["skill_receipts"],
        "provenance_tool_calls": host_tool_calls,
        "leader_reference_digest":answer["reference_digest"],"worker_reference_digest":obs["reference_digest"],
        "reviewed_at": now,
    });
    if action == "report" && ready && !retained.is_empty() {
        report["current_verified"]=json!(verified);
        report["verified"]=json!(verified+retained.len());
        report["total"]=json!(total_items+retained.len());
        report["checks"].as_array_mut().ok_or(BAD)?.extend(retained);
    }
    if action == "report" {
        report["completed_at"] = json!(now);
    }
    tx.execute(
        "INSERT INTO agent_reviews VALUES(?,?,?,?,?,?,?,?)",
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


// Only a fresh, independently supervised host can wake an unclaimed technical interruption.
// Business decisions, ordinary missing evidence and explicit holds never enter this path.
pub(super) fn recover_evidence(tx:&Transaction<'_>,root:&std::path::Path,runner:&str,binding:&str,now:i64,model_recovery:bool)->Res<()> {
    let row=tx.query_row("SELECT w.id,t.id,a.id,ra.id,w.manifest,a.evidence,l.generation
      FROM agent_block_events b
      JOIN agent_reviews r ON r.work_id=b.work_id AND r.attempt_id=b.attempt_id AND r.decision='blocked'
      JOIN master_planning_work w ON w.id=b.work_id AND w.task_id=b.task_id AND w.state='ready' AND r.manifest_digest=w.digest
      JOIN team_owners o ON o.task_id=w.task_id AND o.runner_id=?1
      JOIN master_planning_leases l ON l.work_id=w.id AND l.generation=r.generation AND l.runner_id=?1 AND l.binding_digest=?2
      JOIN team_normal_exits e ON e.work_id=w.id AND e.generation=l.generation
      JOIN tasks t ON t.id=b.task_id AND t.status='blocked'
      JOIN runtime_assist_requests ra ON ra.task_id=t.id AND ra.state='pending' AND ra.claimed_by IS NULL
        AND ra.version=1 AND ra.kind IN ('decision','material') AND ra.activity_id='leader_review_blocked' AND ra.source_attempt_id=b.attempt_id
      JOIN attempts a ON a.id=b.attempt_id AND a.runner_id=?1 AND a.status='submitted'
      JOIN tasks child ON child.id=a.task_id
      JOIN master_case_activity_workers x ON x.work_id=w.id AND x.task_id=a.task_id
      WHERE b.code IN ('unverified_evidence','no_progress','leader_blocked')
        AND (json_extract(a.checkpoint,'$.browser_observation') IN ('ambiguous_control','no_safe_action','observed','login_required','tool_action_failed')
         OR (?3 AND json_extract(a.checkpoint,'$.browser_observation') IN ('managed_tool_unavailable','model_timeout','model_interrupted')
          AND json_extract(a.checkpoint,'$.business_execution_performed')=0
          AND json_extract(child.expectation,'$.execution_constraints.read_only')=1))
        AND json_extract(a.evidence,'$[0].digest')=r.evidence_digest
        AND NOT EXISTS(SELECT 1 FROM agent_capability_recovery WHERE work_id=w.id AND capability=CASE json_extract(a.checkpoint,'$.browser_observation') WHEN 'managed_tool_unavailable' THEN 'model_recovery' WHEN 'model_timeout' THEN 'model_recovery' WHEN 'model_interrupted' THEN 'model_recovery' WHEN 'tool_action_failed' THEN 'settled_actions' WHEN 'login_required' THEN 'context_observer' WHEN 'observed' THEN CASE WHEN b.code='no_progress' AND json_extract(r.report,'$.decision.choice')='retest'
          AND EXISTS(SELECT 1 FROM json_each(r.report,'$.previously_verified') pc
          JOIN json_each(r.report,'$.decision.verdicts') vc ON json_extract(pc.value,'$.key')=json_extract(vc.value,'$.key')
          WHERE json_extract(pc.value,'$.used_for_gap')=1 AND json_extract(vc.value,'$.status')='missing') THEN 'live_routing' WHEN b.code='unverified_evidence' AND json_extract(r.report,'$.decision.choice')='report'
             AND EXISTS(SELECT 1 FROM json_each(r.report,'$.checks') ck WHERE json_extract(ck.value,'$.call')>json_extract(r.report,'$.provenance_tool_calls')) THEN 'scoped_citations' WHEN b.code='no_progress' AND json_extract(r.report,'$.decision.choice')='retest'
          AND json_array_length(child.expectation,'$.focus')>0
          AND EXISTS(SELECT 1 FROM runtime_assist_requests prev JOIN assist_dialog d ON d.assist_id=prev.id
          JOIN json_each(child.expectation,'$.leader_guidance.conditions') cc
          WHERE prev.task_id=t.id AND prev.state='resumed' AND prev.id=json_extract(child.expectation,'$.leader_guidance.assist_id')
          AND prev.version=json_extract(child.expectation,'$.leader_guidance.assist_version')
          AND d.version=json_extract(cc.value,'$.version') AND d.kind=json_extract(cc.value,'$.type') AND d.kind!='discussion'
          AND d.body=json_extract(cc.value,'$.original')) THEN 'corrected_context' WHEN b.code='no_progress' THEN 'focused_followup' ELSE 'evidence_focus' END WHEN 'ambiguous_control' THEN 'distinct_controls' ELSE 'reserved_final_turn' END)
        AND NOT EXISTS(SELECT 1 FROM assist_dialog d WHERE d.assist_id=ra.id)
        AND (json_extract(a.checkpoint,'$.browser_observation')!='observed' OR (b.code='no_progress' AND json_extract(r.report,'$.decision.choice')='retest'
          AND EXISTS(SELECT 1 FROM json_each(r.report,'$.previously_verified') pc
          JOIN json_each(r.report,'$.decision.verdicts') vc ON json_extract(pc.value,'$.key')=json_extract(vc.value,'$.key')
          WHERE json_extract(pc.value,'$.used_for_gap')=1 AND json_extract(vc.value,'$.status')='missing')) OR (b.code='unverified_evidence' AND json_extract(r.report,'$.decision.choice')='report'
             AND EXISTS(SELECT 1 FROM json_each(r.report,'$.checks') ck WHERE json_extract(ck.value,'$.call')>json_extract(r.report,'$.provenance_tool_calls'))) OR (b.code='no_progress' AND json_extract(r.report,'$.decision.choice')='retest'
          AND json_array_length(child.expectation,'$.focus')>0
          AND EXISTS(SELECT 1 FROM runtime_assist_requests prev JOIN assist_dialog d ON d.assist_id=prev.id
          JOIN json_each(child.expectation,'$.leader_guidance.conditions') cc
          WHERE prev.task_id=t.id AND prev.state='resumed' AND prev.id=json_extract(child.expectation,'$.leader_guidance.assist_id')
          AND prev.version=json_extract(child.expectation,'$.leader_guidance.assist_version')
          AND d.version=json_extract(cc.value,'$.version') AND d.kind=json_extract(cc.value,'$.type') AND d.kind!='discussion'
          AND d.body=json_extract(cc.value,'$.original'))) OR (((b.code='no_progress' AND json_extract(r.report,'$.decision.choice')='retest'
          AND json_array_length(r.report,'$.decision.requirements') BETWEEN 1 AND json_array_length(r.report,'$.requirements')-1
          AND NOT EXISTS(SELECT 1 FROM json_each(r.report,'$.checks') c WHERE json_extract(c.value,'$.status')='missing'
            AND NOT EXISTS(SELECT 1 FROM json_each(r.report,'$.decision.requirements') n WHERE json_extract(n.value,'$.key')=json_extract(c.value,'$.key'))))
          OR (b.code='unverified_evidence' AND json_extract(r.report,'$.decision.choice')='report'))
          AND EXISTS(SELECT 1 FROM json_each(r.report,'$.checks') c WHERE json_extract(c.value,'$.status')='missing')))
        AND NOT EXISTS(SELECT 1 FROM master_case_completions WHERE task_id=t.id)
        AND NOT EXISTS(SELECT 1 FROM master_planning_leases WHERE work_id=w.id AND generation>l.generation)
        AND NOT EXISTS(SELECT 1 FROM master_planning_stop_commands WHERE work_id=w.id AND generation=l.generation)
        AND NOT EXISTS(SELECT 1 FROM master_case_activity_workers WHERE work_id=w.id AND task_id>a.task_id)
        AND NOT EXISTS(SELECT 1 FROM task_lifecycle_holds WHERE task_id IN(t.id,a.task_id))
        AND NOT EXISTS(SELECT 1 FROM runtime_assist_requests z WHERE z.task_id=t.id AND z.id<>ra.id AND z.state IN ('pending','resolved','in_progress','verifying','interrupted'))
        AND NOT EXISTS(SELECT 1 FROM shared_delivery_history WHERE task_id=t.id)
      LIMIT 1",params![runner,binding,model_recovery],|r| Ok((r.get::<_,i64>(0)?,r.get::<_,i64>(1)?,r.get::<_,i64>(2)?,r.get::<_,String>(3)?,r.get::<_,String>(4)?,r.get::<_,String>(5)?,r.get::<_,i64>(6)?))).optional()?;
    let Some((work,task,attempt,id,raw,files,generation))=row else{return Ok(())};
    let files:Vec<crate::model::Evidence>=serde_json::from_str(&files)?;
    let [file]=files.as_slice() else{return Ok(())};
    let bytes=super::review::read_registered_evidence(tx,root,attempt,file)?;
    let report:Value=serde_json::from_slice(&bytes)?;
    let o=&report["observations"];
    let turns=&o["provenance"]["turns"];
    let interrupted=model_recovery && matches!(o["reason"].as_str(),Some("managed_tool_unavailable"|"model_timeout"|"model_interrupted"))
        && o["observed"]==false && o["checks"].as_array().is_some_and(Vec::is_empty)
        && o["provenance"].is_null();
    if digest(&bytes)!=file.digest || report["execution_kind"]!="agent_exec_v1" || report["attempt_id"]!=attempt ||
        (!interrupted && o["provenance"]["tool_calls"].as_array().is_none()){return Ok(())}
    let recommendation:Value=serde_json::from_str(&tx.query_row("SELECT report FROM agent_reviews WHERE work_id=? AND attempt_id=?",params![work,attempt],|r|r.get::<_,String>(0))?)?;
    let focus:Value=serde_json::from_str(&tx.query_row(
        "SELECT COALESCE(json_extract(t.expectation,'$.focus'),'null') FROM attempts a JOIN tasks t ON t.id=a.task_id
         JOIN master_case_activity_workers x ON x.task_id=t.id WHERE a.id=? AND x.work_id=?",
        params![attempt,work],|r|r.get::<_,String>(0))?)?;
    let invalid=o["checks"].as_array().into_iter().flatten().filter(|c|c["call"].as_u64().is_some_and(|n|n>o["provenance"]["tool_calls"].as_array().map_or(0,Vec::len) as u64)).map(|c|c["key"].clone()).collect::<Vec<_>>();
    let capability=if interrupted {"model_recovery"} else if o["focus_version"]==6 && o["observed"]==true && recommendation["decision"]["choice"]=="retest"
        && recommendation["previously_verified"].as_array().is_some_and(|xs|xs.iter().any(|x|x["used_for_gap"]==true))
        && o["provenance"]["tool_calls"].as_array().is_some_and(|xs|xs.iter().any(|x|x["request"]["operation"]=="activate")) {
        "live_routing"
    } else if o["focus_version"]==5 && o["observed"]==true && !invalid.is_empty() && recommendation["decision"]["choice"]=="report" {
        "scoped_citations"
    } else if o["focus_version"]==4 && o["reason"]=="observed" && o["observed"]==true
        && recommendation["decision"]["choice"]=="retest" && focus.as_array().is_some_and(|v|!v.is_empty())
        && tx.query_row("SELECT EXISTS(SELECT 1 FROM attempts a JOIN tasks child ON child.id=a.task_id
          JOIN agent_reviews r ON r.attempt_id=a.id JOIN agent_block_events b ON b.attempt_id=a.id
          JOIN tasks t ON t.id=b.task_id WHERE a.id=? AND r.work_id=? AND b.code='no_progress' AND json_extract(r.report,'$.decision.choice')='retest'
          AND json_array_length(child.expectation,'$.focus')>0
          AND EXISTS(SELECT 1 FROM runtime_assist_requests prev JOIN assist_dialog d ON d.assist_id=prev.id
          JOIN json_each(child.expectation,'$.leader_guidance.conditions') cc
          WHERE prev.task_id=t.id AND prev.state='resumed' AND prev.id=json_extract(child.expectation,'$.leader_guidance.assist_id')
          AND prev.version=json_extract(child.expectation,'$.leader_guidance.assist_version')
          AND d.version=json_extract(cc.value,'$.version') AND d.kind=json_extract(cc.value,'$.type') AND d.kind!='discussion'
          AND d.body=json_extract(cc.value,'$.original')))",params![attempt,work],|r|r.get::<_,bool>(0))? {
        "corrected_context"
    } else if o["focus_version"]==3 && o["reason"]=="tool_action_failed" && o["login_required"]!=true
        && recommendation["decision"]["choice"]=="retest" && focus.as_array().is_some_and(|list|!list.is_empty())
        && o["provenance"]["tool_calls"].as_array().is_some_and(|cs|cs.len()>1 && cs.iter().any(|x|x["request"]["operation"]=="activate")) {
        "settled_actions"
    } else if o["focus_version"]==2 && o["reason"]=="observed" && recommendation["decision"]["choice"]=="retest"
      && o["checks"].as_array().is_some_and(|cs|cs.iter().any(|x|x["status"]=="missing") && cs.iter().any(|x|matches!(x["status"].as_str(),Some("met"|"defect")))) {
        "focused_followup"
    } else if o["reason"]=="login_required" && o["focus_version"]==1
        && o["provenance"]["tool_calls"].as_array().is_some_and(|v|v.len()==1 && v[0]["artifact"]["can_auth"]==true && v[0]["artifact"]["login"]==true)
        && turns.as_array().is_some_and(|v|v.len()==1 && v[0]["choice"]=="inspect") {
        "context_observer"
    } else if o["login_required"]==true {return Ok(())} else if o["reason"]=="observed" && o["observed"]==true && o["focus_version"].is_null()
        && o["checks"].as_array().is_some_and(|cs|cs.iter().any(|c|c["status"]=="missing")) {
        "evidence_focus"
    } else {
    if !o["checks"].as_array().is_some_and(Vec::is_empty) ||
        !turns.as_array().is_some_and(|ts|!ts.is_empty() && ts.iter().all(|v|v["choice"]=="inspect")) {return Ok(())}
    if o["reason"]=="ambiguous_control" && o["provenance"]["tool_calls"].as_array().is_some_and(|cs|cs.iter().any(|c|c["artifact"]["controls"].as_array().is_some_and(|a| {
        let mut labels=std::collections::HashSet::new();
        a.iter().filter_map(Value::as_str).any(|s|!labels.insert(s))
    }))) {"distinct_controls"} else if o["reason"]=="no_safe_action" && turns.as_array().unwrap().len()>=6 {"reserved_final_turn"} else {return Ok(())}};
    let m:Value=serde_json::from_str(&raw)?;
    super::task_lifecycle::ensure_dispatch(tx,task)?;
    if super::project_execution_nodes::rank_planner(tx,m["workspace_id"].as_str().ok_or(STALE)?,m["project_id"].as_str().ok_or(STALE)?,runner,true,now)?.is_none(){return Ok(())}
    if tx.execute("UPDATE tasks SET status='received',blocked_reason=NULL WHERE id=? AND status='blocked'",[task])?!=1{return Err(STALE)}
    super::master_case_planning::verify_work(tx,work,task,&m)?.ok_or(STALE)?;
    if interrupted && let Some(doc)=super::master_case_project_questions::semantic::continuation_doc(tx,task,now)? {
        tx.execute("INSERT OR IGNORE INTO master_material_refs VALUES(?,?)",params![doc["receipt"].as_i64(),doc["case"].as_i64()])?;
    }
    tx.execute("INSERT INTO agent_capability_recovery VALUES(?,?,?,?,?)",params![work,attempt,id,capability,now])?;
    if tx.execute("UPDATE runtime_assist_requests SET state='in_progress',resumed_work_generation=?2,version=version+1,updated_at=?3,
        verification_summary='宿主新增聚焦补证能力，按当前授权及原复核建议补证。保持原有已核验项，优先验证上次缺证的具体交互，核实详情及其适用条件。请原负责人评估能否按原范围继续。'
        WHERE id=?1 AND state='pending' AND version=1",params![id,generation+1,now])?!=1{return Err(STALE)}
    tx.execute("INSERT INTO runtime_assist_events(assist_id,event,actor_id,detail,created_at) VALUES(?,'host_capability_available','system',?,?)",
        params![id,json!({"attempt":attempt,"capability":capability,"invalid_citation_keys":invalid,"review_goals":if capability=="live_routing"{&recommendation["decision"]["requirements"]}else{&Value::Null},"focus":if matches!(capability,"corrected_context"|"live_routing"){&Value::Null}else if capability=="settled_actions"{&focus}else{&recommendation["decision"]["requirements"]},"unverified":o["checks"].as_array().into_iter().flatten().filter(|x|x["status"]=="missing").collect::<Vec<_>>()}).to_string(),now])?;
    super::event(tx,task,None,"host_evidence_recovery_available",now)?;
    Ok(())
}
