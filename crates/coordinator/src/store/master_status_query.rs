//! Unified identifier resolution and shared read-only status query engine (Master v1.2 · Gaps A & B).
//! Shared by both the deterministic `/status` fast path and semantic `action = "progress"` so
//! slash commands and natural-language queries never drift in projection semantics.

use rusqlite::{Connection, OptionalExtension, params};

use super::{
    Error, delegation, intake_profiles, master_assist_bridge, master_case_planning,
    object_projection, public_id, runtime_assist, workbench_overview::VISIBLE_TASK,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ResolvedRef {
    Case(i64),
    Task(i64),
}

#[derive(Debug, Clone)]
pub(crate) struct StatusQueryResult {
    pub reply: String,
    pub task_id: Option<i64>,
    pub case_id: Option<i64>,
}

fn is_uuid(token: &str) -> bool {
    let bytes = token.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    bytes.iter().enumerate().all(|(i, b)| match i {
        8 | 13 | 18 | 23 => *b == b'-',
        _ => b.is_ascii_hexdigit(),
    })
}

/// Extract a normalized lookup token from user input, tolerating prefixes (`case`, `task`,
/// `受理单`, `单号`, `任务`), `#` with spaces around it, and full-width spaces/colons.
pub(crate) fn extract_ref_token(raw: &str) -> (Option<&'static str>, String) {
    let mut s = raw.trim();
    let mut kind_hint: Option<&'static str> = None;
    loop {
        let lower = s.to_ascii_lowercase();
        let next = if lower.starts_with("case")
            && s[4..].starts_with(|c: char| c.is_whitespace() || matches!(c, '#' | ':' | '：'))
        {
            kind_hint = Some("case");
            Some(&s[4..])
        } else if lower.starts_with("task")
            && s[4..].starts_with(|c: char| c.is_whitespace() || matches!(c, '#' | ':' | '：'))
        {
            kind_hint = Some("task");
            Some(&s[4..])
        } else if let Some(rest) = s
            .strip_prefix("受理单号")
            .or_else(|| s.strip_prefix("受理单"))
            .or_else(|| s.strip_prefix("受理"))
            .or_else(|| s.strip_prefix("单号"))
        {
            kind_hint = Some("case");
            Some(rest)
        } else if let Some(rest) = s
            .strip_prefix("任务号")
            .or_else(|| s.strip_prefix("主任务"))
            .or_else(|| s.strip_prefix("任务"))
        {
            kind_hint = Some("task");
            Some(rest)
        } else {
            None
        };
        match next {
            Some(rest) => {
                s = rest.trim_start_matches(|c: char| {
                    c.is_whitespace() || matches!(c, '#' | ':' | '：' | '　')
                });
            }
            None => break,
        }
    }
    s = s.trim_start_matches(|c: char| c.is_whitespace() || matches!(c, '#' | ':' | '：' | '　'));
    let token = s
        .split(|c: char| {
            c.is_whitespace() || matches!(c, ',' | '，' | ';' | '；' | '。' | '？' | '?' | '!' | '！' | '）' | ')')
        })
        .next()
        .unwrap_or("")
        .trim();
    (kind_hint, token.to_owned())
}

/// Resolve any supported public/internal reference (`case UUID`, `task UUID`, `REQ-xxxx`,
/// `TSK-xxxx`, `#id`, `case # id`) into a concrete `ResolvedRef`.
pub(crate) fn resolve_reference(db: &Connection, raw: &str) -> Result<Option<ResolvedRef>, Error> {
    let (hint, token) = extract_ref_token(raw);
    if token.is_empty() {
        return Ok(None);
    }
    let lower = token.to_ascii_lowercase();

    // 1. Display codes: REQ-0020 / TSK-0038
    if let Some(num) = lower
        .strip_prefix("req-")
        .and_then(|n| n.parse::<i64>().ok())
        .filter(|n| *n > 0)
    {
        let exists: bool = db
            .query_row("SELECT EXISTS(SELECT 1 FROM master_cases WHERE id=?1)", [num], |r| r.get(0))
            .unwrap_or(false);
        return Ok(exists.then_some(ResolvedRef::Case(num)));
    }
    if let Some(num) = lower
        .strip_prefix("tsk-")
        .and_then(|n| n.parse::<i64>().ok())
        .filter(|n| *n > 0)
    {
        let exists: bool = db
            .query_row("SELECT EXISTS(SELECT 1 FROM tasks WHERE id=?1)", [num], |r| r.get(0))
            .unwrap_or(false);
        return Ok(exists.then_some(ResolvedRef::Task(num)));
    }

    // 2. 36-char UUID (case or task)
    if is_uuid(&lower) {
        let row: Option<(String, i64)> = db
            .query_row(
                "SELECT kind, local_id FROM master_public_ids WHERE public_id = ?1 AND kind IN ('case','task') LIMIT 1",
                [&lower],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        return Ok(row.map(|(kind, id)| {
            if kind == "task" {
                ResolvedRef::Task(id)
            } else {
                ResolvedRef::Case(id)
            }
        }));
    }

    // 3. Bare positive numeric ID (e.g. legacy `case #20`, `#38`, `task #38`)
    if let Ok(num) = token.parse::<i64>()
        && num > 0
    {
        if hint == Some("task") {
            let exists: bool = db
                .query_row("SELECT EXISTS(SELECT 1 FROM tasks WHERE id=?1)", [num], |r| r.get(0))
                .unwrap_or(false);
            if exists {
                return Ok(Some(ResolvedRef::Task(num)));
            }
        }
        let case_exists: bool = db
            .query_row("SELECT EXISTS(SELECT 1 FROM master_cases WHERE id=?1)", [num], |r| r.get(0))
            .unwrap_or(false);
        if case_exists {
            return Ok(Some(ResolvedRef::Case(num)));
        }
        let task_exists: bool = db
            .query_row("SELECT EXISTS(SELECT 1 FROM tasks WHERE id=?1)", [num], |r| r.get(0))
            .unwrap_or(false);
        if task_exists {
            return Ok(Some(ResolvedRef::Task(num)));
        }
    }

    // 4. Embedded UUID or REQ-/TSK- anywhere in a natural-language sentence
    for word in raw.split(|c: char| {
        c.is_whitespace()
            || matches!(
                c,
                ',' | '，' | ';' | '；' | '。' | '？' | '?' | '!' | '！' | ':' | '：' | '(' | ')' | '（' | '）' | '「' | '」' | '"' | '\''
            )
    }) {
        let w = word.trim().trim_start_matches('#');
        let wl = w.to_ascii_lowercase();
        if is_uuid(&wl) || wl.starts_with("req-") || wl.starts_with("tsk-") {
            if let Some(found) = resolve_reference(db, w)? {
                return Ok(Some(found));
            }
        }
    }

    Ok(None)
}

fn looks_like_id_attempt(raw: &str) -> bool {
    let (_, tok) = extract_ref_token(raw);
    let lower = tok.to_ascii_lowercase();
    is_uuid(&lower)
        || lower.starts_with("req-")
        || lower.starts_with("tsk-")
        || (tok.chars().all(|c| c.is_ascii_digit()) && !tok.is_empty())
        || raw.trim_start().starts_with('#')
        || raw.to_ascii_lowercase().starts_with("case ")
        || raw.to_ascii_lowercase().starts_with("task ")
}

pub(crate) fn is_superadmin(db: &Connection, actor: &str) -> bool {
    db.query_row(
        "SELECT COALESCE(superadministrator, 0) FROM workbench_accounts WHERE principal_id = ?1 AND active = 1 AND deleted_at IS NULL",
        [actor],
        |r| r.get::<_, i64>(0),
    )
    .optional()
    .ok()
    .flatten()
    .unwrap_or(0)
        != 0
}

pub(crate) fn can_read_task(db: &Connection, actor: &str, workspace: &str, task_id: i64, superadmin: bool) -> bool {
    if superadmin {
        return db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM task_scopes WHERE task_id = ?1 AND workspace_id = ?2)",
                params![task_id, workspace],
                |r| r.get(0),
            )
            .unwrap_or(false);
    }
    let sql = format!(
        "SELECT EXISTS(
            SELECT 1 FROM tasks t
            JOIN task_scopes s ON s.task_id = t.id
            JOIN workspaces w ON w.id = s.workspace_id
            WHERE t.id = ?2 AND s.workspace_id = ?3 AND {VISIBLE_TASK}
        )"
    );
    if db
        .query_row(&sql, params![actor, task_id, workspace], |r| r.get::<_, bool>(0))
        .unwrap_or(false)
    {
        return true;
    }
    // Also allow the original case initiator in the same workspace
    db.query_row(
        "SELECT EXISTS(
            SELECT 1 FROM master_case_main_tasks m
            JOIN master_cases c ON c.id = m.case_id
            JOIN master_intakes i USING(intake_key)
            WHERE m.task_id = ?1 AND i.workspace_id = ?2 AND i.principal_id = ?3 AND i.conflicted = 0
        )",
        params![task_id, workspace, actor],
        |r| r.get(0),
    )
    .unwrap_or(false)
}

fn can_read_case(db: &Connection, actor: &str, workspace: &str, case_id: i64, superadmin: bool) -> bool {
    let belongs_ws: bool = db
        .query_row(
            "SELECT EXISTS(
                SELECT 1 FROM master_cases c
                JOIN master_intakes i USING(intake_key)
                WHERE c.id = ?1 AND i.workspace_id = ?2 AND i.conflicted = 0
            )",
            params![case_id, workspace],
            |r| r.get(0),
        )
        .unwrap_or(false);
    if !belongs_ws {
        return false;
    }
    if superadmin {
        return true;
    }
    let is_initiator: bool = db
        .query_row(
            "SELECT EXISTS(
                SELECT 1 FROM master_cases c
                JOIN master_intakes i USING(intake_key)
                WHERE c.id = ?1 AND i.workspace_id = ?2 AND i.principal_id = ?3 AND i.conflicted = 0
            )",
            params![case_id, workspace, actor],
            |r| r.get(0),
        )
        .unwrap_or(false);
    if is_initiator {
        return true;
    }
    if let Ok(Some(task_id)) = db
        .query_row(
            "SELECT task_id FROM master_case_main_tasks WHERE case_id = ?1 LIMIT 1",
            [case_id],
            |r| r.get::<_, i64>(0),
        )
        .optional()
    {
        return can_read_task(db, actor, workspace, task_id, false);
    }
    false
}

fn human_idle(secs: i64) -> String {
    if secs < 60 {
        "不到 1 分钟".into()
    } else if secs < 3600 {
        format!("{} 分钟", secs / 60)
    } else if secs < 86400 {
        format!("{} 小时 {} 分钟", secs / 3600, (secs % 3600) / 60)
    } else {
        format!("{} 天 {} 小时", secs / 86400, (secs % 86400) / 3600)
    }
}

fn quality_label(verdict: &str) -> Option<&'static str> {
    match verdict {
        "passed" => Some("通过"),
        "failed" => Some("未通过"),
        "unverified" => Some("待核实"),
        _ => None,
    }
}

fn render_task_detail(
    db: &Connection,
    task_id: i64,
    case_id_hint: Option<i64>,
    now: i64,
) -> Result<StatusQueryResult, Error> {
    let objective: String = db
        .query_row("SELECT objective FROM tasks WHERE id = ?1", [task_id], |r| r.get(0))
        .unwrap_or_default();
    let proj = object_projection::project_task_summary(db, task_id, &objective, None, now)?;
    let display_code = proj["display_code"].as_str().unwrap_or("TSK");
    let task_uuid = proj["public_id"]
        .as_str()
        .map(str::to_owned)
        .or_else(|| public_id(db, "task", task_id).ok())
        .unwrap_or_default();
    let status_label = proj["effective_status_label"].as_str().unwrap_or("处理中");
    let eff_status = proj["effective_status"].as_str().unwrap_or("");
    let title = proj["title"].as_str().unwrap_or("");
    let owner_label = proj["owner"]["label"].as_str().unwrap_or("待分派");

    let resolved_case_id = case_id_hint.or_else(|| proj["origin_case"]["case_id"].as_i64());
    let mut lines = Vec::new();
    if let Some(cid) = resolved_case_id {
        let case_uuid = proj["origin_case"]["public_id"]
            .as_str()
            .map(str::to_owned)
            .or_else(|| public_id(db, "case", cid).ok())
            .unwrap_or_default();
        let case_code = proj["origin_case"]["display_code"]
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| format!("REQ-{cid:04}"));
        lines.push(format!("受理单号：{case_uuid}（{case_code}）"));
    }

    let mut head = format!("任务：{display_code}（{task_uuid}） · {status_label}");
    if let Some(ql) = proj["quality_verdict"].as_str().and_then(quality_label) {
        head.push_str(&format!(" · 结论：{ql}"));
    }
    lines.push(head);
    if !title.is_empty() {
        let short_title: String = title.chars().take(80).collect();
        lines.push(format!("目标：{short_title}"));
    }

    // Progress & stall transparency (TK-01)
    let prog = &proj["progress_activity"];
    let stage_label = prog["stage_label"].as_str().unwrap_or("");
    let stalled = prog["stalled"].as_bool().unwrap_or(false);
    let idle_secs = prog["idle_seconds"].as_i64().unwrap_or(0);
    if !matches!(eff_status, "completed" | "cancelled" | "closed") {
        if stalled {
            lines.push(format!(
                "当前进展：疑似停滞（已无进展 {}，阶段：{}） · 负责节点：{}",
                human_idle(idle_secs),
                stage_label,
                owner_label
            ));
        } else if !stage_label.is_empty() {
            lines.push(format!(
                "当前进展：{}（最近活跃 {}前） · 负责节点：{}",
                stage_label,
                human_idle(idle_secs),
                owner_label
            ));
        }
    } else {
        lines.push(format!("负责节点：{owner_label}"));
    }

    // Action badge / active runtime assist (with direct DingTalk reply guidance)
    let active_assist_id: Option<String> = db
        .query_row(
            "SELECT id FROM runtime_assist_requests
             WHERE task_id = ?1 AND state IN ('pending','interrupted','in_progress','verifying')
             ORDER BY updated_at DESC LIMIT 1",
            [task_id],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(aid) = active_assist_id
        && let Some(item) = master_assist_bridge::load_assist_item(db, &aid)?
    {
        let kind_zh = match item.kind.as_str() {
            "login" => "登录协助",
            "material" => "补充材料",
            _ => "业务裁决",
        };
        let quick_hint = if item.kind == "login" && !item.identities.is_empty() {
            format!(
                "可回复「协助 {} 使用项目默认账号」或「协助 {} 跳过」，也可在工作台办理",
                item.task_display_code, item.task_display_code
            )
        } else if item.kind == "login" {
            format!(
                "请前往工作台安全录入账号/手动登录，或回复「协助 {} 跳过」",
                item.task_display_code
            )
        } else if item.kind == "material" {
            format!(
                "可回复「协助 {} 补充材料：<说明>」或「协助 {} 跳过」",
                item.task_display_code, item.task_display_code
            )
        } else {
            format!(
                "可回复「协助 {} 裁决：<结论>」或「协助 {} 跳过」",
                item.task_display_code, item.task_display_code
            )
        };
        lines.push(format!("待处理协助：{kind_zh}（{quick_hint}）"));
    } else if let Some(badge) = proj["action_badge"]["label"].as_str() {
        lines.push(format!("待处理事项：{badge}（可前往工作台任务详情办理）"));
    }

    // Recent desensitized Leader/Worker collaboration timeline milestones (W6 collect_task_timeline)
    if let Ok(timeline) = runtime_assist::collect_task_timeline_opt(db, None, task_id)
        && !timeline.is_empty()
    {
        let mut recent_lines = Vec::new();
        for ev in timeline.iter().take(2) {
            let role = ev["role"].as_str().unwrap_or("协作");
            let ev_title = ev["title"].as_str().unwrap_or("");
            let ev_detail = ev["detail"].as_str().unwrap_or("");
            let short_detail: String = ev_detail.chars().take(72).collect();
            if !ev_title.is_empty() {
                recent_lines.push(format!("• [{role}] {ev_title}：{short_detail}"));
            }
        }
        if !recent_lines.is_empty() {
            lines.push("最近协作进展：".to_owned());
            lines.extend(recent_lines);
        }
    }

    // Open External Inspector alerts bound to this task
    let mut al_stmt = db.prepare(
        "SELECT title FROM external_inspector_alerts
         WHERE task_id = ?1 AND state = 'open'
         ORDER BY CASE severity WHEN 'critical' THEN 0 WHEN 'warning' THEN 1 ELSE 2 END, updated_at DESC
         LIMIT 2",
    )?;
    let alert_titles: Vec<String> = al_stmt
        .query_map([task_id], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    for t in alert_titles {
        lines.push(format!("外部监督提醒：{t}"));
    }

    // Final completion summary or live delegation summary
    if let Ok(Some(summary)) = master_case_planning::summary(db, task_id) {
        let verdict = if summary["outcome"] == "passed" { "通过" } else { "未通过" };
        if summary["kind"] == "browser_exploration" {
            lines.push(format!(
                "结案摘要：只读探索已核对 {} 项，仅限本次只读范围。",
                summary["verified"]
            ));
        } else if summary["kind"] == "agent_exec_v1" {
            let summary_text = summary["decision"]["summary"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("已完成通用智能体测试验证");
            lines.push(format!(
                "结案摘要：验证{verdict}（已核验 {} / {} 项）。{summary_text}",
                summary["verified"], summary["total"]
            ));
        } else if summary["total"].is_number() {
            lines.push(format!(
                "结案摘要：验证{verdict}，共 {} 项，通过 {} 项。",
                summary["total"], summary["passed"]
            ));
        }
    } else if !matches!(eff_status, "completed" | "cancelled" | "closed") {
        if let Ok(del) = delegation::summary(db, task_id, resolved_case_id, now) {
            let trimmed = del.trim();
            if !trimmed.is_empty() {
                lines.push(trimmed.to_owned());
            }
        }
    }

    Ok(StatusQueryResult {
        reply: lines.join("\n"),
        task_id: Some(task_id),
        case_id: resolved_case_id,
    })
}

fn render_pending_case_detail(
    db: &Connection,
    workspace: &str,
    case_id: i64,
    now: i64,
) -> Result<StatusQueryResult, Error> {
    let case_uuid = public_id(db, "case", case_id)?;
    let case_code = format!("REQ-{case_id:04}");
    let title: String = db
        .query_row("SELECT title FROM master_cases WHERE id = ?1", [case_id], |r| r.get(0))
        .unwrap_or_default();
    let rules = intake_profiles::active(db, now)?;
    let basis = intake_profiles::load_basis(db, case_id, &rules.rules_version)?;
    let pname: Option<String> = basis.project_id.as_deref().and_then(|pid| {
        db.query_row(
            "SELECT COALESCE(display_name, id) FROM workspace_projects WHERE workspace_id = ?1 AND id = ?2",
            params![workspace, pid],
            |r| r.get(0),
        )
        .optional()
        .ok()
        .flatten()
    });
    let vault_ready = basis
        .project_id
        .as_deref()
        .map(|pid| intake_profiles::project_has_credentials(db, workspace, pid))
        .transpose()?
        .unwrap_or(false);
    let readiness = intake_profiles::evaluate_readiness(&rules, &basis, vault_ready);
    let proj_text =
        intake_profiles::format_state_projection(&case_uuid, &basis, pname.as_deref(), &readiness);
    let mut lines = vec![format!("受理单号：{case_uuid}（{case_code}） · 状态：待补齐后建单")];
    if !title.is_empty() {
        let short_t: String = title.chars().take(80).collect();
        lines.push(format!("目标：{short_t}"));
    }
    // Strip duplicated first line from format_state_projection if present
    for l in proj_text.lines().skip(1) {
        if !l.trim().is_empty() {
            lines.push(l.to_owned());
        }
    }
    Ok(StatusQueryResult {
        reply: lines.join("\n"),
        task_id: None,
        case_id: Some(case_id),
    })
}

fn render_pending_decisions(
    db: &Connection,
    workspace: &str,
    actor: &str,
    superadmin: bool,
    now: i64,
) -> Result<StatusQueryResult, Error> {
    // Group 1: "等你答复" (pending intake cases initiated by actor + open runtime assists on actor-initiated/visible tasks)
    let mut awaiting_me = Vec::new();
    {
        let mut stmt = db.prepare(
            "SELECT c.id, c.title FROM master_cases c
             JOIN master_intakes i USING(intake_key)
             WHERE i.workspace_id = ?1 AND i.principal_id = ?2 AND i.conflicted = 0
               AND NOT EXISTS(SELECT 1 FROM master_case_main_tasks m WHERE m.case_id = c.id)
               AND NOT EXISTS(SELECT 1 FROM checklist_case_tasks cct WHERE cct.case_id = c.id)
             ORDER BY c.id DESC LIMIT 5",
        )?;
        for row in stmt.query_map(params![workspace, actor], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))? {
            let (cid, title) = row?;
            let short_t: String = title.chars().take(40).collect();
            awaiting_me.push(format!("• REQ-{cid:04}（待补齐受理依据）：{short_t}"));
        }
    }
    {
        let mut stmt = db.prepare(
            "SELECT r.task_id, COALESCE(p.task_display_code, 'TSK-' || r.task_id), r.kind, r.state, t.objective
             FROM runtime_assist_requests r
             JOIN task_effective_projection p ON p.task_id = r.task_id
             JOIN tasks t ON t.id = r.task_id
             WHERE r.workspace_id = ?1
               AND r.state IN ('pending','in_progress','verifying','interrupted')
               AND p.effective_status NOT IN ('completed','cancelled','closed','failed','suspended')
             ORDER BY r.updated_at DESC LIMIT 5",
        )?;
        for row in stmt.query_map([workspace], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
            ))
        })? {
            let (tid, code, kind, st, obj) = row?;
            if !can_read_task(db, actor, workspace, tid, superadmin) {
                continue;
            }
            let kind_cn = match kind.as_str() {
                "login" => "待登录协助",
                "material" => "待补充材料",
                _ => "待确认裁决",
            };
            let st_cn = if st == "interrupted" { "（已中断待恢复）" } else { "" };
            let short_o: String = obj.lines().next().unwrap_or("").chars().take(36).collect();
            awaiting_me.push(format!("• {code}（{kind_cn}{st_cn}）：{short_o}"));
        }
    }

    // Group 2: "空间内尚待协调" (open External Inspector alerts visible to actor)
    let mut to_coordinate = Vec::new();
    {
        let mut stmt = db.prepare(
            "SELECT a.task_id, a.title FROM external_inspector_alerts a
             WHERE a.workspace_id = ?1 AND a.state = 'open'
             ORDER BY CASE a.severity WHEN 'critical' THEN 0 WHEN 'warning' THEN 1 ELSE 2 END, a.updated_at DESC
             LIMIT 6",
        )?;
        for row in stmt.query_map([workspace], |r| Ok((r.get::<_, Option<i64>>(0)?, r.get::<_, String>(1)?)))? {
            let (tid, title) = row?;
            if let Some(tid) = tid {
                if !can_read_task(db, actor, workspace, tid, superadmin) {
                    continue;
                }
            }
            to_coordinate.push(format!("• {title}"));
        }
    }

    let mut lines = vec!["【待处理与拍板事项】".to_owned()];
    lines.push("一、等你答复：".to_owned());
    if awaiting_me.is_empty() {
        lines.push("目前没有记录显示有事项正在等你答复。".to_owned());
    } else {
        lines.extend(awaiting_me);
    }
    lines.push("二、空间内尚待协调：".to_owned());
    if to_coordinate.is_empty() {
        lines.push("当前权限范围内暂无待协调异常。".to_owned());
    } else {
        lines.extend(to_coordinate);
    }
    let _ = now;
    Ok(StatusQueryResult {
        reply: lines.join("\n"),
        task_id: None,
        case_id: None,
    })
}

fn render_scope_summary(
    db: &Connection,
    workspace: &str,
    actor: &str,
    superadmin: bool,
    project: Option<(&str, &str)>,
    now: i64,
) -> Result<StatusQueryResult, Error> {
    let mut stmt = db.prepare(
        "SELECT p.task_id, p.task_display_code, p.effective_status, s.delivery_project_id,
                COALESCE(wp.display_name, s.delivery_project_id) AS project_name, t.objective
         FROM task_effective_projection p
         JOIN task_scopes s ON s.task_id = p.task_id
         JOIN tasks t ON t.id = p.task_id
         LEFT JOIN workspace_projects wp ON wp.workspace_id = s.workspace_id AND wp.id = s.delivery_project_id
         WHERE s.workspace_id = ?1
           AND NOT EXISTS(SELECT 1 FROM task_lifecycle_exclusive_children ec WHERE ec.child_task_id = p.task_id)
           AND (?2 IS NULL OR s.delivery_project_id = ?2)
         ORDER BY p.task_id DESC
         LIMIT 80",
    )?;
    let pid_filter = project.map(|(id, _)| id);
    let mut completed = 0usize;
    let mut in_progress = 0usize;
    let mut waiting = 0usize;
    let mut pending = 0usize;
    let mut attention_items = Vec::new();
    let mut direct_items = Vec::new();

    for row in stmt.query_map(params![workspace, pid_filter], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, Option<String>>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, Option<String>>(3)?,
            r.get::<_, Option<String>>(4)?,
            r.get::<_, String>(5)?,
        ))
    })? {
        let (tid, code_opt, eff, pid, pname, obj) = row?;
        if !can_read_task(db, actor, workspace, tid, superadmin) {
            continue;
        }
        let code = code_opt.unwrap_or_else(|| format!("TSK-{tid:04}"));
        let proj_summary = object_projection::project_task_summary(db, tid, &obj, None, now)?;
        let eff_real = proj_summary["effective_status"].as_str().unwrap_or(&eff);
        let eff_label = proj_summary["effective_status_label"].as_str().unwrap_or(eff_real);
        match eff_real {
            "completed" | "closed" => completed += 1,
            "in_progress" => in_progress += 1,
            "waiting" | "pausing" | "cancelling" => waiting += 1,
            "pending_dispatch" => pending += 1,
            _ => {}
        }
        let stalled = proj_summary["progress_activity"]["stalled"].as_bool().unwrap_or(false);
        let badge = proj_summary["action_badge"]["label"].as_str();
        if (badge.is_some() || stalled) && attention_items.len() < 5 {
            let reason = badge.unwrap_or("进行中疑似停滞");
            let scope_tag = pname.as_deref().unwrap_or("空间直属");
            attention_items.push(format!("• {code}（{scope_tag}）· {eff_label} · {reason}"));
        }
        if pid.is_none() && project.is_none() && direct_items.len() < 3 && !matches!(eff_real, "completed" | "cancelled" | "closed") {
            direct_items.push(format!("• {code}（空间直属）· {eff_label}"));
        }
    }

    let heading = match project {
        Some((pid, pname)) => format!("【项目进展摘要 · {pname}（{pid}）】"),
        None => format!("【工作空间进展摘要 · {workspace}】"),
    };
    let mut lines = vec![heading];
    if !attention_items.is_empty() {
        lines.push("需优先关注／待处理：".to_owned());
        lines.extend(attention_items);
    }
    lines.push(format!(
        "任务概览：进行中 {in_progress} · 等待/协助 {waiting} · 待派发 {pending} · 已完成 {completed}"
    ));
    if !direct_items.is_empty() {
        lines.push("空间直属进行中任务：".to_owned());
        lines.extend(direct_items);
    }
    lines.push("提示：可发送 /status <任务号或受理单号> 查看单条详情。".to_owned());

    Ok(StatusQueryResult {
        reply: lines.join("\n"),
        task_id: None,
        case_id: None,
    })
}

fn render_recent_session_status(
    db: &Connection,
    workspace: &str,
    actor: &str,
    origin: (&str, &str, &str),
    superadmin: bool,
    now: i64,
) -> Result<StatusQueryResult, Error> {
    let mut lines = Vec::new();
    let mut count = 0usize;

    // 1. Pending intake cases in current conversation (not yet numbered into a task)
    let mut c_stmt = db.prepare(
        "SELECT c.id, c.title FROM master_cases c
         JOIN master_intakes i USING(intake_key)
         WHERE i.workspace_id = ?1 AND i.principal_id = ?2
           AND i.app_id = ?3 AND i.corp_id = ?4 AND i.conversation_id = ?5 AND i.conflicted = 0
           AND NOT EXISTS(SELECT 1 FROM master_case_main_tasks m WHERE m.case_id = c.id)
           AND NOT EXISTS(SELECT 1 FROM checklist_case_tasks cct WHERE cct.case_id = c.id)
         ORDER BY c.id DESC LIMIT 3",
    )?;
    for row in c_stmt.query_map(params![workspace, actor, origin.0, origin.1, origin.2], |r| {
        Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
    })? {
        let (cid, title) = row?;
        let uid = public_id(db, "case", cid)?;
        let short_t: String = title.chars().take(40).collect();
        lines.push(format!("• REQ-{cid:04}（{uid}）· 待补齐建单 · {short_t}"));
        count += 1;
    }

    // 2. Recent tasks from current conversation first, then fallback to workspace visible active tasks
    let mut seen_tasks = std::collections::HashSet::new();
    let mut t_stmt = db.prepare(
        "SELECT m.task_id, c.id, t.objective FROM master_case_main_tasks m
         JOIN master_cases c ON c.id = m.case_id
         JOIN master_intakes i USING(intake_key)
         JOIN tasks t ON t.id = m.task_id
         WHERE i.workspace_id = ?1 AND i.principal_id = ?2
           AND i.app_id = ?3 AND i.corp_id = ?4 AND i.conversation_id = ?5 AND i.conflicted = 0
         ORDER BY m.task_id DESC LIMIT 5",
    )?;
    for row in t_stmt.query_map(params![workspace, actor, origin.0, origin.1, origin.2], |r| {
        Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, String>(2)?))
    })? {
        let (tid, cid, obj) = row?;
        if count >= 5 || !seen_tasks.insert(tid) {
            continue;
        }
        let proj = object_projection::project_task_summary(db, tid, &obj, None, now)?;
        let code = proj["display_code"].as_str().unwrap_or("TSK");
        let label = proj["effective_status_label"].as_str().unwrap_or("处理中");
        let stage = proj["action_badge"]["label"]
            .as_str()
            .or_else(|| proj["progress_activity"]["stage_label"].as_str())
            .unwrap_or("");
        let short_t: String = proj["title"].as_str().unwrap_or("").chars().take(36).collect();
        let extra = if stage.is_empty() || stage == label {
            String::new()
        } else {
            format!("（{stage}）")
        };
        lines.push(format!("• {code}（来源 REQ-{cid:04}）· {label}{extra} · {short_t}"));
        count += 1;
    }

    if count < 5 {
        let mut ws_stmt = db.prepare(
            "SELECT p.task_id, t.objective FROM task_effective_projection p
             JOIN task_scopes s ON s.task_id = p.task_id
             JOIN tasks t ON t.id = p.task_id
             WHERE s.workspace_id = ?1
               AND p.effective_status NOT IN ('completed','cancelled','closed')
               AND NOT EXISTS(SELECT 1 FROM task_lifecycle_exclusive_children ec WHERE ec.child_task_id = p.task_id)
             ORDER BY p.task_id DESC LIMIT 10",
        )?;
        for row in ws_stmt.query_map([workspace], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))? {
            let (tid, obj) = row?;
            if count >= 5 || !seen_tasks.insert(tid) || !can_read_task(db, actor, workspace, tid, superadmin) {
                continue;
            }
            let proj = object_projection::project_task_summary(db, tid, &obj, None, now)?;
            let code = proj["display_code"].as_str().unwrap_or("TSK");
            let label = proj["effective_status_label"].as_str().unwrap_or("处理中");
            let stage = proj["action_badge"]["label"]
                .as_str()
                .or_else(|| proj["progress_activity"]["stage_label"].as_str())
                .unwrap_or("");
            let short_t: String = proj["title"].as_str().unwrap_or("").chars().take(36).collect();
            let extra = if stage.is_empty() || stage == label {
                String::new()
            } else {
                format!("（{stage}）")
            };
            lines.push(format!("• {code} · {label}{extra} · {short_t}"));
            count += 1;
        }
    }

    if lines.is_empty() {
        return Ok(StatusQueryResult {
            reply: "当前会话暂无可见的受理单或测试任务。可直接描述测试目标发起测试，或发送 /status <单号或项目名> 查询。".into(),
            task_id: None,
            case_id: None,
        });
    }

    let mut out = vec!["【最近受理与任务进展】".to_owned()];
    out.extend(lines);
    out.push("提示：可发 /status <任务号或受理UUID> 看详情，或发 /status 待处理 查看待拍板事项。".to_owned());
    Ok(StatusQueryResult {
        reply: out.join("\n"),
        task_id: None,
        case_id: None,
    })
}

fn find_matching_project(
    db: &Connection,
    workspace: &str,
    actor: &str,
    superadmin: bool,
    query: &str,
) -> Result<Option<(String, String)>, Error> {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return Ok(None);
    }
    let mut stmt = db.prepare(
        "SELECT id, COALESCE(display_name, id) FROM workspace_projects
         WHERE workspace_id = ?1 AND status = 'active' ORDER BY id",
    )?;
    let all: Vec<(String, String)> = stmt
        .query_map([workspace], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    for (id, name) in all {
        let allowed = superadmin
            || db
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM effective_workspace_permissions
                     WHERE principal_id = ?1 AND workspace_id = ?2 AND active = 1
                       AND (project_id IS NULL OR project_id = ?3))",
                    params![actor, workspace, id],
                    |r| r.get::<_, bool>(0),
                )
                .unwrap_or(false);
        if !allowed {
            continue;
        }
        let id_l = id.to_ascii_lowercase();
        let name_l = name.to_ascii_lowercase();
        if q == id_l || q == name_l || q.contains(&id_l) || (!name_l.is_empty() && name_l.chars().count() >= 2 && q.contains(&name_l)) {
            return Ok(Some((id, name)));
        }
    }
    Ok(None)
}

/// Shared read-only status query entrypoint used by both deterministic `/status` and semantic `progress`.
pub(crate) fn query_status(
    db: &Connection,
    workspace: &str,
    actor: &str,
    origin: (&str, &str, &str),
    raw_arg: &str,
    now: i64,
) -> Result<StatusQueryResult, Error> {
    let superadmin = is_superadmin(db, actor);
    let arg = raw_arg.trim();

    // 1. Bare `/status` -> recent session & workspace active items
    if arg.is_empty() {
        return render_recent_session_status(db, workspace, actor, origin, superadmin, now);
    }

    // 2. Pending decisions / "有哪些事等我拍板"
    if ["拍板", "待处理", "待办", "等我", "待我", "待答复"]
        .iter()
        .any(|k| arg.contains(k))
    {
        return render_pending_decisions(db, workspace, actor, superadmin, now);
    }

    // 3. Explicit case/task reference (UUID, REQ-, TSK-, #id, `case # <uuid>`, etc.)
    if let Some(resolved) = resolve_reference(db, arg)? {
        match resolved {
            ResolvedRef::Case(case_id) => {
                if !can_read_case(db, actor, workspace, case_id, superadmin) {
                    return Ok(StatusQueryResult {
                        reply: "未在当前权限范围内找到对应受理单或任务，请核对单号或发送 /status 查看最近进展。".into(),
                        task_id: None,
                        case_id: None,
                    });
                }
                let linked_task: Option<i64> = db
                    .query_row(
                        "SELECT task_id FROM master_case_main_tasks WHERE case_id = ?1 LIMIT 1",
                        [case_id],
                        |r| r.get(0),
                    )
                    .optional()?
                    .or_else(|| {
                        db.query_row(
                            "SELECT task_id FROM checklist_case_tasks WHERE case_id = ?1 LIMIT 1",
                            [case_id],
                            |r| r.get(0),
                        )
                        .optional()
                        .ok()
                        .flatten()
                    });
                if let Some(tid) = linked_task {
                    return render_task_detail(db, tid, Some(case_id), now);
                }
                return render_pending_case_detail(db, workspace, case_id, now);
            }
            ResolvedRef::Task(task_id) => {
                if !can_read_task(db, actor, workspace, task_id, superadmin) {
                    return Ok(StatusQueryResult {
                        reply: "未在当前权限范围内找到对应受理单或任务，请核对单号或发送 /status 查看最近进展。".into(),
                        task_id: None,
                        case_id: None,
                    });
                }
                return render_task_detail(db, task_id, None, now);
            }
        }
    }

    // 4. Looks like an ID attempt that didn't exist -> safe non-leaking message
    if looks_like_id_attempt(arg) {
        return Ok(StatusQueryResult {
            reply: "未在当前权限范围内找到对应受理单或任务，请核对单号或发送 /status 查看最近进展。".into(),
            task_id: None,
            case_id: None,
        });
    }

    // 5. Project-level summary
    if let Some((pid, pname)) = find_matching_project(db, workspace, actor, superadmin, arg)? {
        return render_scope_summary(db, workspace, actor, superadmin, Some((&pid, &pname)), now);
    }

    // 6. Workspace-level summary
    if ["空间", "全部", "汇总", "概览", "总览", "进展", "进度", "怎么样", "状态"]
        .iter()
        .any(|k| arg.contains(k))
    {
        return render_scope_summary(db, workspace, actor, superadmin, None, now);
    }

    // 7. Fallback to recent session status rather than throwing rigid syntax error
    render_recent_session_status(db, workspace, actor, origin, superadmin, now)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Store;

    #[test]
    fn resolves_all_id_formats_including_space_after_hash_and_task_uuid() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Store::open(&tmp.path().join("q.sqlite"), tmp.path().join("ev")).unwrap();
        store
            .db
            .execute_batch(
                "PRAGMA foreign_keys = OFF;
                 INSERT INTO workspaces(id,organization_id) VALUES('ws1','org1');
                 INSERT INTO workspace_projects(workspace_id,id,display_name) VALUES('ws1','proj1','测试项目一');
                 INSERT INTO workspace_principals(id,kind) VALUES('u1','person');
                 INSERT INTO workspace_permissions(principal_id,workspace_id,project_id,object_kind,object_id,action,granted_at)
                   VALUES('u1','ws1','proj1','task','*','task.read',1);
                 INSERT INTO master_intakes(intake_key,app_id,corp_id,conversation_id,source_message,sender_staff_id,principal_id,workspace_id,source_instance,fingerprint,mode,state,received_at,updated_at)
                   VALUES('ik20','app1','corp1','chat1','m1','staff1','u1','ws1','src','fp1','master','received',100,100);
                 INSERT INTO master_cases(id,intake_key,item_ordinal,item_ref,item_digest,title,created_at,version)
                   VALUES(20,'ik20',1,'r1','d1','测试任务列表','100',1);
                 INSERT INTO tasks(id,project_id,source,external_id,objective,status,created_at,role_id)
                   VALUES(38,'proj1','master','ext-38','测试任务列表','received',100,'test-leader');
                 INSERT INTO task_scopes(task_id,workspace_id,delivery_project_id,origin_workspace_id,origin_delivery_project_id,scope_version)
                   VALUES(38,'ws1','proj1','ws1','proj1',1);
                 INSERT INTO master_case_main_tasks(case_id,task_id,request_digest,actor,created_at)
                   VALUES(20,38,'rd','u1',100);
                 INSERT OR REPLACE INTO master_public_ids(kind,local_id,public_id)
                   VALUES('case',20,'9304c5db-99b4-47b4-bf44-7020f34bbb47'),
                         ('task',38,'b4bde89a-c560-4be2-8b04-1d136ccbb478');
                 PRAGMA foreign_keys = ON;",
            )
            .unwrap();

        // All 6 real-world formats from the 2026-12-18 incident MUST resolve cleanly!
        assert_eq!(
            resolve_reference(&store.db, "9304c5db-99b4-47b4-bf44-7020f34bbb47").unwrap(),
            Some(ResolvedRef::Case(20))
        );
        assert_eq!(
            resolve_reference(&store.db, "case # 9304c5db-99b4-47b4-bf44-7020f34bbb47").unwrap(),
            Some(ResolvedRef::Case(20))
        );
        assert_eq!(
            resolve_reference(&store.db, "case # b4bde89a-c560-4be2-8b04-1d136ccbb478").unwrap(),
            Some(ResolvedRef::Task(38))
        );
        assert_eq!(
            resolve_reference(&store.db, "REQ-0020").unwrap(),
            Some(ResolvedRef::Case(20))
        );
        assert_eq!(
            resolve_reference(&store.db, "TSK-0038").unwrap(),
            Some(ResolvedRef::Task(38))
        );
        assert_eq!(
            resolve_reference(&store.db, "case #20").unwrap(),
            Some(ResolvedRef::Case(20))
        );

        let origin = ("app1", "corp1", "chat1");
        // Bare /status
        let bare = query_status(&store.db, "ws1", "u1", origin, "", 200).unwrap();
        assert!(bare.reply.contains("TSK-0038"));
        assert!(!bare.reply.contains("#12"));

        // Task UUID query
        let by_task = query_status(&store.db, "ws1", "u1", origin, "case # b4bde89a-c560-4be2-8b04-1d136ccbb478", 200).unwrap();
        assert_eq!(by_task.task_id, Some(38));
        assert!(by_task.reply.contains("TSK-0038"));
        assert!(by_task.reply.contains("REQ-0020"));

        // Project summary
        let by_proj = query_status(&store.db, "ws1", "u1", origin, "测试项目一", 200).unwrap();
        assert!(by_proj.reply.contains("测试项目一"));

        // Pending decisions two-group reply
        let pending = query_status(&store.db, "ws1", "u1", origin, "有哪些事等我拍板", 200).unwrap();
        assert!(pending.reply.contains("一、等你答复："));
        assert!(pending.reply.contains("二、空间内尚待协调："));

        // Unauthorized user gets safe non-leaking message
        let denied = query_status(&store.db, "ws1", "other-user", origin, "TSK-0038", 200).unwrap();
        assert!(denied.reply.contains("未在当前权限范围内找到"));
    }
}
