use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::workspace_scope::{WorkspaceIntake, task_scope};
use super::workbench_accounts::AccountIdentity;
use super::{Error, Store, digest, valid_text};
use crate::model::RoleId;

#[derive(Deserialize, Serialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Change {
    AppendMaterial {
        expected_version: i64,
        operation_id: String,
        target_build: String,
        test_scope: String,
        source_ref: Option<String>,
    },
    CommitTask {
        expected_version: i64,
        destination: Destination,
        existing_task_id: Option<i64>,
    },
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Destination {
    WorkspaceDirect,
    Project { project_id: String },
}

#[path="master_case_prd.rs"]
mod prd;

#[path="master_case_followup.rs"]
pub(super) mod followup;

struct Case {
    id: i64,
    intake_key: String,
    workspace: String,
    principal: String,
    version: i64,
    title: String,
}

impl Case {
    fn load(db: &Connection, id: i64) -> Result<Self, Error> {
        db.query_row(
            "SELECT c.intake_key,i.workspace_id,i.principal_id,c.version,c.title
               FROM master_cases c JOIN master_intakes i USING(intake_key) WHERE c.id=?1",
            [id],
            |r| Ok(Self { id,intake_key:r.get(0)?,workspace:r.get(1)?,principal:r.get(2)?,
                version:r.get(3)?,title:r.get(4)? }),
        ).optional()?.ok_or(Error::NotFound)
    }

    fn authorize_read(&self, db: &Connection, actor: &AccountIdentity) -> Result<(), Error> {
        if actor.superadministrator {
            return Ok(());
        }
        if self.principal != actor.principal_id {
            return Err(Error::NotFound);
        }
        super::workspace_auth::require_workspace_permission(
            db, &actor.principal_id, "task.create", &self.workspace, None, "workspace", &self.workspace,
        ).map_err(|error| match error {
            Error::Forbidden(_) => Error::NotFound,
            other => other,
        })
    }

    fn authorize_write(&self, db: &Connection, actor: &AccountIdentity, now: i64) -> Result<(), Error> {
        self.authorize_read(db,actor)?;
        if self.principal != actor.principal_id
            || !super::trusted_channel_identities::intake_authorized(db,&self.intake_key,now)?
        {
            return Err(Error::Forbidden("case origin authority is no longer current"));
        }
        Ok(())
    }

    fn project_view(&self, db: &Connection, actor: &AccountIdentity, now: i64) -> Result<Value, Error> {
        self.authorize_read(db,actor)?;
        let material: Option<(String,String,Option<String>)> = db.query_row(
            "SELECT target_build,test_scope,source_ref FROM master_case_material_updates
               WHERE case_id=?1 ORDER BY version DESC LIMIT 1",
            [self.id], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?)),
        ).optional()?;
        let task_id: Option<i64> = db.query_row(
            "SELECT task_id FROM checklist_case_tasks WHERE case_id=?1", [self.id], |r|r.get(0),
        ).optional()?;
        let main_task = if let Some(task_id) = task_id {
            let scope = task_scope(db,task_id)?.ok_or(Error::NotFound)?;
            match super::workspace_auth::require_workspace_permission(db,&actor.principal_id,
                "task.read",&scope.workspace_id,scope.delivery_project_id.as_deref(),"task",&task_id.to_string())
            {
                Ok(()) => {
                    let task_pub: Option<(String, String)> = db.query_row(
                        "SELECT public_id, display_code FROM public_identity_projection WHERE kind='task' AND local_id=?1",
                        [task_id],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    ).optional()?;
                    json!({
                        "task_id":task_id,
                        "public_id": task_pub.as_ref().map(|(u,_)| u.as_str()),
                        "display_code": task_pub.as_ref().map(|(_,c)| c.clone()).unwrap_or_else(|| super::object_projection::display_code("task", task_id)),
                        "workspace_id":scope.workspace_id,
                        "project_id":scope.delivery_project_id
                    })
                },
                Err(Error::Forbidden(_) | Error::NotFound) => Value::Null,
                Err(error) => return Err(error),
            }
        } else { Value::Null };
        let mut query=db.prepare(
            "SELECT i.event,CASE WHEN EXISTS(SELECT 1 FROM conversation_messages m JOIN conversation_send_observations o
           ON o.message_id=m.id AND o.generation=m.attempt_generation AND o.result='failed'
           WHERE m.logical_key='managed-bot:reply:case:'||i.delivery_key) THEN 'failed'
           ELSE coalesce(a.state,(SELECT reason FROM case_delivery_unregistered WHERE delivery_key=i.delivery_key),i.state,'pending') END FROM master_case_delivery_intents i
             LEFT JOIN master_case_delivery_attempts a USING(delivery_key)
             WHERE i.case_id=?1 ORDER BY i.created_at,i.event",
        )?;
        let deliveries=query.query_map([self.id],|row| Ok((row.get::<_,String>(0)?,row.get::<_,String>(1)?)))?
            .map(|entry| entry.map(|(event,state)|json!({"event":event,"state":state})))
            .collect::<Result<Vec<_>,_>>()?;
        let can_write=self.principal==actor.principal_id
            && super::trusted_channel_identities::intake_authorized(db,&self.intake_key,now)?;
        let delivery=super::shared_case_actions::projection(db,self.id,&actor.principal_id,now)?;
        let completion=if let Some(id)=main_task["task_id"].as_i64(){super::master_case_planning::summary(db,id)?}else{None};
        let settled=completion.is_some();
        let material_view=material.as_ref().map(|(build,scope,source)|json!({
            "target_build":build,"test_scope":scope,"source_ref":source,
            "source_read_state":source.as_ref().map(|_|"unverified"),
        }));
        let case_pub: Option<(String, String)> = db.query_row(
            "SELECT public_id, display_code FROM public_identity_projection WHERE kind='case' AND local_id=?1",
            [self.id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        ).optional()?;
        Ok(json!({
            "case_number":self.id,
            "public_id": case_pub.as_ref().map(|(u,_)| u.as_str()),
            "display_code": case_pub.as_ref().map(|(_,c)| c.clone()).unwrap_or_else(|| super::object_projection::display_code("case", self.id)),
            "case_version":self.version,"title":self.title,"workspace_id":self.workspace,
            "execution_summary":completion,"case_state":if settled {"settled"} else {match delivery["state"].as_str(){Some("SETTLED")=>"settled",Some("WITHDRAWN")=>"withdrawn",_=>"accepted"}},
            "ticket_delivery":delivery,
            "task_state":if settled {"completed"} else if task_id.is_some() {"numbered"} else {"not_numbered"},
            "handoff_state":if settled {"completed"} else if task_id.is_some() {"pending"} else {"not_started"},
            "main_task":main_task,"material":material_view,"deliveries":deliveries,
            "source_defect":followup::source_projection(db,self.id,&actor.principal_id,&self.workspace)?,
            "allowed_operations":{
                "append_material":can_write && task_id.is_none(),
                "commit_task":can_write && task_id.is_none() && material.is_some(),
            },
        }))
    }
}

pub(super) fn replay_cases(
    db:&Connection,intake:&str,workspace:&str,
    identity:&super::trusted_channel_identities::Authentication,
) -> Result<Vec<Value>,Error> {
    let authorized:bool=db.query_row(
        "SELECT EXISTS(SELECT 1 FROM master_intakes i
         JOIN trusted_channel_intake_authority a USING(intake_key)
         JOIN trusted_channel_request_decisions d ON d.receipt_id=a.receipt_id
         WHERE i.intake_key=?1 AND i.workspace_id=?2 AND i.principal_id=?3 AND i.conflicted=0
         AND d.identity_id=?4 AND d.identity_revision=?5 AND d.result='accepted')",
        params![intake,workspace,identity.principal,identity.identity_id,identity.revision],|r|r.get(0),
    )?;
    if !authorized {return Ok(Vec::new());}
    match super::workspace_auth::require_workspace_permission(db,&identity.principal,"task.create",
        workspace,None,"workspace",workspace)
    {
        Ok(())=>(),
        Err(Error::Forbidden(_) | Error::NotFound)=>return Ok(Vec::new()),
        Err(error)=>return Err(error),
    }
    let mut rows=db.prepare("SELECT c.id, t.task_id IS NOT NULL, CASE WHEN EXISTS(SELECT 1 FROM conversation_messages m JOIN conversation_send_observations o
           ON o.message_id=m.id AND o.generation=m.attempt_generation AND o.result='failed'
           WHERE m.logical_key='managed-bot:reply:case:'||d.delivery_key) THEN 'failed'
           ELSE coalesce(a.state,(SELECT reason FROM case_delivery_unregistered WHERE delivery_key=d.delivery_key),d.state,'pending') END
        FROM master_cases c LEFT JOIN checklist_case_tasks t ON t.case_id=c.id
        LEFT JOIN master_case_delivery_intents d ON d.case_id=c.id
         AND d.event=CASE WHEN t.task_id IS NULL THEN 'accepted' ELSE 'task_numbered' END
        LEFT JOIN master_case_delivery_attempts a ON a.delivery_key=d.delivery_key
        WHERE c.intake_key=?1 ORDER BY c.id")?;
    let cases=rows.query_map([intake],|r|Ok(json!({
        "case_number":r.get::<_,i64>(0)?,
        "task_state":if r.get::<_,bool>(1)? {"numbered"} else {"not_numbered"},
        "delivery_state":r.get::<_,String>(2)?,
    })))?.collect::<Result<Vec<_>,_>>()?;
    Ok(cases)
}

pub(crate) fn channel_case_material(
    tx:&Transaction<'_>,actor:&str,workspace:&str,origin:(&str,&str,&str),
    argument:&str,operation:&str,now:i64,
) -> Result<bool,Error> {
    let mut words=argument.splitn(5,' ');
    if words.next()!=Some("case") {return Ok(false);}
    let number=words.next().and_then(|word|word.strip_prefix('#')).and_then(|word|word.parse::<i64>().ok());
    let version=words.next().and_then(|word|word.parse::<i64>().ok());
    let (Some(number),Some(version),Some(build),Some(rest))=(number,version,words.next(),words.next()) else {
        return Ok(false);
    };
    let (scope,source)=rest.split_once(" | ").map_or((rest,None),|(scope,source)|(scope,Some(source)));
    if number<1 || version<1 || !valid_text(build,256) || !valid_text(scope,2048)
        || source.is_some_and(|reference|!valid_text(reference,1024))
    {
        return Ok(false);
    }
    let Some(_) = query_context(tx,number,actor,workspace,origin)? else {return Ok(false);};
    let case=Case::load(tx,number)?;
    let task:Option<i64>=tx.query_row("SELECT task_id FROM checklist_case_tasks WHERE case_id=?1",
        [number],|r|r.get(0)).optional()?;
    if let Some(task)=task {
        return super::master_case_planning::supplement(tx,number,actor,task,version,build,scope,source,operation,now);
    }
    if case.version!=version {return Ok(false);}
    let fingerprint=digest(&serde_json::to_vec(&(number,version,build,scope,source))?);
    tx.execute("INSERT INTO master_case_material_updates VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)",
        params![number,operation,fingerprint,version+1,actor,build,scope,source,now])?;
    tx.execute("UPDATE master_cases SET version=version+1 WHERE id=?1",[number])?;
    Ok(true)
}

pub(super) fn case_status_argument(argument:&str) -> Option<i64> {
    let mut words=argument.split_whitespace();
    if words.next()!=Some("case") {return None;}
    let number=words.next()?.strip_prefix('#')?.parse::<i64>().ok()?;
    (number>0 && words.next().is_none()).then_some(number)
}

pub(crate) fn query_context(
    db:&Connection,id:i64,actor:&str,workspace:&str,origin:(&str,&str,&str),
) -> Result<Option<Value>,Error> {
    match super::workspace_auth::require_workspace_permission(db,actor,"task.create",workspace,None,"workspace",workspace) {
        Ok(())=>(),
        Err(Error::Forbidden(_) | Error::NotFound)=>return Ok(None),
        Err(error)=>return Err(error),
    }
    let original:Option<(i64,String,String)>=db.query_row(
        "SELECT c.version,d.delivery_key,d.payload FROM master_cases c
         JOIN master_intakes i USING(intake_key)
         JOIN master_case_delivery_intents d ON d.case_id=c.id AND d.event='accepted'
         WHERE c.id=?1 AND i.principal_id=?2 AND i.workspace_id=?3
           AND i.app_id=?4 AND i.corp_id=?5 AND i.conversation_id=?6 AND i.conflicted=0",
        params![id,actor,workspace,origin.0,origin.1,origin.2],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)),
    ).optional()?;
    let Some((version,prompt_key,payload))=original else {return Ok(None);};
    let initial:Value=serde_json::from_str(&payload)?;
    let material:Option<Option<String>>=db.query_row(
        "SELECT source_ref FROM master_case_material_updates WHERE case_id=?1 ORDER BY version DESC LIMIT 1",
        [id],|r|r.get(0),
    ).optional()?;
    let material_exists=material.is_some();
    let prd=material.flatten().map(|reference|prd::read(&reference,workspace,actor));
    let task:Option<i64>=db.query_row("SELECT task_id FROM checklist_case_tasks WHERE case_id=?1",
        [id],|r|r.get(0)).optional()?;
    if let Some(task)=task {
        let Some(scope)=task_scope(db,task)? else {return Ok(None);};
        if scope.workspace_id!=workspace {return Ok(None);}
        match super::workspace_auth::require_workspace_permission(db,actor,"task.read",workspace,
            scope.delivery_project_id.as_deref(),"task",&task.to_string()) {
            Ok(())=>(),
            Err(Error::Forbidden(_) | Error::NotFound)=>return Ok(None),
            Err(error)=>return Err(error),
        }
    }
    let mut query=db.prepare(
        "SELECT i.event,i.delivery_key,CASE WHEN EXISTS(SELECT 1 FROM conversation_messages m JOIN conversation_send_observations o
           ON o.message_id=m.id AND o.generation=m.attempt_generation AND o.result='failed'
           WHERE m.logical_key='managed-bot:reply:case:'||i.delivery_key) THEN 'failed'
           ELSE coalesce(a.state,(SELECT reason FROM case_delivery_unregistered WHERE delivery_key=i.delivery_key),i.state,'pending') END FROM master_case_delivery_intents i
         LEFT JOIN master_case_delivery_attempts a USING(delivery_key) WHERE i.case_id=?1 ORDER BY i.event",
    )?;
    let deliveries=query.query_map([id],|r|Ok(json!({"event":r.get::<_,String>(0)?,
        "key":r.get::<_,String>(1)?,"state":r.get::<_,String>(2)?})))?.collect::<Result<Vec<_>,_>>()?;
    let attachments:i64=db.query_row("SELECT count(*) FROM master_material_refs a JOIN master_bot_command_receipts b USING(receipt_id)
        JOIN conversation_messages m ON m.id=b.message_id JOIN conversation_segments s ON s.id=m.segment_id
        WHERE a.case_id=? AND m.content_state='available' AND s.deactivated_at IS NULL AND unixepoch()<m.recorded_at+s.retention_seconds",
        [id],|r|r.get(0))?;
    Ok(Some(json!({"material_count":attachments,"case_uuid":super::public_id(db,"case",id)?,"case_number":id,"case_version":version,"main_task_id":task,
        "pending_prompt":if material_exists {Value::Null} else {json!({"key":prompt_key,"missing":initial["missing"]})},
        "deliveries":deliveries,"prd":prd})))
}

pub(super) fn query_context_from_intake(
    db:&Connection,case:i64,actor:&str,workspace:&str,intake:&str,
) -> Result<Option<Value>,Error> {
    let (app,corp,chat):(String,String,String)=db.query_row(
        "SELECT app_id,corp_id,conversation_id FROM master_intakes WHERE intake_key=?1",
        [intake],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)),
    )?;
    query_context(db,case,actor,workspace,(&app,&corp,&chat))
}

pub(super) fn accept_case(
    tx: &Transaction<'_>, intake: &str, item_ref: &str, title: &str, now: i64,
) -> Result<i64, Error> {
    let basis=digest(&serde_json::to_vec(&(item_ref,title))?);
    let prior:Option<(i64,String)>=tx.query_row(
        "SELECT id,item_digest FROM master_cases WHERE intake_key=?1 AND item_ref=?2",
        params![intake,item_ref],|r|Ok((r.get(0)?,r.get(1)?)),
    ).optional()?;
    if let Some((id,stored))=prior {
        if stored!=basis {
            return Err(Error::Conflict("case item differs from the accepted source item"));
        }
        return Ok(id);
    }
    let ordinal:i64=tx.query_row("SELECT coalesce(max(ordinal),0)+1 FROM master_items WHERE intake_key=?1",
        [intake],|r|r.get(0))?;
    tx.execute("INSERT INTO master_items VALUES(?1,?2,?3)",
        params![intake,ordinal,format!("case:{item_ref}")])?;
    tx.execute(
        "INSERT INTO master_cases(intake_key,item_ordinal,item_ref,item_digest,title,created_at)
         VALUES(?1,?2,?3,?4,?5,?6)",params![intake,ordinal,item_ref,basis,title,now],
    )?;
    let id=tx.last_insert_rowid();
    super::checklist::capture(tx,id,None,now)?;
    stage_delivery(tx,id,intake,"accepted",json!({
        "case_number":id,"title":title,"missing":["归属","目标版本","测试范围"],
    }),now)?;
    Ok(id)
}

fn stage_delivery(
    tx: &Transaction<'_>, id: i64, intake: &str, event: &str, payload: Value, now: i64,
) -> Result<(),Error> {
    stage_delivery_at(tx,id,intake,event,payload,now,None)
}

fn stage_delivery_at(
    tx:&Transaction<'_>, id:i64, intake:&str, event:&str, payload:Value, now:i64, reply_receipt:Option<i64>,
) -> Result<(),Error> {
    let key=digest(&serde_json::to_vec(&("master-case",id,event))?);
    let origin=match reply_receipt {
        Some(receipt) => receipt,
        None => tx.query_row("SELECT receipt_id FROM trusted_channel_intake_authority WHERE intake_key=?1",
            [intake],|r|r.get(0))?,
    };
    tx.execute("INSERT INTO master_case_delivery_intents(case_id,event,delivery_key,origin_receipt_id,payload,created_at)
        VALUES(?1,?2,?3,?4,?5,?6)",params![id,event,key,origin,payload.to_string(),now])?;
    Ok(())
}

fn commit_task(
    tx: &Transaction<'_>, case: &Case, actor: &str, expected_version: i64, destination: &Destination,
    existing_task_id: Option<i64>, fingerprint: &str, direct: bool, now: i64, reply_receipt: Option<i64>,
) -> Result<i64,Error> {
    let id=case.id;
    let project=match destination {
        Destination::WorkspaceDirect=>None,
        Destination::Project{project_id}=>Some(project_id.as_str()),
    };
    super::workspace_auth::require_workspace_permission(tx,actor,"task.create",
        &case.workspace,project,if project.is_some() {"project"} else {"workspace"},
        project.unwrap_or(&case.workspace))?;
    let prior:Option<(String,i64)>=tx.query_row(
        "SELECT request_digest,task_id FROM checklist_case_tasks WHERE case_id=?1",
        [id],|r|Ok((r.get(0)?,r.get(1)?)),
    ).optional()?;
    if let Some((prior,task_id))=prior {
        if prior!=fingerprint {
            return Err(Error::Conflict("case already has a different task link"));
        }
        return Ok(task_id);
    } else {
        if case.version!=expected_version {
            return Err(Error::Conflict("case version changed"));
        }
        let material:Option<(String,String)>=tx.query_row(
            "SELECT target_build,test_scope FROM master_case_material_updates WHERE case_id=?1
             ORDER BY version DESC LIMIT 1",[id],|r|Ok((r.get(0)?,r.get(1)?)),
        ).optional()?;
        let (build,scope)=material.ok_or(Error::Conflict("case needs target build and testing scope"))?;
        let shared=if build.is_empty(){None}else if let Some(project)=project {
            shared_task(tx,case,project,&build,&scope,existing_task_id)?
        }else{None};
        let task_id=if let Some(task_id)=shared {task_id} else if let Some(task_id)=existing_task_id {
            let task=task_scope(tx,task_id)?.ok_or(Error::NotFound)?;
            if task.workspace_id!=case.workspace || task.delivery_project_id.as_deref()!=project {
                return Err(Error::NotFound);
            }
            let owned:bool=tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM workspace_intake_actors a JOIN tasks t ON t.id=a.task_id
                 WHERE a.task_id=?1 AND a.principal_id=?2 AND t.role_id='test-leader' AND t.status='received')
                 AND NOT EXISTS(SELECT 1 FROM checklist_case_tasks WHERE task_id=?1)
                 AND NOT EXISTS(SELECT 1 FROM master_attribution_tasks WHERE task_id=?1)",
                params![task_id,actor],|r|r.get(0),
            )?;
            if !owned { return Err(Error::NotFound); }
            super::workspace_auth::require_workspace_permission(tx,actor,"task.read",
                &case.workspace,project,"task",&task_id.to_string())?;
            task_id
        } else {
            let intake=WorkspaceIntake{workspace_id:case.workspace.clone(),project_id:project.map(str::to_owned),
                external_id:format!("master-case:{id}"),objective:format!("{}\n目标版本：{}\n测试范围：{}",case.title,if build.is_empty(){"未指定构建，见委托策略"}else{&build},scope),
                role_id:Some(RoleId::Leader)};
            if project.is_none() && direct {
                Store::intake_master_direct_planning(tx,actor,"master-case",intake,now)?.0.id
            } else {
                Store::intake_workspace_in_transaction(tx,None,false,actor,"master-case",intake,now)?.0.id
            }
        };
        let statement=if shared.is_some(){"INSERT INTO checklist_shared_tasks VALUES(?1,?2,?3,?4,?5)"}else{"INSERT INTO master_case_main_tasks VALUES(?1,?2,?3,?4,?5)"};
        tx.execute(statement,
            params![id,task_id,fingerprint,actor,now])?;
        stage_delivery_at(tx,id,&case.intake_key,"task_numbered",
            json!({"case_number":id,"task_id":task_id,"handoff_state":if shared.is_some(){"linked"}else{"pending"}}),now,reply_receipt)?;
        tx.execute("UPDATE master_cases SET version=version+1 WHERE id=?1",[id])?;
        super::checklist::capture(tx,id,project,now)?;
        if project.is_some() && shared.is_none() {
            super::master_case_planning::try_handoff(tx,id,task_id,actor,now)?;
        }
        return Ok(task_id);
    }
}

pub(super) struct ChannelCaseProject<'a> {
    pub(super) id: i64,
    pub(super) version: i64,
    pub(super) project: &'a str,
    pub(super) build: &'a str,
    pub(super) scope: &'a str,
}

pub(super) fn complete_channel_case(
    tx:&Transaction<'_>, actor:&str, workspace:&str, origin:(&str,&str,&str), request:ChannelCaseProject<'_>,
    operation:&str, receipt_id:i64, now:i64,
) -> Result<i64,Error> {
    let ChannelCaseProject{id,version,project,build,scope}=request;
    if query_context(tx,id,actor,workspace,origin)?.is_none() {return Err(Error::NotFound);}
    let case=Case::load(tx,id)?;
    super::workspace_auth::require_workspace_permission(tx,actor,"task.create",workspace,Some(project),"project",project)?;
    let update=format!("case #{id} {version} {build} {scope}");
    if build.is_empty(){
        if case.version!=version || !valid_text(scope,2048) || !tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM master_version_intent WHERE case_id=? AND policy IN ('url','deployed','any','future','fix_pending','unknown'))",[id],|r|r.get::<_,bool>(0))? {return Err(Error::Conflict("planning basis changed"))}
        let fp=digest(&serde_json::to_vec(&(operation,id,version,scope))?);
        tx.execute("INSERT INTO master_case_material_updates VALUES(?,?,?,?,?,'',?,NULL,?)",params![id,operation,fp,version+1,actor,scope,now])?;
        tx.execute("UPDATE master_cases SET version=version+1 WHERE id=?",[id])?;
    }else if !channel_case_material(tx,actor,workspace,origin,&update,operation,now)? {
        return Err(Error::Conflict("case version or numbering changed"));
    }
    let case=Case::load(tx,case.id)?;
    let fingerprint=digest(&serde_json::to_vec(&(operation,project,build,scope))?);
    commit_task(tx,&case,actor,case.version,&Destination::Project{project_id:project.to_owned()},
        None,&fingerprint,false,now,Some(receipt_id))
}

impl Store {
    pub(crate) fn read_master_case(&self, actor:&AccountIdentity,id:i64,now:i64) -> Result<Value,Error> {
        Case::load(&self.db,id)?.project_view(&self.db,actor,now)
    }

    pub(crate) fn list_master_cases(
        &self, actor:&AccountIdentity, workspace:&str, after:i64, pending_only:bool, descending:bool, limit:usize, now:i64,
    ) -> Result<Value,Error> {
        if after<0 || !super::workspace_auth::scope_exists(&self.db,workspace,None)? {
            return Err(Error::NotFound);
        }
        if !actor.superadministrator {
            super::workspace_auth::require_workspace_permission(
                &self.db,&actor.principal_id,"task.create",workspace,None,"workspace",workspace,
            )?;
        }
        let page_size = limit.clamp(1, 100);
        let fetch = (page_size + 1) as i64;
        let pending_clause = if pending_only {
            " AND NOT EXISTS(SELECT 1 FROM checklist_case_tasks cct WHERE cct.case_id=c.id)"
        } else {
            ""
        };
        let total: i64 = self.db.query_row(
            &format!(
                "SELECT COUNT(*) FROM master_cases c JOIN master_intakes i USING(intake_key)
                 WHERE i.workspace_id=?1 AND (i.principal_id=?2 OR ?3){pending_clause}"
            ),
            params![workspace, actor.principal_id, actor.superadministrator],
            |r| r.get(0),
        )?;
        let sql = if descending {
            format!(
                "SELECT c.id FROM master_cases c JOIN master_intakes i USING(intake_key)
                 WHERE i.workspace_id=?1 AND (i.principal_id=?2 OR ?3) AND (?4=0 OR c.id<?4){pending_clause}
                 ORDER BY c.created_at DESC, c.id DESC LIMIT ?5"
            )
        } else {
            format!(
                "SELECT c.id FROM master_cases c JOIN master_intakes i USING(intake_key)
                 WHERE i.workspace_id=?1 AND (i.principal_id=?2 OR ?3) AND c.id>?4{pending_clause}
                 ORDER BY c.id LIMIT ?5"
            )
        };
        let mut query=self.db.prepare(&sql)?;
        let ids=query.query_map(params![workspace,actor.principal_id,actor.superadministrator,after,fetch],|r|r.get::<_,i64>(0))?
            .collect::<Result<Vec<_>,_>>()?;
        let has_more = ids.len() > page_size;
        let page_ids: Vec<i64> = ids.into_iter().take(page_size).collect();
        let next = if has_more { page_ids.last().copied() } else { None };
        let items=page_ids.into_iter().map(|id|self.read_master_case(actor,id,now))
            .collect::<Result<Vec<_>,_>>()?;
        Ok(json!({"items":items,"next_after":next,"total_count":total,"page_size":page_size}))
    }

    pub(crate) fn change_master_case(
        &mut self, actor:&AccountIdentity,id:i64,change:Change,now:i64,
    ) -> Result<Value,Error> {
        let direct=self.workspace_direct_enabled;
        self.verify_conversation_recovery_fence()?;
        let tx=self.db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let case=Case::load(&tx,id)?;
        case.authorize_write(&tx,actor,now)?;
        let fingerprint=digest(&serde_json::to_vec(&change)?);
        match change {
            Change::AppendMaterial{expected_version,operation_id,target_build,test_scope,source_ref} => {
                if !valid_text(&operation_id,128) || !valid_text(&target_build,256) || !valid_text(&test_scope,2048)
                    || source_ref.as_ref().is_some_and(|source|!valid_text(source,1024))
                {
                    return Err(Error::BadRequest("invalid case material"));
                }
                let prior:Option<String>=tx.query_row(
                    "SELECT operation_digest FROM master_case_material_updates WHERE case_id=?1 AND operation_id=?2",
                    params![id,operation_id],|r|r.get(0),
                ).optional()?;
                match prior {
                    Some(prior) if prior!=fingerprint => return Err(Error::Conflict("case material operation differs")),
                    Some(_) => (),
                    None => {
                        let numbered:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM checklist_case_tasks WHERE case_id=?1)",
                            [id],|r|r.get(0))?;
                        if numbered || case.version!=expected_version {
                            return Err(Error::Conflict("case version or numbering changed"));
                        }
                        tx.execute("INSERT INTO master_case_material_updates VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)",
                            params![id,operation_id,fingerprint,case.version+1,actor.principal_id,target_build,test_scope,source_ref,now])?;
                        tx.execute("UPDATE master_cases SET version=version+1 WHERE id=?1",[id])?;
                    }
                }
            }
            Change::CommitTask{expected_version,destination,existing_task_id} => {
                commit_task(&tx,&case,&actor.principal_id,expected_version,&destination,
                    existing_task_id,&fingerprint,direct,now,None)?;
            }
        }
        let view=Case::load(&tx,id)?.project_view(&tx,actor,now)?;
        tx.commit()?;
        Ok(view)
    }
}

// A matching title alone cannot establish equivalent execution. Inspect explicit
// scope facts and only reuse live work in the same authorized project.
fn shared_task(db:&Connection,case:&Case,project:&str,build:&str,scope:&str,requested:Option<i64>)->Result<Option<i64>,Error>{
    let words=format!("{} {scope}",case.title);
    if ["独立","单独","另测","不要共享","不共享","私有","保密","不合并","待定","待补","未确认"].iter().any(|n|words.contains(n))
        || !["环境","范围","质量","交付"].iter().all(|k|scope.split(['；',';']).filter_map(|s|s.trim().split_once(['：',':'])).filter(|(key,v)|key.trim()==*k && !matches!(v.trim(),""|"无"|"未知"|"待确认"|"-")).count()==1)
        || matches!(build.trim(),""|"无"|"当前"|"最新"|"未知"|"-") {return Ok(None)}
    let mut q=db.prepare("SELECT m.task_id,i.principal_id FROM master_case_main_tasks m
        JOIN task_scopes s ON s.task_id=m.task_id JOIN tasks t ON t.id=m.task_id
        JOIN master_cases c ON c.id=m.case_id JOIN master_intakes i USING(intake_key)
        JOIN master_case_material_updates u ON u.case_id=c.id AND u.version=(SELECT max(version) FROM master_case_material_updates WHERE case_id=c.id)
        JOIN workspace_principals w ON w.id=i.principal_id AND w.active=1
        WHERE s.workspace_id=?1 AND i.workspace_id=?1 AND s.delivery_project_id=?2 AND i.principal_id<>?3
        AND NOT EXISTS(SELECT 1 FROM shared_current_delivery dd WHERE dd.task_id=m.task_id AND dd.state='SETTLED')
        AND NOT EXISTS(SELECT 1 FROM shared_current_delivery dd WHERE dd.case_id=m.case_id AND dd.state='WITHDRAWN')
        AND i.conflicted=0 AND t.role_id='test-leader' AND t.status='received' AND c.title=?4
        AND u.target_build=?5 AND u.test_scope=?6 AND u.source_ref IS NULL
        AND NOT EXISTS(SELECT 1 FROM master_case_material_updates WHERE case_id=?7 AND source_ref IS NOT NULL)
        AND (?8 IS NULL OR m.task_id=?8)
        AND NOT EXISTS(SELECT 1 FROM checklist_shared_tasks WHERE task_id=m.task_id AND actor=?3)
        LIMIT 2")?;
    let mut rows=q.query(params![case.workspace,project,case.principal,case.title,build,scope,case.id,requested])?;
    let Some(row)=rows.next()? else{return Ok(None)};
    let task:i64=row.get(0)?;
    let owner:String=row.get(1)?;
    if rows.next()?.is_some(){return Ok(None)}
    for principal in [&owner,&case.principal] {
        if super::workspace_auth::require_workspace_permission(db,principal,"task.read",&case.workspace,Some(project),"task",&task.to_string()).is_err()
          || super::workspace_auth::require_workspace_permission(db,principal,"task.create",&case.workspace,Some(project),"project",project).is_err()
          || super::projects::project_allowed(db,principal,false,&case.workspace,project).is_err(){return Ok(None)}
    }
    Ok(Some(task))
}


pub(super) fn independent_history(tx:&Transaction<'_>,previous:i64,actor:&str,intake:&str,key:&str,project:&str,build:&str,scope:&str,now:i64)->Result<(i64,i64),Error>{
    let previous=Case::load(tx,previous)?;
    let title=format!("独立验证 {}",previous.title);
    if !valid_text(scope,2048) || !valid_text(&title,512){return Err(Error::BadRequest("invalid scope"))}
    let id=accept_case(tx,intake,&format!("history:{key}"),&title,now)?;
    tx.execute("INSERT INTO master_case_material_updates VALUES(?1,?2,?3,2,?4,?5,?6,NULL,?7)",
        params![id,key,digest(&serde_json::to_vec(&(build,scope))?),actor,build,scope,now])?;
    tx.execute("UPDATE master_cases SET version=2 WHERE id=?1 AND version=1",[id])?;
    let case=Case::load(tx,id)?;
    let task=commit_task(tx,&case,actor,2,&Destination::Project{project_id:project.to_string()},None,key,false,now,None)?;
    super::workspace_auth::require_workspace_permission(tx,actor,"task.read",&case.workspace,Some(project),"task",&task.to_string())?;
    Ok((id,task))
}
