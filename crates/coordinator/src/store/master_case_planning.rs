use super::{Error,Store,digest,workspace_scope::task_scope,workbench_accounts::AccountIdentity,
    workspace_auth::require_workspace_permission};
use rusqlite::{Connection,OptionalExtension,TransactionBehavior,params};
use serde::Deserialize;
use serde_json::{Value,json};

const STALE: Error=Error::Conflict("numbered case or planning basis changed");
const DENIED: Error=Error::Forbidden("case planning requires the original submitter and current project task permissions");

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Handoff {
    expected_case_version:i64,
    task_id:i64,
}

struct Basis {
    id:i64,key:String,ordinal:i64,version:i64,material:i64,task:i64,scope:i64,
    policy:Option<String>,intake_profile:Option<String>,rules_version:Option<String>,
    basis_detail:Option<Value>,
    workspace:String,project:String,actor:String,title:String,build:String,range:String,
}

impl Basis {
    fn read(db:&Connection,case_id:i64,task_id:i64)->Result<Self,Error>{
        let basis=db.query_row(
            "SELECT c.intake_key,c.item_ordinal,c.version,u.version,t.task_id,i.workspace_id,i.principal_id,
              c.title,u.target_build,u.test_scope FROM master_cases c
             JOIN master_intakes i USING(intake_key)
             JOIN trusted_channel_intake_authority a ON a.intake_key=i.intake_key
             JOIN trusted_channel_request_decisions d ON d.receipt_id=a.receipt_id AND d.result='accepted' AND d.intent='test'
             JOIN trusted_channel_identities ident ON ident.id=d.identity_id AND ident.revision=d.identity_revision
                AND ident.principal_id=i.principal_id AND ident.status='active'
             JOIN workspace_principals principal ON principal.id=i.principal_id AND principal.active=1
             JOIN workbench_accounts account ON account.principal_id=i.principal_id AND account.active=1
             JOIN master_case_main_tasks t ON t.case_id=c.id
             JOIN master_case_material_updates u ON u.case_id=c.id
             WHERE c.id=?1 AND t.task_id=?2 AND i.conflicted=0 AND d.principal_id=i.principal_id
              AND u.version=(SELECT max(version) FROM master_case_material_updates WHERE case_id=c.id)",
            params![case_id,task_id],|r|Ok(Self{id:case_id,key:r.get(0)?,ordinal:r.get(1)?,version:r.get(2)?,
                material:r.get(3)?,task:r.get(4)?,scope:0,workspace:r.get(5)?,actor:r.get(6)?,
                policy:None,intake_profile:None,rules_version:None,basis_detail:None,
                title:r.get(7)?,build:r.get(8)?,range:r.get(9)?,project:String::new()}),
        ).optional()?.ok_or(Error::NotFound)?;
        let scope=task_scope(db,task_id)?.ok_or(STALE)?;
        if scope.workspace_id!=basis.workspace {return Err(STALE);}
        let project=scope.delivery_project_id.ok_or(STALE)?;
        let current:bool=db.query_row("SELECT EXISTS(SELECT 1 FROM tasks t
          JOIN workspace_projects p ON p.workspace_id=?2 AND p.id=?3 AND p.status='active'
          JOIN workspaces w ON w.id=p.workspace_id AND w.status='active'
          WHERE t.id=?1 AND t.role_id='test-leader' AND t.status='received')",
          params![task_id,basis.workspace,project],|r|r.get(0))?;
        if !current {return Err(STALE);}
        let policy=if basis.build.is_empty(){db.query_row("SELECT policy FROM master_version_intent WHERE case_id=?",[basis.id],|r|r.get(0)).optional()?}else{None};
        let persisted_basis:Option<(Option<String>,String)>=db.query_row(
            "SELECT profile_id,rules_version FROM master_case_basis WHERE case_id=?",[basis.id],
            |r|Ok((r.get(0)?,r.get(1)?)),
        ).optional()?;
        let (intake_profile,rules_version,basis_detail)=if let Some((pid,rv))=persisted_basis {
            let full=super::intake_profiles::load_basis(db,basis.id,&rv)?;
            (pid,Some(rv),Some(full.to_summary_json()))
        } else {(None,None,None)};
        Ok(Self{policy,intake_profile,rules_version,basis_detail,project,scope:scope.scope_version,..basis})
    }

    fn permit(&self,db:&Connection)->Result<(),Error>{
        require_workspace_permission(db,&self.actor,"task.create",&self.workspace,Some(&self.project),
            "project",&self.project)?;
        require_workspace_permission(db,&self.actor,"task.read",&self.workspace,Some(&self.project),
            "task",&self.task.to_string())
    }

    fn activities(&self)->Value{
        // Recognize explicitly labelled, user-supplied scope. Do not infer readiness from keywords in prose.
        if let Some((function,performance))=self.range.split_once(['；',';'])
            && let (Some(function),Some(performance))=(activity("functional",function,"功能"),activity("performance",performance,"性能"))
        {
            return json!([function,performance]);
        }
        json!([{"id":"case-scope","state":"ready","objective":self.range}])
    }

    fn snapshot(&self)->Value{
        let mut snapshot=json!({"kind":"master_case_material","case_id":self.id,"case_version":self.version,
            "material_version":self.material,"task_id":self.task,"scope_version":self.scope,
            "workspace_id":self.workspace,"project_id":self.project,"objective":self.title,
            "target_build":self.build,"test_scope":self.range});
        if let Some(policy)=&self.policy{
            snapshot["version_policy"]=json!(policy);
            snapshot["target_build"]=Value::Null;
            snapshot["execution_dependency"]=json!(match policy.as_str(){"future"=>"build_pending","fix_pending"=>"deployment_pending",_=>"observe_at_runtime"});
        }
        if let Some(pid)=&self.intake_profile{
            snapshot["intake_profile"]=json!(pid);
        }
        if let Some(rv)=&self.rules_version{
            snapshot["rules_version"]=json!(rv);
        }
        if let Some(detail)=&self.basis_detail{
            snapshot["basis_detail"]=detail.clone();
        }
        snapshot
    }
}

fn activity(id:&str,field:&str,label:&str)->Option<Value>{
    let field=field.trim().strip_prefix(label)?;
    if let Some(objective)=field.strip_prefix('：').map(str::trim).filter(|value|valid_activity(value)) {
        return Some(json!({"id":id,"state":"ready","objective":objective}));
    }
    field.strip_prefix("待补：").map(str::trim).filter(|value|valid_activity(value))
        .map(|reason|json!({"id":id,"state":"blocked","reason":reason}))
}

fn dispatch_activities(db:&Connection,basis:&Basis)->Result<Value,Error>{
    let activities=basis.activities();
    let mut next=Vec::new();
    for entry in activities.as_array().into_iter().flatten() {
        let exists:bool=db.query_row("SELECT EXISTS(SELECT 1 FROM master_case_activity_workers WHERE case_id=?1 AND activity_id=?2)",
            params![basis.id,entry["id"].as_str()],|r|r.get(0))?;
        if !exists {next.push(entry.clone());}
    }
    Ok(json!(next))
}

fn valid_activity(value:&str)->bool{
    super::valid_text(value.trim(),1024) && !value.contains(['；',';'])
}

pub(super) fn verify_work(db:&Connection,work:i64,task:i64,manifest:&Value)->Result<Option<String>,Error>{
    let linked:Option<(i64,i64,i64,String)>=db.query_row(
        "SELECT case_id,case_version,material_version,basis_digest FROM master_case_planning_basis WHERE work_id=?1",
        [work],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?)),
    ).optional()?;
    let Some((case,version,material,hash))=linked else{return Ok(None);};
    let basis=Basis::read(db,case,task)?;
    let snapshot=basis.snapshot();
    if basis.version!=version || basis.material!=material || manifest["case_basis"]!=snapshot
        || digest(&serde_json::to_vec(&snapshot)?)!=hash || manifest["basis_digest"]!=hash
        || manifest["workspace_id"]!=basis.workspace || manifest["project_id"]!=basis.project
        || manifest["scope_version"]!=basis.scope
        || manifest.get("activities").is_some_and(|activities| {
            let current=basis.activities();
            !activities.as_array().is_some_and(|entries| !entries.is_empty()
                && entries.iter().all(|entry| current.as_array().is_some_and(|items|items.contains(entry))))
        }) {return Err(STALE);}
    basis.permit(db)?;
    Ok(Some(basis.actor))
}

impl Store {
    pub(crate) fn handoff_master_case(&mut self,actor:&AccountIdentity,case:i64,input:Handoff,now:i64)
        -> Result<Value,Error>
    {
        self.verify_conversation_recovery_fence()?;
        let tx=self.db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let basis=Basis::read(&tx,case,input.task_id)?;
        if basis.actor!=actor.principal_id && !actor.superadministrator {return Err(DENIED);}
        if basis.version!=input.expected_case_version {return Err(STALE);}
        let work:Option<(i64,String)>=tx.query_row("SELECT b.work_id,r.proposal_digest FROM master_case_planning_basis b JOIN master_planning_results r USING(work_id) WHERE b.case_id=? AND b.case_version=?",params![case,basis.version],|r|Ok((r.get(0)?,r.get(1)?))).optional()?;
        if let Some((work_id,proposal_digest))=work {
            if let Some(answer)=dispatch_existing(&tx,&basis,work_id,&proposal_digest,now)? {
                settle(&tx,&self.evidence_dir,answer["worker_task_id"].as_i64().ok_or(STALE)?,now)?;
                tx.commit()?;
                return Ok(answer);
            }
        }
        // A never-claimed dispatch can be superseded after its missing skill becomes available.
        // Keep the prior snapshot immutable. A lost lease is not evidence of non-execution.
        let refresh:bool=tx.query_row("SELECT EXISTS(
            SELECT 1 FROM master_case_planning_basis b JOIN master_planning_work w ON w.id=b.work_id
            WHERE b.case_id=?1 AND b.case_version=?2 AND w.task_id=?3 AND w.state='ready'
              AND json_extract(w.manifest,'$.role_skill.state')='unavailable'
              AND json_extract(w.manifest,'$.linked_story') IS NOT NULL
              AND NOT EXISTS(SELECT 1 FROM master_planning_leases WHERE work_id=w.id)
              AND NOT EXISTS(SELECT 1 FROM master_planning_results WHERE work_id=w.id)
              AND NOT EXISTS(SELECT 1 FROM master_pending_supplements WHERE case_id=b.case_id)
              AND NOT EXISTS(SELECT 1 FROM master_case_activity_workers WHERE case_id=b.case_id))",
            params![case,basis.version,basis.task],|r|r.get(0))?;
        let result=if refresh && super::role_skills::issue(&tx,&basis.workspace,Some(&basis.project),
            "test-leader","availability",now).is_some_and(|s|s["manifest_id"].is_string()) {
            basis.permit(&tx)?;
            let prior=basis.version;
            if tx.execute("UPDATE master_cases SET version=version+1 WHERE id=? AND version=?",params![case,prior])?!=1 {
                return Err(STALE);
            }
            let current=Basis::read(&tx,case,input.task_id)?;
            let result=freeze(&tx,current,&actor.principal_id,now)?;
            let id=result["work_id"].as_i64().ok_or(STALE)?;
            let frozen:String=tx.query_row("SELECT manifest FROM master_planning_work WHERE id=?",[id],|r|r.get(0))?;
            let manifest:Value=serde_json::from_str(&frozen)?;
            if !manifest["role_skill"]["manifest_id"].is_string() || !manifest["linked_story"].is_string(){return Err(STALE)}
            result
        }else{freeze(&tx,basis,&actor.principal_id,now)?};
        tx.commit()?;
        Ok(result)
    }
}

// Resume a completed planning round without replaying intake or acquiring another Leader lease.
fn dispatch_existing(tx:&rusqlite::Transaction<'_>,basis:&Basis,work_id:i64,proposal_digest:&str,now:i64)->Result<Option<Value>,Error>{
    basis.permit(tx)?;
    super::task_lifecycle::ensure_dispatch(tx,basis.task)?;
    let (raw,manifest_hash,proposal):(String,String,String)=tx.query_row(
        "SELECT w.manifest,w.digest,r.proposal FROM master_planning_work w
        JOIN master_case_planning_basis b ON b.work_id=w.id
        JOIN master_planning_results r ON r.work_id=w.id AND r.manifest_digest=w.digest
        JOIN master_planning_leases l ON l.work_id=w.id AND l.generation=r.generation
        WHERE b.case_id=?1 AND b.case_version=?2 AND w.task_id=?3 AND w.id=?4 AND r.proposal_digest=?5
        AND w.state='ready' AND l.accepted_at IS NOT NULL AND w.scope_version=?6",
        params![basis.id,basis.version,basis.task,work_id,proposal_digest,basis.scope],
        |r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?.ok_or(STALE)?;
    let manifest:Value=serde_json::from_str(&raw)?;
    if digest(raw.as_bytes())!=manifest_hash || manifest["target_environment"]!="synthetic-local"
        || verify_work(tx,work_id,basis.task,&manifest)?.is_none(){return Err(STALE)}
    let items:Vec<Value>=serde_json::from_str(&proposal)?;
    let [item]=items.as_slice() else{return Ok(None)};
    if item["activity_id"]!="case-scope" {return Ok(None)}
    let checks=serde_json::from_value(item.get("checks").cloned().unwrap_or(json!([])))?;
    auto_dispatch(tx,work_id,&manifest,item["objective"].as_str().ok_or(STALE)?,
        item["expectation"].as_str().ok_or(STALE)?,checks,proposal_digest,now,true)
}

pub(super) fn project_entry(db:&Connection,actor:&str,space:&str,project:&str)->Result<Option<(i64,i64,String)>,Error>{
    if super::knowledge_sources::permit(db,actor,space,Some(project),false).is_err(){return Ok(None)}
    let mut st=db.prepare("SELECT id,index_revision,address,description FROM knowledge_sources
        WHERE workspace_id=? AND project_id=? AND active=1 AND category='environment'
        AND usage='input' AND source_type='reference'")?;
    let mut rows=st.query(params![space,project])?;
    let mut found=None;
    while let Some(row)=rows.next()? {
        let raw:String=row.get(2)?;
        let Ok(base)=reqwest::Url::parse(&raw) else{continue};
        let text:String=row.get(3)?;
        let mut urls=extract_urls(&text);
        if urls.is_empty(){urls.push(&raw)}
        for candidate in urls {
            let Ok(url)=reqwest::Url::parse(candidate) else{continue};
            if url.origin()!=base.origin() || url.path()!=base.path() || !url.username().is_empty() || url.password().is_some()
              || url.query_pairs().any(|(key,v)|key!="workspace" || v!=space)
              || !matches!(url.scheme(),"http"|"https"){continue}
            if found.is_some(){return Ok(None)}
            found=Some((row.get(0)?,row.get(1)?,candidate.to_owned()));
        }
    }
    Ok(found)
}

fn extract_urls(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(pos) = rest.find("http://").into_iter().chain(rest.find("https://")).min() {
        let cand = &rest[pos..];
        let end = cand
            .find(|c: char| {
                c.is_whitespace()
                    || matches!(
                        c,
                        '；' | '：' | '，' | '。' | '（' | '）' | '【' | '】' | '《' | '》' | '、'
                            | '(' | ')' | '[' | ']' | '<' | '>' | '"' | '\'' | ',' | ';' | '|'
                    )
            })
            .unwrap_or(cand.len());
        let url = &cand[..end];
        if !url.is_empty() {
            out.push(url);
        }
        rest = &cand[end..];
    }
    out
}

fn approved_local(raw:&str)->bool{
    std::env::var("COORDINATOR_AGENT_TARGETS").ok().and_then(|v|serde_json::from_str::<Vec<String>>(&v).ok())
        .is_some_and(|urls| urls.iter().any(|v|v==raw))
}
fn valid_local_workbench_url(raw:&str,ws:&str)->bool{
    let Ok(u)=reqwest::Url::parse(raw) else{return false};
    if u.as_str()!=raw || u.scheme()!="http" || u.host_str()!=Some("127.0.0.1")
        || !u.username().is_empty() || u.password().is_some(){return false}
    let scopes:Vec<_>=u.query_pairs().filter(|(k,_)|k=="workspace").map(|(_,v)|v).collect();
    scopes==[ws] || (scopes.is_empty() && approved_local(raw))
}

// Use only the target in the frozen request, never a URL proposed by a model.
pub(super) fn browser_target(manifest: &Value) -> Option<String> {
    let basis = &manifest["case_basis"];
    if !matches!(basis["version_policy"].as_str(), Some("url" | "any" | "deployed"))
        || basis["execution_dependency"] != "observe_at_runtime"
        || manifest["activities"][0]["id"] != "case-scope"
        || manifest["activities"][0]["state"] != "ready"
        || manifest["target_environment"] != "synthetic-local"
    {
        return None;
    }
    let (url,_,_)=agent_exec_targets(manifest)?;
    valid_local_workbench_url(&url,basis["workspace_id"].as_str()?).then_some(url)
}

pub(super) fn agent_exec_targets(manifest: &Value) -> Option<(String, Vec<String>, bool)> {
    let basis=&manifest["case_basis"];
    if !matches!(basis["version_policy"].as_str(),Some("url"|"any"|"deployed"))
        || basis["execution_dependency"]!="observe_at_runtime" || manifest["activities"][0]["id"]!="case-scope"
        || manifest["activities"][0]["state"]!="ready" || manifest["target_environment"]!="synthetic-local" {return None}
    let ws=basis["workspace_id"].as_str()?;
    let detail=&basis["basis_detail"];
    let mut refs=Vec::<String>::new();
    let mut candidates=Vec::new();
    let mut explicit=None;
    for (kind,text) in [(0,&detail["authoritative_basis"]),(1,&detail["target_object"]),(2,&basis["objective"]),(2,&basis["test_scope"])] {
        for raw in extract_urls(text.as_str().unwrap_or("")) {
            let parsed=reqwest::Url::parse(raw).ok()?;
            if !parsed.username().is_empty() || parsed.password().is_some(){return None}
            if kind==0 {if !refs.iter().any(|s|s==raw){refs.push(raw.to_owned())} continue}
            if refs.iter().any(|s|s==raw){if kind==1{return None} continue}
            if kind==1 && explicit.replace(raw).is_some_and(|prev|prev!=raw){return None}
            if !candidates.contains(&raw){candidates.push(raw)}
        }
    }
    let local:Vec<_>=candidates.iter().copied().filter(|s|valid_local_workbench_url(s,ws)).collect();
    let url=match local.as_slice(){
        [u] if explicit.is_none_or(|e|e==*u)=>*u,
        [] if candidates.len()==1=>candidates[0],
        _=>return None
    };
    for raw in candidates {
        let parsed=reqwest::Url::parse(raw).ok()?;
        if parsed.host_str()==Some("localhost") || (parsed.host_str()==Some("127.0.0.1") && !valid_local_workbench_url(raw,ws)){return None}
        if raw!=url{refs.push(raw.to_owned())}
    }
    Some((url.to_owned(),refs,false))
}

pub(super) fn dispatch_browser(tx:&rusqlite::Transaction<'_>,runner:&str,binding:&str,origin:&str,now:i64,shared:bool)->Result<(),Error>{
    // Never mutate `tasks` while a publication cutover `release_gate` is draining.
    let gate_paused: bool = tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='release_gate')
             AND EXISTS(SELECT 1 FROM release_gate WHERE id=1 AND operation IS NOT NULL)",
            [],
            |r| r.get(0),
        )
        .unwrap_or(false);
    if gate_paused {
        return Ok(());
    }
    let mut stmt=tx.prepare("SELECT w.id,w.task_id,w.manifest,w.digest,r.proposal,r.proposal_digest,r.generation
        FROM team_owners o JOIN master_planning_work w ON w.task_id=o.task_id AND w.state='ready'
        JOIN master_planning_results r ON r.work_id=w.id AND r.manifest_digest=w.digest
        JOIN team_current_rounds x USING(work_id,generation)
        JOIN team_normal_exits e USING(work_id,generation)
        JOIN master_planning_leases l USING(work_id,generation)
        JOIN execution_nodes n ON n.id=l.runner_id AND n.state='active'
        JOIN enrolled_project_scopes p ON p.node_id=n.id AND p.workspace_id=json_extract(w.manifest,'$.workspace_id')
             AND p.project_id=json_extract(w.manifest,'$.project_id')
        JOIN tasks t ON t.id=w.task_id AND t.status='received'
        WHERE o.runner_id=?1 AND l.runner_id=?1 AND l.binding_digest=?2 AND l.accepted_at IS NOT NULL
        AND EXISTS(SELECT 1 FROM json_each(n.capabilities) WHERE value='browser')
        AND NOT EXISTS(SELECT 1 FROM master_planning_stop_commands WHERE work_id=w.id AND generation=l.generation)
        AND NOT EXISTS(SELECT 1 FROM task_lifecycle_holds WHERE task_id=t.id)
        AND (NOT EXISTS(SELECT 1 FROM master_case_activity_workers a WHERE a.work_id=w.id)
          OR (?3 AND EXISTS(
            SELECT 1 FROM master_case_activity_workers prev
            JOIN tasks failed ON failed.id=prev.task_id AND failed.status='blocked'
            JOIN attempts a ON a.task_id=failed.id AND a.status='blocked' AND a.runner_id=?1
                AND a.checkpoint IS NULL AND a.evidence IS NULL AND a.load_failure IS NOT NULL
            JOIN runtime_assist_requests ra ON ra.task_id=t.id AND ra.state='resumed'
                AND ra.id=json_extract(failed.expectation,'$.leader_guidance.assist_id')
                AND ra.version=json_extract(failed.expectation,'$.leader_guidance.assist_version')
            JOIN team_normal_exits e2 ON e2.work_id=prev.work_id AND e2.generation=ra.resumed_work_generation
            JOIN master_planning_leases l2 ON l2.work_id=prev.work_id AND l2.generation=e2.generation
                AND l2.runner_id=?1 AND l2.binding_digest=?2 AND l2.accepted_at IS NOT NULL
            WHERE prev.work_id=w.id AND prev.proposal_digest=r.proposal_digest
            AND json_extract(failed.expectation,'$.kind')='agent-exec-v1'
            AND json_extract(failed.expectation,'$.target')=''
            AND EXISTS(SELECT 1 FROM assist_dialog d WHERE d.assist_id=ra.id AND d.kind='material'
                AND d.version=ra.version-1 AND trim(d.body)=json_extract(w.manifest,'$.case_basis.basis_detail.target_object'))
            AND NOT EXISTS(SELECT 1 FROM master_case_activity_workers y WHERE y.work_id=w.id AND y.task_id!=failed.id)
            AND NOT EXISTS(SELECT 1 FROM attempts b WHERE b.task_id=failed.id AND b.id!=a.id)
            AND NOT EXISTS(SELECT 1 FROM master_case_completions WHERE task_id=t.id)
            AND NOT EXISTS(SELECT 1 FROM runtime_assist_requests ar WHERE ar.task_id=t.id AND ar.created_at>ra.created_at)
            AND NOT EXISTS(SELECT 1 FROM master_planning_leases hl WHERE hl.work_id=w.id AND hl.generation>e2.generation)
            AND NOT EXISTS(SELECT 1 FROM master_planning_stop_commands WHERE work_id=w.id AND generation=e2.generation)
          )))
        AND json_extract(w.manifest,'$.case_basis.execution_dependency')='observe_at_runtime'")?;
    let rows=stmt.query_map(params![runner,binding,shared],|r|Ok((r.get::<_,i64>(0)?,r.get::<_,i64>(1)?,r.get::<_,String>(2)?,r.get::<_,String>(3)?,r.get::<_,String>(4)?,r.get::<_,String>(5)?,r.get::<_,i64>(6)?)))?.collect::<Result<Vec<_>,_>>()?;
    for (work,parent,raw,hash,proposal,plan,generation) in rows {
        let m:Value=serde_json::from_str(&raw)?;
        let Some((url, reference_urls, _)) = agent_exec_targets(&m) else { continue };
        let parsed_url = match reqwest::Url::parse(&url) {
            Ok(u) => u,
            Err(_) => continue,
        };
        if parsed_url.host_str() == Some("127.0.0.1") && parsed_url.origin().ascii_serialization() != origin && !approved_local(&url) {
            continue;
        }
        if digest(raw.as_bytes())!=hash || verify_work(tx,work,parent,&m)?.is_none(){return Err(STALE)}
        let workspace_id = m["workspace_id"].as_str().ok_or(STALE)?;
        let project_id = m["project_id"].as_str().ok_or(STALE)?;
        if super::project_execution_nodes::rank_planner(tx, workspace_id, project_id, runner, true, now)?.is_none(){continue}
        let items=super::master_project_planning::checked_proposal(work,generation,&hash,&proposal,&plan)?;
        let [item]=items.as_slice() else{continue};
        if item["activity_id"]!="case-scope"{continue}
        let mut spec = {
            let workspace_skill_manifest = super::workspace_skills::resolve_workspace_skills(tx, workspace_id)?;
            json!({
                "kind": "agent-exec-v1",
                "schema_version": 1,
                "target": url,
                "target_urls": [url],
                "reference_urls": reference_urls,
                "objective": m["case_basis"]["objective"],
                "test_scope": m["case_basis"]["test_scope"],
                "plan_objective": item["objective"],
                "plan_checks": item["checks"],
                "expectation": item["expectation"],
                "work_id": work,
                "parent_task": parent,
                "generation": generation,
                "plan_digest": plan,
                "workspace": workspace_id,
                "project_id": project_id,
                "workspace_skill_manifest": workspace_skill_manifest,
                "requirements": [],
                "execution_constraints": {
                    "read_only": true,
                    "max_duration_secs": 240,
                }
            })
        };
        let prior:Option<(i64,String)>=tx.query_row("SELECT t.id,t.expectation FROM master_case_activity_workers a
          JOIN tasks t ON t.id=a.task_id WHERE a.work_id=?",[work],|r|Ok((r.get(0)?,r.get(1)?))).optional()?;
        let activity=if let Some((id,s))=prior {
            let previous:Value=serde_json::from_str(&s)?;
            spec["leader_guidance"]=previous["leader_guidance"].clone();
            spec["recovery_of"]=json!(id);
            "browser-followup-context-recovered"
        }else{"case-scope"};
        issue_activity_worker(tx,work,&m,activity,item["objective"].as_str().ok_or(STALE)?,&spec.to_string(),&plan,now)?;
    }
    Ok(())
}

#[cfg(test)]
include!("../../fixtures/legacy_orders.rs");
#[cfg(not(test))]
pub(super) fn auto_dispatch(tx:&rusqlite::Transaction<'_>,work_id:i64,manifest:&Value,_objective:&str,
    _expectation:&str,_checks:Vec<String>,_proposal_digest:&str,now:i64,_legacy:bool)->Result<Option<Value>,Error>{
    if agent_exec_targets(manifest).is_none() && manifest["case_basis"]["execution_dependency"]=="observe_at_runtime" {
        let task:i64=tx.query_row("SELECT task_id FROM master_planning_work WHERE id=?",[work_id],|r|r.get(0))?;
        let reason="未能唯一确认当前可执行的测试地址，已保留计划，请明确被测入口。";
        if tx.execute("UPDATE tasks SET status='blocked',blocked_reason=? WHERE id=? AND status='received'",params![reason,task])?==1{
            tx.execute("INSERT INTO agent_block_events VALUES(?,?,NULL,'target_unresolved',?,?)",params![task,work_id,reason,now])?;
            super::event(tx,task,None,"agent_target_unresolved",now)?;
            super::runtime_assist::open_or_merge_decision_assist_in_tx(tx,task,None,reason,now)?;
        }
    }
    Ok(None)
}

pub(super) fn try_handoff(tx:&rusqlite::Transaction<'_>,case:i64,task:i64,actor:&str,now:i64)
    ->Result<(),Error>
{
    match Basis::read(tx,case,task) {
        Ok(basis) => {
            tx.execute_batch("SAVEPOINT automatic_case_handoff")?;
            match freeze(tx,basis,actor,now) {
                Ok(_) => tx.execute_batch("RELEASE automatic_case_handoff")?,
                Err(Error::Forbidden(_) | Error::NotFound | Error::Conflict(_)) =>
                    tx.execute_batch("ROLLBACK TO automatic_case_handoff; RELEASE automatic_case_handoff")?,
                Err(error) => return Err(error),
            }
            Ok(())
        }
        Err(Error::Forbidden(_) | Error::NotFound | Error::Conflict(_))=>Ok(()),
        Err(error)=>Err(error),
    }
}

fn freeze(tx:&rusqlite::Transaction<'_>,basis:Basis,operator:&str,now:i64)->Result<Value,Error>{
        let case=basis.id;
        basis.permit(tx)?;
        super::task_lifecycle::ensure_dispatch(tx,basis.task)?;
        let snapshot=basis.snapshot();
        let encoded=serde_json::to_vec(&snapshot)?;
        let hash=digest(&encoded);
        let prior:Option<(i64,String,String)>=tx.query_row("SELECT b.work_id,b.basis_digest,w.digest
            FROM master_case_planning_basis b JOIN master_planning_work w ON w.id=b.work_id
            WHERE b.case_id=?1 AND b.case_version=?2", params![case,basis.version],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?;
        if let Some((work,prior,digest))=prior {
            if prior!=hash {return Err(STALE);}
            return Ok(json!({"work_id":work,"task_id":basis.task,"case_id":case,"manifest_digest":digest}));
        }
        let activities=dispatch_activities(tx,&basis)?;
        super::checklist::capture(tx,case,Some(&basis.project),now)?;
        let states:Vec<Value>=activities.as_array().into_iter().flatten()
            .map(|activity|json!({"id":activity["id"],"state":activity["state"]})).collect();
        tx.execute("INSERT INTO agent_observation_events(event_key,workspace_id,project_id,intake_key,item_ordinal,case_id,task_id,
            agent_id,stage,kind,event_type,input_json,output_json,context_json,reason,config_version,created_at)
            SELECT ?1,?2,?3,?4,?5,?6,?7,'master','S3','decision','activity_gaps',
            json_object('basis_digest',?8,'case_version',?9,'material_version',?10),?11,
            json_object('rule','explicit-activity-v1','knowledge',NULL,'skill',NULL,'memory',NULL),
            '按明确材料核对尚未派发活动的条件',version,?12 FROM agent_observation_active WHERE id=1
            ON CONFLICT(event_key) DO NOTHING",
            params![format!("activity_gaps:{case}:{}",basis.version),basis.workspace,basis.project,basis.key,basis.ordinal,
                case,basis.task,hash,basis.version,basis.material,json!({"activities":states,"checkpoint":basis.version,"previous":tx.query_row("SELECT max(case_version) FROM master_case_planning_basis WHERE case_id=? AND case_version<?",params![case,basis.version],|r|r.get::<_,Option<i64>>(0))?,"execution_dependency":snapshot["execution_dependency"],"version_policy":snapshot["version_policy"]}).to_string(),now])?;
        if !activities.as_array().is_some_and(|items|items.iter().any(|item|item["state"]=="ready")){
            return Ok(json!({"work_id":null,"task_id":basis.task,"case_id":case,"state":"waiting_material","activities":activities}));
        }
        // Replace only the dispatch head; snapshots, children and prior results are historical facts.
        tx.execute("UPDATE master_planning_work SET state='superseded' WHERE task_id=?1 AND state='ready'
            AND id IN (SELECT work_id FROM master_case_planning_basis WHERE case_id=?2)",
            params![basis.task,case])?;
        let sequence:i64=tx.query_row("SELECT coalesce(max(version),0)+1 FROM master_attribution_versions
            WHERE intake_key=?1 AND ordinal=?2",params![basis.key,basis.ordinal],|r|r.get(0))?;
        let proposal=json!({"kind":"existing","project_id":basis.project,"project_name":null,"project_snapshot":null,
            "source":{"source_instance":"master-case-material","external_project":basis.project,"iteration":"case-material"},
            "source_version":basis.material,"stories":[]});
        tx.execute("INSERT INTO master_attribution_versions(intake_key,ordinal,version,proposal,digest,expires_at,
             proposed_by,proposed_at,confirmed_by,confirmed_message,confirmed_at)
            VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?7,?9,?8)",
            params![basis.key,basis.ordinal,sequence,proposal.to_string(),hash,i64::MAX,basis.actor,now,format!("case-handoff:{case}:{}",basis.version)])?;
        let mut manifest=json!({"schema_version":1,"work_type":"leader_planning","task_id":basis.task,
            "workspace_id":basis.workspace,"project_id":basis.project,"scope_version":basis.scope,
            "attribution_version":sequence,"attribution_digest":hash,"objective":basis.title,"stories":[],"assets":[],
            "role_guidance":super::role_skills::guidance(tx,&basis.workspace,"test-leader"),"case_basis":snapshot,"basis_digest":hash,"activities":activities,"target_environment":"synthetic-local",
            "limits":{"planning_only":true,"execution_authority":false}});
        if let Some(skill)=super::role_skills::issue(tx,&basis.workspace,Some(&basis.project),"test-leader",&format!("{}:{}",basis.task,sequence),now){
            if let Some(link)=tx.query_row("SELECT linked_story FROM native_skill_reads WHERE case_id=? AND role='master' GROUP BY case_id HAVING count(DISTINCT linked_story)=1",[case],|row|row.get::<_,String>(0)).optional()? {
                manifest["linked_story"]=json!(link);
            }
            if std::env::var_os("SPECUS_NATIVE_POLICY").is_none() || manifest["linked_story"].is_string(){manifest["role_skill"]=skill;}
        }
        let manifest=serde_json::to_string(&manifest)?;
        let fingerprint=digest(manifest.as_bytes());
        tx.execute("INSERT INTO master_planning_work(intake_key,ordinal,attribution_version,task_id,scope_version,
            manifest,digest,created_by,created_at,state) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,'ready')",
            params![basis.key,basis.ordinal,sequence,basis.task,basis.scope,manifest,fingerprint,basis.actor,now])?;
        let work=tx.last_insert_rowid();
        tx.execute("INSERT INTO master_case_planning_basis VALUES(?1,?2,?3,?4,?5)",
            params![work,case,basis.version,basis.material,hash])?;
        tx.execute("INSERT INTO workspace_authorization_audit(at,principal_id,channel,workspace_id,project_id,
            object_kind,object_id,object_version,action,outcome,reason)
            VALUES(?1,?2,'workbench',?3,?4,'task',?5,?6,'master_case.handoff','allowed','original authorized case materials frozen')",
            params![now,operator,basis.workspace,basis.project,basis.task.to_string(),basis.version])?;
        Ok(json!({"work_id":work,"task_id":basis.task,"case_id":case,"manifest_digest":fingerprint}))
}
pub(super) fn supplement(tx:&rusqlite::Transaction<'_>,case:i64,actor:&str,task:i64,version:i64,
    build:&str,scope:&str,source:Option<&str>,operation:&str,now:i64)->Result<bool,Error>{
    let basis=match Basis::read(tx,case,task) {
        Ok(basis)=>basis,
        Err(Error::NotFound | Error::Conflict(_) | Error::Forbidden(_))=>return Ok(false),
        Err(error)=>return Err(error),
    };
    if basis.actor!=actor || basis.version!=version {return Ok(false);}
    let resume=basis.build.is_empty() && basis.policy.is_some() && !build.trim().is_empty()
        && basis.range==scope && !matches!(build,"未知"|"待定"|"无"|"不限版本"|"当前部署版")
        && tx.query_row("SELECT EXISTS(SELECT 1 FROM master_case_planning_basis b JOIN master_planning_work w ON w.id=b.work_id
             JOIN master_planning_results r ON r.work_id=w.id AND r.manifest_digest=w.digest
             JOIN tasks t ON t.id=w.task_id AND t.status='received'
             WHERE b.case_id=? AND b.case_version=? AND w.state='ready' AND w.task_id=?
             AND json_extract(w.manifest,'$.activities[0].id')='case-scope'
             AND NOT EXISTS(SELECT 1 FROM master_case_activity_workers a WHERE a.case_id=b.case_id))",
             params![case,version,task],|r|r.get::<_,bool>(0))?;
    if !resume && basis.build!=build {return Ok(false);}
    match basis.permit(tx) {
        Ok(())=>(),
        Err(Error::NotFound | Error::Forbidden(_))=>return Ok(false),
        Err(error)=>return Err(error),
    }
    let old=basis.activities();
    let updated=Basis{range:scope.to_owned(),..basis};
    let next=updated.activities();
    let same_activities=old[0]["id"]=="functional" && next[0]["id"]=="functional"
        && old[1]["id"]=="performance" && next[1]["id"]=="performance";
    let first_function=old[0]["state"]=="blocked" && next[0]["state"]=="ready"
        && old[1]["state"]=="blocked" && old[1]==next[1];
    let add_performance=old[0]==next[0] && old[1]["state"]=="blocked" && next[1]["state"]=="ready";
    if !resume && (!same_activities || !(first_function || add_performance)) {return Ok(false);}
    // Keep the first activity work intact. If the prior planning turn is still unresolved,
    // the replacement stays fenced until Inspector evidence reconciles the old process.
    let unfinished:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM master_case_planning_basis b
        JOIN master_planning_work w ON w.id=b.work_id AND w.state='ready'
        WHERE b.case_id=?1 AND NOT EXISTS(SELECT 1 FROM master_planning_results r WHERE r.work_id=b.work_id))",
        [case],|r|r.get(0))?;
    if unfinished {
        let added=tx.execute("INSERT INTO master_pending_supplements
            (case_id,work_id,actor,expected_version,build,scope,source,operation,received_at)
            SELECT b.case_id,b.work_id,?2,?3,?4,?5,?6,?7,?8 FROM master_case_planning_basis b
            JOIN master_planning_work w ON w.id=b.work_id AND w.state='ready'
            WHERE b.case_id=?1 AND b.case_version=?3 AND w.task_id=?9
            ON CONFLICT(case_id) DO NOTHING",
            params![case,actor,version,build,scope,source,operation,now,task])?;
        return Ok(added==1);
    }
    let fingerprint=digest(&serde_json::to_vec(&(case,version,build,scope,source))?);
    tx.execute("INSERT INTO master_case_material_updates VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)",
        params![case,operation,fingerprint,version+1,actor,build,scope,source,now])?;
    tx.execute("UPDATE master_cases SET version=version+1 WHERE id=?1",[case])?;
    freeze(tx,Basis::read(tx,case,task)?,actor,now)?;
    Ok(true)
}

pub(super) fn issue_activity_worker(tx:&rusqlite::Transaction<'_>,work:i64,project_manifest:&Value,
    activity:&str,objective:&str,expectation:&str,proposal_digest:&str,now:i64)->Result<(),Error>{
    if !matches!(activity,"functional"|"performance"|"case-scope"|"browser-retest") && !activity.starts_with("browser-followup-") && !activity.starts_with("leader-assist-"){return Ok(());}
    let (case,parent,workspace,project,actor,build,legacy,policy_version):
        (i64,i64,String,String,String,String,String,i64)=tx.query_row(
        "SELECT b.case_id,w.task_id,i.workspace_id,s.delivery_project_id,i.principal_id,u.target_build,
            m.legacy_project_id,p.policy_version
         FROM master_case_planning_basis b JOIN master_planning_work w ON w.id=b.work_id
         JOIN master_cases c ON c.id=b.case_id JOIN master_intakes i USING(intake_key)
         JOIN master_case_material_updates u ON u.case_id=b.case_id AND u.version=b.material_version
         JOIN task_scopes s ON s.task_id=w.task_id AND s.scope_version=w.scope_version AND s.workspace_id=i.workspace_id
         JOIN workspace_projects p ON p.workspace_id=s.workspace_id AND p.id=s.delivery_project_id AND p.status='active'
         JOIN workspace_legacy_projects m ON m.workspace_id=p.workspace_id AND m.delivery_project_id=p.id
         WHERE b.work_id=?1 AND b.case_version=c.version AND w.state='ready'",
        [work],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?,r.get(6)?,r.get(7)?)),
    ).optional()?.ok_or(STALE)?;
    super::task_lifecycle::ensure_dispatch(tx,parent)?;
    if activity=="case-scope" && matches!(project_manifest["case_basis"]["execution_dependency"].as_str(),Some("build_pending"|"deployment_pending")){return Ok(())}
    if !build.is_empty() && project_manifest["case_basis"]["target_build"]!=build || project_manifest["target_environment"]!="synthetic-local" {
        return Err(STALE);
    }
    #[cfg(test)]
    let assets=include!("../../fixtures/legacy_assets.rs");
    #[cfg(not(test))]
    let assets:Vec<crate::model::Asset>=Vec::new();
    // The ready child is the durable per-activity mailbox. Both claim and restart
    // read its immutable baseline; the events carry no conversation text.
    let mut payload=serde_json::from_str::<Value>(expectation).unwrap_or(Value::Null);
    let shared=payload["kind"]=="agent-exec-v1";
    let encoded;
    let expectation=if shared {
        let (rev,previous):(i64,Option<i64>)=tx.query_row("SELECT count(*)+1,max(task_id) FROM master_case_activity_workers WHERE work_id=?",[work],|r|Ok((r.get(0)?,r.get(1)?)))?;
        let basis=&project_manifest["case_basis"];
        let context=json!({"revision":rev,"previous_child":previous,"scope":"case-scope",
            "activity":activity,"work_id":work,"parent_task":parent,"workspace":workspace,"project_id":project,
            "environment":project_manifest["target_environment"],"target":payload["target"],"target_build":build,
            "version_policy":basis["basis_detail"]["version_policy"],"test_scope":basis["test_scope"],
            "reference_urls":payload["reference_urls"],"decision":payload["leader_guidance"],
            "source":{"case_id":case,"plan_digest":proposal_digest,"basis_digest":digest(basis.to_string().as_bytes())},
            "issuer":"test-leader","status":"ready"});
        payload["context_digest"]=json!(digest(context.to_string().as_bytes()));
        payload["shared_context"]=context;
        if payload["previously_verified"].is_array() {
            payload["previously_verified"]=json!(super::shared_case_actions::prior_checks(tx,work,&payload)?);
        }
        encoded=payload.to_string();
        encoded.as_str()
    }else{expectation};
    let manifest=serde_json::to_string(&crate::model::Manifest{digest:digest(&serde_json::to_vec(&assets)?),assets})?;
    tx.execute("INSERT INTO tasks(project_id,source,external_id,objective,status,created_at,role_id,expectation,manifest)
        VALUES(?1,'master-activity-plan',?2,?3,'ready',?4,'test-worker',?5,?6)",
        params![legacy,format!("case:{case}:activity:{activity}"),objective,now,expectation,manifest])?;
    let child=tx.last_insert_rowid();
    super::workspace_scope::ensure_new_task_scope(tx,child,&workspace,Some(&project))?;
    tx.execute("INSERT INTO workspace_task_baselines VALUES(?1,1,?2,?3,?4,?5,'synthetic-local',?6,?7,?8,?9)",
        params![child,workspace,project,policy_version,build,expectation,manifest,actor,now])?;
    tx.execute("INSERT INTO master_case_activity_workers VALUES(?1,?2,?3,?4,?5)",params![case,activity,work,child,proposal_digest])?;
    tx.execute("INSERT INTO task_lifecycle_exclusive_children VALUES(?1,?2,?3)",params![child,parent,now])?;
    if shared {
        super::event(tx,parent,None,"shared_context_published",now)?;
        super::event(tx,child,None,"shared_context_ready",now)?;
    }
    super::event(tx,child,None,"master_activity_work_ready",now)?;
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Admission {
    generation:i64,
    manifest_digest:String,
}

impl Store {
    pub(crate) fn admit_case_planner(&mut self,token:&str,work:i64,input:Admission,now:i64)->Result<(),Error>{
        let identity=self.enrolled_inspector(token)?;
        let hash=digest(token.as_bytes());
        let tx=self.db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let eligible:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM master_planning_leases l
            JOIN master_case_planning_basis b ON b.work_id=l.work_id
            JOIN execution_nodes n ON n.id=l.runner_id AND n.planner_manifest=1 AND n.state='active'
            JOIN execution_node_inspector_readiness r ON r.node_id=n.id AND r.token_sha256=?5
            JOIN execution_node_credentials c ON c.token_sha256=l.binding_digest AND c.node_id=n.id
                AND c.component='runner' AND c.revoked_at IS NULL
            WHERE l.work_id=?1 AND l.generation=?2 AND l.manifest_digest=?3 AND l.runner_id=?4
              AND r.seen_at BETWEEN ?6-12 AND ?6 AND l.expires_at>?6)",
            params![work,input.generation,input.manifest_digest,identity.runner_id,hash,now],|r|r.get(0))?;
        if !eligible {return Err(DENIED);}
        tx.execute("INSERT INTO master_case_planning_admissions VALUES(?1,?2,?3,?4)
            ON CONFLICT(work_id,generation) DO NOTHING",params![work,input.generation,hash,now])?;
        tx.commit()?;
        Ok(())
    }
}

pub(super) fn assert_admitted(db:&Connection,work:i64,generation:i64,runner:&str,now:i64)->Result<(),Error>{
    let valid:bool=db.query_row("SELECT EXISTS(SELECT 1 FROM master_case_planning_admissions a
        JOIN execution_node_inspector_readiness r ON r.node_id=?3 AND r.token_sha256=a.inspector_digest
        JOIN execution_node_credentials c ON c.token_sha256=a.inspector_digest AND c.node_id=r.node_id
          AND c.component='inspector' AND c.revoked_at IS NULL
        WHERE a.work_id=?1 AND a.generation=?2 AND r.seen_at BETWEEN ?4-12 AND ?4)",
        params![work,generation,runner,now],|row|row.get(0))?;
    if !valid {return Err(DENIED);}
    Ok(())
}

// Apply once after the functional child exists. Recheck authority and scope.
pub(super) fn resume_increment(tx:&rusqlite::Transaction<'_>,work:i64,now:i64)->Result<(),Error>{
    let pending:Option<(i64,String,i64,i64,String,String,Option<String>,String)>=tx.query_row(
        "SELECT p.case_id,p.actor,w.task_id,p.expected_version,p.build,p.scope,p.source,p.operation
         FROM master_pending_supplements p JOIN master_planning_work w ON w.id=p.work_id
         JOIN master_case_activity_workers a ON a.work_id=w.id AND a.activity_id='functional'
         WHERE p.work_id=?1 AND p.status='pending'",[work],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,
         r.get(3)?,r.get(4)?,r.get(5)?,r.get(6)?,r.get(7)?))).optional()?;
    if let Some((case,actor,task,version,build,scope,source,op))=pending {
        let ok=supplement(tx,case,&actor,task,version,&build,&scope,source.as_deref(),&op,now)?;
        tx.execute("UPDATE master_pending_supplements SET status=?2 WHERE work_id=?1",
            params![work,if ok {"applied"}else{"stale"}])?;
    }
    Ok(())
}

pub(super) fn summary(db:&Connection,parent:i64)->Result<Option<Value>,Error>{
    let row:Option<String>=db.query_row("SELECT summary FROM master_case_completions e
      JOIN master_cases c ON c.id=e.case_id AND c.version=e.case_version WHERE e.task_id=?",
      [parent],|r|r.get(0)).optional()?;
    Ok(row.map(|s|serde_json::from_str(&s)).transpose()?)
}

#[cfg(not(test))]
pub(super) fn settle(_: &rusqlite::Transaction<'_>,_: &std::path::Path,_:i64,_:i64)->Result<(),Error>{Ok(())}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct NormalExit {
    work_id:i64, generation:i64, manifest_digest:String, observed_at:i64,
    exit_code:i32, evidence:String, runner_id:String, inspector_id:String
}
impl Store {
 pub(crate) fn normal_exit(&mut self,token:&str,x:NormalExit,now:i64)->Result<(),Error>{
    let who=self.enrolled_inspector(token)?;
    if x.runner_id!=who.runner_id || x.inspector_id!=who.inspector_id || x.exit_code!=0 ||
        x.observed_at>now || x.evidence.len()!=64 || !x.evidence.bytes().all(|b|b.is_ascii_hexdigit()){return Err(DENIED)}
    let hash=digest(token.as_bytes());
    let tx=self.db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let valid:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM master_planning_leases l
       JOIN master_case_planning_admissions a USING(work_id,generation)
       JOIN team_plan_proof r USING(work_id,generation,manifest_digest)
       WHERE l.work_id=?1 AND l.generation=?2 AND l.runner_id=?3 AND l.manifest_digest=?4 AND a.inspector_digest=?5
         AND l.accepted_at<=?6 AND r.submitted_at<=?6
         AND NOT EXISTS(SELECT 1 FROM master_planning_leases t WHERE t.work_id=?1 AND t.generation>?2)
         AND NOT EXISTS(SELECT 1 FROM master_planning_stop_commands t WHERE t.work_id=?1 AND t.generation=?2))",
       params![x.work_id,x.generation,x.runner_id,x.manifest_digest,hash,x.observed_at],|r|r.get(0))?;
    if !valid{return Err(STALE)}
    tx.execute("INSERT INTO team_normal_exits VALUES(?,?,?,?,?,?) ON CONFLICT(work_id,generation) DO NOTHING",
       params![x.work_id,x.generation,hash,x.evidence,x.observed_at,now])?;
    if !tx.query_row("SELECT EXISTS(SELECT 1 FROM team_normal_exits WHERE work_id=? AND generation=? AND evidence=? AND observed_at=?)",
       params![x.work_id,x.generation,x.evidence,x.observed_at],|r|r.get::<_,bool>(0))?{return Err(STALE)}
    tx.execute_batch("SAVEPOINT repair_plan")?;
    match super::master_project_planning::reconcile_team_plan(&tx,x.work_id,x.generation,now) {
        Ok(())=>tx.execute_batch("RELEASE repair_plan")?,
        Err(Error::Forbidden(_)|Error::Conflict(_)|Error::NotFound)=>tx.execute_batch("ROLLBACK TO repair_plan; RELEASE repair_plan")?,
        Err(e)=>return Err(e)
    }
    tx.commit()?;
    Ok(())
 }
}

#[cfg(test)]
mod browser_target_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn structured_entry_is_not_a_reference(){
        let mut m=json!({"target_environment":"synthetic-local","activities":[{"id":"case-scope","state":"ready"}],
          "case_basis":{"workspace_id":"port","version_policy":"any","execution_dependency":"observe_at_runtime",
          "objective":"Explore","test_scope":"smoke","basis_detail":{"authoritative_basis":"https://example.org/spec"}}});
        assert!(agent_exec_targets(&m).is_none());
        let url="http://127.0.0.1:8118/chart?workspace=port#tides";
        m["case_basis"]["basis_detail"]["target_object"]=json!(url);
        assert_eq!(agent_exec_targets(&m),Some((url.into(),vec!["https://example.org/spec".into()],false)));
        m["case_basis"]["workspace_id"]=json!("other");
        assert!(agent_exec_targets(&m).is_none());
    }

    #[test]
    fn extracts_local_workbench_url_with_cjk_punctuation_and_doc_url() {
        let m = json!({
            "target_environment": "synthetic-local",
            "activities": [{"id": "case-scope", "state": "ready"}],
            "case_basis": {
                "workspace_id": "system-test-ws",
                "version_policy": "deployed",
                "execution_dependency": "observe_at_runtime",
                "objective": "测试一下 specus 的持续改进 特性；https://alidocs.dingtalk.com/i/nodes/DnRL6jAJM7YnGvNZiOlX4kK9WyMoPYe1?utm_scene=person_space ；测试地址：http://127.0.0.1:8791/workbench?workspace=system-test-ws#evolution"
            }
        });
        assert_eq!(
            browser_target(&m).as_deref(),
            Some("http://127.0.0.1:8791/workbench?workspace=system-test-ws#evolution")
        );
    }

    #[test]
    fn rejects_multiple_conflicting_local_workbench_urls() {
        let m = json!({
            "target_environment": "synthetic-local",
            "activities": [{"id": "case-scope", "state": "ready"}],
            "case_basis": {
                "workspace_id": "system-test-ws",
                "version_policy": "deployed",
                "execution_dependency": "observe_at_runtime",
                "objective": "测试 http://127.0.0.1:8791/workbench?workspace=system-test-ws#tasks 和 http://127.0.0.1:8791/workbench?workspace=system-test-ws#evolution"
            }
        });
        assert_eq!(browser_target(&m), None);
    }

    #[test]
    fn routes_evolution_and_prd_to_agent_exec_v1_not_legacy_tasks() {
        let m = json!({
            "target_environment": "synthetic-local",
            "activities": [{"id": "case-scope", "state": "ready"}],
            "case_basis": {
                "workspace_id": "system-test-ws",
                "version_policy": "deployed",
                "execution_dependency": "observe_at_runtime",
                "objective": "测试一下 specus 的持续改进 特性；https://alidocs.dingtalk.com/i/nodes/DnRL6jAJM7YnGvNZiOlX4kK9WyMoPYe1?utm_scene=person_space ；测试地址：http://127.0.0.1:8791/workbench?workspace=system-test-ws#evolution"
            }
        });
        let (target, refs, legacy) = agent_exec_targets(&m).expect("should match agent_exec_v1");
        assert_eq!(target, "http://127.0.0.1:8791/workbench?workspace=system-test-ws#evolution");
        assert_eq!(refs, vec!["https://alidocs.dingtalk.com/i/nodes/DnRL6jAJM7YnGvNZiOlX4kK9WyMoPYe1?utm_scene=person_space"]);
        assert!(!legacy);
    }

    #[test]
    fn all_routes_use_agent_contract() {
        let tasks_m = json!({
            "target_environment": "synthetic-local",
            "activities": [{"id": "case-scope", "state": "ready"}],
            "case_basis": {
                "workspace_id": "system-test-ws",
                "version_policy": "url",
                "execution_dependency": "observe_at_runtime",
                "objective": "探索 http://127.0.0.1:8791/workbench?workspace=system-test-ws#tasks"
            }
        });
        let (_, refs, legacy) = agent_exec_targets(&tasks_m).unwrap();
        assert!(refs.is_empty());
        assert!(!legacy);

        let ext_m = json!({
            "target_environment": "synthetic-local",
            "activities": [{"id": "case-scope", "state": "ready"}],
            "case_basis": {
                "workspace_id": "system-test-ws",
                "version_policy": "url",
                "execution_dependency": "observe_at_runtime",
                "objective": "测试 https://example.org/dashboard 页面加载"
            }
        });
        let (target, _, legacy) = agent_exec_targets(&ext_m).unwrap();
        assert_eq!(target, "https://example.org/dashboard");
        assert!(!legacy);
    }
}
