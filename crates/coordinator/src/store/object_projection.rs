use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

use super::{Error, Store};

impl Store {
    pub(crate) fn resolve_task_ref(&self, raw: &str) -> Result<Option<i64>, Error> {
        resolve_public_ref(&self.db, "task", raw)
    }
}

pub(crate) fn display_code(kind: &str, local_id: i64) -> String {
    match kind {
        "case" => format!("REQ-{local_id:04}"),
        "task" => format!("TSK-{local_id:04}"),
        other => format!("{}-{local_id:04}", other.to_ascii_uppercase()),
    }
}

pub(crate) fn effective_status_label(code: &str) -> &'static str {
    match code {
        "cancelling" => "正在取消",
        "cancelled" => "已取消",
        "pausing" => "正在暂停",
        "suspended" => "挂起中",
        "stopping" => "正在停止",
        "pending_dispatch" => "待分派",
        "waiting" => "等待中",
        "in_progress" => "进行中",
        "completed" => "已完成",
        "closed" => "已关闭",
        _ => "待分派",
    }
}

/// Resolve an external reference for a specific object kind (`"task"` or `"case"`).
/// Supports:
/// - Immutable UUID (`master_public_ids.public_id`) matched strictly by `kind`
/// - Prefixed human-readable code (`TSK-0020` for `"task"`, `REQ-0012` for `"case"`, case-insensitive)
/// - Legacy numeric ID (`#20` or `20`) for backwards compatibility
/// Rejects cross-kind prefixes (e.g. `REQ-0012` when `expected_kind == "task"` returns `Ok(None)`).
pub(crate) fn resolve_public_ref(
    db: &Connection,
    expected_kind: &str,
    raw: &str,
) -> Result<Option<i64>, Error> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 64 {
        return Ok(None);
    }
    let upper = trimmed.to_ascii_uppercase();
    if let Some(rest) = upper.strip_prefix("TSK-") {
        if expected_kind != "task" {
            return Ok(None);
        }
        return Ok(parse_positive_i64(rest));
    }
    if let Some(rest) = upper.strip_prefix("REQ-") {
        if expected_kind != "case" {
            return Ok(None);
        }
        return Ok(parse_positive_i64(rest));
    }
    if let Some(id) = parse_positive_i64(trimmed.strip_prefix('#').unwrap_or(trimmed)) {
        return Ok(Some(id));
    }
    // Try UUID lookup strictly constrained to `expected_kind`.
    let lower = trimmed.to_ascii_lowercase();
    let found: Option<i64> = db
        .query_row(
            "SELECT local_id FROM master_public_ids WHERE kind = ?1 AND lower(public_id) = ?2",
            params![expected_kind, lower],
            |row| row.get(0),
        )
        .optional()?;
    Ok(found)
}

/// Resolve a search token that may refer to a task directly OR an origin case linked to a task.
pub(crate) fn resolve_task_search_ref(db: &Connection, raw: &str) -> Result<Option<i64>, Error> {
    if let Some(task_id) = resolve_public_ref(db, "task", raw)? {
        return Ok(Some(task_id));
    }
    if let Some(case_id) = resolve_public_ref(db, "case", raw)? {
        let linked: Option<i64> = db
            .query_row(
                "SELECT task_id FROM checklist_case_tasks WHERE case_id = ?1 LIMIT 1",
                [case_id],
                |row| row.get(0),
            )
            .optional()?;
        return Ok(linked);
    }
    Ok(None)
}

fn parse_positive_i64(digits: &str) -> Option<i64> {
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse::<i64>().ok().filter(|n| *n > 0)
}

pub(crate) fn split_title_summary(
    objective: &str,
    case_title: Option<&str>,
) -> (String, Option<String>) {
    let clean_objective = objective.trim();
    if let Some(ct) = case_title.map(str::trim).filter(|s| !s.is_empty()) {
        let summary = if clean_objective.is_empty() || clean_objective == ct {
            None
        } else {
            Some(clean_objective.to_owned())
        };
        return (ct.to_owned(), summary);
    }
    let mut lines = clean_objective.lines().map(str::trim).filter(|l| !l.is_empty());
    let Some(first) = lines.next() else {
        return (String::new(), None);
    };
    let rest: Vec<&str> = lines.collect();
    let mut chars = first.chars();
    let head: String = chars.by_ref().take(72).collect();
    if chars.next().is_some() {
        (format!("{head}…"), Some(clean_objective.to_owned()))
    } else if !rest.is_empty() {
        (head, Some(rest.join("\n")))
    } else {
        (head, None)
    }
}

/// Build the unified, frozen Layer-1 projection for a task (M1/M3/M4/M5).
pub(crate) fn project_task_summary(
    db: &Connection,
    task_id: i64,
    objective: &str,
    raw_assignee: Option<&str>,
    now: i64,
) -> Result<Value, Error> {
    let row: Option<(
        Option<String>,
        Option<String>,
        Option<i64>,
        Option<String>,
        Option<String>,
        Option<String>,
        i64,
        Option<String>,
        String,
        String,
    )> = db
        .query_row(
            "SELECT task_public_id, task_display_code, origin_case_id, case_public_id,
                    case_display_code, origin_case_title, draining, owner_runner_id,
                    effective_status, quality_verdict
             FROM task_effective_projection WHERE task_id = ?1",
            [task_id],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                    r.get(7)?,
                    r.get(8)?,
                    r.get(9)?,
                ))
            },
        )
        .optional()?;

    let (
        public_id,
        display_code_val,
        origin_case_id,
        case_public_id,
        case_display_code,
        origin_case_title,
        draining,
        owner_runner_id,
        mut effective_status,
        quality_verdict,
    ) = match row {
        Some(v) => v,
        None => (
            None,
            Some(display_code("task", task_id)),
            None,
            None,
            None,
            None,
            0,
            None,
            "pending_dispatch".to_owned(),
            "not_executed".to_owned(),
        ),
    };

    // Detect highest-priority single action badge (M4 A: at most 1 badge).
    let has_browser_assist: bool = db
        .query_row(
            &format!(
                "SELECT EXISTS(SELECT 1 FROM ({}) b WHERE b.parent_id = ?1 AND b.lease_expires_at > ?2)",
                include_str!("browser_pending.sql")
            ),
            params![task_id, now],
            |r| r.get(0),
        )
        .unwrap_or(false);

    let has_open_clarification: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM leader_plans l
             WHERE l.task_id = ?1
               AND l.version = (SELECT MAX(version) FROM leader_plans WHERE task_id = ?1)
               AND l.status = 'needs_clarification'
               AND NOT EXISTS(SELECT 1 FROM leader_plan_clarifications c
                              WHERE c.task_id = l.task_id AND c.version = l.version))",
            [task_id],
            |r| r.get(0),
        )
        .unwrap_or(false);

    if effective_status == "in_progress" && (has_browser_assist || has_open_clarification) {
        effective_status = "waiting".to_owned();
    }

    let action_badge = if draining != 0 {
        Some(json!({"code": "exit_unconfirmed", "label": "退出待确认"}))
    } else if has_browser_assist {
        Some(json!({"code": "awaiting_assist", "label": "待登录协助"}))
    } else if has_open_clarification {
        Some(json!({"code": "awaiting_clarification", "label": "待补充澄清"}))
    } else {
        None
    };

    let owner = if let Some(runner) = owner_runner_id.filter(|s| !s.trim().is_empty()) {
        json!({"state": "assigned", "label": runner, "runner_id": runner})
    } else if let Some(assignee) = raw_assignee.filter(|s| !s.trim().is_empty()) {
        json!({"state": "assigned", "label": assignee, "runner_id": Value::Null})
    } else if matches!(
        effective_status.as_str(),
        "cancelled" | "suspended" | "completed" | "closed"
    ) {
        json!({"state": "released", "label": "已释放", "runner_id": Value::Null})
    } else {
        json!({"state": "unassigned", "label": "待分派", "runner_id": Value::Null})
    };

    let origin_case = origin_case_id.map(|cid| {
        json!({
            "case_id": cid,
            "public_id": case_public_id,
            "display_code": case_display_code.unwrap_or_else(|| display_code("case", cid)),
            "title": origin_case_title,
        })
    });

    let (title, summary) = split_title_summary(objective, origin_case_title.as_deref());

    Ok(json!({
        "public_id": public_id,
        "display_code": display_code_val.unwrap_or_else(|| display_code("task", task_id)),
        "origin_case": origin_case,
        "title": title,
        "summary": summary,
        "effective_status": effective_status,
        "effective_status_label": effective_status_label(&effective_status),
        "action_badge": action_badge,
        "quality_verdict": quality_verdict,
        "owner": owner,
    }))
}

/// Build the unified origin-intake & pre-task conversation timeline for `#task` (M1-a + MA-29).
pub(crate) fn project_origin_intake(
    db: &Connection,
    task_id: i64,
    actor: &str,
    superadmin: bool,
    body_enabled: bool,
    now: i64,
) -> Result<Option<Value>, Error> {
    let header: Option<(i64, String, i64, Option<String>, Option<String>)> = db
        .query_row(
            "SELECT mc.id, mc.title, mc.created_at, cp.public_id, cp.display_code
             FROM checklist_case_tasks cct
             JOIN master_cases mc ON mc.id = cct.case_id
             LEFT JOIN public_identity_projection cp ON cp.kind = 'case' AND cp.local_id = mc.id
             WHERE cct.task_id = ?1 LIMIT 1",
            [task_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .optional()?;

    let Some((case_id, title, created_at, case_public_id, case_display_code)) = header else {
        return Ok(None);
    };

    let mut mat_stmt = db.prepare(
        "SELECT version, actor, target_build, test_scope, source_ref, created_at
         FROM master_case_material_updates
         WHERE case_id = ?1 ORDER BY version ASC",
    )?;
    let materials = mat_stmt
        .query_map([case_id], |r| {
            Ok(json!({
                "version": r.get::<_, i64>(0)?,
                "actor": r.get::<_, String>(1)?,
                "target_build": r.get::<_, String>(2)?,
                "test_scope": r.get::<_, String>(3)?,
                "source_ref": r.get::<_, Option<String>>(4)?,
                "created_at": r.get::<_, i64>(5)?,
            }))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    // Pull authorized conversation messages belonging to either the origin case OR the task (MA-29).
    let mut msg_stmt = db.prepare(
        "SELECT m.id, m.direction,
                COALESCE(m.sender_name, '未确认') AS sender,
                m.recipient_name, m.recorded_at, m.content_state,
                CASE WHEN m.task_id IS NULL THEN 'pre_task' ELSE 'post_task' END AS phase,
                CASE WHEN m.content_state = 'available'
                     AND (?4 OR (s.body_allowed = 1 AND ((?5 AND substr(s.app_id,1,8) = 'fixture-')
                       OR EXISTS(SELECT 1 FROM master_dingtalk_route_windows scoped WHERE scoped.segment_id = s.id)
                       OR EXISTS(SELECT 1 FROM dingtalk_integration_receipts d WHERE d.segment_id = s.id AND d.source_message_id = m.source_message_id))))
                     THEN v.body END AS body
         FROM conversation_messages m
         JOIN conversation_segments s ON s.id = m.segment_id
         JOIN workspaces w ON w.id = s.workspace_id AND (?4 OR w.status = 'active')
         LEFT JOIN conversation_messages parent ON parent.id = m.reply_to
         LEFT JOIN conversation_message_versions v ON v.message_id = m.id
           AND v.revision = (SELECT MAX(x.revision) FROM conversation_message_versions x WHERE x.message_id = m.id)
         WHERE (m.direction = 'inbound' OR m.attempt_generation > 0)
           AND (
             m.task_id = ?1
             OR m.id IN (
               SELECT n.message_id FROM master_conversation_inbound n
               JOIN master_cases mc ON mc.intake_key = n.intake_key AND mc.item_ordinal = n.item_ordinal
               WHERE mc.id = ?2
             )
             OR m.id IN (
               SELECT o.message_id FROM master_conversation_outbound o
               JOIN master_notification_outbox no ON no.id = o.notification_id
               JOIN master_cases mc ON mc.intake_key = no.intake_key
                 AND (no.intake_ordinal IS NULL OR mc.item_ordinal = no.intake_ordinal)
               WHERE mc.id = ?2
             )
             OR m.id IN (
               SELECT cm.id FROM conversation_messages cm
               JOIN dingtalk_integration_receipts dr ON dr.segment_id = cm.segment_id AND dr.source_message_id = cm.source_message_id
               JOIN master_material_refs mr ON mr.receipt_id = dr.id
               WHERE mr.case_id = ?2
             )
           )
           AND (?4 OR (
             EXISTS(SELECT 1 FROM conversation_audience a WHERE a.segment_id = s.id AND a.principal_id = ?3
                AND a.revoked_at IS NULL AND a.eligible_from <= ?6 AND a.eligible_from <= CASE WHEN s.kind = 'group'
                  THEN COALESCE(m.sent_at, parent.sent_at) ELSE COALESCE(m.sent_at, m.recorded_at) END)
             AND EXISTS(SELECT 1 FROM effective_workspace_permissions perm WHERE perm.principal_id = ?3
                AND perm.workspace_id = s.workspace_id AND perm.project_id IS NULL AND perm.object_kind = 'workspace'
                AND perm.object_id = s.workspace_id AND perm.active = 1 AND perm.action = 'workspace.conversation.read')
           ))
         ORDER BY m.recorded_at ASC, m.id ASC
         LIMIT 50",
    )?;
    let messages = msg_stmt
        .query_map(
            params![task_id, case_id, actor, superadmin, body_enabled, now],
            |r| {
                Ok(json!({
                    "id": r.get::<_, i64>(0)?,
                    "direction": r.get::<_, String>(1)?,
                    "sender": r.get::<_, String>(2)?,
                    "recipient": r.get::<_, Option<String>>(3)?,
                    "recorded_at": r.get::<_, i64>(4)?,
                    "content_state": r.get::<_, String>(5)?,
                    "phase": r.get::<_, String>(6)?,
                    "body": r.get::<_, Option<String>>(7)?,
                }))
            },
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    Ok(Some(json!({
        "case_id": case_id,
        "public_id": case_public_id,
        "display_code": case_display_code.unwrap_or_else(|| display_code("case", case_id)),
        "title": title,
        "created_at": created_at,
        "materials": materials,
        "messages": messages,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{Store, conversation_records::MessageQuery};

    fn open_store() -> (tempfile::TempDir, Store) {
        let tmp = tempfile::tempdir().unwrap();
        let store =
            Store::open(&tmp.path().join("w1b1.sqlite"), tmp.path().join("evidence")).unwrap();
        (tmp, store)
    }

    #[test]
    fn schema_120_dual_track_ids_and_cross_kind_isolation() {
        let (_tmp, store) = open_store();
        let version: i64 = store
            .db
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(version, 120);

        store
            .db
            .execute_batch(
                "INSERT INTO tasks(id,project_id,source,external_id,objective,status,created_at,role_id)
                 VALUES(10,'p1','manual','ext-10','检查登录页\nURL: https://example.com','received',100,'test-leader');",
            )
            .unwrap();

        let (task_uuid, task_code): (String, String) = store
            .db
            .query_row(
                "SELECT public_id, display_code FROM public_identity_projection WHERE kind='task' AND local_id=10",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(task_code, "TSK-0010");
        assert_eq!(
            resolve_public_ref(&store.db, "task", "TSK-0010").unwrap(),
            Some(10)
        );
        assert_eq!(
            resolve_public_ref(&store.db, "task", "tsk-10").unwrap(),
            Some(10)
        );
        assert_eq!(
            resolve_public_ref(&store.db, "task", &task_uuid).unwrap(),
            Some(10)
        );
        // Cross-kind prefix MUST NOT match!
        assert_eq!(
            resolve_public_ref(&store.db, "task", "REQ-0010").unwrap(),
            None
        );
        assert_eq!(
            resolve_public_ref(&store.db, "case", "TSK-0010").unwrap(),
            None
        );
        assert_eq!(
            resolve_public_ref(&store.db, "case", &task_uuid).unwrap(),
            None
        );
    }

    #[test]
    fn cancelled_task_with_raw_received_status_projects_as_cancelled_and_released() {
        let (_tmp, store) = open_store();
        store
            .db
            .execute_batch(
                "INSERT INTO workspaces(id,organization_id) VALUES('ws1','org1');
                 INSERT INTO workspace_projects(workspace_id,id,display_name) VALUES('ws1','proj1','示例项目');
                 INSERT INTO tasks(id,project_id,source,external_id,objective,status,created_at,role_id)
                 VALUES(10,'proj1','manual','ext-10','订单页回归\n范围: 支付与退款','received',200,'test-leader');
                 INSERT INTO task_scopes(task_id,workspace_id,delivery_project_id,origin_workspace_id,origin_delivery_project_id,scope_version)
                 VALUES(10,'ws1','proj1','ws1','proj1',1);
                 INSERT INTO task_lifecycle_requests(task_id,version,scope_version,request_key,action,previous_status,actor_id,authority,requested_at,request)
                 VALUES(10,1,1,'req-cancel-10','cancel','received','admin-1','editor',210,'{}');",
            )
            .unwrap();

        let proj = project_task_summary(
            &store.db,
            10,
            "订单页回归\n范围: 支付与退款",
            None,
            220,
        )
        .unwrap();
        assert_eq!(proj["display_code"], "TSK-0010");
        assert_eq!(proj["effective_status"], "cancelled");
        assert_eq!(proj["effective_status_label"], "已取消");
        assert_eq!(proj["owner"]["state"], "released");
        assert_eq!(proj["owner"]["label"], "已释放");
        assert_eq!(proj["title"], "订单页回归");
        assert_eq!(proj["summary"], "范围: 支付与退款");
    }

    #[test]
    fn ma29_conversation_messages_and_origin_intake_bridge_pre_task_turns() {
        let (_tmp, mut store) = open_store();
        store
            .db
            .execute_batch(
                "INSERT INTO workspaces(id,organization_id) VALUES('ws1','org1');
                 INSERT INTO workspace_principals(id,kind) VALUES('u1','person');
                 INSERT INTO workspace_projects(workspace_id,id,display_name) VALUES('ws1','p1','项目一');
                 INSERT INTO workspace_permissions(principal_id,workspace_id,project_id,object_kind,object_id,action,granted_at)
                 VALUES('u1','ws1',NULL,'workspace','ws1','workspace.conversation.read',1),
                       ('u1','ws1','p1','task','*','task.read',1);
                 INSERT INTO conversation_segments(id,app_id,corp_id,source_conversation,binding_version,workspace_id,project_id,display_name,kind,robot_name,retention_seconds,body_allowed)
                 VALUES(1,'fixture-app','corp1','chat1',1,'ws1','p1','单聊','direct','SPECUS',86400,1);
                 INSERT INTO conversation_audience(segment_id,principal_id,eligible_from,evidence_ref) VALUES(1,'u1',1,'ev-1');
                 INSERT INTO master_intakes(intake_key,app_id,corp_id,conversation_id,source_message,sender_staff_id,principal_id,workspace_id,project_id,source_instance,fingerprint,objective,mode,state,received_at,updated_at)
                 VALUES('ik-1','fixture-app','corp1','chat1','m1','staff1','u1','ws1','p1','dingtalk','fp-1','测首页','master','completed',100,100);
                 INSERT INTO master_items(intake_key,ordinal,item_ref)
                 VALUES('ik-1',0,'item-0');
                 INSERT INTO master_cases(id,intake_key,item_ordinal,item_ref,item_digest,title,created_at,version)
                 VALUES(5,'ik-1',0,'item-0','d1','首页探索测试',100,1);
                 INSERT INTO tasks(id,project_id,source,external_id,objective,status,created_at,role_id)
                 VALUES(20,'p1','master','m-ext-20','测首页','received',120,'test-leader');
                 INSERT INTO task_scopes(task_id,workspace_id,delivery_project_id,origin_workspace_id,origin_delivery_project_id,scope_version)
                 VALUES(20,'ws1','p1','ws1','p1',1);
                 INSERT INTO master_case_main_tasks(case_id,task_id,request_digest,actor,created_at)
                 VALUES(5,20,'req-d','u1',120);
                 -- Pre-task Turn 1 inbound message (m.task_id IS NULL!)
                 INSERT INTO conversation_messages(id,segment_id,direction,source_message_id,logical_key,sender_principal_id,sender_name,recipient_name,sent_at,recorded_at,business_state,content_state,attempt_generation)
                 VALUES(101,1,'inbound','m1','in:m1','u1','张三','SPECUS',100,100,'accepted','available',0);
                 INSERT INTO conversation_message_versions(message_id,revision,source_event,body,recorded_at)
                 VALUES(101,1,'ev-m1','请帮我测试首页搜索',100);
                 INSERT INTO master_conversation_inbound(intake_key,item_ordinal,message_id) VALUES('ik-1',0,101);
                 -- Post-task Turn 2 inbound message (m.task_id = 20)
                 INSERT INTO conversation_messages(id,segment_id,direction,source_message_id,logical_key,sender_principal_id,sender_name,recipient_name,sent_at,recorded_at,business_state,content_state,task_id,attempt_generation)
                 VALUES(102,1,'inbound','m2','in:m2','u1','张三','SPECUS',130,130,'accepted','available',20,0);
                 INSERT INTO conversation_message_versions(message_id,revision,source_event,body,recorded_at)
                 VALUES(102,1,'ev-m2','补充 PRD 链接',130);",
            )
            .unwrap();

        let res = store
            .conversation_messages(
                "u1",
                MessageQuery {
                    workspace_id: Some("ws1".into()),
                    q: None,
                    task_id: Some("TSK-0020".into()),
                    case_id: None,
                    from: None,
                    to: None,
                    direction: None,
                    content_state: None,
                    business_state: None,
                    transmission: None,
                    cursor: None,
                    limit: Some(20),
                },
                150,
            )
            .unwrap();
        assert_eq!(res["total"], 2);
        let msgs = res["items"].as_array().unwrap();
        assert_eq!(msgs.len(), 2);
        assert!(msgs.iter().any(|m| m["id"] == 101 && m["phase"] == "pre_task" && m["case_display_code"] == "REQ-0005"));
        assert!(msgs.iter().any(|m| m["id"] == 102 && m["phase"] == "post_task" && m["task_display_code"] == "TSK-0020"));

        let intake = project_origin_intake(&store.db, 20, "u1", false, true, 150)
            .unwrap()
            .unwrap();
        assert_eq!(intake["display_code"], "REQ-0005");
        assert_eq!(intake["messages"].as_array().unwrap().len(), 2);

        // Overview search by TSK-0020, REQ-0005, and limit/total_count (TASK-02, M3)
        let by_tsk = store
            .workspace_overview("u1", 0, 150, Some("ws1"), None, true, false, Some("TSK-0020"), None, 20)
            .unwrap();
        assert_eq!(by_tsk["total_count"], 1);
        assert_eq!(by_tsk["page_size"], 20);
        let row = &by_tsk["tasks"][0];
        assert_eq!(row["display_code"], "TSK-0020");
        assert_eq!(row["origin_case"]["display_code"], "REQ-0005");
        assert_eq!(row["effective_status"], "pending_dispatch");
        assert_eq!(row["owner"]["label"], "待分派");

        let by_req = store
            .workspace_overview("u1", 0, 150, Some("ws1"), None, true, false, Some("REQ-0005"), None, 20)
            .unwrap();
        assert_eq!(by_req["total_count"], 1);
        assert_eq!(by_req["tasks"][0]["id"], 20);
    }

    #[test]
    fn pending_intake_cases_filter_excludes_numbered_cases() {
        let (_tmp, store) = open_store();
        store
            .db
            .execute_batch(
                "INSERT INTO workspaces(id,organization_id) VALUES('ws1','org1');
                 INSERT INTO workspace_principals(id,kind) VALUES('u1','person');
                 INSERT INTO workspace_projects(workspace_id,id,display_name) VALUES('ws1','p1','项目一');
                 INSERT INTO workspace_permissions(principal_id,workspace_id,project_id,object_kind,object_id,action,granted_at)
                 VALUES('u1','ws1',NULL,'workspace','ws1','task.create',1),
                       ('u1','ws1','p1','task','*','task.read',1);
                 INSERT INTO master_intakes(intake_key,app_id,corp_id,conversation_id,source_message,sender_staff_id,principal_id,workspace_id,project_id,source_instance,fingerprint,objective,mode,state,received_at,updated_at)
                 VALUES('ik-1','app','corp','chat','m1','s1','u1','ws1','p1','dingtalk','fp-1','已建单','master','completed',100,100),
                       ('ik-2','app','corp','chat','m2','s1','u1','ws1',NULL,'dingtalk','fp-2','待补项目','master','completed',110,110);
                 INSERT INTO master_items(intake_key,ordinal,item_ref)
                 VALUES('ik-1',0,'i0'),
                       ('ik-2',0,'i0');
                 INSERT INTO master_cases(id,intake_key,item_ordinal,item_ref,item_digest,title,created_at,version)
                 VALUES(1,'ik-1',0,'i0','d1','已建单办件',100,1),
                       (2,'ik-2',0,'i0','d2','待补齐办件',110,1);
                 INSERT INTO tasks(id,project_id,source,external_id,objective,status,created_at,role_id)
                 VALUES(30,'p1','master','ext-30','已建单','received',105,'test-leader');
                 INSERT INTO task_scopes(task_id,workspace_id,delivery_project_id,origin_workspace_id,origin_delivery_project_id,scope_version)
                 VALUES(30,'ws1','p1','ws1','p1',1);
                 INSERT INTO master_case_main_tasks(case_id,task_id,request_digest,actor,created_at)
                 VALUES(1,30,'rd','u1',105);",
            )
            .unwrap();

        let actor = crate::store::workbench_accounts::AccountIdentity {
            username: "u1".into(),
            display_name: "U1".into(),
            principal_id: "u1".into(),
            administrator: false,
            superadministrator: true,
            password_change_required: false,
            verified_email: None,
        };
        let pending = store
            .list_master_cases(&actor, "ws1", 0, true, true, 20, 120)
            .unwrap();
        assert_eq!(pending["total_count"], 1);
        assert_eq!(pending["page_size"], 20);
        let items = pending["items"].as_array().unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["case_number"], 2);
        assert_eq!(items[0]["display_code"], "REQ-0002");
        assert!(items[0]["public_id"].as_str().is_some());

        let all = store
            .list_master_cases(&actor, "ws1", 0, false, false, 50, 120)
            .unwrap();
        assert_eq!(all["total_count"], 2);
        assert_eq!(all["items"][0]["main_task"]["display_code"], "TSK-0030");
    }
}
