use super::{
    Error, Store, workbench_accounts::AccountIdentity,
    workspace_auth::require_workspace_permission as permit,
};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

fn materials(
    db: &Connection,
    task: i64,
    case: Option<i64>,
    user: Option<&str>,
    history: bool,
    now: i64,
) -> Result<Vec<Value>, Error> {
    let mut q=db.prepare("SELECT a.case_id,a.receipt_id,i.principal_id,b.intake_key,r.state,r.version,r.verdict,l.reviewed_at,l.work_id,l.generation,r.reason
 FROM master_material_refs a JOIN master_link_reviews l USING(receipt_id) JOIN checklist_case_tasks t ON t.case_id=a.case_id
 JOIN trusted_channel_intake_authority b USING(receipt_id) JOIN master_intakes i ON i.intake_key=b.intake_key
 JOIN dingtalk_integration_receipts d ON d.id=a.receipt_id JOIN conversation_segments s ON s.id=d.segment_id
 JOIN master_bot_command_receipts x ON x.receipt_id=a.receipt_id JOIN conversation_messages m ON m.id=x.message_id
 LEFT JOIN agent_material_reads r ON r.receipt_id=a.receipt_id
 WHERE t.task_id=?1 AND (?2 IS NULL OR a.case_id=?2) AND (s.deactivated_at IS NULL OR ?4) AND s.body_allowed=1
 AND m.content_state='available' AND m.recorded_at+s.retention_seconds>?3 AND d.conflicted_at_ms IS NULL ORDER BY a.receipt_id")?;
    let mut result = vec![];
    let mut rows = q.query(params![task, case, now, history])?;
    while let Some(r) = rows.next()? {
        let cid: i64 = r.get(0)?;
        let rid: i64 = r.get(1)?;
        let owner: String = r.get(2)?;
        if user.is_some_and(|v| v != owner)
            || if history {
                !super::shared_case_actions::material_history_visible(db,cid,&owner,task,now)?
                || !super::trusted_channel_identities::history_visible(db,&r.get::<_,String>(3)?,now)?
            } else {
                super::shared_case_actions::material_access(db,cid,&owner,task,now)?.is_none()
                || !super::trusted_channel_identities::intake_authorized(db,&r.get::<_,String>(3)?,now)?
            }
        {
            continue;
        }
        let read = r.get::<_, Option<String>>(4)?;
        let reviewed = r.get::<_, Option<i64>>(7)?;
        let verdict = r.get::<_, Option<String>>(6)?;
        let assessment = match (reviewed, verdict.as_deref()) {
            (None, _) => "尚无评估回执",
            (_, Some("adopt_reference")) => "已采用",
            (_, Some("partial_reference")) => "部分采用",
            (_, Some("decline_reference")) => "明确不采用",
            _ => "等待正文",
        };
        result.push(json!({"receipt_id":rid,"version":r.get::<_,Option<String>>(5)?.unwrap_or_else(||format!("登记 {rid}")),
   "reading":match read.as_deref(){Some("read")=>"已读取",Some("failed")=>"读取失败",_=>"已登记，尚未读取正文"},
   "assessment":assessment,"reviewed_at":reviewed,"work_id":r.get::<_,Option<i64>>(8)?,"generation":r.get::<_,Option<i64>>(9)?,
   "basis":if reviewed.is_some(){r.get::<_,Option<String>>(10)?}else{None},
   "plan":"暂无本版本引起计划变更的证据"}));
    }
    Ok(result)
}

fn fact(db: &Connection, task: i64, now: i64, details: bool) -> Result<Value, Error> {
    let scope = super::workspace_scope::task_scope(db, task)?.ok_or(Error::NotFound)?;
    let space = &scope.workspace_id;
    let project = scope.delivery_project_id.as_deref();
    let mut item = json!({"task_id":task,"project_id":project,"work_id":null,"role":"test-leader","state":"已建单","reason":"尚无有效委派","next_step":"等待交单","runner":null,"checked_at":now,"matched":null,"available":null,"mode":null});
    let Some((work,text,created))=db.query_row("SELECT w.id,w.manifest,w.created_at FROM master_planning_work w JOIN task_scopes s ON s.task_id=w.task_id AND s.scope_version=w.scope_version WHERE w.task_id=? AND w.state='ready' ORDER BY w.id DESC LIMIT 1",[task],|r|Ok((r.get::<_,i64>(0)?,r.get::<_,String>(1)?,r.get::<_,i64>(2)?))).optional()? else{return Ok(item)};
    let manifest: Value = serde_json::from_str(&text)?;
    item["work_id"] = json!(work);
    item["created_at"] = json!(created);
    let hold: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM task_lifecycle_holds WHERE task_id=?)",
        [task],
        |r| r.get(0),
    )?;
    let result: Option<i64> = db.query_row(
        "SELECT max(submitted_at) FROM master_planning_results WHERE work_id=?",
        [work],
        |r| r.get(0),
    )?;
    let mut state = "等待分派";
    let mut reason = "待核实".to_string();
    let mut next = "具备条件后自动继续";
    if let Some(project) = project {
        let (mode, matched, available, why) = super::project_execution_nodes::planner_counts(
            db, space, project, work, &manifest, now,
        )?;
        reason = why;
        if details {
            item["mode"] = json!(mode);
            item["matched"] = json!(matched);
            item["available"] = json!(available);
        }
    }
    let lease=db.query_row("SELECT l.generation,l.runner_id,l.acquired_at,l.expires_at,l.loaded_at,l.accepted_at,
 EXISTS(SELECT 1 FROM master_planning_stop_commands c WHERE c.work_id=l.work_id AND c.generation=l.generation)
 FROM master_planning_unreconciled_leases l WHERE l.work_id=? ORDER BY l.generation DESC LIMIT 1",[work],|r|Ok((r.get::<_,i64>(0)?,r.get::<_,String>(1)?,r.get::<_,i64>(2)?,r.get::<_,i64>(3)?,r.get::<_,Option<i64>>(4)?,r.get::<_,Option<i64>>(5)?,r.get::<_,bool>(6)?))).optional()?;
    if let Some(stamp) = result {
        state = "已提交规划";
        reason = "已有规划结果".into();
        next = "按计划跟踪后续活动";
        let counts:(i64,bool)=db.query_row("SELECT (SELECT count(*) FROM master_case_activity_workers WHERE work_id=?1),
            EXISTS(SELECT 1 FROM master_planning_results r,json_each(r.proposal) j WHERE r.work_id=?1
              AND json_extract(j.value,'$.activity_id')='case-scope' AND coalesce(json_array_length(j.value,'$.checks'),0)=0)",
            [work],|r|Ok((r.get(0)?,r.get(1)?)))?;
        if counts.0>0 && super::master_case_planning::browser_target(&manifest).is_some() {
            let observed:Option<String>=db.query_row("SELECT json_extract(e.checkpoint,'$.browser_observation')
                FROM master_case_activity_workers a JOIN attempts e ON e.task_id=a.task_id
                WHERE a.work_id=? AND e.status='submitted' AND e.outcome='inconclusive'
                ORDER BY e.generation DESC LIMIT 1",[work],|r|r.get(0)).optional()?.flatten();
            if let Some(reason_code)=observed {
                state="Worker 已提交结果";
                reason=match reason_code.as_str(){
                    "login_required"=>"已访问目标，登录后功能尚未验证",
                    "read_only_partial"=>"已完成只读观测，尚未覆盖完整测试范围",
                    "task_list_not_visible"=>"未观测到目标列表",
                    _=>"浏览器未完成观测"
                }.into();
                next=match reason_code.as_str(){
                    "login_required"=>"核对测试环境登录授权，不要在会话中发送凭据",
                    "read_only_partial"|"task_list_not_visible"=>"由原 Leader 核对未覆盖范围",
                    _=>"核对执行机 Python、Playwright 和 Chrome 环境"
                };
            } else {reason="已生成 Worker 委派".into();next="查看子任务实际领取与执行状态";}
        } else if counts.0==0 && super::master_case_planning::browser_target(&manifest).is_some() {
            reason="已提交计划，尚未派发 Worker".into();
            next="原执行机完成退出对账后，由支持浏览器探索的 Runner 自动续派";
        } else if counts.0==0 && counts.1 {
            reason="计划未提供可执行检查项，尚未生成 Worker 委派".into();
            next="由原 Leader 补齐执行依据";
        }
        if lease.as_ref().is_some_and(|l|l.4.is_some()){
            reason.push_str("；已收计划，退出待核实");
        }
        item["submitted_at"] = json!(stamp);
    } else if hold {
        state = "已暂停";
        reason = "任务暂停中".into();
        next = "恢复后重新检查";
    } else if lease.is_none() && super::master_project_planning::missing_activity_list(&manifest) {
        state = "待补齐规划依据";
        reason = "旧委派缺少测试活动清单，无法生成计划，已停止重复领取".into();
        next = "按原任务补齐规划清单后续办";
        if details { item["available"] = json!(0); }
    } else if let Some((generation, node, at, until, loaded, accepted, stop)) = lease {
        if stop || until <= now && loaded.is_some() {
            state = "等待对账";
            reason = "尚未确认执行退出".into();
            next = "核实退出及执行效果";
        } else if until > now {
            state = if accepted.is_some() {
                "已承接"
            } else {
                "已领取"
            };
            reason = if accepted.is_some() {
                "已确认接收委派"
            } else if loaded.is_some() {
                "已加载清单"
            } else {
                "领取租约有效"
            }
            .into();
            next = "等待规划结果";
            if details {
                item["runner"] = json!(node);
            }
            item["generation"] = json!(generation);
            item["claimed_at"] = json!(at);
            item["accepted_at"] = json!(accepted);
        }
    }
    if let Some((action,raw))=db.query_row("SELECT decision,report FROM browser_assessments WHERE work_id=? ORDER BY generation DESC LIMIT 1",[work],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?))).optional()?{
        let report:Value=serde_json::from_str(&raw)?;
        if action=="report" {
            state="已结案";
            reason="只读探索已汇总，未覆盖写操作与跨角色权限".into();
            next="查看探索报告";
        }else{
            state="已评估";
            reason=if action=="retest" {"需要补测"}else{"缺少必要执行条件"}.into();
            next="核对补测范围与执行条件";
        }
        if details {item["browser_report"]=json!({"decision":report["decision"],"verified":report["verified"],
            "total":report["total"],"attempt":report["attempt"],"evidence_digest":report["evidence_digest"]});}
    }
    if hold {
        let effective:String=db.query_row("SELECT state FROM lifecycle_effective WHERE task_id=?",[task],|r|r.get(0))?;
        state=match effective.as_str(){"pausing"=>"正在暂停","suspended"=>"挂起中","cancelling"=>"正在取消","cancelled"=>"已取消","stopping"=>"正在停止",_=>"当前执行已停止"};
        reason=state.into();
        next=match effective.as_str(){"cancelled"=>"已结束","suspended"=>"恢复后重新选派","execution_stopped"=>"等待后续操作",_=>"等待退出对账"};
    }else if super::task_lifecycle::resume_pending(db,task)? && !item["claimed_at"].is_number(){
        state="等待中 · 恢复待分派";next="具备条件后自动继续";
    }
    item["state"] = json!(state);
    item["reason"] = json!(reason);
    item["next_step"] = json!(next);
    Ok(item)
}
pub(super) fn summary(
    db: &Connection,
    task: i64,
    case: Option<i64>,
    now: i64,
) -> Result<String, Error> {
    let v = fact(db, task, now, false)?;
    let mut s = if v["work_id"].is_null() {
        "尚无委派。".to_owned()
    } else {
        format!(
            "Tester Leader · {}。{}。{}。",
            v["state"].as_str().unwrap_or_default(),
            v["reason"].as_str().unwrap_or_default(),
            v["next_step"].as_str().unwrap_or_default()
        )
    };
    if case.is_some() {
        for m in materials(db, task, case, None, false, now)?.iter().rev().take(3) {
            s.push_str(&format!(
                "\n资料 {} · {} · {}。{}",
                m["receipt_id"],
                m["reading"].as_str().unwrap_or_default(),
                m["assessment"].as_str().unwrap_or_default(),
                m["plan"].as_str().unwrap_or_default()
            ));
        }
    }
    Ok(s)
}
impl Store {
    pub(crate) fn delegations(
        &self,
        actor: &AccountIdentity,
        space: Option<&str>,
        id: Option<i64>,
        now: i64,
    ) -> Result<Value, Error> {
        let db = self.db.unchecked_transaction()?;
        let mut q=db.prepare("SELECT task_id,workspace_id,delivery_project_id FROM task_scopes s WHERE (?1 IS NULL OR workspace_id=?1) AND (?2 IS NULL OR task_id=?2) AND (?2 IS NOT NULL OR EXISTS(SELECT 1 FROM master_planning_work w WHERE w.task_id=s.task_id AND w.state='ready')) ORDER BY task_id DESC")?;
        let mut items = vec![];
        let mut rows = q.query(params![space, id])?;
        while let Some(row) = rows.next()? {
            let task: i64 = row.get(0)?;
            let ws: String = row.get(1)?;
            let p: Option<String> = row.get(2)?;
            if let Err(e) = permit(
                &db,
                &actor.principal_id,
                "task.read",
                &ws,
                p.as_deref(),
                "task",
                &task.to_string(),
            ) {
                if id.is_some() {
                    return Err(e);
                }
                continue;
            }
            let ops = permit(
                &db,
                &actor.principal_id,
                "operations.read",
                &ws,
                p.as_deref(),
                "project",
                p.as_deref().unwrap_or(&ws),
            )
            .is_ok();
            let mut v = fact(&db, task, now, ops)?;
            if db.query_row(concat!("SELECT EXISTS(SELECT 1 FROM (",include_str!("browser_pending.sql"),") WHERE parent_id=?1 AND lease_expires_at>?2)"),rusqlite::params![task,now],|r|r.get::<_,bool>(0))? {
                v["reason"]=json!("Worker 正等待登录测试环境");
                v["next_step"]=json!("请在执行机上 Worker 打开的独立 Chrome 窗口使用只读测试账号登录，登录后自动继续，无需回复密码。");
            }
            v["materials"] = json!(materials(
                &db,
                task,
                None,
                if actor.superadministrator {
                    None
                } else {
                    Some(&actor.principal_id)
                },
                actor.superadministrator, now
            )?);
            items.push(v);
        }
        if id.is_some() && items.is_empty() {
            return Err(Error::NotFound);
        }
        Ok(json!({"items":items}))
    }
}
