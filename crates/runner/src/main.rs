#[cfg(windows)]
mod app_server_command;
#[cfg(windows)]
#[allow(dead_code)]
mod execution_node_wire;
#[cfg(windows)]
mod execution_node_runner;
#[cfg(windows)]
#[allow(dead_code)]
mod shared_codex_inspect;
#[cfg(windows)]
mod shared_codex_worker;
mod asset_role;
mod audit;
#[cfg(not(windows))]
mod browser;
mod codex_fixture;
mod runtime_order;
mod runtime_fixture;
mod coordinator;
#[cfg(windows)]
mod inspector_protocol;
mod leader;
mod manifest_envelope;
#[cfg(test)]
#[path = "../fixtures/refund.rs"]
mod refund;
#[cfg(test)]
#[path = "../fixtures/refund_export.rs"]
mod refund_export;
#[cfg(test)]
#[path = "../fixtures/membership_orders.rs"]
mod membership_orders;

mod workspace_skills;
mod agent_worker;
#[cfg(test)]
#[path = "../fixtures/refund_latency.rs"]
mod refund_latency;
#[path = "../../refund_rule.rs"]
mod refund_rule;
mod role_load;
mod role_probe;
mod knowledge_agent;
mod knowledge_sync;
mod supervisor;
mod workspace;
#[cfg(windows)]
mod role_skills;
mod master_codex_turn;
#[cfg(windows)]
mod master_planning_process;
#[cfg(windows)]
mod master_leader_model;

use std::{
    env,
    error::Error,
    path::PathBuf,
    process::ExitCode,
    time::{Duration, Instant},
};

use coordinator::Coordinator;
use serde_json::json;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("runner: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        #[cfg(windows)]
        Some("session-host") if args.len()==1=>{
            let status=std::process::Command::new("python.exe").args(["-I","-B","-c",include_str!("../../../deploy/execution-node/SessionHost.py")]).status()?;
            if !status.success(){return Err("desktop connection unavailable".into())}
            Ok(())
        },
        #[cfg(windows)]
        Some("enrollment-validate-once") if args.len()==1=>execution_node_runner::validate_once(),
        #[cfg(windows)]
        Some("enrollment-validation-child") if args.len()==1=>execution_node_runner::probe_child(),
        #[cfg(windows)]
        Some("shared-codex-fixture-once") if args.len() == 1 => shared_codex_worker::run(),
        Some("once") if args.len() == 1 => run_once(Execution::Fixture),
        Some("team-once") if args.len()==1=>{
            let c=Coordinator::from_env()?;
            if let Some(claim)=c.claim(audit::ROLE,false)?{
                run_claim(&c,claim,Execution::Audit,codex_fixture::Mode::Disabled)
            }else{run_once(Execution::Worker)}
        }
        Some("worker-once") if args.len()==1 => run_once(Execution::Worker),
        #[cfg(test)]
        Some("refund-once") if args.len() == 1 => run_once(Execution::Worker),
        Some("audit-once") if args.len() == 1 => run_once(Execution::Audit),
        Some("leader-once") if args.len() == 1 => run_once(Execution::Leader),
        Some("master-project-plan-once") if args.len() == 5 => Coordinator::from_env()?
            .accept_master_planning(&args[1], Some(&args[2]), args[3].parse()?, &args[4]),
        Some("master-direct-plan-once") if args.len() == 4 => Coordinator::from_env()?
            .accept_master_planning(&args[1], None, args[2].parse()?, &args[3]),
        Some("master-planning-once") if args.len()==1=>Coordinator::from_env()?.discover_master_planning(),
        #[cfg(windows)]
        Some("master-codex-turn") if args.len()==2=>master_codex_turn::run(PathBuf::from(&args[1])),
        #[cfg(windows)]
        Some("master-planning-managed-child") if args.len()==1=>Coordinator::from_env()?.accept_managed_master_work(),
        Some("master-planning-watch") if args.len()==1=>{
            let coordinator=Coordinator::from_env()?;
            let mut next_knowledge=Instant::now();
            loop {
                if draining(){return Ok(())}
                knowledge_sync::periodic(&mut next_knowledge);
                #[cfg(windows)]
                if env::var("RUNNER_MASTER_PLANNING_INSPECTOR").as_deref() == Ok("1") {
                    if env::var_os("SPECUS_SEPARATE_WATCH").is_none(){
                    let inspector = env::current_exe()?.with_file_name("runner-inspector.exe");
                    match std::process::Command::new(inspector).arg("master-retry").status() {
                        Ok(status) if status.success() => {}
                        _ => eprintln!("pending planning Inspector exit proof could not be submitted"),
                    }
                    }
                    if let Err(error) = coordinator.discover_master_planning() {
                        eprintln!("managed planning cycle did not complete: {error}");
                    }
                } else {
                    coordinator.discover_master_planning()?;
                }
                #[cfg(not(windows))]
                coordinator.discover_master_planning()?;
                std::thread::sleep(Duration::from_secs(2));
            }
        }
        Some("asset-once") if args.len() == 1 => run_once(Execution::Asset),
        Some("repeat-once") if args.len() == 1 => run_once(Execution::Repeat),
        Some("knowledge-sync-once") if args.len()==1=>knowledge_sync::synchronize(&Coordinator::from_env()?),
        Some("dispatch-once") if args.len() == 1 => dispatch_once(true),
        Some("dispatch-watch") if args.len() == 1 => dispatch_watch(),
        Some("codex-probe") if args.len() == 1 => supervisor::codex_probe(),
        Some("role-probe") if args.len() == 1 => role_probe::run(),
        Some("codex-fixture-child") if args.len() == 1 => codex_fixture::serve(),
        #[cfg(windows)]
        Some("job-probe") if args.len() == 1 => supervisor::job_probe(),
        #[cfg(windows)]
        Some("job-probe-child") if args.len() == 1 => supervisor::job_probe_child(),
        #[cfg(windows)]
        Some("job-probe-leaf") if args.len() == 1 => supervisor::job_probe_leaf(),
        _ => Err(
            "usage: runner knowledge-sync-once | enrollment-validate-once | dispatch-once | dispatch-watch | once | worker-once | audit-once | leader-once | master-project-plan-once WORKSPACE PROJECT WORK_ID MANIFEST_DIGEST | master-direct-plan-once WORKSPACE WORK_ID MANIFEST_DIGEST | asset-once | repeat-once | codex-probe | role-probe | job-probe (Windows)"
                .into(),
        ),
    }
}

enum Execution {
    Fixture,
    Worker,
    Audit,
    Leader,
    Asset,
    Repeat,
}

impl Execution {
    fn role(&self) -> &'static str {
        match self {
            Self::Audit => audit::ROLE,
            Self::Leader => leader::ROLE,
            Self::Asset => asset_role::ROLE,
            Self::Repeat => coordinator::REPEAT_ROLE,
            Self::Worker | Self::Fixture => coordinator::WORKER_ROLE,
        }
    }
}

enum Prepared {
    Fixture,
    #[cfg(test)]
    Refund(refund::Prepared),
    #[cfg(test)]
    Orders(membership_orders::Probe),

    AgentWorker(serde_json::Value),
    #[cfg(test)]
    Export(refund_export::Probe),
    #[cfg(test)]
    Latency(refund_latency::Probe),
    Audit(audit::Specification),
    Leader(leader::Work),
    Asset(asset_role::Specification),
}

const DISPATCH_ROLES: [&str; 5] = [
    leader::ROLE,
    coordinator::WORKER_ROLE,
    audit::ROLE,
    asset_role::ROLE,
    coordinator::REPEAT_ROLE,
];

fn draining()->bool{env::var_os("SPECUS_COMPONENT_DRAIN").is_some_and(|p|std::path::Path::new(&p).exists())}
fn dispatch_watch() -> Result<()> {
    #[cfg(windows)]
    supervisor::start_inspector_replay()?;
    if env::var("SPECUS_ENROLLED_WORKER").as_deref()==Ok("1"){
        // Concurrent workers use independent child processes. The coordinator owns capacity.
        let mut children:Vec<std::process::Child>=Vec::new();
        let mut knowledge=Instant::now();
        let reports=Coordinator::from_env()?;
        let mut next_report=Instant::now();
        let mut delay=2u64;
        loop {
            if Instant::now()>=next_report{
                delay=if reports.flush_reports().is_ok(){2}else{(delay*2).min(60)};
                next_report=Instant::now()+Duration::from_secs(delay);
            }
            knowledge_sync::periodic(&mut knowledge);
            children.retain_mut(|child|!matches!(child.try_wait(),Ok(Some(_))));
            let ready=env::var_os("SPECUS_SEPARATE_WATCH").is_some() || std::process::Command::new(env::current_exe()?.with_file_name("runner-inspector.exe"))
                .env_remove("COORDINATOR_RUNNER_TOKEN").arg("worker-ready").status()?.success();
            if draining() && children.is_empty(){return Ok(())}
            while ready && !draining() && children.len()<2 {
                let child=std::process::Command::new(env::current_exe()?).arg(if env::var("SPECUS_TEAM_AUDITOR").as_deref()==Ok("1"){"team-once"}else{"worker-once"}).spawn()?;
                children.push(child);
            }
            std::thread::sleep(Duration::from_secs(2));
        }
    }
    let mut next_knowledge=Instant::now();
    loop {
        knowledge_sync::periodic(&mut next_knowledge);
        if let Err(error) = dispatch_once(false) {
            eprintln!("runner dispatch: {error}");
        }
        std::thread::sleep(Duration::from_secs(2));
    }
}

fn dispatch_once(log_idle: bool) -> Result<()> {
    let configured = match env::var("RUNNER_ROLE_IDS") {
        Ok(value) => Some(value),
        Err(env::VarError::NotPresent) => None,
        Err(error) => return Err(error.into()),
    };
    let roles: Vec<_> = match configured.as_deref() {
        Some(list) => list.split(',').map(str::trim).collect(),
        None => DISPATCH_ROLES.to_vec(),
    };
    for (position, role) in roles.iter().enumerate() {
        if !DISPATCH_ROLES.contains(role) || roles[..position].contains(role) {
            return Err("RUNNER_ROLE_IDS must contain distinct supported role identifiers".into());
        }
    }
    let codex_mode =
        if roles.contains(&coordinator::WORKER_ROLE) || roles.contains(&coordinator::REPEAT_ROLE) {
            codex_fixture::Mode::from_env()?
        } else {
            codex_fixture::Mode::Disabled
        };
    let coordinator = Coordinator::from_env()?;
    let Some(claim) = coordinator.claim_roles(&roles, roles.contains(&coordinator::WORKER_ROLE))?
    else {
        if log_idle {
            println!("no released task");
        }
        return Ok(());
    };
    let mode = match claim.role_id.as_str() {
        leader::ROLE => Execution::Leader,
        coordinator::WORKER_ROLE => Execution::Worker,
        audit::ROLE => Execution::Audit,
        asset_role::ROLE => Execution::Asset,
        coordinator::REPEAT_ROLE => Execution::Repeat,
        _ => return Err("coordinator returned an unsupported role".into()),
    };
    run_claim(&coordinator, claim, mode, codex_mode)
}

fn run_once(mode: Execution) -> Result<()> {
    let codex_mode = if matches!(mode, Execution::Worker | Execution::Repeat) {
        codex_fixture::Mode::from_env()?
    } else {
        codex_fixture::Mode::Disabled
    };
    let coordinator = Coordinator::from_env()?;
    let Some(claim) = coordinator.claim(mode.role(), matches!(mode, Execution::Worker))? else {
        println!("no released task");
        return Ok(());
    };
    run_claim(&coordinator, claim, mode, codex_mode)
}

fn run_claim(
    coordinator: &Coordinator,
    claim: coordinator::Claim,
    mode: Execution,
    codex_mode: codex_fixture::Mode,
) -> Result<()> {
    let role_id = mode.role();

    let prepared = (|| -> Result<_> {
        let store = path_from_env("RUNNER_ASSET_DIR", "artifacts/assets");
        claim.verify_manifest(&store, role_id)?;
        if (claim.defect_context.is_some()
            || claim.seal_context.is_some()
            || claim.impact_context.is_some())
            && !matches!(mode, Execution::Worker)
        {
            return Err("exact-build execution requires the authorized worker mode".into());
        }
        let operation = match mode {
            Execution::Fixture => Prepared::Fixture,
            Execution::Worker if agent_worker::matches(&claim) => Prepared::AgentWorker(agent_worker::prepare(&claim)?),
            #[cfg(test)]
            Execution::Worker if membership_orders::matches(&claim) => Prepared::Orders(membership_orders::Probe::prepare(&claim)?),
            #[cfg(test)]
            Execution::Worker if claim.manifest.assets.iter().any(|a|a.id=="refund-export-observer") =>
                Prepared::Export(refund_export::Probe::prepare(&claim)?),
            #[cfg(test)]
            Execution::Worker if claim.manifest.assets.iter().any(|a|a.id=="refund-latency-observer") =>
                Prepared::Latency(refund_latency::Probe::prepare(&claim)?),
            #[cfg(test)]
            Execution::Worker => Prepared::Refund(refund::Prepared::new(&claim)?),
            #[cfg(test)]
            Execution::Repeat => {
                let context = claim
                    .repeat_context
                    .as_ref()
                    .ok_or("repeat dispatch lacks original execution reference")?;
                if context.source_task_id < 1
                    || context.source_task_id == claim.task_id
                    || context.source_attempt_id < 1
                    || context.source_attempt_id == claim.attempt_id
                    || context.period_due_at < 1
                {
                    return Err("invalid original execution reference for repeat dispatch".into());
                }
                Prepared::Refund(refund::Prepared::new(&claim)?)
            }
            #[cfg(not(test))]
            Execution::Worker | Execution::Repeat => return Err("unsupported execution contract: a frozen agent-exec-v1 specification is required".into()),
            Execution::Audit => Prepared::Audit(audit::Specification::parse(&claim)?),
            Execution::Leader => Prepared::Leader(leader::Work::parse(&claim)?),
            Execution::Asset => Prepared::Asset(asset_role::Specification::parse(&claim)?),
        };
        let workspace = workspace::Workspace::new(&claim)?;
        let load_provenance = role_load::materialize(&claim, &workspace, &store)?;
        Ok((operation, workspace, load_provenance))
    })();
    let (operation, workspace, load_provenance) = match prepared {
        Ok(prepared) => prepared,
        Err(error) => {
            coordinator.load_failed(&claim, &error.to_string())?;
            return Err(error);
        }
    };
    let knowledge = match knowledge_sync::materialize(coordinator,&claim,&workspace) {
        Ok(knowledge)=>knowledge,
        Err(_)=>{eprintln!("attempt knowledge could not be authenticated before materialization");vec![]}
    };
    coordinator.loaded(&claim, workspace.id(), &load_provenance)?;
    let mut lease = coordinator.renew(&claim)?;
    #[cfg(windows)]
    if matches!(mode, Execution::Worker | Execution::Audit) && env::var("SPECUS_ENROLLED_WORKER").as_deref()==Ok("1") {
        let mut inspector=std::process::Command::new(env::current_exe()?.with_file_name("runner-inspector.exe"));
        workspace.configure_process(&mut inspector);
        inspector.envs(["COORDINATOR_URL","COORDINATOR_ADDR","COORDINATOR_INSPECTOR_TOKEN","RUNNER_INSPECTOR_ID","SPECUS_ENROLLED_WORKER"]
            .into_iter().filter_map(|k|env::var_os(k).map(|v|(k,v))));
        let status=inspector.arg(if matches!(mode,Execution::Audit){"admit-auditor"}else{"admit-worker"}).arg(coordinator.runner_id())
            .arg(claim.attempt_id.to_string()).arg(claim.generation.to_string()).status()?;
        if !status.success() {return Err("enrolled Inspector rejected worker execution".into());}
    }
    coordinator.start(&claim)?;
    let mut next_renewal = Instant::now() + Duration::from_secs(4);
    let mut keep_alive = || {
        if Instant::now() >= next_renewal {
            lease = coordinator.renew(&claim)?;
            next_renewal = Instant::now() + Duration::from_secs(4);
        }
        Ok(lease)
    };
    let (kind, outcome, performed, observations) = match operation {
        #[cfg(test)]
        Prepared::Refund(refund) => {
            let report = refund.observe(
                codex_mode,
                &workspace,
                &claim,
                coordinator.runner_id(),
                &knowledge,
                &mut keep_alive,
            );
            let kind = if claim.impact_context.is_some() {
                "controlled_refund_fix_impact"
            } else if claim.seal_context.is_some() {
                "controlled_refund_seal_regression"
            } else if claim.defect_context.is_some() {
                "controlled_refund_defect_verification"
            } else if claim.role_id == coordinator::REPEAT_ROLE {
                "controlled_refund_repeat"
            } else {
                "controlled_refund"
            };
            (kind, report.outcome, report.observed, report.observations)
        }
        Prepared::AgentWorker(spec) => {
            let (outcome, data) = agent_worker::execute(
                coordinator,
                &claim,
                &workspace,
                &spec,
                &mut keep_alive,
                |phase| {
                    coordinator.checkpoint(
                        &claim,
                        json!({
                            "execution_kind": "agent_exec_v1",
                            "phase": phase,
                            "plan_digest": spec["plan_digest"]
                        }),
                    )
                },
            )?;
            ("agent_exec_v1", outcome, data["observed"] == true, data)
        }
        #[cfg(test)]
        Prepared::Orders(probe) => {
            let (outcome,data)=probe.run(&mut keep_alive);
            ("synthetic_membership_orders",outcome,outcome!="inconclusive",data)
        }
        #[cfg(test)]
        Prepared::Export(probe) => {
            let (outcome,data)=probe.check(&workspace,&claim,coordinator.runner_id(),&mut keep_alive)?;
            ("controlled_refund_export",outcome,true,data)
        }
        #[cfg(test)]
        Prepared::Latency(probe) => {
            let data=probe.measure(&workspace,&claim,coordinator.runner_id(),&mut keep_alive)?;
            ("controlled_refund_latency","inconclusive",true,data)
        }
        Prepared::Audit(audit) => {
            let (outcome, observations) = audit.inspect(coordinator, &claim, workspace.id());
            ("controlled_refund_audit", outcome, false, observations)
        }
        Prepared::Leader(work) => {
            let context = supervisor::AppServerContext {
                workspace: &workspace,
                claim: &claim,
                runner_id: coordinator.runner_id(),
                knowledge: &knowledge,
            };
            let (outcome, evidence) = work.run(&claim.project_id, &context, &mut keep_alive)?;
            ("leader_plan", outcome, false, evidence)
        }
        Prepared::Asset(specification) => {
            let (outcome, observations) = specification.extract(coordinator, &claim, &workspace);
            ("refund_asset_candidate", outcome, false, observations)
        }
        Prepared::Fixture => (
            "deterministic_fixture",
            "inconclusive",
            false,
            serde_json::Value::Null,
        ),
    };
    lease = coordinator.renew(&claim)?;
    let knowledge_receipt = if kind == "leader_plan" {
        &observations["planner_receipt"]
    } else {
        &observations["codex_analysis"]["receipt"]
    };
    if !knowledge.is_empty()
        && knowledge_sync::report_discovery(coordinator,&claim,&workspace,&knowledge,&knowledge_receipt["knowledge_discovery"]).is_err() {
        eprintln!("attempt knowledge discovery receipt could not be recorded");
    }
    if knowledge_agent::report_use(coordinator,&claim,&knowledge_receipt["knowledge_events"]).is_err() {
        eprintln!("attempt knowledge adoption or reading receipt could not be recorded");
    }
    let materialized = knowledge.iter().map(|source| json!({
        "source_id":source["source_id"],"commit":source["commit"],"snapshot":source["snapshot"],
        "workspace_id":source["workspace_id"],"project_id":source["project_id"],
        "entry_count":source["entry_count"],"basis":source["basis"],
    })).collect::<Vec<_>>();
    let mut checkpoint = json!({
        "execution_kind": kind,
        "phase": "observation_completed",
        "lease_expires_at": lease,
        "business_execution_performed": performed,
        "role_id": claim.role_id,
        "workspace_id": workspace.id(),
    });
    if !load_provenance.is_empty() {
        checkpoint["load_provenance"] = json!(&load_provenance);
    }
    if let Some(envelope) = &claim.manifest.envelope {
        checkpoint["manifest_envelope"] = json!(envelope);
    }
    if !knowledge.is_empty() { checkpoint["knowledge_materialized"] = json!(&materialized); }
    if matches!(kind, "browser_exploration" | "agent_exec_v1") {
        checkpoint["browser_observation"] = observations["reason"].clone();
    }
    coordinator.checkpoint(&claim, checkpoint)?;

    let report = if kind == "leader_plan" {
        observations
    } else {
        let mut report = json!({
            "schema_version": 1,
            "execution_kind": kind,
            "task_id": claim.task_id,
            "project_id": claim.project_id,
            "attempt_id": claim.attempt_id,
            "generation": claim.generation,
            "runner_id": coordinator.runner_id(),
            "role_id": claim.role_id,
            "workspace_id": workspace.id(),
            "workspace_boundary": "attempt_working_directory",
            "task_has_objective": !claim.objective.trim().is_empty(),
            "task_has_expectation": !claim.expectation.trim().is_empty(),
            "manifest_digest": claim.manifest.digest,
            "verified_assets": claim.manifest.assets,
            "business_execution_performed": performed,
            "outcome": outcome,
            "observations": observations,
            "repeat_context": claim.repeat_context,
        });
        if !load_provenance.is_empty() {
            report["load_provenance"] = json!(&load_provenance);
        }
        if let Some(envelope) = &claim.manifest.envelope {
            report["manifest_envelope"] = json!(envelope);
        }
        if !knowledge.is_empty() { report["knowledge_materialized"] = json!(&materialized); }
        if let Some(context) = &claim.defect_context {
            report["defect_context"] = json!(context);
        }
        if let Some(context) = &claim.seal_context {
            report["seal_context"] = json!(context);
        }
        if let Some(context) = &claim.impact_context {
            report["impact_context"] = json!(context);
        }
        report
    };
    let contents = serde_json::to_string(&report)?;
    let evidence = coordinator.upload(&claim, &contents)?;
    coordinator.submit(&claim, outcome, &evidence)?;
    #[cfg(windows)]
    if let Ok(outbox) = workspace.inspector_outbox()
        && outbox
            .canonicalize()
            .is_ok_and(|resolved| resolved == outbox)
    {
        // Submitted attempts cannot later receive a stop command. Retain local
        // independent exit proof until this transition has succeeded.
        let _ = std::fs::remove_file(outbox.join(format!("receipt-{}.json", workspace.id())));
    }
    println!(
        "task={} attempt={} outcome={outcome} evidence={}",
        claim.task_id, claim.attempt_id, evidence.reference
    );
    Ok(())
}

fn path_from_env(name: &str, default: &str) -> PathBuf {
    env::var_os(name).map_or_else(|| PathBuf::from(default), PathBuf::from)
}
