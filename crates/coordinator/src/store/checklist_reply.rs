use super::{
    Error, checklist_admin, digest, knowledge_sources, master_cases,
    workspace_auth::require_workspace_permission,
};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
type Res<T> = Result<T, Error>;

fn authorized(
    db: &Connection,
    case: i64,
    version: i64,
    actor: &str,
    space: &str,
) -> Res<Option<String>> {
    let row:Option<(String,String,String,String)>=db.query_row("SELECT f.project,i.app_id,i.corp_id,i.conversation_id
 FROM checklist_instances f JOIN master_cases c ON c.id=f.case_id AND c.version=f.case_version
 JOIN master_intakes i USING(intake_key) JOIN checklist_case_tasks t ON t.case_id=c.id
 JOIN task_scopes s ON s.task_id=t.task_id AND s.delivery_project_id=f.project AND s.workspace_id=f.workspace
 JOIN master_conversation_inbound b ON b.intake_key=c.intake_key
 JOIN conversation_messages m ON m.id=b.message_id JOIN conversation_segments g ON g.id=m.segment_id
 WHERE c.id=? AND c.version=? AND i.workspace_id=? AND i.principal_id=? AND m.content_state='available'
 AND g.body_allowed=1 AND g.kind='direct' AND m.recorded_at+g.retention_seconds>unixepoch()",
 params![case,version,space,actor],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).optional()?;
    let Some((p, app, corp, chat)) = row else {
        return Ok(None);
    };
    if master_cases::query_context(db, case, actor, space, (&app, &corp, &chat))?.is_none()
        || knowledge_sources::permit(db, actor, space, Some(&p), false).is_err()
        || require_workspace_permission(db, actor, "task.create", space, Some(&p), "project", &p)
            .is_err()
    {
        return Ok(None);
    }
    Ok(Some(p))
}

fn ms(s: &str) -> Option<u32> {
    let raw = s
        .trim()
        .strip_suffix("ms")
        .or_else(|| s.trim().strip_suffix("毫秒"))?
        .trim();
    raw.parse::<u32>().ok().filter(|v| *v > 0)
}

// Only propose bounded numeric targets. Hash the entire current evidence, not just its values.
fn conflict(db: &Connection, case: i64, v: i64, p: &str) -> Res<Option<(String, Vec<u32>)>> {
    let space:Option<String>=db.query_row("SELECT workspace FROM checklist_instances WHERE case_id=? AND case_version=? AND project=?
 AND json_type(manifest,'$.facts.I040')='object' AND coalesce(json_extract(manifest,'$.facts.I040.incompatible'),0)=0",
 params![case,v,p],|r|r.get(0)).optional()?;
    let Some(space) = space else { return Ok(None) };
    let cfg = checklist_admin::read(db, &space, Some(p))?;
    let mut stmt=db.prepare("SELECT r.source_id,r.source_revision,r.record_ref,r.result,r.value FROM checklist_results r
 JOIN info_project_candidates k ON k.workspace_id=? AND k.project_id=? AND k.source_id=r.source_id AND k.field_id=r.field_id
 WHERE r.case_id=? AND r.case_version=? AND r.field_id='I040' AND r.object_key='target'
 AND r.result IN ('applicable','candidate') ORDER BY r.source_id,r.source_revision,r.record_ref")?;
    let mut rows = stmt.query(params![space, p, case, v])?;
    let mut evidence = vec![];
    let mut targets = std::collections::BTreeSet::new();
    while let Some(r) = rows.next()? {
        let (sid, rev, record, state, value): (i64, i64, String, String, Option<String>) =
            (r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?);
        if !cfg["sources"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|s| s["source_id"] == sid && s["source_revision"] == rev && s["available"] == true)
        {
            continue;
        }
        let Some(n) = value.as_deref().and_then(ms) else {
            return Ok(None);
        };
        if state != "candidate" {
            return Ok(None);
        }
        targets.insert(n);
        evidence.push((sid, rev, record, n));
    }
    if targets.len() != 2 {
        return Ok(None);
    }
    Ok(Some((
        digest(&serde_json::to_vec(&evidence)?),
        targets.into_iter().collect(),
    )))
}

pub(super) fn ask(
    db: &Connection,
    case: i64,
    v: i64,
    actor: &str,
    space: &str,
    sender: &str,
    receipt: i64,
    now: i64,
) -> Res<Option<String>> {
    let Some(p) = authorized(db, case, v, actor, space)? else {
        return Ok(None);
    };
    if !db.prepare("SELECT 1 FROM master_cases c JOIN master_intakes i USING(intake_key) WHERE c.id=? AND i.sender_staff_id=?")?.exists(params![case,sender])?{return Ok(None)}
    let Some((basis, values)) = conflict(db, case, v, &p)? else {
        return Ok(None);
    };
    if db.prepare("SELECT 1 FROM checklist_dialog WHERE case_id=? AND case_version=? AND kind='answer' AND basis=?")?.exists(params![case,v,basis])?{return Ok(None)}
    db.execute(
        "INSERT INTO checklist_dialog VALUES(?,?,?,?,'question',NULL,?,NULL,?)",
        params![receipt, case, v, p, basis, now],
    )?;
    Ok(Some(format!(
        "问题 #{receipt}：响应时间目标采用 {} ms 还是 {} ms？请直接回复适用值。",
        values[0], values[1]
    )))
}

pub(super) fn answer(
    db: &Connection,
    ch: super::master_case_project_questions::Channel<'_>,
    sender: &str,
    identity: &super::trusted_channel_identities::Authentication,
    body: &str,
) -> Res<Option<(i64, String)>> {
    let text = body.trim().trim_end_matches('。');
    let (exact, text) =
        if let Some((id, rest)) = text.strip_prefix("受理 #").and_then(|s| s.split_once('，')) {
            let Ok(id) = id.parse::<i64>() else {
                return Ok(None);
            };
            (Some(id), rest.trim())
        } else {
            (None, text)
        };
    let fw = text.strip_prefix("固件版本为").map(str::trim).filter(|s| {
        !s.is_empty()
            && s.len() <= 40
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b".-_".contains(&b))
    });
    let n = ms(text
        .strip_prefix("按")
        .or_else(|| text.strip_prefix("采用"))
        .unwrap_or(text));
    if n.is_none() && (exact.is_none() || fw.is_none()) {
        return Ok(None);
    }
    let mut st=db.prepare("SELECT c.id,c.version,t.task_id FROM master_cases c JOIN master_intakes i USING(intake_key)
 JOIN checklist_case_tasks t ON t.case_id=c.id WHERE i.app_id=? AND i.corp_id=? AND i.conversation_id=? AND i.sender_staff_id=?
 AND i.principal_id=? AND i.workspace_id=? AND i.conflicted=0 AND (?7 IS NULL OR c.id=?7)
 AND (?8 OR EXISTS(SELECT 1 FROM checklist_dialog q WHERE q.case_id=c.id AND q.case_version=c.version AND q.kind='question' AND q.created_at<=?9 AND NOT EXISTS(SELECT 1 FROM retired_trial_grants WHERE kind='dialog' AND object_id=q.receipt)))")?;
    let mut rows = st.query(params![
        ch.origin.0,
        ch.origin.1,
        ch.origin.2,
        sender,
        ch.principal,
        ch.workspace,
        exact,
        fw.is_some(),
        ch.now
    ])?;
    let mut pending = None;
    while let Some(r) = rows.next()? {
        let (case, v, task): (i64, i64, i64) = (r.get(0)?, r.get(1)?, r.get(2)?);
        let Some(p) = authorized(db, case, v, ch.principal, ch.workspace)? else {
            continue;
        };
        if let Some(fw) = fw {
            db.execute(
                "INSERT INTO checklist_dialog VALUES(?,?,?,?,'firmware',NULL,NULL,?,?)",
                params![ch.receipt, case, v, p, fw, ch.now],
            )?;
            return Ok(Some((
                task,
                format!("受理 #{case} 已记录临时项「固件版本」，仅适用于本办件。"),
            )));
        }
        let q:Option<(i64,String)>=db.query_row("SELECT q.receipt,q.basis FROM checklist_dialog q JOIN master_bot_command_receipts b ON b.receipt_id=q.receipt
 JOIN dingtalk_integration_receipts r ON r.id=q.receipt JOIN dingtalk_integration_receipts a ON a.id=?1
 WHERE q.case_id=?2 AND q.case_version=?3 AND b.delivery='channel_accepted' AND b.principal_id=?4
 AND b.identity_id=?6 AND b.identity_revision=?7 AND q.created_at<=?5 AND NOT EXISTS(SELECT 1 FROM retired_trial_grants WHERE kind='dialog' AND object_id=q.receipt) AND r.conflicted_at_ms IS NULL AND a.occurred_at_ms>=r.received_at_ms
 AND q.receipt=(SELECT max(receipt) FROM checklist_dialog WHERE kind='question' AND case_id=?2)
 AND NOT EXISTS(SELECT 1 FROM checklist_dialog WHERE question=q.receipt)",
 params![ch.receipt,case,v,ch.principal,ch.now,identity.identity_id,identity.revision],|r|Ok((r.get(0)?,r.get(1)?))).optional()?;
        let Some((qid, basis)) = q else { continue };
        let Some((current, vals)) = conflict(db, case, v, &p)? else {
            continue;
        };
        if basis != current {
            continue;
        }
        if pending.is_some() {
            return Ok(None);
        }
        pending = Some((case, v, p, task, qid, basis, vals));
    }
    let (Some((case, v, p, task, qid, basis, vals)), Some(n)) = (pending, n) else {
        return Ok(None);
    };
    if !vals.contains(&n) {
        return Ok(None);
    }
    let value = format!("{n} ms");
    db.execute(
        "INSERT INTO checklist_dialog VALUES(?,?,?,?,'answer',?,?,?,?)",
        params![ch.receipt, case, v, p, qid, basis, value, ch.now],
    )?;
    Ok(Some((
        task,
        format!("受理 #{case} 已确认响应时间目标为 {value}。"),
    )))
}
pub(super) fn disclose(
    db: &Connection,
    receipt: i64,
    actor: &str,
    space: &str,
    now: i64,
) -> Res<bool> {
    let row: Option<(i64, i64, Option<String>, i64)> = db
        .query_row(
            "SELECT case_id,case_version,basis,created_at FROM checklist_dialog WHERE receipt=?",
            [receipt],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()?;
    let Some((case, v, basis, start)) = row else {
        return Ok(true);
    };
    let Some(p) = authorized(db, case, v, actor, space)? else {
        return Ok(false);
    };
    Ok(start <= now && !db.prepare("SELECT 1 FROM retired_trial_grants WHERE kind='dialog' AND object_id=?")?.exists([receipt])? && (basis.is_none() || conflict(db, case, v, &p)?.map(|c| c.0) == basis))
}

pub(super) fn overlay(db: &Connection, case: i64, v: i64, items: &mut Vec<Value>) -> Res<()> {
    let mut st=db.prepare("SELECT d.kind,d.value,d.question,d.basis,d.project,e.id,i.principal_id,i.workspace_id FROM checklist_dialog d
 JOIN master_cases c ON c.id=d.case_id JOIN master_intakes i ON i.intake_key=c.intake_key
 JOIN agent_observation_events e ON e.event_key='dialog:'||d.receipt
 JOIN master_bot_command_receipts b ON b.receipt_id=d.receipt JOIN conversation_messages m ON m.id=b.message_id
 JOIN conversation_segments g ON g.id=m.segment_id JOIN dingtalk_integration_receipts r ON r.id=d.receipt
 WHERE d.case_id=? AND d.case_version=? AND d.kind!='question' AND m.content_state='available' AND g.body_allowed=1
 AND r.conflicted_at_ms IS NULL AND m.recorded_at+g.retention_seconds>unixepoch()
 AND (d.question IS NULL OR EXISTS(SELECT 1 FROM dingtalk_integration_receipts src
 JOIN master_bot_command_receipts prompt ON prompt.receipt_id=src.id
 JOIN conversation_messages original ON original.id=prompt.message_id
 JOIN conversation_segments origin ON origin.id=original.segment_id
 WHERE src.id=d.question AND src.conflicted_at_ms IS NULL AND original.content_state='available'
 AND origin.body_allowed=1 AND original.recorded_at+origin.retention_seconds>unixepoch()))
 AND NOT EXISTS(SELECT 1 FROM checklist_dialog d2 WHERE d2.case_id=d.case_id AND d2.case_version=d.case_version AND d2.kind=d.kind AND d2.receipt>d.receipt)")?;
    let mut rows = st.query(params![case, v])?;
    while let Some(r) = rows.next()? {
        let holder: String = r.get(6)?;
        let space: String = r.get(7)?;
        if authorized(db, case, v, &holder, &space)?.is_none() {
            continue;
        }
        let kind: String = r.get(0)?;
        let value: String = r.get(1)?;
        let event: i64 = r.get(5)?;
        if kind == "firmware" {
            items.push(json!({"field_id":"temporary:firmware","temporary":true,"label":"固件版本","status":"已获取","reason":"原委托人在本办件单独补充","value":value,"object_key":"target","tracked":true,"event_id":event,"impact":"仅供本办件参考，不影响派发","activity":"临时补项","sources":[],"rules":[]}));
        } else if let Some(item) = items
            .iter_mut()
            .find(|x| x["field_id"] == "I040" && x["status"] == "存在冲突")
        {
            let q: i64 = r.get(2)?;
            let basis: String = r.get(3)?;
            let p: String = r.get(4)?;
            if conflict(db, case, v, &p)?.map(|c| c.0) != Some(basis) {
                continue;
            }
            item["value"] = json!(value);
            item["status"] = json!("已获取");
            item["reason"] = json!(format!(
                "原委托人在问题 #{q} 确认本次适用值，保留原冲突来源"
            ));
            item["question_id"] = json!(q);
            item["event_id"] = json!(event);
            item["tracked"] = json!(true);
        }
    }
    Ok(())
}
