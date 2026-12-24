use super::*;
use crate::store::{self,public_id};
use serde_json::{Value,json};

struct Origin {app:String,corp:String,chat:String,user:String,space:String,receipt:i64,body:String}
impl Origin {
 fn load(tx:&Transaction<'_>,key:&str)->Result<Self,Error>{
    Ok(tx.query_row("SELECT i.app_id,i.corp_id,i.conversation_id,i.principal_id,i.workspace_id,t.receipt_id,v.body
      FROM master_intakes i JOIN trusted_channel_intake_authority t USING(intake_key)
      JOIN master_conversation_inbound b USING(intake_key)
      JOIN conversation_message_versions v ON v.message_id=b.message_id AND v.revision=1
      WHERE i.intake_key=? AND b.item_ordinal=0",[key],|r|Ok(Self{app:r.get(0)?,corp:r.get(1)?,chat:r.get(2)?,user:r.get(3)?,space:r.get(4)?,receipt:r.get(5)?,body:r.get(6)?}))?)
 }
 fn channel<'a>(&'a self,key:&'a str,now:i64)->Channel<'a>{
    Channel{principal:&self.user,workspace:&self.space,origin:(&self.app,&self.corp,&self.chat),receipt:self.receipt,operation:key,now}
 }
 fn thread(&self)->String{store::digest(json!([self.space,self.app,self.corp,self.chat,self.user]).to_string().as_bytes())}
}
fn visible(tx:&Transaction<'_>,receipt:i64,now:i64)->Result<bool,Error>{
 Ok(tx.query_row("SELECT EXISTS(SELECT 1 FROM master_bot_command_receipts b JOIN conversation_messages m ON m.id=b.message_id
 JOIN conversation_segments s ON s.id=m.segment_id JOIN dingtalk_integration_receipts r ON r.id=b.receipt_id
 WHERE b.receipt_id=?1 AND r.conflicted_at_ms IS NULL AND s.deactivated_at IS NULL AND s.body_allowed=1 AND m.content_state='available'
 AND m.recorded_at+s.retention_seconds>?2)",params![receipt,now],|r|r.get(0))?)
}
fn reference(body:&str)->Option<String>{
 let raw=body.trim();
 let raw=raw.strip_prefix("/test ").unwrap_or(raw).trim();
 for prefix in ["受理单号","受理单","受理","单号","/material case "] {
    if let Some(rest)=raw.strip_prefix(prefix) {
        let token=rest.trim_start_matches([' ','　','#','：',':']);
        if let Some(id)=token.split([' ',',','，','；',';','。','　']).next().filter(|s|!s.is_empty()) {
            return Some(id.to_ascii_lowercase());
        }
    }
 }
 let ids=link_ids(raw);
 if ids.len()==1 {
    return Some(ids[0].clone());
 }
 None
}
// The choice stores a receipt only. Never copy a document into session memory.
fn material(tx:&Transaction<'_>,o:&Origin,now:i64)->Result<Option<(i64,String)>,Error>{
    let body=o.body.trim();
    let ids=link_ids(body);
    if ids.len()==1 && ids[0].eq_ignore_ascii_case(body) {
        let pending:Option<(i64,String)>=tx.query_row("SELECT p.receipt_id,i.intake_key FROM master_material_choices p
          JOIN trusted_channel_intake_authority a USING(receipt_id) JOIN master_intakes i USING(intake_key)
          WHERE p.thread_key=? AND p.closed=0 AND i.conflicted=0 AND p.receipt_id<? AND i.sender_staff_id=(
            SELECT sender_staff_id FROM master_intakes JOIN trusted_channel_intake_authority USING(intake_key) WHERE receipt_id=?)",
          params![o.thread(),o.receipt,o.receipt],|r|Ok((r.get(0)?,r.get(1)?))).optional()?;
        if let Some((rid,key))=pending {
            if !visible(tx,rid,now)? || !visible(tx,o.receipt,now)? || !store::trusted_channel_identities::intake_authorized(tx,&key,now)? {
                return Ok(Some((rid,String::new())))
            }
            let src=Origin::load(tx,&key)?;
            if src.thread()==o.thread() && src.receipt==rid {
                return Ok(Some((rid,format!("/material case {} {}",ids[0],src.body.trim_start().trim_start_matches("/material").trim()))))
            }
        }
        return Ok(None)
    }
    if !body.contains("://") || !(body.starts_with("/material ") || !ids.is_empty()){return Ok(None)}
    if ids.is_empty() && body.matches("://").count()==1 {
        // Only a plain supplement may inherit the unique authorized target.
        let arg=body.trim_start_matches("/material").trim();
        let bare=arg.trim_start_matches(["prd：","prd:","资料：","链接："].iter().find(|s|arg.starts_with(**s)).copied().unwrap_or(" ")).trim();
        if (bare.starts_with("https://") || bare.starts_with("http://")) && bare.split_whitespace().count()==1 {
            let mut q=tx.prepare("SELECT c.id,c.intake_key,a.receipt_id,t.task_id FROM master_cases c
              JOIN master_intakes i USING(intake_key) JOIN trusted_channel_intake_authority a USING(intake_key)
              LEFT JOIN checklist_case_tasks t ON t.case_id=c.id
              WHERE i.workspace_id=? AND i.principal_id=? AND i.app_id=? AND i.corp_id=? AND i.conversation_id=? AND i.conflicted=0")?;
            let mut targets=Vec::new();
            for row in q.query_map(params![o.space,o.user,o.app,o.corp,o.chat],|r|Ok((r.get::<_,i64>(0)?,r.get::<_,String>(1)?,r.get::<_,i64>(2)?,r.get::<_,Option<i64>>(3)?)))?{
                let (id,key,rid,task)=row?;
                if !visible(tx,rid,now)? || !store::trusted_channel_identities::intake_authorized(tx,&key,now)? {continue}
                if let Some(task)=task && store::shared_case_actions::material_access(tx,id,&o.user,task,now)?!=Some(true){continue}
                targets.push(public_id(tx,"case",id)?);
                if targets.len()>1{break}
            }
            if let [uid]=targets.as_slice(){return Ok(Some((o.receipt,format!("/material case {uid} {arg}"))))}
        }
    }
    Ok(Some((o.receipt,o.body.clone())))
}
pub(crate) fn material_input(tx:&Transaction<'_>,key:&str,now:i64)->Result<Option<String>,Error>{
    let o=Origin::load(tx,key)?;
    Ok(material(tx,&o,now)?.map(|(_,body)|body).filter(|v|!v.is_empty()))
}
pub(crate) fn context(tx:&Transaction<'_>,key:&str,now:i64)->Result<Value,Error>{
 let o=Origin::load(tx,key)?;
 let channel=o.channel(key,now);
 let available=projects(tx,&o.user,&o.space)?;
 let rules=store::intake_profiles::active(tx,now)?;
 let mut cred_ready=serde_json::Map::new();
 for p in &available {
    cred_ready.insert(p.id.clone(),json!(store::intake_profiles::project_has_credentials(tx,&o.space,&p.id)?));
 }
 let mut items=Vec::new();
 for c in cases(tx,&channel,None)? {
    let (title,original,asked):(String,i64,bool)=tx.query_row("SELECT c.title,a.receipt_id,
    EXISTS(SELECT 1 FROM master_case_delivery_intents d JOIN master_case_delivery_attempts x USING(delivery_key)
       WHERE d.case_id=c.id AND d.event='accepted' AND x.state='channel_accepted')
    FROM master_cases c JOIN trusted_channel_intake_authority a USING(intake_key) WHERE c.id=?",[c.id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?;
    if !visible(tx,original,now)? {continue}
    let material_count:i64=tx.query_row("SELECT count(*) FROM master_material_refs a JOIN master_bot_command_receipts b USING(receipt_id)
        JOIN conversation_messages m ON m.id=b.message_id JOIN conversation_segments s ON s.id=m.segment_id
        WHERE a.case_id=? AND m.content_state='available' AND s.deactivated_at IS NULL AND ?<m.recorded_at+s.retention_seconds",
        params![c.id,now],|r|r.get(0))?;
    let mut q=question(tx,&c,now)?;
    if let Some(ref active)=q{
       let source:i64=tx.query_row("SELECT created_receipt_id FROM master_case_project_questions WHERE case_id=? AND version=?",params![c.id,active.version],|r|r.get(0))?;
       if !visible(tx,source,now)? || active.selected.as_ref().is_some_and(|id|!available.iter().any(|p|p.id==*id)) {continue}
       q.as_mut().unwrap().options.retain(|p|available.iter().any(|a|p.id==a.id));
    }
    let uid=public_id(tx,"case",c.id)?;
    let selected=q.as_ref().and_then(|q|q.selected.as_ref());
    let question_sent=if let Some(ref active)=q{
        tx.query_row("SELECT EXISTS(SELECT 1 FROM master_case_project_questions q JOIN master_bot_command_receipts b ON b.receipt_id=q.created_receipt_id
          WHERE q.case_id=? AND q.version=? AND b.delivery='channel_accepted')",params![c.id,active.version],|r|r.get::<_,bool>(0))?
    }else{asked};
    let waiting=if !question_sent{"inactive"}else if selected.is_some(){"facts"}else if question_sent {"project"}else{"inactive"};
    let policy:Option<String>=tx.query_row("SELECT policy FROM master_version_intent WHERE case_id=?",[c.id],|r|r.get(0)).optional()?;
    let mut basis=store::intake_profiles::load_basis(tx,c.id,&rules.rules_version)?;
    if basis.project_id.is_none() {basis.project_id=selected.cloned();}
    let vault_ready=basis.project_id.as_deref().and_then(|pid|cred_ready.get(pid).and_then(Value::as_bool)).unwrap_or(false);
    let readiness=store::intake_profiles::evaluate_readiness(&rules,&basis,vault_ready);
    items.push(json!({"version_policy":policy,"uuid":uid,"material_count":material_count,"target":title.chars().take(180).collect::<String>(),"version":c.version,
        "waiting":waiting,"question":q.as_ref().map(|q|q.version),"project":selected,
        "build":q.as_ref().and_then(|q|q.build.as_ref()),"scope":q.as_ref().and_then(|q|q.scope.as_ref()).map(|s|s.chars().take(180).collect::<String>()),
        "options":q.as_ref().map(|q|&q.options),"basis":basis.to_summary_json(),"readiness":readiness}));
 }
 let pending:Option<(i64,String,String)>=tx.query_row("SELECT receipt_id,candidates,project FROM master_dialog_choices WHERE thread_key=? AND closed=0",
    [o.thread()],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?;
 let mut choice=Value::Null;
 if let Some((receipt,list,project))=pending && visible(tx,receipt,now)? && available.iter().any(|p|p.id==project) {
    let saved:Vec<Value>=serde_json::from_str(&list)?;
    if saved.iter().all(|v|items.iter().any(|i|stamp(i)==*v)){choice=json!({"project":project,"targets":saved,"receipt":receipt});}
 }
 // Assigned work and pending choices are separate namespaces. Rebuild from authorized facts on every turn.
 let mut assigned=Vec::new();
 let refs=link_ids(&o.body);
 let mut history=tx.prepare("SELECT c.id,c.intake_key,a.receipt_id,t.task_id,k.status,c.version
 FROM master_cases c JOIN master_intakes i USING(intake_key) JOIN trusted_channel_intake_authority a USING(intake_key)
 JOIN master_case_main_tasks t ON t.case_id=c.id JOIN tasks k ON k.id=t.task_id
 WHERE i.workspace_id=? AND i.principal_id=? AND i.app_id=? AND i.corp_id=? AND i.conversation_id=? AND i.conflicted=0 ORDER BY c.id DESC")?;
 for row in history.query_map(params![o.space,o.user,o.app,o.corp,o.chat],|r|Ok((r.get::<_,i64>(0)?,r.get::<_,String>(1)?,r.get::<_,i64>(2)?,r.get::<_,i64>(3)?,r.get::<_,String>(4)?,r.get::<_,i64>(5)?)))?{
    let (id,origin,receipt,task,status,version)=row?;
    let uuid=public_id(tx,"case",id)?;
    if !refs.is_empty() && !refs.contains(&uuid){continue}
    if !visible(tx,receipt,now)? || !store::trusted_channel_identities::intake_authorized(tx,&origin,now)? ||
       store::shared_case_actions::material_access(tx,id,&o.user,task,now)?!=Some(true){continue}
    let mut children=tx.prepare("SELECT a.activity_id,t.status FROM master_case_activity_workers a JOIN tasks t ON t.id=a.task_id WHERE a.case_id=? ORDER BY a.activity_id")?;
    let activities=children.query_map([id],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?)))?.collect::<Result<Vec<_>,_>>()?;
    let checkpoint:Option<String>=tx.query_row("SELECT output_json FROM agent_observation_events WHERE case_id=? AND event_type='activity_gaps' ORDER BY id DESC LIMIT 1",[id],|r|r.get(0)).optional()?;
    let gap:Value=serde_json::from_str(checkpoint.as_deref().unwrap_or("null"))?;
    let waiting=gap["activities"].as_array().into_iter().flatten().filter(|v|v["state"]=="blocked").map(|v|v["id"].clone()).collect::<Vec<_>>();
    assigned.push(json!({"uuid":uuid,"task":public_id(tx,"task",task)?,"version":version,"status":status,"activities":activities,"waiting":waiting,"dependency":gap["execution_dependency"],"checkpoint":gap["checkpoint"]}));
    if assigned.len()==6{break}
 }
 let mut recent=Vec::new();
 let mut covered=0;
 let mut stmt=tx.prepare("SELECT receipt_id,case_id,decision FROM master_dialog_events WHERE thread_key=? ORDER BY receipt_id DESC")?;
 for row in stmt.query_map([o.thread()],|r|Ok((r.get::<_,i64>(0)?,r.get::<_,Option<i64>>(1)?,r.get::<_,String>(2)?)))?{
    let (receipt,id,action)=row?;
    if let Some(id)=id && visible(tx,receipt,now)?{
        let uid=public_id(tx,"case",id)?;
        if items.iter().chain(assigned.iter()).any(|i|i["uuid"]==uid){
            covered+=1;
            if recent.len()<6{recent.push(json!({"case":uid,"action":action,"source":receipt}));}
        }
    }
 }
 let supplement=material(tx,&o,now)?;
 let attachment=supplement.is_some();
 let source=supplement.map(|(rid,body)|json!([rid,store::digest(body.as_bytes())]));
 let active_assists=store::master_assist_bridge::active_assists_context_json(tx,&o.space,&o.user)?;
 Ok(json!({"role_guidance":store::role_skills::guidance(tx,&o.space,"master"),"intake_profiles":rules.prompt_summary(),"project_credentials_ready":cred_ready,"active_assists":active_assists,"material_source":source,"attachment_candidate":attachment,"cases":items,"assigned":assigned,"coverage":{"visible":covered,"recent":recent.len(),"assigned":assigned.len()},"recent":recent,"projects":available,"pending":choice,"explicit":reference(&o.body),
 "command":if o.body.trim_start().starts_with("/material "){"material"}else{""}}))
}
fn stamp(v:&Value)->Value{json!([v["uuid"],v["version"],v["question"]])}
pub(crate) fn feedback(tx:&Transaction<'_>,key:&str,body:&str,prompt:bool)->Result<(),Error>{
 tx.execute("UPDATE master_bot_command_receipts SET disposition=?2,reply_body=?3,
    delivery=CASE WHEN destination_digest IS NOT NULL AND reply_scope_digest IS NOT NULL THEN 'pending' ELSE 'destination_unverified' END
    WHERE receipt_id=(SELECT receipt_id FROM trusted_channel_intake_authority WHERE intake_key=?1)
    AND identity_id IS NOT NULL AND delivery IS NULL AND reply_body IS NULL",
    params![key,if prompt{"case_project_clarification"}else{"no_action_feedback"},body])?;
 Ok(())
}
fn field<'a>(d:&'a Value,k:&str)->&'a str{d[k].as_str().unwrap_or("").trim()}
fn delta_field<'a>(d:&'a Value,k:&str)->&'a str{
    d.get("delta").and_then(|v|v.get(k)).and_then(Value::as_str).map(str::trim).filter(|s|!s.is_empty())
        .or_else(||d.get(k).and_then(Value::as_str).map(str::trim).filter(|s|!s.is_empty()))
        .unwrap_or("")
}
fn workspace_project_names(tx:&Transaction<'_>,space:&str)->Result<Vec<String>,Error>{
    let mut q=tx.prepare("SELECT coalesce(display_name,id) FROM workspace_projects WHERE workspace_id=? AND status='active'")?;
    let rows=q.query_map([space],|r|r.get::<_,String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}
fn looks_like_post_submit_defer_ack(text: &str) -> bool {
    let t = text.trim();
    if t.is_empty() || t.chars().count() > 60 || t.contains("://") || t.starts_with('/') {
        return false;
    }
    const ACK_HINTS: &[&str] = &[
        "触发", "登录协助", "执行时", "稍后提供", "到时候", "时提供",
        "再提供", "收到", "好的", "知道了", "没问题", "明白", "可以",
    ];
    ACK_HINTS.iter().any(|k| t.contains(k))
}

fn unique_verbatim_project_match<'a>(available: &'a [Project], text: &str) -> Option<&'a Project> {
    let mut matches = available.iter().filter(|p| {
        (p.name.chars().count() >= 2 && text.contains(p.name.as_str()))
            || (!p.id.is_empty() && text.contains(p.id.as_str()))
    });
    let first = matches.next()?;
    if matches.next().is_some() {
        return None;
    }
    Some(first)
}

fn resolve(tx:&Transaction<'_>,o:&Origin,key:&str,now:i64,ctx:&Value,d:&Value)->Result<(Option<i64>,Outcome),Error>{
 let say=|s:&str|Ok((None,Outcome::Reply(s.to_owned())));
 let action=field(d,"action");
 let channel=o.channel(key,now);
 // v1.2 Gap D hard security redline: reject plaintext passwords/secrets sent in chat before any write.
 if store::master_assist_bridge::looks_like_plaintext_credential(&o.body) {
    return say(store::master_assist_bridge::PLAINTEXT_CREDENTIAL_REFUSAL);
 }
 if action=="assist_resolve" {
    let req = store::master_assist_bridge::AssistResolveRequest {
        task_or_case_ref: {
            let t = field(d, "task");
            if !t.is_empty() { Some(t.to_owned()) } else {
                let c = field(d, "case");
                (!c.is_empty()).then(|| c.to_owned())
            }
        },
        assist_id: {
            let a = field(d, "assist_id");
            (!a.is_empty()).then(|| a.to_owned())
        },
        mode: {
            let m = field(d, "mode");
            (!m.is_empty()).then(|| m.to_owned())
        },
        identity_alias: {
            let id = field(d, "identity_alias");
            (!id.is_empty()).then(|| id.to_owned())
        },
        note: {
            let n = field(d, "note");
            (!n.is_empty()).then(|| n.to_owned())
        },
        raw_text: o.body.clone(),
    };
    let res = store::master_assist_bridge::resolve_from_channel(tx, &o.space, &o.user, &req, now)?;
    if res.resolved && let Some(tid) = res.task_id {
        tx.execute(
            "UPDATE conversation_messages SET business_state='accepted',task_id=?2 WHERE id IN (SELECT message_id FROM master_conversation_inbound WHERE intake_key=?1)",
            params![key, tid],
        )?;
    }
    return say(&res.reply);
 }
 if ctx["attachment_candidate"]==true || action=="attach" {
    return attach(tx,o,now,d);
 }
 let sender:String=tx.query_row("SELECT sender_staff_id FROM master_intakes WHERE intake_key=?",[key],|r|r.get(0))?;
 let mut canonical=o.body.trim().to_owned();
 if let Some(reference)=ctx["explicit"].as_str() && !reference.is_empty(){
    let n:Option<i64>=tx.query_row("SELECT local_id FROM master_public_ids WHERE kind='case' AND public_id=?",[reference],|r|r.get(0)).optional()?;
    if let Some(id)=n.or_else(||reference.parse::<i64>().ok()) && let Some((_,tail))=o.body.split_once(reference) {
        canonical=format!("受理 #{id}，{}",tail.trim_start_matches(['，',',',';','；',' ']));
    }
 }
 if action=="progress" {
    // v1.2 Gap B: Reuse the exact same shared read-only status query engine as `/status`.
    let query_arg = {
        let explicit_ref = field(d, "case");
        if !explicit_ref.is_empty() {
            explicit_ref
        } else {
            o.body.as_str()
        }
    };
    let res = store::master_status_query::query_status(tx, &o.space, &o.user, channel.origin, query_arg, now)?;
    return Ok((res.case_id, Outcome::Reply(res.reply)));
 }
 if action=="related" {
    if let Some(answer)=store::shared_case_actions::channel(tx,&o.user,&o.space,channel.origin,&canonical,key,now)? {
        if let Some(id)=canonical.strip_prefix("受理 #").and_then(|v|v.split('，').next()).and_then(|v|v.parse::<i64>().ok())
            && !answer.starts_with("无法"){
            let view=store::shared_case_actions::projection(tx,id,&o.user,now)?;
            tx.execute("INSERT INTO master_shared_reply_guard VALUES(?,?,?)",params![o.receipt,id,store::digest(&serde_json::to_vec(&view)?)])?;
            return Ok((Some(id),Outcome::Reply(answer)))
        }
        return say(&answer)
    }
    let auth=tx.query_row("SELECT identity_id,identity_revision FROM master_bot_command_receipts WHERE receipt_id=?",[o.receipt],
        |r|Ok(store::trusted_channel_identities::Authentication{principal:o.user.clone(),identity_id:r.get(0)?,revision:r.get(1)?}))?;
    if let Some((task,body))=store::checklist_reply::answer(tx,o.channel(key,now),&sender,&auth,&canonical)?{
        tx.execute("UPDATE conversation_messages SET business_state='accepted',task_id=?2 WHERE id IN (SELECT message_id FROM master_conversation_inbound WHERE intake_key=?1)",params![key,task])?;
        return say(&body)
    }
 }
 if action=="multi" && ctx["explicit"].is_null() && let Some(parts)=store::master_intents::split(&o.body){
    let body=store::master_intents::handle(tx,store::master_intents::Route{user:&o.user,workspace:&o.space,origin:channel.origin,sender:&sender,key,receipt:o.receipt,now},&parts)?;
    return say(&body)
 }
 if action=="project_operation" && let Some(input)=parse_natural(&canonical)
    && matches!(input.action,Some("new"|"other"|"draft_create"|"confirm_create"|"later")){
    let result=apply(tx,o.channel(key,now),&canonical,false)?;
    return Ok((input.case,result))
 }
 let pending=&ctx["pending"];
 let thread=o.thread();
 if action=="deny" {
    tx.execute("UPDATE master_dialog_choices SET closed=1 WHERE thread_key=?",[thread])?;
    return say("未采用上次候选。原办件保持不变，请直接说明要调整的内容。")
 }
 if matches!(action, "chitchat" | "out_of_scope" | "help") {
    let available = projects(tx, &o.user, &o.space)?;
    let all_ws_names = workspace_project_names(tx, &o.space)?;
    let auth_refs: Vec<&str> = available.iter().map(|p| p.name.as_str()).collect();
    let all_ws_refs: Vec<&str> = all_ws_names.iter().map(String::as_str).collect();
    if let Some(grounded) = store::intake_profiles::validate_clarify_reply(
        field(d, "clarify_reply"),
        &auth_refs,
        &all_ws_refs,
    ) {
        return say(&grounded);
    }
    return say(match action {
        "out_of_scope" => "这项业务操作超出了 SPECUS 测试助手的受理范围，未改动任何业务或测试记录。如果需要对该功能做测试验证或异常排查，可直接说明目标。",
        "chitchat" => "收到反馈，我会持续改进交互体验。您可以直接发测试目标发起测试，或发 /status（也可带任务号、受理号或项目名）随时查进展。",
        _ => "您可以直接说明想测试的页面或功能发起测试，或发送 /status 查看最近进展、/status 待处理 查看待拍板事项。",
    });
 }
 let text=&o.body;
 let available=projects(tx,&o.user,&o.space)?;
 let rules=store::intake_profiles::active(tx,now)?;
 let all_ws_names=workspace_project_names(tx,&o.space)?;
 let auth_name_refs:Vec<&str>=available.iter().map(|p|p.name.as_str()).collect();
 let all_ws_refs:Vec<&str>=all_ws_names.iter().map(String::as_str).collect();
 let supplied=if action=="continue" && available.iter().filter(|p|p.id==text.trim() || p.name==text.trim()).count()==1 {text.trim()}else{delta_field(d,"project")};
 let resolved_supplied=if !supplied.is_empty() && valid_text(supplied,128){select(&available,supplied,5)}else{(None,Vec::new())};
 let mut project=if let Some(ref p)=resolved_supplied.0 {
    Some(p.id.clone())
 } else if !supplied.is_empty() && text.contains(supplied) && valid_text(supplied,128) {
    Some(supplied.to_owned())
 } else { None };
 let mut candidates=Vec::new();
 let requested=field(d,"case");
 let explicit=ctx["explicit"].as_str();
 let choose=!pending.is_null() && (action=="confirm" || ((explicit.is_some() || !requested.is_empty()) && project.is_none() && field(d,"evidence").is_empty()));
 if choose {project=Some(field(pending,"project").to_owned());}
 if action=="confirm" && !choose && project.is_some(){project=None;}
 // Treat explicit project-only replies cleanly without discarding other context when combined.
 let project_only=resolved_supplied.0.as_ref().is_some_and(|p|normalize(text)==normalize(&p.name) || normalize(text)==p.id)
    && delta_field(d,"profile").is_empty()
    && delta_field(d,"scope").is_empty()
    && delta_field(d,"test_scope").is_empty()
    && delta_field(d,"authoritative_basis").is_empty()
    && delta_field(d,"investigation_clues").is_empty()
    && matches!(delta_field(d,"mode"),""|"keep")
    && matches!(delta_field(d,"version_policy"),""|"keep");
 let raw_mode={
    let vp=delta_field(d,"version_policy");
    if !vp.is_empty(){vp}else{delta_field(d,"mode")}
 };
 let version=if project_only{"keep"}else{raw_mode};

 let is_clarify_or_other=action=="clarify" || !matches!(action,"continue"|"confirm");
 let pending_explicit_resolve=ctx["explicit"].is_string() && !pending.is_null()
    && pending["targets"].as_array().is_some_and(|ts|ts.iter().any(|s|s[0]==ctx["explicit"]))
    && supplied.is_empty() && raw_mode.is_empty();

 for c in ctx["cases"].as_array().unwrap(){
    let uid=field(c,"uuid");
    if let Some(token)=explicit{
        if token!=uid && !(token.parse::<i64>().is_ok_and(|n|public_id(tx,"case",n).ok().as_deref()==Some(uid))){continue}
    }else if choose {
        if !pending["targets"].as_array().unwrap().iter().any(|v|v[0]==uid){continue}
    }else if c["waiting"]=="inactive" {continue}
    candidates.push(c);
 }
 if explicit.is_none() && !choose && candidates.len()>1 {
    if project.is_some() {
        let awaiting_project:Vec<_>=candidates.iter().copied().filter(|c|c["waiting"]=="project").collect();
        if !awaiting_project.is_empty() {candidates=awaiting_project;}
    } else if version!="keep" && !version.is_empty() {
        let waiting:Vec<_>=candidates.iter().copied().filter(|c|c["waiting"]=="facts" && c["build"].is_null()).collect();
        if !waiting.is_empty(){candidates=waiting;}
    }
 }
 if action=="confirm" && !choose && explicit.is_none(){
    let narrow:Vec<_>=candidates.iter().copied().filter(|c|c["options"].as_array().is_some_and(|items|items.len()==1)).collect();
    if !narrow.is_empty(){candidates=narrow;}
 }
 if candidates.len()>1 {
    if choose {
       let proposed=pending["targets"][0][0].as_str().unwrap_or("");
       let chosen=if requested.is_empty() || requested==proposed {proposed}
          else if candidates.iter().any(|c|c["uuid"]==requested && (text.contains(requested) || field(c,"target").split_whitespace().any(|w|w.chars().count()>=4 && text.contains(w)))){requested}
          else{return say("尚未确认目标，请回复对应受理单号，项目已保留。")};
       candidates.retain(|c|c["uuid"]==chosen);
    }else if !requested.is_empty() && candidates.iter().any(|c|c["uuid"]==requested) {
       candidates.retain(|c|c["uuid"]==requested);
    }
 }

 if is_clarify_or_other && !pending_explicit_resolve {
    if let [c]=candidates.as_slice() {
        let uid=field(c,"uuid");
        let id:i64=tx.query_row("SELECT local_id FROM master_public_ids WHERE kind='case' AND public_id=?",[uid],|r|r.get(0))?;
        let basis=store::intake_profiles::load_basis(tx,id,&rules.rules_version)?;
        let pname=basis.project_id.as_deref().and_then(|pid|available.iter().find(|p|p.id==pid).map(|p|p.name.as_str()));
        let vault_ready=basis.project_id.as_deref().map(|pid|store::intake_profiles::project_has_credentials(tx,&o.space,pid)).transpose()?.unwrap_or(false);
        let readiness=store::intake_profiles::evaluate_readiness(&rules,&basis,vault_ready);
        if let Some(grounded)=store::intake_profiles::validate_clarify_reply(field(d,"clarify_reply"),&auth_name_refs,&all_ws_refs) {
            return Ok((Some(id),Outcome::Reply(format!("受理单号：{uid}\n{grounded}"))));
        }
        return Ok((Some(id),Outcome::Reply(store::intake_profiles::format_state_projection(uid,&basis,pname,&readiness))));
    }
    if let Some(grounded)=store::intake_profiles::validate_clarify_reply(field(d,"clarify_reply"),&auth_name_refs,&all_ws_refs) {
        return say(&grounded);
    }
    return say(match field(d,"missing") {
        "version"=>"尚未确认被测版本。可以指定版本、说明不限版本或沿用当前部署版。",
        "project"=>"项目未确认。请回复项目名称、关键词或项目 ID。",
        "scope"=>"请说明要验证的功能或预期结果。",
        _=>"请说明测试目标与测试类型（例如快速探索、专项功能验证或系统回归），或引用原受理单号继续。",
    });
 }

 if candidates.is_empty(){
    if let Some(latest_task) = ctx["assigned"]
        .as_array()
        .and_then(|arr| arr.first())
        .and_then(|v| v["task"].as_str())
        .filter(|s| !s.is_empty())
        && looks_like_post_submit_defer_ack(&text)
    {
        return say(&format!(
            "已收到，任务 {latest_task} 已在推进中。如执行阶段触发登录协助，会第一时间在当前会话通知您提供账号或选择处理方式。"
        ));
    }
    return say("当前会话没有待继续办理的受理单，本次未写入。请直接发起新测试请求或核对受理单号。")
 }
 if candidates.len()>1 {
    if let Some(ref name)=project && let Some(p)=select(&available,name,5).0{
        let targets:Vec<_>=candidates.iter().map(|v|stamp(v)).collect();
        tx.execute("UPDATE master_dialog_choices SET closed=1 WHERE thread_key=?",[&thread])?;
        tx.execute("INSERT INTO master_dialog_choices(receipt_id,thread_key,candidates,project) VALUES(?,?,?,?)",
            params![o.receipt,thread,serde_json::to_string(&targets)?,p.id])?;
        return say(&format!("已保留项目「{}」（{}），尚未归入。用于「{}」（{}）吗？回复“对”确认，或回复其他受理单号。",p.name,p.id,field(candidates[0],"target"),field(candidates[0],"uuid")))
    }
    return say("有多笔待答办件，本次未修改。请回复目标受理单号。")
 }
 let Some(c)=candidates.first() else{return say("未能定位办件，请核对受理单号。")};
 let uid=field(c,"uuid");
 let id:i64=tx.query_row("SELECT local_id FROM master_public_ids WHERE kind='case' AND public_id=?",[uid],|r|r.get(0))?;
 let case_version=c["version"].as_i64().unwrap_or(1);

 // Load and merge full structured CaseBasis (Delta-Patch semantics).
 let mut basis=store::intake_profiles::load_basis(tx,id,&rules.rules_version)?;
 basis.rules_version=rules.rules_version.clone();
 let prev_project=basis.project_id.clone();

 // Project update: authorized match wins; echoing existing project is a safe no-op; fuzzy miss preserves candidates.
 let mut fuzzy_options=Vec::new();
 if let Some(ref p_token)=project {
    let (chosen_p,opts)=select(&available,p_token,5);
    if let Some(p)=chosen_p {
        basis.project_id=Some(p.id.clone());
    } else if !opts.is_empty() {
        fuzzy_options=opts;
    } else if prev_project.is_none() && text.contains(p_token) {
        return Ok((Some(id),Outcome::Reply(format!("受理单号：{uid}\n未在已授权项目中找到「{p_token}」，请确认项目名称或项目 ID。"))));
    }
 } else if prev_project.is_none() && let Some(p) = unique_verbatim_project_match(&available, &text) {
    basis.project_id = Some(p.id.clone());
 } else if action=="confirm" && !choose {
    if let Some(active)=question(tx,&Case{id,version:case_version},now)? && active.options.len()==1 {
        let only=&active.options[0];
        if available.iter().any(|a|a.id==only.id) {
            basis.project_id=Some(only.id.clone());
        }
    }
 }

 // Profile update (explicit from LLM delta or inferred from current message).
 let supplied_profile=delta_field(d,"profile");
 if !supplied_profile.is_empty() && rules.profile(supplied_profile).is_some() {
    basis.profile_id=Some(supplied_profile.to_owned());
 } else if basis.profile_id.is_none() {
    if let Some(inferred)=store::intake_profiles::infer_explicit_profile_from_text(text)
        .filter(|pid|rules.profile(pid).is_some())
    {
        basis.profile_id=Some(inferred);
    }
 }

 // Structured basis fields (Delta-Patch, no brittle verbatim substring rejection).
 let build_raw=delta_field(d,"build");
 let build=if !build_raw.is_empty() {
    factual(build_raw,256).filter(|v|!test_kind(v) && !available.iter().any(|p|normalize(v)==normalize(&p.name)||normalize(v)==p.id))
 } else { None };
 let scope_raw={
    let ts=delta_field(d,"test_scope");
    if !ts.is_empty(){ts}else{delta_field(d,"scope")}
 };
 let scope=if project_only || scope_raw.is_empty() {None} else {factual(scope_raw,2048)};
 if let Some(s)=scope {
    basis.test_scope=Some(s);
 }
 if let Some(v)=factual(delta_field(d,"target_object"),1024) { basis.target_object=Some(v); }
 if let Some(v)=factual(delta_field(d,"test_level_type"),128) { basis.test_level_type=Some(v); }
 else if basis.test_level_type.is_none() && let Some(pid)=basis.profile_id.as_deref() {
    if pid=="system_regression" && (text.contains("系统测试") || text.contains("回归") || text.contains("验收")) {
        basis.test_level_type=Some(if text.contains("系统测试"){"系统测试"}else if text.contains("验收"){"发布验收"}else{"迭代回归"}.to_owned());
    }
 }
 if let Some(v)=factual(delta_field(d,"authoritative_basis"),2048) { basis.authoritative_basis=Some(v); }
 if let Some(v)=factual(delta_field(d,"investigation_clues"),2048) { basis.investigation_clues=Some(v); }
 if let Some(v)=factual(delta_field(d,"credentials_env"),1024) { basis.credentials_env=Some(v); }
 if let Some(v)=factual(delta_field(d,"acceptance_criteria"),1024) { basis.acceptance_criteria=Some(v); }

 // Version policy & build update.
 let intent=match version {
    "specific" => {
        if let Some(ref b)=build {
            basis.target_build=Some(b.clone());
            basis.version_policy=Some("specific".to_owned());
            Some("specific")
        } else {
            return Ok((Some(id),Outcome::Reply(format!("受理单号：{uid}\n尚未识别到具体的被测版本号，请直接说明版本号或告知是否不限版本。"))));
        }
    }
    "any"|"unknown"|"future"|"comparison"|"fix_pending"|"deployed"|"url" => {
        basis.version_policy=Some(version.to_owned());
        if version!="specific" { basis.target_build=None; }
        Some(version)
    }
    "keep"|"" => {
        if let Some(ref b)=build {
            basis.target_build=Some(b.clone());
            basis.version_policy=Some("specific".to_owned());
            Some("specific")
        } else { None }
    }
    _ => None,
 };
 if let Some(policy)=intent {
    tx.execute("INSERT INTO master_version_intent VALUES(?,?,?,?) ON CONFLICT(case_id) DO UPDATE SET policy=excluded.policy,receipt_id=excluded.receipt_id,updated_at=excluded.updated_at",params![id,policy,o.receipt,now])?;
 }

 let current_q=question(tx,&Case{id,version:case_version},now)?;
 let (readiness,numbered)=apply_basis(tx,&o,&channel,id,case_version,&rules,&mut basis,fuzzy_options.is_empty())?;
 tx.execute("UPDATE master_dialog_choices SET closed=1 WHERE thread_key=?",[thread])?;
 if let Some(task)=numbered {
    if let Some(ref active)=current_q {
        let _=tx.execute("UPDATE master_case_project_questions SET consumed_receipt_id=?3
            WHERE case_id=?1 AND version=?2 AND consumed_receipt_id IS NULL AND case_version=?4",
            params![id,active.version,channel.receipt,active.case_version])?;
    }
    record_round(tx,&channel,&Case{id,version:case_version},current_q.as_ref().map(|q|q.version),"completed",0,true)?;
    return Ok((Some(id),Outcome::Numbered(task)));
 }

 // Not ready yet (ambiguous intent or missing hard-floor required fields): persist question snapshot and respond cleanly.
 let seq:i64=tx.query_row("SELECT coalesce(max(version),0)+1 FROM master_case_project_questions WHERE case_id=?1",[id],|r|r.get(0))?;
 tx.execute("INSERT INTO master_case_project_questions VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,NULL)",
    params![id,seq,case_version,serde_json::to_string(&fuzzy_options)?,basis.project_id.as_deref(),
        basis.target_build.as_deref(),basis.test_scope.as_deref(),channel.receipt,0_i64])?;
 record_round(tx,&channel,&Case{id,version:case_version},Some(seq),"asking",readiness.missing_required.len() as i64,true)?;

 if let [only]=fuzzy_options.as_slice() {
    return Ok((Some(id),Outcome::Reply(format!("受理单号：{uid}\n您是指项目「{}」（{}）吗？回复“是”确认，或直接回复正确项目名称。",only.name,only.id))));
 }
 if !fuzzy_options.is_empty() {
    let list=fuzzy_options.iter().map(|p|format!("{}（{}）",p.name,p.id)).collect::<Vec<_>>().join("、");
    return Ok((Some(id),Outcome::Reply(format!("受理单号：{uid}\n匹配到多个可能项目，请回复具体项目标识：{list}。"))));
 }

 let pname=basis.project_id.as_deref().and_then(|pid|available.iter().find(|p|p.id==pid).map(|p|p.name.as_str()));
 if let Some(grounded)=store::intake_profiles::validate_clarify_reply(field(d,"clarify_reply"),&auth_name_refs,&all_ws_refs) {
    let prefix=if let Some(name)=pname {
        if !grounded.contains(name) && prev_project!=basis.project_id {
            format!("已选项目「{name}」。")
        } else { String::new() }
    } else { String::new() };
    return Ok((Some(id),Outcome::Reply(format!("受理单号：{uid}\n{prefix}{grounded}"))));
 }
 Ok((Some(id),Outcome::Reply(store::intake_profiles::format_state_projection(uid,&basis,pname,&readiness))))
}
pub(crate) fn finish(tx:&Transaction<'_>,key:&str,generation:i64,now:i64,ctx:&Value,d:&Value,skill:Option<&Value>,read:Option<&Value>)->Result<(),Error>{
 let o=Origin::load(tx,key)?;
 let conflict=|| (None,Outcome::Reply("办理条件已变化，本次未修改。请核对当前受理单和待补内容。".into()));
 tx.execute_batch("SAVEPOINT semantic_apply")?;
 let mut live=context(tx,key,now)?;
 live["role_guidance"]=ctx["role_guidance"].clone();
 live["intake_profiles"]=ctx["intake_profiles"].clone();
 let exact=field(d,"action")=="continue" && projects(tx,&o.user,&o.space)?.iter().filter(|p|p.id==o.body.trim() || p.name==o.body.trim()).count()==1
    && ctx["cases"]==live["cases"] && ctx["pending"]==live["pending"] && ctx["projects"]==live["projects"] && ctx["explicit"]==live["explicit"];
 let mut reason="context_changed";
 let (case,outcome)=if live!=*ctx && !exact {conflict()}else{match resolve(tx,&o,key,now,&live,d){
    Ok(v)=>v,Err(e @ (Error::Forbidden(_)|Error::Conflict(_)|Error::BadRequest(_)|Error::NotFound))=>{
        tx.execute_batch("ROLLBACK TO semantic_apply")?;
        reason=match e{Error::Forbidden(_)=>"permission",Error::NotFound=>"unavailable",Error::BadRequest(_)=>"invalid_fields",_=>"version_conflict"};
        if exact && reason!="permission" && reason!="unavailable" {
            let retry=json!({"action":"continue","case":field(d,"case"),"project":o.body.trim(),"mode":"keep"});
            match resolve(tx,&o,key,now,&live,&retry){
                Ok(v)=>v,
                Err(Error::Conflict(_)|Error::BadRequest(_)|Error::NotFound|Error::Forbidden(_))=>{tx.execute_batch("ROLLBACK TO semantic_apply")?;conflict()},
                Err(err)=>return Err(err)
            }
        }else{conflict()}
    },Err(e)=>return Err(e)
 }};
 tx.execute_batch("RELEASE semantic_apply")?;
 if let Some(cid)=case && field(d,"action")=="continue" && document(&o.body).is_some(){
    tx.execute("INSERT OR IGNORE INTO master_material_refs VALUES(?,?)",params![o.receipt,cid])?;
 }
 let rejected=matches!(&outcome,Outcome::Reply(s) if s.starts_with("办理条件已变化"));
 let outcome=if rejected {Outcome::Reply(match reason {
   "permission"=>"当前身份没有办理权限，本次未修改。","unavailable"=>"原办件或待答问题已不可用，本次未修改。",
   "invalid_fields"=>"本次补充未通过字段校验，原办件已保留。",_=>"办件或待答内容已更新，本次未覆盖新内容。"
 }.into())}else{outcome};
 let action=match field(d,"action"){"progress"=>"progress","assist_resolve"=>"assist_resolve","attach"=>"attach","related"=>"related","multi"=>"multi","project_operation"=>"project_operation","continue"=>"continue","confirm"=>"confirm","deny"=>"deny","help"=>"help","chitchat"=>"chitchat","out_of_scope"=>"out_of_scope",_=>"clarify"};
 let proposed=match delta_field(d,"version_policy") {
    "" => match field(d,"mode"){"any"=>"any","unknown"=>"unknown","deployed"=>"deployed","specific"=>"specific","future"=>"future","fix_pending"=>"fix_pending","comparison"=>"comparison",_=>"keep"},
    v => match v{"any"=>"any","unknown"=>"unknown","deployed"=>"deployed","specific"=>"specific","future"=>"future","fix_pending"=>"fix_pending","comparison"=>"comparison",_=>"keep"},
 };
 let effective:Option<String>=tx.query_row("SELECT policy FROM master_version_intent WHERE receipt_id=?",[o.receipt],|r|r.get(0)).optional()?;
 let mode=effective.as_deref().unwrap_or(if case.is_some(){"keep"}else{proposed});
 tx.execute("INSERT INTO master_dialog_events VALUES(?,?,?,?,?,?,?)",params![o.receipt,o.thread(),case,action,mode,generation,now])?;
 let source=ctx["material_source"][0].as_i64().unwrap_or(o.receipt);
 let attachment=case.is_some() && tx.query_row("SELECT EXISTS(SELECT 1 FROM master_link_reviews WHERE receipt_id=?)",[source],|r|r.get::<_,bool>(0))?;
 let changed=attachment || matches!(outcome,Outcome::Numbered(_)) || tx.query_row("SELECT EXISTS(SELECT 1 FROM master_case_project_questions WHERE created_receipt_id=?)",[o.receipt],|r|r.get::<_,bool>(0))?;
 let task=match outcome{
    Outcome::Numbered(t)=>Some(t),
    Outcome::Reply(mut body)=>{
        if let Some(id)=case{if let Some(rest)=body.strip_prefix(&format!("受理 #{id}")){
            body=format!("受理单号：{}\n{}",public_id(tx,"case",id)?,rest.trim_start_matches([' ','，','。','的']));
        }}
        if attachment && let Some(id)=case {
            let detail=record_read(tx,source,key,id,now,d,skill,read)?;
            if source!=o.receipt {
                if tx.execute("UPDATE master_material_choices SET answered_by=?,closed=1 WHERE receipt_id=? AND closed=0",params![o.receipt,source])?!=1{return Err(Error::NotFound)}
                tx.execute("UPDATE conversation_messages SET business_state='accepted',task_id=(SELECT task_id FROM checklist_case_tasks WHERE case_id=?) WHERE id=(SELECT message_id FROM master_bot_command_receipts WHERE receipt_id=?)",params![id,source])?;
            }
            body=body.replace("尚未读取正文。",&detail);
        }
        feedback(tx,key,&body,true)?;
        if attachment {tx.query_row("SELECT task_id FROM checklist_case_tasks WHERE case_id=?",[case],|r|r.get(0)).optional()?}else{None}
    },
    Outcome::Unrelated=>{feedback(tx,key,"没有更新，请确认受理单号和补充内容。",false)?;None}
 };
 if case.is_some() && changed{
    tx.execute("UPDATE conversation_messages SET business_state='accepted',task_id=?2 WHERE id IN (SELECT message_id FROM master_conversation_inbound WHERE intake_key=?1)",params![key,task])?;
 }
 let (obs_profile,obs_rules,obs_missing,obs_soft)=if let Some(cid)=case {
    let rules=store::intake_profiles::active(tx,now)?;
    let b=store::intake_profiles::load_basis(tx,cid,&rules.rules_version)?;
    let vr=b.project_id.as_deref().map(|pid|store::intake_profiles::project_has_credentials(tx,&o.space,pid)).transpose()?.unwrap_or(false);
    let r=store::intake_profiles::evaluate_readiness(&rules,&b,vr);
    (r.profile_id,r.rules_version,serde_json::to_string(&r.missing_required)?,serde_json::to_string(&r.soft_collect_hints)?)
 } else {
    (None,ctx["intake_profiles"]["rules_version"].as_str().unwrap_or("intake-profiles-v1").to_owned(),"[]".to_owned(),"[]".to_owned())
 };
 tx.execute("INSERT INTO agent_observation_events(event_key,workspace_id,intake_key,case_id,task_id,generation,agent_id,stage,kind,event_type,input_json,output_json,context_json,reason,config_version,created_at)
 SELECT ?1,?2,?3,?4,?5,?6,'master','S1','decision','semantic_decision',json_object('receipt_id',?7,'material_receipt',?13,'schema_version',1,'operation_key',?1),json_object('action',?8,'mode',?9,'profile_id',?14,'rules_version',?15,'missing_required',json(?16),'soft_collect_hints',json(?17),'read_state',(SELECT state FROM agent_material_reads WHERE receipt_id=?13),'content_version',(SELECT version FROM agent_material_reads WHERE receipt_id=?13),'numbered',?5 IS NOT NULL AND ?8!='attach','attachment',EXISTS(SELECT 1 FROM master_link_reviews WHERE receipt_id=?13)),json_object('trace_contract','B2.v1','apply_error',?18,'proposal_action',?8,'effect_case',?4 IS NOT NULL,'effect_task',?5 IS NOT NULL,'source_is_prior',?13!=?7,'question_saved',EXISTS(SELECT 1 FROM master_material_choices WHERE receipt_id=?13),'answer_consumed',EXISTS(SELECT 1 FROM master_material_choices WHERE receipt_id=?13 AND answered_by=?7 AND closed=1),'memory',json(?12),'open_count',?10,'tool_call',(SELECT json_extract(tool_receipt,'$[5]') FROM agent_material_reads WHERE receipt_id=?13),'observed_at',(SELECT observed_at FROM agent_material_reads WHERE receipt_id=?13),'model_turn', (SELECT turn_id FROM master_dialog_runs WHERE intake_key=?3 AND generation=?6)),'原会话与办件事实已复核',version,?11 FROM agent_observation_active",params![format!("semantic:{}",o.receipt),o.space,key,case,task,generation,o.receipt,action,mode,ctx["cases"].as_array().unwrap().len(),now,ctx["coverage"].to_string(),source,obs_profile,obs_rules,obs_missing,obs_soft,rejected.then_some(reason)])?;
 tx.execute("UPDATE master_turns SET state='accepted',reason='semantic_decision' WHERE intake_key=? AND generation=?",params![key,generation])?;
 tx.execute("UPDATE master_intakes SET state='completed',updated_at=? WHERE intake_key=?",params![now,key])?;
 Ok(())
}

pub(crate) fn choice_visible(db:&Connection,receipt:i64,principal:&str,workspace:&str,now:i64)->Result<bool,Error>{
 let pending:Option<(String,String,i64)>=db.query_row("SELECT project,candidates,closed FROM master_dialog_choices WHERE receipt_id=?",[receipt],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?;
 if let Some((project,saved,closed))=pending {
    if closed!=0 || !permit(db,principal,workspace,&project)? {return Ok(false)}
    let stamps:Vec<Value>=serde_json::from_str(&saved)?;
    for s in stamps{
      let valid:bool=db.query_row("SELECT EXISTS(SELECT 1 FROM master_cases c JOIN master_public_ids u ON u.kind='case' AND u.local_id=c.id
        JOIN master_intakes i USING(intake_key) JOIN trusted_channel_intake_authority a USING(intake_key)
        JOIN master_bot_command_receipts b ON b.receipt_id=a.receipt_id JOIN conversation_messages m ON m.id=b.message_id
        JOIN conversation_segments cs ON cs.id=m.segment_id
        WHERE u.public_id=? AND i.principal_id=? AND i.workspace_id=? AND c.version=? AND i.conflicted=0
        AND m.content_state='available' AND cs.deactivated_at IS NULL AND m.recorded_at+cs.retention_seconds>?
        AND NOT EXISTS(SELECT 1 FROM checklist_case_tasks t WHERE t.case_id=c.id))",
        params![s[0].as_str(),principal,workspace,s[1].as_i64(),now],|r|r.get(0))?;
      if !valid{return Ok(false)}
    }
 }
 Ok(true)
}

// URLs remain in the retained channel message. Never copy the body into a shared plan.
fn link_ids(body:&str)->Vec<String>{
    let mut ids=Vec::new();
    for part in body.split_whitespace(){
        let prefix=part.split("://").next().unwrap_or("");
        for t in prefix.split(|c:char| !c.is_ascii_alphanumeric() && c!='-'){
            if t.len()==36 && t.bytes().enumerate().all(|(i,c)|if matches!(i,8|13|18|23){c==b'-'}else{c.is_ascii_hexdigit()}){
                let id=t.to_ascii_lowercase();
                if !ids.contains(&id){ids.push(id)}
            }
        }
    }
    ids
}
fn attach(tx:&Transaction<'_>,o:&Origin,now:i64,d:&Value)->Result<(Option<i64>,Outcome),Error>{
    let reply=|s:&str|Ok((None,Outcome::Reply(s.to_owned())));
    let Some((source,body))=material(tx,o,now)? else{return reply("请提供资料链接和受理单号。")};
    if body.is_empty(){return reply("原材料已不可用或权限已变化，未关联。")}
    if body.matches("://").count()!=1{return reply("请每次只提供一个资料链接和对应受理单号。")}
    let ids=link_ids(&body);
    let [uid]=ids.as_slice() else{
        if ids.is_empty() && source==o.receipt && visible(tx,source,now)? {
            tx.execute("UPDATE master_material_choices SET closed=1 WHERE thread_key=? AND closed=0",[o.thread()])?;
            tx.execute("INSERT INTO master_material_choices(receipt_id,thread_key) VALUES(?,?)",params![source,o.thread()])?;
            return reply("已保留本条资料引用，尚未关联或读取。请直接回复对应的受理单号（UUID）。")
        }
        return reply("请只指定一个受理单号和一个资料链接。")
    };
    if field(d,"action")!="attach" || !field(d,"case").eq_ignore_ascii_case(uid){
        return reply("本次未写入。请确认是追加参考资料，还是调整测试目标。")
    }
    let link=field(d,"link");
    if link.is_empty() || !body.split_once(link).is_some_and(|(_,rest)|rest.is_empty()||rest.starts_with(char::is_whitespace)||rest.starts_with(['。','，','；'])) || body.matches("://").count()!=1 ||
       !link.parse::<axum::http::Uri>().is_ok_and(|u|matches!(u.scheme_str(),Some("http"|"https")) && u.host().is_some() && !u.authority().is_some_and(|a|a.as_str().contains('@'))) {
        return reply("请提供一个完整的资料链接，本次未登记。")
    }
    let row:Option<(i64,String,i64,Option<i64>)>=tx.query_row("SELECT c.id,c.intake_key,a.receipt_id,t.task_id
        FROM master_public_ids p JOIN master_cases c ON c.id=p.local_id
        JOIN master_intakes i USING(intake_key) JOIN trusted_channel_intake_authority a USING(intake_key)
        LEFT JOIN checklist_case_tasks t ON t.case_id=c.id
        WHERE p.kind='case' AND p.public_id=? AND i.workspace_id=? AND i.principal_id=? AND i.app_id=?
        AND i.corp_id=? AND i.conversation_id=? AND i.conflicted=0",
        params![uid,o.space,o.user,o.app,o.corp,o.chat],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).optional()?;
    let denied="当前会话没有可追加材料的对应办件。未登记链接。";
    let Some((id,key,original,task))=row else{return reply(denied)};
    if !visible(tx,original,now)? || !visible(tx,o.receipt,now)? || !store::trusted_channel_identities::intake_authorized(tx,&key,now)? {return reply(denied)}
    let status=if let Some(task)=task{
        let Some(open)=store::shared_case_actions::material_access(tx,id,&o.user,task,now)? else{return reply(denied)};
        format!("原任务 {}。{}",public_id(tx,"task",task)?,if open{store::delegation::summary(tx,task,None,now)?}else{"仅归档，原任务未重开。".into()})
    }else{"已关联原办件。".into()};
    tx.execute("INSERT INTO master_material_refs(receipt_id,case_id) VALUES(?,?)",params![source,id])?;
    tx.execute("INSERT INTO master_link_reviews(receipt_id) VALUES(?)",[source])?;
    Ok((Some(id),Outcome::Reply(format!("受理单号：{uid}\n已登记资料链接，尚未读取正文。{status}"))))
}

pub(crate) fn read_target(tx:&Transaction<'_>,key:&str,now:i64)->Result<Option<i64>,Error>{
    let o=Origin::load(tx,key)?;
    let Some((_,body))=material(tx,&o,now)? else{return Ok(None)};
    let ids=link_ids(&body);
    let [uid]=ids.as_slice() else{return Ok(None)};
    if body.matches("://").count()!=1{return Ok(None)}
    let row:Option<(i64,String,i64,Option<i64>)>=tx.query_row("SELECT c.id,c.intake_key,a.receipt_id,t.task_id
        FROM master_public_ids p JOIN master_cases c ON c.id=p.local_id
        JOIN master_intakes i USING(intake_key) JOIN trusted_channel_intake_authority a USING(intake_key)
        LEFT JOIN checklist_case_tasks t ON t.case_id=c.id
        WHERE p.kind='case' AND p.public_id=? AND i.workspace_id=? AND i.principal_id=? AND i.app_id=?
        AND i.corp_id=? AND i.conversation_id=? AND i.conflicted=0",
        params![uid,o.space,o.user,o.app,o.corp,o.chat],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).optional()?;

    let Some((id,origin,receipt,task))=row else{return Ok(None)};
    if !visible(tx,receipt,now)? || !visible(tx,o.receipt,now)? || !store::trusted_channel_identities::intake_authorized(tx,&origin,now)? {return Ok(None)}
    if let Some(task)=task{
        if store::shared_case_actions::material_access(tx,id,&o.user,task,now)?!=Some(true){return Ok(None)}
        if !store::native_read::target_allowed(tx,task,&body)?{return Ok(None)}
    }else{return Ok(None)}
    Ok(Some(id))
}
fn record_read(tx:&Transaction<'_>,source:i64,key:&str,id:i64,now:i64,d:&Value,skill:Option<&Value>,read:Option<&Value>)->Result<String,Error>{
    let verified=match (skill,read){
        (Some(s),Some(v)) if read_target(tx,key,now)?==Some(id)=>store::native_read::material_proof(tx,key,s,v,field(d,"link"),now),
        _=>None
    };
    let (state,reply)=if let Some((ref hash,_,_))=verified{
        ("read",format!("已读取钉钉文档，内容摘要 {}，待 Leader 评估。",&hash[..12]))
    }else if read.is_some(){
        ("failed","读取失败或依据未通过核验。请检查文档访问权限。".into())
    }else if skill.is_some_and(|v|v["state"]=="unavailable"){
        ("registered","当前未取得获准的文档读取技能，未读正文。请在技能配置或授权恢复后，沿此受理单再次提交链接。".into())
    }else{("registered","尚未读取正文。".into())};
    tx.execute("INSERT INTO agent_material_reads(receipt_id,state,version,story,tool_receipt,observed_at) VALUES(?,?,?,?,?,?)",
        params![source,state,verified.as_ref().map(|x|&x.0),verified.as_ref().map(|x|&x.1),verified.as_ref().map(|x|&x.2),now])?;
    Ok(reply)
}

#[cfg(test)]
mod semantic_reference_tests {
    use super::*;

    #[test]
    fn recognizes_diverse_case_references() {
        assert_eq!(
            reference("单号：8aa4ab03-911a-427a-a9dc-4a14b0a5da42 ； 创建测试任务开始测试").as_deref(),
            Some("8aa4ab03-911a-427a-a9dc-4a14b0a5da42")
        );
        assert_eq!(
            reference("请继续办理 8AA4AB03-911A-427A-A9DC-4A14B0A5DA42 探索测试").as_deref(),
            Some("8aa4ab03-911a-427a-a9dc-4a14b0a5da42")
        );
        assert_eq!(
            reference("受理单号：8aa4ab03-911a-427a-a9dc-4a14b0a5da42").as_deref(),
            Some("8aa4ab03-911a-427a-a9dc-4a14b0a5da42")
        );
    }
}

fn apply_basis(tx:&Transaction<'_>,o:&Origin,channel:&Channel<'_>,id:i64,case_version:i64,
 rules:&store::intake_profiles::RuleSet,basis:&mut store::intake_profiles::CaseBasis,unambiguous:bool)
 ->Result<(store::intake_profiles::Readiness,Option<i64>),Error>{
 let now=channel.now;
 if unambiguous && !basis.has_url_target()
    && !basis.test_scope.as_deref().unwrap_or("").contains("://")
    && let Some(pid)=basis.project_id.as_deref()
    && let Some((source,revision,url))=store::master_case_planning::project_entry(tx,&o.user,&o.space,pid)? {
     let target=format!("{} {}",basis.target_object.as_deref().unwrap_or(""),url);
     if target.len()<=1024{
         basis.target_object=Some(target.trim().to_owned());
         if basis.credentials_env.is_none(){basis.credentials_env=Some(format!("项目环境知识源 #{source} 修订 {revision}"));}
     }
 }
 store::intake_profiles::save_basis(tx,&basis,Some(o.receipt),now)?;
 let vault_ready=basis.project_id.as_deref().map(|pid|store::intake_profiles::project_has_credentials(tx,&o.space,pid)).transpose()?.unwrap_or(false);
 let readiness=store::intake_profiles::evaluate_readiness(&rules,&basis,vault_ready);
 if !readiness.ready_to_submit || !unambiguous {return Ok((readiness,None))}
    let chosen_pid=basis.project_id.as_deref().ok_or(Error::BadRequest("missing project"))?;
    let eff_policy=readiness.effective_version_policy.as_deref().unwrap_or("any");
    if basis.target_build.is_none() {
        tx.execute("INSERT INTO master_version_intent VALUES(?,?,?,?) ON CONFLICT(case_id) DO UPDATE SET policy=excluded.policy,receipt_id=excluded.receipt_id,updated_at=excluded.updated_at",params![id,eff_policy,o.receipt,now])?;
    }
    let eff_build=basis.target_build.as_deref().unwrap_or("");
    let eff_scope=readiness.effective_scope.as_deref()
        .or(basis.target_object.as_deref())
        .unwrap_or("按原委托目标执行");

    let task=master_cases::complete_channel_case(tx,channel.principal,channel.workspace,channel.origin,
        master_cases::ChannelCaseProject{id,version:case_version,project:chosen_pid,build:eff_build,scope:eff_scope},
        channel.operation,channel.receipt,channel.now)?;
 Ok((readiness,Some(task)))
}

// A declaration at the head of a new request is distinct from mentions in the target.
fn initial_project_token(text:&str)->Option<&str>{
 let text=text.trim();
 let text=text.strip_prefix("/test ").unwrap_or(text).trim_start();
 let rest=text.strip_prefix("项目")?.trim_start();
 let rest=rest.strip_prefix("ID").or_else(||rest.strip_prefix("id")).filter(|s|s.starts_with([' ',':','：','='])).unwrap_or(rest);
 let (id,target)=rest.trim_start_matches([' ',':','：','=']).split_once(['，',',','；',';',' ','。','\n'])?;
 if id.is_empty() || target.trim().is_empty() || target.trim_start().starts_with(['或','和','、','/']) || target.contains("项目 ID") {return None}
 Some(id)
}
pub(crate) fn initial_project(tx:&Transaction<'_>,key:&str,id:i64,title:&str,now:i64)->Result<(),Error>{
 let Some(token)=initial_project_token(title) else{return Ok(())};
 let o=Origin::load(tx,key)?;
 let available=projects(tx,&o.user,&o.space)?;
 if !available.iter().any(|p|p.id==token) || available.iter().any(|p|p.id!=token && title.split(|c:char|!c.is_ascii_alphanumeric() && !matches!(c,'-'|'_'|'.')).any(|v|v==p.id)) {return Ok(())}
 let rules=store::intake_profiles::active(tx,now)?;
 let mut basis=store::intake_profiles::load_basis(tx,id,&rules.rules_version)?;
 basis.project_id=Some(token.to_owned());
 basis.profile_id=store::intake_profiles::infer_explicit_profile_from_text(title).filter(|pid|rules.profile(pid).is_some());
 let version=tx.query_row("SELECT version FROM master_cases WHERE id=?",[id],|r|r.get(0))?;
 let (ready,task)=apply_basis(tx,&o,&o.channel(key,now),id,version,&rules,&mut basis,true)?;
 if task.is_none(){
   tx.execute("INSERT INTO master_case_project_questions VALUES(?1,1,?2,'[]',?3,NULL,NULL,?4,0,NULL)",params![id,version,token,o.receipt])?;
 }
 let _=ready;
 Ok(())
}
#[test]
fn initial_project_boundaries(){
 assert_eq!(initial_project_token("/test 项目 demo-123，请探索"),Some("demo-123"));
 assert_eq!(initial_project_token("项目 ID：demo-a 核对结果"),Some("demo-a"));
 assert_eq!(initial_project_token("不要使用项目 demo-a，请探索"),None);
 assert_eq!(initial_project_token("项目 demo-a 或 demo-b"),None);
}

fn document(body:&str)->Option<String>{
 let mut docs=body.split("https://alidocs.dingtalk.com/i/nodes/").skip(1)
   .map(|s|s.split(|c:char| c.is_whitespace()||matches!(c,'?'|'#'|'；'|'。'|'，'|';'|','|')'|'）')).next().unwrap_or(""));
 let id=docs.next()?;
 if docs.next().is_some() || id.is_empty() || id.len()>128 || !id.bytes().all(|b|b.is_ascii_alphanumeric()||b==b'_'||b==b'-'){return None}
 Some(id.into())
}
pub(crate) fn continuation_doc(tx:&Transaction<'_>,task:i64,now:i64)->Result<Option<Value>,Error>{
 let mut stmt=tx.prepare("SELECT d.receipt_id,d.case_id,a.intake_key,c.intake_key FROM master_dialog_events d
 JOIN trusted_channel_intake_authority a USING(receipt_id) JOIN master_cases c ON c.id=d.case_id
 JOIN checklist_case_tasks t ON t.case_id=c.id WHERE t.task_id=? AND d.decision='continue' ORDER BY d.receipt_id DESC")?;
 let mut rows=stmt.query([task])?;
 let mut found=None;
 while let Some(row)=rows.next()?{
  let (rid,cid,k,orig):(i64,i64,String,String)=(row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?);
  if !store::trusted_channel_identities::history_visible(tx,&k,now)? ||
    !tx.query_row("SELECT EXISTS(SELECT 1 FROM dingtalk_integration_receipts WHERE id=? AND conflicted_at_ms IS NULL)",[rid],|r|r.get::<_,bool>(0))? {continue}
  let o=Origin::load(tx,&k)?;
  let Some(node)=document(&o.body) else{continue};
  let owner=Origin::load(tx,&orig)?;
  if o.thread()!=owner.thread() || !store::trusted_channel_identities::history_visible(tx,&orig,now)? ||
     !store::shared_case_actions::material_history_visible(tx,cid,&o.user,task,now)?{continue}
  if found.is_some(){return Ok(None)}
  found=Some(json!({"node":node,"receipt":rid,"case":cid,"space":o.space,"principal":o.user,"task":task}));
 }
 Ok(found)
}
#[cfg(test)]
#[test]
fn separate_document_from_target(){
 assert_eq!(document("资料 https://alidocs.dingtalk.com/i/nodes/ExampleID?utm_scene=share ；https://example.org").as_deref(),Some("ExampleID"));
 assert!(document("https://alidocs.dingtalk.com/i/nodes/a/../b").is_none());
}
