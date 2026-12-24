//! Master v1.2 Gap D: Shared runtime-assist notification formatter, plaintext-credential guard,
//! and channel-to-Leader recovery bridge.
//!
//! Single source of truth used by:
//! 1. Proactive DingTalk assist notifications (`dingtalk_managed_inbox::assist_notify`)
//! 2. Deterministic fast-path `/assist` & `协助 ...` commands (`dingtalk_managed_inbox::receive`)
//! 3. Natural-language semantic `action = "assist_resolve"` (`semantic::resolve`)
//! 4. Enriched `/status` task details (`master_status_query::render_task_detail`)
//!
//! Security redlines:
//! - NEVER accept or persist plaintext passwords/tokens/cookies sent in chat messages.
//! - NEVER traverse unbound workspace test identities; only use project-bound identities
//!   whose `allowed_origins` explicitly permits `target_origin`.
//! - NEVER bypass Leader Agent; every resolution delegates to `runtime_assist::resolve_runtime_assist_in_tx`.

use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::{Value, json};

use super::{
    Error,
    master_status_query::{ResolvedRef, can_read_task, is_superadmin, resolve_reference},
    public_id,
    runtime_assist::{self, ResolveAssistInput, origin_allowed},
};

pub(crate) const PLAINTEXT_CREDENTIAL_REFUSAL: &str = "为了账号安全，请勿在聊天消息中发送明文密码或密钥，本次消息未作为凭据保存或使用。请前往 SPECUS 工作台「任务详情 → 运行时协助」安全录入临时凭据或管理项目测试身份（支持主机加密保管）；若项目已配置测试身份，可直接回复「协助 <任务号> 使用项目默认账号」或「协助 <任务号> 使用账号 <别名>」。";

#[derive(Debug, Clone)]
pub(crate) struct BoundIdentitySummary {
    pub id: String,
    pub alias: String,
    pub username_masked: String,
    pub is_default: bool,
    pub verification_state: String,
}

#[derive(Debug, Clone)]
pub(crate) struct ActiveAssistItem {
    pub assist_id: String,
    pub version: i64,
    pub task_id: i64,
    pub task_display_code: String,
    pub task_uuid: String,
    pub case_id: Option<i64>,
    pub case_uuid: Option<String>,
    #[allow(dead_code)]
    pub workspace_id: String,
    #[allow(dead_code)]
    pub project_id: Option<String>,
    pub kind: String,
    pub state: String,
    pub target_origin: String,
    #[allow(dead_code)]
    pub target_url: String,
    pub affected_summary: String,
    pub verification_summary: Option<String>,
    pub identities: Vec<BoundIdentitySummary>,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct AssistResolveRequest {
    pub task_or_case_ref: Option<String>,
    pub assist_id: Option<String>,
    pub mode: Option<String>,
    pub identity_alias: Option<String>,
    pub note: Option<String>,
    pub raw_text: String,
}

#[derive(Debug, Clone)]
pub(crate) struct AssistReplyResult {
    pub reply: String,
    pub task_id: Option<i64>,
    pub resolved: bool,
}

/// Deterministic guard rejecting plaintext passwords, tokens, or secrets in chat messages.
/// Strips URLs first so legitimate document links with query params are not false-flagged.
pub(crate) fn looks_like_plaintext_credential(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return false;
    }
    let scrubbed: String = trimmed
        .split_whitespace()
        .filter(|tok| {
            let l = tok.to_ascii_lowercase();
            !(l.starts_with("http://") || l.starts_with("https://"))
        })
        .collect::<Vec<_>>()
        .join(" ");
    let trimmed = scrubbed.trim();
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();

    // English key-value patterns: password: xxx / pwd=xxx / pass xxx / token: xxx / cookie: xxx
    for kw in ["password", "passwd", "pwd", "pass", "secret", "token", "cookie"] {
        let mut search_from = 0usize;
        while let Some(rel) = lower[search_from..].find(kw) {
            let idx = search_from + rel;
            let prev_ok = idx == 0 || !lower.as_bytes()[idx - 1].is_ascii_alphanumeric();
            let after_idx = idx + kw.len();
            let rest = &trimmed[after_idx..];
            if prev_ok {
                let has_sep = rest.starts_with(':')
                    || rest.starts_with('：')
                    || rest.starts_with('=')
                    || rest.starts_with(' ')
                    || rest.starts_with('\t')
                    || rest.starts_with("是");
                if has_sep {
                    let val_raw = rest
                        .trim_start_matches(|c: char| matches!(c, ':' | '：' | '=' | ' ' | '\t' | '是'));
                    let val = val_raw
                        .split(|c: char| c.is_whitespace() || matches!(c, ',' | '，' | ';' | '；' | '。'))
                        .next()
                        .unwrap_or("");
                    // Require at least 3 chars and not a benign status word like "passed"/"failed"/"skip"
                    let benign = matches!(
                        val.to_ascii_lowercase().as_str(),
                        "" | "passed" | "failed" | "skip" | "none" | "null" | "required" | "login" | "登录" | "跳过"
                    );
                    if val.chars().count() >= 3 && !benign {
                        // For "pass", require explicit separator (`:`, `：`, `=`) to avoid matching English "pass the test"
                        if kw != "pass"
                            || rest.starts_with(':')
                            || rest.starts_with('：')
                            || rest.starts_with('=')
                        {
                            return true;
                        }
                    }
                }
            }
            search_from = after_idx;
        }
    }

    // Chinese "密码" pattern (ignore negations like "不要密码", "无需密码", "跳过密码", "没有密码", "不用密码")
    let mut search_from = 0usize;
    while let Some(rel) = trimmed[search_from..].find("密码") {
        let idx = search_from + rel;
        let prefix = &trimmed[..idx];
        let negated = ["不要", "无需", "不用", "跳过", "没有", "无", "不发", "勿发", "严禁"]
            .iter()
            .any(|neg| prefix.ends_with(neg));
        let rest = &trimmed[idx + "密码".len()..];
        if !negated {
            let has_sep = rest.starts_with(':')
                || rest.starts_with('：')
                || rest.starts_with('=')
                || rest.starts_with('是')
                || rest.starts_with('为')
                || rest.starts_with(' ')
                || rest.starts_with('\t');
            if has_sep {
                let val_raw = rest.trim_start_matches(|c: char| {
                    matches!(c, ':' | '：' | '=' | '是' | '为' | ' ' | '\t')
                });
                let val = val_raw
                    .split(|c: char| c.is_whitespace() || matches!(c, ',' | '，' | ';' | '；' | '。'))
                    .next()
                    .unwrap_or("");
                if val.chars().count() >= 3
                    && !val.starts_with("登录")
                    && !val.starts_with("方式")
                    && !val.starts_with("安全")
                {
                    return true;
                }
            }
        }
        search_from = idx + "密码".len();
    }

    false
}

/// Strictly queries project-bound active test identities whose `allowed_origins` permits `target_origin`.
/// Never traverses unbound workspace identities and never returns secret ciphertexts or plaintexts.
pub(crate) fn eligible_project_identities(
    db: &Connection,
    workspace_id: &str,
    project_id: Option<&str>,
    target_origin: &str,
) -> Result<Vec<BoundIdentitySummary>, Error> {
    let Some(pid) = project_id else {
        return Ok(Vec::new());
    };
    let mut stmt = db.prepare(
        "SELECT i.id, i.alias, i.username_masked, b.is_default, i.allowed_origins, i.verification_state
         FROM project_test_identity_bindings b
         JOIN workspace_test_identities i ON i.id = b.identity_id
         WHERE b.workspace_id = ?1 AND b.project_id = ?2
           AND i.status = 'active' AND i.auth_method = 'password' AND i.secret_ref IS NOT NULL
         ORDER BY b.is_default DESC, i.alias ASC",
    )?;
    let rows = stmt
        .query_map(params![workspace_id, pid], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, i64>(3)? != 0,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    Ok(rows
        .into_iter()
        .filter(|(_, _, _, _, origins, _)| origin_allowed(origins, target_origin))
        .map(|(id, alias, username_masked, is_default, _, verification_state)| {
            BoundIdentitySummary {
                id,
                alias,
                username_masked,
                is_default,
                verification_state,
            }
        })
        .collect())
}

pub(crate) fn load_assist_item(
    db: &Connection,
    assist_id: &str,
) -> Result<Option<ActiveAssistItem>, Error> {
    let row: Option<(
        String,
        i64,
        i64,
        Option<String>,
        String,
        Option<String>,
        String,
        String,
        String,
        String,
        String,
        Option<String>,
    )> = db
        .query_row(
            "SELECT r.id, r.version, r.task_id, p.task_display_code, r.workspace_id,
                    COALESCE(r.project_id, s.delivery_project_id),
                    r.kind, r.state, r.target_origin, r.target_url, r.affected_summary, r.verification_summary
             FROM runtime_assist_requests r
             LEFT JOIN task_effective_projection p ON p.task_id = r.task_id
             LEFT JOIN task_scopes s ON s.task_id = r.task_id
             WHERE r.id = ?1",
            [assist_id],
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
                    r.get(10)?,
                    r.get(11)?,
                ))
            },
        )
        .optional()?;
    let Some((
        id,
        version,
        task_id,
        display_code_opt,
        workspace_id,
        project_id,
        kind,
        state,
        target_origin,
        target_url,
        affected_summary,
        verification_summary,
    )) = row
    else {
        return Ok(None);
    };
    let task_display_code = display_code_opt.unwrap_or_else(|| format!("TSK-{task_id:04}"));
    let task_uuid = public_id(db, "task", task_id).unwrap_or_default();
    let case_id: Option<i64> = db
        .query_row(
            "SELECT case_id FROM master_case_main_tasks WHERE task_id = ?1 ORDER BY case_id DESC LIMIT 1",
            [task_id],
            |r| r.get(0),
        )
        .optional()?;
    let case_uuid = case_id.and_then(|cid| public_id(db, "case", cid).ok());
    let identities = if kind == "login" {
        eligible_project_identities(db, &workspace_id, project_id.as_deref(), &target_origin)?
    } else {
        Vec::new()
    };
    Ok(Some(ActiveAssistItem {
        assist_id: id,
        version,
        task_id,
        task_display_code,
        task_uuid,
        case_id,
        case_uuid,
        workspace_id,
        project_id,
        kind,
        state,
        target_origin,
        target_url,
        affected_summary,
        verification_summary,
        identities,
    }))
}

/// Lists active (`pending` / `interrupted` / `in_progress` / `verifying`) runtime assists
/// on non-terminal tasks visible to `actor` in `workspace`.
pub(crate) fn list_active_assists_for_actor(
    db: &Connection,
    workspace: &str,
    actor: &str,
    limit: usize,
) -> Result<Vec<ActiveAssistItem>, Error> {
    let superadmin = is_superadmin(db, actor);
    let mut stmt = db.prepare(
        "SELECT r.id, r.task_id,
                EXISTS(
                    SELECT 1 FROM master_case_main_tasks m
                    JOIN master_cases c ON c.id = m.case_id
                    JOIN master_intakes i ON i.intake_key = c.intake_key
                    WHERE m.task_id = r.task_id AND i.principal_id = ?2 AND i.conflicted = 0
                ) AS is_mine
         FROM runtime_assist_requests r
         JOIN task_effective_projection p ON p.task_id = r.task_id
         WHERE r.workspace_id = ?1
           AND r.state IN ('pending', 'interrupted', 'in_progress', 'verifying')
           AND p.effective_status NOT IN ('completed', 'cancelled', 'closed', 'failed', 'suspended')
         ORDER BY is_mine DESC, (r.state IN ('pending', 'interrupted')) DESC, r.updated_at DESC
         LIMIT 32",
    )?;
    let rows = stmt
        .query_map(params![workspace, actor], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    let mut items = Vec::new();
    for (aid, tid) in rows {
        if !can_read_task(db, actor, workspace, tid, superadmin) {
            continue;
        }
        if let Some(item) = load_assist_item(db, &aid)? {
            items.push(item);
            if items.len() >= limit {
                break;
            }
        }
    }
    Ok(items)
}

/// Desensitized JSON summary of active assists injected into `semantic::context()`.
pub(crate) fn active_assists_context_json(
    db: &Connection,
    workspace: &str,
    actor: &str,
) -> Result<Vec<Value>, Error> {
    let items = list_active_assists_for_actor(db, workspace, actor, 6)?;
    Ok(items
        .into_iter()
        .map(|a| {
            let ids: Vec<Value> = a
                .identities
                .iter()
                .map(|i| {
                    json!({
                        "alias": i.alias,
                        "username_masked": i.username_masked,
                        "is_default": i.is_default,
                        "verification_state": i.verification_state,
                    })
                })
                .collect();
            json!({
                "assist_id": a.assist_id,
                "version": a.version,
                "task_id": a.task_id,
                "task_display_code": a.task_display_code,
                "task_uuid": a.task_uuid,
                "case_uuid": a.case_uuid,
                "kind": a.kind,
                "state": a.state,
                "target_origin": a.target_origin,
                "affected_summary": a.affected_summary,
                "available_identities": ids,
            })
        })
        .collect())
}

fn kind_label(kind: &str) -> &'static str {
    match kind {
        "login" => "登录协助",
        "material" => "补充材料",
        "decision" => "业务裁决",
        _ => "运行协助",
    }
}

/// Formats an actionable, zero-secret DingTalk message for proactive notification or `/assist` detail.
pub(crate) fn format_assist_notification_body(item: &ActiveAssistItem) -> String {
    if item.state=="closed" && item.target_origin=="specus://worker-load" {
        return format!("【测试进度】任务 {}\n{}",item.task_display_code,item.affected_summary)
    }
    let mut lines = Vec::new();
    if item.kind=="material" && item.target_origin=="specus://leader-review" {
        return format!("【测试进度 · 证据待核实】任务 {}\n{}\n已保留现有结果，无需裁决。可追问详情，或回复「协助 {} 补充材料：…」补充依据。",item.task_display_code,item.affected_summary,item.task_display_code);
    }
    let headline = if item.state == "interrupted" {
        format!("【协作中断待恢复 · {}】", kind_label(&item.kind))
    } else if item.version > 1 && item.verification_summary.is_some() {
        format!("【需重新处理 · {}】", kind_label(&item.kind))
    } else {
        format!("【执行中需要您的协助 · {}】", kind_label(&item.kind))
    };
    lines.push(headline);
    if let (Some(cid), Some(cuuid)) = (item.case_id, item.case_uuid.as_deref()) {
        lines.push(format!("受理单号：{cuuid}（REQ-{cid:04}）"));
    }
    if !item.task_uuid.is_empty() {
        lines.push(format!("任务：{}（{}）", item.task_display_code, item.task_uuid));
    } else {
        lines.push(format!("任务：{}", item.task_display_code));
    }
    if !item.affected_summary.trim().is_empty() {
        lines.push(format!("阻塞说明：{}", item.affected_summary.trim()));
    }
    if item.version > 1
        && let Some(vs) = item.verification_summary.as_deref().map(str::trim).filter(|s| !s.is_empty())
    {
        lines.push(format!("上次反馈：{vs}"));
    }

    match item.kind.as_str() {
        "login" => {
            lines.push(format!("目标站点：{}", item.target_origin));
            if item.identities.is_empty() {
                lines.push("当前项目尚未绑定匹配该站点的可用测试身份。".to_owned());
                lines.push(format!(
                    "办理方式：\n• 前往 SPECUS 工作台「任务详情 → 运行时协助」安全录入临时凭据或选择本机手动登录（请勿在聊天中发送明文密码）\n• 或直接回复「协助 {} 跳过」跳过此需登录项并保留未覆盖说明",
                    item.task_display_code
                ));
            } else {
                let id_desc: Vec<String> = item
                    .identities
                    .iter()
                    .take(5)
                    .map(|i| {
                        let def = if i.is_default { "，默认" } else { "" };
                        format!("{}（{}{def}）", i.alias, i.username_masked)
                    })
                    .collect();
                lines.push(format!("可用项目测试身份：{}", id_desc.join("、")));
                let default_or_first = item
                    .identities
                    .iter()
                    .find(|i| i.is_default)
                    .or_else(|| item.identities.first())
                    .map(|i| i.alias.as_str())
                    .unwrap_or("默认");
                let choose_cmd = if item.identities.iter().any(|i| i.is_default) || item.identities.len() == 1 {
                    format!("协助 {} 使用项目默认账号", item.task_display_code)
                } else {
                    format!("协助 {} 使用账号 {default_or_first}", item.task_display_code)
                };
                lines.push(format!(
                    "可直接在本会话回复：\n• 「{choose_cmd}」由 Leader 交接登录并继续测试\n• 「协助 {} 跳过」跳过该登录项并收口\n• 如需录入临时凭据或本机手动登录，请前往工作台办理（请勿在聊天中发密码）",
                    item.task_display_code
                ));
            }
        }
        "material" => {
            lines.push(format!(
                "可直接在本会话回复：\n• 「协助 {} 补充材料：<说明或文档链接>」\n• 或「协助 {} 跳过」跳过此项",
                item.task_display_code, item.task_display_code
            ));
        }
        _ => {
            lines.push(format!(
                "可继续追问或补证，均不提交决定。\n• 「协助 {} 裁决：<明确结论及限定条件>」\n• 或「协助 {} 跳过」跳过此项",
                item.task_display_code, item.task_display_code
            ));
        }
    }
    lines.join("\n")
}

/// Checks if `actor` has non-manage runtime-assist permission in `workspace`.
fn actor_authorized_for_assist(db: &Connection, workspace: &str, actor: &str) -> bool {
    if is_superadmin(db, actor) {
        return true;
    }
    let is_admin: bool = db
        .query_row(
            "SELECT COALESCE(administrator, 0) != 0 FROM workbench_accounts
             WHERE principal_id = ?1 AND active = 1 AND deleted_at IS NULL",
            [actor],
            |r| r.get(0),
        )
        .unwrap_or(false);
    if is_admin {
        return true;
    }
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM workspace_memberships
          WHERE workspace_id = ?1 AND principal_id = ?2 AND removed_at IS NULL)
         OR EXISTS(SELECT 1 FROM effective_workspace_permissions
          WHERE workspace_id = ?1 AND principal_id = ?2 AND active = 1)",
        params![workspace, actor],
        |r| r.get(0),
    )
    .unwrap_or(false)
}

/// Parses fast-path `/assist <args>` or `协助 <args>` text into a structured `AssistResolveRequest`.
pub(crate) fn parse_fast_assist_command(raw_body: &str, arg_only: &str) -> AssistResolveRequest {
    let s = arg_only.trim();
    if s.is_empty() {
        return AssistResolveRequest {
            raw_text: raw_body.to_owned(),
            ..Default::default()
        };
    }

    // Try extracting a leading task/case reference token (TSK-xxxx, REQ-xxxx, UUID, #id)
    let mut rest = s;
    let mut extracted_ref: Option<String> = None;
    let first_tok = s
        .split(|c: char| c.is_whitespace() || matches!(c, ',' | '，' | ';' | '；' | ':' | '：'))
        .next()
        .unwrap_or("")
        .trim();
    let lower_first = first_tok.to_ascii_lowercase();
    let looks_ref = lower_first.starts_with("tsk-")
        || lower_first.starts_with("req-")
        || first_tok.starts_with('#')
        || (first_tok.len() == 36 && first_tok.chars().filter(|&c| c == '-').count() == 4)
        || (!first_tok.is_empty() && first_tok.chars().all(|c| c.is_ascii_digit()));
    if looks_ref {
        extracted_ref = Some(first_tok.to_owned());
        rest = s[first_tok.len()..]
            .trim_start_matches(|c: char| c.is_whitespace() || matches!(c, ',' | '，' | ';' | '；' | ':' | '：'));
    }

    let mut mode: Option<String> = None;
    let mut identity_alias: Option<String> = None;
    let mut note: Option<String> = None;

    if !rest.is_empty() {
        let lower_rest = rest.to_ascii_lowercase();
        if let Some(tail) = rest
            .strip_prefix("使用项目默认账号")
            .or_else(|| rest.strip_prefix("用项目默认账号"))
            .or_else(|| rest.strip_prefix("使用默认账号"))
            .or_else(|| rest.strip_prefix("用默认账号"))
            .or_else(|| rest.strip_prefix("默认账号"))
            .or_else(|| lower_rest.strip_prefix("default").map(|_| &rest["default".len()..]))
        {
            mode = Some("existing_identity".to_owned());
            identity_alias = Some("default".to_owned());
            let t = tail.trim();
            if !t.is_empty() {
                note = Some(t.to_owned());
            }
        } else if let Some(tail) = rest
            .strip_prefix("使用账号")
            .or_else(|| rest.strip_prefix("用账号"))
            .or_else(|| rest.strip_prefix("使用身份"))
            .or_else(|| rest.strip_prefix("选用账号"))
            .or_else(|| rest.strip_prefix("账号"))
            .or_else(|| lower_rest.strip_prefix("identity").map(|_| &rest["identity".len()..]))
        {
            let alias = tail
                .trim_start_matches(|c: char| c.is_whitespace() || matches!(c, ':' | '：' | '「' | '"' | '\''))
                .trim_end_matches(|c: char| c.is_whitespace() || matches!(c, '」' | '"' | '\'' | '。'))
                .trim();
            mode = Some("existing_identity".to_owned());
            if !alias.is_empty() {
                identity_alias = Some(alias.to_owned());
            }
        } else if let Some(tail) = rest
            .strip_prefix("跳过")
            .or_else(|| lower_rest.strip_prefix("skip").map(|_| &rest["skip".len()..]))
        {
            mode = Some("skip".to_owned());
            let reason = tail
                .trim_start_matches(|c: char| c.is_whitespace() || matches!(c, ':' | '：' | '，' | ',' | '；' | ';'))
                .trim();
            if !reason.is_empty() {
                note = Some(reason.to_owned());
            }
        } else if let Some(tail) = rest
            .strip_prefix("手动登录")
            .or_else(|| rest.strip_prefix("本机手动登录"))
            .or_else(|| rest.strip_prefix("人工接管"))
            .or_else(|| rest.strip_prefix("手动接管"))
            .or_else(|| lower_rest.strip_prefix("manual").map(|_| &rest["manual".len()..]))
        {
            mode = Some("manual_takeover".to_owned());
            let t = tail.trim();
            if !t.is_empty() {
                note = Some(t.to_owned());
            }
        } else if let Some(tail) = rest
            .strip_prefix("补充材料")
            .or_else(|| rest.strip_prefix("补材料"))
            .or_else(|| rest.strip_prefix("材料"))
            .or_else(|| lower_rest.strip_prefix("material").map(|_| &rest["material".len()..]))
        {
            mode = Some("provide_material".to_owned());
            let body = tail
                .trim_start_matches(|c: char| c.is_whitespace() || matches!(c, ':' | '：' | '，' | ','))
                .trim();
            if !body.is_empty() {
                note = Some(body.to_owned());
            }
        } else if let Some(tail) = rest
            .strip_prefix("裁决")
            .or_else(|| rest.strip_prefix("决定"))
            .or_else(|| rest.strip_prefix("确认"))
            .or_else(|| lower_rest.strip_prefix("decision").map(|_| &rest["decision".len()..]))
        {
            mode = Some("provide_decision".to_owned());
            let body = tail
                .trim_start_matches(|c: char| c.is_whitespace() || matches!(c, ':' | '：' | '，' | ','))
                .trim();
            if !body.is_empty() {
                note = Some(body.to_owned());
            }
        }
    }

    AssistResolveRequest {
        task_or_case_ref: extracted_ref,
        assist_id: None,
        mode,
        identity_alias,
        note,
        raw_text: raw_body.to_owned(),
    }
}

/// Unified channel assist resolver shared by `/assist`, `协助 ...`, and semantic `assist_resolve`.
/// Always enforces plaintext-credential refusal, permission checks, disambiguation, and W6 Leader wakeup.
pub(super) fn is_discussion(note:&str)->bool {
    let n=note.trim();
    n.ends_with(['?','？']) || ["请问","为什么","为何","哪些","哪一","什么","是否","能否","怎么","如何","请说明","请解释","请提供","请列出","先别","稍后","暂缓","等一下"].iter().any(|k|n.contains(k))
}

pub(crate) fn resolve_from_channel(
    tx: &Transaction<'_>,
    workspace: &str,
    actor: &str,
    req: &AssistResolveRequest,
    now: i64,
) -> Result<AssistReplyResult, Error> {
    // 1. Hard security redline: NEVER accept plaintext passwords/secrets in chat!
    if matches!(
        req.mode.as_deref(),
        Some("reject_plaintext_secret" | "temporary_credential")
    ) || looks_like_plaintext_credential(&req.raw_text)
        || req.note.as_deref().is_some_and(looks_like_plaintext_credential)
    {
        return Ok(AssistReplyResult {
            reply: PLAINTEXT_CREDENTIAL_REFUSAL.to_owned(),
            task_id: None,
            resolved: false,
        });
    }

    // 2. Authorization check
    if !actor_authorized_for_assist(tx, workspace, actor) {
        return Ok(AssistReplyResult {
            reply: "当前账号暂无该空间的运行时协助办理权限。请在 SPECUS 工作台核对权限后再试。".to_owned(),
            task_id: None,
            resolved: false,
        });
    }

    // 3. List active assists visible to actor
    let all_active = list_active_assists_for_actor(tx, workspace, actor, 12)?;

    // 4. Locate target assist
    let mut matched: Vec<&ActiveAssistItem> = Vec::new();
    let mut ref_attempted = false;

    if let Some(aid) = req.assist_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        ref_attempted = true;
        matched = all_active.iter().filter(|a| a.assist_id == aid).collect();
    } else {
        let lookup_str = req
            .task_or_case_ref
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&req.raw_text);
        if req.task_or_case_ref.as_deref().is_some_and(|s| !s.trim().is_empty()) {
            ref_attempted = true;
        }
        if let Some(resolved) = resolve_reference(tx, lookup_str)? {
            ref_attempted = true;
            let target_task_id = match resolved {
                ResolvedRef::Task(tid) => Some(tid),
                ResolvedRef::Case(cid) => tx
                    .query_row(
                        "SELECT task_id FROM master_case_main_tasks WHERE case_id = ?1 ORDER BY task_id DESC LIMIT 1",
                        [cid],
                        |r| r.get::<_, i64>(0),
                    )
                    .optional()?,
            };
            if let Some(tid) = target_task_id {
                matched = all_active.iter().filter(|a| a.task_id == tid).collect();
            }
        } else if !ref_attempted {
            matched = all_active.iter().collect();
        }
    }

    // Bare `/assist` with no mode and no ref -> list pending assists with actionable templates
    if req.mode.is_none() && !ref_attempted {
        if all_active.is_empty() {
            return Ok(AssistReplyResult {
                reply: "当前权限范围内暂无待处理的运行时协助事项。可发送 /status 查看最近任务进展。".to_owned(),
                task_id: None,
                resolved: false,
            });
        }
        if all_active.len() == 1 {
            let only = &all_active[0];
            return Ok(AssistReplyResult {
                reply: format_assist_notification_body(only),
                task_id: Some(only.task_id),
                resolved: false,
            });
        }
        let mut lines = vec!["【当前待处理的运行时协助事项】".to_owned()];
        for a in all_active.iter().take(5) {
            let st = if a.state == "interrupted" { "（已中断）" } else { "" };
            lines.push(format!(
                "• {} · {}{} · {}",
                a.task_display_code,
                kind_label(&a.kind),
                st,
                if a.kind == "login" {
                    a.target_origin.as_str()
                } else {
                    a.affected_summary.as_str()
                }
            ));
        }
        lines.push("请指定任务号查看或办理，例如：协助 TSK-0038 使用项目默认账号，或 协助 TSK-0038 跳过。".to_owned());
        return Ok(AssistReplyResult {
            reply: lines.join("\n"),
            task_id: None,
            resolved: false,
        });
    }

    if matched.is_empty() {
        return Ok(AssistReplyResult {
            reply: if ref_attempted {
                "未找到该任务或受理单下待处理的协助事项（可能已恢复、已结案或无权查看）。可发送 /status 待处理 核对。".to_owned()
            } else {
                "当前没有待处理的运行时协助事项。可发送 /status 查看任务进展。".to_owned()
            },
            task_id: None,
            resolved: false,
        });
    }

    if matched.len() > 1 {
        let mut lines = vec!["当前有多项待处理的运行时协助，请指定具体任务号后再办理：".to_owned()];
        for a in matched.iter().take(5) {
            lines.push(format!(
                "• {} · {} · {}",
                a.task_display_code,
                kind_label(&a.kind),
                a.target_origin
            ));
        }
        lines.push("例如回复：协助 TSK-0038 使用项目默认账号，或 协助 TSK-0038 跳过。".to_owned());
        return Ok(AssistReplyResult {
            reply: lines.join("\n"),
            task_id: None,
            resolved: false,
        });
    }

    let assist = matched[0];
    let text=req.note.as_deref().unwrap_or(&req.raw_text).trim();
    if (assist.kind=="decision" || assist.target_origin=="specus://leader-review") && (is_discussion(text) || (assist.kind=="decision" && req.mode.as_deref()==Some("provide_material"))) {
        let kind=if is_discussion(text){"discussion"}else{"evidence"};
        if text.len()>4096 || text.is_empty(){return Err(Error::BadRequest("invalid discussion"))}
        tx.execute("INSERT OR IGNORE INTO assist_dialog VALUES(?,?,?,?,?,?)",params![assist.assist_id,assist.version,actor,kind,text,now])?;
        let facts=tx.query_row("SELECT json_extract(r.report,'$.checks') FROM runtime_assist_requests a JOIN agent_reviews r ON r.attempt_id=a.source_attempt_id WHERE a.id=?",[&assist.assist_id],|r|r.get::<_,Option<String>>(0)).optional()?.flatten();
        let mut lines=vec![format!("{} · 已记录，未提交决定。{}",assist.task_display_code,assist.affected_summary)];
        if let Some(v)=facts.and_then(|s|serde_json::from_str::<Value>(&s).ok()){
            for x in v.as_array().into_iter().flatten().take(6){
                lines.push(format!("观察 {} · {}",x["call"],x["fact"].as_str().unwrap_or("缺证").chars().take(160).collect::<String>()));
            }
        }
        lines.push("可继续追问或补证。明确决定时请说明适用条件。".into());
        return Ok(AssistReplyResult{reply:lines.join("\n"),task_id:Some(assist.task_id),resolved:false})
    }
    let Some(mode_raw) = req.mode.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
        // Specific task referenced without action mode -> show actionable card for that assist
        return Ok(AssistReplyResult {
            reply: format_assist_notification_body(assist),
            task_id: Some(assist.task_id),
            resolved: false,
        });
    };

    // 5. Build ResolveAssistInput and enforce mode-specific slot requirements
    let mut chosen_identity_label: Option<String> = None;
    let input = match mode_raw {
        "existing_identity" => {
            if assist.kind != "login" {
                return Ok(AssistReplyResult {
                    reply: format!(
                        "任务 {} 当前需要的是「{}」，不是登录协助。请回复对应的材料/裁决说明或「协助 {} 跳过」。",
                        assist.task_display_code,
                        kind_label(&assist.kind),
                        assist.task_display_code
                    ),
                    task_id: Some(assist.task_id),
                    resolved: false,
                });
            }
            if assist.identities.is_empty() {
                return Ok(AssistReplyResult {
                    reply: format!(
                        "任务 {} 所属项目尚未绑定匹配 {} 的可用测试身份。\n请前往 SPECUS 工作台「任务详情 → 运行时协助」安全录入临时凭据或选择本机手动登录（请勿在聊天中发密码），或回复「协助 {} 跳过」。",
                        assist.task_display_code, assist.target_origin, assist.task_display_code
                    ),
                    task_id: Some(assist.task_id),
                    resolved: false,
                });
            }
            let alias_req = req
                .identity_alias
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let wants_default = alias_req.is_none()
                || matches!(
                    alias_req.unwrap().to_ascii_lowercase().as_str(),
                    "default" | "默认" | "项目默认" | "默认账号"
                );
            let chosen = if wants_default {
                assist
                    .identities
                    .iter()
                    .find(|i| i.is_default)
                    .or_else(|| (assist.identities.len() == 1).then(|| &assist.identities[0]))
            } else {
                let target = alias_req.unwrap();
                let exact = assist
                    .identities
                    .iter()
                    .find(|i| i.alias.eq_ignore_ascii_case(target));
                exact.or_else(|| {
                    let partial: Vec<_> = assist
                        .identities
                        .iter()
                        .filter(|i| i.alias.to_ascii_lowercase().contains(&target.to_ascii_lowercase()))
                        .collect();
                    (partial.len() == 1).then(|| partial[0])
                })
            };
            let Some(chosen) = chosen else {
                let list = assist
                    .identities
                    .iter()
                    .map(|i| format!("{}（{}）", i.alias, i.username_masked))
                    .collect::<Vec<_>>()
                    .join("、");
                return Ok(AssistReplyResult {
                    reply: format!(
                        "任务 {} 在项目下匹配到多个可用测试身份且未指定唯一默认项：{list}。\n请回复「协助 {} 使用账号 <别名>」。",
                        assist.task_display_code, assist.task_display_code
                    ),
                    task_id: Some(assist.task_id),
                    resolved: false,
                });
            };
            chosen_identity_label = Some(format!("{}（{}）", chosen.alias, chosen.username_masked));
            ResolveAssistInput {
                expected_version: assist.version,
                mode: "existing_identity".to_owned(),
                identity_id: Some(chosen.id.clone()),
                username: None,
                password: None,
                note: req.note.clone(),
                affinity_node_id: None,
                save_for_reuse: false,
                alias: None,
            }
        }
        "skip" | "skipped" => ResolveAssistInput {
            expected_version: assist.version,
            mode: "skip".to_owned(),
            identity_id: None,
            username: None,
            password: None,
            note: Some(
                req.note
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("委托人在原会话确认跳过该受阻项，保留未覆盖说明")
                    .to_owned(),
            ),
            affinity_node_id: None,
            save_for_reuse: false,
            alias: None,
        },
        "manual_takeover" => {
            if assist.kind != "login" {
                return Ok(AssistReplyResult {
                    reply: format!(
                        "任务 {} 当前为「{}」，不支持本机手动登录。请回复对应材料/裁决或跳过。",
                        assist.task_display_code,
                        kind_label(&assist.kind)
                    ),
                    task_id: Some(assist.task_id),
                    resolved: false,
                });
            }
            ResolveAssistInput {
                expected_version: assist.version,
                mode: "manual_takeover".to_owned(),
                identity_id: None,
                username: None,
                password: None,
                note: req.note.clone(),
                affinity_node_id: None,
                save_for_reuse: false,
                alias: None,
            }
        }
        "provide_material" => {
            if assist.kind == "login" {
                return Ok(AssistReplyResult {
                    reply: format!(
                        "任务 {} 当前需要登录协助。请回复「协助 {} 使用项目默认账号」或「协助 {} 跳过」，如需录入临时密码请前往工作台。",
                        assist.task_display_code, assist.task_display_code, assist.task_display_code
                    ),
                    task_id: Some(assist.task_id),
                    resolved: false,
                });
            }
            let Some(note) = req.note.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
                return Ok(AssistReplyResult {
                    reply: format!(
                        "请补充具体的材料说明或文档链接，例如：协助 {} 补充材料：<说明或链接>。",
                        assist.task_display_code
                    ),
                    task_id: Some(assist.task_id),
                    resolved: false,
                });
            };
            ResolveAssistInput {
                expected_version: assist.version,
                mode: "provide_material".to_owned(),
                identity_id: None,
                username: None,
                password: None,
                note: Some(note.to_owned()),
                affinity_node_id: None,
                save_for_reuse: false,
                alias: None,
            }
        }
        "provide_decision" => {
            if assist.kind == "login" {
                return Ok(AssistReplyResult {
                    reply: format!(
                        "任务 {} 当前需要登录协助。请回复「协助 {} 使用项目默认账号」或「协助 {} 跳过」，如需录入临时密码请前往工作台。",
                        assist.task_display_code, assist.task_display_code, assist.task_display_code
                    ),
                    task_id: Some(assist.task_id),
                    resolved: false,
                });
            }
            let Some(note) = req.note.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
                return Ok(AssistReplyResult {
                    reply: format!(
                        "请写明具体裁决结论，例如：协助 {} 裁决：<明确结论>。",
                        assist.task_display_code
                    ),
                    task_id: Some(assist.task_id),
                    resolved: false,
                });
            };
            ResolveAssistInput {
                expected_version: assist.version,
                mode: "provide_decision".to_owned(),
                identity_id: None,
                username: None,
                password: None,
                note: Some(note.to_owned()),
                affinity_node_id: None,
                save_for_reuse: false,
                alias: None,
            }
        }
        _ => {
            return Ok(AssistReplyResult {
                reply: format_assist_notification_body(assist),
                task_id: Some(assist.task_id),
                resolved: false,
            });
        }
    };

    // 6. Delegate atomically to W6 `resolve_runtime_assist_in_tx` (NEVER bypass Leader Agent!)
    match runtime_assist::resolve_runtime_assist_in_tx(tx, &assist.assist_id, actor, input, now) {
        Ok(res) => {
            let mut lines = Vec::new();
            if let (Some(cid), Some(cuuid)) = (assist.case_id, assist.case_uuid.as_deref()) {
                lines.push(format!("受理单号：{cuuid}（REQ-{cid:04}）"));
            }
            lines.push(format!("任务：{}", assist.task_display_code));
            let action_desc = match res["resolution_mode"].as_str().unwrap_or(mode_raw) {
                "existing_identity" => format!(
                    "已选用项目测试身份「{}」。",
                    chosen_identity_label.as_deref().unwrap_or("默认身份")
                ),
                "skip" | "skipped" => "已登记跳过裁决并保留未覆盖说明。".to_owned(),
                "manual_takeover" => {
                    "已切换为本机手动登录接管，请在执行机本地弹出的隔离窗口中完成登录。".to_owned()
                }
                "provide_material" => "已提交补充材料。".to_owned(),
                "provide_decision" => "已提交业务裁决。".to_owned(),
                _ => "已提交协助处理方案。".to_owned(),
            };
            lines.push(action_desc);
            if res["wakeup_triggered"].as_bool().unwrap_or(false) {
                if let Some(gen_no) = res["resumed_work_generation"].as_i64() {
                    lines.push(format!(
                        "已唤醒 Leader Agent（第 {gen_no} 代规划）统筹恢复并向 Worker 下发后续执行，进度可随时发 /status {} 查询。",
                        assist.task_display_code
                    ));
                } else {
                    lines.push("已唤醒 Leader Agent 统筹恢复执行。".to_owned());
                }
            } else if res["wakeup_deferred_reason"].as_str() == Some("task_paused") {
                lines.push("任务当前处于暂停状态，协助方案已保存，恢复任务后将由 Leader Agent 接续执行。".to_owned());
            } else {
                lines.push("协助方案已记录，将按当前任务调度节奏继续推进。".to_owned());
            }
            Ok(AssistReplyResult {
                reply: lines.join("\n"),
                task_id: Some(assist.task_id),
                resolved: true,
            })
        }
        Err(Error::Conflict(msg)) => Ok(AssistReplyResult {
            reply: format!(
                "任务 {} 的协助状态已变化（{msg}），本次未重复写入。请发送 /status {} 核对最新进展。",
                assist.task_display_code, assist.task_display_code
            ),
            task_id: Some(assist.task_id),
            resolved: false,
        }),
        Err(Error::Forbidden(_)) => Ok(AssistReplyResult {
            reply: format!(
                "任务 {} 的协助条件或项目权限不满足恢复要求，本次未修改。请前往工作台核对。",
                assist.task_display_code
            ),
            task_id: Some(assist.task_id),
            resolved: false,
        }),
        Err(Error::BadRequest(msg)) => Ok(AssistReplyResult {
            reply: format!("协助参数不完整（{msg}），请核对后重试。"),
            task_id: Some(assist.task_id),
            resolved: false,
        }),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::evidence::digest;
    use crate::store::{
        Store,
        dingtalk_integration::{AssistNotify, Cursor},
        master_status_query,
        runtime_assist::{CreateAssistInput, CreateIdentityInput, ProjectBindingInput},
    };

    fn seed_gap_d_store() -> (tempfile::TempDir, Store, String) {
        let tmp = tempfile::tempdir().unwrap();
        let mut store = Store::open(
            &tmp.path().join("gap_d.sqlite"),
            tmp.path().join("evidence"),
        )
        .unwrap();
        store
            .db
            .execute_batch(
                "PRAGMA foreign_keys = OFF;
                 INSERT INTO workspaces(id,organization_id) VALUES('ws1','org1');
                 INSERT INTO workspace_projects(workspace_id,id,display_name,status) VALUES('ws1','proj1','核心工作台','active');
                 INSERT INTO workspace_principals(id,kind,active) VALUES('user1','person',1);
                 INSERT INTO workbench_accounts(username,principal_id,display_name,administrator,active,created_at,superadministrator)
                 VALUES('qa_lead','user1','测试经理',0,1,100,0);
                 INSERT INTO workspace_memberships(id,workspace_id,principal_id,base_role,joined_at,changed_by,version)
                 VALUES(1,'ws1','user1','editor',100,'admin',1);
                 INSERT INTO workspace_permissions(principal_id,workspace_id,project_id,object_kind,object_id,action,granted_at)
                 VALUES('user1','ws1','proj1','task','*','task.read',100);
                 INSERT INTO tasks(id,project_id,source,external_id,objective,status,created_at,role_id)
                 VALUES(38,'proj1','master','ext-38','探索任务详情页 http://127.0.0.1:8791/workbench','received',100,'test-leader'),
                       (39,'proj1','master','ext-39','核对退款业务口径','received',105,'test-leader'),
                       (40,'proj1','master','ext-40','补充文档后验证导出','received',108,'test-leader');
                 INSERT INTO task_scopes(task_id,workspace_id,delivery_project_id,origin_workspace_id,origin_delivery_project_id,scope_version)
                 VALUES(38,'ws1','proj1','ws1','proj1',1),
                       (39,'ws1','proj1','ws1','proj1',1),
                       (40,'ws1','proj1','ws1','proj1',1);
                 INSERT INTO dingtalk_integration_robots(id,application_key,corp_id,robot_code)
                 VALUES(1,'dingapp-gapd','workspace-managed','dingapp-gapd');
                 INSERT INTO dingtalk_integration_configs(workspace_id,robot_id,display_name,credential_ref,revision)
                 VALUES('ws1',1,'测试助手','ref-1',1);
                 INSERT INTO dingtalk_managed_robot_identities(corp_id,chatbot_user_id,application_key)
                 VALUES('corp1','bot1','dingapp-gapd');
                 INSERT INTO conversation_segments(id,app_id,corp_id,source_conversation,binding_version,workspace_id,display_name,kind,robot_name,retention_seconds,body_allowed)
                 VALUES(10,'dingapp-gapd','corp1','conv-direct-1',1,'ws1','钉钉单聊','direct','测试助手',864000,1);
                 INSERT INTO dingtalk_managed_segments(robot_id,generation,segment_id) VALUES(1,1,10);
                 INSERT INTO dingtalk_integration_receipts(id,robot_id,conversation_id,source_message_id,fingerprint,workspace_id,segment_id,generation,epoch,occurred_at_ms,received_at_ms,disposition)
                 VALUES(50,1,'conv-direct-1','msg-50','fp-50','ws1',10,1,1,100000,100000,'master');
                 INSERT INTO trusted_channel_identities(id,principal_id,channel,organization_id,account_kind,account_digest,account_mask,directory_key,evidence_ref,display_name,organization_label,status,revision,created_at)
                 VALUES(7,'user1','dingtalk','org1','staff_id','acct-digest-1','st***01','dir-1','ev-1','测试经理','组织1','active',1,100);
                 INSERT INTO trusted_channel_request_decisions(receipt_id,identity_id,identity_revision,principal_id,occurred_at,intent,result,reason)
                 VALUES(50,7,1,'user1',100,'test','accepted','master_received');
                 INSERT INTO conversation_messages(id,segment_id,logical_key,source_message_id,source_fingerprint,direction,sender_principal_id,sender_name,recipient_name,sent_at,recorded_at,business_state,content_state,sender_name_source)
                 VALUES(60,10,'lk-60','msg-50','fp-50','inbound','user1','测试经理','测试助手',100,100,'accepted','available','workbench_name');
                 INSERT INTO conversation_message_versions(message_id,revision,source_event,body,recorded_at)
                 VALUES(60,1,'recorded','/test 探索任务详情页',100);
                 INSERT INTO master_bot_command_receipts(receipt_id,version,command_id,disposition,message_id,principal_id,identity_id,identity_revision,delivery)
                 VALUES(50,3,'test','business',60,'user1',7,1,'channel_accepted');
                 INSERT INTO master_intakes(intake_key,app_id,corp_id,conversation_id,source_message,sender_staff_id,principal_id,workspace_id,project_id,source_instance,fingerprint,objective,mode,state,received_at,updated_at,original_segment_id)
                 VALUES('intake-50','dingapp-gapd','corp1','conv-direct-1','msg-50','staff-001','user1','ws1','proj1','managed','fp-50','探索任务详情页','master','completed',100,100,10);
                 INSERT INTO trusted_channel_intake_authority(intake_key,receipt_id) VALUES('intake-50',50);
                 INSERT INTO master_cases(id,intake_key,item_ordinal,item_ref,item_digest,title,created_at,version)
                 VALUES(20,'intake-50',0,'ref-20','dig-20','探索任务详情页',100,1);
                 INSERT INTO master_case_main_tasks(case_id,task_id,request_digest,actor,created_at) VALUES(20,38,'rd-20','user1',100);
                 INSERT INTO master_planning_work(id,intake_key,ordinal,attribution_version,task_id,scope_version,manifest,digest,created_by,created_at,state)
                 VALUES(301,'intake-50',0,1,38,1,'{}','d1','master',100,'ready'),
                       (302,'intake-50',1,1,39,1,'{}','d2','master',105,'ready'),
                       (303,'intake-50',2,1,40,1,'{}','d3','master',108,'ready');
                 INSERT INTO master_planning_dispatch(work_id,version,tier,priority,opened_at,deadline,skipped,reason,eligible_fingerprint)
                 VALUES(301,1,'normal',0,100,160,0,'initial','ef1'),
                       (302,1,'normal',0,105,165,0,'initial','ef2'),
                       (303,1,'normal',0,108,168,0,'initial','ef3');
                 PRAGMA foreign_keys = ON;",
            )
            .unwrap();

        // Install connected managed owner with known receiver token
        let token = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".to_owned();
        store
            .db
            .execute(
                "INSERT INTO dingtalk_integration_owners(workspace_id,robot_id,generation,epoch,state,effective_at_ms,workspace_managed,receiver_token_hash)
                 VALUES('ws1',1,1,1,'connected',50000,1,?1)",
                [digest(token.as_bytes())],
            )
            .unwrap();

        // Create and bind project default test identity
        let created = store
            .create_workspace_test_identity(
                "ws1",
                "user1",
                CreateIdentityInput {
                    alias: "超管".into(),
                    target_system: "SPECUS".into(),
                    environment: "local".into(),
                    login_url: "http://127.0.0.1:8791/workbench".into(),
                    allowed_origins: vec![],
                    business_role: "tester".into(),
                    auth_method: "password".into(),
                    username: "superadmin".into(),
                    password: "secret-password-999".into(),
                    usage_notes: "默认验收身份".into(),
                },
                110,
            )
            .unwrap();
        let iid = created["id"].as_str().unwrap().to_owned();
        store
            .update_project_test_identity(
                "ws1",
                "proj1",
                "user1",
                ProjectBindingInput {
                    action: "set_default".into(),
                    identity_id: iid,
                    environment: None,
                    business_role: None,
                    is_default: true,
                },
                115,
            )
            .unwrap();

        (tmp, store, token)
    }

    #[test]
    fn plaintext_credential_guard_rejects_chat_secrets_and_allows_urls() {
        assert!(looks_like_plaintext_credential("协助 TSK-0038 账号 admin 密码：Abc12345"));
        assert!(looks_like_plaintext_credential("password: mysecretpass"));
        assert!(looks_like_plaintext_credential("pwd=12345678"));
        assert!(looks_like_plaintext_credential("密码是 P@ssw0rd"));
        assert!(looks_like_plaintext_credential("token: eyJhbGciOiJIUzI1NiJ9"));

        assert!(!looks_like_plaintext_credential("协助 TSK-0038 使用项目默认账号"));
        assert!(!looks_like_plaintext_credential("协助 TSK-0038 跳过 无需密码登录"));
        assert!(!looks_like_plaintext_credential("请查看文档 https://docs.example.com/prd?token=abcdef123456"));
        assert!(!looks_like_plaintext_credential("请帮我测试登录页面"));
    }

    #[test]
    fn channel_assist_resolution_wakes_leader_and_enforces_security_redlines() {
        let (_tmp, mut store, _token) = seed_gap_d_store();

        let a1 = store
            .open_or_merge_runtime_assist(
                "runner-1",
                CreateAssistInput {
                    task_id: 38,
                    activity_id: "browser_exploration".into(),
                    kind: "login".into(),
                    target_url: "http://127.0.0.1:8791/workbench?workspace=ws1#task".into(),
                    required_role: String::new(),
                    affected_summary: "浏览器探索命中登录页，等待登录态".into(),
                    source_attempt_id: None,
                    affinity_node_id: None,
                    checkpoint_json: None,
                },
                120,
            )
            .unwrap();
        let aid1 = a1["id"].as_str().unwrap().to_owned();

        // S15: /status enriches task detail with actionable assist hint & timeline
        let status = master_status_query::query_status(
            &store.db,
            "ws1",
            "user1",
            ("dingapp-gapd", "corp1", "conv-direct-1"),
            "TSK-0038",
            125,
        )
        .unwrap();
        assert!(status.reply.contains("待处理协助：登录协助"));
        assert!(status.reply.contains("使用项目默认账号"));
        assert!(status.reply.contains("最近协作进展"));
        assert!(!status.reply.contains("secret-password-999"));

        // S11: Plaintext password sent in chat is strictly rejected without mutating DB
        {
            let tx = store.db.transaction().unwrap();
            let req = parse_fast_assist_command(
                "协助 TSK-0038 账号 superadmin 密码：secret-password-999",
                "TSK-0038 账号 superadmin 密码：secret-password-999",
            );
            let res = resolve_from_channel(&tx, "ws1", "user1", &req, 130).unwrap();
            assert!(!res.resolved);
            assert!(res.reply.contains("请勿在聊天消息中发送明文密码"));
            let st: String = tx
                .query_row(
                    "SELECT state FROM runtime_assist_requests WHERE id=?1",
                    [&aid1],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(st, "pending");
        }

        // Open a second active assist (decision on TSK-0039) to verify S13 disambiguation
        let a2 = store
            .open_or_merge_runtime_assist(
                "runner-1",
                CreateAssistInput {
                    task_id: 39,
                    activity_id: "decision_gate".into(),
                    kind: "decision".into(),
                    target_url: "http://127.0.0.1:8791/workbench".into(),
                    required_role: String::new(),
                    affected_summary: "退款金额四舍五入口径需业务确认".into(),
                    source_attempt_id: None,
                    affinity_node_id: None,
                    checkpoint_json: None,
                },
                132,
            )
            .unwrap();
        let aid2 = a2["id"].as_str().unwrap().to_owned();

        // S13: Multiple active assists without task ref -> disambiguation list, no mutation
        {
            let tx = store.db.transaction().unwrap();
            let req = parse_fast_assist_command("协助 使用项目默认账号", "使用项目默认账号");
            let res = resolve_from_channel(&tx, "ws1", "user1", &req, 135).unwrap();
            assert!(!res.resolved);
            assert!(res.reply.contains("多项待处理"));
            assert!(res.reply.contains("TSK-0038"));
            assert!(res.reply.contains("TSK-0039"));
        }

        // S12: Resolve TSK-0038 with project default identity -> wakes Leader Agent (gen 1)
        {
            let tx = store.db.transaction().unwrap();
            let req = parse_fast_assist_command(
                "协助 TSK-0038 使用项目默认账号",
                "TSK-0038 使用项目默认账号",
            );
            let res = resolve_from_channel(&tx, "ws1", "user1", &req, 140).unwrap();
            assert!(res.resolved);
            assert_eq!(res.task_id, Some(38));
            assert!(res.reply.contains("已选用项目测试身份「超管（su***in）」"));
            assert!(res.reply.contains("已唤醒 Leader Agent（第 1 代规划）"));
            assert!(!res.reply.contains("secret-password-999"));
            tx.commit().unwrap();
        }
        let (st1, mode1, gen1): (String, String, Option<i64>) = store
            .db
            .query_row(
                "SELECT state, resolution_mode, resumed_work_generation FROM runtime_assist_requests WHERE id=?1",
                [&aid1],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(st1, "resolved");
        assert_eq!(mode1, "existing_identity");
        assert_eq!(gen1, Some(1));
        let disp_reason: String = store
            .db
            .query_row(
                "SELECT reason FROM master_planning_dispatch WHERE work_id=301",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(disp_reason, "runtime_assist:existing_identity");

        for (mode,note) in [("provide_decision","请解释证据？"),("provide_decision","请解释证据？"),("provide_material","补充材料甲"),("provide_decision","是否已核实？")] {
            let tx=store.db.transaction().unwrap();
            let req=AssistResolveRequest{assist_id:Some(aid2.clone()),mode:Some(mode.into()),note:Some(note.into()),raw_text:note.into(),..Default::default()};
            let res=resolve_from_channel(&tx,"ws1","user1",&req,144).unwrap();
            assert!(!res.resolved && res.reply.contains("未提交决定"));
            tx.commit().unwrap();
        }
        assert_eq!(store.db.query_row("SELECT COUNT(*) FROM assist_dialog WHERE assist_id=?",[&aid2],|r|r.get::<_,i64>(0)).unwrap(),3);
        // S14a: Resolve decision assist on TSK-0039
        {
            let tx = store.db.transaction().unwrap();
            let req = parse_fast_assist_command(
                "协助 TSK-0039 裁决：按向上取整到分验收",
                "TSK-0039 裁决：按向上取整到分验收",
            );
            let res = resolve_from_channel(&tx, "ws1", "user1", &req, 145).unwrap();
            assert!(res.resolved);
            assert!(res.reply.contains("已提交业务裁决"));
            assert!(res.reply.contains("Leader Agent"));
            tx.commit().unwrap();
        }
        let (st2, mode2): (String, String) = store
            .db
            .query_row(
                "SELECT state, resolution_mode FROM runtime_assist_requests WHERE id=?1",
                [&aid2],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(st2, "resolved");
        assert_eq!(mode2, "provide_decision");
        let tx=store.db.transaction().unwrap();
        let ctx=super::runtime_assist::pending_leader_assist_recovery(&tx,39,302).unwrap().unwrap();
        assert_eq!(ctx["dialogue"][3]["original"],"按向上取整到分验收");
        tx.commit().unwrap();

        // S14b: Skip assist on TSK-0040
        let a3 = store
            .open_or_merge_runtime_assist(
                "runner-1",
                CreateAssistInput {
                    task_id: 40,
                    activity_id: "material_gate".into(),
                    kind: "material".into(),
                    target_url: "http://127.0.0.1:8791/workbench".into(),
                    required_role: String::new(),
                    affected_summary: "缺少导出字段映射说明".into(),
                    source_attempt_id: None,
                    affinity_node_id: None,
                    checkpoint_json: None,
                },
                148,
            )
            .unwrap();
        let aid3 = a3["id"].as_str().unwrap().to_owned();
        {
            let tx = store.db.transaction().unwrap();
            let req = parse_fast_assist_command("协助 TSK-0040 跳过 暂不验证导出", "TSK-0040 跳过 暂不验证导出");
            let res = resolve_from_channel(&tx, "ws1", "user1", &req, 150).unwrap();
            assert!(res.resolved);
            assert!(res.reply.contains("已登记跳过裁决"));
            tx.commit().unwrap();
        }
        let (st3, mode3): (String, String) = store
            .db
            .query_row(
                "SELECT state, resolution_mode FROM runtime_assist_requests WHERE id=?1",
                [&aid3],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(st3, "closed");
        assert_eq!(mode3, "skip");
    }

    include!("../../fixtures/shared_context.rs");

    #[test]
    fn proactive_assist_notify_peek_take_outcome_dedup_and_version_bump() {
        let (_tmp, mut store, token) = seed_gap_d_store();
        let cursor = Cursor {
            robot: 1,
            generation: 1,
            epoch: 1,
        };

        // Nothing pending yet -> peek returns Null
        let empty = store
            .managed_assist_notify(
                &token,
                serde_json::from_value::<AssistNotify>(json!({"cursor": cursor})).unwrap(),
                120,
            )
            .unwrap();
        assert!(empty.is_null());

        // Open pending login assist on TSK-0038
        let opened = store
            .open_or_merge_runtime_assist(
                "runner-1",
                CreateAssistInput {
                    task_id: 38,
                    activity_id: "browser_exploration".into(),
                    kind: "login".into(),
                    target_url: "http://127.0.0.1:8791/workbench".into(),
                    required_role: String::new(),
                    affected_summary: "浏览器探索命中登录页".into(),
                    source_attempt_id: None,
                    affinity_node_id: None,
                    checkpoint_json: None,
                },
                125,
            )
            .unwrap();
        let aid = opened["id"].as_str().unwrap().to_owned();

        // Peek returns (aid, version=1)
        let peek = store
            .managed_assist_notify(
                &token,
                serde_json::from_value::<AssistNotify>(json!({"cursor": cursor})).unwrap(),
                130,
            )
            .unwrap();
        assert_eq!(peek["assist_id"], aid);
        assert_eq!(peek["assist_version"], 1);
        assert_eq!(peek["task"], 38);

        // Take returns desensitized actionable DingTalk notification body
        let grant = store
            .managed_assist_notify(
                &token,
                serde_json::from_value::<AssistNotify>(json!({
                    "cursor": cursor,
                    "take": [aid, 1]
                }))
                .unwrap(),
                131,
            )
            .unwrap();
        assert_eq!(grant["app"], "dingapp-gapd");
        assert_eq!(grant["recipient"], "staff-001");
        let body = grant["body"].as_str().unwrap();
        assert!(body.contains("TSK-0038"));
        assert!(body.contains("超管（su***in，默认）"));
        assert!(body.contains("协助 TSK-0038 使用项目默认账号"));
        assert!(!body.contains("secret-password-999"));

        // Report channel_accepted
        let done = store
            .managed_assist_notify(
                &token,
                serde_json::from_value::<AssistNotify>(json!({
                    "cursor": cursor,
                    "outcome": [aid, 1, "channel_accepted", "pqk-assist-v1"]
                }))
                .unwrap(),
                132,
            )
            .unwrap();
        assert_eq!(done["state"], "channel_accepted");

        // Second peek for version 1 returns Null (at-most-once deduplication)
        let dedup = store
            .managed_assist_notify(
                &token,
                serde_json::from_value::<AssistNotify>(json!({"cursor": cursor})).unwrap(),
                133,
            )
            .unwrap();
        assert!(dedup.is_null());

        // Interrupt assist -> version bumps to 2 -> peek triggers a fresh notification!
        store
            .mark_runtime_assist_interrupted(&aid, "runner-1", "登录租约超时中断", 140)
            .unwrap();
        let peek_v2 = store
            .managed_assist_notify(
                &token,
                serde_json::from_value::<AssistNotify>(json!({"cursor": cursor})).unwrap(),
                141,
            )
            .unwrap();
        assert_eq!(peek_v2["assist_id"], aid);
        assert_eq!(peek_v2["assist_version"], 2);
    }
}

