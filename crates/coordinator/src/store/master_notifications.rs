use super::{
    Error, Store, digest, valid_text,
    workspace_auth::{DingTalkCaller, DingTalkIdentity, require_workspace_permission},
    workspace_scope::task_scope,
};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::Deserialize;
use serde_json::{Value, json};

const DENIED: Error =
    Error::Forbidden("original conversation audience or task access cannot be revalidated");

pub(super) fn enqueue(db: &Connection, question: i64, work: i64, now: i64) -> Result<(), Error> {
    db.execute("INSERT OR IGNORE INTO master_notification_outbox(question_id,intake_key,segment_id,status,created_at,updated_at)
        SELECT ?1,i.intake_key,i.original_segment_id,
          CASE WHEN i.original_segment_id IS NULL THEN 'unavailable' ELSE 'pending' END,?3,?3
        FROM master_planning_work w JOIN master_intakes i ON i.intake_key=w.intake_key WHERE w.id=?2",
        params![question,work,now])?;
    Ok(())
}

fn archive_basis(db: &Connection, work: i64) -> Result<Option<String>, Error> {
    let mut stmt=db.prepare("SELECT child.task_id,s.review_id,s.document
      FROM master_planning_worker_tasks child JOIN master_planning_release_inputs r ON r.work_id=child.work_id AND r.released_at IS NOT NULL
      JOIN master_planning_work w ON w.id=r.work_id AND w.state='ready'
      JOIN task_scopes parent ON parent.task_id=w.task_id AND parent.scope_version=w.scope_version
      LEFT JOIN task_scopes actual ON actual.task_id=child.task_id AND actual.workspace_id=parent.workspace_id
        AND actual.delivery_project_id IS parent.delivery_project_id
      LEFT JOIN reviews v ON v.source_task_id=child.task_id AND v.status='archived' AND actual.task_id IS NOT NULL
        AND v.id=(SELECT max(rv.id) FROM reviews rv WHERE rv.source_task_id=child.task_id)
      LEFT JOIN report_snapshots s ON s.review_id=v.id
      WHERE child.work_id=?1 ORDER BY child.task_id")?;
    let rows = stmt.query_map([work], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, Option<i64>>(1)?,
            row.get::<_, Option<String>>(2)?,
        ))
    })?;
    let mut versions = Vec::new();
    for row in rows {
        let (task, review, doc) = row?;
        let (Some(review), Some(doc)) = (review, doc) else {
            return Ok(None);
        };
        versions.push((task, review, digest(doc.as_bytes())));
    }
    Ok(if versions.is_empty() {
        None
    } else {
        Some(digest(&serde_json::to_vec(&versions)?))
    })
}

pub(super) fn enqueue_archive(db: &Connection, worker_task: i64, now: i64) -> Result<(), Error> {
    let work: Option<i64> = db
        .query_row(
            "SELECT work_id FROM master_planning_worker_tasks WHERE task_id=?1",
            [worker_task],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(work) = work {
        if let Some(fingerprint) = archive_basis(db, work)? {
            db.execute("INSERT OR IGNORE INTO master_notification_outbox(archive_work_id,archive_fingerprint,intake_key,segment_id,status,created_at,updated_at)
                SELECT ?1,?2,i.intake_key,i.original_segment_id,CASE WHEN i.original_segment_id IS NULL THEN 'unavailable' ELSE 'pending' END,?3,?3
                  FROM master_planning_work w JOIN master_intakes i ON i.intake_key=w.intake_key WHERE w.id=?1",
                params![work,fingerprint,now])?;
        }
    }
    Ok(())
}

pub(super) fn for_question(
    db: &Connection,
    question: i64,
    now: i64,
) -> Result<Option<Value>, Error> {
    Ok(db.query_row("SELECT id,status,generation,lease_until,updated_at FROM master_notification_outbox WHERE question_id=?1",
        [question],|r| {
            let stored:String=r.get(1)?;
            let expiry:Option<i64>=r.get(3)?;
            let state=if stored=="dispatching" && expiry.is_some_and(|end|end<=now){"unknown"}else{stored.as_str()};
            Ok(json!({"id":r.get::<_,i64>(0)?,"state":state,"generation":r.get::<_,i64>(2)?,
                "updated_at":r.get::<_,i64>(4)?}))
        }).optional()?)
}

pub(super) fn for_archive(db: &Connection, work: i64, now: i64) -> Result<Option<Value>, Error> {
    Ok(db.query_row("SELECT id,status,generation,lease_until,archive_fingerprint FROM master_notification_outbox WHERE archive_work_id=?1",
        [work],|row|{
            let status:String=row.get(1)?;
            let expiry:Option<i64>=row.get(3)?;
            Ok(json!({"id":row.get::<_,i64>(0)?,"state":if status=="dispatching"&&expiry.is_some_and(|end|end<=now){"unknown"}else{status.as_str()},
                "generation":row.get::<_,i64>(2)?,"report_basis":row.get::<_,String>(4)?}))
        }).optional()?)
}

pub(super) fn enqueue_intake_question(
    db: &Connection,
    intake: &str,
    ordinal: i64,
    now: i64,
) -> Result<(), Error> {
    db.execute("INSERT OR IGNORE INTO master_notification_outbox(intake_key,intake_ordinal,segment_id,status,created_at,updated_at)
        SELECT intake_key,?2,original_segment_id,CASE WHEN original_segment_id IS NULL THEN 'unavailable' ELSE 'pending' END,?3,?3
        FROM master_intakes WHERE intake_key=?1",params![intake,ordinal,now])?;
    Ok(())
}

pub(super) fn intake_clarification_projection(
    db: &Connection,
    key: &str,
    ordinal: i64,
    now: i64,
) -> Result<Option<Value>, Error> {
    Ok(db.query_row("SELECT o.id,json_extract(a.proposal,'$.objective'),r.received_at,o.status,o.lease_until
        FROM master_notification_outbox o JOIN master_actions a ON a.intake_key=o.intake_key AND a.item_ordinal=o.intake_ordinal
        LEFT JOIN master_intake_replies r ON r.intake_key=a.intake_key AND r.item_ordinal=a.item_ordinal
        WHERE o.intake_key=?1 AND o.intake_ordinal=?2 AND a.reason='clarification_suggested'",
        params![key,ordinal],|row|{
            let received:Option<i64>=row.get(2)?;
            let status:String=row.get(3)?;
            let lease:Option<i64>=row.get(4)?;
            Ok(json!({"id":row.get::<_,i64>(0)?,"question":row.get::<_,String>(1)?,
                "state":if received.is_some(){"answered"}else{"waiting_answer"},
                "notification_state":if status=="dispatching"&&lease.is_some_and(|deadline|deadline<=now){"unknown"}else{status.as_str()}}))
        }).optional()?)
}

fn intake_question(db: &Connection, message: &Message) -> Result<Option<String>, Error> {
    Ok(db.query_row("SELECT json_extract(a.proposal,'$.objective') FROM master_actions a
        JOIN master_intakes i ON i.intake_key=a.intake_key
        WHERE a.intake_key=?1 AND a.item_ordinal=?2 AND a.reason='clarification_suggested'
          AND i.mode='master' AND i.conflicted=0
          AND NOT EXISTS(SELECT 1 FROM master_intake_replies r WHERE r.intake_key=a.intake_key AND r.item_ordinal=a.item_ordinal)",
        params![message.intake_key,message.intake_ordinal],|r|r.get(0)).optional()?)
}

struct Message {
    id: i64,
    task: Option<i64>,
    intake_key: String,
    intake_ordinal: Option<i64>,
    segment_id: i64,
    question: Option<i64>,
    archive_work: Option<i64>,
    archive_fingerprint: Option<String>,
    status: String,
    generation: i64,
    deadline: Option<i64>,
}

fn load(
    db: &Connection,
    id: i64,
    caller: &DingTalkCaller,
    identity: &DingTalkIdentity,
    now: i64,
    trial_key: Option<&str>,
) -> Result<Message, Error> {
    let message=db.query_row("SELECT o.id,w.task_id,q.id,o.status,o.generation,o.lease_until,o.archive_work_id,o.archive_fingerprint,o.intake_key,o.intake_ordinal,o.segment_id
        FROM master_notification_outbox o JOIN master_intakes i ON i.intake_key=o.intake_key
        LEFT JOIN master_questions q ON q.id=o.question_id
        LEFT JOIN master_planning_work w ON w.id=coalesce(q.work_id,o.archive_work_id)
        JOIN conversation_segments s ON s.id=o.segment_id
        JOIN conversation_audience a ON a.segment_id=s.id AND a.principal_id=i.principal_id
        WHERE o.id=?1 AND i.app_id=?2 AND i.corp_id=?3 AND i.conversation_id=?4 AND i.sender_staff_id=?5
          AND i.principal_id=?6 AND i.workspace_id=?7 AND i.project_id IS ?8
          AND s.app_id=i.app_id AND s.corp_id=i.corp_id AND s.source_conversation=i.conversation_id
          AND s.workspace_id=i.workspace_id AND s.project_id IS i.project_id AND s.kind='direct'
          AND s.deactivated_at IS NULL AND s.body_allowed=1 AND a.revoked_at IS NULL
          AND a.eligible_from<=i.received_at AND a.eligible_from<=?9
          AND (o.intake_ordinal IS NULL OR (o.created_at<=?9 AND NOT EXISTS(SELECT 1 FROM retired_trial_grants WHERE kind='notification' AND object_id=o.id))) AND i.trial_scope_key IS ?10",
        params![id,identity.app_id,caller.corp_id,caller.conversation_id,caller.sender_staff_id,identity.principal_id,
            identity.workspace_id,identity.project_id,now,trial_key],
        |r|Ok(Message {id:r.get(0)?,task:r.get(1)?,question:r.get(2)?,status:r.get(3)?,generation:r.get(4)?,deadline:r.get(5)?,archive_work:r.get(6)?,archive_fingerprint:r.get(7)?,intake_key:r.get(8)?,intake_ordinal:r.get(9)?,segment_id:r.get(10)?})
    ).optional()?.ok_or(DENIED)?;
    if message.intake_ordinal.is_some() {
        let project = identity.project_id.as_deref();
        require_workspace_permission(
            db,
            &identity.principal_id,
            "task.create",
            &identity.workspace_id,
            project,
            if project.is_some() {
                "project"
            } else {
                "workspace"
            },
            project.unwrap_or(&identity.workspace_id),
        )?;
        return Ok(message);
    }
    let task = message.task.ok_or(DENIED)?;
    let scope = task_scope(db, task)?.ok_or(DENIED)?;
    if scope.workspace_id != identity.workspace_id {
        return Err(DENIED);
    }
    require_workspace_permission(
        db,
        &identity.principal_id,
        "task.read",
        &scope.workspace_id,
        scope.delivery_project_id.as_deref(),
        "task",
        &task.to_string(),
    )?;
    Ok(message)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Transport {
    generation: i64,
    result: String,
    reference: Option<String>,
}

fn message_ready(db: &Connection, message: &Message, now: i64) -> Result<bool, Error> {
    if message.intake_ordinal.is_some() {
        return Ok(intake_question(db, message)?.is_some());
    }
    if let Some(question) = message.question {
        return question_pending(db, question, now);
    }
    let work = message.archive_work.ok_or(DENIED)?;
    Ok(message.archive_fingerprint.is_some()
        && archive_basis(db, work)? == message.archive_fingerprint)
}
fn question_pending(db: &Connection, question: i64, now: i64) -> Result<bool, Error> {
    Ok(db.query_row("SELECT EXISTS(SELECT 1 FROM master_questions q
            JOIN master_planning_work w ON w.id=q.work_id AND w.state='ready'
            WHERE q.id=?1 AND (q.expires_at=0 OR q.expires_at>?2) AND NOT EXISTS(SELECT 1 FROM master_question_decisions d WHERE d.question_id=q.id)
            AND q.version=(SELECT max(v.version) FROM master_questions v WHERE v.work_id=q.work_id AND v.question_key=q.question_key))",
            params![question,now],|r|r.get::<_,bool>(0))?)
}
fn notification_body(db: &Connection, message: &Message) -> Result<String, Error> {
    let body = match (message.intake_ordinal, message.question) {
        (Some(_), _) => format!(
            "{}\n请在本会话回复 /answer {} refund-fixture-v1。",
            intake_question(db, message)?.ok_or(DENIED)?,
            message.id
        ),
        (_, Some(question)) => format!(
            "测试任务 #{} 有待处理事项（问题 #{}）。请在已授权的工作台查看。",
            message.task.ok_or(DENIED)?,
            question
        ),
        _ => {
            let id = message.archive_work.ok_or(DENIED)?;
            let (failed,other):(i64,i64)=db.query_row(
                "SELECT count(*) FILTER(WHERE json_extract(s.document,'$.business_outcome')='failed'),
                        count(*) FILTER(WHERE json_extract(s.document,'$.business_outcome') IS NOT 'passed')
                 FROM master_planning_worker_tasks child JOIN reviews r ON r.source_task_id=child.task_id
                      AND r.id=(SELECT max(latest.id) FROM reviews latest WHERE latest.source_task_id=child.task_id)
                 JOIN report_snapshots s ON s.review_id=r.id WHERE child.work_id=?1", [id],
                |row|Ok((row.get(0)?,row.get(1)?)))?;
            let outcome = if failed > 0 {
                "有未通过项"
            } else if other > 0 {
                "有未判定项"
            } else {
                "通过"
            };
            format!(
                "测试任务 #{} 的已放行工作项均已归档。结果：{}。请在已授权的工作台查看报告。",
                message.task.ok_or(DENIED)?,
                outcome
            )
        }
    };
    Ok(body)
}

impl Store {
    pub(crate) fn answer_master_intake(
        &mut self,
        caller: &DingTalkCaller,
        identity: &DingTalkIdentity,
        id: i64,
        message_id: &str,
        answer: &str,
        capture: Option<&super::conversation_records::Capture>,
        now: i64,
    ) -> Result<(Value, bool), Error> {
        if !self.master_intake_ready(caller, identity, now) {
            return Err(DENIED);
        }
        if id < 1
            || !valid_text(message_id, 256)
            || message_id
                .chars()
                .any(|character| character.is_whitespace() || character.is_control())
            || answer != "refund-fixture-v1"
        {
            return Err(Error::BadRequest("invalid synthetic intake answer"));
        }
        if identity.managed_segment.is_some() {
            self.verify_conversation_recovery_fence()?;
        }
        let trial_key = self
            .master_trial
            .as_ref()
            .map(super::master_intake::TrialScope::key)
            .transpose()?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let message = load(&tx, id, caller, identity, now, trial_key.as_deref())?;
        let ordinal = message.intake_ordinal.ok_or(Error::NotFound)?;
        let previous: Option<(String, String)> = tx
            .query_row(
                "SELECT source_message,answer FROM master_intake_replies
            WHERE intake_key=?1 AND item_ordinal=?2",
                params![message.intake_key, ordinal],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let result = json!({"status":"answer_recorded","notification_id":id});
        if let Some(previous) = previous {
            return if previous.0 == message_id && previous.1 == answer {
                Ok((result, false))
            } else {
                Err(Error::Conflict("intake question already answered"))
            };
        }
        if intake_question(&tx, &message)?.is_none() {
            return Err(Error::Conflict(
                "intake question is no longer awaiting a reply",
            ));
        }
        let reused: bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM master_intake_replies WHERE segment_id=?1 AND source_message=?2) OR EXISTS(SELECT 1 FROM master_intakes WHERE original_segment_id=?1 AND source_message=?2)",
            params![message.segment_id,message_id],|row|row.get(0))?;
        if reused {
            return Err(Error::Conflict(
                "source message already answered an intake question",
            ));
        }
        tx.execute("INSERT INTO master_intake_replies(intake_key,item_ordinal,segment_id,source_message,answer,received_at)
            VALUES(?1,?2,?3,?4,?5,?6)",params![message.intake_key,ordinal,message.segment_id,message_id,answer,now])?;
        if identity.managed_segment.is_some() {
            let capture = capture.ok_or(Error::BadRequest(
                "managed answer requires original channel capture",
            ))?;
            let words: Vec<_> = capture.body.split_whitespace().collect();
            if words != ["/answer", &id.to_string(), answer] {
                return Err(Error::BadRequest(
                    "captured answer does not match the request",
                ));
            }
            let fingerprint = digest(&serde_json::to_vec(&(
                message_id,
                &capture.body,
                capture.sent_at,
            ))?);
            super::master_conversation_records::inbound(
                &tx,
                identity,
                &message.intake_key,
                ordinal,
                message_id,
                &capture.body,
                capture.sent_at,
                &fingerprint,
                now,
            )?;
        }

        tx.execute("UPDATE master_intakes SET state='received',updated_at=?2 WHERE intake_key=?1 AND state='completed'
            AND NOT EXISTS(SELECT 1 FROM master_actions a WHERE a.intake_key=?1 AND a.reason='clarification_suggested'
            AND NOT EXISTS(SELECT 1 FROM master_intake_replies r WHERE r.intake_key=a.intake_key AND r.item_ordinal=a.item_ordinal))",
            params![message.intake_key,now])?;
        super::conversation_recovery_fence::Fence::commit(
            self.conversation_fence.as_ref(),
            tx,
            false,
        )?;
        Ok((result, true))
    }

    pub(crate) fn list_master_notifications(
        &self,
        caller: &DingTalkCaller,
        identity: &DingTalkIdentity,
        now: i64,
    ) -> Result<Value, Error> {
        if !self.master_intake_ready(caller, identity, now) {
            return Err(DENIED);
        }
        let trial_key = self
            .master_trial
            .as_ref()
            .map(super::master_intake::TrialScope::key)
            .transpose()?;
        let mut stmt=self.db.prepare("SELECT o.id FROM master_notification_outbox o JOIN master_intakes i ON i.intake_key=o.intake_key
          WHERE i.app_id=?1 AND i.corp_id=?2 AND i.conversation_id=?3 AND i.principal_id=?4
            AND o.status IN ('pending','retryable','dispatching','unknown') ORDER BY o.id")?;
        let mut rows = stmt.query(params![
            identity.app_id,
            caller.corp_id,
            caller.conversation_id,
            identity.principal_id
        ])?;
        let mut items = Vec::new();
        while let Some(row) = rows.next()? {
            match load(
                &self.db,
                row.get(0)?,
                caller,
                identity,
                now,
                trial_key.as_deref(),
            ) {
                Ok(message) => {
                    let state = if message.status == "dispatching"
                        && message.deadline.is_some_and(|end| end <= now)
                    {
                        "unknown"
                    } else {
                        message.status.as_str()
                    };
                    items.push(
                        json!({"id":message.id,"state":state,"generation":message.generation,"kind":if message.intake_ordinal.is_some(){"intake_clarification"}else if message.question.is_some(){"task_question"}else{"archive"}}),
                    );
                }
                Err(Error::Forbidden(_) | Error::NotFound) => {}
                Err(error) => return Err(error),
            }
            if items.len() == 100 {
                break;
            }
        }
        Ok(json!({"items":items}))
    }

    pub(crate) fn claim_master_notification(
        &mut self,
        caller: &DingTalkCaller,
        identity: &DingTalkIdentity,
        id: i64,
        now: i64,
    ) -> Result<Value, Error> {
        if !self.master_intake_ready(caller, identity, now) {
            return Err(DENIED);
        }
        let trial_key = self
            .master_trial
            .as_ref()
            .map(super::master_intake::TrialScope::key)
            .transpose()?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let message = load(&tx, id, caller, identity, now, trial_key.as_deref())?;
        if message.status == "dispatching" && message.deadline.is_some_and(|end| end <= now) {
            tx.execute("UPDATE master_notification_outbox SET status='unknown',lease_until=NULL,updated_at=?2 WHERE id=?1",params![id,now])?;
            tx.commit()?;
            return Err(Error::Conflict(
                "delivery result is unknown; reconcile before retry",
            ));
        }
        if !matches!(message.status.as_str(), "pending" | "retryable") {
            return Err(Error::Conflict("notification is not ready"));
        }
        let pending = message_ready(&tx, &message, now)?;
        if !pending {
            tx.execute("UPDATE master_notification_outbox SET status='unavailable',updated_at=?2 WHERE id=?1",params![id,now])?;
            tx.commit()?;
            return Err(Error::Conflict(
                "question no longer needs the original notification",
            ));
        }
        let generation = message.generation + 1;
        let deadline = now + 15;
        tx.execute("UPDATE master_notification_outbox SET status='dispatching',generation=?2,lease_until=?3,updated_at=?4 WHERE id=?1",
            params![id,generation,deadline,now])?;
        let body = notification_body(&tx, &message)?;
        tx.commit()?;

        Ok(json!({"id":id,"generation":generation,"lease_until":deadline,"body":body}))
    }

    pub(crate) fn authorize_master_notification(
        &mut self,
        caller: &DingTalkCaller,
        identity: &DingTalkIdentity,
        id: i64,
        generation: i64,
        body_sha256: Option<&str>,
        now: i64,
    ) -> Result<(), Error> {
        if !self.master_intake_ready(caller, identity, now) {
            return Err(DENIED);
        }
        if identity.managed_segment.is_some() {
            self.verify_conversation_recovery_fence()?;
        }
        let trial_key = self
            .master_trial
            .as_ref()
            .map(super::master_intake::TrialScope::key)
            .transpose()?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let message = load(&tx, id, caller, identity, now, trial_key.as_deref())?;
        if message.status != "dispatching"
            || message.generation != generation
            || message.deadline.is_none_or(|deadline| deadline <= now)
            || !message_ready(&tx, &message, now)?
        {
            return Err(Error::Conflict(
                "notification is no longer authorized to send",
            ));
        }
        if let Some(segment) = identity.managed_segment {
            let body = notification_body(&tx, &message)?;
            if body_sha256 != Some(digest(body.as_bytes()).as_str()) {
                return Err(Error::Conflict(
                    "delivery body differs from the frozen notification",
                ));
            }
            super::master_conversation_records::authorize_outbound(
                &tx,
                id,
                &message.intake_key,
                segment,
                message.task,
                generation,
                message.deadline.ok_or(DENIED)?,
                &body,
                now,
            )?;
        }
        super::conversation_recovery_fence::Fence::commit(
            self.conversation_fence.as_ref(),
            tx,
            false,
        )?;

        Ok(())
    }

    pub(crate) fn report_master_notification(
        &mut self,
        caller: &DingTalkCaller,
        identity: &DingTalkIdentity,
        id: i64,
        input: Transport,
        now: i64,
    ) -> Result<(), Error> {
        if !self.master_intake_ready(caller, identity, now) {
            return Err(DENIED);
        }
        if input.generation < 1
            || !matches!(
                input.result.as_str(),
                "channel_accepted" | "unknown" | "failed" | "not_sent_verified"
            )
            || input
                .reference
                .as_deref()
                .is_some_and(|reference| !valid_text(reference, 256))
            || (matches!(
                input.result.as_str(),
                "channel_accepted" | "not_sent_verified"
            ) && input.reference.is_none())
        {
            return Err(Error::BadRequest("invalid delivery observation"));
        }
        if identity.managed_segment.is_some() {
            self.verify_conversation_recovery_fence()?;
        }
        let trial_key = self
            .master_trial
            .as_ref()
            .map(super::master_intake::TrialScope::key)
            .transpose()?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let message = load(&tx, id, caller, identity, now, trial_key.as_deref())?;
        if input.generation != message.generation {
            return Err(Error::Conflict("delivery generation changed"));
        }
        let prior: Option<Option<String>> = tx
            .query_row(
                "SELECT reference FROM master_notification_reports
            WHERE notification_id=?1 AND generation=?2 AND result=?3",
                params![id, input.generation, input.result],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(prior) = prior {
            return if prior == input.reference {
                Ok(())
            } else {
                Err(Error::Conflict("delivery observation differs"))
            };
        }
        let current =
            if message.status == "dispatching" && message.deadline.is_some_and(|end| end <= now) {
                "unknown"
            } else {
                message.status.as_str()
            };
        let next = match (current, input.result.as_str()) {
            ("dispatching", "channel_accepted" | "unknown" | "failed")
            | ("unknown", "channel_accepted") => input.result.as_str(),
            ("unknown", "not_sent_verified") => "retryable",
            _ => {
                return Err(Error::Conflict(
                    "delivery state cannot accept this observation",
                ));
            }
        };
        tx.execute(
            "INSERT INTO master_notification_reports VALUES(?1,?2,?3,?4,?5)",
            params![id, input.generation, input.result, input.reference, now],
        )?;
        tx.execute("UPDATE master_notification_outbox SET status=?2,lease_until=NULL,updated_at=?3 WHERE id=?1",params![id,next,now])?;
        if identity.managed_segment.is_some() {
            super::master_conversation_records::observe_outbound(
                &tx,
                id,
                input.generation,
                next,
                input.reference.as_deref(),
            )?;
        }
        super::conversation_recovery_fence::Fence::commit(
            self.conversation_fence.as_ref(),
            tx,
            false,
        )?;
        Ok(())
    }
}

pub(super) struct FrozenCaseArchive {
    pub(super) id:i64,
    pub(super) segment:i64,
    pub(super) fingerprint:String,
    pub(super) body_sha256:String,
    pub(super) status:String,
    pub(super) generation:i64,
}

fn closed_case_message(db:&Connection,work:i64)->Result<Message,Error>{
    db.query_row("SELECT o.id,w.task_id,o.status,o.generation,o.lease_until,o.archive_fingerprint,o.intake_key,o.segment_id
       FROM master_notification_outbox o JOIN master_planning_work w ON w.id=o.archive_work_id
       JOIN master_intakes i ON i.intake_key=o.intake_key AND i.intake_key=w.intake_key AND i.original_segment_id=o.segment_id
       WHERE w.id=?1 AND w.task_id=5 AND o.question_id IS NULL AND o.intake_ordinal IS NULL",
       [work],|r|Ok(Message{id:r.get(0)?,task:r.get(1)?,question:None,status:r.get(2)?,generation:r.get(3)?,
         deadline:r.get(4)?,archive_work:Some(work),archive_fingerprint:r.get(5)?,intake_key:r.get(6)?,
         intake_ordinal:None,segment_id:r.get(7)?})).optional()?.ok_or(DENIED)
}

pub(super) fn closed_case_archive(db:&Connection,work:i64,now:i64)->Result<FrozenCaseArchive,Error>{
    let m=closed_case_message(db,work)?;
    if !message_ready(db,&m,now)? {return Err(DENIED);}
    let body=notification_body(db,&m)?;
    Ok(FrozenCaseArchive{id:m.id,segment:m.segment_id,
        fingerprint:m.archive_fingerprint.ok_or(DENIED)?,body_sha256:digest(body.as_bytes()),status:m.status,generation:m.generation})
}

#[derive(Deserialize)]
#[serde(tag="operation",rename_all="snake_case",deny_unknown_fields)]
pub(crate) enum CaseDelivery {
    List,
    Claim {notification_id:i64},
    Authorize {notification_id:i64,generation:i64,body_sha256:String},
    Report {notification_id:i64,generation:i64,result:String,reference:Option<String>},
}

impl Store {
    pub(crate) fn closed_case_delivery(
        &mut self,token:&str,caller:&DingTalkCaller,operation:CaseDelivery,now:i64,
    )->Result<Value,Error>{
        self.verify_conversation_recovery_fence()?;
        let tx=self.db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let grant=super::master_case_resume::outbound_grant(&tx,&digest(token.as_bytes()),now)?;
        let message=closed_case_message(&tx,grant.work)?;
        let same:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM master_intakes WHERE intake_key=?1
          AND corp_id=?2 AND conversation_id=?3 AND sender_staff_id=?4)",
          params![message.intake_key,caller.corp_id,caller.conversation_id,caller.sender_staff_id],|r|r.get(0))?;
        let body=notification_body(&tx,&message)?;
        if !same || message.id!=grant.notification || message.archive_fingerprint.as_deref()!=Some(&grant.fingerprint)
           || digest(body.as_bytes())!=grant.body_sha256 || !message_ready(&tx,&message,now)? {
            return Err(DENIED);
        }
        let expired=message.status=="dispatching" && message.deadline.is_some_and(|until|until<=now);
        if expired && !matches!(&operation,CaseDelivery::Report{..}) {
            tx.execute("UPDATE master_notification_outbox SET status='unknown',lease_until=NULL,updated_at=?2 WHERE id=?1",
                params![message.id,now])?;
            super::conversation_recovery_fence::Fence::commit(self.conversation_fence.as_ref(),tx,false)?;
            return if matches!(operation,CaseDelivery::List){
                Ok(json!({"items":[],"state":"unknown"}))
            }else{
                Err(Error::Conflict("delivery result is unknown"))
            };
        }
        let receipt=match operation{
            CaseDelivery::List=>{
                let items=if message.status=="pending" && message.generation==0{
                    vec![json!({"id":message.id,"kind":"archive","state":"pending","generation":0})]
                } else {Vec::new()};
                return Ok(json!({"items":items,"state":message.status}));
            }
            CaseDelivery::Claim{notification_id}=>{
                if notification_id!=message.id{return Err(DENIED);}
                if message.status!="pending" || message.generation!=0{return Err(Error::Conflict("frozen result cannot be claimed again"));}
                let until=grant.until.map_or(now+15, |end| (now+15).min(end));
                tx.execute("UPDATE master_notification_outbox SET status='dispatching',generation=1,lease_until=?2,updated_at=?3 WHERE id=?1",
                    params![message.id,until,now])?;
                json!({"id":message.id,"generation":1,"lease_until":until,"body":body})
            }
            CaseDelivery::Authorize{notification_id,generation,body_sha256}=>{
                if notification_id!=message.id{return Err(DENIED);}
                if message.status!="dispatching" || message.generation!=generation || generation!=1 || body_sha256!=grant.body_sha256 {
                    return Err(Error::Conflict("exact delivery lease and frozen body required"));
                }
                if tx.execute("UPDATE master_case_resumes SET authorized_at=?2 WHERE work_id=?1 AND authorized_at IS NULL",
                    params![grant.work,now])?!=1 {
                    return Err(Error::Conflict("delivery was already authorized; reconcile unknown result"));
                }
                super::master_conversation_records::authorize_outbound(&tx,message.id,&message.intake_key,
                    message.segment_id,message.task,generation,message.deadline.ok_or(DENIED)?,&body,now)?;
                super::master_case_resume::audit(&tx,&grant.actor,grant.work,now,
                    "master.case_resume.delivery_authorize","exact frozen archive, generation one")?;
                json!({"authorized":true})
            }
            CaseDelivery::Report{notification_id,generation,result,reference}=>{
                if notification_id!=message.id{return Err(DENIED);}
                if generation!=1 || message.generation!=generation || !matches!(result.as_str(),"channel_accepted"|"unknown"|"failed")
                    || reference.as_deref().is_some_and(|value|!valid_text(value,256))
                    || (result=="channel_accepted" && reference.is_none()) {
                    return Err(Error::BadRequest("invalid case delivery receipt"));
                }
                let prior:Option<Option<String>>=tx.query_row("SELECT reference FROM master_notification_reports
                     WHERE notification_id=?1 AND generation=?2 AND result=?3",
                     params![message.id,generation,result],|r|r.get(0)).optional()?;
                if let Some(observed)=prior {
                    return if observed==reference {Ok(json!({"recorded":true}))} else {Err(Error::Conflict("delivery observation differs"))};
                }
                let authorized:bool=tx.query_row("SELECT authorized_at IS NOT NULL FROM master_case_resumes WHERE work_id=?1",
                    [grant.work],|r|r.get(0))?;
                if !authorized || !(message.status=="dispatching" || (message.status=="unknown" && result=="channel_accepted")){
                    return Err(Error::Conflict("case delivery is not awaiting this receipt"));
                }
                tx.execute("INSERT INTO master_notification_reports VALUES(?1,?2,?3,?4,?5)",
                    params![message.id,generation,result,reference,now])?;
                tx.execute("UPDATE master_notification_outbox SET status=?2,lease_until=NULL,updated_at=?3 WHERE id=?1",
                    params![message.id,result,now])?;
                super::master_conversation_records::observe_outbound(&tx,message.id,generation,&result,reference.as_deref())?;
                super::master_case_resume::audit(&tx,&grant.actor,grant.work,now,
                    "master.case_resume.delivery_receipt",&result)?;
                json!({"recorded":true})
            }
        };
        super::conversation_recovery_fence::Fence::commit(self.conversation_fence.as_ref(),tx,false)?;
        Ok(receipt)
    }
}

