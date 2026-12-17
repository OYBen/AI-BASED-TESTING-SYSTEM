use super::{
    Error,
    master_cases::{
        self,
        followup::{self, Proposal},
    },
    trusted_channel_identities::intake_authorized,
    workspace_auth::require_workspace_permission as permit,
};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::json;
type Res<T> = Result<T, Error>;

pub(crate) struct Part<'a> {
    kind: &'static str,
    text: &'a str,
}
pub(crate) fn split(body: &str) -> Option<Vec<Part<'_>>> {
    // Addressed case responses belong to the existing case handler before any splitting.
    if body.trim_start().starts_with("受理 #") { return None; }
    let parts: Vec<_> = body
        .split(['；', ';', '\n', '，'])
        .map(|s| s.trim().trim_end_matches(['。', '？', '?']))
        .filter(|s| !s.is_empty())
        .map(|raw| {
            let t = raw.strip_prefix("再").unwrap_or(raw).trim();
            let t = t.strip_prefix("请").unwrap_or(t).trim();
            let kind = if t.starts_with("查") && (t.contains("进度") || t.contains("结果")) {
                "status"
            } else if t.starts_with("分析") || t.starts_with("只分析") {
                "analysis"
            } else if t.starts_with("继续受理") && t.contains("缺陷") {
                "continue"
            } else if t.starts_with("独立回归") && t.contains("缺陷") {
                "regress"
            } else if matches!(t, "用最新版" | "使用最新版" | "用最新版本") {
                "ambiguous"
            } else if t.starts_with("验证缺陷") {
                "verify"
            } else if ["测试", "帮我测试", "帮我测一下", "验证"]
                .iter()
                .any(|s| t.starts_with(s))
            {
                "test"
            } else {
                "unclear"
            };
            Part { kind, text: t }
        })
        .collect();
    if parts.is_empty()
        || parts.len() > 8
        || body.len() > 8192
        || body.trim_start().starts_with('/')
    {
        return None;
    }
    let special = parts.iter().any(|p| {
        matches!(
            p.kind,
            "analysis" | "status" | "continue" | "regress" | "ambiguous" | "verify"
        )
    });
    (special || parts.iter().filter(|p| p.kind == "test").count() > 1).then_some(parts)
}

pub(crate) struct Route<'a> {
    pub user: &'a str,
    pub workspace: &'a str,
    pub origin: (&'a str, &'a str, &'a str),
    pub sender: &'a str,
    pub key: &'a str,
    pub receipt: i64,
    pub now: i64,
}
fn visible(db: &Connection, r: &Route<'_>, id: i64) -> Res<bool> {
    let key:Option<String>=db.query_row("SELECT i.intake_key FROM master_cases c JOIN master_intakes i USING(intake_key) WHERE c.id=? AND i.sender_staff_id=? AND i.conflicted=0",params![id,r.sender],|row|row.get(0)).optional()?;
    let Some(k) = key else { return Ok(false) };
    Ok(intake_authorized(db, &k, r.now)?
        && master_cases::query_context(db, id, r.user, r.workspace, r.origin)?.is_some())
}
fn num(t: &str) -> Option<i64> {
    t.split_once('#')?
        .1
        .split_whitespace()
        .next()?
        .parse::<i64>()
        .ok()
        .filter(|n| *n > 0)
}
struct Answer {
    outcome: &'static str,
    case: Option<i64>,
    task: Option<i64>,
    refs: Vec<i64>,
    text: String,
}
fn clarify(t: &str) -> Answer {
    Answer {
        outcome: "clarify",
        case: None,
        task: None,
        refs: vec![],
        text: t.to_owned(),
    }
}
fn apply(tx: &Transaction<'_>, r: &Route<'_>, p: &Part<'_>, item: &str) -> Res<Answer> {
    let t = p.text;
    let unavailable = Error::Forbidden("unavailable case");
    if p.kind == "ambiguous" {
        let mut st=tx.prepare("SELECT c.id FROM master_cases c JOIN master_intakes i USING(intake_key)
 WHERE i.principal_id=? AND i.workspace_id=? AND i.app_id=? AND i.corp_id=? AND i.conversation_id=?
 AND NOT EXISTS(SELECT 1 FROM checklist_case_tasks t WHERE t.case_id=c.id)
 AND NOT EXISTS(SELECT 1 FROM master_case_material_updates m WHERE m.case_id=c.id) ORDER BY c.id DESC")?;
        let ids = st.query_map(
            params![r.user, r.workspace, r.origin.0, r.origin.1, r.origin.2],
            |row| row.get::<_, i64>(0),
        )?;
        let mut refs = vec![];
        for id in ids {
            let id = id?;
            if visible(tx, r, id)? {
                refs.push(id);
                if refs.len() == 5 {
                    break;
                }
            }
        }
        let options = refs
            .iter()
            .map(|n| format!("受理 #{n}"))
            .collect::<Vec<_>>()
            .join("、");
        return Ok(Answer {
            refs,
            text: if options.is_empty() {
                "请提供要补充的受理号。".to_owned()
            } else {
                format!("请确认将最新版补到哪件：{options}？")
            },
            ..clarify("")
        });
    }
    if p.kind == "status" {
        let Some(id) = num(t) else {
            return Ok(clarify("查询进度请补充受理号。"));
        };
        if !visible(tx, r, id)? {
            return Err(unavailable);
        }
        let task:Option<(i64,String)>=tx.query_row("SELECT t.id,t.status FROM checklist_case_tasks l JOIN tasks t ON t.id=l.task_id WHERE l.case_id=?",[id],|x|Ok((x.get(0)?,x.get(1)?))).optional()?;
        let text = match &task {
            Some((task, state)) => format!("受理 #{id}，任务 #{task} 当前状态 {state}。"),
            None => format!("受理 #{id} 已受理，尚未建单。"),
        };
        return Ok(Answer {
            outcome: "queried",
            case: Some(id),
            task: task.map(|x| x.0),
            refs: vec![id],
            text,
        });
    }
    if matches!(p.kind, "continue" | "regress" | "verify") {
        let Some(id) = num(t) else {
            return Ok(clarify(
                "请提供缺陷来源受理号和目标构建，注明续办或独立回归。",
            ));
        };
        if !visible(tx, r, id)? {
            return Err(unavailable);
        }
        let Some((_, rest)) = t.split_once("缺陷") else {
            return Err(unavailable);
        };
        let Some((external, build)) = rest.trim().split_once(" 构建 ") else {
            return Ok(clarify("请注明缺陷标识和构建。"));
        };
        if !super::valid_text(build, 128) || build.contains(char::is_whitespace) {
            return Err(unavailable);
        }
        let mut stmt=tx.prepare("SELECT d.id,c.version FROM product_defects d JOIN master_cases c ON c.id=?1 JOIN checklist_case_tasks t ON t.case_id=c.id
 WHERE d.external_id=?2 AND d.source_workspace_id=?3 AND (d.source_task_id=t.task_id OR EXISTS(SELECT 1 FROM task_lifecycle_exclusive_children l WHERE l.parent_task_id=t.task_id AND l.child_task_id=d.source_task_id)) LIMIT 2")?;
        let matches = stmt
            .query_map(params![id, external.trim(), r.workspace], |x| {
                Ok((x.get::<_, i64>(0)?, x.get::<_, i64>(1)?))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        let [(defect, v)] = matches.as_slice() else {
            return Err(unavailable);
        };
        let proposal = if p.kind == "regress" {
            Proposal::NewRegression {
                source_case_number: id,
                defect_id: *defect,
                target_build: build.into(),
                test_scope: format!("缺陷 {}", external.trim()),
            }
        } else {
            Proposal::ContinueDefect {
                case_number: id,
                expected_version: *v,
                defect_id: *defect,
                target_build: build.into(),
            }
        };
        followup::record(tx, r.key, item, r.user, r.workspace, t, t, proposal, r.now)?;
        let (case,task):(Option<i64>,Option<i64>)=tx.query_row("SELECT case_id,verification_task_id FROM master_case_channel_updates WHERE intake_key=? AND item_ref=?",params![r.key,item],|row|Ok((row.get(0)?,row.get(1)?)))?;
        let Some(case) = case else {
            return Err(unavailable);
        };
        let (outcome, text) = if let Some(task) = task {
            (
                "continued",
                format!("受理 #{case}，已向原验证任务 #{task} 补充构建。"),
            )
        } else {
            (
                "regression",
                format!("独立回归已受理 #{case}，已引用受理 #{id} 的原缺陷。"),
            )
        };
        return Ok(Answer {
            outcome,
            case: Some(case),
            task,
            refs: vec![id, case],
            text,
        });
    }
    if p.kind == "test" {
        let Some(target) = ["帮我测试", "帮我测一下", "测试", "验证"]
            .iter()
            .find_map(|k| t.strip_prefix(k))
            .map(str::trim)
            .filter(|s| {
                !s.is_empty() && !matches!(*s, "一下" | "这个" | "下") && !s.starts_with("缺陷")
            })
        else {
            return Ok(clarify("请明确要测试的对象。"));
        };
        let id = master_cases::accept_case(tx, r.key, item, target, r.now)?;
        return Ok(Answer {
            outcome: "accepted",
            case: Some(id),
            task: None,
            refs: vec![id],
            text: format!("已受理 #{id}，请补充项目、构建和测试范围。"),
        });
    }
    if p.kind == "analysis" {
        let subject = t.trim_start_matches("只").trim_start_matches("分析").trim();
        if subject.is_empty() || subject.starts_with("这个") {
            return Ok(clarify("请明确分析对象及其版本。"));
        }
        let id = master_cases::accept_case(tx, r.key, item, t, r.now)?;
        let mut a = Answer {
            outcome: "accepted",
            case: Some(id),
            task: None,
            refs: vec![id],
            text: format!("分析已受理 #{id}，请补充项目和版本。"),
        };
        if let Some((objective, tail)) = subject.split_once(" 项目 ")
            && !objective.trim().is_empty()
            && let Some((pr, build)) = tail.split_once(" 版本 ")
            && !pr.contains(char::is_whitespace)
            && !build.contains(char::is_whitespace)
            && super::valid_text(build, 128)
            && !matches!(build, "未知" | "待补" | "待定")
        {
            permit(
                tx,
                r.user,
                "project.read",
                r.workspace,
                Some(pr),
                "project",
                pr,
            )?;
            permit(
                tx,
                r.user,
                "task.create",
                r.workspace,
                Some(pr),
                "project",
                pr,
            )?;
            let scope = format!("仅分析{objective}，交付影响分析报告，不执行测试");
            let task = master_cases::complete_channel_case(
                tx,
                r.user,
                r.workspace,
                r.origin,
                master_cases::ChannelCaseProject {
                    id,
                    version: 1,
                    project: pr,
                    build,
                    scope: &scope,
                },
                item,
                r.receipt,
                r.now,
            )?;
            if !visible(tx, r, id)? {
                return Err(unavailable);
            }
            let work: Option<i64> = tx
                .query_row(
                    "SELECT id FROM master_planning_work WHERE task_id=? AND state='ready'",
                    [task],
                    |row| row.get(0),
                )
                .optional()?;
            a.task = Some(task);
            if work.is_some() {
                a.outcome = "delegated";
                a.text = format!("分析已受理 #{id}，任务 #{task} 已交单，待 Leader 领取。")
            } else {
                a.outcome = "numbered";
                a.text = format!("分析已受理 #{id}，任务 #{task} 待交单。")
            }
        }
        return Ok(a);
    }
    Ok(clarify("请明确这项请求的对象或操作。"))
}

pub(crate) fn handle(tx: &Transaction<'_>, r: Route<'_>, parts: &[Part<'_>]) -> Res<String> {
    let mut lines = vec![];
    let mut asked=0;
    let mut deferred=0;
    let mut waiting=Vec::new();
    for (idx, p) in parts.iter().enumerate() {
        let ordinal = (idx + 1) as i64;
        let item = format!("intent-{ordinal}");
        tx.execute_batch("SAVEPOINT intent_part")?;
        let a = match apply(tx, &r, p, &item) {
            Ok(a) => {
                tx.execute_batch("RELEASE intent_part")?;
                a
            }
            Err(
                Error::Forbidden(_) | Error::NotFound | Error::Conflict(_) | Error::BadRequest(_),
            ) => {
                tx.execute_batch("ROLLBACK TO intent_part; RELEASE intent_part")?;
                Answer {
                    outcome: "denied",
                    ..clarify("暂时无法处理该项，请核对权限和输入。")
                }
            }
            Err(e) => return Err(e),
        };
        if !tx
            .prepare("SELECT 1 FROM master_items WHERE intake_key=? AND ordinal=?")?
            .exists(params![r.key, ordinal])?
        {
            tx.execute(
                "INSERT INTO master_items VALUES(?,?,?)",
                params![r.key, ordinal, item],
            )?;
        }
        tx.execute(
            "INSERT INTO master_intent_parts VALUES(?,?,?,?,?,?,?,?)",
            params![
                r.receipt,
                ordinal,
                r.key,
                p.kind,
                a.outcome,
                a.case,
                a.task,
                json!(a.refs).to_string()
            ],
        )?;
        // Count a fact separately for each case. Preserve every accepted number
        // and every independent result even when the current question budget is used.
        let text=if a.outcome=="accepted" && let Some(id)=a.case {
            waiting.push((id,p.kind));
            if p.kind=="analysis"{format!("分析已受理 #{id}。")}else{format!("已受理 #{id}。")}
        } else if a.outcome=="clarify" {
            if asked<5 {asked+=1;a.text}else{deferred+=1;"保留待澄清。".to_owned()}
        } else {a.text};
        lines.push(format!("{ordinal}. {text}"))
    }
    for (id,kind) in waiting {
        let fields=if kind=="analysis"{&["项目","版本"][..]}else{&["项目","构建","测试范围"][..]};
        let count=fields.len().min(5-asked);
        if count>0 {
            lines.push(format!("受理 #{id} 请补充{}。",fields[..count].join("、")));
            asked+=count;
        }
        deferred+=fields.len()-count;
    }
    tx.execute("INSERT INTO master_intent_question_budget VALUES(?,?,?)",params![r.receipt,asked as i64,deferred as i64])?;
    tx.execute(
        "UPDATE master_intakes SET state='completed' WHERE intake_key=?",
        [r.key],
    )?;
    Ok(lines.join("\n"))
}

pub(crate) fn disclose(
    db: &Connection,
    receipt: i64,
    user: &str,
    workspace: &str,
    now: i64,
) -> Res<bool> {
    if let Some((case, expected)) = db
        .query_row(
            "SELECT case_id,projection_hash FROM master_shared_reply_guard WHERE receipt_id=?",
            [receipt],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)),
        )
        .optional()?
    {
        let view = super::shared_case_actions::projection(db, case, user, now)?;
        let (app,corp,chat,text):(String,String,String,String)=db.query_row(
            "SELECT s.app_id,s.corp_id,s.source_conversation,v.body FROM dingtalk_integration_receipts r
             JOIN conversation_segments s ON s.id=r.segment_id JOIN master_bot_command_receipts b ON b.receipt_id=r.id
             JOIN conversation_message_versions v ON v.message_id=b.message_id AND v.revision=1 WHERE r.id=?",[receipt],
            |x|Ok((x.get(0)?,x.get(1)?,x.get(2)?,x.get(3)?)))?;
        return Ok(!view.is_null()
            && super::digest(&serde_json::to_vec(&view)?) == expected
            && super::shared_case_actions::disclose(
                db,
                user,
                workspace,
                (&app, &corp, &chat),
                &text,
                now,
            )?);
    }
    let mut st=db.prepare("SELECT p.references_json,i.app_id,i.corp_id,i.conversation_id,i.sender_staff_id,i.intake_key,p.task_id
 FROM master_intent_parts p JOIN master_intakes i USING(intake_key) WHERE p.receipt_id=? AND i.principal_id=? AND i.workspace_id=?")?;
    let mut rows = st.query(params![receipt, user, workspace])?;
    while let Some(row) = rows.next()? {
        let (app, corp, chat, sender, key): (String, String, String, String, String) = (
            row.get(1)?,
            row.get(2)?,
            row.get(3)?,
            row.get(4)?,
            row.get(5)?,
        );
        let r = Route {
            user,
            workspace,
            origin: (&app, &corp, &chat),
            sender: &sender,
            key: &key,
            receipt,
            now,
        };
        if !intake_authorized(db, &key, now)? {
            return Ok(false);
        }
        for id in serde_json::from_str::<Vec<i64>>(&row.get::<_, String>(0)?)? {
            if !visible(db, &r, id)? {
                return Ok(false);
            }
        }
        if let Some(task) = row.get::<_, Option<i64>>(6)? {
            let Some(scope) = super::workspace_scope::task_scope(db, task)? else {
                return Ok(false);
            };
            if scope.workspace_id != workspace
                || permit(
                    db,
                    user,
                    "task.read",
                    workspace,
                    scope.delivery_project_id.as_deref(),
                    "task",
                    &task.to_string(),
                )
                .is_err()
            {
                return Ok(false);
            }
        }
    }
    Ok(true)
}
