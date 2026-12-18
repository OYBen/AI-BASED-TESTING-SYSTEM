//! W4-02 & W4-03: External Inspector global process supervision & offline exit reconciliation.
//! - Global supervision rules (PRD v0.4 §9 / §27.5):
//!   1. `no_online_runner`
//!   2. `leader_slot_starvation`
//!   3. `repeated_no_progress`
//!   4. `stalled_draining_exit` (auto-reconciles revoked/abandoned nodes; raises 1-click alert for active offline nodes)
//!   5. `stalled_in_progress` (silent stall: task stays `in_progress` without live lease/attempt or new observation)
//! - Controlled offline exit reconciliation (`POST /v1/workbench/workspace-tasks/{id}/reconcile-offline-exit`):
//!   Refuses with 409 Conflict if bound node is online; records `task_lifecycle_offline_reconciliations` without forging exit receipts.

use ring::rand::{SecureRandom, SystemRandom};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Error, Store, object_projection::resolve_owner_node};

const NO_RUNNER_THRESHOLD_SECS: i64 = 300; // 5 min
const STARVATION_THRESHOLD_SECS: i64 = 600; // 10 min
const STALLED_IN_PROGRESS_SECS: i64 = 600; // 10 min
const STALLED_DRAINING_OFFLINE_SECS: i64 = 3600; // 1 hour

fn new_alert_id() -> Result<String, Error> {
    let mut b = [0_u8; 16];
    SystemRandom::new()
        .fill(&mut b)
        .map_err(|_| Error::Internal("random generator unavailable".into()))?;
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    Ok(format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7], b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]
    ))
}

#[derive(Debug, Deserialize)]
pub struct ReconcileOfflineExitInput {
    pub reason: String,
    #[serde(default)]
    pub expected_version: Option<i64>,
}

fn upsert_open_alert(
    tx: &Transaction<'_>,
    workspace_id: &str,
    task_id: Option<i64>,
    rule_code: &str,
    dedupe_key: &str,
    severity: &str,
    title: &str,
    evidence: &Value,
    recommended_action: &str,
    now: i64,
) -> Result<(), Error> {
    let existing: Option<String> = tx
        .query_row(
            "SELECT id FROM external_inspector_alerts WHERE dedupe_key = ?1 AND state = 'open'",
            [dedupe_key],
            |r| r.get(0),
        )
        .optional()?;
    let ev_str = evidence.to_string();
    if let Some(id) = existing {
        tx.execute(
            "UPDATE external_inspector_alerts
             SET title = ?1, evidence_json = ?2, recommended_action = ?3, severity = ?4, updated_at = ?5
             WHERE id = ?6",
            params![title, ev_str, recommended_action, severity, now, id],
        )?;
    } else {
        let id = new_alert_id()?;
        tx.execute(
            "INSERT INTO external_inspector_alerts(
                id, workspace_id, task_id, rule_code, dedupe_key, severity, state,
                title, evidence_json, recommended_action, opened_at, updated_at
             ) VALUES(?1,?2,?3,?4,?5,?6,'open',?7,?8,?9,?10,?10)",
            params![
                id,
                workspace_id,
                task_id,
                rule_code,
                dedupe_key,
                severity,
                title,
                ev_str,
                recommended_action,
                now
            ],
        )?;
    }
    Ok(())
}

fn close_stale_alerts_not_in(
    tx: &Transaction<'_>,
    workspace_id: &str,
    rule_code: &str,
    active_keys: &[String],
    reason: &str,
    now: i64,
) -> Result<(), Error> {
    let mut stmt = tx.prepare(
        "SELECT id, dedupe_key FROM external_inspector_alerts
         WHERE workspace_id = ?1 AND rule_code = ?2 AND state = 'open'",
    )?;
    let rows: Vec<(String, String)> = stmt
        .query_map(params![workspace_id, rule_code], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    for (id, key) in rows {
        if !active_keys.contains(&key) {
            tx.execute(
                "UPDATE external_inspector_alerts
                 SET state = 'closed', closed_at = ?1, closed_reason = ?2, updated_at = ?1
                 WHERE id = ?3",
                params![now, reason, id],
            )?;
        }
    }
    Ok(())
}

fn reconcile_offline_exit_tx(
    tx: &Transaction<'_>,
    task_id: i64,
    actor: &str,
    channel: &str,
    reason: &str,
    now: i64,
) -> Result<usize, Error> {
    let clean_reason = reason.trim();
    if clean_reason.is_empty() || clean_reason.len() > 500 {
        return Err(Error::BadRequest("reconciliation reason is required (1..=500 chars)"));
    }
    let mut stmt = tx.prepare(
        "SELECT l.work_id, l.generation, l.runner_id
         FROM master_planning_unreconciled_leases l
         JOIN master_planning_work w ON w.id = l.work_id
         WHERE w.task_id = ?1",
    )?;
    let leases: Vec<(i64, i64, String)> = stmt
        .query_map([task_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?;
    drop(stmt);
    if leases.is_empty() {
        return Err(Error::Conflict("no unreconciled planning leases remain for this task"));
    }
    // Strict MA-34 / MA-49 redline: refuse if ANY bound execution node is still online
    let mut resolved_rows = Vec::with_capacity(leases.len());
    for (work_id, generation, runner_id) in leases {
        let (_label, online, last_seen, _node_state) = resolve_owner_node(tx, &runner_id, now);
        if online {
            return Err(Error::Conflict(
                "bound execution node is still online; wait for normal exit receipt",
            ));
        }
        resolved_rows.push((work_id, generation, runner_id, last_seen));
    }
    let count = resolved_rows.len();
    for (work_id, generation, runner_id, last_seen) in resolved_rows {
        tx.execute(
            "INSERT OR IGNORE INTO task_lifecycle_offline_reconciliations(
                work_id, generation, task_id, runner_id, node_last_seen_at,
                reconciled_by, reconciled_channel, reason, reconciled_at
             ) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)",
            params![
                work_id,
                generation,
                task_id,
                runner_id,
                last_seen,
                actor,
                channel,
                clean_reason,
                now
            ],
        )?;
    }
    super::event(tx, task_id, None, "offline_exit_reconciled", now)?;
    Ok(count)
}

impl Store {
    /// W4-02: Controlled offline exit reconciliation for permanently offline/revoked nodes.
    pub fn reconcile_offline_exit(
        &mut self,
        task_id: i64,
        actor: &str,
        channel: &str,
        input: ReconcileOfflineExitInput,
        now: i64,
    ) -> Result<Value, Error> {
        let tx = self.db.transaction()?;
        if let Some(exp_ver) = input.expected_version {
            let cur_ver: i64 = tx
                .query_row(
                    "SELECT COALESCE(MAX(version), 0) FROM task_lifecycle_requests WHERE task_id = ?1",
                    [task_id],
                    |r| r.get(0),
                )
                .unwrap_or(0);
            if cur_ver != exp_ver {
                return Err(Error::Conflict("task lifecycle version changed, refresh and retry"));
            }
        }
        let reconciled = reconcile_offline_exit_tx(&tx, task_id, actor, channel, &input.reason, now)?;
        let objective: String = tx
            .query_row("SELECT objective FROM tasks WHERE id = ?1", [task_id], |r| r.get(0))
            .unwrap_or_default();
        // Close any open stalled_draining_exit alerts for this task
        tx.execute(
            "UPDATE external_inspector_alerts
             SET state = 'closed', closed_at = ?1, closed_reason = 'offline_exit_reconciled', updated_at = ?1
             WHERE task_id = ?2 AND rule_code = 'stalled_draining_exit' AND state = 'open'",
            params![now, task_id],
        )?;
        let projection = super::object_projection::project_task_summary(&tx, task_id, &objective, None, now)?;
        tx.commit()?;
        Ok(json!({
            "task_id": task_id,
            "reconciled_leases": reconciled,
            "projection": projection,
        }))
    }

    /// W4-03: List open (or recent) External Inspector alerts for a workspace or specific task.
    pub fn list_external_inspector_alerts(
        &self,
        workspace_id: &str,
        task_id: Option<i64>,
    ) -> Result<Vec<Value>, Error> {
        let mut stmt = self.db.prepare(
            "SELECT a.id, a.workspace_id, a.task_id, a.rule_code, a.severity, a.state,
                    a.title, a.evidence_json, a.recommended_action, a.opened_at, a.updated_at,
                    p.task_display_code
             FROM external_inspector_alerts a
             LEFT JOIN task_effective_projection p ON p.task_id = a.task_id
             WHERE a.workspace_id = ?1
               AND a.state = 'open'
               AND (?2 IS NULL OR a.task_id = ?2 OR a.task_id IS NULL)
             ORDER BY CASE a.severity WHEN 'critical' THEN 0 WHEN 'warning' THEN 1 ELSE 2 END, a.updated_at DESC
             LIMIT 50",
        )?;
        let rows = stmt
            .query_map(params![workspace_id, task_id], |r| {
                let ev_raw: String = r.get(7)?;
                let evidence: Value = serde_json::from_str(&ev_raw).unwrap_or_else(|_| json!({}));
                Ok(json!({
                    "id": r.get::<_, String>(0)?,
                    "workspace_id": r.get::<_, String>(1)?,
                    "task_id": r.get::<_, Option<i64>>(2)?,
                    "rule_code": r.get::<_, String>(3)?,
                    "severity": r.get::<_, String>(4)?,
                    "state": r.get::<_, String>(5)?,
                    "title": r.get::<_, String>(6)?,
                    "evidence": evidence,
                    "recommended_action": r.get::<_, String>(8)?,
                    "opened_at": r.get::<_, i64>(9)?,
                    "updated_at": r.get::<_, i64>(10)?,
                    "task_display_code": r.get::<_, Option<String>>(11)?,
                }))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// W4-03: Global External Inspector supervision pass (invoked on 60s background timer).
    pub fn sweep_external_inspector(&mut self, now: i64) -> Result<Value, Error> {
        let tx = self.db.transaction()?;
        let workspaces: Vec<String> = {
            let mut stmt = tx.prepare("SELECT id FROM workspaces WHERE status = 'active'")?;
            stmt.query_map([], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?
        };

        let mut auto_reconciled = 0usize;
        let mut scanned_workspaces = 0usize;

        for ws in &workspaces {
            scanned_workspaces += 1;

            // Count online active nodes in workspace
            let online_nodes = count_online_nodes(&tx, ws, now)?;

            // Rule 1: `no_online_runner`
            let mut r1_keys = Vec::new();
            let stalled_pending: i64 = tx.query_row(
                "SELECT COUNT(*) FROM task_effective_projection p
                 JOIN task_scopes s ON s.task_id = p.task_id
                 JOIN tasks t ON t.id = p.task_id
                 WHERE s.workspace_id = ?1
                   AND p.effective_status = 'pending_dispatch'
                   AND (?2 - t.created_at) >= ?3",
                params![ws, now, NO_RUNNER_THRESHOLD_SECS],
                |r| r.get(0),
            )?;
            if online_nodes == 0 && stalled_pending > 0 {
                let key = format!("no_online_runner:{ws}");
                upsert_open_alert(
                    &tx,
                    ws,
                    None,
                    "no_online_runner",
                    &key,
                    "critical",
                    &format!("当前空间无在线执行机，{stalled_pending} 个待派发任务已等待超过 5 分钟"),
                    &json!({"online_nodes": 0, "stalled_pending_count": stalled_pending}),
                    "view_execution_nodes",
                    now,
                )?;
                r1_keys.push(key);
            }
            close_stale_alerts_not_in(&tx, ws, "no_online_runner", &r1_keys, "runner_online_or_queue_empty", now)?;

            // Rule 2: `leader_slot_starvation`
            let mut r2_keys = Vec::new();
            let queued_count: i64 = tx.query_row(
                "SELECT COUNT(*) FROM task_effective_projection p
                 JOIN task_scopes s ON s.task_id = p.task_id
                 WHERE s.workspace_id = ?1 AND p.effective_status = 'pending_dispatch'",
                [ws],
                |r| r.get(0),
            )?;
            if queued_count > 0 {
                let waiting_tasks: Vec<(i64, String)> = {
                    let mut stmt = tx.prepare(
                        "SELECT r.task_id, COALESCE(p.task_display_code, 'TSK-' || r.task_id)
                         FROM runtime_assist_requests r
                         JOIN task_effective_projection p ON p.task_id = r.task_id
                         WHERE r.workspace_id = ?1
                           AND r.state IN ('pending','in_progress','interrupted')
                           AND p.effective_status NOT IN ('suspended','completed','cancelled','closed','failed')
                           AND p.owner_runner_id IS NOT NULL
                           AND (?2 - r.updated_at) >= ?3",
                    )?;
                    stmt.query_map(params![ws, now, STARVATION_THRESHOLD_SECS], |r| {
                        Ok((r.get(0)?, r.get(1)?))
                    })?
                    .collect::<rusqlite::Result<_>>()?
                };
                for (tid, code) in waiting_tasks {
                    let key = format!("leader_slot_starvation:{ws}:{tid}");
                    upsert_open_alert(
                        &tx,
                        ws,
                        Some(tid),
                        "leader_slot_starvation",
                        &key,
                        "warning",
                        &format!("{code} 等待协助已超 10 分钟，同空间另有 {queued_count} 个待派发任务"),
                        &json!({"waiting_task_id": tid, "waiting_task_code": code, "queued_count": queued_count}),
                        "resolve_assist_or_pause",
                        now,
                    )?;
                    r2_keys.push(key);
                }
            }
            close_stale_alerts_not_in(&tx, ws, "leader_slot_starvation", &r2_keys, "starvation_cleared", now)?;

            // Rule 3: `repeated_no_progress`
            let mut r3_keys = Vec::new();
            let repeated_tasks: Vec<(i64, String, i64)> = {
                let mut stmt = tx.prepare(
                    "SELECT w.task_id, COALESCE(p.task_display_code, 'TSK-' || w.task_id), COUNT(e.id) AS cnt
                     FROM master_planning_work w
                     JOIN task_scopes s ON s.task_id = w.task_id
                     JOIN task_effective_projection p ON p.task_id = w.task_id
                     JOIN master_case_activity_workers a ON a.work_id = w.id
                     JOIN attempts e ON e.task_id = a.task_id
                     WHERE s.workspace_id = ?1
                       AND p.effective_status NOT IN ('suspended','completed','cancelled','closed','failed')
                       AND e.status = 'submitted' AND e.outcome = 'inconclusive'
                       AND NOT EXISTS(
                           SELECT 1 FROM runtime_assist_requests ra
                           WHERE ra.task_id = w.task_id AND ra.state IN ('resolved','resumed','closed')
                       )
                     GROUP BY w.task_id
                     HAVING COUNT(e.id) >= 2",
                )?;
                stmt.query_map([ws], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
                    .collect::<rusqlite::Result<_>>()?
            };
            for (tid, code, cnt) in repeated_tasks {
                let key = format!("repeated_no_progress:{ws}:{tid}");
                upsert_open_alert(
                    &tx,
                    ws,
                    Some(tid),
                    "repeated_no_progress",
                    &key,
                    "warning",
                    &format!("{code} 已连续 {cnt} 次无进展收尾，建议办理协助或范围裁决"),
                    &json!({"task_id": tid, "inconclusive_attempts": cnt}),
                    "open_assist_or_decide",
                    now,
                )?;
                r3_keys.push(key);
            }
            close_stale_alerts_not_in(&tx, ws, "repeated_no_progress", &r3_keys, "progress_restored", now)?;

            // Rule 4: `stalled_draining_exit`
            let mut r4_keys = Vec::new();
            let draining_tasks: Vec<(i64, String, String)> = {
                let mut stmt = tx.prepare(
                    "SELECT DISTINCT w.task_id, COALESCE(p.task_display_code, 'TSK-' || w.task_id), l.runner_id
                     FROM master_planning_unreconciled_leases l
                     JOIN master_planning_work w ON w.id = l.work_id
                     JOIN task_scopes s ON s.task_id = w.task_id
                     JOIN task_effective_projection p ON p.task_id = w.task_id
                     WHERE s.workspace_id = ?1 AND p.draining = 1",
                )?;
                stmt.query_map([ws], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
                    .collect::<rusqlite::Result<_>>()?
            };
            for (tid, code, runner_id) in draining_tasks {
                let (label, online, last_seen, node_state) = resolve_owner_node(&tx, &runner_id, now);
                if online {
                    continue;
                }
                let is_revoked_or_missing = node_state.is_none() || node_state.as_deref() == Some("revoked");
                if is_revoked_or_missing {
                    // Per 2026-12-07 ruling: revoked/abandoned nodes are auto-reconciled with system identity & basis
                    if reconcile_offline_exit_tx(
                        &tx,
                        tid,
                        "system:external-inspector",
                        "external_inspector",
                        &format!("自动核销已吊销/废弃节点（{label}）的卡滞退出占位"),
                        now,
                    )
                    .is_ok()
                    {
                        auto_reconciled += 1;
                    }
                    continue;
                }
                let offline_secs = last_seen.map(|ts| now.saturating_sub(ts)).unwrap_or(i64::MAX);
                if offline_secs >= STALLED_DRAINING_OFFLINE_SECS {
                    let key = format!("stalled_draining_exit:{ws}:{tid}");
                    upsert_open_alert(
                        &tx,
                        ws,
                        Some(tid),
                        "stalled_draining_exit",
                        &key,
                        "critical",
                        &format!("{code} 卡在退出待确认，原节点「{label}」已离线超 1 小时"),
                        &json!({
                            "task_id": tid,
                            "runner_id": runner_id,
                            "node_label": label,
                            "last_seen_at": last_seen
                        }),
                        "reconcile_offline_exit",
                        now,
                    )?;
                    r4_keys.push(key);
                }
            }
            close_stale_alerts_not_in(&tx, ws, "stalled_draining_exit", &r4_keys, "draining_cleared", now)?;

            // Rule 5: `stalled_in_progress` (TK-01)
            // Detect `in_progress` main tasks with no active lease/running attempt and no new observation over threshold.
            let mut r5_keys = Vec::new();
            let in_progress_tasks: Vec<(i64, String, i64, Option<String>)> = {
                let mut stmt = tx.prepare(
                    "SELECT p.task_id, COALESCE(p.task_display_code, 'TSK-' || p.task_id), t.created_at, p.owner_runner_id
                     FROM task_effective_projection p
                     JOIN task_scopes s ON s.task_id = p.task_id
                     JOIN tasks t ON t.id = p.task_id
                     WHERE s.workspace_id = ?1
                       AND p.effective_status = 'in_progress'
                       AND p.draining = 0
                       AND NOT EXISTS(
                           SELECT 1 FROM task_lifecycle_exclusive_children ec WHERE ec.child_task_id = p.task_id
                       )",
                )?;
                stmt.query_map([ws], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
                    .collect::<rusqlite::Result<_>>()?
            };
            for (tid, code, created_at, owner_runner_id) in in_progress_tasks {
                let has_live_attempt: bool = tx.query_row(
                    "SELECT EXISTS(
                        SELECT 1 FROM attempts a
                        WHERE a.status IN ('claimed','loaded','running')
                          AND a.lease_expires_at > ?2
                          AND (a.task_id = ?1
                               OR a.task_id IN (SELECT child_task_id FROM task_lifecycle_exclusive_children WHERE parent_task_id = ?1))
                    )",
                    params![tid, now],
                    |r| r.get(0),
                )?;
                let has_live_planning: bool = tx.query_row(
                    "SELECT EXISTS(
                        SELECT 1 FROM master_planning_work w
                        JOIN master_planning_leases l ON l.work_id = w.id
                        WHERE w.task_id = ?1 AND w.state = 'ready'
                          AND l.expires_at > ?2
                          AND NOT EXISTS(SELECT 1 FROM master_planning_results r WHERE r.work_id = w.id AND r.generation = l.generation)
                    )",
                    params![tid, now],
                    |r| r.get(0),
                )?;
                if has_live_attempt || has_live_planning {
                    continue;
                }
                let last_activity: i64 = tx.query_row(
                    "SELECT MAX(ts) FROM (
                        SELECT ?2 AS ts
                        UNION ALL
                        SELECT MAX(e.at) FROM events e
                         WHERE e.task_id = ?1
                            OR e.task_id IN (SELECT child_task_id FROM task_lifecycle_exclusive_children WHERE parent_task_id = ?1)
                        UNION ALL
                        SELECT MAX(o.created_at) FROM agent_observation_events o WHERE o.task_id = ?1
                        UNION ALL
                        SELECT MAX(r.submitted_at) FROM master_planning_results r
                         JOIN master_planning_work w ON w.id = r.work_id WHERE w.task_id = ?1
                    )",
                    params![tid, created_at],
                    |r| r.get::<_, Option<i64>>(0),
                )?.unwrap_or(created_at);
                let idle_secs = now.saturating_sub(last_activity);
                if idle_secs >= STALLED_IN_PROGRESS_SECS {
                    let has_plan_no_child: bool = tx.query_row(
                        "SELECT EXISTS(
                            SELECT 1 FROM master_planning_work w
                            JOIN master_planning_results r ON r.work_id = w.id AND r.manifest_digest = w.digest
                            WHERE w.task_id = ?1 AND w.state = 'ready'
                              AND NOT EXISTS(SELECT 1 FROM master_case_activity_workers a WHERE a.work_id = w.id)
                        )",
                        [tid],
                        |r| r.get(0),
                    )?;
                    let idle_mins = idle_secs / 60;
                    let stage_hint = if has_plan_no_child {
                        "规划提案已提交但尚未生成执行子任务"
                    } else {
                        "当前无活跃执行租约且无新观测进展"
                    };
                    let key = format!("stalled_in_progress:{ws}:{tid}");
                    upsert_open_alert(
                        &tx,
                        ws,
                        Some(tid),
                        "stalled_in_progress",
                        &key,
                        "warning",
                        &format!("{code} 处于进行中已超过 {idle_mins} 分钟无进展（{stage_hint}）"),
                        &json!({
                            "task_id": tid,
                            "task_code": code,
                            "last_activity_at": last_activity,
                            "idle_seconds": idle_secs,
                            "plan_without_worker": has_plan_no_child,
                            "owner_runner_id": owner_runner_id,
                        }),
                        "inspect_or_pause_task",
                        now,
                    )?;
                    r5_keys.push(key);
                }
            }
            close_stale_alerts_not_in(&tx, ws, "stalled_in_progress", &r5_keys, "progress_resumed_or_exited", now)?;

            // W3-R4 fallback: if a direct-spawned assist worker hit abnormal terminal state (stopped/expired/failed)
            // without verifying login, mark assist `interrupted` and wake Leader so the main task never silently hangs.
            let stalled_assists: Vec<(String, i64, i64)> = {
                let mut stmt = tx.prepare(
                    "SELECT r.id, r.task_id, w.id
                     FROM runtime_assist_requests r
                     JOIN master_planning_work w ON w.task_id = r.task_id AND w.state = 'ready'
                     WHERE r.workspace_id = ?1
                       AND r.state IN ('resolved', 'in_progress')
                       AND EXISTS(
                           SELECT 1 FROM master_case_activity_workers a
                           JOIN attempts e ON e.task_id = a.task_id
                           WHERE a.work_id = w.id
                             AND (a.activity_id LIKE 'browser-followup-assist-%' OR a.activity_id LIKE 'browser-followup-leader-assist-%')
                             AND e.status IN ('stopped', 'expired', 'failed')
                       )
                       AND NOT EXISTS(
                           SELECT 1 FROM master_case_activity_workers a
                           JOIN tasks t ON t.id = a.task_id
                           WHERE a.work_id = w.id
                             AND (a.activity_id LIKE 'browser-followup-assist-%' OR a.activity_id LIKE 'browser-followup-leader-assist-%')
                             AND t.status IN ('received','ready','claimed','loaded','running')
                       )",
                )?;
                stmt.query_map([ws], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
                    .collect::<rusqlite::Result<_>>()?
            };
            for (aid, _tid, work_id) in stalled_assists {
                let latest_gen: i64 = tx
                    .query_row(
                        "SELECT COALESCE(MAX(generation), 0) FROM master_planning_leases WHERE work_id = ?1",
                        [work_id],
                        |r| r.get(0),
                    )
                    .unwrap_or(0);
                tx.execute(
                    "UPDATE runtime_assist_requests
                     SET state = 'interrupted',
                         resumed_work_generation = ?1,
                         verification_summary = '续跑子任务异常中断，已自动退回待恢复并唤醒规划兜底',
                         version = version + 1,
                         updated_at = ?2
                     WHERE id = ?3",
                    params![latest_gen + 1, now, aid],
                )?;
                let _ = tx.execute(
                    "UPDATE master_planning_dispatch
                     SET version = version + 1, opened_at = ?1, deadline = ?2, reason = 'runtime_assist_worker_abnormal_fallback'
                     WHERE work_id = ?3",
                    params![now, now + 60, work_id],
                );
            }
        }

        tx.commit()?;
        Ok(json!({
            "scanned_workspaces": scanned_workspaces,
            "auto_reconciled": auto_reconciled
        }))
    }
}

fn count_online_nodes(db: &Connection, workspace_id: &str, now: i64) -> Result<usize, Error> {
    let mut stmt = db.prepare(
        "SELECT id FROM execution_nodes WHERE workspace_id = ?1 AND state = 'active'",
    )?;
    let ids: Vec<String> = stmt
        .query_map([workspace_id], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let mut online = 0;
    for id in ids {
        if resolve_owner_node(db, &id, now).1 {
            online += 1;
        }
    }
    Ok(online)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup_store() -> (tempfile::TempDir, Store) {
        let tmp = tempfile::tempdir().unwrap();
        let store = Store::open(&tmp.path().join("s124.sqlite"), tmp.path().join("evidence")).unwrap();
        store
            .db
            .execute_batch(
                "INSERT INTO workspaces(id,organization_id) VALUES('ws1','org1');
                 INSERT INTO workspace_projects(workspace_id,id,display_name) VALUES('ws1','p1','项目一');",
            )
            .unwrap();
        (tmp, store)
    }

    #[test]
    fn offline_reconcile_blocks_online_node_and_reconciles_offline_node() {
        let (_tmp, mut store) = setup_store();
        store
            .db
            .execute_batch(
                "PRAGMA foreign_keys = OFF;
                 INSERT INTO execution_nodes(id,node_name,workspace_id,project_id,legacy_project_id,roles,capabilities,package_sha256,authorized_by,state,created_at)
                 VALUES('node-live','在线规划机','ws1','p1','p1','[]','[]','sha','u1','active',100),
                       ('node-dead','离线规划机 B','ws1','p1','p1','[]','[]','sha','u1','active',100);
                 INSERT INTO execution_node_inspector_readiness(node_id,token_sha256,seen_at)
                 VALUES('node-live','tok1',1000),('node-dead','tok2',100);
                 INSERT INTO tasks(id,project_id,source,external_id,objective,status,created_at,role_id)
                 VALUES(17,'p1','master','ext-17','卡滞任务','received',100,'test-leader'),
                       (18,'p1','master','ext-18','在线任务','received',100,'test-leader');
                 INSERT INTO task_scopes(task_id,workspace_id,delivery_project_id,origin_workspace_id,origin_delivery_project_id,scope_version)
                 VALUES(17,'ws1','p1','ws1','p1',1),(18,'ws1','p1','ws1','p1',1);
                 INSERT INTO master_planning_work(id,intake_key,ordinal,attribution_version,task_id,scope_version,manifest,digest,created_by,created_at,state)
                 VALUES(10,'ik17',1,1,17,1,'{}','d17','u1',100,'ready'),
                       (11,'ik18',1,1,18,1,'{}','d18','u1',100,'ready');
                 INSERT INTO master_planning_leases(work_id,generation,runner_id,binding_digest,manifest_digest,acquired_at,expires_at,loaded_at,accepted_at)
                 VALUES(10,1,'node-dead','bd','d17',100,220,100,100),
                       (11,1,'node-live','bd','d18',990,1110,990,990);
                 INSERT INTO task_lifecycle_requests(task_id,version,scope_version,request_key,action,previous_status,actor_id,authority,requested_at,request)
                 VALUES(17,1,1,'rk-17','cancel','received','admin','editor',200,'{}'),
                       (18,1,1,'rk-18','cancel','received','admin','editor',995,'{}');
                 PRAGMA foreign_keys = ON;",
            )
            .unwrap();

        // Online node MUST be rejected (409 Conflict)
        let err = store.reconcile_offline_exit(
            18,
            "admin-1",
            "workbench",
            ReconcileOfflineExitInput {
                reason: "try on online".into(),
                expected_version: Some(1),
            },
            1010,
        );
        assert!(matches!(err, Err(Error::Conflict(_))));

        // Offline node succeeds without forging master_planning_exit_receipts
        let res = store
            .reconcile_offline_exit(
                17,
                "admin-1",
                "workbench",
                ReconcileOfflineExitInput {
                    reason: "原节点已永久下线".into(),
                    expected_version: Some(1),
                },
                5000,
            )
            .unwrap();
        assert_eq!(res["reconciled_leases"], 1);
        assert_eq!(res["projection"]["draining"], false);
        let forged: i64 = store
            .db
            .query_row("SELECT COUNT(*) FROM master_planning_exit_receipts", [], |r| r.get(0))
            .unwrap();
        assert_eq!(forged, 0);
    }

    #[test]
    fn external_inspector_rules_trigger_auto_reconcile_and_auto_close() {
        let (_tmp, mut store) = setup_store();
        store
            .db
            .execute_batch(
                "PRAGMA foreign_keys = OFF;
                 INSERT INTO tasks(id,project_id,source,external_id,objective,status,created_at,role_id)
                 VALUES(5,'p1','master','ext-5','废弃宿主任务','received',100,'test-leader'),
                       (20,'p1','master','ext-20','排队任务','received',100,'test-leader');
                 INSERT INTO task_scopes(task_id,workspace_id,delivery_project_id,origin_workspace_id,origin_delivery_project_id,scope_version)
                 VALUES(5,'ws1','p1','ws1','p1',1),(20,'ws1','p1','ws1','p1',1);
                 INSERT INTO master_planning_work(id,intake_key,ordinal,attribution_version,task_id,scope_version,manifest,digest,created_by,created_at,state)
                 VALUES(5,'ik5',1,1,5,1,'{}','d5','u1',100,'ready');
                 INSERT INTO master_planning_leases(work_id,generation,runner_id,binding_digest,manifest_digest,acquired_at,expires_at,loaded_at,accepted_at)
                 VALUES(5,1,'legacy-abandoned-node','bd','d5',100,220,100,100);
                 INSERT INTO task_lifecycle_requests(task_id,version,scope_version,request_key,action,previous_status,actor_id,authority,requested_at,request)
                 VALUES(5,1,1,'rk-5','cancel','received','admin','editor',150,'{}');
                 PRAGMA foreign_keys = ON;",
            )
            .unwrap();

        let summary = store.sweep_external_inspector(1000).unwrap();
        // Task #5 (abandoned node) was auto-reconciled!
        assert_eq!(summary["auto_reconciled"], 1);

        // Rule 1 (`no_online_runner`) opened for task #20
        let alerts = store.list_external_inspector_alerts("ws1", None).unwrap();
        assert!(alerts.iter().any(|a| a["rule_code"] == "no_online_runner"));

        // Bring an online node up -> next sweep auto-closes `no_online_runner`!
        store
            .db
            .execute_batch(
                "PRAGMA foreign_keys = OFF;
                 INSERT INTO execution_nodes(id,node_name,workspace_id,project_id,legacy_project_id,roles,capabilities,package_sha256,authorized_by,state,created_at)
                 VALUES('node-up','新执行机','ws1','p1','p1','[]','[]','sha','u1','active',1000);
                 INSERT INTO execution_node_inspector_readiness(node_id,token_sha256,seen_at) VALUES('node-up','t',1010);
                 PRAGMA foreign_keys = ON;",
            )
            .unwrap();
        store.sweep_external_inspector(1020).unwrap();
        let alerts_after = store.list_external_inspector_alerts("ws1", None).unwrap();
        assert!(!alerts_after.iter().any(|a| a["rule_code"] == "no_online_runner"));
    }

    #[test]
    fn external_inspector_detects_stalled_in_progress_and_skips_suspended_starvation() {
        let (_tmp, mut store) = setup_store();
        store
            .db
            .execute_batch(
                "PRAGMA foreign_keys = OFF;
                 INSERT INTO tasks(id,project_id,source,external_id,objective,status,created_at,role_id)
                 VALUES(21,'p1','master','ext-21','已挂起任务','received',100,'test-leader'),
                       (31,'p1','master','ext-31','卡住进行中任务','received',100,'test-leader'),
                       (32,'p1','master','ext-32','排队任务','received',100,'test-leader');
                 INSERT INTO task_scopes(task_id,workspace_id,delivery_project_id,origin_workspace_id,origin_delivery_project_id,scope_version)
                 VALUES(21,'ws1','p1','ws1','p1',1),(31,'ws1','p1','ws1','p1',1),(32,'ws1','p1','ws1','p1',1);
                 -- Task 21 is suspended (released slot) but still has an old open assist row -> must NOT trigger leader_slot_starvation
                 INSERT INTO task_lifecycle_requests(task_id,version,scope_version,request_key,action,previous_status,actor_id,authority,requested_at,request)
                 VALUES(21,1,1,'rk-21','pause','received','admin','editor',150,'{}');
                 INSERT INTO runtime_assist_requests(id,workspace_id,project_id,task_id,activity_id,target_origin,target_url,kind,state,version,created_at,updated_at)
                 VALUES('assist-21','ws1','p1',21,'case-scope','http://127.0.0.1:8791','http://127.0.0.1:8791/workbench','login','interrupted',1,100,100);
                 -- Task 31 is in_progress with submitted planning result and expired lease, zero worker child tasks
                 INSERT INTO master_planning_work(id,intake_key,ordinal,attribution_version,task_id,scope_version,manifest,digest,created_by,created_at,state)
                 VALUES(15,'ik31',1,1,31,1,'{}','d31','u1',100,'ready');
                 INSERT INTO master_planning_leases(work_id,generation,runner_id,binding_digest,manifest_digest,acquired_at,expires_at,loaded_at,accepted_at)
                 VALUES(15,1,'node-live','bd','d31',100,220,100,100);
                 INSERT INTO master_planning_results(work_id,generation,manifest_digest,proposal_digest,proposal,submitted_at)
                 VALUES(15,1,'d31','pd31','[]',120);
                 PRAGMA foreign_keys = ON;",
            )
            .unwrap();

        // At now = 1000 (>10 min since last activity 120):
        // - Task 21 (suspended) must NOT trigger leader_slot_starvation
        // - Task 31 (in_progress, silent) MUST trigger stalled_in_progress
        store.sweep_external_inspector(1000).unwrap();
        let alerts = store.list_external_inspector_alerts("ws1", None).unwrap();
        assert!(!alerts.iter().any(|a| a["rule_code"] == "leader_slot_starvation" && a["task_id"] == 21));
        let stalled = alerts
            .iter()
            .find(|a| a["rule_code"] == "stalled_in_progress" && a["task_id"] == 31)
            .expect("expected stalled_in_progress alert for task 31");
        assert_eq!(stalled["evidence"]["plan_without_worker"], true);

        // Once a fresh event arrives for task 31 at t=990, next sweep at 1050 auto-closes stalled_in_progress
        store
            .db
            .execute(
                "INSERT INTO events(task_id,attempt_id,kind,at) VALUES(31,NULL,'worker_dispatched',990)",
                [],
            )
            .unwrap();
        store.sweep_external_inspector(1050).unwrap();
        let alerts_after = store.list_external_inspector_alerts("ws1", None).unwrap();
        assert!(!alerts_after.iter().any(|a| a["rule_code"] == "stalled_in_progress" && a["task_id"] == 31));
    }
}
