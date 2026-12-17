use super::{Error, Store, checklist_admin, knowledge_sources, workspace_auth};
use crate::{SharedStore, stored, workbench_api::account};
use ring::{
    rand::{SecureRandom, SystemRandom},
    signature::{ED25519, UnparsedPublicKey},
};
use rusqlite::{OptionalExtension, params};
use serde_json::{Value as V, json};
use sha2::{Digest, Sha256};

const INVALID: Error = Error::BadRequest("invalid source request");
const FAILED: Error = Error::Unavailable("source read unavailable");
#[derive(Clone, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    action: String,
    case_id: i64,
    case_version: i64,
    source_id: i64,
    source_revision: i64,
    item_id: String,
}
#[derive(PartialEq, Clone)]
struct Target {
    kind: String,
    handle: String,
    port: u16,
    key: Vec<u8>,
    commit: Option<String>,
    repo: i64,
    rev: i64,
    project: String,
    holder: String,
    task: Option<i64>,
    answer: Option<i64>,
}

#[derive(Clone)]
enum Caller { Session(String), Owner(String) }

fn resolve(db: &Store, caller: &Caller, space: &str, r: &Request, now: i64) -> Result<Target, Error> {

    let t=db.db.query_row("SELECT kind,handle,port,public_key,active_commit,repository_id,repository_revision,project,principal_id,task_id,
 (SELECT max(d.receipt) FROM checklist_dialog d WHERE d.case_id=t.case_id AND d.case_version=t.case_version
  AND d.project=t.project AND d.kind IN ('answer','firmware'))
 FROM checklist_read_targets t WHERE workspace=? AND case_id=? AND case_version=? AND source_id=? AND source_revision=? AND field_id=? ORDER BY handle LIMIT 1",
 params![space,r.case_id,r.case_version,r.source_id,r.source_revision,r.item_id],|q|Ok(Target{kind:q.get(0)?,handle:q.get(1)?,port:q.get(2)?,key:q.get(3)?,commit:q.get(4)?,repo:q.get(5)?,rev:q.get(6)?,project:q.get(7)?,holder:q.get(8)?,task:q.get(9)?,answer:q.get(10)?})).optional()?.ok_or(Error::NotFound)?;
    let p = (!t.project.is_empty()).then_some(t.project.as_str());
    let allowed = match caller {
        Caller::Session(token) => {
            let actor = account(db, token, now)?;
            actor.superadministrator || t.holder == actor.principal_id
        }
        Caller::Owner(id) => t.holder == *id,
    };
    if !allowed {
        return Err(Error::NotFound);
    }
    if let Some(project) = p {
        super::projects::project_allowed(&db.db, &t.holder, false, space, project)?
    }
    knowledge_sources::permit(&db.db, &t.holder, space, p, false)?;
    workspace_auth::require_workspace_permission(
        &db.db,
        &t.holder,
        "task.create",
        space,
        None,
        "workspace",
        space,
    )?;
    if let Some(task) = t.task {
        workspace_auth::require_workspace_permission(
            &db.db,
            &t.holder,
            "task.read",
            space,
            p,
            "task",
            &task.to_string(),
        )?;
    }
    if db.db.prepare("SELECT 1 FROM master_cases c JOIN master_conversation_inbound b ON c.intake_key=b.intake_key JOIN conversation_messages m ON m.id=b.message_id JOIN conversation_segments g ON g.id=m.segment_id WHERE c.id=? AND (m.content_state<>'available' OR g.body_allowed=0 OR m.recorded_at+g.retention_seconds<=?)")?.exists(params![r.case_id,now])?{return Err(Error::NotFound)}
    let state = checklist_admin::read(&db.db, space, p)?;
    if !state["sources"].as_array().into_iter().flatten().any(|v| {
        v["source_id"] == r.source_id
            && v["source_revision"] == r.source_revision
            && v["available"] == true
    }) {
        return Err(Error::NotFound);
    }
    Ok(t)
}

// A connector speaks a signed, read-only loopback protocol. MCP is invoked
// through the registered gateway. A Git reader uses the active synced commit.
async fn invoke(t: &Target, r: &Request) -> Result<(String, Option<String>, String), Error> {
    let mut salt = [0u8; 32];
    SystemRandom::new().fill(&mut salt).map_err(|_| FAILED)?;
    let nonce = format!("{:x}", Sha256::digest(salt));
    let mut args = json!({"nonce":nonce,"handle":t.handle,"case_id":r.case_id,"case_version":r.case_version,"source_id":r.source_id,"source_revision":r.source_revision,"field":r.item_id,"object":"target"});
    if t.kind == "git" {
        args["repository"] = json!(t.repo);
        args["revision"] = json!(t.rev);
        args["commit"] = json!(t.commit);
    }
    let request = if t.kind == "mcp" {
        json!({"jsonrpc":"2.0","id":nonce,"method":"tools/call","params":{"name":"checklist_read","arguments":args}})
    } else {
        args
    };
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .timeout(std::time::Duration::from_secs(3))
        .build()
        .map_err(|_| FAILED)?;
    let mut res = client
        .post(format!("http://127.0.0.1:{}/v1/{}/read", t.port, t.kind))
        .json(&request)
        .send()
        .await
        .map_err(|_| FAILED)?;
    if res.status().as_u16() != 200 {
        return Err(FAILED);
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = res.chunk().await.map_err(|_| FAILED)? {
        if bytes.len() + chunk.len() > 8192 {
            return Err(FAILED);
        }
        bytes.extend_from_slice(&chunk);
    }
    let env: V = serde_json::from_slice(&bytes).map_err(|_| FAILED)?;
    let proof = if t.kind == "mcp" {
        if env["id"] != nonce || env["jsonrpc"] != "2.0" || env["result"]["isError"] == true {
            return Err(FAILED);
        }
        &env["result"]["structuredContent"]
    } else {
        &env
    };
    let payload = proof["payload"].as_str().ok_or(FAILED)?;
    let sig: Vec<u8> = serde_json::from_value(proof["signature"].clone()).map_err(|_| FAILED)?;
    UnparsedPublicKey::new(&ED25519, &t.key)
        .verify(payload.as_bytes(), &sig)
        .map_err(|_| FAILED)?;
    let doc: V = serde_json::from_str(payload).map_err(|_| FAILED)?;
    if doc["request"] != request {
        return Err(FAILED);
    }
    let mut value = None;
    let status = match doc["status"].as_str() {
        Some(s @ ("candidate" | "applicable")) => {
            value = Some(
                doc["value"]
                    .as_str()
                    .filter(|v| {
                        !v.trim().is_empty() && v.len() <= 1024 && !v.contains(char::is_control)
                    })
                    .ok_or(FAILED)?
                    .to_owned(),
            );
            s
        }
        Some("empty") => "empty",
        _ => return Err(FAILED),
    };
    let revision = doc["record"]
        .as_str()
        .filter(|s| {
            !s.is_empty()
                && s.len() <= 96
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        })
        .ok_or(FAILED)?;
    let record = format!(
        "{}:{}:{}",
        t.kind,
        t.commit.as_deref().unwrap_or("read"),
        revision
    );
    Ok((status.to_owned(), value, record))
}

pub(crate) async fn fetch(
    store: SharedStore,
    token: String,
    space: String,
    body: V,
) -> Result<V, Error> {
    if body["action"]=="collect" {
        let gap:Gaps=serde_json::from_value(body).map_err(|_|INVALID)?;
        if gap.action!="collect" || gap.item_ids.is_empty() || gap.item_ids.len()>64 {return Err(INVALID)}
        let (tok,w)=(token.clone(),space.clone());
        let requests=stored(store.clone(),move |db,now|{
            let actor=account(db,&tok,now)?;
            matching(db,&Caller::Session(tok),&actor.principal_id,actor.superadministrator,&w,&gap,now)
        }).await?;
        let mut results=Vec::new();
        for req in requests{
            let field=req.item_id.clone();
            let id=req.source_id;
            let mut row=read(store.clone(),Caller::Session(token.clone()),space.clone(),req).await?;
            row["field_id"]=json!(field);
            row["source_id"]=json!(id);
            results.push(row);
        }
        return Ok(json!({"results":results}))
    }
    let r: Request = serde_json::from_value(body).map_err(|_| INVALID)?;
    if r.action != "read_source" {
        return Err(INVALID);
    }
    read(store, Caller::Session(token), space, r).await
}
async fn read(store:SharedStore,token:Caller,space:String,r:Request)->Result<V,Error>{
    let (tok, w, req) = (token.clone(), space.clone(), r.clone());
    let target = stored(store.clone(), move |db, now| {
        if matches!(&tok,Caller::Owner(_)) && db.db.prepare("SELECT 1 FROM checklist_results
            WHERE case_id=? AND case_version=? AND source_id=? AND source_revision=? AND field_id=?
            AND object_key='target' AND result<>'error'")?.exists(params![req.case_id,req.case_version,
                req.source_id,req.source_revision,req.item_id])? {
            return Err(Error::Conflict("already collected"));
        }
        resolve(db, &tok, &w, &req, now)
    })
    .await?;
    let result = invoke(&target, &r).await;
    stored(store,move|db,now|{
 if resolve(db,&token,&space,&r,now)?!=target{return Err(Error::Conflict("source changed"))}
 let (status,value,record)=result.unwrap_or_else(|_|("error".to_owned(),None,format!("{}:unavailable",target.kind)));
 let inserted=db.db.execute("INSERT INTO checklist_results(case_id,case_version,source_id,source_revision,field_id,object_key,record_ref,value,result) VALUES(?,?,?,?,?,'target',?,?,?) ON CONFLICT DO NOTHING",
 params![r.case_id,r.case_version,r.source_id,r.source_revision,r.item_id,record,value,status])?;
 if inserted==0 && !db.db.prepare("SELECT 1 FROM checklist_results WHERE case_id=? AND case_version=? AND source_id=? AND source_revision=? AND field_id=? AND object_key='target' AND record_ref=? AND value IS ? AND result=?")?.exists(params![r.case_id,r.case_version,r.source_id,r.source_revision,r.item_id,record,value,status])? {return Err(Error::Conflict("source result changed"))}
 Ok(json!({"status":status,"record":record,"replayed":inserted==0}))
 }).await
}
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Gaps { action:String, case_id:i64, case_version:i64, item_ids:Vec<String> }

fn matching(db:&Store,caller:&Caller,user:&str,admin:bool,w:&str,gap:&Gaps,now:i64)->Result<Vec<Request>,Error>{
    let query=serde_json::from_value(json!({"case_id":gap.case_id})).map_err(|_|INVALID)?;
    let data=db.checklist_for(user,admin,w,query,None,now)?;
    let case=&data["cases"][0];
    if case["case_id"]!=gap.case_id || case["version"]!=gap.case_version{return Err(Error::NotFound)}
    let mut reads=Vec::new();
    for item in case["items"].as_array().into_iter().flatten(){
        let Some(field)=item["field_id"].as_str() else {continue};
        if (!gap.item_ids.is_empty() && !gap.item_ids.iter().any(|k| k==field)) || item["tracked"]!=true {continue}
        // Cross-check the requested build once against release records.
        if item["status"]!="待获取" && !(field=="I057" && item["status"]=="已获取"){continue}
        for src in item["sources"].as_array().into_iter().flatten(){
            if src["results"].as_array().is_some_and(|v|v.iter().any(|r|r["status"]!="error")){continue}
            let r=Request{action:"read_source".into(),case_id:gap.case_id,case_version:gap.case_version,
                source_id:src["source_id"].as_i64().ok_or(INVALID)?,source_revision:src["revision"].as_i64().ok_or(INVALID)?,item_id:field.to_owned()};
            if resolve(db,caller,w,&r,now).is_ok(){reads.push(r)}
        }
    }
    Ok(reads)

}

pub(super) static WAKE: tokio::sync::Notify = tokio::sync::Notify::const_new();
pub(crate) fn watermark(store:&Store)->rusqlite::Result<i64>{
    store.db.query_row("SELECT coalesce(max(event_id),0) FROM checklist_instances",[],|r|r.get(0))
}

// No rescan of historical cases at startup, no network call inside a transaction.
// An explicit gap recheck uses the same matching and delivery checks.
pub(crate) async fn watch(store:SharedStore,mut cursor:i64){
    loop {
        WAKE.notified().await;
        loop {
            let next=stored(store.clone(),move|db,_|{
                let row=db.db.query_row("SELECT f.event_id,f.workspace,f.case_id,f.case_version,i.principal_id
                    FROM checklist_instances f JOIN master_cases c ON c.id=f.case_id AND c.version=f.case_version
                    JOIN master_intakes i ON i.intake_key=c.intake_key AND i.workspace_id=f.workspace
                    WHERE f.event_id>?
                    ORDER BY f.event_id LIMIT 1",[cursor],|r|Ok((r.get::<_,i64>(0)?,r.get::<_,String>(1)?,
                    r.get::<_,i64>(2)?,r.get::<_,i64>(3)?,r.get::<_,String>(4)?))).optional()?;
                Ok(row)
            }).await;
            let Ok(Some((event,space,case_id,case_version,holder)))=next else {break};
            cursor=event;
            let gap=Gaps{action:"collect".into(),case_id,case_version,item_ids:vec![]};
            let w=space.clone();
            let principal=holder.clone();
            let caller=Caller::Owner(holder.clone());
            let Ok(batch)=stored(store.clone(),move|db,now|{
                if !db.db.prepare("SELECT 1 FROM checklist_read_targets WHERE workspace=? AND case_id=? AND case_version=?")?
                    .exists(params![w,case_id,case_version])? { return Ok(Vec::new()) }
                matching(db,&caller,&principal,false,&w,&gap,now)
            }).await else {continue};
            for req in batch {
                let _=read(store.clone(),Caller::Owner(holder.clone()),space.clone(),req).await;
            }
        }
    }
}
