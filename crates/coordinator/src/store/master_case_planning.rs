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

fn valid_local_workbench_url(raw: &str, ws: &str) -> bool {
    let Ok(u) = reqwest::Url::parse(raw) else {
        return false;
    };
    if u.as_str() != raw
        || u.scheme() != "http"
        || u.host_str() != Some("127.0.0.1")
        || !u.username().is_empty()
        || u.password().is_some()
        || u.path() != "/workbench"
    {
        return false;
    }
    let mut has_workspace = false;
    for (k, v) in u.query_pairs() {
        let valid_val =
            (1..=64).contains(&v.len()) && v.bytes().all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b));
        if !valid_val {
            return false;
        }
        match k.as_ref() {
            "workspace" if v == ws && !has_workspace => has_workspace = true,
            "task" | "task_list_space" | "task_list_rows" | "task_list_focus" | "project"
            | "view" | "tab" | "case" | "subtask" | "panel" => {}
            _ => return false,
        }
    }
    has_workspace
        && u.fragment().is_some_and(|f| {
            !f.is_empty()
                && f.len() <= 64
                && f.bytes().all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
        })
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
    let ws = basis["workspace_id"].as_str()?;
    let mut local_targets = extract_urls(basis["objective"].as_str()?)
        .into_iter()
        .filter(|raw| valid_local_workbench_url(raw, ws));
    let target = local_targets.next()?;
    // Reject only when multiple conflicting local workbench targets appear.
    if local_targets.any(|other| other != target) {
        return None;
    }
    Some(target.to_owned())
}

pub(super) fn agent_exec_targets(manifest: &Value) -> Option<(String, Vec<String>, bool)> {
    let basis = &manifest["case_basis"];
    if !matches!(basis["version_policy"].as_str(), Some("url" | "any" | "deployed"))
        || basis["execution_dependency"] != "observe_at_runtime"
        || manifest["activities"][0]["id"] != "case-scope"
        || manifest["activities"][0]["state"] != "ready"
        || manifest["target_environment"] != "synthetic-local"
    {
        return None;
    }
    let objective = basis["objective"].as_str().unwrap_or("");
    let scope = basis["test_scope"].as_str().unwrap_or("");
    let mut all_urls: Vec<String> = Vec::new();
    for raw in extract_urls(objective).into_iter().chain(extract_urls(scope)) {
        if !all_urls.iter().any(|existing| existing == raw) {
            all_urls.push(raw.to_owned());
        }
    }
    if let Some(local_url) = browser_target(manifest) {
        let reference_urls: Vec<String> = all_urls
            .into_iter()
            .filter(|u| u != &local_url)
            .collect();
        let is_legacy_tasks_only = reqwest::Url::parse(&local_url)
            .ok()
            .is_some_and(|u| u.fragment() == Some("tasks"))
            && reference_urls.is_empty();
        return Some((local_url, reference_urls, is_legacy_tasks_only));
    }
    // General non-workbench HTTP(S) targets (unseen external URLs) also route to `agent-exec-v1`.
    let external_urls: Vec<String> = all_urls
        .into_iter()
        .filter(|raw| {
            reqwest::Url::parse(raw).ok().is_some_and(|u| {
                matches!(u.scheme(), "http" | "https")
                    && u.host_str().is_some_and(|h| h != "127.0.0.1" && h != "localhost")
            })
        })
        .collect();
    if external_urls.is_empty() {
        return None;
    }
    let primary = external_urls
        .iter()
        .find(|u| !u.contains("alidocs.dingtalk.com") && !u.contains("docs.dingtalk.com"))
        .or_else(|| external_urls.last())?
        .clone();
    let refs: Vec<String> = external_urls.into_iter().filter(|u| u != &primary).collect();
    Some((primary, refs, false))
}

pub(super) fn dispatch_browser(tx:&rusqlite::Transaction<'_>,runner:&str,binding:&str,origin:&str,now:i64)->Result<(),Error>{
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
        AND NOT EXISTS(SELECT 1 FROM master_case_activity_workers a WHERE a.work_id=w.id)
        AND json_extract(w.manifest,'$.case_basis.execution_dependency')='observe_at_runtime'")?;
    let rows=stmt.query_map(params![runner,binding],|r|Ok((r.get::<_,i64>(0)?,r.get::<_,i64>(1)?,r.get::<_,String>(2)?,r.get::<_,String>(3)?,r.get::<_,String>(4)?,r.get::<_,String>(5)?,r.get::<_,i64>(6)?)))?.collect::<Result<Vec<_>,_>>()?;
    for (work,parent,raw,hash,proposal,plan,generation) in rows {
        let m:Value=serde_json::from_str(&raw)?;
        let Some((url, reference_urls, use_legacy_explore)) = agent_exec_targets(&m) else { continue };
        let parsed_url = match reqwest::Url::parse(&url) {
            Ok(u) => u,
            Err(_) => continue,
        };
        if parsed_url.host_str() == Some("127.0.0.1") && parsed_url.origin().ascii_serialization() != origin {
            continue;
        }
        if digest(raw.as_bytes())!=hash || verify_work(tx,work,parent,&m)?.is_none(){return Err(STALE)}
        let workspace_id = m["workspace_id"].as_str().ok_or(STALE)?;
        let project_id = m["project_id"].as_str().ok_or(STALE)?;
        if super::project_execution_nodes::rank_planner(tx, workspace_id, project_id, runner, true, now)?.is_none(){continue}
        let items=super::master_project_planning::checked_proposal(work,generation,&hash,&proposal,&plan)?;
        let [item]=items.as_slice() else{continue};
        if item["activity_id"]!="case-scope" || item["checks"].as_array().is_some_and(|a|!a.is_empty()){continue}
        let spec = if use_legacy_explore {
            json!({
                "kind": "workbench-explore-v1",
                "target": url,
                "work_id": work,
                "generation": generation,
                "plan_digest": plan,
                "expectation": item["expectation"],
                "workspace": workspace_id,
            })
        } else {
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
        issue_activity_worker(tx,work,&m,"case-scope",item["objective"].as_str().ok_or(STALE)?,&spec.to_string(),&plan,now)?;
    }
    Ok(())
}

const STEPS:[&str;5]=["bound/all","bound/presale","bound/regular","unbound/all","unselected/all"];
pub(super) fn auto_dispatch(tx:&rusqlite::Transaction<'_>,work_id:i64,manifest:&Value,objective:&str,
    expectation:&str,checks:Vec<String>,proposal_digest:&str,now:i64,legacy:bool)->Result<Option<Value>,Error>{
    let c=&manifest["case_basis"];
    // Browser / generic agent-exec work runs through the owner's capability heartbeat after Inspector reconciles exit.
    if browser_target(manifest).is_some() || agent_exec_targets(manifest).is_some() {return Ok(None)}
    // A planning result is durable even when its executable order probe has no build yet.
    if c["target_build"].is_null() && c["execution_dependency"].is_string() {return Ok(None)}
    let scope=c["test_scope"].as_str().unwrap_or_default();
    if manifest["target_environment"]!="synthetic-local" || manifest["activities"][0]["id"]!="case-scope"
        || manifest["activities"][0]["state"]!="ready" || !scope.contains("海外店铺") || !scope.contains("订单") {
        return if checks.is_empty(){Ok(None)}else{Err(STALE)}
    }
    let mut contract=json!({"kind":"membership-orders-local-v1","target_build":c["target_build"],"expectation":expectation,
        "plan_digest":proposal_digest,"work_id":work_id});
    if checks.is_empty(){
        if !legacy || !objective.contains("tmall_i18n") || !objective.contains("is_presale") || !objective.contains("订单"){return Ok(None)}
    } else {
        if checks.len()!=STEPS.len() || !STEPS.iter().all(|step|checks.iter().any(|s|s==step)){return Err(STALE)}
        contract["checks"]=json!(checks);
    }
    let spec=contract.to_string();
    let case=c["case_id"].as_i64().ok_or(STALE)?;
    let lookup=||tx.query_row("SELECT a.task_id FROM master_case_activity_workers a JOIN tasks t ON t.id=a.task_id
        WHERE a.case_id=?1 AND a.activity_id='case-scope' AND a.work_id=?2 AND a.proposal_digest=?3
        AND t.expectation=?4",params![case,work_id,proposal_digest,spec],|r|r.get::<_,i64>(0)).optional();
    let old=lookup()?;
    if old.is_none(){
        issue_activity_worker(tx,work_id,manifest,"case-scope",objective,&spec,proposal_digest,now)?;
    }
    let worker=lookup()?.ok_or(STALE)?;
    Ok(Some(json!({"case_id":case,"task_id":c["task_id"],"work_id":work_id,"worker_task_id":worker,"reused":old.is_some()})))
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
    // Only the built-in observer may run against a typed local refund plan.
    // Planner output never supplies executable bytes or an observer location.
    let latency = activity == "performance" && serde_json::from_str::<Value>(expectation).is_ok_and(|v|{
        let (Some(order),Some(refund))=(v["order_id"].as_str(),v["refund_id"].as_str()) else{return false};
        [order,refund].iter().all(|s| !s.is_empty() && s.len()<=64 && s.bytes().all(|b|b.is_ascii_alphanumeric()||b"-_".contains(&b)))
            && v==serde_json::json!({"kind":"refund_latency_probe_v1","target_build":build,"order_id":order,"refund_id":refund})
    });
    let assets = if latency || activity == "functional"
        && serde_json::from_str::<crate::refund_rule::RefundAssertion>(expectation)
            .is_ok_and(|a| a.valid())
    {
        let observer = if latency {
            crate::model::Asset {
                id: "refund-latency-observer".into(), version:"1".into(), kind:None,
                digest: digest(include_bytes!("../../../../scripts/observe-refund-latency.mjs")),
            }
        } else {crate::model::Asset {
            id: "refund-web-observer".into(), version: "1".into(), kind: None,
            digest: digest(include_bytes!("../../../../scripts/observe-refund.mjs")),
        }};
        if !super::asset_catalog::catalog_manifest_usable(tx, &legacy, std::slice::from_ref(&observer))? {
            return Err(STALE);
        }
        vec![observer]
    } else { Vec::new() };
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

pub(super) fn settle(tx:&rusqlite::Transaction<'_>,root:&std::path::Path,child:i64,now:i64)->Result<(),Error>{
    let row=tx.query_row("SELECT b.case_id,b.case_version,w.task_id,w.id,w.manifest,w.digest,r.proposal_digest,
        t.expectation,a.id,a.generation,a.outcome,a.evidence FROM master_case_activity_workers x
        JOIN master_case_planning_basis b ON b.work_id=x.work_id AND b.case_id=x.case_id
        JOIN master_planning_work w ON w.id=b.work_id AND w.state='ready'
        JOIN master_planning_results r ON r.work_id=w.id AND r.manifest_digest=w.digest AND r.proposal_digest=x.proposal_digest
        JOIN master_planning_leases l ON l.work_id=w.id AND l.generation=r.generation AND l.accepted_at IS NOT NULL
        JOIN task_lifecycle_exclusive_children k ON k.parent_task_id=w.task_id AND k.child_task_id=x.task_id
        JOIN tasks t ON t.id=x.task_id AND t.status='submitted' AND t.role_id='test-worker'
        JOIN attempts a ON a.task_id=t.id AND a.status='submitted' AND a.outcome=t.outcome
        JOIN execution_node_attempt_admissions e ON e.attempt_id=a.id
        WHERE x.task_id=? AND x.activity_id='case-scope' AND a.outcome IN ('passed','failed')
        AND a.generation=(SELECT max(generation) FROM attempts WHERE task_id=t.id)
        AND NOT EXISTS(SELECT 1 FROM master_case_completions WHERE case_id=x.case_id)
        AND NOT EXISTS(SELECT 1 FROM shared_delivery_history WHERE task_id=w.task_id)
        AND NOT EXISTS(SELECT 1 FROM task_lifecycle_exclusive_children WHERE parent_task_id=w.task_id AND child_task_id<>t.id)",
        [child],|r|Ok((r.get::<_,i64>(0)?,r.get::<_,i64>(1)?,r.get::<_,i64>(2)?,r.get::<_,i64>(3)?,
            r.get::<_,String>(4)?,r.get::<_,String>(5)?,r.get::<_,String>(6)?,r.get::<_,String>(7)?,
            r.get::<_,i64>(8)?,r.get::<_,i64>(9)?,r.get::<_,String>(10)?,r.get::<_,String>(11)?))).optional()?;
    let Some((case,version,parent,work,raw,hash,plan,contract,attempt,generation,outcome,evidence))=row else{return Ok(())};
    let manifest:Value=serde_json::from_str(&raw)?;
    let spec:Value=serde_json::from_str(&contract)?;
    if digest(raw.as_bytes())!=hash || manifest["target_environment"]!="synthetic-local"
        || manifest["activities"].as_array().map(Vec::len)!=Some(1) || manifest["activities"][0]["id"]!="case-scope"
        || spec["kind"]!="membership-orders-local-v1" || spec["plan_digest"]!=plan || spec["work_id"]!=work
        || spec["target_build"]!=manifest["case_basis"]["target_build"] {return Ok(())}
    match verify_work(tx,work,parent,&manifest){
        Ok(Some(_))=>(), Ok(None)|Err(Error::Forbidden(_)|Error::Conflict(_)|Error::NotFound)=>return Ok(()),
        Err(e)=>return Err(e)
    }
    super::task_lifecycle::ensure_dispatch(tx,parent)?;
    let entries:Vec<crate::model::Evidence>=serde_json::from_str(&evidence)?;
    let [file]=entries.as_slice() else{return Ok(())};
    let bytes=super::review::read_registered_evidence(tx,root,attempt,file)?;
    let Ok(report)=serde_json::from_slice::<Value>(&bytes) else{return Ok(())};
    let obs=&report["observations"];
    if report["execution_kind"]!="synthetic_membership_orders" || report["business_execution_performed"]!=true
        || report["task_id"]!=child || report["attempt_id"]!=attempt || report["generation"]!=generation
        || report["outcome"]!=outcome || obs["environment"]!="synthetic-local" || obs["profile"]!=spec{return Ok(())}
    let Some(rows)=obs["checks"].as_array() else{return Ok(())};
    if rows.len()!=STEPS.len(){return Ok(())}
    let mut passed=0;
    for (step,(ids,cents)) in STEPS.iter().zip([(vec![1,2,3],3475),(vec![1,3],2225),(vec![2],1250),(vec![],0),(vec![],0)]){
        let (shop,mode)=step.split_once('/').ok_or(STALE)?;
        let Some(row)=rows.iter().find(|x|x["shop"]==shop && x["mode"]==mode) else{return Ok(())};
        let expected=json!({"ids":ids,"count":ids.len(),"amount_cents":cents});
        let ok=row["actual"]==expected;
        if row["expected"]!=expected || row["passed"]!=ok{return Ok(())}
        if ok {passed+=1;}
    }
    if (passed==rows.len())!=(outcome=="passed"){return Ok(())}
    let observed=rows.first().and_then(|v|v["observed_build"].as_str()).filter(|b|!b.is_empty()
        && spec["target_build"]==*b && rows.iter().all(|v|v["observed_build"]==*b));
    let summary=json!({"observed_build":observed,"actor":"system:order-evidence-v1","environment":"synthetic-local","outcome":outcome,
        "passed":passed,"total":rows.len(),"evidence_digest":file.digest,"plan_digest":plan,"completed_at":now});
    if tx.execute("UPDATE tasks SET status='submitted',outcome=? WHERE id=? AND status='received'",params![outcome,parent])?!=1{return Err(STALE)}
    tx.execute("INSERT INTO master_case_completions VALUES(?,?,?,?,?,?,?)",params![case,version,parent,work,attempt,summary.to_string(),now])?;
    super::event(tx,parent,None,"system_order_evidence_settled",now)?;
    Ok(())
}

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
    fn keeps_pure_tasks_route_backward_compatible_and_routes_external_urls() {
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
        assert!(legacy);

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
