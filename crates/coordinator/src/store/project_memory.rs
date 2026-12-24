use super::{Store,master_project_planning::{accepted_manifest,PlanningLane},workspace_auth::require_workspace_permission};
use crate::{evidence::digest,model::Error,runner_auth::RunnerBinding};
use rusqlite::{params,OptionalExtension};
use serde_json::{Value,json};
use crate::hindsight::{Plan,Ranking};
impl Store {
 pub(crate) fn project_memory(&mut self,b:&RunnerBinding,v:Value,now:i64,prepare:Option<&mut Option<Plan>>,ranked:Option<(Plan,Ranking)>,external:Option<(String,super::project_index::Hits)>)->Result<Value,Error>{
    self.require_runner_valid(b,now)?;
    let deny=||Error::Forbidden("memory scope unavailable");
    let w=v["work"].as_i64().ok_or_else(deny)?;
    let g=v["generation"].as_i64().ok_or_else(deny)?;
    let a=v["attempt"].as_i64().unwrap_or(0);
    if a!=0 {self.authorize_runner_attempt(a,b)?;}
    let db=self.db.transaction()?;
    if a!=0 {
        if !db.query_row("SELECT EXISTS(SELECT 1 FROM attempts a JOIN master_case_activity_workers x ON x.task_id=a.task_id WHERE x.work_id=?1 AND a.id=?2 AND a.status='running' AND a.generation=?3 AND a.lease_expires_at>?4 AND a.role_id='test-worker' AND a.runner_id=?5)",params![w,a,g,now,b.runner_id()],|r|r.get::<_,bool>(0))?{return Err(deny())}
    }else{
        accepted_manifest(&db,b,w,g,v["digest"].as_str().ok_or_else(deny)?,PlanningLane::Project,now)?;
    }
    let (ws,p,actor,task):(String,String,String,i64)=db.query_row("SELECT ws,project,actor,task FROM memory_scope WHERE work=?",[w],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).map_err(|_|deny())?;
    let can=|id:i64|require_workspace_permission(&db,&actor,"task.read",&ws,Some(&p),"task",&id.to_string());
    can(task)?;
    // Optional local experiment policy only restricts access. Pin at the first
    // request of the assignment; current permissions and withdrawals remain live.
    let raw:Option<String>=db.query_row("SELECT payload FROM memory_events WHERE work=? AND action='policy' ORDER BY id LIMIT 1",[w],|r|r.get(0)).optional()?;
    let policy:Value=if let Some(raw)=raw{serde_json::from_str(&raw)?}else{
        let cfg=std::env::current_exe().ok().map(|p|p.with_file_name("project-memory.json"))
          .and_then(|p|std::fs::read(p).ok()).and_then(|x|serde_json::from_slice::<Value>(&x).ok())
          .filter(|x|x["workspace"]==ws && x["project"]==p);
        let value=json!({"enabled":cfg.as_ref().is_none_or(|x|x["enabled"]!=false),
            "as_of":cfg.as_ref().and_then(|x|x["as_of"].as_i64()).map(|n|n.min(now))});
        db.execute("INSERT OR IGNORE INTO memory_events(work,gen,attempt,node,action,snapshot,payload,at) VALUES(?,?,?,?,'policy','policy',?,?)",params![w,g,a,b.runner_id(),value.to_string(),now])?;
        value
    };
    if policy["enabled"]==false {
        db.commit()?;
        return Ok(json!({"disabled":true,"references":[]}))
    }
    let horizon=policy["as_of"].as_i64().unwrap_or(now).min(now);
    let mut entries=history(&db,&ws,&p,&actor,task,horizon)?;
    // A proposed revision can be surfaced only through an exact, visible,
    // reviewed call. Keep the link separate from the old statement.
    let mut links=std::collections::HashMap::<String,Vec<Value>>::new();
    {
        let mut st=db.prepare("SELECT DISTINCT json_extract(e.payload,'$.id'),m.attempt,json_extract(e.payload,'$.current_call') FROM memory_events e JOIN memory_versions m ON m.work=e.work AND m.attempt=json_extract(e.payload,'$.current_attempt') JOIN memory_scope s ON s.work=m.work WHERE e.action='correct' AND m.withdrawn IS NULL AND s.ws=? AND s.project=? AND s.actor=? AND e.at<=? ORDER BY m.created DESC,m.attempt DESC")?;
        for row in st.query_map(params![ws,p,actor,horizon],|r|Ok((r.get::<_,String>(0)?,r.get::<_,i64>(1)?,r.get::<_,i64>(2)?)))?{
            let (id,a,c)=row?;
            let mut hits=entries.iter().filter(|(e,x)|e["attempt"]==a && e["call"]==c && matches!(x["status"].as_str(),Some("met"|"defect")));
            // Expose all same-call findings as separate possible references, never guess which one wins.
            for (meta,_) in hits.by_ref(){
                links.entry(id.clone()).or_default().push(meta.clone());
            }
        }
        for (e,_) in &mut entries{
            if let Some(xs)=links.get(e["id"].as_str().unwrap_or_default()){e["later_observations"]=json!(xs);}
        }
    }
    let refs=entries.iter().map(|x|&x.0).collect::<Vec<_>>();
    let snapshot=digest(json!([ws,p,task,w,g,a,refs]).to_string().as_bytes());
    let action=v["action"].as_str().ok_or_else(deny)?;
    let mut result=json!({"snapshot":snapshot});
    let payload=match action {
        "sync"=>{result["references"]=json!(refs);
            // Only repeat evidence the same instance has explicitly opened under this still valid snapshot.
            let mut seen=Vec::new();
            let mut st=db.prepare("SELECT json_extract(payload,'$.id'),group_concat(DISTINCT action) FROM memory_events WHERE work=? AND gen=? AND attempt=? AND node=? AND snapshot=? AND action IN ('read','adopt','reject','correct') GROUP BY json_extract(payload,'$.id') ORDER BY max(id) DESC LIMIT 8")?;
            for row in st.query_map(params![w,g,a,b.runner_id(),snapshot],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?)))?{
                let (id,actions)=row?;
                if let Some((meta,check))=entries.iter().find(|(e,_)|e["id"]==id){
                    seen.push(json!({"ref":meta,"key":check["key"],"fact":check["fact"],"actions":actions}));
                }
            }
            result["opened"]=json!(seen);json!(refs)},
        "ack" if v["snapshot"]==snapshot=>Value::Null,
        "query"|"read"|"adopt"|"reject"|"correct"=>{
            let short=|k:&str|v[k].as_str().filter(|x|!x.trim().is_empty() && x.chars().count()<=240 && !x.contains("://") && !x.contains('@')).ok_or_else(deny);
            let mut record=json!({"thread":short("thread")?,"turn":short("turn")?,"call":short("call")?});
            if action=="query" {
                let query=short("query")?;
                let plan=if prepare.is_some() || ranked.is_some(){
                    Plan::memory(&ws,&p,&actor,&snapshot,query,&entries)
                }else{None};
                if let Some(out)=prepare{
                    *out=plan;
                    // Private preparation result only. No caller-supplied field can enable it.
                    let prepared=if live_index_allowed(&policy,query){
                        let docs=super::project_index::catalog(&db,&ws,&p,&actor).unwrap_or_default();
                        let (stamp,allowed)=index_permits(&snapshot,&entries,&docs);
                        json!({"index_snapshot":stamp,"permitted":allowed})
                    }else{Value::Null};
                    db.commit()?;
                    return Ok(prepared)
                }
                let index=rusqlite::Connection::open_in_memory()?;
                index.execute_batch("CREATE VIRTUAL TABLE docs USING fts5(body)")?;
                // Titles contribute search terms only, never returned or copied to the durable index.
                let mut subject=db.prepare("SELECT c.title FROM master_case_main_tasks t JOIN master_cases c ON c.id=t.case_id WHERE t.task_id=?")?;
                for (i,(meta,c)) in entries.iter().enumerate(){
                    let title=subject.query_row([meta["task"].as_i64().ok_or_else(deny)?],|row|row.get::<_,String>(0)).unwrap_or_default();
                    index.execute("INSERT INTO docs(rowid,body) VALUES(?,?)",params![i as i64+1,terms(&format!("{} {} {}",title,c["key"],c["fact"])).join(" ")])?;
                }
                let expr=terms(query).into_iter().take(48).map(|x|format!("\"{x}\"")).collect::<Vec<_>>().join(" OR ");
                if expr.is_empty(){return Err(deny())}
                let mut stmt=index.prepare("SELECT rowid FROM docs WHERE docs MATCH ? ORDER BY rank,rowid LIMIT 24")?;
                let mut hits=Vec::new();
                for i in stmt.query_map([expr],|row|row.get::<_,usize>(0))?{
                    let (meta,c)=&entries[i?-1];
                    hits.push(json!({"reference":meta,"subject":c["key"]}));
                }
                if let Some((before,ranking))=ranked && plan.is_some_and(|p|p.matches(&before)){
                    record["provider"]=ranking.audit;
                    // Only original locally authorized references are eligible. Preserve
                    // the native best match and make room for counter-evidence below.
                    let mut pos=hits.len().min(1);
                    for id in ranking.hits.iter().take(5){
                        if let Some(i)=hits.iter().position(|h| h["reference"]["id"]==*id){
                            if i<pos{continue}
                            hits.remove(i);
                        }
                        if let Some((meta,c))=entries.iter().find(|(meta,_)|meta["id"]==*id){
                            hits.insert(pos,json!({"reference":meta,"subject":c["key"]}));
                            pos+=1;
                        }
                    }
                }
                if let Some((stamp,ext))=external.filter(|(_,e)|e.scope(&ws,&p,&actor))
                    && live_index_allowed(&policy,query)
                    && let Ok(docs)=super::project_index::catalog(&db,&ws,&p,&actor)
                    && let (current,allowed)=index_permits(&snapshot,&entries,&docs)
                    && stamp==current {
                    let ids=authorized_groups(&ext.groups,&allowed);
                    let mut pos=hits.len().min(1);
                    for id in &ids{
                        if let Some((meta,c))=entries.iter().find(|(m,_)|m["id"]==*id){
                            if let Some(i)=hits.iter().position(|h|h["reference"]["id"]==*id){
                                if i<pos{continue} hits.remove(i);
                            }
                            hits.insert(pos,json!({"reference":meta,"subject":c["key"],"via":"hindsight"}));pos+=1;
                        }
                    }
                    let knowledge=ext.knowledge.iter().filter(|id|docs.contains_key(*id)).take(6).collect::<Vec<_>>();
                    result["project_knowledge"]=json!(knowledge.iter().map(|id|&docs[*id]).collect::<Vec<_>>());
                    record["external"]=json!({"memory":ids,"knowledge":knowledge,"status":ext.status});
                }
                // Reserve one slot for a relevant contested source, without
                // excluding the top ranked match or disclosing other scopes.
                if let Some(pos)=hits.iter().position(|h|h["reference"]["later_observations"].is_array()) && pos>=6 {hits.swap(5,pos)}
                hits.truncate(6);
                record["query_digest"]=json!(digest(query.as_bytes()));
                record["hits"]=json!(hits.iter().map(|x|&x["reference"]["id"]).collect::<Vec<_>>());
                result["hits"]=json!(hits);
            }else{
                let id=short("id")?;
                let (meta,c)=entries.iter().find(|x|x.0["id"]==id).ok_or_else(deny)?;
                record["id"]=json!(id);
                if action=="read"{
                    result["source"]=meta.clone();
                    // A later observation qualifies history only if reviewed and still readable.
                    result["later_observations"]=meta["later_observations"].clone();
                    record["linked"]=meta["later_observations"].clone();
                    result["scope_note"]=json!("Historical assertion, not current truth. Verify comparable conditions and source method before reuse.");
                    result["historical_check"]=json!({"key":c["key"],"fact":c["fact"],"status":c["status"]});
                }else{
                    if !db.query_row("SELECT EXISTS(SELECT 1 FROM memory_events WHERE work=? AND gen=? AND attempt=? AND node=? AND action='read' AND snapshot=? AND json_extract(payload,'$.id')=?)",params![w,g,a,b.runner_id(),snapshot,id],|r|r.get::<_,bool>(0))?{return Err(deny())}
                    record["reason"]=json!(short("reason")?);
                    if action=="correct"{
                        record["current_call"]=json!(v["current_call"].as_i64().filter(|n|*n>0).ok_or_else(deny)?);
                        let current=if a>0{a}else{v["review_attempt"].as_i64().ok_or_else(deny)?};
                        if !db.query_row("SELECT EXISTS(SELECT 1 FROM master_case_activity_workers x JOIN attempts a ON a.task_id=x.task_id WHERE x.work_id=? AND a.id=? AND a.runner_id=?)",params![w,current,b.runner_id()],|r|r.get::<_,bool>(0))?{return Err(deny())}
                        record["current_attempt"]=json!(current);
                        result["state"]=json!("pending_evidence_review");
                    }else{result["state"]=json!("recorded_intent")}
                }
            }
            record
        }
        _=>return Err(deny())
    };
    if action=="correct" && db.query_row("SELECT EXISTS(SELECT 1 FROM memory_events WHERE work=? AND gen=? AND attempt=? AND node=? AND action='correct' AND snapshot=? AND json_extract(payload,'$.id')=? AND json_extract(payload,'$.current_call')=?)",params![w,g,a,b.runner_id(),snapshot,payload["id"].as_str(),payload["current_call"].as_i64()],|r|r.get::<_,bool>(0))?{
        result["already_recorded"]=json!(true);
        db.commit()?;return Ok(result)
    }
    if matches!(action,"read"|"adopt"|"reject"|"query"){
        let field=if action=="query"{"$.query_digest"}else{"$.id"};
        let previous:Option<String>=db.query_row("SELECT action FROM memory_events WHERE work=? AND gen=? AND attempt=? AND node=? AND snapshot=? AND json_extract(payload,?6)=json_extract(?7,?6) AND (action=?8 OR (?8 IN ('adopt','reject') AND action IN ('adopt','reject','correct'))) ORDER BY id DESC LIMIT 1",params![w,g,a,b.runner_id(),snapshot,field,payload.to_string(),action],|r|r.get(0)).optional()?;
        if previous.as_deref()==Some(action){
            result["already_recorded"]=json!(true);
            db.commit()?;
            return Ok(result)
        }
    }
    db.execute("INSERT OR IGNORE INTO memory_events(work,gen,attempt,node,action,snapshot,payload,at) VALUES(?,?,?,?,?,?,?,?)",params![w,g,a,b.runner_id(),action,snapshot,payload.to_string(),now])?;
    db.commit()?;
    Ok(result)
 }
}

use std::collections::{BTreeSet,BTreeMap};
fn live_index_allowed(policy:&Value,query:&str)->bool{
    current_query(policy,query) && !crate::hindsight::configured() && super::project_index::enabled()
}
fn current_query(policy:&Value,query:&str)->bool{
    policy["enabled"]==true && policy["as_of"].is_null() && !terms(query).is_empty()
}
fn index_permits(snapshot:&str,entries:&[(Value,Value)],docs:&BTreeMap<String,String>)->(String,BTreeSet<String>){
    let allowed=entries.iter().filter_map(|(meta,_)|meta["id"].as_str().map(|id|format!("memory:{id}")))
        .chain(docs.keys().map(|id|format!("knowledge:{id}"))).collect::<BTreeSet<_>>();
    let stamp=digest(json!([snapshot,allowed]).to_string().as_bytes());
    (stamp,allowed)
}
// Do not salvage a fragment of an observation derived from a hidden or withdrawn source.
fn authorized_groups(groups:&[Vec<String>],allowed:&BTreeSet<String>)->Vec<String>{
    let mut visible=Vec::new();
    for group in groups{
        if group.is_empty()||!group.iter().all(|id|allowed.contains(&format!("memory:{id}"))){continue}
        for id in group{
            if !visible.contains(id){visible.push(id.clone());}
            if visible.len()==6{return visible}
        }
    }
    visible
}

#[cfg(test)]
#[path="../../fixtures/project_memory_visibility.rs"]
mod visibility;

fn terms(s:&str)->Vec<String>{
    let mut out=Vec::new();
    for word in s.split(|c:char|!c.is_alphanumeric()).filter(|x|!x.is_empty()){
        if word.is_ascii() || word.chars().count()<2{out.push(word.to_lowercase())}
        else{for part in word.chars().collect::<Vec<_>>().windows(2){out.push(part.iter().collect())}}
    }
    out
}

pub(super) fn history(db:&rusqlite::Connection,ws:&str,p:&str,actor:&str,task:i64,horizon:i64)->Result<Vec<(Value,Value)>,Error>{
    let mut entries=Vec::new();
    {
        let mut q=db.prepare("SELECT s.task,m.work,m.gen,m.attempt,m.created,m.revision,r.report FROM (SELECT * FROM memory_versions UNION ALL
          SELECT h.work_id,h.generation,h.attempt_id,h.evidence_digest,h.submitted_at,NULL FROM agent_reviews h
          WHERE NOT EXISTS(SELECT 1 FROM memory_versions x WHERE x.work=h.work_id AND x.gen=h.generation AND x.attempt=h.attempt_id)
          AND NOT EXISTS(SELECT 1 FROM memory_versions x WHERE x.work=h.work_id AND x.withdrawn IS NOT NULL)
          AND h.submitted_at<(SELECT min(created) FROM memory_versions)) m JOIN memory_scope s ON s.work=m.work JOIN agent_reviews r ON r.work_id=m.work AND r.generation=m.gen AND r.attempt_id=m.attempt AND r.evidence_digest=m.revision WHERE s.ws=?1 AND s.project=?2 AND s.actor=?3 AND s.task<>?4 AND m.withdrawn IS NULL AND m.created<=?5 ORDER BY m.created DESC,m.attempt DESC")?;
        let mut rows=q.query(params![ws,p,actor,task,horizon])?;
        while let Some(row)=rows.next()?{
            let source:i64=row.get(0)?;
            if require_workspace_permission(db,actor,"task.read",ws,Some(p),"task",&source.to_string()).is_err(){continue}
            let report:Value=serde_json::from_str(&row.get::<_,String>(6)?).unwrap_or_default();
            for (i,c) in report["checks"].as_array().into_iter().flatten().enumerate(){
                if !c["source_attempt"].is_null() || !c["call"].is_number() || !c["fact"].is_string(){continue}
                let id=digest(format!("{}:{}:{}:{}:{}",row.get::<_,i64>(1)?,row.get::<_,i64>(2)?,row.get::<_,i64>(3)?,i,c).as_bytes());
                let meta=json!({"status":c["status"],"id":id,"task":source,"attempt":row.get::<_,i64>(3)?,"time":row.get::<_,i64>(4)?,"revision":row.get::<_,String>(5)?,"call":c["call"]});
                entries.push((meta,c.clone()));
            }

        }
    }
    Ok(entries)
}
