use rusqlite::{Connection, OptionalExtension, params};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{
    Store,
    workbench_overview::{VISIBLE_TASK, documents},
    workspace_scope::task_scope,
};
use crate::model::Error;

const STATES: [&str; 8] = [
    "new",
    "in_progress",
    "waiting",
    "completed",
    "closed",
    "cancelled",
    "suspended",
    "unmapped",
];
const PAGE: usize = 50;

#[derive(Deserialize)]
pub(crate) struct BoardQuery {
    q: Option<String>,
    status: Option<String>,
    after: Option<String>,
    assignee: Option<String>,
    task_type: Option<String>,
    mine: Option<bool>,
}

#[derive(Default, Deserialize)]
pub(crate) struct AgentQuery {
    pub(crate) task_id: Option<i64>,
    pub(crate) delegation_id: Option<i64>,
    pub(crate) session_id: Option<i64>,
    pub(crate) decision_id: Option<i64>,
    pub(crate) after: Option<i64>,
    pub(crate) event_before: Option<i64>,
    pub(crate) role_id: Option<String>,
    #[serde(skip)]
    pub(crate) linked_task: bool,
}

pub(super) fn project_allowed(
    db: &Connection,
    actor: &str,
    platform: bool,
    space: &str,
    project: &str,
) -> Result<(), Error> {
    let authoritative = super::workspace_memberships::is_authoritative(db)?;
    let visible = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM workspace_projects p JOIN workspaces w ON w.id=p.workspace_id
         WHERE p.workspace_id=?2 AND p.id=?3 AND (?4 OR (p.status='active' AND w.status='active' AND EXISTS(
           SELECT 1 FROM effective_workspace_permissions g WHERE g.principal_id=?1 AND g.active=1
           AND g.workspace_id=p.workspace_id AND g.project_id=p.id AND
           ((?5 AND g.action='project.read') OR (NOT ?5 AND g.action NOT IN ('operations.read','integration.read')))))))",
        params![actor, space, project, platform, authoritative], |r| r.get::<_, bool>(0),
    )?;
    if !visible {
        return Err(Error::NotFound);
    }
    Ok(())
}

fn visible_cards(
    db: &Connection,
    actor: &str,
    platform: bool,
    space: &str,
    project: Option<&str>,
    q: &str,
) -> Result<Vec<Value>, Error> {
    let id = q.trim_start_matches('#').parse::<i64>().ok();
    documents(db, &format!(
        "SELECT json_object('id',t.id,'objective',t.objective,'role_id',t.role_id,'status',t.status,
          'blocked_reason',t.blocked_reason,'quality',t.outcome,'workspace_id',s.workspace_id,
          'project_id',s.delivery_project_id,'scope_version',s.scope_version)
         FROM tasks t JOIN task_scopes s ON s.task_id=t.id JOIN workspaces w ON w.id=s.workspace_id
         WHERE s.workspace_id=?2 AND s.delivery_project_id IS ?3 AND (?4 OR {VISIBLE_TASK})
           AND (?5='' OR (?6 IS NOT NULL AND t.id=?6) OR (?6 IS NULL AND instr(lower(t.objective),lower(?5))>0))
         ORDER BY t.id"), params![actor,space,project,platform,q,id])
}

pub(super) fn master_progress(db: &Connection, task: i64) -> Result<Option<Value>, Error> {
    let data = db.query_row(
        "SELECT w.id,p.submitted_at IS NOT NULL,r.released_at IS NOT NULL,EXISTS(
           SELECT 1 FROM master_planning_leases l WHERE l.work_id=w.id AND l.accepted_at IS NOT NULL)
         FROM master_planning_work w JOIN task_scopes s ON s.task_id=w.task_id AND s.scope_version=w.scope_version
         LEFT JOIN master_planning_results p ON p.work_id=w.id LEFT JOIN master_planning_release_inputs r ON r.work_id=w.id
         WHERE w.task_id=?1 AND w.state='ready' ORDER BY w.id DESC LIMIT 1", [task], |r| Ok((
            r.get::<_, i64>(0)?,r.get::<_, bool>(1)?,r.get::<_, bool>(2)?,r.get::<_, bool>(3)?
         )),
    ).optional()?;
    let Some((work, planned, released, started)) = data else {
        return Ok(None);
    };
    let rows = documents(db,
        "SELECT json_object('status',t.status,'blocked',t.blocked_reason IS NOT NULL,
            'review',v.status,'archived',r.review_id IS NOT NULL,'quality',json_extract(r.document,'$.business_outcome'))
         FROM (SELECT task_id,work_id FROM master_planning_worker_tasks WHERE work_id=?1
               UNION SELECT task_id,work_id FROM master_case_activity_workers WHERE work_id=?1) c
         JOIN master_planning_work w ON w.id=c.work_id
         JOIN task_scopes parent ON parent.task_id=w.task_id AND parent.scope_version=w.scope_version
         LEFT JOIN task_scopes s ON s.task_id=c.task_id AND s.workspace_id=parent.workspace_id
           AND s.delivery_project_id IS parent.delivery_project_id
         LEFT JOIN tasks t ON t.id=s.task_id
         LEFT JOIN reviews v ON v.id=(SELECT max(id) FROM reviews WHERE source_task_id=t.id)
         LEFT JOIN attempt_delivery_scopes f ON f.attempt_id=v.source_attempt_id
         LEFT JOIN report_snapshots r ON r.review_id=v.id AND v.status='archived'
           AND (f.scope_version=s.scope_version OR (f.scope_version IS NULL AND s.scope_version=1))
           AND v.source_attempt_id=(SELECT id FROM attempts WHERE task_id=t.id ORDER BY generation DESC LIMIT 1)
         WHERE c.work_id=?1", [work])?;
    let released=released || (planned && !rows.is_empty());
    let (final_quality,delivery,review,attempt): (Option<String>,Option<String>,Option<String>,Option<i64>)=db.query_row(
        "SELECT (SELECT t.outcome FROM master_case_completions c JOIN tasks t ON c.task_id=t.id WHERE c.work_id=?1 AND c.task_id=?2 AND t.status='submitted'),
          (SELECT state FROM browser_report_deliveries WHERE task_id=?2),
          (SELECT decision FROM agent_reviews WHERE work_id=?1 ORDER BY generation DESC LIMIT 1),
          (SELECT max(a.id) FROM master_case_activity_workers x JOIN attempts a ON a.task_id=x.task_id WHERE x.work_id=?1)",
        params![work,task],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?)))?;
    let completed=final_quality.is_some();
    let partial=rows.iter().any(|r|r["status"]=="submitted");
    let archived = released && !rows.is_empty() && rows.iter().all(|r| r["archived"] == 1);
    let submitted = !rows.is_empty() && rows.iter().all(|r| r["status"] == "submitted");
    let active = rows
        .iter()
        .any(|r| r["status"] == "running" || r["review"] == "review_pending");
    let blocked = !rows.is_empty() && rows.iter().all(|r| r["blocked"] == 1 || r["archived"] == 1);
    let quality = if archived && rows.iter().any(|r| r["quality"] == "failed") {
        Some("failed")
    } else if archived && rows.iter().all(|r| r["quality"] == "passed") {
        Some("passed")
    } else if archived && rows.iter().all(|r| !r["quality"].is_null()) {
        Some("inconclusive")
    } else {
        None
    };
    let state = if completed {"completed"} else if archived {
        "done"
    } else if active {
        "in_progress"
    } else if blocked {
        "waiting"
    } else if released {
        "in_progress"
    } else if planned {
        "plan_proposed"
    } else {
        "planning"
    };
    let board_status = if completed || archived {
        "completed"
    } else if active {
        "in_progress"
    } else if blocked {
        "waiting"
    } else if planned || started || rows.iter().any(|r| r["status"] == "submitted") {
        "in_progress"
    } else {
        "new"
    };
    Ok(Some(
        json!({"kind":"master","state":state,"plan_accepted":released,
        "accepted":started,"planned":planned,"work":work,"last_attempt":attempt,"last_review":review,
        "partial":partial && !submitted,"running":active,"settled":completed||archived,"delivery":delivery,
        "execution_submitted":submitted,"execution_outcome":final_quality.as_deref().or(quality),"review_approved":archived||completed,"acceptance_recorded":archived,
        "report_archived":archived,"board_status":board_status,"quality":final_quality.as_deref().or(quality)}),
    ))
}

pub(super) fn observed_build(document: &Value) -> Option<&str> {
    if document["execution_kind"] == "controlled_refund" {
        let api = &document["observations"]["api"];
        let web = &document["observations"]["web"];
        if document["business_execution_performed"] != true
            || api["state"] != "observed"
            || web["state"] != "observed"
            || api["record"] != web["record"]
        {
            return None;
        }
        return api["record"]["build_id"]
            .as_str()
            .filter(|b| super::valid_text(b, 128));
    }
    document["build"]
        .as_str()
        .filter(|b| super::valid_text(b, 128))
}

fn narrow(items: &mut Vec<Value>, id: Option<i64>) -> Result<(), Error> {
    if let Some(id) = id {
        items.retain(|v| v["id"] == id);
        if items.is_empty() {
            return Err(Error::NotFound);
        }
    }
    Ok(())
}

fn project_materials(
    store: &Store,
    db: &Connection,
    actor: &str,
    space: &str,
    project: &str,
) -> Result<Vec<Value>, Error> {
    let mut materials = Vec::new();
    let version:Option<i64> = db.query_row(
        "SELECT max(version) FROM workspace_project_reports WHERE workspace_id=?1 AND project_id=?2",
        params![space,project],|r|r.get(0),
    )?;
    if let Some(version) = version {
        match store.project_report_references(actor, space, project, version) {
            Ok(report) => {
                materials
                    .push(json!({"kind":"project_report","title":"项目报告","version":version}));
                if let Some(sources) = report["references"].as_array() {
                    for source in sources {
                        materials.push(json!({"kind":"report_reference","title":format!("归档来源任务 #{}",source["source_task_id"]),
                            "version":source["source_scope_version"],"task_id":source["source_task_id"],
                            "snapshot_id":source["source_snapshot_id"],"snapshot_kind":source["source_kind"]}));
                    }
                }
            }
            Err(Error::Forbidden(_) | Error::NotFound) => {}
            Err(error) => return Err(error),
        }
    }
    match super::workspace_auth::require_workspace_permission(
        db,
        actor,
        "asset.catalog.read",
        space,
        Some(project),
        "project",
        project,
    ) {
        Ok(()) => {
            let assets=documents(db,"SELECT json_object('kind','asset','title',a.asset_id,'version',a.version,
               'revision_id',a.revision_id,'catalog_project',a.project_id)
             FROM asset_catalog_assignable a JOIN workspace_legacy_projects m ON m.legacy_project_id=a.project_id
             WHERE m.workspace_id=?1 AND m.delivery_project_id=?2
             ORDER BY a.asset_id,a.revision_id DESC LIMIT 50",params![space,project])?;
            materials.extend(assets);
        }
        Err(Error::Forbidden(_) | Error::NotFound) => {}
        Err(error) => return Err(error),
    }
    Ok(materials)
}

fn delegation_basis(db: &Connection, id: i64) -> Result<Vec<Value>, Error> {
    let (raw, signed): (String, String) = db.query_row(
        "SELECT manifest,digest FROM master_planning_work WHERE id=?1",
        [id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    if crate::evidence::digest(raw.as_bytes()) != signed {
        return Ok(Vec::new());
    }
    let manifest: Value = serde_json::from_str(&raw)?;
    let mut basis = vec![
        json!({"kind":"planning_manifest","title":"冻结规划清单","version":manifest["attribution_version"],
        "digest":signed}),
    ];
    if let Some(source_version) = manifest["source_version"].as_i64() {
        basis
            .push(json!({"kind":"source_version","title":"需求来源版本","version":source_version}));
    }
    if let Some(stories) = manifest["stories"].as_array() {
        for story in stories {
            if story["read_state"] != "verified" {
                continue;
            }
            if let Some(id) = story["id"].as_str() {
                basis.push(json!({"kind":"story","title":format!("Story {id}"),"version":story["version"]}));
            }
        }
    }
    let target: Option<String> = db
        .query_row(
            "SELECT target_build FROM master_planning_release_inputs
        WHERE work_id=?1 AND released_at IS NOT NULL",
            [id],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(build) = target {
        basis.push(json!({"kind":"target_build","title":"计划目标构建","version":build}));
    }
    Ok(basis)
}

impl Store {
    pub(crate) fn project_board(
        &self,
        actor: &str,
        platform: bool,
        space: &str,
        project: &str,
        query: BoardQuery,
    ) -> Result<Value, Error> {
        self.require_workspace_direct()?;
        if query
            .status
            .as_deref()
            .is_some_and(|status| !STATES.contains(&status))
            || query.task_type.as_deref().is_some_and(|kind| {
                !matches!(
                    kind,
                    "test-leader" | "test-worker" | "test-auditor" | "test-asset" | "test-repeator"
                )
            })
            || query
                .assignee
                .as_deref()
                .is_some_and(|name| !super::valid_text(name, 128))
            || query.q.as_deref().is_some_and(|q| q.len() > 512)
        {
            return Err(Error::BadRequest("invalid project board filter"));
        }
        let db = self.db.unchecked_transaction()?;
        project_allowed(&db, actor, platform, space, project)?;
        let q = query.q.as_deref().unwrap_or("").trim();
        let filter = crate::evidence::digest(&serde_json::to_vec(&(
            actor,
            space,
            project,
            q,
            &query.status,
            &query.assignee,
            &query.task_type,
            query.mine.unwrap_or(false),
        ))?);
        let after = query
            .after
            .as_deref()
            .map(|cursor| {
                let (id, binding) = cursor
                    .split_once('.')
                    .ok_or(Error::BadRequest("invalid project board cursor"))?;
                id.parse::<i64>()
                    .ok()
                    .filter(|id| *id > 0 && binding == filter)
                    .ok_or(Error::BadRequest("invalid project board cursor"))
            })
            .transpose()?
            .unwrap_or(0);
        let mut counts = [0usize; STATES.len()];
        let mut items = Vec::new();
        for mut card in visible_cards(&db, actor, platform, space, Some(project), q)? {
            let task = card["id"].as_i64().ok_or(Error::NotFound)?;
            let state = self.project_card(&db, actor, platform, &mut card)?;
            if query
                .assignee
                .as_deref()
                .is_some_and(|name| {
                    if card["assignee"].is_null() {
                        card["agent_assignment"]["name"] != name
                            && card["agent_assignment"]["instance_id"] != name
                    } else {
                        card["assignee"] != name
                    }
                })
                || query
                    .task_type
                    .as_deref()
                    .is_some_and(|kind| card["role_id"] != kind)
                || (query.mine == Some(true) && card["pending_for_me"] != true)
            {
                continue;
            }
            let index = STATES
                .iter()
                .position(|s| *s == state)
                .unwrap_or(STATES.len() - 1);
            counts[index] += 1;
            if task > after
                && query.status.as_deref().is_none_or(|filter| filter == state)
                && items.len() <= PAGE
            {
                items.push(card);
            }
        }
        let more = items.len() > PAGE;
        items.truncate(PAGE);
        let now=crate::unix_seconds()?;
        for card in &mut items {
            let task=card["id"].as_i64().ok_or(Error::NotFound)?;
            card["task_control"]=super::task_lifecycle::projection(&db,actor,task,now)?;
        }
        let next = more.then(|| format!("{}.{filter}", items[PAGE - 1]["id"]));
        let counts: serde_json::Map<String, Value> = STATES
            .into_iter()
            .zip(counts)
            .map(|(state, count)| (state.to_owned(), json!(count)))
            .collect();
        Ok(
            json!({"workspace_id":space,"project_id":project,"counts":counts,"items":items,"next_after":next}),
        )
    }

    fn project_card(
        &self,
        db: &Connection,
        actor: &str,
        platform: bool,
        card: &mut Value,
    ) -> Result<&'static str, Error> {
        let id = card["id"].as_i64().ok_or(Error::NotFound)?;
        let scope = task_scope(db, id)?.ok_or(Error::NotFound)?;
        self.workbench_task_lifecycle(db, card, Some(actor))?;
        let progress = master_progress(db, id)?;
        let (paused, began, wait): (bool,bool,bool) = db.query_row(
            &format!("SELECT EXISTS(SELECT 1 FROM task_control_decisions c JOIN attempts a ON a.id=c.attempt_id
               JOIN attempt_delivery_scopes f ON f.attempt_id=a.id
               WHERE c.task_id=?1 AND f.scope_version=?2 AND c.desired='paused' AND a.status='stopped'
                 AND a.generation=(SELECT max(generation) FROM attempts WHERE task_id=c.task_id)
                 AND c.version=(SELECT max(version) FROM task_control_decisions WHERE task_id=c.task_id)),
               EXISTS(SELECT 1 FROM attempts a JOIN events e ON e.attempt_id=a.id
                 LEFT JOIN attempt_delivery_scopes f ON f.attempt_id=a.id
                 WHERE a.task_id=?1 AND e.kind IN ('started','running')
                 AND (f.scope_version=?2 OR (f.scope_version IS NULL AND ?2=1))),
               EXISTS(SELECT 1 FROM leader_plan_items i {} AND i.worker_task_id=?1)",
               super::workbench_overview::CURRENT_PLAN_ITEM_WAIT),
            params![id,scope.scope_version], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?)),
        )?;
        let review: Option<(i64,i64,bool)> = db.query_row(
            "SELECT r.id,r.source_task_id, r.status='archived' AND p.review_id IS NOT NULL
             FROM reviews r LEFT JOIN report_snapshots p ON p.review_id=r.id
             JOIN attempts a ON a.id=r.source_attempt_id
             LEFT JOIN attempt_delivery_scopes f ON f.attempt_id=a.id
             WHERE (r.source_task_id=?1 AND (f.scope_version=?2 OR (f.scope_version IS NULL AND ?2=1))
                   AND a.generation=(SELECT max(generation) FROM attempts WHERE task_id=r.source_task_id))
                OR r.auditor_task_id=?1 ORDER BY r.id DESC LIMIT 1",
            params![id,scope.scope_version], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?)),
        ).optional()?;
        let lifecycle = card["lifecycle"].as_str().unwrap_or("");
        let raw = card["status"].as_str().unwrap_or("");
        let stage = progress
            .as_ref()
            .map(|p| p["state"].clone())
            .unwrap_or_else(|| json!(if lifecycle.is_empty() { raw } else { lifecycle }));
        let state = if let Some(state)=super::task_lifecycle::board_state(db,id)? {
            state
        } else if progress
            .as_ref()
            .is_some_and(|p| p["report_archived"] == true)
            || review.is_some_and(|(_, source, archived)| source == id && archived)
            || matches!(lifecycle,"done"|"case_completed")
            || (raw == "submitted" && card["role_id"] == "test-auditor" && review.is_some())
        {
            "completed"
        } else if raw == "stopped" && paused {
            "suspended"
        } else if raw == "blocked" && !card["blocked_reason"].is_null() || wait {
            "waiting"
        } else if matches!(card["leader_phase"].as_str(),Some("browser_login"|"browser_partial"|"browser_failed")) {
            "waiting"
        } else if card["leader_phase"].is_string() && matches!(lifecycle,"leader_accepted"|"running"|"execution_submitted") {
            "in_progress"
        } else if let Some(progress) = &progress {
            match progress["board_status"].as_str() {
                Some("in_progress") => "in_progress",
                Some("waiting") => "waiting",
                _ => "new",
            }
        } else if matches!(lifecycle, "awaiting_acceptance" | "rework_requested") {
            "waiting"
        } else if matches!(raw, "running" | "stop_pending" | "submitted")
            || (began && matches!(raw, "ready" | "claimed" | "loaded"))
        {
            "in_progress"
        } else if matches!(raw, "received" | "ready" | "claimed" | "loaded") {
            "new"
        } else {
            "unmapped"
        };
        card["stage"] = stage;
        card["board_status"] = json!(state);
        let assignee: Option<String> = db.query_row(
            "SELECT c.actor_id FROM task_control_decisions c JOIN attempts a ON a.id=c.attempt_id
             JOIN attempt_delivery_scopes f ON f.attempt_id=a.id
             WHERE c.task_id=?1 AND f.scope_version=?2 AND c.desired='manual' AND a.status='stopped'
              AND a.generation=(SELECT max(generation) FROM attempts WHERE task_id=c.task_id)
              AND c.version=(SELECT max(version) FROM task_control_decisions WHERE task_id=c.task_id)",
            params![id,scope.scope_version], |r| r.get(0),
        ).optional()?;
        card["pending_for_me"] =
            json!(assignee.as_deref() == Some(actor) || !card["todo_label"].is_null());
        card["assignee"] = json!(assignee);
        card["reviewed_task_id"] = Value::Null;
        card["observed_builds"] = json!([]);
        card["external_references"] = json!([]);
        if let Some(progress) = progress {
            card["quality"] = progress["quality"].clone();
        }
        if let Some((review, source, _)) = review {
            if source != id {
                let same_scope = task_scope(db, source)?.is_some_and(|s| {
                    s.workspace_id == scope.workspace_id
                        && s.delivery_project_id == scope.delivery_project_id
                });
                if same_scope && self.workbench_task_view(actor, source, platform).is_ok() {
                    card["reviewed_task_id"] = json!(source);
                }
            } else if state == "completed" {
                let summary = super::review::workbench_review_summary(
                    db,
                    &self.evidence_dir,
                    actor,
                    &super::review::read_review(db, review)?,
                );
                if let Ok(summary) = summary {
                    card["observed_builds"] = summary["observed_builds"].clone();
                    card["quality"] = summary["quality"].clone();
                }
            }
        }
        Ok(state)
    }

    pub(crate) fn project_agents(
        &self,
        actor: &str,
        platform: bool,
        space: &str,
        project: &str,
        query: AgentQuery,
        now: i64,
    ) -> Result<Value, Error> {
        self.require_workspace_direct()?;
        let db = self.db.unchecked_transaction()?;
        project_allowed(&db, actor, platform, space, project)?;
        self.project_agent_relations(&db, actor, platform, space, Some(project), query, now)
    }

    pub(super) fn project_agent_relations(
        &self,
        db: &Connection,
        actor: &str,
        platform: bool,
        space: &str,
        project: Option<&str>,
        query: AgentQuery,
        now: i64,
    ) -> Result<Value, Error> {
        let visible = visible_cards(db, actor, platform, space, project, "")?;
        let ids: Vec<i64> = visible.iter().filter_map(|v| v["id"].as_i64()).collect();
        if query.task_id.is_some_and(|task| !ids.contains(&task)) {
            return Err(Error::NotFound);
        }
        let exact = query.task_id.filter(|_| !query.linked_task);
        let agent_ids = serde_json::to_string(&match exact {
            Some(id) => vec![id],
            None => ids.clone(),
        })?;
        let ids = serde_json::to_string(&ids)?;
        let narrow_query = query.task_id.is_some()
            || query.delegation_id.is_some()
            || query.session_id.is_some()
            || query.decision_id.is_some();
        let mut delegations = documents(db,
            "SELECT json_object('id',w.id,'task_id',w.task_id,'scope_version',w.scope_version,
               'attribution_version',w.attribution_version,'role_id','test-leader','work_state',w.state,'state',
               CASE WHEN r.work_id IS NOT NULL THEN 'submitted'
                 WHEN EXISTS(SELECT 1 FROM master_planning_stop_commands cmd JOIN master_planning_exit_receipts exit ON exit.command_id=cmd.id WHERE cmd.work_id=w.id AND cmd.generation=l.generation) THEN 'exit_reconciled'
                 WHEN l.accepted_at IS NOT NULL AND l.expires_at>?4 THEN 'accepted'
                 WHEN l.loaded_at IS NOT NULL AND l.expires_at<=?4 THEN 'reconciliation_pending'
                 WHEN l.loaded_at IS NOT NULL THEN 'loaded'
                 WHEN l.work_id IS NOT NULL AND l.expires_at>?4 THEN 'claimed' ELSE 'queued' END,
               'accepted_at',l.accepted_at,'generation',l.generation,'proposal_at',r.submitted_at,
               'created_at',w.created_at,'title',t.objective,'lease_expires_at',l.expires_at) FROM master_planning_work w JOIN tasks t ON t.id=w.task_id
             JOIN task_scopes ts ON ts.task_id=w.task_id AND ts.scope_version=w.scope_version
             LEFT JOIN master_planning_leases l ON l.work_id=w.id AND l.generation=(SELECT MAX(generation)
               FROM master_planning_leases WHERE work_id=w.id)
             LEFT JOIN master_planning_results r ON r.work_id=w.id
             WHERE ts.workspace_id=?1 AND ts.delivery_project_id IS ?2
               AND w.task_id IN (SELECT value FROM json_each(?3)) AND w.id>?5
               AND (?6 IS NULL OR w.id=?6)
               AND (?7 IS NULL OR EXISTS(SELECT 1 FROM master_intakes i WHERE i.intake_key=w.intake_key AND i.original_segment_id=?7))
               AND (?8 IS NULL OR EXISTS(SELECT 1 FROM master_questions q WHERE q.work_id=w.id AND q.id=?8))
               AND (?9 IS NULL OR w.task_id=?9 OR (?11 AND EXISTS(
                 SELECT 1 FROM master_planning_worker_tasks child
                 JOIN task_scopes actual ON actual.task_id=child.task_id AND actual.workspace_id=ts.workspace_id
                   AND actual.delivery_project_id IS ts.delivery_project_id
                 WHERE child.work_id=w.id AND (child.task_id=?9 OR EXISTS(
                   SELECT 1 FROM reviews r WHERE r.source_task_id=child.task_id AND r.auditor_task_id=?9)))))
               AND (?10 IS NULL OR ?10='test-leader' OR EXISTS(
                 SELECT 1 FROM master_planning_worker_tasks c
                 JOIN tasks role_task ON role_task.id=c.task_id OR EXISTS(
                     SELECT 1 FROM reviews r WHERE r.source_task_id=c.task_id AND r.auditor_task_id=role_task.id
                         AND c.task_id IN (SELECT value FROM json_each(?3)))
                 WHERE c.work_id=w.id AND role_task.role_id=?10
                     AND role_task.id IN (SELECT value FROM json_each(?3))))
             ORDER BY w.id LIMIT 51",
            params![space,project,ids,now,if narrow_query {0} else {query.after.unwrap_or(0)},query.delegation_id,query.session_id,query.decision_id,query.task_id,query.role_id,query.linked_task])?;
        narrow(&mut delegations, query.delegation_id)?;
        let more = delegations.len() > PAGE;
        delegations.truncate(PAGE);
        let next = more.then(|| delegations[PAGE - 1]["id"].clone());
        for work in &mut delegations {
            let id = work["id"].as_i64().ok_or(Error::NotFound)?;
            let task = work["task_id"].as_i64().ok_or(Error::NotFound)?;
            let progress = master_progress(db, task)?;
            let historical = work["work_state"] == "superseded"
                || progress
                    .as_ref()
                    .is_some_and(|p| p["report_archived"] == true);
            work["historical"] = json!(historical);
            work["planning_state"] = work["state"].clone();
            work["state"] = if historical {
                json!("completed")
            } else if work["state"] == "submitted" {
                json!("planning_submitted")
            } else {
                work["state"].clone()
            };
            work["delivery_state"] = if work["work_state"] == "superseded" {
                json!("superseded")
            } else {
                progress
                    .as_ref()
                    .map_or(Value::Null, |p| p["state"].clone())
            };
            work["current_generation"] = if historical
                || work["lease_expires_at"]
                    .as_i64()
                    .is_none_or(|end| end <= now)
                || matches!(
                    work["planning_state"].as_str(),
                    Some("submitted" | "exit_reconciled" | "reconciliation_pending")
                ) {
                Value::Null
            } else {
                work["generation"].clone()
            };
            work["dispatch"] = if historical {
                Value::Null
            } else {
                super::master_scheduler::projection(db, id)?
            };
            let summary_allowed = ["workspace.evidence.summary.read", "task.evidence.read"]
                .into_iter()
                .any(|action| {
                    super::workspace_auth::require_workspace_permission(
                        db,
                        actor,
                        action,
                        space,
                        project,
                        "task",
                        &task.to_string(),
                    )
                    .is_ok()
                });
            work["basis"] = if summary_allowed {
                json!(delegation_basis(db, id)?)
            } else {
                json!([])
            };
        }
        let work_ids = serde_json::to_string(
            &delegations
                .iter()
                .filter_map(|d| d["id"].as_i64())
                .collect::<Vec<_>>(),
        )?;
        let superadmin = super::workbench_accounts::browser_system_authority(actor);
        let mut sessions = if self.verify_conversation_recovery_fence().is_ok() {
            documents(db,
            "SELECT DISTINCT json_object('id',s.id,'delegation_id',w.id,'task_id',w.task_id,'name',s.display_name,
               'channel','dingtalk','kind',s.kind,'purpose','source','origin_event_id',m.id) FROM master_planning_work w
             JOIN master_intakes i ON i.intake_key=w.intake_key
             JOIN master_conversation_inbound inbound ON inbound.intake_key=w.intake_key AND inbound.item_ordinal=0
             JOIN conversation_messages m ON m.id=inbound.message_id
             JOIN conversation_segments s ON s.id=i.original_segment_id AND s.id=m.segment_id
             WHERE w.id IN (SELECT value FROM json_each(?3)) AND s.workspace_id=?1 AND s.project_id IS ?2
               AND (?6 OR EXISTS(SELECT 1 FROM conversation_audience a WHERE a.segment_id=s.id
                 AND a.principal_id=?4 AND a.revoked_at IS NULL AND a.eligible_from<=?5 AND a.eligible_from<=
                 CASE WHEN s.kind='group' THEN m.sent_at ELSE coalesce(m.sent_at,m.recorded_at) END)
                 AND EXISTS(SELECT 1 FROM effective_workspace_permissions p WHERE p.principal_id=?4
                 AND p.workspace_id=s.workspace_id AND p.project_id IS NULL AND p.object_kind='workspace'
                 AND p.object_id=s.workspace_id AND p.active=1 AND p.action='workspace.conversation.read'))
             ORDER BY s.id,w.id",
            params![space,project,work_ids,actor,now,superadmin])?
        } else {
            Vec::new()
        };
        narrow(&mut sessions, query.session_id)?;
        for session in &mut sessions {
            if let Some(work) = delegations
                .iter()
                .find(|work| work["id"] == session["delegation_id"])
            {
                session["historical"] = work["historical"].clone();
            }
        }
        let mut events = if let Some(session) = query.session_id {
            documents(db,
                "SELECT json_object('id',m.id,'session_id',s.id,'direction',m.direction,
                   'sent_at',m.sent_at,'recorded_at',m.recorded_at,'state',m.business_state,
                   'content_state',CASE WHEN m.content_state='available'
                     AND m.recorded_at+s.retention_seconds<=?3 THEN 'purged' ELSE m.content_state END,
                   'transmission',CASE WHEN notice.status='failed' THEN 'failed'
                       WHEN m.transmission='dispatching' AND m.attempt_deadline<=?3 THEN 'unknown' ELSE m.transmission END,
                   'body',CASE WHEN m.content_state='available' AND m.recorded_at+s.retention_seconds>?3
                       AND (?4 OR (s.body_allowed=1 AND ((?6 AND substr(s.app_id,1,8)='fixture-')
                         OR EXISTS(SELECT 1 FROM master_dingtalk_route_windows scoped WHERE scoped.segment_id=s.id))))
                       THEN v.body END)
                 FROM conversation_messages m JOIN conversation_segments s ON s.id=m.segment_id
                 LEFT JOIN conversation_messages parent ON parent.id=m.reply_to
                 LEFT JOIN conversation_message_versions v ON v.message_id=m.id AND v.revision=(
                     SELECT max(x.revision) FROM conversation_message_versions x WHERE x.message_id=m.id)
                 LEFT JOIN master_conversation_outbound sent ON sent.message_id=m.id
                 LEFT JOIN master_notification_outbox notice ON notice.id=sent.notification_id
                 WHERE s.id=?1 AND (m.direction='inbound' OR m.attempt_generation>0)
                   AND (?5 IS NULL OR m.id<?5)
                   AND (?4 OR EXISTS(SELECT 1 FROM conversation_audience a
                     WHERE a.segment_id=s.id AND a.principal_id=?2 AND a.revoked_at IS NULL
                     AND a.eligible_from<=?3 AND a.eligible_from<=CASE WHEN s.kind='group'
                      THEN coalesce(m.sent_at,parent.sent_at) ELSE coalesce(m.sent_at,m.recorded_at) END)
                     AND EXISTS(SELECT 1 FROM effective_workspace_permissions p
                      WHERE p.principal_id=?2 AND p.workspace_id=s.workspace_id AND p.project_id IS NULL
                      AND p.object_kind='workspace' AND p.object_id=s.workspace_id AND p.active=1
                      AND p.action='workspace.conversation.read'))
                 ORDER BY m.id DESC LIMIT 51", params![session,actor,now,superadmin,query.event_before,self.conversation_body_enabled])?
        } else {
            Vec::new()
        };
        for event in &mut events {
            event["body_state"] = if event["body"].is_string() {
                json!("available")
            } else if event["content_state"] == "available" {
                json!("restricted")
            } else {
                event["content_state"].clone()
            };
            if !event["body"].is_string() {
                if let Some(fields) = event.as_object_mut() {
                    fields.remove("body");
                }
            }
        }
        let more_events = events.len() > PAGE;
        events.truncate(PAGE);
        let next_event_before = more_events.then(|| events[PAGE - 1]["id"].clone());
        let question_ids = documents(db,
            "SELECT json(q.id) FROM master_questions q
             WHERE q.work_id IN(SELECT value FROM json_each(?1))
               AND (?2 IS NULL OR q.id=?2) AND NOT EXISTS(SELECT 1 FROM master_questions n
                  WHERE n.work_id=q.work_id AND n.question_key=q.question_key AND n.version>q.version)
             ORDER BY q.id",
            params![work_ids,query.decision_id])?;
        let mut decisions = Vec::new();
        for id in question_ids.into_iter().filter_map(|id| id.as_i64()) {
            match super::master_questions::project_question(
                db,
                actor,
                id,
                now,
                self.master_fixture_app.is_some(),
            ) {
                Ok(Some(decision)) => decisions.push(decision),
                Ok(None) | Err(Error::NotFound | Error::Forbidden(_) | Error::Conflict(_)) => {}
                Err(error) => return Err(error),
            }
        }
        narrow(&mut decisions, query.decision_id)?;
        let mut todos = Vec::new();
        if self.master_fixture_app.is_some() {
            let pending_ids=documents(db,
                "SELECT json(q.id) FROM master_questions q JOIN master_planning_work w ON w.id=q.work_id
                 JOIN task_scopes s ON s.task_id=q.task_id AND s.scope_version=q.scope_version
                 WHERE s.workspace_id=?1 AND s.delivery_project_id IS ?2
                   AND q.task_id IN (SELECT value FROM json_each(?3)) AND w.state='ready'
                   AND q.task_id=w.task_id AND q.scope_version=w.scope_version AND (q.expires_at=0 OR q.expires_at>?4) AND (?5 IS NULL OR q.task_id=?5)
                   AND NOT EXISTS(SELECT 1 FROM master_question_decisions d WHERE d.question_id=q.id)
                   AND NOT EXISTS(SELECT 1 FROM master_questions n WHERE n.work_id=q.work_id
                       AND n.question_key=q.question_key AND n.version>q.version)
                 ORDER BY q.id",params![space,project,ids,now,exact])?;
            for id in pending_ids.into_iter().filter_map(|row| row.as_i64()) {
                match super::master_questions::project_question(db,actor,id,now,true) {
                    Ok(Some(item)) if item["can_decide"]==true => todos.push(json!({
                        "decision_id":id,"task_id":item["task_id"],"title":format!("待办理裁决 #{id}"),
                        "version":item["version"],"pending_for_me":true
                    })),
                    Ok(_) | Err(Error::NotFound|Error::Forbidden(_)|Error::Conflict(_)) => {},
                    Err(error)=>return Err(error),
                }
            }
        }
        let todo_count = todos.len();
        todos.truncate(PAGE);
        let mut related_tasks = documents(db,
            "SELECT DISTINCT json_object('id',t.id,'role_id',t.role_id,'delegation_id',w.id,'title',t.objective,'objective',t.objective,
                    'status',t.status,'quality',t.outcome,'workspace_id',?3,'project_id',?4)
             FROM master_planning_work w JOIN tasks t ON (t.id=w.task_id OR EXISTS(
               SELECT 1 FROM master_planning_worker_tasks c WHERE c.work_id=w.id AND (c.task_id=t.id OR EXISTS(
                 SELECT 1 FROM reviews r WHERE r.source_task_id=c.task_id AND r.auditor_task_id=t.id
                     AND c.task_id IN (SELECT value FROM json_each(?2))))))
             WHERE w.id IN(SELECT value FROM json_each(?1)) AND t.id IN(SELECT value FROM json_each(?2))
             ORDER BY t.id", params![work_ids,agent_ids,space,project])?;
        if let Some(id) = exact {
            if !related_tasks.iter().any(|task| task["id"] == id) {
                related_tasks.extend(visible.into_iter().filter(|task| task["id"] == id).map(
                    |mut task| {
                        task["title"] = task["objective"].clone();
                        task
                    },
                ));
            }
        }
        for task in &mut related_tasks {
            self.project_card(db, actor, platform, task)?;
            let task_id=task["id"].as_i64().ok_or(Error::NotFound)?;
            let mut control=super::task_lifecycle::projection(db,actor,task_id,now)?;
            if let Some(control)=control.as_object_mut() {
                control.insert("allowed_actions".into(),json!([]));
            }
            task["task_control"]=control;
        }
        for work in &mut delegations {
            let relation_id = work["id"].as_i64();
            let tasks = related_tasks
                .iter()
                .filter(|t| t["delegation_id"].as_i64() == relation_id);
            let mut roles = Vec::new();
            for task in tasks {
                if !roles.contains(&task["role_id"]) {
                    roles.push(task["role_id"].clone());
                }
                if task["role_id"] == "test-worker" {
                    if let Some(builds) = task["observed_builds"].as_array() {
                        if let Some(basis) = work["basis"].as_array_mut() {
                            for build in builds {
                                basis.push(json!({"kind":"observed_build","title":"实际构建","version":build,"task_id":task["id"]}));
                            }
                        }
                    }
                }
            }
            work["role_ids"] = json!(roles);
        }
        let references = match project {
            Some(project) => project_materials(self, db, actor, space, project)?,
            None => vec![],
        };
        let agents = documents(db,
            "SELECT json_object('role_id',role_id,'instance_id',NULL,'activity',
               CASE WHEN max(EXISTS(SELECT 1 FROM attempts a JOIN task_scopes s ON s.task_id=a.task_id
                 LEFT JOIN attempt_delivery_scopes f ON f.attempt_id=a.id
                 WHERE a.task_id=tasks.id AND a.status='running' AND a.lease_expires_at>?2
                   AND (f.scope_version=s.scope_version OR (f.scope_version IS NULL AND s.scope_version=1))))
               THEN 'working' ELSE NULL END)
              FROM tasks WHERE id IN(SELECT value FROM json_each(?1)) GROUP BY role_id ORDER BY role_id", params![agent_ids,now])?;
        let runtime_requests=super::runtime_authorization::task_references(db,actor,platform,&agent_ids)?;
        Ok(
            json!({"workspace_id":space,"project_id":project,"task_id":query.task_id,"agents":agents,
            "runtime_authorization_requests":runtime_requests,
            "delegations":delegations,"sessions":sessions,"decisions":decisions,"related_tasks":related_tasks,
            "default_session_id":null,"next_after":next,"events":events,"next_event_before":next_event_before,"references":references,"todos":todos,"todo_count":todo_count,"external_references":[]}),
        )
    }
}
