use super::{Error, Store, digest, valid_text, master_case_project_questions::{self as questions,Channel,Outcome},
    workbench_accounts::session_secret};
use rusqlite::{Connection,OptionalExtension,TransactionBehavior,params};
use serde::Deserialize;
use serde_json::{Value,json};
use std::{fs::File,io::Read,path::PathBuf};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Template {
    application:String,
    corp:String,
    conversation:String,
    sender:String,
    template_id:String,
}

fn templates()->Option<Vec<Template>>{
    let vault=PathBuf::from(std::env::var_os("COORDINATOR_MANAGED_DINGTALK_VAULT_DIR")?);
    if !vault.is_absolute(){return None;}
    let file=File::open(vault.join("master-case-card-templates.json")).ok()?;
    let mut raw=Vec::new();
    file.take(16385).read_to_end(&mut raw).ok()?;
    if raw.len()>16384{return None;}
    serde_json::from_slice(&raw).ok()
}

pub(super) fn configured(app:&str)->bool{
    templates().is_some_and(|items|items.iter().any(|item|item.application==app && opaque(&item.template_id)))
}

fn template(app:&str,corp:&str,chat:&str,sender:&str)->Option<Template>{
    let mut matching=templates()?.into_iter().filter(|p|p.application==app && p.corp==corp
        && p.conversation==chat && p.sender==sender && opaque(&p.template_id));
    let result=matching.next()?;
    matching.next().is_none().then_some(result)
}

fn opaque(value:&str)->bool{
    valid_text(value,256) && !value.chars().any(|ch|ch.is_whitespace() || ch.is_control())
}

pub(super) fn existing_task(db:&Connection,case:i64,principal:&str,workspace:&str)->Result<Option<i64>,Error>{
    let task:Option<i64>=db.query_row("SELECT task_id FROM checklist_case_tasks WHERE case_id=?1",
        [case],|row|row.get(0)).optional()?;
    let Some(task)=task else{return Ok(None);};
    let Some(scope)=super::workspace_scope::task_scope(db,task)? else{return Err(Error::NotFound);};
    if scope.workspace_id!=workspace{return Err(Error::NotFound);}
    super::workspace_auth::require_workspace_permission(db,principal,"task.read",workspace,
        scope.delivery_project_id.as_deref(),"task",&task.to_string())?;
    Ok(Some(task))
}

pub(super) fn issue(db:&Connection,receipt:i64,body:&str)->Result<Option<Value>,Error>{
    let current:Option<(i64,i64,String,String,String,String)>=db.query_row(
        "SELECT q.case_id,q.version,s.app_id,s.corp_id,s.source_conversation,i.sender_staff_id
         FROM master_case_project_questions q JOIN master_cases c ON c.id=q.case_id
         JOIN master_intakes i USING(intake_key) JOIN dingtalk_integration_receipts r ON r.id=q.created_receipt_id
         JOIN conversation_segments s ON s.id=r.segment_id AND s.kind='direct'
         WHERE q.created_receipt_id=?1
            AND NOT EXISTS(SELECT 1 FROM master_case_project_creation d
                WHERE d.case_id=q.case_id AND d.question_version=q.version)", [receipt],
        |r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?)),
    ).optional()?;
    let Some((case,version,app,corp,chat,sender))=current else{return Ok(None);};
    let Some(template)=template(&app,&corp,&chat,&sender) else{return Ok(None);};
    let track=format!("specus-case-{}",session_secret()?);
    db.execute("INSERT INTO master_case_project_cards VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
        params![track,receipt,case,version,app,corp,sender,template.template_id])?;
    Ok(Some(json!({"track_id":track,"template_id":template.template_id,"staff_id":sender,"message":body})))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Action {
    cursor:super::dingtalk_integration::Cursor,
    event_id:String,
    out_track_id:String,
    corp_id:String,
    user_id:String,
    action:String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SendAuthorization {
    cursor:super::dingtalk_integration::Cursor,
    receipt_id:i64,
    out_track_id:String,
    destination_digest:String,
}

impl Store {
    pub(crate) fn authorize_dingtalk_case_card(&self,token:&str,input:SendAuthorization,now:i64)->Result<(),Error>{
        self.verify_conversation_recovery_fence()?;
        let db=&self.db;
        super::dingtalk_integration::authenticate_card(db,input.cursor,token)?;
        let (app,corp,chat,sender,expected,scope,principal,workspace):
            (String,String,String,String,String,String,String,String)=db.query_row(
            "SELECT c.application,c.corp,s.source_conversation,c.sender,c.template_id,b.reply_scope_digest,b.principal_id,r.workspace_id
             FROM master_case_project_cards c JOIN master_bot_command_receipts b ON b.receipt_id=c.receipt_id
             JOIN dingtalk_integration_receipts r ON r.id=c.receipt_id
             JOIN conversation_segments s ON s.id=r.segment_id AND s.kind='direct' AND s.deactivated_at IS NULL
             JOIN dingtalk_integration_owners o ON o.robot_id=r.robot_id AND o.generation=r.generation
                AND o.epoch=r.epoch AND o.workspace_id=r.workspace_id AND o.state='connected'
             JOIN dingtalk_integration_robots robot ON robot.id=o.robot_id AND robot.application_key=c.application
             JOIN trusted_channel_identities i ON i.id=b.identity_id AND i.revision=b.identity_revision
                AND i.principal_id=b.principal_id AND i.status='active' AND i.channel='dingtalk'
             JOIN workbench_accounts a ON a.principal_id=i.principal_id AND a.active=1
             JOIN workspace_principals p ON p.id=i.principal_id AND p.active=1
             WHERE c.track_id=?1 AND r.id=?2 AND r.robot_id=?3 AND r.generation=?4 AND r.epoch=?5
                AND b.destination_digest=?6 AND r.conflicted_at_ms IS NULL AND b.delivery='dispatching'",
            params![input.out_track_id,input.receipt_id,input.cursor.robot,input.cursor.generation,input.cursor.epoch,
                input.destination_digest],
            |r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?,r.get(6)?,r.get(7)?)),
        ).optional()?.ok_or(Error::NotFound)?;
        if !template(&app,&corp,&chat,&sender).is_some_and(|item|item.template_id==expected)
            || !super::master_bot_commands::reply_scope_active(db,input.receipt_id,&scope,super::dingtalk_integration::current_time_ms()?)?
            || !questions::can_disclose(db,input.receipt_id,&principal,&workspace,now)? {
            return Err(Error::Forbidden("project card send authorization changed"));
        }
        Ok(())
    }

    pub(crate) fn dingtalk_case_card_action(&mut self,token:&str,input:Action,now:i64)->Result<Value,Error>{
        self.verify_conversation_recovery_fence()?;
        let tx=self.db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        super::dingtalk_integration::authenticate_card(&tx,input.cursor,token)?;
        if [&input.event_id,&input.out_track_id,&input.corp_id,&input.user_id].iter().any(|v|!opaque(v))
          || !matches!(input.action.as_str(),"use_existing"|"other_project"|"new_project"|"later"){
            return Err(Error::BadRequest("invalid project card action"));
        }
        struct Binding {
            receipt:i64,case:i64,version:i64,app:String,corp:String,chat:String,sender:String,template:String,
            principal:String,workspace:String,segment:i64,scope:String,identity:i64,revision:i64,
        }
        let card=tx.query_row(
            "SELECT c.receipt_id,c.case_id,c.question_version,c.application,c.corp,s.source_conversation,c.sender,
                c.template_id,b.principal_id,r.workspace_id,s.id,b.reply_scope_digest,b.identity_id,b.identity_revision
             FROM master_case_project_cards c JOIN master_bot_command_receipts b ON b.receipt_id=c.receipt_id
             JOIN dingtalk_integration_receipts r ON r.id=c.receipt_id
             JOIN conversation_segments s ON s.id=r.segment_id AND s.kind='direct' AND s.deactivated_at IS NULL
             JOIN dingtalk_integration_owners o ON o.robot_id=r.robot_id AND o.generation=r.generation
                    AND o.epoch=r.epoch AND o.workspace_id=r.workspace_id AND o.state='connected'
             JOIN dingtalk_integration_robots robot ON robot.id=o.robot_id AND robot.application_key=c.application
             WHERE c.track_id=?1 AND c.corp=?2 AND c.sender=?3 AND r.robot_id=?4 AND r.generation=?5 AND r.epoch=?6
                 AND r.conflicted_at_ms IS NULL AND b.delivery='channel_accepted'",
            params![input.out_track_id,input.corp_id,input.user_id,input.cursor.robot,input.cursor.generation,input.cursor.epoch],
            |r|Ok(Binding{receipt:r.get(0)?,case:r.get(1)?,version:r.get(2)?,app:r.get(3)?,corp:r.get(4)?,chat:r.get(5)?,
              sender:r.get(6)?,template:r.get(7)?,principal:r.get(8)?,workspace:r.get(9)?,segment:r.get(10)?,scope:r.get(11)?,
              identity:r.get(12)?,revision:r.get(13)?}),
        ).optional()?.ok_or(Error::NotFound)?;
        if !template(&card.app,&card.corp,&card.chat,&card.sender).is_some_and(|p|p.template_id==card.template)
          || !super::master_bot_commands::reply_scope_active(&tx,card.receipt,&card.scope,super::dingtalk_integration::current_time_ms()?)?{
            return Err(Error::Forbidden("project card audience expired"));
        }
        let current:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM trusted_channel_identities i
             JOIN workbench_accounts a ON a.principal_id=i.principal_id AND a.active=1
             JOIN workspace_principals p ON p.id=i.principal_id AND p.active=1
             WHERE i.id=?1 AND i.revision=?2 AND i.principal_id=?3 AND i.status='active')",
            params![card.identity,card.revision,card.principal],|r|r.get(0))?;
        if !current{return Err(Error::Forbidden("project card actor is no longer authorized"));}
        let finished_task=existing_task(&tx,card.case,&card.principal,&card.workspace)?;
        if let Some((action,result))=tx.query_row(
            "SELECT action,result FROM master_case_card_actions WHERE track_id=?1 AND event_id=?2",
            params![input.out_track_id,input.event_id],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?)),
        ).optional()?{
            if action!=input.action{return Err(Error::Conflict("project card event differs"));}
            return Ok(serde_json::from_str(&result)?);
        }
        if let Some(task)=finished_task{
            let result=json!({"state":"numbered","message":format!("受理单号：{}\n已建任务 {}。",super::public_id(&tx,"case",card.case)?,super::public_id(&tx,"task",task)?),"task_id":task});
            tx.execute("INSERT INTO master_case_card_actions VALUES(?1,?2,?3,?4)",
                params![input.out_track_id,input.event_id,input.action,result.to_string()])?;
            super::conversation_recovery_fence::Fence::commit(self.conversation_fence.as_ref(),tx,false)?;
            return Ok(result);
        }
        let live:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM master_case_project_questions q
            JOIN master_cases c ON c.id=q.case_id
            WHERE q.case_id=?1 AND q.version=?2 AND q.version=(SELECT max(version) FROM master_case_project_questions WHERE case_id=q.case_id)
                AND q.consumed_receipt_id IS NULL AND (q.expires_at=0 OR q.expires_at>?3) AND q.case_version=c.version)",
            params![card.case,card.version,now],|r|r.get(0))?;
        if !live{return Ok(json!({"state":"stale","message":"该卡片的待答已更新，请在原单聊查看当前受理。"}));}
        if !questions::can_disclose(&tx,card.receipt,&card.principal,&card.workspace,now)?{
            return Err(Error::Forbidden("project card option is no longer authorized"));
        }
        let command=match input.action.as_str(){
            "use_existing"=>"是","other_project"=>"选择其他已有项目","new_project"=>"新建项目",_=>"稍后补充",
        };
        // Card actions have their own verified source receipt; no synthetic chat body is recorded.
        let key=digest(&serde_json::to_vec(&(&input.out_track_id,&input.event_id))?);
        tx.execute("INSERT INTO dingtalk_integration_receipts(robot_id,conversation_id,source_message_id,fingerprint,workspace_id,
              segment_id,generation,epoch,occurred_at_ms,received_at_ms,disposition)
              VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?9,'ordinary')",
            params![input.cursor.robot,card.chat,format!("card:{key}"),key,card.workspace,card.segment,
                input.cursor.generation,input.cursor.epoch,now.saturating_mul(1000)])?;
        let receipt=tx.last_insert_rowid();
        let result=match questions::apply(&tx,Channel{principal:&card.principal,workspace:&card.workspace,
            origin:(&card.app,&card.corp,&card.chat),receipt,operation:&key,now},&format!("受理 #{}，{command}",card.case),false)?{
            Outcome::Numbered(task)=>json!({"state":"numbered","message":format!("受理单号：{}\n已关联任务 {}。",super::public_id(&tx,"case",card.case)?,super::public_id(&tx,"task",task)?),"task_id":task}),
            Outcome::Reply(message)=>json!({"state":"waiting","message":message.replacen(&format!("受理 #{}",card.case),&format!("受理单号：{}\n",super::public_id(&tx,"case",card.case)?),1)}),
            Outcome::Unrelated=>json!({"state":"stale","message":"请在原单聊继续澄清。"}),
        };
        tx.execute("INSERT INTO master_case_card_actions VALUES(?1,?2,?3,?4)",
            params![input.out_track_id,input.event_id,input.action,result.to_string()])?;
        super::conversation_recovery_fence::Fence::commit(self.conversation_fence.as_ref(),tx,false)?;
        Ok(result)
    }
}
