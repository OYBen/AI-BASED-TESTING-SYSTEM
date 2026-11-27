mod asset_role;
mod audit;
#[cfg(not(windows))]
mod browser;
mod codex_fixture;
mod coordinator;
#[cfg(windows)]
mod inspector_protocol;
mod leader;
mod manifest_envelope;
mod refund;
mod role_load;
mod role_probe;
mod supervisor;
mod workspace;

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
        Some("once") if args.len() == 1 => run_once(Execution::Fixture),
        Some("refund-once") if args.len() == 1 => run_once(Execution::Refund),
        Some("audit-once") if args.len() == 1 => run_once(Execution::Audit),
        Some("leader-once") if args.len() == 1 => run_once(Execution::Leader),
        Some("asset-once") if args.len() == 1 => run_once(Execution::Asset),
        Some("repeat-once") if args.len() == 1 => run_once(Execution::Repeat),
        Some("dispatch-once") if args.len() == 1 => dispatch_once(),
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
            "usage: runner dispatch-once | once | refund-once | audit-once | leader-once | asset-once | repeat-once | codex-probe | role-probe | job-probe (Windows)"
                .into(),
        ),
    }
}

enum Execution {
    Fixture,
    Refund,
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
            Self::Refund | Self::Fixture => coordinator::WORKER_ROLE,
        }
    }
}

enum Prepared {
    Fixture,
    Refund(refund::Prepared),
    Audit(audit::Specification),
    Leader(leader::Proposal),
    Asset(asset_role::Specification),
}

const DISPATCH_ROLES: [&str; 5] = [
    leader::ROLE,
    coordinator::WORKER_ROLE,
    audit::ROLE,
    asset_role::ROLE,
    coordinator::REPEAT_ROLE,
];

fn dispatch_once() -> Result<()> {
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
        println!("no released task");
        return Ok(());
    };
    let mode = match claim.role_id.as_str() {
        leader::ROLE => Execution::Leader,
        coordinator::WORKER_ROLE => Execution::Refund,
        audit::ROLE => Execution::Audit,
        asset_role::ROLE => Execution::Asset,
        coordinator::REPEAT_ROLE => Execution::Repeat,
        _ => return Err("coordinator returned an unsupported role".into()),
    };
    run_claim(&coordinator, claim, mode, codex_mode)
}

fn run_once(mode: Execution) -> Result<()> {
    let codex_mode = if matches!(mode, Execution::Refund | Execution::Repeat) {
        codex_fixture::Mode::from_env()?
    } else {
        codex_fixture::Mode::Disabled
    };
    let coordinator = Coordinator::from_env()?;
    let Some(claim) = coordinator.claim(mode.role(), matches!(mode, Execution::Refund))? else {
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
            && !matches!(mode, Execution::Refund)
        {
            return Err("exact-build execution requires the controlled refund mode".into());
        }
        let operation = match mode {
            Execution::Fixture => Prepared::Fixture,
            Execution::Refund => Prepared::Refund(refund::Prepared::new(&claim)?),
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
            Execution::Audit => Prepared::Audit(audit::Specification::parse(&claim)?),
            Execution::Leader => Prepared::Leader(leader::Proposal::parse(&claim)?),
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
    coordinator.loaded(&claim, workspace.id(), &load_provenance)?;
    let mut lease = coordinator.renew(&claim)?;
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
        Prepared::Refund(refund) => {
            let report = refund.observe(
                codex_mode,
                &workspace,
                &claim,
                coordinator.runner_id(),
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
        Prepared::Audit(audit) => {
            let (outcome, observations) = audit.inspect(coordinator, &claim, workspace.id());
            ("controlled_refund_audit", outcome, false, observations)
        }
        Prepared::Leader(proposal) => {
            let (outcome, evidence) = proposal.evidence()?;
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
    println!(
        "task={} attempt={} outcome={outcome} evidence={}",
        claim.task_id, claim.attempt_id, evidence.reference
    );
    Ok(())
}

fn path_from_env(name: &str, default: &str) -> PathBuf {
    env::var_os(name).map_or_else(|| PathBuf::from(default), PathBuf::from)
}
