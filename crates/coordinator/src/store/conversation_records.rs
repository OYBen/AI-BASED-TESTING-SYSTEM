use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{evidence::digest, model::Error};

use super::{Store, valid_text, conversation_recovery_fence::Fence, workbench_accounts::browser_system_authority,
    workspace_auth::{DingTalkCaller,DingTalkIdentity}, workspace_scope::{WorkspaceIntake,WorkspaceTask}};

const DENIED: Error = Error::Forbidden("conversation source or audience is unavailable");

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Capture {
    pub(crate) body: String,
    pub(crate) sent_at: Option<i64>,
    #[serde(default)]
    pub(crate) reply_enabled: bool,
}

#[derive(Deserialize)]
#[serde(tag="operation",rename_all="snake_case",deny_unknown_fields)]
pub(crate) enum SourceChange {
    Register { app_id:String, corp_id:String, conversation_id:String, binding_version:i64, kind:String,
        display_name:String, robot_name:String, recipient_name:Option<String>, retention_seconds:i64,
        rebind:Option<BindingChange> },
    Audience { segment_id:i64, principal_id:String, eligible_from:Option<i64>, evidence_ref:String },
    Content { message_id:i64, source_event:String, operation_kind:String },
    BodyPolicy { segment_id:i64, enabled:bool },
    Retry { message_id:i64, generation:i64, evidence_ref:String },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct BindingChange {
    expected_binding_version:i64,
    workspace_id:String,
    project_id:Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct MessageQuery {
    pub(crate) workspace_id: Option<String>,
    pub(crate) q: Option<String>,
    pub(crate) task_id: Option<String>,
    #[serde(default)]
    pub(crate) case_id: Option<String>,
    pub(crate) from: Option<i64>,
    pub(crate) to: Option<i64>,
    pub(crate) direction: Option<String>,
    pub(crate) content_state: Option<String>,
    pub(crate) business_state: Option<String>,
    pub(crate) transmission: Option<String>,
    pub(crate) cursor: Option<String>,
    pub(crate) limit: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SendReport {
    pub(crate) generation:i64,
    pub(crate) result:String,
    pub(crate) channel_reference:Option<String>,
    pub(crate) sent_at:Option<i64>,
}

struct Segment {
    id: i64,
    kind: String,
    robot_name: String,
    recipient_name: Option<String>,
}

pub(crate) enum CapturedIntake {
    Accepted { task: WorkspaceTask, created: bool, reply_message_id: Option<i64> },
    AlreadyRecorded,
}

struct RecordedIntake {
    superseded: bool,
    fingerprint: Option<String>,
    task_id: Option<i64>,
    reply_message_id: Option<i64>,
}

fn message_key(caller:&DingTalkCaller, identity:&DingTalkIdentity, source_message:&str) -> Result<String,Error> {
    legacy_message_key(&identity.app_id, &caller.corp_id, &caller.conversation_id, source_message)
}

fn recorded_intake(db:&Connection, identity:&DingTalkIdentity, key:&str) -> Result<Option<RecordedIntake>,Error> {
    let record=db.query_row("SELECT s.deactivated_at IS NOT NULL OR s.workspace_id!=?2 OR s.project_id IS NOT ?3,
        m.sender_principal_id,m.source_fingerprint,m.task_id,
        (SELECT reply.id FROM conversation_messages reply WHERE reply.reply_to=m.id AND reply.transmission='pending')
        FROM conversation_messages m JOIN conversation_segments s ON s.id=m.segment_id WHERE m.logical_key=?1",
        params![key,identity.workspace_id,identity.project_id],|row|Ok((row.get::<_,Option<String>>(1)?,RecordedIntake{
            superseded:row.get(0)?,fingerprint:row.get(2)?,task_id:row.get(3)?,reply_message_id:row.get(4)?,
        }))).optional()?;
    if let Some((sender,receipt))=record {
        if sender.as_deref()!=Some(identity.principal_id.as_str()) {
            return Err(Error::Conflict("conversation message differs"));
        }
        return Ok(Some(receipt));
    }
    Ok(None)
}

fn audience(db:&Connection, segment:i64, actor:&str, event_time:Option<i64>, now:i64) -> Result<bool,Error> {
    let eligible=db.query_row("SELECT EXISTS(SELECT 1 FROM conversation_audience
      WHERE segment_id=?1 AND principal_id=?2 AND revoked_at IS NULL AND eligible_from<=?3 AND eligible_from<=?4)",
        params![segment,actor,event_time,now],|row|row.get(0))?;
    Ok(eligible)
}

fn purge_expired(db:&Connection, now:i64) -> Result<bool,Error> {
    db.execute("DELETE FROM conversation_query_cursors WHERE expires_at<=?1",[now])?;
    let bodies = db.execute("UPDATE conversation_message_versions SET body=NULL WHERE body IS NOT NULL AND message_id IN (
      SELECT m.id FROM conversation_messages m JOIN conversation_segments s ON s.id=m.segment_id
      WHERE m.recorded_at<=?1-s.retention_seconds)",[now])?;
    let messages = db.execute("UPDATE conversation_messages SET content_state='purged',source_fingerprint=NULL
      WHERE content_state NOT IN ('purged','unavailable') AND EXISTS(SELECT 1 FROM conversation_segments s
        WHERE s.id=segment_id AND recorded_at<=?1-s.retention_seconds)",[now])?;
    Ok(bodies != 0 || messages != 0)
}

fn may_send(db:&Connection, caller:&DingTalkCaller, identity:&DingTalkIdentity, message_id:i64, now:i64) -> Result<(),Error> {
    let (segment,kind,at,from,workspace,project,task):(i64,String,Option<i64>,String,String,Option<String>,i64)=db.query_row(
      "SELECT s.id,s.kind,parent.sent_at,parent.sender_principal_id,s.workspace_id,s.project_id,m.task_id
       FROM conversation_messages m JOIN conversation_messages parent ON parent.id=m.reply_to
       JOIN conversation_segments s ON s.id=m.segment_id
       WHERE m.id=?1 AND m.direction='outbound' AND s.deactivated_at IS NULL AND s.body_allowed=1
       AND NOT EXISTS(SELECT 1 FROM master_conversation_outbound x WHERE x.message_id=m.id)
       AND s.app_id=?2 AND s.corp_id=?3 AND s.source_conversation=?4
       AND s.workspace_id=?5 AND s.project_id IS ?6 AND m.content_state='available'",
      params![message_id,identity.app_id,caller.corp_id,caller.conversation_id,identity.workspace_id,identity.project_id],
      |row|Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?,row.get(4)?,row.get(5)?,row.get(6)?)))
      .optional()?.ok_or(DENIED)?;
    if from!=identity.principal_id || !audience(db,segment,&from,if kind=="group"{at}else{Some(at.unwrap_or(now))},now)? {
        return Err(DENIED);
    }
    super::workspace_auth::require_workspace_permission(db,&from,"task.read",&workspace,project.as_deref(),"task",&task.to_string())
}

impl Store {
    pub(crate) fn set_conversation_body_enabled(&mut self, enabled:bool) {
        self.conversation_body_enabled=enabled;
    }

    fn accepts_conversation_fixture_body(&self, app_id:&str)->bool {
        self.conversation_body_enabled && (self.conversation_fence.is_none() || app_id.starts_with("fixture-"))
    }

    pub(crate) fn superseded_conversation_replay(&self, caller:&DingTalkCaller, identity:&DingTalkIdentity,
        source_message:&str) -> Result<bool,Error> {
        self.verify_conversation_recovery_fence()?;
        let key=message_key(caller,identity,source_message)?;
        Ok(recorded_intake(&self.db,identity,&key)?.is_some_and(|record|record.superseded))
    }

    pub(crate) fn sweep_conversation_retention(&mut self, now:i64) -> Result<(),Error> {
        self.verify_conversation_recovery_fence()?;
        let tx=self.db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let expired = purge_expired(&tx,now)?;
        Fence::commit(self.conversation_fence.as_ref(), tx, expired)?;
        Ok(())
    }

    pub(crate) fn configure_conversation_source(&mut self, change:SourceChange, now:i64) -> Result<Value,Error> {
        self.verify_conversation_recovery_fence()?;
        let tx=self.db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let result=match change {
            SourceChange::Register{app_id,corp_id,conversation_id,binding_version,kind,display_name,robot_name,recipient_name,retention_seconds,rebind}=>{
                if ![&app_id,&corp_id,&conversation_id,&display_name,&robot_name].iter().all(|v|valid_text(v,256)) ||
                    recipient_name.as_deref().is_some_and(|v|!valid_text(v,256)) || binding_version<1 ||
                    !matches!(kind.as_str(),"direct"|"group") || !(1..=31_536_000).contains(&retention_seconds) {
                    return Err(Error::BadRequest("invalid conversation source policy"));
                }
                if tx.query_row("SELECT EXISTS(SELECT 1 FROM master_dingtalk_route_windows WHERE app_id=?1 AND corp_id=?2 AND conversation_id=?3)",
                    params![app_id,corp_id,conversation_id],|row|row.get::<_,bool>(0))? {
                    return Err(Error::Conflict("use the managed route lifecycle for this source"));
                }
                let (mut workspace,mut project):(String,Option<String>)=tx.query_row("SELECT workspace_id,project_id FROM workspace_dingtalk_conversations
                    WHERE app_id=?1 AND corp_id=?2 AND conversation_id=?3 AND active=1",params![app_id,corp_id,conversation_id],
                    |row|Ok((row.get(0)?,row.get(1)?))).optional()?.ok_or(Error::NotFound)?;
                let newest:Option<i64>=tx.query_row("SELECT MAX(binding_version) FROM conversation_segments
                    WHERE app_id=?1 AND corp_id=?2 AND source_conversation=?3",params![app_id,corp_id,conversation_id],|row|row.get(0))?;
                if newest.is_some_and(|version|version>=binding_version) {return Err(Error::Conflict("expected newer conversation binding"));}
                if let Some(change)=rebind {
                    if newest!=Some(change.expected_binding_version) {return Err(Error::Conflict("conversation binding changed"));}
                    let valid:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM workspaces WHERE id=?1 AND status='active'
                      AND (?2 IS NULL OR EXISTS(SELECT 1 FROM workspace_projects WHERE workspace_id=?1 AND id=?2 AND status='active')))",
                      params![change.workspace_id,change.project_id],|row|row.get(0))?;
                    if !valid {return Err(Error::NotFound);}
                    workspace=change.workspace_id;
                    project=change.project_id;
                    tx.execute("UPDATE workspace_dingtalk_conversations SET workspace_id=?4,project_id=?5
                      WHERE app_id=?1 AND corp_id=?2 AND conversation_id=?3 AND active=1",
                      params![app_id,corp_id,conversation_id,workspace,project])?;
                }
                tx.execute("UPDATE conversation_segments SET deactivated_at=?4 WHERE app_id=?1 AND corp_id=?2
                    AND source_conversation=?3 AND deactivated_at IS NULL",params![app_id,corp_id,conversation_id,now])?;
                tx.execute("INSERT INTO conversation_segments(app_id,corp_id,source_conversation,binding_version,workspace_id,project_id,
                    display_name,kind,robot_name,recipient_name,retention_seconds,body_allowed)
                    VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,1)",
                    params![app_id,corp_id,conversation_id,binding_version,workspace,project,display_name,kind,robot_name,recipient_name,super::CONVERSATION_RETENTION_SECONDS])?;
                json!({"segment_id":tx.last_insert_rowid()})
            }
            SourceChange::Audience{segment_id,principal_id,eligible_from,evidence_ref}=>{
                if segment_id<1 || !valid_text(&principal_id,256) || !valid_text(&evidence_ref,512) ||
                    eligible_from.is_some_and(|value|value<1 || value>now) {return Err(Error::BadRequest("invalid conversation audience evidence"));}
                let live_id:Option<i64>=tx.query_row("SELECT id FROM conversation_audience WHERE segment_id=?1 AND principal_id=?2 AND revoked_at IS NULL",
                    params![segment_id,principal_id],|row|row.get(0)).optional()?;
                if let Some(start)=eligible_from {
                    if live_id.is_some() {return Err(Error::Conflict("conversation audience is already active"));}
                    tx.execute("INSERT INTO conversation_audience(segment_id,principal_id,eligible_from,evidence_ref) VALUES(?1,?2,?3,?4)",
                        params![segment_id,principal_id,start,evidence_ref])?;
                } else {
                    tx.execute("UPDATE conversation_audience SET revoked_at=?2,revocation_ref=?3 WHERE id=?1",
                        params![live_id.ok_or(Error::NotFound)?,now,evidence_ref])?;
                }
                json!({"segment_id":segment_id,"active":eligible_from.is_some()})
            }
            SourceChange::Content{message_id,source_event,operation_kind}=>{
                if !valid_text(&source_event,256) || !matches!(operation_kind.as_str(),"recalled"|"purged"){
                    return Err(Error::BadRequest("invalid conversation content event"));
                }
                let state:String=tx.query_row("SELECT content_state FROM conversation_messages WHERE id=?1",[message_id],|row|row.get(0))
                    .optional()?.ok_or(Error::NotFound)?;
                let next=if state=="purged" {"purged"} else {operation_kind.as_str()};
                let updated=tx.execute("INSERT INTO conversation_message_versions(message_id,revision,source_event,recorded_at)
                  SELECT ?1,COALESCE(MAX(revision),0)+1,?2,?3 FROM conversation_message_versions WHERE message_id=?1
                  ON CONFLICT(message_id,source_event) DO NOTHING",params![message_id,source_event,now])?;
                if updated!=0 {
                    tx.execute("UPDATE conversation_messages SET content_state=?2,source_fingerprint=CASE WHEN ?2='purged' THEN NULL ELSE source_fingerprint END WHERE id=?1",params![message_id,next])?;
                    if next=="purged" {tx.execute("UPDATE conversation_message_versions SET body=NULL WHERE message_id=?1",[message_id])?;}
                }
                json!({"message_id":message_id,"updated":updated!=0})
            }
            SourceChange::BodyPolicy{segment_id,enabled}=>{
                if tx.execute("UPDATE conversation_segments SET body_allowed=?2 WHERE id=?1",params![segment_id,enabled])?!=1 {
                    return Err(Error::NotFound);
                }
                json!({"segment_id":segment_id,"enabled":enabled})
            }
            SourceChange::Retry{message_id,generation,evidence_ref}=>{
                if !valid_text(&evidence_ref,512) {return Err(Error::BadRequest("verified retry evidence is required"));}
                let updated=tx.execute("UPDATE conversation_messages SET transmission='retryable',attempt_deadline=NULL
                    WHERE id=?1 AND attempt_generation=?2 AND (transmission='unknown' OR
                    (transmission='dispatching' AND attempt_deadline<=?3)) AND content_state='available'",
                    params![message_id,generation,now])?;
                if updated!=1 {return Err(Error::Conflict("current delivery is not eligible for reconciliation"));}
                tx.execute("INSERT INTO conversation_send_observations VALUES(?1,?2,'verified_retry',?3,?4)",
                    params![message_id,generation,evidence_ref,now])?;
                json!({"message_id":message_id,"generation":generation})
            }
        };
        Fence::commit(self.conversation_fence.as_ref(), tx, true)?;
        Ok(result)
    }

    pub(crate) fn intake_with_conversation(&mut self, caller:&DingTalkCaller, identity:&DingTalkIdentity,
        source_message:&str, request:WorkspaceIntake, capture:Capture, now:i64) -> Result<CapturedIntake,Error> {
        self.verify_conversation_recovery_fence()?;
        if !self.accepts_conversation_fixture_body(&identity.app_id) {return Err(DENIED);}
        if !valid_text(&capture.body,8_192) || capture.sent_at.is_some_and(|at|at<1 || at>now+60) {
            return Err(Error::BadRequest("invalid conversation message"));
        }
        let direct=self.workspace_direct_enabled;
        let automatic=self.automatic_leader_project.as_deref();
        let tx=self.db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let key=message_key(caller,identity,source_message)?;
        let fingerprint=digest(&serde_json::to_vec(&(&identity.principal_id,&capture.body,capture.sent_at))?);
        if let Some(receipt)=recorded_intake(&tx,identity,&key)? {
            if receipt.superseded {return Ok(CapturedIntake::AlreadyRecorded);}
            if receipt.fingerprint.as_ref().is_some_and(|value|value!=&fingerprint) {
                return Err(Error::Conflict("conversation message differs"));
            }
            let task_id=receipt.task_id.ok_or(Error::Conflict("conversation business intake was not accepted"))?;
            drop(tx);
            let task=self.get_workspace_task(&identity.principal_id,task_id)?;
            return Ok(CapturedIntake::Accepted{task,created:false,reply_message_id:receipt.reply_message_id});
        }
        let segment=tx.query_row("SELECT id,kind,robot_name,recipient_name FROM conversation_segments WHERE app_id=?1 AND corp_id=?2
          AND source_conversation=?3 AND workspace_id=?4 AND project_id IS ?5 AND deactivated_at IS NULL AND body_allowed=1",
          params![identity.app_id,caller.corp_id,caller.conversation_id,identity.workspace_id,identity.project_id],
          |row|Ok(Segment{id:row.get(0)?,kind:row.get(1)?,robot_name:row.get(2)?,recipient_name:row.get(3)?})).optional()?.ok_or(DENIED)?;
        let at=if segment.kind=="group" {capture.sent_at} else {Some(capture.sent_at.unwrap_or(now))};
        if !audience(&tx,segment.id,&identity.principal_id,at,now)? {return Err(DENIED);}
        let sender_name:Option<String>=tx.query_row("SELECT display_name FROM workbench_accounts WHERE principal_id=?1",[&identity.principal_id],|row|row.get(0)).optional()?;
        let (sender_name,sender_name_source)=match sender_name.as_deref().filter(|name|!name.trim().is_empty()) {
            Some(name)=>(name,"workbench_name"),
            None=>("未确认","unknown"),
        };
        let recipient=if segment.kind=="group" {segment.recipient_name.as_deref()} else {Some(segment.robot_name.as_str())};
        tx.execute_batch("SAVEPOINT conversation_business")?;
        let business=Self::intake_workspace_in_transaction(&tx,automatic,direct,&identity.principal_id,&identity.source_instance,request,now);
        let task_id=match &business {
            Ok((task,_))=>Some(task.id),
            Err(Error::Forbidden(_) | Error::BadRequest(_) | Error::Conflict(_) | Error::NotFound)=>{
                tx.execute_batch("ROLLBACK TO conversation_business")?;
                None
            }
            Err(_)=>return Err(business.err().expect("intake result is an error")),
        };
        tx.execute_batch("RELEASE conversation_business")?;
        tx.execute("INSERT INTO conversation_messages(segment_id,logical_key,source_message_id,source_fingerprint,direction,sender_principal_id,
          sender_name,recipient_name,sent_at,recorded_at,business_state,task_id,content_state,sender_name_source)
          VALUES(?1,?2,?3,?4,'inbound',?5,?6,?7,?8,?9,?10,?11,'available',?12)",params![segment.id,key,source_message,
          fingerprint,identity.principal_id,sender_name,recipient,capture.sent_at,now,if task_id.is_some(){"accepted"}else{"not_accepted"},task_id,sender_name_source])?;
        let inbound=tx.last_insert_rowid();
        tx.execute("INSERT INTO conversation_message_versions VALUES(?1,1,'recorded',?2,?3)",params![inbound,capture.body,now])?;
        let mut reply_message_id=None;
        if let Ok((task,true))=&business && capture.reply_enabled {
            tx.execute("INSERT INTO conversation_messages(segment_id,logical_key,direction,sender_name,recipient_name,recorded_at,
              business_state,task_id,reply_to,content_state,transmission,sender_name_source)
              VALUES(?1,?2,'outbound',?3,?4,?5,'reply',?6,?7,'available','pending','registered_robot')",
              params![segment.id,format!("receipt:{key}"),segment.robot_name,
                if segment.kind=="group"{segment.recipient_name.as_deref()}else{Some(sender_name)},now,task.id,inbound])?;
            let reply=tx.last_insert_rowid();
            tx.execute("INSERT INTO conversation_message_versions VALUES(?1,1,'recorded',?2,?3)",params![reply,format!("测试任务已受理：{}",task.id),now])?;
            reply_message_id=Some(reply);
        }
        Fence::commit(self.conversation_fence.as_ref(), tx, false)?;
        business.map(|(task,created)|CapturedIntake::Accepted{task,created,reply_message_id})
    }

    pub(crate) fn conversation_workspaces(&self, actor: &str) -> Result<Vec<Value>, Error> {
        self.verify_conversation_recovery_fence()?;
        conversation_workspaces(&self.db, actor)
    }

    pub(crate) fn conversation_messages(&mut self, actor:&str, query:MessageQuery, now:i64) -> Result<Value,Error> {
        self.verify_conversation_recovery_fence()?;
        let limit=query.limit.unwrap_or(50).clamp(1,100);
        let query_text=query.q.as_deref().unwrap_or("").trim();
        let task_id = query.task_id.as_deref().map(|input| {
            super::object_projection::resolve_public_ref(&self.db, "task", input)?
                .ok_or(Error::BadRequest("invalid conversation task number"))
        }).transpose()?;
        let case_id = query.case_id.as_deref().map(|input| {
            super::object_projection::resolve_public_ref(&self.db, "case", input)?
                .ok_or(Error::BadRequest("invalid conversation case number"))
        }).transpose()?;
        if query_text.len()>512 || query.workspace_id.as_ref().is_some_and(|item|!valid_text(item,128)) ||
            query.cursor.as_ref().is_some_and(|key|key.len()!=32 || !key.bytes().all(|ch|ch.is_ascii_hexdigit())) ||
            query.from.is_some_and(|time|time<0) || query.to.is_some_and(|time|time<0) ||
            query.from.zip(query.to).is_some_and(|(from,to)|from>to) ||
            !matches!(query.direction.as_deref(),None|Some("inbound"|"outbound")) ||
            !matches!(query.content_state.as_deref(),None|Some("available"|"unavailable"|"recalled"|"purged")) ||
            !matches!(query.business_state.as_deref(),None|Some("accepted"|"not_accepted"|"pending"|"reply")) ||
            !matches!(query.transmission.as_deref(),None|Some("pending"|"dispatching"|"unknown"|"channel_accepted"|"retryable"|"failed")) {
            return Err(Error::BadRequest("invalid conversation list filters"));
        }
        let tx=self.db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let expired = purge_expired(&tx,now)?;
        let scope=digest(&serde_json::to_vec(&("recorded-at",actor,&query.workspace_id,query_text,limit,task_id,case_id,query.from,query.to,
            &query.direction,&query.content_state,&query.business_state,&query.transmission))?);
        let (after_time,after_id)=if let Some(cursor)=query.cursor {
            tx.query_row("SELECT after_time,after_id FROM conversation_query_cursors WHERE cursor=?1 AND scope_fingerprint=?2 AND expires_at>?3",
                params![cursor,scope,now],|row|Ok((Some(row.get::<_,i64>(0)?),Some(row.get::<_,i64>(1)?))))
                .optional()?.ok_or(Error::BadRequest("invalid conversation list cursor"))?
        } else {(None,None)};
        let workspaces = conversation_workspaces(&tx, actor)?;
        let superadmin=browser_system_authority(actor);
        let group_filter="WITH visible AS (
          SELECT m.id,s.id AS segment,s.display_name,s.source_conversation,s.kind,s.workspace_id,
             COALESCE(w.display_name,w.id) AS workspace_name,COALESCE(p.display_name,p.id) AS project_name,
             m.direction,
             m.sender_name,
             COALESCE(m.sender_name_source, CASE
               WHEN m.direction='outbound' AND m.sender_name=s.robot_name AND trim(m.sender_name)<>'' THEN 'registered_robot'
               WHEN m.direction='inbound' AND m.sender_principal_id IS NOT NULL
                 AND trim(m.sender_name) NOT IN ('','未确认') THEN 'workbench_name'
               ELSE 'unknown'
             END) AS sender_name_source,
             m.recipient_name,
             m.sent_at,m.recorded_at,m.recorded_at AS sort_at,
             COALESCE((
                SELECT CASE WHEN EXISTS(SELECT 1 FROM master_cases c WHERE c.intake_key=i.intake_key) THEN 'accepted'
                  WHEN i.state IN ('received','running','reconcile') THEN 'pending'
                  ELSE 'not_accepted' END
                FROM master_conversation_inbound n JOIN master_intakes i USING(intake_key)
                JOIN trusted_channel_intake_authority a USING(intake_key)
                JOIN trusted_channel_request_decisions d ON d.receipt_id=a.receipt_id AND d.intent='test'
                WHERE n.message_id=m.id AND n.item_ordinal=0
             ),m.business_state) AS business_state,m.content_state,
             CASE WHEN notice.status='failed' THEN 'failed'
                  WHEN m.transmission='dispatching' AND m.attempt_deadline<=?2 THEN 'unknown'
                  WHEN m.transmission IS NULL AND EXISTS(SELECT 1 FROM conversation_send_observations o
                      WHERE o.message_id=m.id AND o.generation=m.attempt_generation AND o.result='failed') THEN 'failed'
                  ELSE m.transmission END AS transmission,
             CASE WHEN m.content_state='available'
                  AND (?5 OR (s.body_allowed=1 AND ((?6 AND substr(s.app_id,1,8)='fixture-')
                    OR EXISTS(SELECT 1 FROM master_dingtalk_route_windows scoped WHERE scoped.segment_id=s.id)
                    OR EXISTS(SELECT 1 FROM dingtalk_integration_receipts d WHERE d.segment_id=s.id AND d.source_message_id=m.source_message_id))))
                  THEN v.body END AS body,
             CASE WHEN ts.workspace_id=s.workspace_id AND (?5 OR EXISTS(SELECT 1 FROM effective_workspace_permissions access
               WHERE access.principal_id=?1 AND access.workspace_id=ts.workspace_id AND access.project_id IS ts.delivery_project_id
               AND access.action='task.read' AND access.object_kind='task' AND access.active=1 AND
               access.object_id IN('*', CAST(COALESCE(m.task_id, linked_task.task_id) AS TEXT))))
               THEN COALESCE(m.task_id, linked_task.task_id) END AS task_id,
             COALESCE(
               (SELECT mc.id FROM master_conversation_inbound n JOIN master_cases mc
                  ON mc.intake_key=n.intake_key AND mc.item_ordinal=n.item_ordinal WHERE n.message_id=m.id LIMIT 1),
               (SELECT mc.id FROM master_conversation_outbound o JOIN master_notification_outbox no ON no.id=o.notification_id
                  JOIN master_cases mc ON mc.intake_key=no.intake_key
                  AND (no.intake_ordinal IS NULL OR mc.item_ordinal=no.intake_ordinal) WHERE o.message_id=m.id LIMIT 1),
               (SELECT mr.case_id FROM dingtalk_integration_receipts dr JOIN master_material_refs mr ON mr.receipt_id=dr.id
                  WHERE dr.segment_id=m.segment_id AND dr.source_message_id=m.source_message_id LIMIT 1),
               (SELECT cct.case_id FROM checklist_case_tasks cct WHERE cct.task_id=m.task_id LIMIT 1)
             ) AS case_id,
             CASE WHEN m.task_id IS NULL THEN 'pre_task' ELSE 'post_task' END AS phase
          FROM conversation_messages m JOIN conversation_segments s ON s.id=m.segment_id
          JOIN workspaces w ON w.id=s.workspace_id AND (?5 OR w.status='active')
          LEFT JOIN workspace_projects p ON p.workspace_id=s.workspace_id AND p.id=s.project_id AND (?5 OR p.status='active')
          LEFT JOIN conversation_messages parent ON parent.id=m.reply_to
          LEFT JOIN conversation_message_versions v ON v.message_id=m.id AND v.revision=(SELECT MAX(x.revision)
            FROM conversation_message_versions x WHERE x.message_id=m.id)
          LEFT JOIN master_conversation_outbound master_sent ON master_sent.message_id=m.id
          LEFT JOIN master_notification_outbox notice ON notice.id=master_sent.notification_id
          LEFT JOIN (
            SELECT m2.id AS message_id, cct.task_id AS task_id FROM conversation_messages m2
            JOIN master_conversation_inbound n ON n.message_id=m2.id
            JOIN master_cases mc ON mc.intake_key=n.intake_key AND mc.item_ordinal=n.item_ordinal
            JOIN checklist_case_tasks cct ON cct.case_id=mc.id
            UNION
            SELECT o.message_id AS message_id, cct.task_id AS task_id FROM master_conversation_outbound o
            JOIN master_notification_outbox no ON no.id=o.notification_id
            JOIN master_cases mc ON mc.intake_key=no.intake_key
              AND (no.intake_ordinal IS NULL OR mc.item_ordinal=no.intake_ordinal)
            JOIN checklist_case_tasks cct ON cct.case_id=mc.id
            UNION
            SELECT m3.id AS message_id, cct.task_id AS task_id FROM conversation_messages m3
            JOIN dingtalk_integration_receipts dr ON dr.segment_id=m3.segment_id AND dr.source_message_id=m3.source_message_id
            JOIN master_material_refs mr ON mr.receipt_id=dr.id
            JOIN checklist_case_tasks cct ON cct.case_id=mr.case_id
          ) linked_task ON linked_task.message_id=m.id AND m.task_id IS NULL
          LEFT JOIN task_scopes ts ON ts.task_id=COALESCE(m.task_id, linked_task.task_id)
          WHERE (?3 IS NULL OR s.workspace_id=?3) AND (m.direction='inbound' OR m.attempt_generation>0)
          AND (?5 OR (
            EXISTS(SELECT 1 FROM conversation_audience a WHERE a.segment_id=s.id AND a.principal_id=?1
               AND a.revoked_at IS NULL AND a.eligible_from<=?2 AND a.eligible_from<=CASE WHEN s.kind='group'
                 THEN COALESCE(m.sent_at,parent.sent_at) ELSE COALESCE(m.sent_at,m.recorded_at) END)
            AND EXISTS(SELECT 1 FROM effective_workspace_permissions perm WHERE perm.principal_id=?1
               AND perm.workspace_id=s.workspace_id AND perm.project_id IS NULL AND perm.object_kind='workspace'
               AND perm.object_id=s.workspace_id AND perm.active=1 AND perm.action='workspace.conversation.read')
          ))
        ), matched AS (SELECT * FROM visible
          WHERE (?4='' OR EXISTS(SELECT 1 FROM json_each(json_array(display_name,
            source_conversation,CASE WHEN sender_name_source='unknown' THEN '未确认' ELSE sender_name END,
            recipient_name,project_name,body)) WHERE instr(lower(CAST(value AS TEXT)),lower(?4))>0))
          AND (?7 IS NULL OR sort_at>=?7) AND (?8 IS NULL OR sort_at<=?8)
          AND (?9 IS NULL OR direction=?9) AND (?10 IS NULL OR content_state=?10)
          AND (?11 IS NULL OR business_state=?11) AND (?12 IS NULL OR transmission=?12)
          AND (?13 IS NULL OR task_id=?13)
          AND (?14 IS NULL OR case_id=?14))";
        let filters:&[&dyn rusqlite::ToSql]=&[&actor,&now,&query.workspace_id,&query_text,&superadmin,
            &self.conversation_body_enabled,&query.from,&query.to,&query.direction,&query.content_state,
            &query.business_state,&query.transmission,&task_id,&case_id];
        let matched:i64=tx.query_row(&format!("{group_filter} SELECT count(*) FROM matched"),filters,|row|row.get(0))?;
        let mut statement=tx.prepare(&format!("{group_filter} SELECT json_object('id',m.id,'conversation',json_object(
            'name',m.display_name,'source_id',m.source_conversation,'channel','dingtalk','kind',m.kind),'direction',m.direction,
            'sender',CASE WHEN m.sender_name_source='unknown' THEN '未确认' ELSE m.sender_name END,
            'sender_name_source',m.sender_name_source,'recipient',m.recipient_name,'workspace_id',m.workspace_id,'workspace',m.workspace_name,
            'project',m.project_name,'task_id',m.task_id,'task_public_id',tp.public_id,'task_display_code',tp.display_code,
            'case_id',m.case_id,'case_public_id',cp.public_id,'case_display_code',cp.display_code,'phase',m.phase,
            'state',m.business_state,'content_state',m.content_state,'body',m.body,
            'transmission',m.transmission,'sent_at',m.sent_at,'recorded_at',m.recorded_at,'sort_at',m.sort_at)
            FROM matched m
            LEFT JOIN public_identity_projection tp ON tp.kind='task' AND tp.local_id=m.task_id
            LEFT JOIN public_identity_projection cp ON cp.kind='case' AND cp.local_id=m.case_id
            WHERE ?15 IS NULL OR m.sort_at<?15 OR (m.sort_at=?15 AND m.id<?16)
            ORDER BY m.sort_at DESC,m.id DESC LIMIT ?17"))?;
        let page_limit=limit+1;
        let paging:&[&dyn rusqlite::ToSql]=&[&after_time,&after_id,&page_limit];
        let rows=statement.query_map(rusqlite::params_from_iter(filters.iter().chain(paging).copied()),|row|row.get::<_,String>(0))?;
        let mut messages=Vec::new();
        for row in rows {messages.push(serde_json::from_str::<Value>(&row?)?);}
        let more=messages.len()>limit;
        messages.truncate(limit);
        let next=if let Some(last)=messages.last().filter(|_|more) {
            let cursor:String=tx.query_row("INSERT INTO conversation_query_cursors VALUES(lower(hex(randomblob(16))),?1,?2,?3,?4) RETURNING cursor",
                params![scope,last["sort_at"].as_i64(),last["id"].as_i64(),now+600],|row|row.get(0))?;
            Some(json!({"cursor":cursor}))
        } else {None};
        for row in &mut messages {
            if let Some(id)=row["id"].as_i64() {
                if row["direction"]=="inbound" && row["state"]=="accepted" {
                    row["reply_issue"]=json!(tx.query_row("SELECT reason FROM case_delivery_unregistered WHERE message_id=? LIMIT 1",
                        [id],|r|r.get::<_,String>(0)).optional()?);
                }
                if row["direction"]=="inbound" && row["reply_issue"].is_null() {
                    row["reply_issue"]=json!(tx.query_row("SELECT CASE
                        WHEN delivery='channel_accepted' THEN 'usage_sent'
                        WHEN delivery='revoked' THEN 'usage_restricted'
                        WHEN destination_digest IS NULL THEN 'destination_unavailable'
                        WHEN identity_id IS NULL OR delivery='destination_unverified' THEN 'usage_unverified'
                        ELSE NULL END FROM master_bot_command_receipts WHERE message_id=? AND disposition='usage'",
                        [id],|r|r.get::<_,Option<String>>(0)).optional()?.flatten());
                }
                row["runtime_authorization_requests"]=json!(super::runtime_authorization::message_references(
                    &tx,actor,superadmin,id)?);
            }
            row["transmission_label"]=match row["transmission"].as_str(){
                Some("channel_accepted")=>json!("渠道已受理 · 送达未确认"),
                Some("unknown")=>json!("发送结果待查证"),
                Some("dispatching")=>json!("发送中"),
                Some("failed")=>json!("发送失败"),
                Some("retryable")=>json!("可按原授权重试"),
                _=>Value::Null,
            };
        }
        drop(statement);
        Fence::commit(self.conversation_fence.as_ref(), tx, expired)?;
        Ok(json!({"items":messages,"total":matched,"next":next,"workspaces":workspaces}))
    }

    pub(crate) fn claim_conversation_reply(&mut self, caller:&DingTalkCaller, identity:&DingTalkIdentity,
        message_id:i64, now:i64) -> Result<Value,Error> {
        self.verify_conversation_recovery_fence()?;
        if !self.accepts_conversation_fixture_body(&identity.app_id) {return Err(DENIED);}
        let tx=self.db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let expired = purge_expired(&tx,now)?;
        may_send(&tx,caller,identity,message_id,now)?;
        let updated=tx.execute("UPDATE conversation_messages SET transmission='dispatching',attempt_generation=attempt_generation+1,
          attempt_deadline=?2 WHERE id=?1 AND transmission IN ('pending','retryable')",params![message_id,now+15])?;
        if updated!=1 {return Err(Error::Conflict("conversation reply must be reconciled before retry"));}
        let (generation,body):(i64,String)=tx.query_row("SELECT m.attempt_generation,v.body FROM conversation_messages m
          JOIN conversation_message_versions v ON v.message_id=m.id AND v.revision=1 WHERE m.id=?1",[message_id],|row|Ok((row.get(0)?,row.get(1)?)))?;
        Fence::commit(self.conversation_fence.as_ref(), tx, expired)?;
        Ok(json!({"message_id":message_id,"generation":generation,"body":body}))
    }

    pub(crate) fn report_conversation_reply(&mut self, caller:&DingTalkCaller, identity:&DingTalkIdentity,
        message_id:i64, report:SendReport, now:i64) -> Result<(),Error> {
        self.verify_conversation_recovery_fence()?;
        if !matches!(report.result.as_str(),"channel_accepted"|"unknown") || report.generation<1 ||
            report.channel_reference.as_deref().is_some_and(|v|!valid_text(v,256)) ||
            report.sent_at.is_some_and(|at|at<1 || at>now+60 || report.result!="channel_accepted") {
            return Err(Error::BadRequest("invalid conversation transport report"));
        }
        let tx=self.db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        may_send(&tx,caller,identity,message_id,now)?;
        let previous:Option<(String,Option<String>,Option<i64>)>=tx.query_row("SELECT transmission,destination_reference,sent_at
            FROM conversation_messages WHERE id=?1 AND attempt_generation=?2",params![message_id,report.generation],
            |row|Ok((row.get(0)?,row.get(1)?,row.get(2)?))).optional()?;
        if previous.as_ref().is_some_and(|(state,reference,time)|state==&report.result && reference==&report.channel_reference && time==&report.sent_at) {
            return Ok(());
        }
        let updated=tx.execute("UPDATE conversation_messages SET transmission=?3,destination_reference=?4,sent_at=?5,attempt_deadline=NULL
            WHERE id=?1 AND attempt_generation=?2 AND (transmission='dispatching' OR (transmission='unknown' AND ?3='channel_accepted'))",
            params![message_id,report.generation,report.result,report.channel_reference,report.sent_at])?;
        if updated!=1 {return Err(Error::Conflict("conversation transport generation changed"));}
        tx.execute("INSERT INTO conversation_send_observations VALUES(?1,?2,?3,?4,?5)",
            params![message_id,report.generation,report.result,report.channel_reference,now])?;
        Fence::commit(self.conversation_fence.as_ref(), tx, false)?;
        Ok(())
    }
}

fn conversation_workspaces(db: &Connection, actor: &str) -> Result<Vec<Value>, Error> {
    // Ordinary scope options describe role access. Their message reads also require source audience proof.
    let mut statement = db.prepare(
        "SELECT w.id, COALESCE(w.display_name, w.id) FROM workspaces w
         WHERE ?2 OR (w.status = 'active' AND EXISTS(
             SELECT 1 FROM effective_workspace_permissions perm
             WHERE perm.principal_id = ?1 AND perm.workspace_id = w.id AND perm.project_id IS NULL
               AND perm.object_kind = 'workspace' AND perm.object_id = w.id AND perm.active = 1
               AND perm.action = 'workspace.conversation.read'))
         ORDER BY w.display_name, w.id",
    )?;
    let rows = statement.query_map(params![actor, browser_system_authority(actor)], |row| {
        Ok(json!({"id": row.get::<_, String>(0)?, "name": row.get::<_, String>(1)?}))
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

#[cfg(test)]
mod conversation_search_tests {
    use super::*;

    fn search(store: &mut Store, actor: &str, filters: Value) -> Result<Value, Error> {
        store.conversation_messages(actor, serde_json::from_value(filters).unwrap(), 1000)
    }

    #[test]
    fn conversation_search_respects_filters_task_authority_and_cursors() {
        let temp=tempfile::tempdir().unwrap();
        let mut store=Store::open(&temp.path().join("fixture.sqlite"),temp.path().join("evidence")).unwrap();
        store.set_conversation_body_enabled(true);
        store.db.execute_batch(r#"
            INSERT INTO workspaces(id,organization_id,display_name) VALUES
                ('room-a','fixture','workspace-exclusive-label'),('room-b','fixture','Other workspace');
            INSERT INTO workspace_principals(id,kind) VALUES('reader','person'),('operator','person');
            INSERT INTO workspace_permissions(principal_id,workspace_id,object_kind,object_id,action,granted_at) VALUES
                ('reader','room-a','workspace','room-a','workspace.conversation.read',10),
                ('reader','room-a','task','12','task.read',10),
                ('operator','room-a','workspace','room-a','workspace.conversation.read',10),
                ('operator','room-b','workspace','room-b','workspace.conversation.read',10),
                ('operator','room-a','task','*','task.read',10),
                ('operator','room-b','task','*','task.read',10);
            INSERT INTO tasks(id,source,external_id,objective,created_at,status) VALUES
                (12,'fixture','item12','Fixture twelve',10,'received'),
                (112,'fixture','item112','Fixture one hundred twelve',10,'received'),
                (13,'fixture','item13','Other workspace task',10,'received');
            INSERT INTO task_scopes(task_id,workspace_id,origin_workspace_id) VALUES
                (12,'room-a','room-a'),(112,'room-a','room-a'),(13,'room-b','room-b');
            INSERT INTO conversation_segments(id,app_id,corp_id,source_conversation,binding_version,workspace_id,display_name,kind,robot_name,retention_seconds,body_allowed) VALUES
                (20,'fixture-app','fixture-org','fixture-source-a',1,'room-a','Conversation A','direct','Fixture bot',7200,1),
                (21,'fixture-app','fixture-org','fixture-source-b',1,'room-b','Conversation B','direct','Fixture bot',7200,1);
            INSERT INTO conversation_audience(segment_id,principal_id,eligible_from,evidence_ref) VALUES
                (20,'reader',20,'fixture'),(20,'operator',20,'fixture'),(21,'operator',20,'fixture');
            INSERT INTO conversation_messages(id,segment_id,logical_key,direction,sender_name,sent_at,recorded_at,business_state,task_id,content_state,transmission,attempt_generation,attempt_deadline) VALUES
                (31,20,'one','inbound','unknown',100,300,'accepted',12,'available',NULL,0,NULL),
                (32,20,'two','outbound','Fixture bot',NULL,200,'reply',12,'available','channel_accepted',1,NULL),
                (33,20,'three','inbound','unknown',250,260,'accepted',112,'recalled',NULL,0,NULL),
                (34,21,'four','inbound','unknown',120,150,'accepted',13,'available',NULL,0,NULL),
                (35,20,'five','inbound','unknown',140,150,'accepted',112,'purged',NULL,0,NULL),
                (36,20,'six','inbound','unknown',220,230,'not_accepted',NULL,'unavailable',NULL,0,NULL),
                (37,20,'seven','outbound','Fixture bot',NULL,220,'reply',12,'available','dispatching',1,900);
            INSERT INTO conversation_message_versions VALUES
                (31,1,'one-wire','needle 112',300),(32,1,'two-wire','other text',200),
                (33,1,'three-wire','secret-recalled',260),(34,1,'four-wire','other workspace',150),
                (35,1,'five-wire','secret-purged',150),(37,1,'seven-wire','another reply',220);
        "#).unwrap();

        let exact=search(&mut store,"operator",json!({"task_id":"#12"})).unwrap();
        assert_eq!(exact["total"],3);
        assert_eq!(search(&mut store,"operator",json!({"task_id":"112"})).unwrap()["total"],2);
        assert_eq!(search(&mut store,"reader",json!({"task_id":"112"})).unwrap()["total"],0);
        assert_eq!(search(&mut store,"reader",json!({"task_id":"13"})).unwrap()["total"],0);
        let masked=search(&mut store,"reader",json!({"content_state":"recalled"})).unwrap();
        assert_eq!(masked["total"],1);
        assert!(masked["items"][0]["task_id"].is_null());
        for (q,total) in [("112",1),("workspace-exclusive-label",0),("secret-recalled",0),("secret-purged",0)] {
            assert_eq!(search(&mut store,"operator",json!({"q":q})).unwrap()["total"],total);
        }
        assert_eq!(search(&mut store,"operator",json!({"workspace_id":"room-b"})).unwrap()["total"],1);
        assert_eq!(search(&mut store,"reader",json!({"workspace_id":"room-b"})).unwrap()["total"],0);
        let chosen=search(&mut store,"operator",json!({"workspace_id":"room-a","task_id":"12","from":200,"to":200,
            "direction":"outbound","content_state":"available","business_state":"reply","transmission":"channel_accepted"})).unwrap();
        assert_eq!(chosen["total"],1);
        assert_eq!(chosen["items"][0]["id"],32);
        assert!(chosen["items"][0]["sent_at"].is_null());
        let recorded=search(&mut store,"operator",json!({"from":300,"to":300})).unwrap();
        assert_eq!(recorded["items"][0]["id"],31);
        assert_eq!(recorded["items"][0]["sent_at"],100);
        assert_eq!(recorded["items"][0]["sort_at"],300);
        assert_eq!(search(&mut store,"operator",json!({"from":100,"to":100})).unwrap()["total"],0);
        assert_eq!(search(&mut store,"operator",json!({"direction":"inbound","to":150})).unwrap()["total"],2);
        assert_eq!(search(&mut store,"operator",json!({"from":220,"to":220})).unwrap()["total"],1);
        assert_eq!(search(&mut store,"operator",json!({"transmission":"unknown"})).unwrap()["items"][0]["id"],37);
        assert_eq!(search(&mut store,"operator",json!({"business_state":"not_accepted","content_state":"unavailable"})).unwrap()["total"],1);
        assert!(matches!(search(&mut store,"operator",json!({"from":220,"to":219})),Err(Error::BadRequest(_))));
        for bad in ["#0","-12","12a","9223372036854775808"] {
            assert!(matches!(search(&mut store,"operator",json!({"task_id":bad})),Err(Error::BadRequest(_))));
        }

        let first=search(&mut store,"operator",json!({"task_id":"#12","limit":1})).unwrap();
        let cursor=first["next"]["cursor"].as_str().unwrap();
        let next=search(&mut store,"operator",json!({"task_id":"12","limit":1,"cursor":cursor})).unwrap();
        assert_eq!(first["total"],next["total"]);
        assert_ne!(first["items"][0]["id"],next["items"][0]["id"]);
        for (key,value) in [("task_id",json!("112")),("q",json!("other")),("workspace_id",json!("room-a")),
            ("from",json!(100)),("to",json!(300)),("direction",json!("outbound")),("content_state",json!("available")),
            ("business_state",json!("reply")),("transmission",json!("channel_accepted"))] {
            let mut different=json!({"task_id":"12","limit":1,"cursor":cursor});
            different[key]=value;
            assert!(matches!(search(&mut store,"operator",different),Err(Error::BadRequest(_))),"filter not fingerprinted: {key}");
        }
        let legacy=digest(&serde_json::to_vec(&("operator",None::<String>,"",1usize)).unwrap());
        let old_cursor="feedfeedfeedfeedfeedfeedfeedfeed";
        store.db.execute("INSERT INTO conversation_query_cursors VALUES(?1,?2,200,32,1600)",params![old_cursor,legacy]).unwrap();
        assert!(matches!(search(&mut store,"operator",json!({"limit":1,"cursor":old_cursor})),Err(Error::BadRequest(_))));

        // A slightly fast channel clock cannot sort a question ahead of its later reply.
        store.db.execute("UPDATE conversation_messages SET sent_at=301 WHERE id=31",[]).unwrap();
        store.db.execute("UPDATE conversation_messages SET recorded_at=300,reply_to=31 WHERE id=32",[]).unwrap();
        let first=search(&mut store,"operator",json!({"from":300,"to":300,"limit":1})).unwrap();
        assert_eq!(first["items"][0]["id"],32);
        let second=search(&mut store,"operator",json!({"from":300,"to":300,"limit":1,
            "cursor":first["next"]["cursor"]})).unwrap();
        assert_eq!(second["items"][0]["id"],31);

        store.set_conversation_body_enabled(false);
        assert_eq!(search(&mut store,"reader",json!({"q":"another reply"})).unwrap()["total"],0);
        store.db.execute_batch(r#"
            INSERT INTO workspace_dingtalk_bridges(token_sha256,app_id,corp_id,expires_at) VALUES
                ('fixture-bridge','fixture-app','fixture-org',1800);
            INSERT INTO workspace_dingtalk_conversations(app_id,corp_id,conversation_id,workspace_id) VALUES
                ('fixture-app','fixture-org','fixture-source-a','room-a');
            INSERT INTO master_dingtalk_route_windows VALUES
                (20,'fixture-app','fixture-org','fixture-source-a',1,'reader','fixture-sender','fixture-bridge',20,1800,NULL);
            INSERT INTO master_intakes(intake_key,app_id,corp_id,conversation_id,source_message,sender_staff_id,
                principal_id,workspace_id,source_instance,fingerprint,mode,state,received_at,updated_at)
                VALUES('test-intake','fixture-app','fixture-org','fixture-source-a','one','fixture-sender','reader',
                'room-a','fixture-instance','fixture-digest','master','completed',100,100);
            INSERT INTO master_items(intake_key,ordinal,item_ref) VALUES('test-intake',1,'test-item');
            INSERT INTO master_notification_outbox(id,intake_key,intake_ordinal,segment_id,status,generation,created_at,updated_at)
                VALUES(1,'test-intake',1,20,'failed',1,220,220);
            INSERT INTO master_conversation_outbound VALUES(1,37);
        "#).unwrap();
        let failed=search(&mut store,"reader",json!({"q":"another reply","task_id":"#12","transmission":"failed"})).unwrap();
        assert_eq!(failed["total"],1);
        assert_eq!(failed["items"][0]["id"],37);
        assert_eq!(failed["items"][0]["transmission_label"],"发送失败");
        assert_eq!(search(&mut store,"reader",json!({"transmission":"unknown"})).unwrap()["total"],0);
        store.db.execute("UPDATE conversation_segments SET body_allowed=0 WHERE id=20",[]).unwrap();
        assert_eq!(search(&mut store,"reader",json!({"q":"another reply","transmission":"failed"})).unwrap()["total"],0);
        store.db.execute("UPDATE conversation_audience SET revoked_at=300 WHERE segment_id=20 AND principal_id='reader'",[]).unwrap();
        assert_eq!(search(&mut store,"reader",json!({"transmission":"failed"})).unwrap()["total"],0);
    }
}

pub(super) fn legacy_message_key(app: &str, corp: &str, conversation: &str, message: &str) -> Result<String, Error> {
    Ok(digest(&serde_json::to_vec(&[app, corp, conversation, message])?))
}
