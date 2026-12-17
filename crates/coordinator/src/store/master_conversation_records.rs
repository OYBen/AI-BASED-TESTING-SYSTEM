use rusqlite::{Connection, OptionalExtension, params};

use super::{Error, valid_text, workspace_auth::DingTalkIdentity};

pub(super) fn inbound(
    db: &Connection,
    identity: &DingTalkIdentity,
    intake: &str,
    ordinal: i64,
    source_id: &str,
    body: &str,
    sent_at: Option<i64>,
    fingerprint: &str,
    now: i64,
) -> Result<(), Error> {
    let Some(segment) = identity.managed_segment else {
        return Ok(());
    };
    let logical_key = format!("master:inbound:{intake}:{ordinal}");
    let id = record_inbound(
        db,
        identity,
        segment,
        &logical_key,
        source_id,
        body,
        sent_at,
        fingerprint,
        now,
        "accepted",
    )?;
    db.execute(
        "INSERT INTO master_conversation_inbound VALUES(?1,?2,?3)",
        params![intake, ordinal, id],
    )?;
    link_task(db, intake)
}

pub(super) fn record_inbound(
    db: &Connection,
    identity: &DingTalkIdentity,
    segment: i64,
    logical_key: &str,
    source_id: &str,
    body: &str,
    sent_at: Option<i64>,
    fingerprint: &str,
    now: i64,
    business_state: &str,
) -> Result<i64, Error> {
    if !valid_text(body, 8192) || sent_at.is_none_or(|at| at < 1 || at > now + 60) {
        return Err(Error::BadRequest("verified source body and time required"));
    }
    let name: Option<String> = db
        .query_row(
            "SELECT display_name FROM workbench_accounts WHERE principal_id=?1",
            [&identity.principal_id],
            |r| r.get(0),
        )
        .optional()?;
    let (name, source) = name
        .as_deref()
        .filter(|v| !v.trim().is_empty())
        .map_or(("未确认", "unknown"), |v| (v, "workbench_name"));

    let inserted = db.execute("INSERT INTO conversation_messages(segment_id,logical_key,source_message_id,source_fingerprint,direction,
        sender_principal_id,sender_name,recipient_name,sent_at,recorded_at,business_state,content_state,sender_name_source)
        SELECT id,?2,?3,?4,'inbound',?5,?6,robot_name,?7,?8,?10,'available',?9 FROM conversation_segments WHERE id=?1",
        params![segment,logical_key,source_id,fingerprint,identity.principal_id,name,sent_at,now,source,business_state])?;
    if inserted != 1 {
        return Err(Error::Conflict("inbound conversation segment unavailable"));
    }
    let id = db.last_insert_rowid();
    db.execute(
        "INSERT INTO conversation_message_versions VALUES(?1,1,'recorded',?2,?3)",
        params![id, body, now],
    )?;
    Ok(id)
}

pub(super) fn link_task(db: &Connection, intake: &str) -> Result<(), Error> {
    db.execute("WITH references_now AS (
        SELECT task_id FROM master_attribution_tasks WHERE intake_key=?1
        UNION SELECT task_id FROM master_actions WHERE intake_key=?1 AND task_id IS NOT NULL
      ), unique_task AS (SELECT CASE WHEN count(*)=1 AND (SELECT count(*) FROM master_items WHERE intake_key=?1)=1 THEN MIN(task_id) END AS task_id FROM references_now)
      UPDATE conversation_messages SET task_id=(SELECT task_id FROM unique_task)
      WHERE id IN (SELECT message_id FROM master_conversation_inbound WHERE intake_key=?1)
         OR id IN (SELECT x.message_id FROM master_conversation_outbound x
           JOIN master_notification_outbox o ON o.id=x.notification_id WHERE o.intake_key=?1 AND o.intake_ordinal IS NOT NULL)",
        [intake])?;
    Ok(())
}

pub(super) fn authorize_outbound(
    db: &Connection,
    id: i64,
    intake: &str,
    segment: i64,
    task: Option<i64>,
    generation: i64,
    deadline: i64,
    body: &str,
    now: i64,
) -> Result<(), Error> {
    let prior:Option<(i64,String,Option<String>)>=db.query_row(
        "SELECT m.id,m.content_state,v.body FROM master_conversation_outbound x JOIN conversation_messages m ON m.id=x.message_id
         LEFT JOIN conversation_message_versions v ON v.message_id=m.id AND v.revision=1 WHERE x.notification_id=?1",
        [id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?;
    if let Some((message, state, original)) = prior {
        if state != "available" || original.as_deref() != Some(body) {
            return Err(Error::Conflict(
                "stored delivery is unavailable or its text changed",
            ));
        }
        db.execute(
            "UPDATE conversation_messages SET transmission='dispatching',attempt_generation=?2,
            attempt_deadline=?3 WHERE id=?1",
            params![message, generation, deadline],
        )?;
        return Ok(());
    }
    let parent:i64=db.query_row("SELECT message_id FROM master_conversation_inbound WHERE intake_key=?1 AND item_ordinal=0",
        [intake],|r|r.get(0)).optional()?.ok_or(Error::Conflict("original verified message was not recorded"))?;
    let inserted=db.execute("INSERT INTO conversation_messages(segment_id,logical_key,direction,sender_name,recipient_name,
        recorded_at,business_state,task_id,reply_to,content_state,transmission,attempt_generation,attempt_deadline,sender_name_source)
        SELECT s.id,?2,'outbound',s.robot_name,original.sender_name,?3,'reply',?4,?5,'available','dispatching',?6,?7,'registered_robot'
        FROM conversation_segments s JOIN conversation_messages original ON original.id=?5 AND original.segment_id=s.id
        WHERE s.id=?1",params![segment,format!("master:outbound:{id}"),now,task,parent,generation,deadline])?;
    if inserted != 1 {
        return Err(Error::Conflict("original message scope changed"));
    }
    let message = db.last_insert_rowid();
    db.execute(
        "INSERT INTO conversation_message_versions VALUES(?1,1,'recorded',?2,?3)",
        params![message, body, now],
    )?;
    db.execute(
        "INSERT INTO master_conversation_outbound VALUES(?1,?2)",
        params![id, message],
    )?;
    Ok(())
}

pub(super) fn observe_outbound(
    db: &Connection,
    id: i64,
    generation: i64,
    next: &str,
    reference: Option<&str>,
) -> Result<(), Error> {
    let state = if next == "failed" { "unknown" } else { next };
    let changed=db.execute("UPDATE conversation_messages SET transmission=?3,attempt_deadline=NULL,destination_reference=?4
        WHERE id=(SELECT message_id FROM master_conversation_outbound WHERE notification_id=?1) AND attempt_generation=?2",
        params![id,generation,state,reference])?;
    if changed != 1 {
        return Err(Error::Conflict(
            "no matching authorized conversation delivery",
        ));
    }
    Ok(())
}
