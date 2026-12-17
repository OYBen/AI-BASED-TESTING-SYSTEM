use rusqlite::{Connection,params};
use serde_json::{Value,json};
use super::digest;

// Operator-published role templates only. No URL, process or executable from a case.
pub(super) fn allowed(db:&Connection,space:&str,project:Option<&str>,s:&Value)->bool{
    db.prepare("SELECT 1 FROM knowledge_sources k JOIN knowledge_verified_commits g ON g.source_id=k.id
        WHERE k.workspace_id=?1 AND k.id=?3 AND k.active=1 AND k.usage<>'output' AND k.source_type='git'
        AND k.index_revision=?4 AND g.checked_revision=k.index_revision AND g.observed_commit=?5
        AND (k.project_id=?2 OR (k.project_id IS NULL AND (?2 IS NULL OR EXISTS(
          SELECT 1 FROM knowledge_inheritance h WHERE h.workspace_id=?1 AND h.project_id=?2 AND h.enabled=1))))
        AND NOT EXISTS(SELECT 1 FROM knowledge_exclusions x WHERE x.workspace_id=?1 AND x.project_id=?2 AND x.source_id=k.id)")
        .and_then(|mut q|q.exists(params![space,project,s["source_id"].as_i64(),s["source_revision"].as_i64(),s["commit_sha"].as_str()])).unwrap_or(false)
}

pub(super) fn issue(db:&Connection,space:&str,project:Option<&str>,role:&str,key:&str,now:i64)->Option<Value>{
    let path=std::env::var_os("SPECUS_ROLE_TEMPLATES")?;
    let unavailable=json!({"state":"unavailable"});
    let load=||->Option<Value>{
        let file=std::fs::File::open(path).ok()?;
        if file.metadata().ok()?.len()>262144{return None}
        let config:Value=serde_json::from_reader(file).ok()?;
        let mut s=config.get(role)?.clone();
        if s["workspace_id"]!=space || s["role_id"]!=role || s["template_version"].as_u64()?==0 ||
            (!s["project_id"].is_null() && s["project_id"].as_str()!=project) ||
            s["content"].as_str()?.len()>32768 || s["content_sha256"]!=digest(s["content"].as_str()?.as_bytes()) ||
            !allowed(db,space,project,&s){return None}
        s["project_id"]=json!(project);
        if s.get("protocol").is_some() && s["protocol"]!="specus-dialog-v1" {return None}
        if let Some(p)=s.get("policy"){
            let body=p["body"].as_str()?;
            if body.is_empty()||body.len()>16384||p["sha256"]!=digest(body.as_bytes())||p["path"]!="AGENTS.md"{return None}
        }
        s["protocol"]=json!("specus-dialog-v1");
        s["issued_at"]=json!(now);
        s["work_key"]=json!(key);
        s["manifest_version"]=json!(1);
        s["manifest_id"]=json!(digest(s.to_string().as_bytes()));
        Some(s)
    };
    Some(load().unwrap_or(unavailable))
}

// Receipt projections have no authority over business state.
pub(super) fn trace(db:&Connection,key:&str,role:&str,generation:i64,work:Option<i64>,skill:&Value,receipt:&Value,now:i64){
    if skill.is_null(){return}
    let loaded=skill["manifest_id"].is_string() && receipt["manifest"]==skill["manifest_id"] && receipt["digest"]==skill["content_sha256"];
    let status=if !loaded{"unavailable"}else if receipt["tool"]==true{"tool_read"}else{"instructions_supplied"};
    let observed=json!({"state":status,"template":skill["template_id"],"version":skill["template_version"],"protocol":skill["protocol"],
        "entry":skill["entry_id"],"commit":skill["commit_sha"],"sha256":skill["content_sha256"],"policy":skill["policy"]["sha256"],
        "host":skill["host_kind"],"manifest":skill["manifest_id"]});
    let _=db.execute("INSERT OR IGNORE INTO agent_observation_events(event_key,workspace_id,project_id,intake_key,case_id,task_id,work_id,generation,agent_id,stage,kind,event_type,input_json,output_json,context_json,reason,config_version,created_at)
       SELECT ?1,i.workspace_id,?2,i.intake_key,c.id,t.task_id,?3,?4,?5,?6,'log','role_capability',json_object('source_id',?7),?8,'{}',?9,a.version,?10
       FROM master_intakes i CROSS JOIN agent_observation_active a LEFT JOIN master_cases c USING(intake_key)
       LEFT JOIN checklist_case_tasks t ON t.case_id=c.id WHERE i.intake_key=?11",
       rusqlite::params![format!("capability:{role}:{key}:{generation}:{work:?}"),skill["project_id"].as_str(),work,generation,role,if work.is_some(){"S5"}else{"S1"},
       skill["source_id"].as_i64(),observed.to_string(),if loaded{"受管技能内容已随本轮输入提交"}else{"受管清单未通过装载核对，未使用本地替代"},now,key]);
}

pub(super) fn guidance(db:&Connection,space:&str,role:&str)->Value{
    db.query_row("SELECT version,body FROM agent_role_guides WHERE workspace=? AND role=? ORDER BY version DESC LIMIT 1",[space,role],|r|{
        let body=r.get::<_,String>(1)?;
        Ok(json!({"role":role,"version":r.get::<_,i64>(0)?,"digest":digest(body.as_bytes()),"body":body}))
    }).unwrap_or(json!({"role":role,"version":0,"body":""}))
}
impl super::Store {
    pub(crate) fn role_guides(&mut self,space:&str,actor:&str,update:Option<Value>,now:i64)->Result<Value,super::Error>{
        let tx=self.db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if !super::workspace_auth::scope_exists(&tx,space,None)?{return Err(super::Error::NotFound)}
        let roles=["master","test-leader"];
        if let Some(v)=update{
            let role=v["role"].as_str().filter(|r|roles.contains(r)).ok_or(super::Error::BadRequest("请选择角色"))?;
            let body=v["body"].as_str().filter(|t|t.len()<=4096&&!t.contains(char::from(0))).ok_or(super::Error::BadRequest("模板正文上限为 4096 字节"))?;
            let prior=guidance(&tx,space,role);
            if prior["version"]!=v["expected_version"]{return Err(super::Error::Conflict("模板已变更，请重新加载"))}
            if prior["body"]!=body{
                tx.execute("INSERT INTO agent_role_guides VALUES(?,?,?, ?,?,?)",rusqlite::params![space,role,prior["version"].as_i64().unwrap()+1,body,actor,now])?;
            }
        }
        let mut result=vec![];
        for role in roles{
            let mut entry=guidance(&tx,space,role);
            let mut q=tx.prepare("SELECT version,body,created FROM agent_role_guides WHERE workspace=? AND role=? ORDER BY version DESC LIMIT 10")?;
            entry["history"]=json!(q.query_map([space,role],|r|Ok(json!({"version":r.get::<_,i64>(0)?,"body":r.get::<_,String>(1)?,"at":r.get::<_,i64>(2)?})))?.collect::<Result<Vec<_>,_>>()?);
            if let Some(skill)=issue(&tx,space,None,role,"preview",now){
                entry["git"]=json!({"commit":skill["commit_sha"],"path":skill["relative_path"],"version":skill["template_version"],"state":skill["state"]});
            }
            result.push(entry);
        }
        tx.commit()?;
        Ok(json!({"items":result}))
    }
}
