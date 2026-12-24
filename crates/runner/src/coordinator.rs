use std::{env, fs, io::Read, path::Path, time::Duration};

use reqwest::{
    StatusCode, Url,
    blocking::{Client, Response},
    redirect::Policy,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::{
    Result,
    manifest_envelope::{Envelope, VERSION as MANIFEST_ENVELOPE_VERSION},
    role_load::{ArtifactKind, Receipt},
};

const MAX_RESPONSE_BYTES: u64 = 1024 * 1024;
pub const WORKER_ROLE: &str = "test-worker";
pub const REPEAT_ROLE: &str = "test-repeator";

pub struct Coordinator {
    client: Client,
    base_url: Url,
    token: String,
    runner_id: String,
}

#[derive(Deserialize)]
pub struct Claim {
    pub task_id: i64,
    pub workspace_execution: Option<WorkspaceExecution>,
    #[serde(default)]
    pub runtime_order_resources: Vec<i64>,
    #[serde(default)]
    pub runtime_fixture_tool: bool,
    pub tool_scope: Option<FixtureScope>,
    pub project_id: String,
    pub objective: String,
    pub expectation: String,
    pub attempt_id: i64,
    pub generation: i64,
    pub lease_expires_at: i64,
    #[serde(default = "default_role")]
    pub role_id: String,
    pub manifest: Manifest,
    #[serde(default)]
    pub repeat_context: Option<RepeatContext>,
    pub defect_context: Option<DefectContext>,
    pub seal_context: Option<SealContext>,
    pub impact_context: Option<ImpactContext>,
}

#[derive(Deserialize)]
pub struct FixtureScope {
    pub resource_id:i64,
    pub tool_id:String,
    pub tool_version:String,
}

#[derive(Deserialize)]
pub struct WorkspaceExecution {
    pub target_build: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DefectContext {
    pub defect_id: i64,
    pub source_task_id: i64,
    pub source_attempt_id: i64,
    pub target_build_id: String,
    pub scenario: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SealContext {
    pub regression_id: i64,
    pub defect_id: i64,
    pub source_task_id: i64,
    pub source_attempt_id: i64,
    pub target_build_id: String,
    pub scenario: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ImpactContext {
    pub assessment_build_id: i64,
    pub defect_id: i64,
    pub source_task_id: i64,
    pub source_attempt_id: i64,
    pub target_build_id: String,
    pub scenario: String,
}

#[derive(Deserialize, Serialize)]
pub struct RepeatContext {
    pub source_task_id: i64,
    pub source_attempt_id: i64,
    pub period_due_at: i64,
}

#[derive(Deserialize)]
pub struct Manifest {
    pub digest: String,
    pub assets: Vec<Asset>,
    #[serde(default = "default_role")]
    pub role_id: String,
    pub envelope: Option<Envelope>,
}

#[derive(Deserialize, Serialize)]
pub struct Asset {
    pub id: String,
    pub version: String,
    pub digest: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<ArtifactKind>,
}

#[derive(Serialize)]
pub struct Evidence {
    pub reference: String,
    pub digest: String,
}

impl Coordinator {
    // Persist the exact authorized request before I/O. No credentials or arbitrary URLs in the journal.
    fn reports(&self)->Option<std::path::PathBuf>{
        env::var_os("RUNNER_DATA_DIR").filter(|p|!p.is_empty()).map(|p|Path::new(&p).join("pending-results").join(format!("{:x}",Sha256::digest(format!("{}:{}",self.base_url,self.runner_id)))))
    }
    fn durable_post(&self,lane:&str,id:i64,body:&Value)->Result<Response>{
        use std::io::Write;
        let mut pending=None;
        if let Some(dir)=self.reports(){
            fs::create_dir_all(&dir)?;
            let data=serde_json::to_vec(&json!({"lane":lane,"id":id,"body":body}))?;
            let name=format!("{:x}",Sha256::digest(&data));
            let tmp=dir.join(format!("{}.{}.tmp",name,std::process::id()));
            let path=dir.join(format!("{}.json",name));
            let mut file=fs::File::create(&tmp)?;
            file.write_all(&data)?;file.sync_all()?;drop(file);
            fs::rename(tmp,&path)?;
            pending=Some(path);
        }
        let op=if lane=="attempts"{"submit"}else{"result"};
        let response=self.post(&["v1",lane,&id.to_string(),op],body)?;
        if response.status()==StatusCode::OK {if let Some(p)=pending {let _=fs::remove_file(p);}}
        Ok(response)
    }
    pub fn flush_reports(&self)->Result<()>{
        let Some(dir)=self.reports() else{return Ok(())};
        if !dir.exists(){return Ok(())}
        for entry in fs::read_dir(dir)?{
            let file=entry?;
            if !file.file_type()?.is_file() || file.path().extension().and_then(|s|s.to_str())!=Some("json"){continue}
            // Skip the writer's normal request. Replays have the original generation and exact body.
            if file.metadata()?.modified()?.elapsed().unwrap_or_default().as_secs()<10{continue}
            let bytes=fs::read(file.path())?;
            if file.file_name()!=std::ffi::OsString::from(format!("{:x}.json",Sha256::digest(&bytes))){continue}
            let record:Value=serde_json::from_slice(&bytes)?;
            let Some(id)=record["id"].as_i64() else{continue};
            let lane=record["lane"].as_str().unwrap_or_default();
            let op=match lane{"attempts"=>"submit","master-planning"|"master-direct-planning"=>"result",_=>continue};
            let r=self.post(&["v1",lane,&id.to_string(),op],&record["body"])?;
            match r.status(){
                StatusCode::OK=>{let _=fs::remove_file(file.path());},
                StatusCode::CONFLICT|StatusCode::GONE|StatusCode::BAD_REQUEST=>{fs::rename(file.path(),file.path().with_extension("unconfirmed"))?;},
                _=>return Err("unconfirmed result retained".into())
            }
        }
        Ok(())
    }

    fn master_heartbeat(&self)->Result<()> {
        let heartbeat=self.post(&["v1","master-planning","heartbeat"], &json!({
            "environment":"synthetic-local","free_slots":1,"busy":false,"shared_context":true,"model_recovery":true,"live_routing":true,"scoped_citations":true,"corrected_context":true,"settled_actions":true,"priority_followup":true,"context_observer":true,"evidence_focus":true,"evidence_finalize":true,"workbench_origin":self.base_url.origin().ascii_serialization()
        }))?;
        check_status(&heartbeat,StatusCode::NO_CONTENT,"planning node heartbeat")
    }

    pub fn discover_master_planning(&self)->Result<()> {
        self.master_heartbeat()?;
        let response=self.post(&["v1","master-planning","available"],&json!({}))?;
        check_status(&response,StatusCode::OK,"master planning discovery")?;
        let offered:Value=read_json(response)?;
        let work=&offered["work"];
        if work.is_null() {return Ok(());}
        let id=work["work_id"].as_i64().ok_or("missing offered work id")?;
        let workspace=work["workspace_id"].as_str().ok_or("missing offered workspace")?;
        let digest=work["manifest_digest"].as_str().ok_or("missing offered manifest digest")?;
        self.accept_master_work(workspace,work["project_id"].as_str(),id,digest,true)
    }

    pub fn accept_master_planning(
        &self, workspace: &str, project: Option<&str>, id: i64, digest: &str,
    ) -> Result<()> {
        self.master_heartbeat()?;
        self.accept_master_work(workspace,project,id,digest,false)
    }

    fn accept_master_work(
        &self, workspace:&str,project:Option<&str>,id:i64,digest:&str,discovered:bool,
    )->Result<()> {
        let (endpoint, work_type) = if project.is_some() {
            ("master-planning", "leader_planning")
        } else {
            ("master-direct-planning", "workspace_direct_leader_planning")
        };
        let issue = self.post(&["v1", endpoint, "claims"], &json!({
            "work_id":id, "workspace_id":workspace, "project_id":project, "manifest_digest":digest
        }))?;
        if discovered && issue.status()==StatusCode::CONFLICT {return Ok(());}
        check_status(&issue, StatusCode::OK, "master planning claim")?;
        let lease: Value = read_json(issue)?;
        let bytes = lease["manifest_json"].as_str().ok_or("missing frozen planning manifest")?;
        let generation = lease["generation"].as_i64().filter(|n| *n > 0).ok_or("missing planning generation")?;
        let plan: Value = serde_json::from_str(bytes)?;
        if lease["work_id"] != id || lease["runner_id"] != self.runner_id
            || lease["manifest_digest"] != digest || sha256(bytes.as_bytes()) != digest
            || plan["schema_version"] != 1 || plan["work_type"] != work_type
            || plan["workspace_id"] != workspace || plan["project_id"] != json!(project)
            || plan["target_environment"] != "synthetic-local"
            || plan["limits"]["planning_only"] != true || plan["limits"]["execution_authority"] != false
            || !plan["assets"].as_array().is_some_and(Vec::is_empty)
            || (!plan["stories"].as_array().is_some_and(|stories| !stories.is_empty())
                && !(plan["case_basis"]["kind"]=="master_case_material"
                    && plan["case_basis"]["task_id"]==plan["task_id"]
                    && plan["case_basis"]["project_id"]==plan["project_id"]
                    && plan["basis_digest"].as_str().is_some_and(|value|value.len()==64))) {
            return Err("invalid scoped Master planning manifest".into());
        }
    let formal=plan["case_basis"].is_object();
    if formal && lease["planning_result"]["state"]=="planned" {
        println!("{}",lease["planning_result"]);
        return Ok(());
    }
    if formal && env::var("SPECUS_ENROLLED_PLANNER").as_deref()!=Ok("1") {
        return Err("case planning requires the enrolled independent Inspector".into());
    }
    #[cfg(windows)]
    if formal || env::var("RUNNER_MASTER_PLANNING_INSPECTOR").as_deref() == Ok("1") {
        let work = crate::master_planning_process::PlanningProcess {
            runner_id: self.runner_id.clone(),
            work_id: id,
            generation,
            manifest_digest: digest.into(),
            lease_expires_at: lease["lease_expires_at"].as_i64().ok_or("missing planning deadline")?,
            direct: project.is_none(),
        };
        let inspector = env::current_exe()?.with_file_name("runner-inspector.exe");
        let mut child = std::process::Command::new(inspector)
            .arg("master-supervise")
            .stdin(std::process::Stdio::piped())
            .spawn()?;
        let mut input = child.stdin.take().ok_or("planning Inspector input could not be opened")?;
        let sent = serde_json::to_writer(&mut input, &crate::master_planning_process::ManagedPlanningInput { process:work,manifest_json:bytes.into(),scope_only:lease["scope_only"]==true });
        drop(input);
        let status = child.wait()?;
        sent?;
        if !status.success() {
            return Err("planning Inspector observed a failed or stopped process".into());
        }
        return Ok(());
    }
    if formal {return Err("enrolled Planner process supervision requires Windows".into());}
    self.accept_master_stages(endpoint, id, generation, digest)
}

#[cfg(windows)]
pub fn accept_managed_master_work(&self) -> Result<()> {
    let mut bytes = Vec::new();
    std::io::stdin().take(MAX_RESPONSE_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_RESPONSE_BYTES {
        return Err("planning Inspector input exceeded its limit".into());
    }
    let input: crate::master_planning_process::ManagedPlanningInput = serde_json::from_slice(&bytes)?;
    let work = input.process;
    if !work.valid() || work.runner_id != self.runner_id
        || sha256(input.manifest_json.as_bytes()) != work.manifest_digest {
        return Err("invalid managed planning identity or manifest".into());
    }
    let endpoint = if work.direct { "master-direct-planning" } else { "master-planning" };
    self.accept_master_stages(endpoint, work.work_id, work.generation, &work.manifest_digest)?;
    if !work.direct {self.sync_memory(json!({"work":work.work_id,"generation":work.generation,"digest":work.manifest_digest}));}
    if let Some(executable) = env::var_os("RUNNER_MASTER_LEADER_CODEX_BIN") {
        let manifest: Value = serde_json::from_str(&input.manifest_json)?;
        let formal=manifest["case_basis"].is_object();
        let plan=if formal {
            if manifest.get("activities").is_none(){return Ok(());}
            if input.scope_only {
                // A resumed scope decision must never resubmit the original plan.
                return self.review_shared_scope(&work,&manifest,&executable);
            }
            // A scope change is a separate, fenced proposal. Missing input or
            // an unavailable decision cannot cancel the already accepted plan.
            if let Err(_) = self.review_shared_scope(&work,&manifest,&executable) {
                eprintln!("shared scope change remains pending; original planning continues");
            }
            Some(crate::master_leader_model::formal_plan(&manifest,&executable,&work)?)
        }else{
            crate::master_leader_model::plan(&work, &manifest, &executable)?
        };
        if let Some(plan)=plan {
            let mut body=json!({"generation":work.generation,"manifest_digest":work.manifest_digest,"items":plan.items});
            if formal && plan.receipt["skill_use"].is_object(){body["skill_use"]=plan.receipt["skill_use"].clone();}
            if formal && !plan.receipt["evidence_read"].is_null(){body["evidence_read"]=plan.receipt["evidence_read"].clone();}
            let response = self.durable_post(endpoint,work.work_id,&body)?;
            check_status(&response,StatusCode::OK,"Leader planning proposal")?;
            let recorded:Value = read_json(response)?;
            let expected=if formal {"planned"} else {"awaiting_release"};
            if recorded["generation"]!=work.generation || recorded["state"]!=expected {
                return Err("Leader planning proposal receipt does not match the current lease".into());
            }
            crate::master_leader_model::record(&work, &recorded, &plan.receipt)?;
            println!("{}",json!({"work_id":work.work_id,"generation":work.generation,
                "state":"proposed","proposal_digest":recorded["proposal_digest"]}));
        }
    }
    Ok(())

}

#[cfg(windows)]
fn review_receipt(&self,record:&Value)->Result<()>{
    use std::io::Write;
    let Some(root)=self.reports() else{return Err("review journal directory unavailable".into())};
    let dir=root.join("assessments");
    fs::create_dir_all(&dir)?;
    let mut file=fs::OpenOptions::new().create(true).append(true)
        .open(dir.join(format!("{}-{}.jsonl",record["work"],record["generation"])))?;
    let mut line=serde_json::to_vec(record)?;
    line.push(b'\n');
    file.write_all(&line)?;
    file.sync_data()?;
    Ok(())
}
fn review_shared_scope(&self,work:&crate::master_planning_process::PlanningProcess,manifest:&Value,executable:&std::ffi::OsStr)->Result<()> {
    let id=work.work_id.to_string();
    let path=["v1","master-planning",id.as_str(),"scope-changes"];
    let binding=json!({"digest":work.manifest_digest,"space":manifest["workspace_id"],"project":manifest["project_id"],"parent":manifest["task_id"],"instance":"leader","node":work.runner_id,"scope":manifest["scope_version"],"assets":crate::coordinator::sha256(manifest["assets"].to_string().as_bytes()),"task":manifest["task_id"],"work":work.work_id,"generation":work.generation,"role":"test-leader"});
    let mut payload=json!({"generation":work.generation,"manifest_digest":work.manifest_digest});
    let response=self.post(&path,&payload)?;
    check_status(&response,StatusCode::OK,"scope queue")?;
    let queue:Value=read_json(response)?;
    if queue["assist_recovery"].is_object(){
        let mut recovery=queue["assist_recovery"].clone();
        recovery["objective"]=manifest["case_basis"]["objective"].clone();
        let document_read=read_project_document(&mut recovery,manifest);
        recovery["_session"]=binding.clone();let item=&recovery;
        let directory=tempfile::Builder::new().prefix("specus-assist-leader-").tempdir()?;
        let (output,receipt)=crate::codex_fixture::local_dev::decide_scope_change(item,&std::fs::canonicalize(directory.path())?,executable)?;
        let decision:Value=serde_json::from_str(&output)?;
        payload["assist_decision"]=json!({"document_read":document_read,
            "assist_id":item["assist_id"],
            "assist_version":item["assist_version"],
            "decision":decision,
            "turn":receipt["turn_id"],
            "thread":receipt["thread_id"],
            "model":receipt["model_id"],
        });
        let response=self.post(&path,&payload)?;
        check_status(&response,StatusCode::OK,"Leader assist recovery decision")?;
        return Ok(())
    }
    if queue["browser_review"].is_object(){
        let mut enriched=queue["browser_review"].clone();enriched["_session"]=binding.clone();
        enriched["review_generation"]=json!(work.generation);
        enriched["work_id"]=enriched["work"].clone();
        enriched["parent_task"]=enriched["task"].clone();
        enriched["reference"]=crate::agent_worker::reference(&enriched);
        let item=&enriched;
        let directory=tempfile::Builder::new().prefix("specus-assess-").tempdir()?;
        let log=|phase:&str,status:Option<u16>,detail:&str,hash:&str| self.review_receipt(&json!({
            "work":work.work_id,"generation":work.generation,"attempt":item["attempt"],
            "evidence_digest":item["digest"],"phase":phase,"status":status,"detail":detail,"digest":hash,
            "at":std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_millis()}));
        log("review_started",None,"","")?;
        let (output,receipt)=match crate::codex_fixture::local_dev::decide_scope_change(item,&std::fs::canonicalize(directory.path())?,executable){
            Ok(v)=>v,Err(e)=>{log("model_error",None,"no_assessment",&sha256(e.to_string().as_bytes()))?;return Err(e)}
        };
        let assessment:Value=match serde_json::from_str(&output){
            Ok(v)=>v,Err(e)=>{log("parse_error",None,&format!("invalid_json {}:{}",e.line(),e.column()),&sha256(output.as_bytes()))?;return Err(e.into())}
        };
        payload["assessment"]=json!({"attempt":item["attempt"],"digest":item["digest"],"decision":assessment,"reference_digest":item["reference"]["sha256"],
            "turn":receipt["turn_id"],"thread":receipt["thread_id"],"model":receipt["model_id"],"status":receipt["turn_status"]});
        let hash=sha256(&serde_json::to_vec(&payload)?);
        log("submitting",None,"",&hash)?;
        let response=match self.post(&path,&payload){
            Ok(r)=>r,Err(e)=>{
                let kind=match e.downcast_ref::<reqwest::Error>(){
                    Some(err) if err.is_timeout()=>"timeout",
                    Some(err) if err.is_connect()=>"connect",
                    _=>"transport"};
                log("outcome_unknown",None,kind,&hash)?;
                return Err(e)
            }
        };
        let status=response.status();
        let (phase,reason)=match status.as_u16(){
            200=>("accepted","committed"),
            400|422=>("rejected","validation"),
            401|403=>("rejected","authority"),
            409=>("rejected","state_conflict"),
            404=>("rejected","missing"),
            _=>("outcome_unknown","unexpected_http")
        };
        log(phase,Some(status.as_u16()),reason,&hash)?;
        check_status(&response,StatusCode::OK,"worker evidence review")?;
        return Ok(())
    }
    // A reference with no verified content cannot expand or replace a frozen scope.
    for item in queue["materials"].as_array().into_iter().flatten().take(5) {
        let decision=if item["read"]==true{
            let input=json!({"planning_kind":"material_review","material":item,"scope":manifest["case_basis"]["test_scope"]});
            let directory=tempfile::Builder::new().prefix("specus-review-").tempdir()?;
            let (output,_)=crate::codex_fixture::local_dev::decide_scope_change(&input,&std::fs::canonicalize(directory.path())?,executable)?;
            serde_json::from_str::<Value>(&output)?
        }else{json!({"choice":"await_content","reason":"未获取可核验正文，保持冻结范围"})};
        payload["decision"]=json!({"case_id":item["case_id"],"revision":item["material_receipt"],"choice":decision["choice"],"reason":decision["reason"]});
        let response=self.post(&path,&payload)?;
        check_status(&response,StatusCode::OK,"material review")?;
    }
    for request in queue["pending"].as_array().ok_or("missing scope change queue")?.iter().take(5){
        let input=json!({"_session":binding.clone(),"planning_kind":"shared_scope","target_build":manifest["case_basis"]["target_build"],
            "original_scope":manifest["case_basis"]["test_scope"],"requested_scope":request["requested_scope"]});
        let directory=tempfile::Builder::new().prefix("specus-scope-change-").tempdir()?;
        let (output,_)=crate::codex_fixture::local_dev::decide_scope_change(&input,&std::fs::canonicalize(directory.path())?,executable)?;
        let judgment:Value=serde_json::from_str(&output)?;
        if !matches!(judgment["choice"].as_str(),Some("merge"|"independent")) {continue}
        payload["decision"]=json!({"case_id":request["case_id"],"revision":request["revision"],"choice":judgment["choice"],"reason":judgment["reason"]});
        let response=self.post(&path,&payload)?;
        check_status(&response,StatusCode::OK,"scope decision")?;
        let result:Value=read_json(response)?;
        if result["choice"]!=judgment["choice"]||result["revision"]!=request["revision"]||result["case_id"]!=request["case_id"]{
            return Err("scope decision mismatch".into())
        }
    }
    Ok(())
}

fn accept_master_stages(&self, endpoint: &str, id: i64, generation: i64, digest: &str) -> Result<()> {

        let mut payload = json!({"generation":generation,"manifest_digest":digest});
        for stage in ["loaded", "accepted"] {
            // Repeat only the idempotent receipt for this exact lease. Never reclaim
            // or start a second Leader to recover a dropped response.
            let key=id.to_string();
            let request=|| self.post(&["v1",endpoint,&key,stage],&payload);
            let mut remaining=1;
            let receipt:Value=loop {
                let response=match request() {
                    Ok(r)=>r,
                    Err(_) if remaining>0=>{remaining-=1;continue;}
                    Err(e)=>return Err(e),
                };
                check_status(&response, StatusCode::OK, stage)?;
                match read_json(response) {
                    Ok(v)=>break v,
                    Err(_) if remaining>0=>{remaining-=1;continue;}
                    Err(e)=>return Err(e),
                }
            };
            if receipt["work_id"] != id || receipt["generation"] != generation
                || (receipt["state"] != stage && receipt["state"] != "accepted") {
                return Err("Master planning receipt mismatch".into());
            }
            if let Some(bytes)=receipt["resume_context"].as_str(){
                let context:Value=serde_json::from_str(bytes)?;
                let key=sha256(bytes.as_bytes());
                if key!=receipt["resume_digest"] || context["manifest_digest"]!=digest ||
                    context["work_id"]!=id || context["generation"]!=generation ||
                    !context["task_uuid"].is_string() || !context["activities"].is_array() ||
                    (!context["plan_digest"].is_null() && !context["plan"].is_array()){
                    return Err("resume context does not match admitted lease".into());
                }
                payload["resume_digest"]=json!(key);
            }
            println!("{}", json!({"work_id":id,"generation":generation,"state":receipt["state"]}));
        }
        Ok(())
    }

    pub fn from_env() -> Result<Self> {
        let configured_url = env::var("COORDINATOR_URL").unwrap_or_else(|_| {
            let address = env::var("COORDINATOR_ADDR").unwrap_or_else(|_| "127.0.0.1:8787".into());
            format!("http://{address}")
        });
        let base_url = Url::parse(&configured_url)?;
        let local = base_url.host_str().is_some_and(|host| {
            host.eq_ignore_ascii_case("localhost")
                || host
                    .trim_matches(&['[', ']'][..])
                    .parse::<std::net::IpAddr>()
                    .is_ok_and(|address| address.is_loopback())
        });
        if !(base_url.scheme() == "https" || (base_url.scheme() == "http" && local))
            || !base_url.username().is_empty()
            || base_url.password().is_some()
            || base_url.query().is_some()
            || base_url.fragment().is_some()
            || base_url.path() != "/"
        {
            return Err(
                "COORDINATOR_URL must be a plain HTTPS origin or a loopback HTTP origin".into(),
            );
        }
        let token = env::var("COORDINATOR_RUNNER_TOKEN")?;
        let runner_id = env::var("RUNNER_ID").unwrap_or_else(|_| "local-runner".into());
        if token.trim().is_empty() || runner_id.trim().is_empty() {
            return Err("COORDINATOR_RUNNER_TOKEN and RUNNER_ID must be nonempty".into());
        }
        let client = Client::builder()
            .timeout(Duration::from_secs(8))
            .redirect(Policy::none())
            .no_proxy()
            .build()?;
        Ok(Self {
            client,
            base_url,
            token,
            runner_id,
        })
    }

    pub fn runner_id(&self) -> &str {
        &self.runner_id
    }

    pub fn claim(&self, role_id: &str, defect_verification: bool) -> Result<Option<Claim>> {
        self.claim_roles(&[role_id], defect_verification)
    }

    pub fn claim_roles(
        &self,
        role_ids: &[&str],
        defect_verification: bool,
    ) -> Result<Option<Claim>> {
        let mut request = json!({
            "runner_id": self.runner_id,
            "role_ids": role_ids,
            "manifest_envelope_version": MANIFEST_ENVELOPE_VERSION,
        });
        if defect_verification {
            request["defect_verification"] = json!(true);
            request["seal_verification"] = json!(true);
            request["impact_verification"] = json!(true);
        }
        let response = self.post(&["v1", "claims"], &request)?;
        match response.status() {
            StatusCode::NO_CONTENT => Ok(None),
            StatusCode::OK => {
                let claim: Claim = read_json(response)?;
                if claim.lease_expires_at <= 0
                    || claim.task_id <= 0
                    || claim.attempt_id <= 0
                    || claim.generation <= 0
                    || !role_ids.contains(&claim.role_id.as_str())
                {
                    return Err("coordinator returned an invalid claim".into());
                }
                Ok(Some(claim))
            }
            status => Err(format!("claim returned HTTP {status}").into()),
        }
    }

    pub fn loaded(
        &self,
        claim: &Claim,
        workspace_id: &str,
        load_provenance: &[Receipt],
    ) -> Result<()> {
        let mut receipt = json!({
            "manifest_digest": claim.manifest.digest,
            "assets": claim.manifest.assets,
            "workspace_id": workspace_id,
        });
        if !load_provenance.is_empty() {
            receipt["load_provenance"] = json!(load_provenance);
        }
        if let Some(envelope) = &claim.manifest.envelope {
            receipt["manifest_id"] = json!(&envelope.manifest_id);
            receipt["manifest_envelope_digest"] = json!(&envelope.integrity_digest);
        }
        self.attempt_no_content(claim, "loaded", receipt)
    }

    pub fn load_failed(&self, claim: &Claim, reason: &str) -> Result<()> {
        self.attempt_no_content(claim, "load-failed", json!({ "reason": reason }))
    }

    pub fn renew(&self, claim: &Claim) -> Result<i64> {
        #[derive(Deserialize)]
        struct Lease {
            lease_expires_at: i64,
        }
        let response = self.attempt(claim, "renew", json!({}))?;
        check_status(&response, StatusCode::OK, "renew")?;
        Ok(read_json::<Lease>(response)?.lease_expires_at)
    }

    pub fn start(&self, claim: &Claim) -> Result<()> {
        self.attempt_no_content(claim, "start", json!({}))
    }

    pub fn checkpoint(&self, claim: &Claim, checkpoint: Value) -> Result<()> {
        self.attempt_no_content(claim, "checkpoint", json!({ "checkpoint": checkpoint }))
    }

    pub fn lease_runtime_assist_credential(
        &self,
        claim: &Claim,
        target_origin: &str,
        target_url: &str,
    ) -> Result<Value> {
        let response = self.post(
            &[
                "v1",
                "attempts",
                &claim.attempt_id.to_string(),
                "runtime-assist",
                "lease-credential",
            ],
            &json!({
                "task_id": claim.task_id,
                "generation": claim.generation,
                "target_origin": target_origin,
                "target_url": target_url,
            }),
        )?;
        if !response.status().is_success() {
            return Ok(json!({"mode": "none"}));
        }
        Ok(response.json()?)
    }

    pub fn report_runtime_assist_outcome(
        &self,
        claim: &Claim,
        event: &str,
        target_url: &str,
        assist_id: Option<&str>,
        identity_id: Option<&str>,
        summary: Option<&str>,
    ) -> Result<()> {
        let response = self.post(
            &[
                "v1",
                "attempts",
                &claim.attempt_id.to_string(),
                "runtime-assist",
                "report",
            ],
            &json!({
                "task_id": claim.task_id,
                "generation": claim.generation,
                "event": event,
                "target_url": target_url,
                "assist_id": assist_id,
                "identity_id": identity_id,
                "summary": summary,
            }),
        )?;
        response.error_for_status()?;
        Ok(())
    }

    pub fn upload(&self, claim: &Claim, content: &str) -> Result<Evidence> {
        let digest = sha256(content.as_bytes());
        self.attempt_no_content(
            claim,
            "evidence",
            json!({
                "digest": digest,
                "content": content,
            }),
        )?;
        Ok(Evidence {
            reference: format!("{digest}.json"),
            digest,
        })
    }

    pub fn review_input(&self, claim: &Claim, digest: &str) -> Result<Vec<u8>> {
        let response = self.post(
            &["v1", "attempts", &claim.attempt_id.to_string(), "review-inputs", digest],
            &json!({
                "runner_id": self.runner_id, "generation": claim.generation, "role_id": claim.role_id,
            }),
        )?;
        check_status(&response, StatusCode::OK, "review-inputs")?;
        read_bytes(response, 2 * MAX_RESPONSE_BYTES)
    }

    pub fn asset_input(&self, claim: &Claim, digest: &str, workspace_id: &str) -> Result<Vec<u8>> {
        let response = self.post(
            &[
                "v1",
                "attempts",
                &claim.attempt_id.to_string(),
                "asset-inputs",
                digest,
            ],
            &json!({
                "runner_id": self.runner_id, "generation": claim.generation,
                "role_id": claim.role_id, "workspace_id": workspace_id,
            }),
        )?;
        check_status(&response, StatusCode::OK, "asset-inputs")?;
        read_bytes(response, 2 * MAX_RESPONSE_BYTES)
    }

    pub fn submit(&self, claim: &Claim, outcome: &str, evidence: &Evidence) -> Result<()> {
        let response=self.durable_post("attempts",claim.attempt_id,&json!({"runner_id":self.runner_id,"generation":claim.generation,"role_id":claim.role_id,"outcome":outcome,"evidence":[evidence]}))?;
        check_status(&response, StatusCode::OK, "submit")
    }

    fn attempt_no_content(&self, claim: &Claim, operation: &str, fields: Value) -> Result<()> {
        let response = self.attempt(claim, operation, fields)?;
        check_status(&response, StatusCode::NO_CONTENT, operation)
    }

    fn attempt(&self, claim: &Claim, operation: &str, mut fields: Value) -> Result<Response> {
        fields["runner_id"] = json!(self.runner_id);
        fields["generation"] = json!(claim.generation);
        fields["role_id"] = json!(claim.role_id);
        self.post(
            &["v1", "attempts", &claim.attempt_id.to_string(), operation],
            &fields,
        )
    }

    pub(crate) fn knowledge_for_attempt(&self,claim:&Claim)->Result<Value> {
        self.knowledge_for_attempt_id(claim.attempt_id)
    }

    pub(crate) fn knowledge_for_attempt_id(&self,attempt:i64)->Result<Value> {
        let mut url=self.base_url.clone();
        url.path_segments_mut().map_err(|_|"coordinator URL cannot contain path segments")?
            .clear().extend(["v1","attempts",&attempt.to_string(),"knowledge"]);
        let response=self.client.get(url).bearer_auth(&self.token).send().map_err(reqwest::Error::without_url)?;
        check_status(&response,StatusCode::OK,"attempt knowledge authorization")?;
        read_json(response)
    }

    pub(crate) fn ranked_knowledge(&self,attempt:i64,query:&str)->Result<Value>{
        let res=self.post(&["v1","attempts",&attempt.to_string(),"knowledge","search"],&json!({"query":query}))?;
        check_status(&res,StatusCode::OK,"knowledge ranking")?;
        read_json(res)
    }

    pub(crate) fn knowledge_manifest(&self)->Result<Value> {
        let mut url=self.base_url.clone();
        url.path_segments_mut().map_err(|_|"coordinator URL cannot contain path segments")?
            .clear().extend(["v1","runner-knowledge","manifest"]);
        let response=self.client.get(url).bearer_auth(&self.token).send().map_err(reqwest::Error::without_url)?;
        check_status(&response,StatusCode::OK,"knowledge authorization")?;
        read_json(response)
    }

    pub(crate) fn knowledge_sync_report(&self,body:&Value)->Result<()> {
        let response=self.post(&["v1","runner-knowledge","sync"],body)?;
        check_status(&response,StatusCode::OK,"knowledge synchronization receipt")
    }

    pub(crate) fn knowledge_evidence_report(&self,body:&Value)->Result<()> {
        let response=self.post(&["v1","runner-knowledge","receipts"],body)?;
        check_status(&response,StatusCode::OK,"knowledge discovery receipt")
    }

    pub(crate) fn runtime_order(&self,attempt:i64,operation:&str,body:&Value)->Result<Value> {
        let response=self.post(&["v1","attempts",&attempt.to_string(),"runtime-authorization",operation],body)?;
        check_status(&response,StatusCode::OK,"runtime authorization order")?;
        read_json(response)
    }

    pub(crate) fn runtime_fixture(&self,attempt:i64,key:Option<&str>,body:&Value)->Result<Value>{
        let attempt=attempt.to_string();
        let mut path=vec!["v1","attempts",attempt.as_str(),"runtime-authorization","fixture"];
        if let Some(key)=key{path.push(key)}
        let response=self.post(&path,body)?;
        check_status(&response,StatusCode::OK,"runtime fixture tool")?;
        read_json(response)
    }

    pub(crate) fn project_memory(&self,body:&Value)->Result<Value>{
        let r=self.post(&["v1","runner-knowledge","memory"],body)?;
        check_status(&r,StatusCode::OK,"project memory")?;
        Ok(r.json()?)
    }
    pub(crate) fn sync_memory(&self,mut body:Value){
        if let Err(e)=(||->Result<()>{
            body["action"]=json!("sync");
            let resp=self.project_memory(&body)?;
            body["action"]=json!("ack");
            body["snapshot"]=resp["snapshot"].clone();
            self.project_memory(&body)?;
            Ok(())
        })(){eprintln!("project memory unavailable; continuing without history: {e}")}
    }
    fn post(&self, path: &[&str], body: &Value) -> Result<Response> {
        let mut url = self.base_url.clone();
        url.path_segments_mut()
            .map_err(|_| "coordinator URL cannot contain path segments")?
            .clear()
            .extend(path.iter().copied());
        self.client
            .post(url)
            .bearer_auth(&self.token)
            .json(body)
            .send()
            .map_err(|error| error.without_url().into())
    }
}

impl Claim {
    pub fn verify_manifest(&self, asset_dir: &Path, expected_role: &str) -> Result<()> {
        if self.role_id != expected_role {
            return Err("Runner does not implement the issued role".into());
        }
        if self.manifest.role_id != self.role_id {
            return Err("frozen manifest role does not match the assigned role".into());
        }
        if let Some(envelope) = &self.manifest.envelope {
            envelope.verify(self)?;
        }
        let expected_digest = sha256(&serde_json::to_vec(&self.manifest.assets)?);
        if self.manifest.digest != expected_digest {
            return Err("frozen manifest digest mismatch".into());
        }
        for asset in &self.manifest.assets {
            verify_asset(asset_dir, asset)?;
        }
        Ok(())
    }
}

fn default_role() -> String {
    WORKER_ROLE.into()
}

fn verify_asset(directory: &Path, asset: &Asset) -> Result<()> {
    if asset.digest.len() != 64
        || !asset
            .digest
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    {
        return Err("frozen manifest contains an invalid asset digest".into());
    }

    if asset.kind.is_none() {
        verify_file(&directory.join(&asset.digest), &asset.digest)?;
    }
    Ok(())
}

pub fn verify_file(path: &Path, expected_digest: &str) -> Result<()> {
    let metadata = fs::symlink_metadata(path)
        .map_err(|_| format!("asset {expected_digest} is unavailable on the Runner"))?;
    if !metadata.file_type().is_file() {
        return Err(format!("asset {expected_digest} is not a regular file").into());
    }
    let mut file =
        fs::File::open(path).map_err(|_| format!("asset {expected_digest} could not be opened"))?;
    let mut hash = Sha256::new();
    let mut buffer = [0; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hash.update(&buffer[..read]);
    }
    if format!("{:x}", hash.finalize()) != expected_digest {
        return Err(format!("asset {expected_digest} content digest mismatch").into());
    }
    Ok(())
}

pub fn sha256(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn read_json<T: DeserializeOwned>(response: Response) -> Result<T> {
    Ok(serde_json::from_slice(&read_bytes(
        response,
        MAX_RESPONSE_BYTES,
    )?)?)
}

fn read_bytes(response: Response, limit: u64) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    response.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err("coordinator response exceeds the configured byte limit".into());
    }
    Ok(bytes)
}

fn check_status(response: &Response, expected: StatusCode, operation: &str) -> Result<()> {
    let status = response.status();
    if status != expected {
        return Err(format!("{operation} returned HTTP {status}").into());
    }
    Ok(())
}

// A user grant permits one exact object in one scope. Never use an inbound URL as a command.
fn read_project_document(data:&mut Value,m:&Value)->Option<Value>{
    let src=data["document_source"].clone();
    let node=src["node"].as_str()?;
    if node.is_empty() || node.len()>128 || !node.bytes().all(|c|c.is_ascii_alphanumeric()||c==b'_'||c==b'-') ||
        src["space"]!=m["workspace_id"] || src["task"]!=m["task_id"] {return None}
    let file=std::path::PathBuf::from(env::var_os("RUNNER_DATA_DIR")?).join("document-access.json");
    let bytes=fs::read(&file).ok()?;
    let policy:Value=serde_json::from_slice(&bytes).ok()?;
    let grant=policy.as_array()?.iter().find(|p|p["enabled"]==true && p["source"]==src && p["project"]==m["project_id"])?;
    let cli=std::path::PathBuf::from(env::var_os("USERPROFILE")?).join(".local/bin/dws.exe");
    if format!("{:x}",Sha256::digest(fs::read(&cli).ok()?))!=grant["cli_sha256"].as_str()? {return None}
    let output=std::process::Command::new(cli).args(["doc","read","--node",node,"--format","json"])
        .stdin(std::process::Stdio::null()).output().ok()?;
    if !output.status.success() || output.stdout.len()>524288 || fs::read(&file).ok()?!=bytes{return None}
    let doc:Value=serde_json::from_slice(&output.stdout).ok()?;
    let text=doc["markdown"].as_str()?;
    if doc["success"]!=true || doc["nodeId"]!=node || text.trim().is_empty() || text.len()>70000 {return None}
    let hash=format!("{:x}",Sha256::digest(text.as_bytes()));
    if grant["content_sha256"]!=hash{return None}
    data["document"]=json!({"untrusted_markdown":text,"version":hash});
    Some(json!({"source":src,"version":hash}))
}
