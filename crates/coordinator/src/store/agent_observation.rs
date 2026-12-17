use super::{Store, workbench_accounts::AccountIdentity, workspace_auth};
use crate::model::Error;
use rusqlite::params;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ObservationQuery {
    project: Option<String>,
    task: Option<String>,
    case_id: Option<String>,
    id: Option<i64>,
    kind: Option<String>,
    agent: Option<String>,
    stage: Option<String>,
    q: Option<String>,
    from: Option<i64>,
    to: Option<i64>,
    offset: Option<usize>,
    limit: Option<usize>,
    export: Option<bool>,
    include_tasks: Option<bool>,
}

fn permitted(result: Result<(), Error>) -> Result<bool, Error> {
    match result {
        Ok(()) => Ok(true),
        Err(Error::NotFound | Error::Forbidden(_)) => Ok(false),
        Err(error) => Err(error),
    }
}

// Resolve the current destination without rewriting the captured decision. Before
// item selection, attach only if the intake led to a single unambiguous case.
const EVENTS: &str = "
    -- Pre-observation cases have durable receipts but no captured reasoning or config.
    -- Use a separate range of JS-safe link IDs, even for acceptance, odd for task.
    WITH history AS (
        SELECT c.id AS case_id, c.intake_key, c.item_ordinal, i.workspace_id,
               c.created_at AS accepted_at, t.task_id, t.created_at AS numbered_at
        FROM master_cases c JOIN master_intakes i ON i.intake_key=c.intake_key
        LEFT JOIN master_case_main_tasks t ON t.case_id=c.id
        WHERE i.workspace_id=?1 AND (?2 OR i.principal_id=?3)
          AND NOT EXISTS (SELECT 1 FROM agent_observation_events x
                          WHERE x.case_id=c.id AND x.event_type='case_accepted')
    ), execution AS (
        -- Task-native facts, including direct tasks. Only the exact frozen scope
        -- can resolve an attempt. Case workers retain the stricter intake route.
        SELECT ev.id,ev.at,ev.kind,a.id AS attempt_id,a.generation,a.role_id,a.outcome,
               s.workspace_id,s.delivery_project_id,a.task_id,
               (SELECT min(x.id) FROM events x WHERE x.task_id=a.task_id
                 AND x.attempt_id=a.id AND x.kind='claimed') AS claim_id
        FROM task_scopes s JOIN attempts a ON a.task_id=s.task_id
        JOIN attempt_delivery_scopes d ON d.attempt_id=a.id AND d.workspace_id=s.workspace_id
          AND d.project_id IS s.delivery_project_id AND d.scope_version=s.scope_version
        JOIN events ev ON ev.task_id=a.task_id AND ev.attempt_id=a.id
        WHERE s.workspace_id=?1 AND ev.kind IN ('claimed','submitted')
          AND (ev.kind<>'submitted' OR a.status='submitted')
          AND (?2 OR EXISTS (SELECT 1 FROM effective_workspace_permissions g
            WHERE g.principal_id=?3 AND g.active=1 AND g.workspace_id=s.workspace_id
              AND g.project_id IS s.delivery_project_id AND g.action='task.read'
              AND g.object_kind='task' AND g.object_id IN ('*',CAST(a.task_id AS TEXT))))
          AND a.role_id IN ('test-leader','test-worker','test-auditor','test-asset','test-repeator')
          AND NOT EXISTS (SELECT 1 FROM master_case_activity_workers z WHERE z.task_id=a.task_id)
          AND NOT EXISTS (SELECT 1 FROM agent_observation_events z WHERE z.event_key=
              CASE ev.kind WHEN 'claimed' THEN 'worker_claim:' ELSE 'worker_result:' END||a.id)
    ), scoped_events AS (
        SELECT id,event_key,workspace_id,project_id,intake_key,item_ordinal,case_id,task_id,
               work_id,generation,agent_id,stage,kind,event_type,input_json,output_json,
               context_json,reason,config_version,related_event_id,created_at
        FROM agent_observation_events WHERE workspace_id=?1
        UNION ALL
        SELECT 1000000000000+2*case_id,'legacy_case:'||case_id,workspace_id,NULL,intake_key,
               item_ordinal,case_id,NULL,NULL,NULL,'master','S0','decision','历史办件已受理',
               '{}',json_object('case_id',case_id),'{}','依据原办件受理记录，历史配置未留存',
               NULL,NULL,accepted_at FROM history
        UNION ALL
        SELECT 1000000000001+2*case_id,'legacy_task:'||case_id,workspace_id,NULL,intake_key,
               item_ordinal,case_id,task_id,NULL,NULL,'master','S3','decision','历史办件已关联主任务',
               '{}',json_object('task_id',task_id),'{}','依据原办件与主任务关联记录，历史配置未留存',
               NULL,1000000000000+2*case_id,numbered_at FROM history h
        WHERE task_id IS NOT NULL AND NOT EXISTS (
            SELECT 1 FROM agent_observation_events x
            WHERE x.case_id=h.case_id AND x.event_type='task_numbered')
        UNION ALL
        SELECT 2000000000000+id,'attempt_event:'||attempt_id,workspace_id,delivery_project_id,
               NULL,NULL,NULL,task_id,NULL,generation,role_id,'S6',
               CASE kind WHEN 'claimed' THEN 'log' ELSE 'feedback' END,
               CASE kind WHEN 'claimed' THEN '任务已领取' WHEN 'submitted' THEN
                 CASE role_id WHEN 'test-auditor' THEN '审核结果已提交' ELSE '执行结果已提交' END END,
               json_object('attempt_id',attempt_id),
               CASE kind WHEN 'submitted' THEN json_object('outcome',outcome) ELSE '{}' END,
               '{}','任务执行事件与本次领取记录',NULL,
               CASE kind WHEN 'submitted' THEN 2000000000000+claim_id END,at
        FROM execution
        UNION ALL
        SELECT 3000000000000+w.id,'plan_result:'||w.id,s.workspace_id,s.delivery_project_id,
               w.intake_key,w.ordinal,NULL,w.task_id,w.id,r.generation,'test-leader','S6',
               'feedback','规划结果已提交',json_object('manifest_digest',w.digest),
               json_object('proposal_digest',r.proposal_digest),'{}','已提交的规划结果与冻结清单',NULL,NULL,r.submitted_at
        FROM master_planning_work w JOIN task_scopes s ON s.task_id=w.task_id AND s.scope_version=w.scope_version
        JOIN master_planning_results r ON r.work_id=w.id AND r.manifest_digest=w.digest
        WHERE s.workspace_id=?1 AND NOT EXISTS (SELECT 1 FROM agent_observation_events z
            WHERE z.work_id=w.id AND z.generation=r.generation AND z.event_type IN ('leader_result','leader_revision'))
    )
    SELECT e.id,e.kind,e.agent_id,e.stage,e.event_type,e.created_at,
           c.id,coalesce(a.task_id,e.task_id,t.task_id),
           CASE WHEN s.task_id IS NOT NULL THEN s.delivery_project_id
             ELSE coalesce(i.project_id,e.project_id) END,
           e.input_json,e.output_json,e.context_json,e.reason,coalesce(e.config_version,policy.version),
           coalesce(v.digest,policy.digest),v.parent_version,
           CASE WHEN policy.version IS NOT NULL THEN json_object('type','execution_policy','policy_version',policy.version,
             'schema_version',policy.schema_version,'role',a.role_id,'generation',a.generation) ELSE v.manifest_json END,e.related_event_id,e.work_id,
           e.generation,e.item_ordinal,e.project_id,e.task_id,v.created_at,
           c.title,job.objective,job.status,a.id,a.status,pl.work_id,
           (SELECT min(g.id) FROM master_conversation_inbound b
             JOIN conversation_messages m ON m.id=b.message_id JOIN conversation_segments g ON g.id=m.segment_id
             WHERE b.intake_key=i.intake_key AND g.workspace_id=e.workspace_id
             AND (b.item_ordinal=0 OR b.item_ordinal=c.item_ordinal OR c.id IS NULL)
             AND (?2 OR (EXISTS(SELECT 1 FROM conversation_audience au WHERE au.segment_id=g.id AND au.principal_id=?3
                      AND au.revoked_at IS NULL AND au.eligible_from<=?4 AND au.eligible_from<=CASE WHEN g.kind='group' THEN m.sent_at ELSE coalesce(m.sent_at,m.recorded_at) END)
                AND EXISTS(SELECT 1 FROM effective_workspace_permissions p WHERE p.principal_id=?3 AND p.active=1
                      AND p.action='workspace.conversation.read' AND p.workspace_id=g.workspace_id AND p.project_id IS NULL
                      AND p.object_kind='workspace' AND p.object_id=g.workspace_id)))
             HAVING count(DISTINCT g.id)=1),
           coalesce(e.task_id,t.task_id),CASE WHEN EXISTS(SELECT 1 FROM master_case_project_questions q
             WHERE q.case_id=c.id AND q.consumed_receipt_id IS NULL AND q.case_version=c.version AND (q.expires_at=0 OR q.expires_at>?4)) THEN 'waiting_project' END,
           CASE WHEN e.event_type='worker_result' THEN (SELECT json_group_array(digest) FROM evidence_uploads
             WHERE attempt_id=a.id AND uploaded_at<=e.created_at
             AND json_valid(a.evidence) AND EXISTS (SELECT 1 FROM json_each(a.evidence) ref WHERE json_extract(ref.value,'$.digest')=evidence_uploads.digest)) END,
           k.activity_id,k.proposal_digest,
           CASE WHEN e.event_type='worker_result' AND json_valid(a.loaded_assets) THEN
               (SELECT json_group_array(json_object('id',json_extract(x.value,'$.id'),'version',json_extract(x.value,'$.version')))
                FROM json_each(a.loaded_assets) x WHERE NOT EXISTS(SELECT 1 FROM asset_withdrawals z
                WHERE z.project_id=job.project_id AND z.asset_id=json_extract(x.value,'$.id')
                AND z.version=json_extract(x.value,'$.version') AND z.digest=json_extract(x.value,'$.digest'))) END
    FROM scoped_events e
    LEFT JOIN master_intakes i ON i.intake_key=e.intake_key AND i.workspace_id=e.workspace_id
    LEFT JOIN master_cases c ON c.id=coalesce(e.case_id,(
        SELECT min(k.id) FROM master_cases k WHERE k.intake_key=i.intake_key
        AND (e.item_ordinal IS NULL OR e.item_ordinal=0 OR k.item_ordinal=e.item_ordinal)
        HAVING count(*)=1))
    LEFT JOIN checklist_case_tasks t ON t.case_id=c.id
    LEFT JOIN master_case_activity_workers k ON e.agent_id='test-worker' AND k.work_id=e.work_id AND k.case_id=c.id
    LEFT JOIN attempts a ON a.id=CASE WHEN e.intake_key IS NULL THEN json_extract(e.input_json,'$.attempt_id') ELSE NULL END AND a.task_id=e.task_id AND a.generation=e.generation
      OR a.task_id=k.task_id AND a.generation=e.generation AND e.event_key=e.event_type||':'||a.id
      AND e.event_type IN ('worker_claim','worker_result')
    LEFT JOIN attempt_delivery_scopes ad ON ad.attempt_id=a.id
    LEFT JOIN task_scopes s ON s.task_id=coalesce(a.task_id,e.task_id,t.task_id)
    LEFT JOIN tasks job ON job.id=s.task_id
    LEFT JOIN master_planning_work w ON w.id=e.work_id AND w.task_id=s.task_id AND w.scope_version=s.scope_version
      AND w.intake_key=i.intake_key AND w.ordinal=coalesce(c.item_ordinal,e.item_ordinal) AND e.agent_id='test-leader'
    LEFT JOIN master_planning_leases pl ON pl.work_id=w.id AND pl.generation=e.generation
    LEFT JOIN (
        SELECT x.id,json_extract(m,'$.policy_version') AS version,json_extract(m,'$.schema_version') AS schema_version,
               json_extract(m,'$.integrity_digest') AS digest
        FROM (SELECT *,CASE WHEN json_valid(manifest_envelope) THEN manifest_envelope END AS m FROM attempts) x
        JOIN tasks j ON j.id=x.task_id AND j.project_id IS json_extract(m,'$.project_id')
        WHERE x.id=json_extract(m,'$.attempt_id') AND x.task_id=json_extract(m,'$.task_id')
          AND x.generation=json_extract(m,'$.generation') AND x.role_id=json_extract(m,'$.role_id')
          AND json_type(m,'$.policy_version')='text' AND length(json_extract(m,'$.policy_version')) BETWEEN 1 AND 120
          AND json_type(m,'$.schema_version')='integer'
          AND json_extract(m,'$.integrity_digest') NOT GLOB '*[^a-fA-F0-9]*'
          AND length(json_extract(m,'$.integrity_digest'))=64
    ) policy ON policy.id=a.id AND e.intake_key IS NULL AND e.kind='log'
    LEFT JOIN agent_observation_configs v ON v.version=e.config_version
    WHERE e.workspace_id=?1 AND ((i.intake_key IS NOT NULL AND (?2 OR i.principal_id=?3))
      OR (e.intake_key IS NULL AND e.event_key='attempt_event:'||a.id))
      AND (coalesce(a.task_id,e.task_id,t.task_id) IS NULL OR s.workspace_id=e.workspace_id)
      AND (e.case_id IS NULL OR EXISTS(SELECT 1 FROM master_intakes ci WHERE ci.intake_key=c.intake_key
                AND ci.workspace_id=e.workspace_id AND ci.principal_id=i.principal_id))
      AND (k.task_id IS NULL OR a.id IS NOT NULL)
      AND (a.id IS NULL OR (ad.workspace_id=s.workspace_id AND ad.project_id IS s.delivery_project_id AND ad.scope_version=s.scope_version
            AND EXISTS(SELECT 1 FROM task_scopes parent WHERE parent.task_id=coalesce(e.task_id,t.task_id)
                AND parent.workspace_id=s.workspace_id AND parent.delivery_project_id IS s.delivery_project_id)))
      AND NOT EXISTS (
        SELECT 1 FROM master_conversation_inbound b
        JOIN conversation_messages m ON m.id=b.message_id
        JOIN conversation_segments g ON g.id=m.segment_id
        WHERE b.intake_key=i.intake_key AND (m.content_state<>'available'
          OR g.body_allowed=0 OR m.recorded_at+g.retention_seconds<=?4))
    ORDER BY e.created_at DESC,e.id DESC";

impl Store {
    pub(crate) fn frozen_decision(
        &self,
        actor: &AccountIdentity,
        space: &str,
        id: i64,
        now: i64,
    ) -> Result<Value, Error> {
        let query = ObservationQuery {
            id: Some(id),
            kind: Some("decision".into()),
            ..Default::default()
        };
        let mut result = self.agent_observations(actor, space, query, now)?;
        let decision = result["items"]
            .as_array_mut()
            .and_then(Vec::pop)
            .ok_or(Error::NotFound)?;
        let detail = &decision["detail"];
        if detail["configuration"]["manifest"].is_null() || decision["config_digest"].is_null() {
            return Err(Error::Conflict("decision has no frozen configuration"));
        }
        Ok(
            json!({"id":id,"agent":decision["agent"],"stage":decision["stage"],
            "input":detail["input"],"context":detail["context"],
            "version":decision["config_version"],"digest":decision["config_digest"],
            "manifest":detail["configuration"]["manifest"],"output":detail["output"],
            "reason":detail["reason"],"related_ids":decision["related_ids"]}),
        )
    }

    pub(crate) fn agent_observations(
        &self,
        actor: &AccountIdentity,
        space: &str,
        query: ObservationQuery,
        now: i64,
    ) -> Result<Value, Error> {
        let db = self.db.unchecked_transaction()?;
        let admin = actor.superadministrator;
        let principal = &actor.principal_id;
        if !workspace_auth::scope_exists(&db, space, None)? {
            return Err(Error::NotFound);
        }
        if !admin {
            workspace_auth::require_workspace_permission(
                &db,
                principal,
                "task.create",
                space,
                None,
                "workspace",
                space,
            )?;
        }
        let mut tasks = Vec::new();
        if query.include_tasks == Some(true) && query.project.as_deref() != Some("__unassigned__") {
            let sql=format!("SELECT t.id,t.objective,s.delivery_project_id FROM tasks t JOIN task_scopes s ON s.task_id=t.id
                 JOIN workspaces w ON w.id=s.workspace_id WHERE s.workspace_id=?2 AND (?3 OR {})
                 AND (?4 IS NULL OR (?4='__direct__' AND s.delivery_project_id IS NULL) OR s.delivery_project_id=?4)
                 ORDER BY t.id DESC",super::workbench_overview::VISIBLE_TASK);
            let mut stmt = db.prepare(&sql)?;
            let mut list = stmt.query(params![principal, space, admin, query.project])?;
            while let Some(r) = list.next()? {
                let p: Option<String> = r.get(2)?;
                if let Some(key) = p.as_deref()
                    && !permitted(super::projects::project_allowed(
                        &db, principal, admin, space, key,
                    ))?
                {
                    continue;
                }
                tasks.push(
                    json!({"id":r.get::<_,i64>(0)?,"name":r.get::<_,String>(1)?,"project_id":p}),
                );
            }
        }
        let mut statement = db.prepare(EVENTS)?;
        let mut rows = statement.query(params![space, admin, principal, now])?;
        let mut events = Vec::new();
        let mut links: HashMap<i64, Vec<i64>> = HashMap::new();
        let mut visible = HashSet::new();
        let mut task_access = HashMap::new();
        let mut project_access = HashMap::new();
        while let Some(row) = rows.next()? {
            let project: Option<String> = row.get(8)?;
            let task: Option<i64> = row.get(7)?;
            if let Some(p) = project.as_deref() {
                if !project_access.contains_key(p) {
                    project_access.insert(
                        p.to_owned(),
                        permitted(super::projects::project_allowed(
                            &db, principal, admin, space, p,
                        ))?,
                    );
                }
                if !project_access[p] {
                    continue;
                }
            }
            if let Some(t) = task.filter(|_| !admin) {
                if !task_access.contains_key(&t) {
                    task_access.insert(
                        t,
                        permitted(workspace_auth::require_workspace_permission(
                            &db,
                            principal,
                            "task.read",
                            space,
                            project.as_deref(),
                            "task",
                            &t.to_string(),
                        ))?,
                    );
                }
                if !task_access[&t] {
                    continue;
                }
            }
            let case_id: Option<i64> = row.get(6)?;
            let case_uuid=case_id.map(|n|super::public_id(&db,"case",n)).transpose()?;
            let task_uuid=task.map(|n|super::public_id(&db,"task",n)).transpose()?;
            let original_task: Option<i64> = row.get(31)?;
            if !admin
                && original_task != task
                && let Some(parent) = original_task
                && !permitted(workspace_auth::require_workspace_permission(
                    &db,
                    principal,
                    "task.read",
                    space,
                    project.as_deref(),
                    "task",
                    &parent.to_string(),
                ))?
            {
                continue;
            }
            if query.project.as_deref().is_some_and(|p| match p {
                "__unassigned__" => case_id.is_none() || project.is_some() || task.is_some(),
                "__direct__" => project.is_some() || task.is_none(),
                _ => project.as_deref() != Some(p),
            }) || query.task.as_deref().is_some_and(|v| !task.is_some_and(|n|v.trim_start_matches('#')==n.to_string()) && task_uuid.as_deref()!=Some(v))
                || query.case_id.as_deref().is_some_and(|v| !case_id.is_some_and(|n|v.trim_start_matches('#')==n.to_string()) && case_uuid.as_deref()!=Some(v))
            {
                continue;
            }
            let id: i64 = row.get(0)?;
            visible.insert(id);
            if let Some(other) = row.get::<_, Option<i64>>(17)? {
                links.entry(id).or_default().push(other);
                links.entry(other).or_default().push(id);
            }
            let config = query.kind.as_deref() == Some("config");
            let version: Option<String> = row.get(13)?;
            let kind = if config {
                if version.is_none() {
                    continue;
                }
                "config".to_owned()
            } else {
                row.get::<_, String>(1)?
            };
            let agent: String = row.get(2)?;
            let stage: String = row.get(3)?;
            let at: i64 = row.get(5)?;
            if query.id.is_some_and(|value| value != id)
                || query.kind.as_ref().is_some_and(|value| value != &kind)
                || query.agent.as_ref().is_some_and(|value| value != &agent)
                || query.stage.as_ref().is_some_and(|value| value != &stage)
                || query.from.is_some_and(|value| at < value)
                || query.to.is_some_and(|value| at > value)
            {
                continue;
            }
            let parse = |index: usize| -> Result<Value, Error> {
                Ok(match row.get::<_, Option<String>>(index)? {
                    Some(raw) => serde_json::from_str(&raw)?,
                    None => Value::Null,
                })
            };
            let snapshot = json!({"manifest":parse(16)?,"parent_version":row.get::<_,Option<String>>(15)?,
                "created_at":row.get::<_,Option<i64>>(23)?});
            let mut detail = if config {
                snapshot.clone()
            } else {
                json!({"input":parse(9)?,"output":parse(10)?,"context":parse(11)?,
                    "reason":row.get::<_,Option<String>>(12)?,"work_id":row.get::<_,Option<i64>>(18)?,
                    "generation":row.get::<_,Option<i64>>(19)?,"item_ordinal":row.get::<_,Option<i64>>(20)?,
                    "original_project":row.get::<_,Option<String>>(21)?,"original_task":row.get::<_,Option<i64>>(22)?,
                    "configuration":snapshot})
            };
            let attempt: Option<i64> = row.get(27)?;
            let planning: Option<i64> = row.get(29)?;
            let conversation: Option<i64> = row.get(30)?;
            let (session_kind, session_id) = if let Some(n) = attempt {
                (Some("attempt"), Some(format!("attempt:{n}")))
            } else if let Some(n) = planning {
                (Some("planning"), Some(format!("planning:{n}")))
            } else if let Some(n) = conversation.filter(|_| agent == "master" && case_id.is_some())
            {
                (Some("conversation"), Some(format!("conversation:{n}")))
            } else {
                (None, None)
            };
            let mut work_key = task.map(|n| format!("task:{n}"));
            let mut work_name: Option<String> = row.get(25)?;
            let mut status: Option<String> = row.get(26)?;
            if agent == "master"
                && let Some(c) = case_id
            {
                work_key = Some(format!("case:{c}"));
                work_name = row.get(24)?;
                if task.is_some() && status.as_deref()==Some("received") {
                    status = Some("numbered".to_owned());
                } else if task.is_none() {
                    status = Some(
                        row.get::<_, Option<String>>(32)?
                            .unwrap_or_else(|| "accepted".to_owned()),
                    )
                }
            }
            if attempt.is_some() {
                status = row.get(28)?
            } else if planning.is_some() && matches!(row.get::<_,String>(4)?.as_str(),"规划结果已提交"|"leader_result"|"leader_revision") {
                status = Some("submitted".to_string())
            }
            if !config {
                if !admin {
                    for key in ["worker_task_id", "rework_task_id", "source_task_id"] {
                        for section in ["input", "output"] {
                            if let Some(related) = detail[section][key].as_i64() {
                                let same=db.prepare("SELECT 1 FROM task_scopes WHERE task_id=? AND workspace_id=? AND delivery_project_id IS ?")?
                                  .exists(params![related,space,project])?;
                                if !same
                                    || !permitted(workspace_auth::require_workspace_permission(
                                        &db,
                                        principal,
                                        "task.read",
                                        space,
                                        project.as_deref(),
                                        "task",
                                        &related.to_string(),
                                    ))?
                                {
                                    detail[section][key] = Value::Null;
                                }
                            }
                        }
                    }
                }
                let mut basis = vec![];
                if row.get::<_,String>(4)?.starts_with("历史办件") {
                    basis.push(json!({"label":"来源","value":detail["reason"]}));
                }
                if attempt.is_some() && row.get::<_,Option<String>>(34)?.is_some() {
                    if detail["input"]["activity_id"].is_null() {
                        basis.push(json!({"label":"受派活动","value":row.get::<_,String>(34)?}));
                    }
                    basis.push(json!({"label":"委派规划摘要","value":row.get::<_,String>(35)?}));
                    if let Some(assets) = parse(36)?.as_array() {
                        for asset in assets {
                            if let (Some(id), Some(v)) =
                                (asset["id"].as_str(), asset["version"].as_str())
                            {
                                basis.push(
                                    json!({"label":"装载回执","value":format!("{id} · {v}")}),
                                );
                            }
                        }
                    }
                }
                let mut evidence = vec![];
                for (key, label) in [
                    ("manifest_digest", "冻结清单摘要"),
                    ("proposal_digest", "规划提案摘要"),
                    ("request_digest", "请求摘要"),
                    ("item_digest", "分项摘要"),
                    ("question_version", "问题版本"),
                    ("activity_id", "活动标识"),
                    ("case_version", "办件版本"),
                    ("field_id", "信息项"),
                ] {
                    if let Some(value) = detail["input"]
                        .get(key)
                        .filter(|v| v.is_string() || v.is_number())
                    {
                        basis.push(json!({"label":label,"value":value}));
                    }
                }
                if let Some(used) = detail["context"]["used"].as_str() {
                    basis.push(json!({"label":"已使用","value":used}))
                }
                for (key, label) in [
                    ("proposal_digest", "规划结果摘要"),
                    ("activity_id", "已派活动"),
                    ("outcome", "提交结论"),
                    ("attempt_id", "执行尝试"),
                    ("decision", "审核决定"),
                ] {
                    if let Some(value) = detail["output"]
                        .get(key)
                        .filter(|v| v.is_string() || v.is_number())
                    {
                        evidence.push(json!({"label":label,"value":value}));
                    }
                }
                if let Some(digests) = parse(33)?.as_array() {
                    for value in digests {
                        evidence.push(json!({"label":"已上传证据摘要","value":value}));
                    }
                }
                detail["basis"] = json!(basis);
                detail["evidence"] = json!(evidence);
            }
            let title = if config && snapshot["manifest"]["type"] == "execution_policy" {
                "执行策略快照".to_owned()
            } else if config {
                format!("Master 配置快照 · {}",row.get::<_,String>(4)?)
            } else { row.get::<_,String>(4)? };
            let label=match title.as_str(){
                "semantic_decision"=>"办理意图与续办决定","delivery_status"=>"回执投递状态","planning_frozen"=>"已冻结规划依据",
                "checklist_snapshot"=>"信息清单快照","activity_gaps"=>"活动缺口","template_selection"|"template_selected"=>"选择信息模板",
                "material_recorded"=>"已记录补充材料","turn_started"=>"开始评估","received"=>"收到请求","case_accepted"=>"办件已受理","project_question"=>"项目归属待确认","task_numbered"=>"已生成任务",
                "gap_check"=>"核对材料缺口","project_lookup"=>"匹配项目","leader_result"=>"测试负责人提交计划",
                "worker_issued"=>"派发执行任务","review_decision"=>"审核结果",_=>&title
            };
            let item = json!({"id":id,"kind":kind,"event_code":title,
                "case_uuid":case_uuid,"task_uuid":task_uuid,"work_key":work_key,"work_name":work_name,"work_status":status,
                "session_id":session_id,"session_kind":session_kind,"instance_id":null,"agent":agent,"stage":stage,"at":at,"case_id":case_id,
                "project_id":project,"task_id":task,"title":label,"detail":detail,
                "config_version":version,"config_digest":row.get::<_,Option<String>>(14)?});
            if let Some(q) = query.q.as_deref()
                && !item
                    .to_string()
                    .to_lowercase()
                    .contains(&q.trim().to_lowercase())
            {
                continue;
            }
            events.push(item);
        }
        let total = events.len();
        let (offset, limit) = if query.export == Some(true) {
            (0, total)
        } else {
            (
                query.offset.unwrap_or(0),
                query.limit.unwrap_or(50).clamp(1, 200),
            )
        };
        let items = events
            .into_iter()
            .skip(offset)
            .take(limit)
            .map(|mut event| {
                let id = event["id"].as_i64().unwrap();
                let mut related = links.remove(&id).unwrap_or_default();
                related.retain(|other| visible.contains(other));
                event["related_ids"] = json!(related);
                event
            })
            .collect::<Vec<_>>();
        Ok(json!({"items":items,"total":total,"tasks":tasks}))
    }
}

// The offline adapter is deliberately a pure function. No store, session token,
// transport or dispatch capability is passed to either operation.
pub(crate) fn experiment(mode: &str, mut snapshot: Value) -> Result<Value, Error> {
    if !matches!(mode, "replay" | "reflect") {
        return Err(Error::NotFound);
    }
    if std::env::var("SPECUS_OBSERVATION_ADAPTER").as_deref() != Ok("local-summary") {
        return Err(Error::NotFound);
    }
    let decision = snapshot["id"].clone();
    let session = super::workbench_accounts::session_secret()?;
    let original = snapshot["output"].take();
    let reason = snapshot["reason"].take();
    let related = snapshot["related_ids"].take();
    let input_digest = crate::evidence::digest(&serde_json::to_vec(&snapshot)?);
    let result = if mode == "replay" {
        // The summary adapter can only reconstruct evidence availability.
        // Never copy the historical outcome into the regenerated result.
        json!({"input_available":!snapshot["input"].is_null(),
            "context_available":!snapshot["context"].is_null(),
            "stage":snapshot["stage"],"frozen_input":snapshot["input"],
            "frozen_context":snapshot["context"],
            "recorded_tool":original.get("read_state").filter(|state|!state.is_null()).map(|state|json!({"state":state,"version":original["content_version"]})),
            "side_effects":false})
    } else {
        json!({"reviewed_output":original,"recorded_basis":reason,
            "related_events":related,
            "review_status":if related.as_array().is_some_and(|v|!v.is_empty()) {
                "review_linked_feedback"
            } else {"no_linked_feedback"}})
    };
    Ok(
        json!({"mode":mode,"adapter":"local-summary","session_id":session,"event_id":decision,
        "input_digest":input_digest,"config_version":snapshot["version"],
        "config_digest":snapshot["digest"],"result":result}),
    )
}
