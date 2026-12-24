#[path = "master_planning_process.rs"]
mod contract;

use super::{
    Coordinator, MAX_FRAME, ObservedJob, Result, inspector_id, lock_delivery,
    unix_seconds,
};
use contract::{ManagedPlanningInput, PlanningProcess};
use reqwest::StatusCode;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    io::{self, Read},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

#[derive(Deserialize)]
struct Stop {
    command_id: i64,
    inspector_id: String,
    runner_id: String,
    work_id: i64,
    generation: i64,
    manifest_digest: String,
    requested_at: i64,
}

impl Stop {
    fn matches(&self, work: &PlanningProcess, inspector: &str) -> bool {
        self.command_id > 0
            && self.requested_at > 0
            && self.inspector_id == inspector
            && self.runner_id == work.runner_id
            && self.work_id == work.work_id
            && self.generation == work.generation
            && self.manifest_digest == work.manifest_digest
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct LocalExit {
    work: PlanningProcess,
    inspector: String,
    pid: u32,
    exit_code: Option<i32>,
    exited_at: i64,
    stop_requested: bool,
}

pub(super) fn supervise() -> Result<()> {
    let mut bytes = Vec::new();
    io::stdin().take(MAX_FRAME + 1).read_to_end(&mut bytes)?;
    let input_data: ManagedPlanningInput = serde_json::from_slice(&bytes)?;
    let work = &input_data.process;
    if bytes.len() as u64 > MAX_FRAME || !work.valid() {
        return Err("invalid Inspector planning process".into());
    }
    let coordinator = coordinator()?;
    let inspector = inspector_id(&work.runner_id)?;
    register(&coordinator, &inspector, &work.runner_id)?;
    if enrolled() {
        readiness(&coordinator)?;
        let response=coordinator.client.post(coordinator.url(&["v1","enrolled-inspector","master-planning",
            &work.work_id.to_string(),"admit"])?).bearer_auth(&coordinator.token)
            .json(&json!({"generation":work.generation,"manifest_digest":work.manifest_digest})).send()?;
        if response.status()!=StatusCode::NO_CONTENT {return Err("enrolled planning admission rejected".into());}
    }
    let directory = directory(&coordinator)?;
    // Planning has its own coordinator-issued lease. Worker heartbeat cadence
    // must not terminate a still-authorized planning round.
    let now_ms=std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_millis();
    let remaining=u128::try_from(work.lease_expires_at)?.saturating_mul(1000).saturating_sub(now_ms);
    let expires=Instant::now().checked_add(Duration::from_millis(u64::try_from(remaining)?)).ok_or("invalid planning lease")?;
    if expires <= Instant::now() {
        return Err("planning lease expired before the managed process started".into());
    }

    let mut command = Command::new(env::current_exe()?.with_file_name("runner.exe"));
    command
        .arg("master-planning-managed-child")
        .env_remove("COORDINATOR_INSPECTOR_TOKEN")
        .env_remove("SPECUS_ENROLLMENT_INSPECTOR_TOKEN")
        .stdin(Stdio::piped());
    let mut job = ObservedJob::spawn(&mut command)?;
    let pid = job.child.id();
    let mut input = job
        .child
        .stdin
        .take()
        .ok_or("managed planning pipe is unavailable")?;
    std::io::Write::write_all(&mut input, &bytes)?;
    drop(input);

    let mut next_poll = Instant::now();
    let mut stop_requested = false;
    loop {
        if job.job.active_processes()? == 0 {
            break;
        }
        let now = Instant::now();
        if now >= expires || unix_seconds()? >= work.lease_expires_at {
            stop_requested = true;
            if !job.stop()? {
                return Err("planning process exit could not be confirmed".into());
            }
            break;
        }
        if now >= next_poll {
            next_poll = now + Duration::from_millis(300);
            if stops(&coordinator, &inspector)
                .is_ok_and(|commands| commands.iter().any(|entry| entry.matches(work, &inspector)))
            {
                stop_requested = true;
                if !job.stop()? {
                    return Err("planning process exit could not be confirmed".into());
                }
                break;
            }
        }
        thread::sleep(Duration::from_millis(25));
    }
    let status = job.child.wait()?;
    let exited_at = unix_seconds()?;
    let ManagedPlanningInput { process: work, .. } = input_data;
    let proof = LocalExit {
        work,
        inspector,
        pid,
        exit_code: status.code(),
        exited_at,
        stop_requested,
    };
    persist(&directory, &proof)?;
    deliver(
        &coordinator,
        &directory,
        &proof.inspector,
        &proof.work.runner_id,
    )?;
    if !status.success() || stop_requested {
        return Err("managed planning process stopped before successful completion".into());
    }
    Ok(())
}

pub(super) fn retry() -> Result<()> {
    let runner = env::var("RUNNER_ID").unwrap_or_else(|_| "local-runner".into());
    let coordinator = coordinator()?;
    let inspector = inspector_id(&runner)?;
    if enrolled() {
        register(&coordinator,&inspector,&runner)?;
        readiness(&coordinator)?;
    }
    deliver(&coordinator, &directory(&coordinator)?, &inspector, &runner)
}

fn coordinator() -> Result<Coordinator> {
    Coordinator::from_env()?.ok_or_else(|| "COORDINATOR_INSPECTOR_TOKEN is required".into())
}

fn directory(coordinator: &Coordinator) -> Result<PathBuf> {
    let root = env::var_os("RUNNER_DATA_DIR")
        .map_or_else(|| PathBuf::from("artifacts/runner"), PathBuf::from);
    fs::create_dir_all(&root)?;
    let origin = format!(
        "{:x}",
        Sha256::digest(coordinator.origin.as_str().as_bytes())
    );
    let path = root
        .canonicalize()?
        .join(format!("master-exit-{}", &origin[..24]));
    fs::create_dir_all(&path)?;
    if path.canonicalize()? != path {
        return Err("planning Inspector outbox resolves outside its state directory".into());
    }
    Ok(path)
}

fn enrolled()->bool {env::var("SPECUS_ENROLLED_PLANNER").as_deref()==Ok("1")}

pub(super) fn workspace_proof(request:reqwest::blocking::RequestBuilder)->reqwest::blocking::RequestBuilder{
    use sha2::{Digest,Sha256};
    static PAIR:std::sync::OnceLock<Option<(String,String)>>=std::sync::OnceLock::new();
    let pair=PAIR.get_or_init(||{
        let exe=std::env::current_exe().ok()?;
        let digest=|p|std::fs::read(p).ok().map(|v|format!("{:x}",Sha256::digest(v)));
        let a=tempfile::tempdir().ok()?;
        let b=tempfile::tempdir().ok()?;
        std::fs::write(a.path().join("probe"),b"isolated").ok()?;
        if b.path().join("probe").exists(){return None}
        Some((digest(exe.with_file_name("runner.exe"))?,digest(exe)?))
    });
    if let Some((r,i))=pair{request.header("x-specus-team","116").header("x-specus-runner",r).header("x-specus-inspector",i)}else{request}
}
fn readiness(coordinator:&Coordinator)->Result<()>{
    let response=workspace_proof(coordinator.client.post(coordinator.url(&["v1","enrolled-inspector","readiness"])?))
        .bearer_auth(&coordinator.token).json(&json!({})).send()?;
    if response.status()!=StatusCode::NO_CONTENT {return Err("registered Inspector readiness rejected".into());}
    Ok(())
}

fn register(coordinator: &Coordinator, inspector: &str, runner: &str) -> Result<()> {
    let url=if enrolled() {coordinator.url(&["v1","enrolled-inspector","register"])?}
        else {coordinator.url(&["v1","inspector","nodes"])?};
    let response=coordinator.client.post(url).bearer_auth(&coordinator.token)
        .json(&json!({"inspector_id":inspector,"runner_id":runner})).send().map_err(|error|error.without_url())?;
    let status=response.status();
    if enrolled() && status.is_success() {
        let identity:serde_json::Value=response.json()?;
        if identity["runner_id"]!=runner || identity["inspector_id"]!=inspector {
            return Err("enrolled Inspector identity differs from the planning node".into());
        }
    }
    if !matches!(status, StatusCode::OK | StatusCode::CREATED) {
        return Err(format!("planning Inspector registration returned HTTP {status}").into());
    }
    Ok(())
}

fn stops(coordinator: &Coordinator, inspector: &str) -> Result<Vec<Stop>> {
    let response = coordinator
        .client
        .get(if enrolled() {coordinator.url(&["v1","enrolled-inspector","master-planning","stops"])?}
            else {coordinator.url(&["v1","inspector","master-planning",inspector,"stops"])?})
        .bearer_auth(&coordinator.token)
        .send()
        .map_err(|error| error.without_url())?;
    if response.status() != StatusCode::OK {
        return Err(format!("planning stop query returned HTTP {}", response.status()).into());
    }
    let mut bytes = Vec::new();
    response.take(MAX_FRAME + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_FRAME {
        return Err("planning stop response exceeded the limit".into());
    }
    Ok(serde_json::from_slice(&bytes)?)
}

fn persist(directory: &Path, proof: &LocalExit) -> Result<()> {
    let mut file = tempfile::NamedTempFile::new_in(directory)?;
    serde_json::to_writer(file.as_file_mut(), proof)?;
    file.as_file().sync_all()?;
    file.persist_noclobber(proof_file(
        directory,
        &proof.inspector,
        proof.work.work_id,
        proof.work.generation,
    ))?;
    Ok(())
}

fn proof_file(directory: &Path, inspector: &str, work: i64, generation: i64) -> PathBuf {
    directory.join(format!("{inspector}-{work}-{generation}.json"))
}

fn deliver(
    coordinator: &Coordinator,
    directory: &Path,
    inspector: &str,
    runner: &str,
) -> Result<()> {
    let _lock = lock_delivery(directory)?;
    for stop in stops(coordinator, inspector)? {
        if stop.runner_id != runner
            || stop.inspector_id != inspector
            || stop.work_id <= 0
            || stop.generation <= 0
        {
            continue;
        }
        let path = proof_file(directory, inspector, stop.work_id, stop.generation);
        let file = match fs::File::open(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error.into()),
        };
        let mut bytes = Vec::new();
        file.take(4097).read_to_end(&mut bytes)?;
        if bytes.len() > 4096 {
            return Err("planning Inspector proof exceeds the size limit".into());
        }
        let proof: LocalExit = serde_json::from_slice(&bytes)?;
        if !proof.work.valid()
            || proof.inspector != inspector
            || !stop.matches(&proof.work, inspector)
        {
            continue;
        }
        let command=stop.command_id.to_string();
        let url=if enrolled() {coordinator.url(&["v1","enrolled-inspector","master-planning","stops",&command,"receipt"])?}
            else {coordinator.url(&["v1","inspector","master-planning","stops",&command,"receipt"])?};
        let status = coordinator.client.post(url)
            .bearer_auth(&coordinator.token)
            .json(&json!({"inspector_id":inspector,"runner_id":runner,"work_id":stop.work_id,
                "generation":stop.generation,"manifest_digest":stop.manifest_digest,"state":"exit_observed",
                "observed_at":proof.exited_at.max(stop.requested_at),
                "exit_evidence_digest":format!("{:x}", Sha256::digest(&bytes))}))
            .send().map_err(|error| error.without_url())?.status();
        if status != StatusCode::NO_CONTENT {
            return Err(format!("planning exit receipt returned HTTP {status}").into());
        }
        fs::rename(&path, path.with_extension("reported.json"))?;
    }
    if enrolled() {
        for entry in fs::read_dir(directory)? {
            let path=entry?.path();
            let Some(name)=path.file_name().and_then(|n|n.to_str()) else {continue};
            if !name.starts_with(inspector) || !name.ends_with(".json") || name.ends_with(".reported.json") {continue;}
            let Ok(file)=fs::File::open(&path) else {continue};
            let mut bytes=Vec::new();
            file.take(4097).read_to_end(&mut bytes)?;
            let Ok(proof)=serde_json::from_slice::<LocalExit>(&bytes) else {continue};
            let w=&proof.work;
            if !w.valid() || !matches!(proof.exit_code,Some(0)) || proof.stop_requested ||
                proof.inspector!=inspector || w.runner_id!=runner ||
                path!=proof_file(directory,inspector,w.work_id,w.generation){continue;}
            let url=coordinator.url(&["v1","enrolled-inspector","master-planning","exits"])?;
            let status=coordinator.client.post(url).bearer_auth(&coordinator.token)
                .json(&json!({"work_id":w.work_id,"generation":w.generation,"manifest_digest":w.manifest_digest,
                  "runner_id":runner,"inspector_id":inspector,"observed_at":proof.exited_at,"exit_code":0,
                  "evidence":format!("{:x}",Sha256::digest(&bytes))}))
                .send().map_err(|e|e.without_url())?.status();
            if status==StatusCode::NO_CONTENT {fs::rename(&path,path.with_extension("reported.json"))?;}
            else {eprintln!("planning reconciliation pending: HTTP {status}");}
        }
    }
    Ok(())
}

// Standalone Inspector service, independent of any individual Leader process.
pub(super) fn watch() -> Result<()> {
    if !enrolled() { return Err("requires enrolled planning inspector".into()); }
    let runner=env::var("RUNNER_ID")?;
    let inspector=inspector_id(&runner)?;
    let client=coordinator()?;
    let dir=directory(&client)?;
    register(&client,&inspector,&runner)?;
    let mut delay=2;
    loop {
        let report=readiness(&client).and_then(|_|deliver(&client,&dir,&inspector,&runner));
        if report.is_ok() {
            delay=2;
        } else {
            eprintln!("Inspector report pending; retry scheduled");
            delay=(delay*2).min(30);
        }
        thread::sleep(Duration::from_secs(delay));
    }
}
