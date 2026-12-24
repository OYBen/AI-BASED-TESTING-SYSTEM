use rusqlite::{Connection, OptionalExtension, Params, params};
use serde_json::{Value, json};

use super::{Store, workbench_scopes::RecordQuery, workspace_auth::require_workspace_permission};
use crate::{
    evidence::digest,
    human_api::{HumanAction, HumanPolicy},
    model::Error,
};

// Shared by the catalog and the overview so the latter never counts hidden tasks.
pub(super) const VISIBLE_TASK: &str = "
    (w.status='active' AND (s.delivery_project_id IS NULL OR EXISTS(
        SELECT 1 FROM workspace_projects p WHERE p.workspace_id=s.workspace_id
          AND p.id=s.delivery_project_id AND p.status='active'))
     AND EXISTS(SELECT 1 FROM effective_workspace_permissions g WHERE g.principal_id=?1
        AND g.active=1 AND g.workspace_id=s.workspace_id AND g.project_id IS s.delivery_project_id
        AND ((g.action='task.read' AND g.object_kind='task' AND g.object_id IN('*',CAST(t.id AS TEXT)))
          OR ((SELECT mode FROM workspace_role_authority WHERE singleton=1)='shadow' AND g.action='project.read' AND g.object_kind='project' AND s.delivery_project_id IS NOT NULL
              AND g.object_id IN('*',s.delivery_project_id)))))";

pub(super) const CURRENT_PLAN_ITEM_WAIT: &str = "
    JOIN leader_plans p ON p.task_id=i.task_id AND p.version=i.version AND p.status='accepted'
        AND p.version=(SELECT MAX(version) FROM leader_plans current WHERE current.task_id=i.task_id)
    WHERE i.item_wait_reason IS NOT NULL
      AND NOT EXISTS(SELECT 1 FROM plan_item_wait_releases released WHERE released.task_id=i.worker_task_id)";
    
pub(super) fn documents(db: &Connection, sql: &str, args: impl Params) -> Result<Vec<Value>, Error> {
    let mut stmt = db.prepare(sql)?;
    let mut rows = stmt.query(args)?;
    let mut values = Vec::new();
    while let Some(row) = rows.next()? {
        values.push(serde_json::from_str(&row.get::<_, String>(0)?)?);
    }
    Ok(values)
}

impl Store {
    pub(crate) fn workbench_summary(
        &self,
        token: &str,
        workspace: &str,
        day: Option<&str>,
        after: i64,
        now: i64,
    ) -> Result<Value, Error> {
        let actor = self.authenticate_workspace(token)?;
        let platform = self.workbench_platform_reader(token)?;
        let db = self.db.unchecked_transaction()?;
        let allowed: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM workspaces w WHERE w.id=?2 AND (?3 OR (
              w.status='active' AND (EXISTS(SELECT 1 FROM effective_workspace_permissions g
                WHERE g.workspace_id=w.id AND g.principal_id=?1 AND g.active=1 AND (
                  g.project_id IS NULL OR EXISTS(SELECT 1 FROM workspace_projects p
                    WHERE p.workspace_id=w.id AND p.id=g.project_id AND p.status='active')))
                OR EXISTS(SELECT 1 FROM effective_platform_view_grants b WHERE b.principal_id=?1)))))",
            params![actor,workspace,platform], |row| row.get(0),
        )?;
        if !allowed {
            return Err(Error::NotFound);
        }
        let cte = format!("WITH visible AS (
            SELECT t.id,t.objective,t.status,t.outcome,t.created_at,s.delivery_project_id AS project_id,
                   COALESCE(p.display_name,p.id) AS project_name,
                   (SELECT r.status FROM reviews r WHERE r.source_task_id=t.id ORDER BY r.id DESC LIMIT 1) AS review,
                   (SELECT COALESCE(r.reviewed_at,r.created_at) FROM reviews r WHERE r.source_task_id=t.id
                     ORDER BY r.id DESC LIMIT 1) AS review_at,
                   CASE WHEN t.status='stopped' THEN (
                     SELECT CASE WHEN c.desired='manual' THEN c.actor_id END
                     FROM task_control_decisions c WHERE c.task_id=t.id ORDER BY c.version DESC LIMIT 1
                   ) END AS assignee,
                   (SELECT l.created_at FROM leader_plans l WHERE l.task_id=t.id
                     AND l.version=(SELECT MAX(version) FROM leader_plans WHERE task_id=t.id)
                     AND l.status='needs_clarification' AND NOT EXISTS(
                         SELECT 1 FROM leader_plan_clarifications c WHERE c.task_id=l.task_id AND c.version=l.version)) AS clarification,
                   EXISTS(SELECT 1 FROM demand_delivery_decisions d WHERE d.task_id=t.id AND d.decision='archive'
                     AND d.plan_version=(SELECT MAX(version) FROM leader_plans WHERE task_id=t.id AND status='accepted')) AS demand_done,
                   (t.status='submitted' AND EXISTS(SELECT 1 FROM reviews r
                     WHERE r.auditor_task_id=t.id AND r.status<>'review_pending')) AS audit_done,
                   EXISTS(SELECT 1 FROM product_defects d
                     WHERE d.source_task_id=t.id AND d.status<>'closed' AND d.created_at<=?4) AS open_defect
              FROM tasks t JOIN task_scopes s ON s.task_id=t.id JOIN workspaces w ON w.id=s.workspace_id
              LEFT JOIN workspace_projects p ON p.workspace_id=s.workspace_id AND p.id=s.delivery_project_id
             WHERE w.id=?2 AND t.created_at<=?4 AND (?3 OR {VISIBLE_TASK})
          ), starts AS (
            SELECT a.id,a.task_id,a.status,MIN(e.at) AS at
              FROM visible v JOIN attempts a ON a.task_id=v.id
              JOIN events e ON e.attempt_id=a.id AND e.kind='running' AND e.at<=?4
             GROUP BY a.id
          )");
        let (today, first): (String,String) = db.query_row(
            "SELECT date(?1,'unixepoch','+8 hours'),
                    date(?1,'unixepoch','+8 hours','-6 days','weekday 1','-77 days')",
            [now], |row| Ok((row.get(0)?,row.get(1)?)),
        )?;
        if let Some(day) = day {
            if day.len() != 10 || !(first.as_str()..=today.as_str()).contains(&day)
                || db.query_row("SELECT date(?1,'+0 days') IS ?1", [day], |row| row.get::<_,i64>(0))? == 0
            {
                return Err(Error::BadRequest("execution day is outside the overview"));
            }
            let args = params![actor,workspace,platform,now,day,after.max(0)];
            let mut rows = documents(&db, &format!("{cte}
                SELECT json_object('id',s.id,'task_id',s.task_id,'objective',v.objective,'at',s.at,'status',s.status)
                FROM starts s JOIN visible v ON v.id=s.task_id
                WHERE date(s.at,'unixepoch','+8 hours')=?5 AND s.id>?6 ORDER BY s.id LIMIT 51"), args)?;
            let next = (rows.len()>50).then(|| rows[49]["id"].clone());
            rows.truncate(50);
            return Ok(json!({"day":day,"rows":rows,"next_after":next}));
        }
        let counts = documents(&db, &format!("{cte}
            SELECT json_object('tasks',(SELECT COUNT(*) FROM visible),'executions',(SELECT COUNT(*) FROM starts),
               'scripts',NULL,'defects',(SELECT COUNT(*) FROM product_defects d
                  JOIN visible v ON v.id=d.source_task_id WHERE d.created_at<=?4))"),
            params![actor,workspace,platform,now])?.remove(0);
        let days = documents(&db, &format!("{cte}
            SELECT json_object('day',date(at,'unixepoch','+8 hours'),'count',COUNT(*))
            FROM starts WHERE date(at,'unixepoch','+8 hours')>=?5 GROUP BY date(at,'unixepoch','+8 hours')"),
            params![actor,workspace,platform,now,first])?;
        let progress = documents(&db, &format!("{cte}
            SELECT json_object('project_id',project_id,'project_name',project_name,'total',COUNT(*),
            'completed',SUM(review IS 'archived' OR demand_done OR audit_done),
            'blocked',SUM(NOT (review IS 'archived' OR demand_done OR audit_done) AND (status IN ('blocked','stop_pending','stopped') OR review IS 'rework_requested')),
            'active',SUM(NOT (review IS 'archived' OR demand_done OR audit_done) AND status NOT IN ('received','ready','blocked','stop_pending','stopped') AND review IS NOT 'rework_requested'))
            FROM visible GROUP BY project_id,project_name ORDER BY project_id IS NULL,project_id"),
            params![actor,workspace,platform,now])?;
        let browser_pending=include_str!("browser_pending.sql");
        let mut todos = documents(&db, &format!("{cte}, current_reviews AS (
              SELECT r.* FROM visible v JOIN reviews r ON r.id=(
                SELECT latest.id FROM reviews latest WHERE latest.source_task_id=v.id ORDER BY latest.id DESC LIMIT 1)
            ), candidates AS (
              SELECT v.id,r.status AS state,
                     CASE WHEN r.status<>'rework_requested' THEN r.status
                          WHEN r.decision='request_rework' THEN 'audit_returned' ELSE 'acceptance_returned' END AS reason,
                     CASE r.status
                       WHEN 'review_pending' THEN r.created_at
                       WHEN 'awaiting_acceptance' THEN r.reviewed_at
                       WHEN 'rework_requested' THEN COALESCE(
                         (SELECT MAX(e.at) FROM events e WHERE e.task_id=v.id AND e.attempt_id=r.source_attempt_id
                          AND e.kind IN ('rework_requested','report_acceptance_returned','demand_review_returned') AND e.at<=?4),
                         CASE WHEN r.decision='request_rework' THEN r.reviewed_at END)
                     END AS since,
                     CASE r.status WHEN 'review_pending' THEN 'auditor' WHEN 'awaiting_acceptance' THEN 'acceptor'
                       ELSE 'worker' END AS responsible
                FROM visible v JOIN current_reviews r ON r.source_task_id=v.id
               WHERE r.status IN ('review_pending','awaiting_acceptance','rework_requested')
              UNION ALL
              SELECT v.id,'waiting_plan_item',i.item_wait_reason,
                     (SELECT MIN(e.at) FROM events e WHERE e.task_id=v.id AND e.kind='leader_plan_work_waiting' AND e.at<=?4),
                     'leader'
                FROM visible v JOIN leader_plan_items i ON i.worker_task_id=v.id
                {CURRENT_PLAN_ITEM_WAIT} AND v.status='received' 
              UNION ALL
              SELECT v.id,'login_required','login_required',b.since,'requester'
              FROM visible v JOIN ({browser_pending}) b ON b.parent_id=v.id WHERE b.lease_expires_at>?4
              UNION ALL
              SELECT v.id,'needs_clarification','needs_clarification',v.clarification,'requester'
                FROM visible v WHERE v.clarification IS NOT NULL AND NOT v.demand_done
              UNION ALL
              SELECT v.id,
                     CASE WHEN ra.state='interrupted' THEN 'assist_interrupted'
                          WHEN ra.kind='login' THEN 'login_required'
                          WHEN ra.kind='material' THEN 'assist_material'
                          ELSE 'assist_decision' END,
                     CASE WHEN ra.state='interrupted' THEN 'assist_interrupted'
                          WHEN ra.kind='login' THEN 'login_required'
                          WHEN ra.kind='material' THEN 'assist_material'
                          ELSE 'assist_decision' END,
                     ra.updated_at,
                     'requester'
                FROM visible v
                JOIN runtime_assist_requests ra ON ra.task_id=v.id
                LEFT JOIN task_effective_projection p ON p.task_id=v.id
               WHERE ra.state IN ('pending','in_progress','verifying','interrupted')
                 AND COALESCE(p.effective_status, v.status) NOT IN ('completed','cancelled','closed','failed','suspended')
              UNION ALL
              SELECT v.id,
                     a.rule_code,
                     a.rule_code,
                     a.opened_at,
                     CASE a.rule_code
                       WHEN 'stalled_draining_exit' THEN 'leader'
                       WHEN 'stalled_in_progress' THEN 'leader'
                       ELSE 'requester' END
                FROM visible v
                JOIN external_inspector_alerts a ON a.task_id=v.id
               WHERE a.workspace_id=?2
                 AND a.state='open'
                 AND a.rule_code IN ('stalled_draining_exit','stalled_in_progress','leader_slot_starvation','repeated_no_progress')
            ), ranked AS (
              SELECT *,ROW_NUMBER() OVER(PARTITION BY id ORDER BY since DESC,state) AS priority FROM candidates
            )
            SELECT json_object('id',v.id,'display_code',COALESCE(ep.task_display_code,'TSK-'||v.id),
              'objective',v.objective,'project_name',v.project_name,
              'assignee',v.assignee,'responsible',r.responsible,'state',r.state,'reason',r.reason,
              'at',CASE WHEN r.since<=?4 THEN r.since END)
              FROM ranked r JOIN visible v ON v.id=r.id
              LEFT JOIN task_effective_projection ep ON ep.task_id=v.id
             WHERE r.priority=1 ORDER BY r.since IS NULL,r.since DESC,v.id DESC LIMIT 6"),
            params![actor,workspace,platform,now])?;
        let fixture_todos=super::runtime_fixture::todos(&db,&actor,workspace,now)?;
        let runtime_authorization_todo_count=fixture_todos.len();
        todos.splice(0..0,fixture_todos);
        let risks = documents(&db, &format!("{cte}
            SELECT json_object('id',id,'objective',objective,'project_name',project_name,'assignee',assignee,
              'state',CASE WHEN open_defect THEN 'open_defect' WHEN review='rework_requested' THEN review
                           WHEN status IN ('blocked','stop_pending','stopped') THEN status ELSE outcome END)
            FROM visible WHERE open_defect OR (review IS NOT 'archived' AND NOT demand_done AND NOT audit_done
              AND (review='rework_requested' OR status IN ('blocked','stop_pending','stopped') OR outcome IN ('failed','inconclusive')))
            ORDER BY id DESC LIMIT 6"),
            params![actor,workspace,platform,now])?;
        let (exceptions, can_view_records) =
            self.workbench_summary_exceptions(&actor, workspace, platform)?;
        let pending_intake_count: i64 = db.query_row(
            "SELECT COUNT(*) FROM master_cases c
             JOIN master_intakes i USING(intake_key)
             WHERE i.workspace_id=?1
               AND (i.principal_id=?2 OR ?3)
               AND NOT EXISTS(SELECT 1 FROM checklist_case_tasks cct WHERE cct.case_id=c.id)",
            params![workspace, actor, platform],
            |row| row.get(0),
        )?;
        Ok(json!({"workspace_id":workspace,"as_of":now,"today":today,"first":first,"counts":counts,
            "days":days,"progress":progress,"runtime_authorization_todo_count":runtime_authorization_todo_count,"todos":todos,"risks":risks,"exceptions":exceptions,
            "can_view_records":can_view_records,"pending_intake_count":pending_intake_count}))
    }

    fn workbench_summary_exceptions(
        &self,
        actor: &str,
        workspace: &str,
        platform_superadmin: bool,
    ) -> Result<(Vec<Value>, bool), Error> {
        let allowed: bool = platform_superadmin || self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM effective_platform_view_grants WHERE principal_id=?1
                AND action IN ('operations.read','integration.read'))
              OR EXISTS(SELECT 1 FROM effective_workspace_permissions WHERE principal_id=?1 AND workspace_id=?2
                AND active=1 AND action IN ('operations.read','integration.read')
                AND ((project_id IS NULL AND object_kind='workspace' AND object_id IN(?2,'*'))
                OR (object_kind='project' AND object_id IN(project_id,'*') AND EXISTS(
                  SELECT 1 FROM workspace_projects p WHERE p.workspace_id=?2
                  AND p.id=effective_workspace_permissions.project_id AND p.status='active'))))",
            params![actor,workspace], |row| row.get(0))?;
        let mut exceptions = Vec::new();
        if allowed {
            for operations in [true,false] {
                let view = self.workbench_records(
                    actor,
                    platform_superadmin,
                    operations,
                    RecordQuery::summary_exceptions(workspace),
                )?;
                if let Some(records) = view["records"].as_array() {
                    exceptions.extend(records.iter().take(6).map(|record| {
                        let mut record=record.clone();
                        record["surface"]=json!(if operations {"operations"} else {"delivery"});
                        record
                    }));
                }
            }
        }
        // OV-01: Merge open External Inspector alerts (workspace-level or visible task-level) into overview exceptions.
        let alert_sql = format!(
            "SELECT json_object(
                'source','external_inspector',
                'surface','external_inspector',
                'key',a.id,
                'task_id',a.task_id,
                'task_display_code',p.task_display_code,
                'rule_code',a.rule_code,
                'severity',a.severity,
                'title',a.title,
                'status',a.rule_code,
                'kind',a.rule_code,
                'recommended_action',a.recommended_action,
                'at',a.updated_at
             )
             FROM external_inspector_alerts a
             LEFT JOIN task_effective_projection p ON p.task_id=a.task_id
             WHERE a.workspace_id=?2 AND a.state='open'
               AND ((a.task_id IS NULL AND ?4)
                 OR (a.task_id IS NOT NULL AND (?3 OR EXISTS(
                     SELECT 1 FROM tasks t
                     JOIN task_scopes s ON s.task_id=t.id
                     JOIN workspaces w ON w.id=s.workspace_id
                     WHERE t.id=a.task_id AND {VISIBLE_TASK}
                 ))))
             ORDER BY CASE a.severity WHEN 'critical' THEN 0 WHEN 'warning' THEN 1 ELSE 2 END, a.updated_at DESC
             LIMIT 6"
        );
        if let Ok(alert_rows) = documents(&self.db, &alert_sql, params![actor, workspace, platform_superadmin, allowed]) {
            exceptions.extend(alert_rows);
        }
        exceptions.sort_by_key(|record| {
            let sev = match record["severity"].as_str() {
                Some("critical") => 0,
                Some("warning") => 1,
                _ => 2,
            };
            (sev, std::cmp::Reverse(record["at"].as_i64()))
        });
        exceptions.truncate(6);
        let can_view_records = allowed || !exceptions.is_empty();
        Ok((exceptions, can_view_records))
    }

    pub(super) fn workbench_task_lifecycle(
        &self,
        db: &Connection,
        task: &mut Value,
        workspace_actor: Option<&str>,
    ) -> Result<(), Error> {
        let Some(id) = task["id"].as_i64() else {
            return Ok(());
        };
        let now = crate::unix_seconds()?;
        let objective = task["objective"].as_str().unwrap_or("").to_owned();
        let raw_assignee = task["assignee"].as_str().map(str::to_owned);
        if let Ok(projection) = super::object_projection::project_task_summary(
            db,
            id,
            &objective,
            raw_assignee.as_deref(),
            now,
        ) && let Some(map) = projection.as_object()
            && let Some(target) = task.as_object_mut()
        {
            for (k, v) in map {
                target.insert(k.clone(), v.clone());
            }
        }
        task["agent_assignment"] = super::task_agent_assignment::project(db, id, now)?;
        if let Some(actor)=workspace_actor{
            let control=super::task_lifecycle::projection(db,actor,id,now)?;
            if !control.is_null(){
                task["task_control"]=json!({"state":control["state"],"resume_pending":control["resume_pending"],"allowed_actions":control["allowed_actions"]});
                if control["state"]!="active" || control["resume_pending"]==true{
                    task["lifecycle"]=if control["resume_pending"]==true{json!("resume_pending")}else{control["state"].clone()};
                    return Ok(());
                }
            }
        }
        if let Some(result)=super::master_case_planning::summary(db,id)?{
            task["lifecycle"]=json!("case_completed");
            task["execution_summary"]=result;
            return Ok(());
        }
        if task["status"]=="received" && task["role_id"]=="test-leader" {
            let phase: Option<String> = db.query_row(
                "SELECT CASE WHEN EXISTS(SELECT 1 FROM team_owners WHERE task_id=w.task_id)
                 THEN CASE WHEN EXISTS(SELECT 1 FROM master_case_activity_workers a JOIN tasks t ON a.task_id=t.id WHERE a.work_id=w.id AND t.status='running' AND EXISTS(SELECT 1 FROM attempts e WHERE e.task_id=t.id AND e.status='running' AND e.lease_expires_at>unixepoch())) THEN 'worker_running'
                 WHEN EXISTS(SELECT 1 FROM master_case_activity_workers a JOIN tasks t ON t.id=a.task_id WHERE a.work_id=w.id AND t.status IN ('ready','claimed','loaded')) THEN 'worker_issued'
                 WHEN EXISTS(SELECT 1 FROM master_case_activity_workers a JOIN tasks t ON t.id=a.task_id WHERE a.work_id=w.id AND t.status='submitted') THEN 'worker_submitted'
                 WHEN EXISTS(SELECT 1 FROM master_case_activity_workers WHERE work_id=w.id) THEN 'worker_issued'
                 WHEN EXISTS(SELECT 1 FROM master_planning_results WHERE work_id=w.id) THEN 'leader_planned'
                 ELSE 'leader_accepted' END
                 WHEN EXISTS(SELECT 1 FROM master_planning_unreconciled_leases WHERE work_id=w.id AND accepted_at IS NULL AND expires_at>unixepoch()) THEN 'leader_claimed'
                 ELSE 'leader_wait' END FROM master_planning_work w JOIN task_scopes s ON s.task_id=w.task_id AND s.scope_version=w.scope_version WHERE w.task_id=? AND w.state='ready' ORDER BY w.id DESC LIMIT 1",
                 [id],|r|r.get(0)).optional()?;
            if let Some(p)=phase {
                task["leader_phase"]=json!(p);
                if p=="worker_submitted" {
                    let browser:Option<String>=db.query_row(
                        "SELECT json_extract(e.checkpoint,'$.browser_observation') FROM master_case_activity_workers a
                         JOIN master_planning_work w ON w.id=a.work_id JOIN attempts e ON e.task_id=a.task_id
                         WHERE w.task_id=? AND e.status='submitted' AND e.outcome='inconclusive'
                         AND json_extract(e.checkpoint,'$.execution_kind') IN ('browser_exploration','agent_exec_v1')
                         AND w.id=(SELECT max(id) FROM master_planning_work WHERE task_id=?1 AND state='ready')
                         ORDER BY e.id DESC LIMIT 1",[id],|r|r.get(0)).optional()?.flatten();
                    if let Some(reason)=browser {
                        task["leader_phase"]=json!(match reason.as_str(){"login_required"=>"browser_login",
                            "read_only_partial"|"task_list_not_visible"=>"browser_partial",_=>"browser_failed"});
                    }
                }
                if !matches!(p.as_str(),"leader_wait"|"leader_claimed") {
                    task["lifecycle"]=json!(match p.as_str(){"worker_running"=>"running","worker_submitted"=>"execution_submitted",_=>"leader_accepted"});
                }
            }
        }
        let review: Option<(i64, String, bool, bool)> = db
            .query_row(
                "SELECT r.id,r.status,r.source_task_id=?1,a.status='submitted' FROM reviews r
             JOIN tasks a ON a.id=r.auditor_task_id
             WHERE r.source_task_id=?1 OR r.auditor_task_id=?1 ORDER BY r.id DESC LIMIT 1",
                [id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .optional()?;
        if let Some((review_id, status, source, auditor_submitted)) = review {
            if source {
                task["lifecycle"] = json!(status);
                if let (Some(actor), Some(workspace)) =
                    (workspace_actor, task["workspace_id"].as_str())
                {
                    let project = task["project_id"].as_str();
                    let permission = match status.as_str() {
                        "awaiting_acceptance" => Some(("task.accept", "待验收")),
                        "review_pending" if auditor_submitted => {
                            Some(("task.review.decide", "待登记审核结论"))
                        }
                        _ => None,
                    };
                    if let Some((action, label)) = permission {
                        if require_workspace_permission(
                            db,
                            actor,
                            action,
                            workspace,
                            project,
                            "task",
                            &id.to_string(),
                        )
                        .is_ok()
                        {
                            task["todo_label"] = json!(label);
                            task["review_id"] = json!(review_id);
                        }
                    }
                }
            } else if task["status"] == "submitted" && status != "review_pending" {
                task["lifecycle"] = json!("audit_recorded");
            }
        } else if task["role_id"] == "test-leader" {
            if let Some(progress) = super::projects::master_progress(db,id)? {
                if progress["report_archived"] == true { task["lifecycle"] = json!("done"); task["leader_phase"]=Value::Null; }
                return Ok(());
            }
            let archived: bool = db.query_row(
                "SELECT EXISTS(SELECT 1 FROM demand_delivery_decisions d
                 WHERE task_id=?1 AND decision='archive' AND plan_version=(
                   SELECT MAX(version) FROM leader_plans WHERE task_id=?1 AND status='accepted'))",
                [id],
                |row| row.get(0),
            )?;
            if archived {
                task["lifecycle"] = json!("done");
            }
        } else if task["role_id"] == "test-worker" && task["status"] == "submitted" {
            if let (Some(actor), Some(workspace)) = (workspace_actor, task["workspace_id"].as_str())
            {
                if require_workspace_permission(
                    db,
                    actor,
                    "task.review.create",
                    workspace,
                    task["project_id"].as_str(),
                    "task",
                    &id.to_string(),
                )
                .is_ok()
                {
                    task["todo_label"] = json!("待发起独立审核");
                }
            }
        }
        Ok(())
    }

    pub(crate) fn workbench_overview(
        &mut self,
        token: &str,
        policy: &HumanPolicy,
        task_id: Option<i64>,
        after: i64,
        now: i64,
        workspace_enabled: bool,
        workspace_id: Option<&str>,
        project_id: Option<&str>,
        unmapped: bool,
        query: Option<&str>,
        created_order: Option<(bool, Option<i64>)>,
        page_limit: Option<usize>,
    ) -> Result<Value, Error> {
        let limit = page_limit.unwrap_or(50).clamp(1, 100);
        if let Some((_, cursor_time)) = created_order
            && (!workspace_enabled || workspace_id.is_none() || unmapped || after < 0
                || (after > 0) != cursor_time.is_some())
        {
            return Err(Error::BadRequest("invalid workspace task creation cursor"));
        }
        let search = query.map(str::trim).filter(|value| !value.is_empty());
        if let Some(value) = search
            && (workspace_id.is_none()
                || unmapped
                || value.chars().count() > 160
                || value.chars().any(char::is_control))
        {
            return Err(Error::BadRequest("invalid workspace task search"));
        }
        if workspace_enabled {
            match self.authenticate_workspace(token) {
                Ok(actor) => {
                    let mut overview = self.workspace_overview(
                        &actor,
                        after,
                        now,
                        workspace_id,
                        project_id,
                        self.workbench_platform_reader(token)?,
                        unmapped,
                        search,
                        created_order,
                        limit,
                    )?;
                    if let Some(secret) = token.strip_prefix(super::workbench_accounts::INTERNAL_SESSION_PREFIX)
                        && let Ok(account) = super::workbench_accounts::identify_session(&self.db, secret, now)
                        && account.principal_id == actor && !account.password_change_required
                        && let Some(projects) = overview["projects"].as_array_mut()
                    {
                        for project in projects {
                            let allowed = match (project["workspace_id"].as_str(), project["id"].as_str()) {
                                (Some(space), Some(id)) => super::workbench_scopes::can_manage_project_scope(
                                    &self.db, &account, space, Some(id)),
                                _ => false,
                            };
                            project["can_edit_profile"] = json!(allowed);
                        }
                    }
                    return Ok(overview);
                }
                Err(Error::Unauthorized) => (),
                Err(error) => return Err(error),
            }
        }
        if search.is_some() {
            return Err(Error::Forbidden(
                "workspace account required for task search",
            ));
        }
        let anchor = match task_id {
            Some(task) => task,
            None => self
                .db
                .query_row(
                    "SELECT t.id FROM human_credentials h JOIN tasks t ON t.project_id=h.project_id
                 WHERE h.token_sha256=?1 AND h.revoked_at IS NULL ORDER BY t.id LIMIT 1",
                    [digest(token.as_bytes())],
                    |r| r.get(0),
                )
                .optional()?
                .ok_or(Error::Unauthorized)?,
        };
        let actor = self.authorize_human_task(anchor, token, policy, HumanAction::AuditRead)?;
        if actor.is_fixture() {
            return Err(Error::Unauthorized);
        }
        let project = self.get(anchor)?.project_id;
        let mut tasks = documents(&self.db, "
            SELECT json_object('id', t.id, 'project_id', t.project_id, 'objective', t.objective,
                'status', t.status, 'role_id', t.role_id, 'source', t.source,
                'assignee', CASE WHEN t.status='stopped' THEN (
                  SELECT CASE WHEN c.desired='manual' THEN c.actor_id END FROM task_control_decisions c
                  WHERE c.task_id=t.id ORDER BY c.version DESC LIMIT 1
                ) END,
                'question', CASE WHEN ?3 THEN (
                    SELECT question FROM leader_plans p WHERE p.task_id=t.id
                    AND p.status='needs_clarification'
                    AND p.version=(SELECT MAX(version) FROM leader_plans WHERE task_id=t.id)
                    AND NOT EXISTS (SELECT 1 FROM leader_plan_clarifications
                       WHERE task_id=t.id AND version=p.version)
                ) END, 'review_id', CASE WHEN ?4 THEN (
                    SELECT id FROM reviews WHERE source_task_id=t.id AND status='awaiting_acceptance' LIMIT 1
                ) END)
            FROM tasks t WHERE t.project_id=?1 AND t.id>?2
            AND t.source NOT IN ('leader-plan', 'leader-planning') ORDER BY t.id LIMIT 51",
            params![project, after, actor.role()=="leader", actor.role()=="acceptor"])?;
        for task in &mut tasks {
            self.workbench_task_lifecycle(&self.db, task, None)?;
        }
        if actor.role() == "acceptor" {
            for task in &mut tasks {
                if task["role_id"] != "test-leader" {
                    continue;
                }
                let Some(id) = task["id"].as_i64() else {
                    continue;
                };
                match self.demand_progress(id) {
                    Ok(progress) if progress.can_archive => {
                        task["todo"] = json!("group_acceptance")
                    }
                    Ok(_) | Err(Error::NotFound) => (),
                    Err(error) => return Err(error),
                }
            }
        }
        Ok(overview_page(
            json!({
                "actor": actor.actor_id(), "role": actor.role(), "mode": "project",
                "projects": [{"id": project}], "grants": [], "permissions": [], "publications": [],
            }),
            tasks,
            50,
        ))
    }

    pub(super) fn workspace_overview(
        &self,
        actor: &str,
        after: i64,
        now: i64,
        workspace_id: Option<&str>,
        project_id: Option<&str>,
        platform_reader: bool,
        unmapped: bool,
        search: Option<&str>,
        created_order: Option<(bool, Option<i64>)>,
        limit: usize,
    ) -> Result<Value, Error> {
        if unmapped && !platform_reader {
            return Err(Error::Forbidden("platform catalog read required"));
        }
        let tx = self.db.unchecked_transaction()?;
        let search_id = match search {
            Some(value) => super::object_projection::resolve_task_search_ref(&tx, value)?,
            None => None,
        };
        let workspaces=documents(&tx,"SELECT json_object('id',w.id,'name',COALESCE(w.display_name,w.id),'status',w.status)
            FROM workspaces w WHERE ?2 OR (w.status='active' AND (EXISTS(SELECT 1 FROM effective_workspace_permissions g
            WHERE g.workspace_id=w.id AND g.principal_id=?1 AND g.active=1 AND (g.project_id IS NULL OR EXISTS(
             SELECT 1 FROM workspace_projects p WHERE p.workspace_id=w.id AND p.id=g.project_id AND p.status='active')))
            OR EXISTS(SELECT 1 FROM effective_platform_view_grants p WHERE p.principal_id=?1)))
            ORDER BY (w.status<>'active'),w.id",params![actor,platform_reader])?;
        let unmapped_count: i64 = if platform_reader {
            tx.query_row("SELECT COUNT(*) FROM tasks t WHERE NOT EXISTS(SELECT 1 FROM task_scopes s WHERE s.task_id=t.id)",
                [], |row| row.get(0))?
        } else {
            0
        };
        let platform_views: Vec<String> = if platform_reader {
            vec!["integration.read".into(), "operations.read".into()]
        } else {
            let mut q=tx.prepare("SELECT action FROM effective_platform_view_grants WHERE principal_id=?1 ORDER BY action")?;
            q.query_map([actor], |r| r.get(0))?
                .collect::<Result<Vec<_>, _>>()?
        };
        let record_projects = documents(&tx, "
            SELECT json_object('workspace_id',p.workspace_id,'id',p.id,'name',COALESCE(p.display_name,p.id),
                'workspace_name',COALESCE(w.display_name,w.id),'action',a.action)
              FROM workspace_projects p JOIN workspaces w ON w.id=p.workspace_id AND w.status='active'
              CROSS JOIN (SELECT 'operations.read' AS action UNION ALL SELECT 'integration.read') a
             WHERE p.status='active' AND (?2 OR EXISTS(SELECT 1 FROM effective_platform_view_grants b
                WHERE b.principal_id=?1 AND b.action=a.action) OR EXISTS(SELECT 1 FROM effective_workspace_permissions g
                WHERE g.principal_id=?1 AND g.action=a.action AND g.active=1 AND g.workspace_id=w.id
                    AND ((g.project_id IS NULL AND g.object_kind='workspace' AND g.object_id IN(w.id,'*'))
                    OR (g.project_id=p.id AND g.object_kind='project' AND g.object_id IN(p.id,'*')))))
            ORDER BY p.workspace_id,p.id", params![actor,platform_reader])?;
        let permissions = documents(&tx, "
            SELECT json_object('workspace_id',g.workspace_id,'project_id',g.project_id,
                'action',g.action,'object_kind',g.object_kind,'object_id',g.object_id,'granted_at',g.granted_at)
            FROM effective_workspace_permissions g JOIN workspaces w ON w.id=g.workspace_id AND w.status='active'
            WHERE g.principal_id=?1 AND g.active=1 AND (g.project_id IS NULL OR EXISTS (
              SELECT 1 FROM workspace_projects p WHERE p.workspace_id=g.workspace_id
              AND p.id=g.project_id AND p.status='active')) ORDER BY g.workspace_id,g.project_id,g.action,g.id",
            [actor])?;
        let mut projects = documents(&tx, "
            SELECT json_object('workspace_id',p.workspace_id,'id',p.id,'type',p.delivery_type,
                'policy_version',p.policy_version,'name',COALESCE(p.display_name,p.id),'status',p.status,
                'description',p.description)
            FROM workspace_projects p JOIN workspaces w ON w.id=p.workspace_id
            WHERE (?2 IS NULL OR p.workspace_id=?2) AND (?3 OR (w.status='active' AND p.status='active'
              AND EXISTS(SELECT 1 FROM effective_workspace_permissions g
                WHERE g.principal_id=?1 AND g.active=1 AND g.workspace_id=p.workspace_id
                  AND g.project_id=p.id AND ((?4 AND g.action='project.read') OR
                  (NOT ?4 AND g.action NOT IN ('operations.read','integration.read'))))))
            ORDER BY (p.status<>'active'),p.workspace_id,p.id", params![actor,workspace_id,platform_reader,super::workspace_memberships::is_authoritative(&tx)?])?;
        for project in &mut projects {
            let (Some(workspace), Some(id)) = (
                project["workspace_id"].as_str().map(str::to_owned),
                project["id"].as_str().map(str::to_owned),
            ) else {
                continue;
            };
            if require_workspace_permission(
                &tx,
                actor,
                "report.read",
                &workspace,
                Some(&id),
                "project",
                &id,
            )
            .is_ok()
            {
                let version = tx.query_row("SELECT MAX(version) FROM workspace_project_reports WHERE workspace_id=?1 AND project_id=?2",
                    params![workspace,id], |r| r.get::<_, Option<i64>>(0))?;
                project["report_version"] = json!(version);
            }
            if self.workspace_product_session
                && require_workspace_permission(
                    &tx,
                    actor,
                    "asset.catalog.read",
                    &workspace,
                    Some(&id),
                    "project",
                    &id,
                )
                .is_ok()
            {
                let catalog: Option<String> = tx
                    .query_row(
                        "SELECT m.legacy_project_id FROM workspace_legacy_projects m
                     JOIN asset_catalog_projects a ON a.project_id=m.legacy_project_id
                     WHERE m.workspace_id=?1 AND m.delivery_project_id=?2",
                        params![workspace, id],
                        |r| r.get(0),
                    )
                    .optional()?;
                project["catalog_project"] = json!(catalog);
                for (action, key) in [
                    ("asset.catalog.verify", "catalog_verify"),
                    ("asset.catalog.select", "catalog_select"),
                ] {
                    project[key] = json!(
                        require_workspace_permission(
                            &tx,
                            actor,
                            action,
                            &workspace,
                            Some(&id),
                            "project",
                            &id
                        )
                        .is_ok()
                    );
                }
            }
        }
        let direction = created_order.map(|(ascending, _)| if ascending { 1 } else { -1 }).unwrap_or(0);
        let cursor_time = created_order.and_then(|(_, cursor)| cursor);
        let fetch_limit = (limit + 1) as i64;
        let total_count: i64 = if unmapped {
            unmapped_count
        } else {
            tx.query_row(
                &format!(
                    "SELECT COUNT(*) FROM tasks t JOIN task_scopes s ON s.task_id=t.id
                     JOIN workspaces w ON w.id=s.workspace_id
                     WHERE (?2 IS NULL OR s.workspace_id=?2) AND (?3 IS NULL OR s.delivery_project_id=?3)
                     AND (?5 IS NOT NULL OR NOT EXISTS(SELECT 1 FROM task_lifecycle_exclusive_children ec WHERE ec.child_task_id=t.id))
                     AND (?5 IS NULL OR (?6 IS NOT NULL AND t.id=?6)
                         OR (?6 IS NULL AND instr(lower(t.objective),lower(?5))>0))
                     AND (?4 OR {VISIBLE_TASK})"
                ),
                params![actor, workspace_id, project_id, platform_reader, search, search_id],
                |row| row.get(0),
            )?
        };
        let mut tasks = if unmapped {
            documents(&tx, "SELECT json_object('id',t.id,'objective',t.objective,'status',t.status,'role_id',t.role_id,
                'legacy_project_id',t.project_id,'attribution_pending',1)
                FROM tasks t WHERE t.id>?1 AND NOT EXISTS(SELECT 1 FROM task_scopes s WHERE s.task_id=t.id)
                ORDER BY t.id LIMIT ?2", params![after, fetch_limit])?
        } else {
            documents(&tx, &format!("
            SELECT json_object('id',t.id,'workspace_id',s.workspace_id,'project_id',s.delivery_project_id,
                'scope_version',s.scope_version,'objective',t.objective,'status',t.status,'role_id',t.role_id,
                'created_at',t.created_at,'assignee', CASE WHEN t.status='stopped' THEN (
                  SELECT c.actor_id FROM task_control_decisions c
                  JOIN attempts a ON a.id=c.attempt_id
                  JOIN attempt_delivery_scopes f ON f.attempt_id=a.id
                  WHERE c.task_id=t.id AND c.desired='manual' AND a.status='stopped'
                    AND f.scope_version=s.scope_version
                    AND a.generation=(SELECT max(generation) FROM attempts WHERE task_id=t.id)
                    AND c.version=(SELECT max(version) FROM task_control_decisions WHERE task_id=t.id)
                ) END)
            FROM tasks t JOIN task_scopes s ON s.task_id=t.id
            JOIN workspaces w ON w.id=s.workspace_id
            WHERE ((?8=0 AND t.id>?2) OR (?8<>0 AND (?2=0
                OR (?8=1 AND (t.created_at,t.id)>(?9,?2))
                OR (?8=-1 AND (t.created_at,t.id)<(?9,?2)))))
            AND (?3 IS NULL OR s.workspace_id=?3) AND (?4 IS NULL OR s.delivery_project_id=?4)
            AND (?6 IS NOT NULL OR NOT EXISTS(SELECT 1 FROM task_lifecycle_exclusive_children ec WHERE ec.child_task_id=t.id))
            AND (?6 IS NULL OR (?7 IS NOT NULL AND t.id=?7)
                OR (?7 IS NULL AND instr(lower(t.objective),lower(?6))>0))
            AND (?5 OR {VISIBLE_TASK})
            ORDER BY CASE WHEN ?8=1 THEN t.created_at END ASC,
                     CASE WHEN ?8=-1 THEN t.created_at END DESC,
                     CASE WHEN ?8=-1 THEN t.id END DESC, t.id ASC LIMIT ?10"),
                params![actor,after,workspace_id,project_id,platform_reader,search,search_id,direction,cursor_time,fetch_limit])?
        };
        for task in &mut tasks {
            self.workbench_task_lifecycle(&tx, task, Some(actor))?;
        }
        let grants = documents(&tx, "
            SELECT json_object('id',g.id,'client_id',g.client_id,'workspace_id',g.workspace_id,
                'project_id',g.project_id,'expires_at',g.expires_at,'version',g.version,'revoked_at',g.revoked_at,
                'client_name',c.name,'purpose',s.purpose,'last_used_at',s.last_used_at,
                'pending_change',(SELECT json(request) FROM workspace_mcp_change_requests d WHERE d.grant_id=g.id AND d.version=g.version),
                'objects',(SELECT json_group_array(json_object('action',a.action,'kind',a.object_kind,'object',a.object_id,
                    'lost_at',a.lost_at,'loss_reason',a.loss_reason,'sources',(SELECT json_group_array(DISTINCT p.role_name) FROM workspace_role_permissions p
                       WHERE p.principal_id=g.principal_id AND p.workspace_id=g.workspace_id AND p.project_id IS g.project_id
                         AND p.action=a.action AND p.object_kind=a.object_kind AND p.object_id IN ('*',a.object_id))))
                   FROM workspace_mcp_approved_objects a WHERE a.grant_id=g.id),
                'history',(SELECT json_group_array(json_object('event',event,'at',at,'actor',principal_id,'reason',reason,
                      'action',tool_action,'object',object_id))
                   FROM (SELECT event,at,principal_id,reason,NULL AS tool_action,NULL AS object_id FROM workspace_role_history WHERE subject=g.id
                         UNION ALL SELECT action,at,principal_id,reason,NULL,NULL FROM workspace_authorization_audit
                           WHERE grant_id=g.id AND action IN ('delegation.revoke','delegation.restrict')
                         UNION ALL SELECT 'delegation.permission_lost',lost_at,NULL,cause,action,object_id
                           FROM workspace_mcp_loss_history WHERE grant_id=g.id
                         ORDER BY at DESC LIMIT 30)),
                'lost_actions',(SELECT json_group_array(DISTINCT a.action) FROM workspace_mcp_approved_objects a
                 WHERE a.grant_id=g.id AND a.lost_at IS NOT NULL),
                'actions',json(COALESCE((SELECT json_group_array(action) FROM workspace_mcp_grant_actions
                WHERE grant_id=g.id),'[]')), 'status', CASE WHEN g.revoked_at IS NOT NULL THEN 'revoked'
                    WHEN g.expires_at<=?2 THEN 'expired' WHEN s.invalidated_at IS NOT NULL THEN 'invalidated'
                    WHEN s.grant_id IS NOT NULL AND s.connected_at IS NULL THEN 'pending_connection'
                    WHEN EXISTS(SELECT 1 FROM workspace_mcp_approved_objects a WHERE a.grant_id=g.id)
                      AND NOT EXISTS(SELECT 1 FROM workspace_mcp_approved_objects a WHERE a.grant_id=g.id AND a.lost_at IS NULL)
                      THEN 'invalidated' ELSE 'active' END)
            FROM workspace_mcp_grants g LEFT JOIN workspace_mcp_clients c ON c.id=g.client_id
            LEFT JOIN workspace_mcp_connections s ON s.grant_id=g.id
            WHERE g.principal_id=?1 ORDER BY g.id", params![actor,now])?;
        let confirmations = documents(&tx, "
            SELECT json_object('id',c.id,'grant_id',c.grant_id,'task_id',c.task_id,'action',c.action,
                'workspace_id',c.workspace_id,'project_id',g.project_id,
                'business_version',c.business_version,'scope_version',c.scope_version,'input_sha256',c.input_sha256,
                'status',CASE WHEN c.status='pending' AND c.expires_at<=?2 THEN 'expired' ELSE c.status END)
            FROM workspace_action_confirmations c JOIN workspace_mcp_grants g ON g.id=c.grant_id
            WHERE g.principal_id=?1 ORDER BY c.id DESC", params![actor,now])?;
        let mut publications = Vec::new();
        let mut stmt = tx.prepare("SELECT a.workspace_id,a.id FROM workspace_asset_publications a
            WHERE ?2 OR EXISTS(SELECT 1 FROM effective_workspace_permissions g
              WHERE g.workspace_id=a.workspace_id AND g.principal_id=?1 AND g.active=1
                AND g.action='asset_publication.read' AND g.object_kind='asset_publication'
                AND g.object_id IN('*',CAST(a.id AS TEXT))) ORDER BY a.id")?;
        let candidates = stmt.query_map(params![actor,super::workbench_accounts::browser_system_authority(actor)], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
        })?;
        for row in candidates {
            let (workspace, id) = row?;
            match self.workspace_asset_publication(actor, &workspace, id, now) {
                Ok(mut value) => {
                    value["workspace_id"] = json!(workspace);
                    publications.push(value);
                }
                Err(Error::NotFound | Error::Forbidden(_) | Error::Conflict(_)) => (),
                Err(error) => return Err(error),
            }
        }
        drop(stmt);
        let mut members = Vec::new();
        for project in &projects {
            let (Some(workspace), Some(id)) =
                (project["workspace_id"].as_str(), project["id"].as_str())
            else {
                continue;
            };
            match require_workspace_permission(&tx, actor, "members.read", workspace, Some(id), "project", id) {
                Ok(()) => members.extend(documents(&tx, "
                    SELECT json_object('principal_id',a.id,'kind',a.kind,'workspace_id',g.workspace_id,
                        'project_id',g.project_id,'action',g.action,'object_kind',g.object_kind,'object_id',g.object_id)
                    FROM effective_workspace_permissions g JOIN workspace_principals a ON a.id=g.principal_id AND a.active=1
                    WHERE g.workspace_id=?1 AND g.project_id=?2 AND g.active=1 ORDER BY a.id,g.action LIMIT 200",
                    params![workspace,id])?),
                Err(Error::Forbidden(_)) => (),
                Err(error) => return Err(error),
            }
        }
        tx.commit()?;
        Ok(overview_page(
            json!({
                "actor": actor, "mode": "workspace", "projects": projects, "permissions": permissions,
                "workspaces":workspaces,"platform_views":platform_views,"record_projects":record_projects,
                "platform_catalog_read":platform_reader,"unmapped_count":unmapped_count,
                "total_count": total_count, "page_size": limit,
                "role_authority":if super::workspace_roles::role_authority(&self.db)? {"roles"} else {"shadow"},
                "membership_authority":if super::workspace_memberships::is_authoritative(&self.db)? {"members"} else {"shadow"},
                "direct_enabled": self.workspace_direct_enabled,
                "grants": grants, "confirmations": confirmations, "publications": publications, "members": members,
            }),
            tasks,
            limit,
        ))
    }
}

fn overview_page(mut data: Value, mut tasks: Vec<Value>, limit: usize) -> Value {
    let more = tasks.len() > limit;
    tasks.truncate(limit);
    data["next_after"] = if more {
        tasks.last().map_or(Value::Null, |task| task["id"].clone())
    } else {
        Value::Null
    };
    data["tasks"] = json!(tasks);
    data
}

#[cfg(test)]
mod project_description_projection_tests {
    use super::*;

    #[test]
    fn project_description_follows_the_existing_project_read_scope() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Store::open(&tmp.path().join("fixture.sqlite"), tmp.path().join("evidence")).unwrap();
        store.db.execute_batch("
            INSERT INTO workspaces(id,organization_id) VALUES('space','fixture');
            INSERT INTO workspace_principals(id,kind) VALUES('reader','person');
            INSERT INTO workspace_projects(workspace_id,id,description) VALUES
                ('space','visible','Visible description'),('space','hidden','Private description');
            INSERT INTO workspace_permissions(principal_id,workspace_id,project_id,object_kind,object_id,action,granted_at)
                VALUES('reader','space','visible','project','visible','project.read',1);
        ").unwrap();
        let overview = store.workspace_overview("reader", 0, 1, Some("space"), None, false, false, None, None, 50).unwrap();
        let projects = overview["projects"].as_array().unwrap();
        assert_eq!(projects.len(), 1);
        assert_eq!(projects[0]["id"], "visible");
        assert_eq!(projects[0]["description"], "Visible description");
    }

    #[test]
    fn workbench_summary_includes_runtime_assists_and_external_inspector_alerts() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Store::open(&tmp.path().join("ov01.sqlite"), tmp.path().join("evidence")).unwrap();
        store.db.execute_batch("
            PRAGMA foreign_keys = OFF;
            INSERT INTO workspaces(id,organization_id) VALUES('space','org1');
            INSERT INTO workspace_projects(workspace_id,id,display_name) VALUES('space','proj1','项目一');
            INSERT INTO workspace_principals(id,kind) VALUES('admin1','person');
            INSERT INTO workspace_permissions(principal_id,workspace_id,project_id,object_kind,object_id,action,granted_at)
                VALUES('admin1','space','proj1','task','*','task.read',1),
                      ('admin1','space',NULL,'workspace','space','operations.read',1);
            INSERT INTO tasks(id,project_id,source,external_id,objective,status,created_at,role_id)
                VALUES(41,'proj1','master','ext-41','待登录协助任务','received',100,'test-leader'),
                      (42,'proj1','master','ext-42','静默停滞任务','received',100,'test-leader');
            INSERT INTO task_scopes(task_id,workspace_id,delivery_project_id,origin_workspace_id,origin_delivery_project_id,scope_version)
                VALUES(41,'space','proj1','space','proj1',1),(42,'space','proj1','space','proj1',1);
            INSERT INTO runtime_assist_requests(id,workspace_id,project_id,task_id,activity_id,target_origin,target_url,kind,state,version,created_at,updated_at)
                VALUES('ra-41','space','proj1',41,'case-scope','http://127.0.0.1:8791','http://127.0.0.1:8791/workbench','login','interrupted',1,100,120);
            INSERT INTO external_inspector_alerts(id,workspace_id,task_id,rule_code,dedupe_key,severity,state,title,evidence_json,recommended_action,opened_at,updated_at)
                VALUES('al-42','space',42,'stalled_in_progress','stalled_in_progress:space:42','warning','open','TSK-0042 处于进行中已超过 15 分钟无进展','{}','inspect_or_pause_task',150,900),
                      ('al-ws','space',NULL,'no_online_runner','no_online_runner:space','critical','open','当前空间无在线执行机','{}','view_execution_nodes',150,950);
            INSERT INTO workspace_identities(channel,issuer,tenant,subject,principal_id,active)
                VALUES('workbench','test','t1','sub1','admin1',1);
            PRAGMA foreign_keys = ON;
        ").unwrap();
        let token = "wb-test-admin1-token-0123456789abcdef";
        let token_hash = digest(token.as_bytes());
        store.db.execute(
            "INSERT INTO workspace_access_tokens(token_sha256,channel,issuer,tenant,subject,audience,expires_at,active)
             VALUES(?1,'workbench','test','t1','sub1','abts-workbench-local',9999999999,1)",
            [token_hash],
        ).unwrap();
        let summary = store.workbench_summary(token, "space", None, 0, 1000).unwrap();
        let todos = summary["todos"].as_array().unwrap();
        assert!(todos.iter().any(|t| t["id"] == 41 && t["state"] == "assist_interrupted"));
        assert!(todos.iter().any(|t| t["id"] == 42 && t["state"] == "stalled_in_progress"));
        let exceptions = summary["exceptions"].as_array().unwrap();
        assert!(exceptions.iter().any(|e| e["key"] == "al-ws" && e["source"] == "external_inspector"));
        assert!(exceptions.iter().any(|e| e["key"] == "al-42" && e["source"] == "external_inspector"));
    }
}
