use rusqlite::{Connection,params};
use serde_json::{Value,json};
use super::{Error,digest};
use std::{fs,path::PathBuf};
fn policy()->Option<(PathBuf,Value)>{
    let file=PathBuf::from(std::env::var_os("SPECUS_NATIVE_POLICY")?);
    let config=serde_json::from_slice(&fs::read(&file).ok()?).ok()?;
    Some((file,config))
}
fn active(v:&Value,now:i64)->bool{
    match (v.get("enabled"),v.get("expires")){
        (Some(Value::Bool(true)),None)=>true,
        (None,Some(until))=>until.as_i64().is_some_and(|end|now<end),
        _=>false,
    }
}

pub(super) fn matches(actor:&str,space:&str,objective:&str,new:bool,now:i64)->bool{
    if std::env::var_os("SPECUS_NATIVE_POLICY").is_none(){return true}
    policy().is_some_and(|(_,v)|new && v["principal"]==actor && v["workspace"]==space &&
        active(&v,now) && v["doc"].as_str().is_some_and(|id|
        objective.contains(&format!("https://alidocs.dingtalk.com/i/nodes/{id}"))))
}
pub(super) fn save(db:&Connection,case:i64,generation:i64,s:&Value,read:&Value,plan:Option<(i64,&str)>,now:i64)->Result<(),Error>{
    let (file,v)=policy().ok_or(Error::NotFound)?;
    let (key,actor,space):(String,String,String)=db.query_row("SELECT i.intake_key,i.principal_id,i.workspace_id FROM master_cases c JOIN master_intakes i USING(intake_key) WHERE c.id=?",[case],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?;
    let (role,tool,obj)=if plan.is_some(){("test-leader","read_tapd_story",&v["story"])}else{("master","read_dingtalk_document",&v["doc"])};
    let text=|k:&str|read[k].as_str().filter(|x|!x.is_empty()).ok_or(Error::NotFound);
    let proof=text("proof")?;
    if proof.len()!=64 || !proof.bytes().all(|c|c.is_ascii_hexdigit()) || !active(&v,now) ||
        v["principal"]!=actor || v["workspace"]!=space || read["manifest"]!=s["manifest_id"] || s["role_id"]!=role ||
        read["linked"]!=v["story"] || read["object"]!=*obj || read["nonce_checked"]!=true || read["tool"]!=tool ||
        (plan.is_some() && s["project_id"]!=v["project"]) ||
        !super::role_skills::allowed(db,&space,s["project_id"].as_str(),s){return Err(Error::NotFound)}
    let bytes=fs::read(file.with_file_name("proofs").join(proof)).map_err(|_|Error::NotFound)?;
    if digest(&bytes)!=proof || serde_json::from_slice::<Value>(&bytes)?!=json!([tool,obj,s["manifest_id"],read["thread"],read["turn"],read["call"],read["body_digest"],read["started"],read["finished"]]){return Err(Error::NotFound)}
    let ms=|k:&str|text(k)?.parse::<i64>().map(|x|x/1000000).map_err(|_|Error::NotFound);
    db.execute("INSERT INTO native_skill_reads(case_id,linked_story,role,generation,intake_key,work_id,proposal_digest,manifest,source_id,source_revision,commit_id,tool,object_digest,result_digest,thread_id,turn_id,call_id,started_ms,finished_ms) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
        params![case,text("linked")?,role,generation,plan.is_none().then_some(key),plan.map(|t|t.0),plan.map(|t|t.1),text("manifest")?,s["source_id"].as_i64(),s["source_revision"].as_i64(),s["commit_sha"].as_str(),tool,digest(text("object")?.as_bytes()),text("body_digest")?,text("thread")?,text("turn")?,text("call")?,ms("started")?,ms("finished")?])?;
    Ok(())
}

pub(super) fn eligible(node:&str,m:&Value)->bool{
    // A native tool restriction applies only to work that uses that tool.
    if !m["linked_story"].is_string(){return true}
    let Some((_,v))=policy() else{return false};
    crate::unix_seconds().is_ok_and(|now|active(&v,now)) && v["planner"]==node &&
        m["project_id"]==v["project"] && m["workspace_id"]==v["workspace"] &&
        m["linked_story"]==v["story"] && m["role_skill"]["manifest_id"].is_string()
}

#[cfg(test)]
mod authorization_tests {
    use super::*;
    #[test]
    fn ongoing_and_legacy_permissions_are_distinct(){
        for t in [1,1801,172800,31536000] {
            assert!(active(&json!({"enabled":true}),t));
            assert!(!active(&json!({"enabled":false}),t));
            assert!(!active(&json!({}),t));
        }
        assert!(active(&json!({"expires":9}),8));
        assert!(!active(&json!({"expires":9}),9));
        assert!(!active(&json!({"expires":0,"enabled":true}),10));
    }
}

pub(super) fn target_allowed(db:&Connection,task:i64,body:&str)->Result<bool,Error>{
    let Some((_,p))=policy() else{return Ok(false)};
    let Some(doc)=p["doc"].as_str() else{return Ok(false)};
    let url=format!("https://alidocs.dingtalk.com/i/nodes/{doc}");
    if !body.split_once(&url).is_some_and(|(_,tail)|tail.is_empty()||tail.starts_with(char::is_whitespace)){return Ok(false)}
    Ok(db.query_row("SELECT EXISTS(SELECT 1 FROM task_scopes WHERE task_id=? AND workspace_id=? AND delivery_project_id=?)",
        params![task,p["workspace"].as_str(),p["project"].as_str()],|r|r.get(0))?)
}
pub(super) fn material_proof(db:&Connection,key:&str,s:&Value,v:&Value,url:&str,now:i64)->Option<(String,String,String)>{
    let (path,p)=policy()?;
    let doc=p["doc"].as_str()?;
    let story=p["story"].as_str()?;
    let hash=v["body_digest"].as_str()?;
    let good=|h:&str|h.len()==64 && h.bytes().all(|b|b.is_ascii_hexdigit());
    let proof=v["proof"].as_str()?;
    if !good(hash)||!good(proof)||!active(&p,now)||url!=format!("https://alidocs.dingtalk.com/i/nodes/{doc}")
        || v["nonce_checked"]!=true||v["tool"]!="read_dingtalk_document"||v["object"]!=doc||v["linked"]!=story
        ||s["role_id"]!="master"||v["manifest"]!=s["manifest_id"]||!super::role_skills::allowed(db,p["workspace"].as_str()?,None,s)
        ||!p["digests"].as_array()?.contains(&s["content_sha256"]) {return None}
    let granted:bool=db.query_row("SELECT EXISTS(SELECT 1 FROM master_dialog_runs r JOIN master_intakes i USING(intake_key,generation)
        WHERE i.intake_key=? AND i.principal_id=? AND i.workspace_id=? AND i.conflicted=0 AND r.thread_id=? AND r.turn_id=?)",
        params![key,p["principal"].as_str()?,p["workspace"].as_str()?,v["thread"].as_str()?,v["turn"].as_str()?],|r|r.get(0)).ok()?;
    let bytes=fs::read(path.with_file_name("proofs").join(proof)).ok()?;
    if !granted || digest(&bytes)!=proof || serde_json::from_slice::<Value>(&bytes).ok()?!=json!([v["tool"],doc,s["manifest_id"],v["thread"],v["turn"],v["call"],hash,v["started"],v["finished"]]){return None}
    Some((hash.into(),story.into(),String::from_utf8(bytes).ok()?))
}
