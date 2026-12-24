mod asset_catalog_api;
mod asset_tasks_api;
mod defect_api;
mod delivery_api;
mod evidence;
mod fix_impact_api;
mod group_delivery_api;
mod group_repeat_api;
mod human_api;
mod inspector;
#[path = "../../refund_rule.rs"]
mod refund_rule;
mod manifest_contract;
mod execution_node_api;
mod enrolled_inspector_api;
mod execution_node_release;
mod master_process;
mod dingtalk_host;
mod master_case_resume_api;
mod master_worker;
mod master_project_planning_api;
mod mcp_api;
mod model;
mod ops_api;
mod pilot_refund_fixture;
mod plan_api;
mod repeat_api;
mod review_api;
mod role_assets;
mod rule_change_api;
mod runner_auth;
mod knowledge_runner_api;
mod hindsight;
mod runner_revocation_api;
mod seal_api;
mod store;
mod tool_broker_api;
mod work_control_api;
mod workbench_api;
mod workbench_mail;
mod workbench_session_api;
mod workspace_auth_api;
mod workspace_delivery_api;
mod workspace_direct_api;

use std::{
    env,
    error::Error as StdError,
    net::SocketAddr,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use axum::{
    Extension, Json, Router,
    extract::{DefaultBodyLimit, Path, Query, Request, State},
    http::{HeaderMap, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde_json::json;
use tokio::net::TcpListener;

use crate::{
    human_api::{HumanAction, HumanPolicy},
    inspector::{RegisterNode},
    model::{
        AssetRevision, Checkpoint, ClaimRequest, Error, EvidenceUpload, Fence, Intake, LoadFailed,
        Loaded, OutboxQuery, Release, Requeue, Revoke, StopReceipt, Submission,
    },
    runner_auth::{RunnerPolicy, RunnerPrincipal, RunnerRequestGate},
    store::{
        Store,
        workspace_scope::{ConfirmWorkspaceMapping, WorkspaceIntake},
    },
};

type SharedStore = Arc<Mutex<Store>>;

#[derive(Clone)]
struct TaskIntakePolicy {
    engineering_token: Arc<str>,
    workspace_enabled: bool,
}

#[derive(serde::Deserialize)]
#[serde(untagged)]
enum TaskIntake {
    Workspace(WorkspaceIntake),
    Legacy(Intake),
}

impl IntoResponse for Error {
    fn into_response(self) -> Response {
        let (code, message) = match self {
            Self::BadRequest(message) => (StatusCode::BAD_REQUEST, message),
            Self::Unauthorized => (StatusCode::UNAUTHORIZED, "invalid bearer token"),
            Self::Forbidden(message) => (StatusCode::FORBIDDEN, message),
            Self::NotFound => (StatusCode::NOT_FOUND, "task or attempt not found"),
            Self::Unavailable(message) => (StatusCode::SERVICE_UNAVAILABLE, message),
            Self::Conflict(message) => (StatusCode::CONFLICT, message),
            Self::Internal(details) => {
                eprintln!("coordinator error: {details}");
                (StatusCode::INTERNAL_SERVER_ERROR, "coordinator error")
            }
        };
        (code, Json(json!({"error":message}))).into_response()
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn StdError>> {
    if let [_,mode,kind]=env::args().collect::<Vec<_>>().as_slice() && matches!(mode.as_str(),"--shadow-propose"|"--shadow-score"){
        println!("{}",store::evolution::isolated(mode,kind));return Ok(())
    }
    if env::args_os().skip(1).eq([std::ffi::OsString::from("--hindsight-withdraw")]) {
        hindsight::withdraw_retired().await.ok_or("Hindsight withdrawal pending or unconfigured")?;
        println!("Hindsight withdrawal verified for configured documents");
        return Ok(())
    }
    let mut arguments = env::args_os().skip(1);
    if arguments.next().as_deref() == Some(std::ffi::OsStr::new("--verify-pilot-refund-fixture"))
        && arguments.next().is_none()
    {
        pilot_refund_fixture::verify_without_listener().await;
        println!("refund pilot verification passed: same router, valid window, closed window, expiry, no listener");
        return Ok(());
    }
    let address: SocketAddr = env::var("COORDINATOR_ADDR")
        .unwrap_or_else(|_| "127.0.0.1:8787".to_string())
        .parse()?;
    let listen_scope = match env::var("COORDINATOR_LISTEN_SCOPE") {
        Ok(scope) => scope,
        Err(env::VarError::NotPresent) => "loopback".into(),
        Err(error) => return Err(error.into()),
    };
    validate_listen_scope(address, &listen_scope)?;
    let refund_fixture_mode = match env::var("COORDINATOR_PILOT_REFUND_FIXTURE") {
        Ok(value) => Some(value),
        Err(env::VarError::NotPresent) => None,
        Err(error) => return Err(error.into()),
    };
    let refund_fixture_enabled = pilot_refund_fixture::enabled(refund_fixture_mode.as_deref(), address)?;
    let workbench = match env::var("COORDINATOR_ENABLE_WORKBENCH").as_deref() {
        Ok("1") if address.ip().is_loopback() => true,
        Ok("0") | Err(env::VarError::NotPresent) => false,
        _ => return Err("workbench can only be enabled on a loopback listener".into()),
    };
    let workbench_engineering = match env::var("COORDINATOR_WORKBENCH_ENGINEERING").as_deref() {
        Ok("1") if workbench && address.ip().is_loopback() => true,
        Ok("0") | Err(env::VarError::NotPresent) => false,
        _ => return Err("workbench engineering mode requires the loopback workbench".into()),
    };
    let intake_token = token("COORDINATOR_INTAKE_TOKEN")?;
    let runner_token = optional_token("COORDINATOR_RUNNER_TOKEN")?;
    if runner_token.as_ref() == Some(&intake_token) {
        return Err("intake and runner tokens must be distinct".into());
    }
    let inspector_token = match env::var("COORDINATOR_INSPECTOR_TOKEN") {
        Ok(value) => {
            let inspector = require_token("COORDINATOR_INSPECTOR_TOKEN", value)?;
            if inspector == intake_token || runner_token.as_ref() == Some(&inspector) {
                return Err("inspector token must differ from intake and runner tokens".into());
            }
            Some(inspector)
        }
        Err(env::VarError::NotPresent) => None,
        Err(error) => return Err(error.into()),
    };
    let delivery_token = match env::var("COORDINATOR_DELIVERY_TOKEN") {
        Ok(value) => {
            let delivery = require_token("COORDINATOR_DELIVERY_TOKEN", value)?;
            if delivery == intake_token
                || runner_token.as_ref() == Some(&delivery)
                || inspector_token.as_ref() == Some(&delivery)
            {
                return Err(
                    "delivery token must differ from intake, runner and inspector tokens".into(),
                );
            }
            Some(delivery)
        }
        Err(env::VarError::NotPresent) => None,
        Err(error) => return Err(error.into()),
    };
    let review_token = optional_token("COORDINATOR_REVIEW_TOKEN")?;
    let acceptance_token = optional_token("COORDINATOR_ACCEPTANCE_TOKEN")?;
    let plan_token = optional_token("COORDINATOR_PLAN_TOKEN")?;
    let mcp_token = optional_token("COORDINATOR_MCP_TOKEN")?;
    let human_admin_token = optional_token("COORDINATOR_HUMAN_ADMIN_TOKEN")?;
    let runner_admin_token = optional_token("COORDINATOR_RUNNER_ADMIN_TOKEN")?;
    let workspace_admin_token = optional_token("COORDINATOR_WORKSPACE_AUTH_ADMIN_TOKEN")?;
    let ops_token = optional_token("COORDINATOR_OPS_TOKEN")?;
    let workbench_asset_dir = match env::var_os("COORDINATOR_WORKBENCH_ASSET_DIR") {
        Some(raw) if !raw.is_empty() => {
            let dir = PathBuf::from(raw);
            if !dir.is_dir() {
                return Err("COORDINATOR_WORKBENCH_ASSET_DIR must be an existing directory".into());
            }
            Some(Arc::new(dir))
        }
        _ => None,
    };
    let product_bootstrap = if workbench && !workbench_engineering {
        Some(
            workspace_admin_token
                .clone()
                .ok_or("product workbench setup requires COORDINATOR_WORKSPACE_AUTH_ADMIN_TOKEN")?,
        )
    } else {
        None
    };
    let workspace_direct = match env::var("COORDINATOR_ENABLE_WORKSPACE_DIRECT").as_deref() {
        Ok("1") if address.ip().is_loopback() && workspace_admin_token.is_some() => true,
        Ok("0") | Err(env::VarError::NotPresent) => false,
        _ => return Err(
            "Workspace direct mode requires a loopback listener and local workspace authorization"
                .into(),
        ),
    };
    if workspace_admin_token.is_some() && !address.ip().is_loopback() {
        return Err("synthetic workspace authorization requires a loopback listener".into());
    }
    let project_required = match env::var("COORDINATOR_HUMAN_AUTH_MODE").as_deref() {
        Ok("local-fixture") if address.ip().is_loopback() => false,
        Ok("project-required") => true,
        Err(env::VarError::NotPresent) => !address.ip().is_loopback(),
        _ => {
            return Err(
                "human auth mode must be project-required or loopback local-fixture".into(),
            );
        }
    };
    let mcp_project = match env::var("COORDINATOR_MCP_PROJECT_ID") {
        Ok(project) if !project.trim().is_empty() && project.len() <= 128 => Some(project),
        Ok(_) => return Err("invalid COORDINATOR_MCP_PROJECT_ID".into()),
        Err(env::VarError::NotPresent) => None,
        Err(error) => return Err(error.into()),
    };
    if mcp_token.is_some() != mcp_project.is_some()
        || (mcp_token.is_some() && !address.ip().is_loopback())
    {
        return Err("synthetic MCP requires a token, fixed project and loopback listener".into());
    }
    let credentials = [
        Some(&intake_token),
        runner_token.as_ref(),
        inspector_token.as_ref(),
        delivery_token.as_ref(),
        review_token.as_ref(),
        acceptance_token.as_ref(),
        plan_token.as_ref(),
        mcp_token.as_ref(),
        human_admin_token.as_ref(),
        runner_admin_token.as_ref(),
        workspace_admin_token.as_ref(),
        ops_token.as_ref(),
    ];
    let mut unique = std::collections::HashSet::new();
    if credentials
        .into_iter()
        .flatten()
        .any(|token| !unique.insert(token))
    {
        return Err("configured service tokens must each be distinct".into());
    }
    let runner_policy = Arc::new(RunnerPolicy::from_env(
        address.ip().is_loopback(),
        runner_token.clone(),
        &credentials,
    )?);
    let database = env_path("COORDINATOR_DB", "coordinator.sqlite");
    let evidence = env_path("COORDINATOR_EVIDENCE_DIR", "artifacts/evidence");
    let mut store =
        Store::open(&database, evidence).map_err(|error| format!("database: {error:?}"))?;
    let fence_path = env::var_os("COORDINATOR_CONVERSATION_FENCE_PATH")
        .map(PathBuf::from)
        .unwrap_or_else(|| database.with_extension("conversation-fence.sqlite"));
    let allow_adoption = match env::var("COORDINATOR_INITIALIZE_CONVERSATION_FENCE").as_deref() {
        Ok("1") => true,
        Ok("0") | Err(env::VarError::NotPresent) => false,
        _ => return Err("COORDINATOR_INITIALIZE_CONVERSATION_FENCE must be 0 or 1".into()),
    };
    store
        .enable_conversation_recovery_fence(&database, &fence_path, allow_adoption)
        .map_err(|error| format!("conversation recovery fence: {error:?}"))?;
    let allow_fixture_body = match env::var("COORDINATOR_CONVERSATION_BODY_MODE").as_deref() {
        Ok("synthetic-fixture") if address.ip().is_loopback() => true,
        Ok("disabled") | Err(env::VarError::NotPresent) => false,
        _ => return Err("conversation fixture bodies require a loopback listener".into()),
    };
    store.set_conversation_body_enabled(allow_fixture_body);
    store.prepare_managed_dingtalk_restart().map_err(|error| format!("managed integration startup: {error:?}"))?;
    let mut master_process = master_process::ProcessConfig::from_env(address.ip().is_loopback())?;
    let (managed_master, managed_status) = match master_process::ProcessConfig::managed_from_env() {
        Ok(Some(process)) => (Some(process), "running"),
        Ok(None) => (None, "disabled: driver not configured"),
        Err(_) => (None, "unavailable: invalid driver configuration"),
    };
    if managed_master.is_some() && master_process.is_some() {
        return Err("managed Master and trial Master cannot run together".into());
    }
    if managed_master.is_some() {
        master_process = managed_master;
    }
    let master_tick=workbench_session_seconds("COORDINATOR_MASTER_TICK_MS", 250)?;
    let master_trial=env::var_os("COORDINATOR_MASTER_TRIAL_PROFILE").map(PathBuf::from);
    if master_trial.is_some() && address.port() == 8791 {
        return Err("COORDINATOR_MASTER_TRIAL_PROFILE is prohibited on production port 8791 (2026-12-15 ruling)".into());
    }
    if master_process.is_none() && master_trial.is_some() {
        return Err("Master trial requires the configured model driver".into());
    }
    if let Some(process)=master_process.as_ref() {
        if !(1..=5000).contains(&master_tick) {return Err("invalid Master queue tick".into());}
        if process.is_managed() {
            if master_trial.is_some() || env::var_os("COORDINATOR_MASTER_APP").is_some() {
                return Err("managed Master cannot use a trial scope".into());
            }
            store.resume_managed_master_supervision()
                .map_err(|error| format!("managed Master recovery: {error:?}"))?;
        } else if let Some(profile)=master_trial {
            if !process.uses_model() || env::var_os("COORDINATOR_MASTER_APP").is_some() || !address.ip().is_loopback() {
                return Err("Master trial requires the isolated model driver and one exact source profile".into());
            }
            let metadata=std::fs::metadata(&profile)?;
            if !metadata.is_file() || metadata.len()>8192 {
                return Err("invalid Master trial profile file".into());
            }
            let scope=serde_json::from_slice(&std::fs::read(profile)?)
                .map_err(|_| "invalid Master trial profile structure")?;
            let now=unix_seconds().map_err(|error|format!("Master trial clock: {error:?}"))?;
            store.enable_master_trial(scope,now)
                .map_err(|error|format!("Master trial configuration: {error:?}"))?;
        } else {
            if address.port()==8791 { return Err("Master simulator and development model mode require an isolated listener".into()); }
            store.enable_master_fixture(env::var("COORDINATOR_MASTER_APP")?)
                .map_err(|error|format!("Master fixture configuration: {error:?}"))?;
        }
        let group_window = workbench_session_seconds("COORDINATOR_MASTER_GROUP_WINDOW_SECONDS", 60)?;
        if process.is_managed() {
            store.set_master_group_window(group_window)
        } else {
            store.configure_master_scheduler(group_window)
        }
        .map_err(|error| format!("Master scheduler configuration: {error:?}"))?;
    }
    store.set_workspace_direct(workspace_direct);
    store.set_workspace_product_session(product_bootstrap.is_some());
    if product_bootstrap.is_some() {
        store
            .ensure_workbench_superadmin(unix_seconds().map_err(|error| format!("{error:?}"))?)
            .map_err(|error| format!("workbench superadmin: {error:?}"))?;
    }
    if let Ok(project) = env::var("COORDINATOR_AUTOMATIC_LEADER_PROJECT") {
        store
            .set_automatic_leader_project(project)
            .map_err(|error| format!("automatic Leader: {error:?}"))?;
    }
    let mut human_policy = HumanPolicy::new(
        project_required,
        Arc::clone(&intake_token),
        plan_token.clone(),
        review_token.clone(),
        acceptance_token.clone(),
        &credentials,
    );
    human_policy
        .reserved_digests
        .extend(runner_policy.digests().cloned());
    store
        .reject_human_engineering_overlap(&human_policy)
        .map_err(|error| format!("human authorization: {error:?}"))?;
    store
        .reject_workspace_token_overlap(&human_policy)
        .map_err(|error| format!("workspace authorization: {error:?}"))?;
    let execution_node_release = execution_node_release::ExecutionNodeRelease::load()?.map(Arc::new);
    let human_policy = Arc::new(human_policy);
    let start_event = store::checklist_provider::watermark(&store)?;
    let store = Arc::new(Mutex::new(store));
    tokio::spawn(store::checklist_provider::watch(store.clone(),start_event));
    let started_at = std::time::Instant::now();
    let listener = TcpListener::bind(address).await?;
    println!("coordinator listening on {}", listener.local_addr()?);
    tokio::spawn(store::project_index::watch(store.clone()));
    let lease_sweep = tokio::spawn(sweep_leases(Arc::clone(&store)));
    #[cfg(windows)]
    let managed_dingtalk = tokio::spawn(dingtalk_host::supervise(
        Arc::clone(&store), format!("http://{}",listener.local_addr()?),
    ));
    eprintln!("managed Master: {managed_status}");
    let master_worker = master_process.map(|process| tokio::spawn(
        master_worker::run(Arc::clone(&store),process,Duration::from_millis(master_tick as u64))
    ));
    let workspace_workbench_enabled = workspace_admin_token.is_some();
    let mut app = router(
        Arc::clone(&store),
        intake_token,
        Arc::clone(&runner_policy),
        inspector_token,
        delivery_token,
        acceptance_token,
        mcp_token,
        mcp_project,
        Arc::clone(&human_policy),
        human_admin_token,
        workspace_admin_token,
    );
    app=app.layer(Extension(execution_node_release.clone()));
    if refund_fixture_enabled {
        app = app.merge(pilot_refund_fixture::routes(Arc::clone(&store)));
    }
    if let Some(token) = runner_admin_token {
        app = app.merge(
            runner_revocation_api::routes(token, Arc::clone(&runner_policy)).with_state(Arc::clone(&store)),
        );
    }
    if let Some(token) = ops_token {
        app = app.merge(ops_api::routes(
            token,
            database.clone(),
            started_at,
            Arc::clone(&store),
        ));
    }
    if workbench {
        if workspace_workbench_enabled && std::env::var_os("COORDINATOR_DB").is_some(){workbench_api::supervise_inspector();tokio::spawn(workbench_api::insight_watch());}
        app = app.merge(
            workbench_api::routes(workspace_workbench_enabled, workbench_engineering)
                .merge(master_case_resume_api::workbench_routes())
                .layer(Extension(workbench_api::WorkbenchAssetDir(workbench_asset_dir)))
                .layer(Extension(human_policy))
                .layer(Extension(execution_node_release))
                .layer(Extension(runner_policy))
                .with_state(Arc::clone(&store)),
        );
    }
    if let Some(bootstrap) = product_bootstrap {
        let policy = workbench_session_api::SessionPolicy::new(
            listener.local_addr()?,
            env::var("COORDINATOR_WORKBENCH_ORIGIN").ok(),
            bootstrap,
            workbench_session_seconds("COORDINATOR_WORKBENCH_IDLE_SECONDS", 1800)?,
            workbench_session_seconds("COORDINATOR_WORKBENCH_MAX_SECONDS", 28800)?,
        )?
        .with_mail(workbench_mail::MailRelay::from_env()?);
        app = app
            .merge(workbench_session_api::routes(policy.clone()).with_state(Arc::clone(&store)))
            .layer(middleware::from_fn_with_state(
                (store, policy),
                workbench_session_api::attach_session,
            ));
    }
    let server = axum::serve(
        listener,
        app.layer(middleware::from_fn(
            workbench_session_api::reject_internal_session,
        )),
    )
    .with_graceful_shutdown(shutdown_signal())
    .await;
    lease_sweep.abort();
    #[cfg(windows)] { managed_dingtalk.abort(); let _ = managed_dingtalk.await; }
    if let Some(worker)=master_worker { worker.abort(); }
    server.map_err(Into::into)
}

fn workbench_session_seconds(name: &str, default: i64) -> Result<i64, Box<dyn StdError>> {
    match env::var(name) {
        Ok(value) => Ok(value.parse()?),
        Err(env::VarError::NotPresent) => Ok(default),
        Err(error) => Err(error.into()),
    }
}

fn validate_listen_scope(address: SocketAddr, scope: &str) -> Result<(), &'static str> {
    match scope {
        "loopback" if address.ip().is_loopback() => Ok(()),
        "private-network" if address.is_ipv4() && address.ip().is_unspecified() => Ok(()),
        "loopback" => Err("coordinator must bind to a loopback address by default"),
        "private-network" => Err("private-network mode requires an IPv4 wildcard address"),
        _ => Err("COORDINATOR_LISTEN_SCOPE must be loopback or private-network"),
    }
}

async fn sweep_leases(store: SharedStore) {
    let mut ticker = tokio::time::interval(Duration::from_secs(2));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut last_retention_sweep=None;
    loop {
        ticker.tick().await;
        // This also runs without client traffic. Reconcile still requires a stop receipt.
        if let Err(error) = stored(Arc::clone(&store), |db, now| db.tick_repeats(now)).await {
            eprintln!("lease and repeat sweep failed: {error:?}");
        }
        if last_retention_sweep.is_none_or(|started:tokio::time::Instant|started.elapsed()>=Duration::from_secs(60)) {
            if let Err(error)=stored(Arc::clone(&store),|db,now|db.sweep_conversation_retention(now)).await {
                eprintln!("conversation retention sweep failed: {error:?}");
            }
            if let Err(error)=stored(Arc::clone(&store),|db,now|db.sweep_external_inspector(now)).await {
                eprintln!("external inspector sweep failed: {error:?}");
            }
            last_retention_sweep=Some(tokio::time::Instant::now());
        }
    }
}

async fn shutdown_signal() {
    #[cfg(unix)]
    {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut terminate) => {
                tokio::select! {
                    _ = terminate.recv() => return,
                    result = tokio::signal::ctrl_c() => {
                        if let Err(error) = result {
                            eprintln!("cannot listen for Ctrl-C: {error}");
                            terminate.recv().await;
                        }
                        return;
                    }
                }
            }
            Err(error) => eprintln!("cannot listen for SIGTERM: {error}"),
        }
    }
    if let Err(error) = tokio::signal::ctrl_c().await {
        eprintln!("cannot listen for Ctrl-C: {error}");
        std::future::pending::<()>().await;
    }
}

fn env_path(name: &str, default: &str) -> PathBuf {
    env::var_os(name)
        .map(PathBuf::from)
        .unwrap_or_else(|| default.into())
}

fn token(name: &str) -> Result<Arc<str>, Box<dyn StdError>> {
    let value = env::var(name).map_err(|_| format!("{name} is required"))?;
    require_token(name, value)
}

fn optional_token(name: &str) -> Result<Option<Arc<str>>, Box<dyn StdError>> {
    match env::var(name) {
        Ok(value) => require_token(name, value).map(Some),
        Err(env::VarError::NotPresent) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn require_token(name: &str, value: String) -> Result<Arc<str>, Box<dyn StdError>> {
    if value.is_empty() || value.len() > 512 || !value.bytes().all(|byte| byte.is_ascii_graphic()) {
        return Err(format!("{name} must be a nonempty ASCII token without spaces").into());
    }
    Ok(Arc::from(value))
}

fn router(
    store: SharedStore,
    intake_token: Arc<str>,
    runner_policy: Arc<RunnerPolicy>,
    inspector_token: Option<Arc<str>>,
    delivery_token: Option<Arc<str>>,
    acceptance_token: Option<Arc<str>>,
    mcp_token: Option<Arc<str>>,
    mcp_project: Option<String>,
    human_policy: Arc<HumanPolicy>,
    human_admin_token: Option<Arc<str>>,
    workspace_admin_token: Option<Arc<str>>,
) -> Router {
    let task_intake = Router::new()
        .route("/v1/tasks", post(intake_task))
        .route("/v1/tasks/{id}", get(task_status))
        .layer(Extension(TaskIntakePolicy {
            engineering_token: Arc::clone(&intake_token),
            workspace_enabled: workspace_admin_token.is_some(),
        }));
    let intake = Router::new()
        .route("/v1/tasks/{id}/attempts", get(attempt_history))
        .route("/v1/tasks/{id}/alerts", get(inspector_alerts))
        .route("/v1/tasks/{id}/revoke", post(revoke))
        .route("/v1/tasks/{id}/requeue", post(requeue))
        .route("/v1/outbox", get(outbox))
        // The local intake token is an engineering credential, not project-scoped RBAC.
        .route("/v1/assets/withdrawals", post(withdraw_asset))
        .merge(delivery_api::intake_routes())
        .merge(asset_catalog_api::engineering_routes())
        .merge(asset_tasks_api::engineering_routes())
        .route_layer(middleware::from_fn_with_state(intake_token, authorize));
    let runner = Router::new()
        .route("/v1/claims", post(claim_task))
        .route("/v1/attempts/{id}/renew", post(renew))
        .route("/v1/attempts/{id}/loaded", post(loaded))
        .route("/v1/attempts/{id}/load-failed", post(load_failed))
        .route("/v1/attempts/{id}/start", post(start))
        .route("/v1/attempts/{id}/checkpoint", post(checkpoint))
        .route("/v1/attempts/{id}/runtime-assist/lease-credential", post(lease_runtime_assist_credential))
        .route("/v1/attempts/{id}/runtime-assist/report", post(report_runtime_assist_outcome))
        .route(
            "/v1/attempts/{id}/evidence",
            post(upload_evidence).layer(DefaultBodyLimit::max(evidence::MAX_UPLOAD_REQUEST_BYTES)),
        )
        .route("/v1/attempts/{id}/submit", post(submit))
        .route(
            "/v1/attempts/{id}/review-inputs/{digest}",
            post(review_api::review_input),
        )
        .merge(asset_tasks_api::runner_routes())
        .merge(master_project_planning_api::routes())
        .merge(knowledge_runner_api::routes())
        .merge(tool_broker_api::runner_routes())
        .route_layer(middleware::from_fn_with_state(
            RunnerRequestGate::new(Arc::clone(&store), runner_policy),
            runner_auth::authorize,
        ));
    let app = Router::new()
        .route("/healthz", get(|| async { StatusCode::NO_CONTENT }))
        .route("/v1/tasks/{id}/release", post(release_task))
        .route("/v1/tasks/{id}/waiting-release", post(release_waiting_task))
        .merge(task_intake)
        .merge(intake)
        .merge(runner)
        .merge(asset_catalog_api::project_routes());
    let app = if let Some(inspector_token) = inspector_token {
        app.merge(
            Router::new()
                .route("/v1/attempts/{id}/stop-confirmed", post(stop_confirmed))
                .route("/v1/inspector/nodes", post(register_inspector))
                .route(
                    "/v1/inspector/nodes/{inspector_id}/commands",
                    get(inspector_commands),
                )
                .route("/v1/inspector/observations", post(inspector_observation))
                .merge(master_project_planning_api::inspector_routes())
                .route("/v1/inspector/attempts/{id}/binding", post(inspector_app_server_binding))
                .route(
                    "/v1/inspector/commands/{id}/receipt",
                    post(inspector_receipt),
                )
                .route_layer(middleware::from_fn_with_state(inspector_token, authorize)),
        )
    } else {
        app
    };
    let app = if let Some(token) = delivery_token {
        app.merge(delivery_api::adapter_routes(token))
    } else {
        app
    };
    let app = if let Some(token) = workspace_admin_token {
        app.merge(
            Router::new()
                .route(
                    "/v1/workspace-admin/legacy-mappings",
                    post(confirm_workspace_mapping),
                )
                .route_layer(middleware::from_fn_with_state(
                    Arc::clone(&token),
                    authorize,
                )),
        )
        .merge(workspace_auth_api::routes(Some(token)))
        .merge(master_case_resume_api::bridge_routes())
        .merge(workspace_delivery_api::routes())
        .merge(workspace_direct_api::routes())
        .merge(mcp_api::workspace_routes(Arc::clone(&store)))
    } else {
        app
    };
    app.merge(mcp_api::routes(Arc::clone(&store), mcp_token, mcp_project))
        .merge(repeat_api::routes(acceptance_token.clone()))
        .merge(review_api::routes())
        .merge(plan_api::routes())
        .merge(human_api::routes(human_admin_token.clone()))
        .merge(delivery_api::human_routes())
        .merge(work_control_api::routes())
        .merge(tool_broker_api::human_routes(human_admin_token))
        .merge(defect_api::routes())
        .merge(rule_change_api::routes())
        .merge(group_delivery_api::routes())
        .merge(group_repeat_api::routes())
        .merge(fix_impact_api::routes())
        .merge(seal_api::routes())
        .merge(execution_node_api::routes())
        .merge(enrolled_inspector_api::routes())
        .layer(Extension(human_policy))
        .layer(DefaultBodyLimit::max(96 * 1024))
        .with_state(store)
}

async fn authorize(State(expected): State<Arc<str>>, request: Request, next: Next) -> Response {
    let supplied = request
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "));
    if !supplied.is_some_and(|value| same_token(value, &expected)) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error":"invalid bearer token"})),
        )
            .into_response();
    }
    next.run(request).await
}

fn same_token(supplied: &str, expected: &str) -> bool {
    if supplied.len() != expected.len() {
        return false;
    }
    supplied
        .bytes()
        .zip(expected.bytes())
        .fold(0u8, |difference, (a, b)| difference | (a ^ b))
        == 0
}

async fn stored<T: Send + 'static>(
    store: SharedStore,
    operation: impl FnOnce(&mut Store, i64) -> Result<T, Error> + Send + 'static,
) -> Result<T, Error> {
    tokio::task::spawn_blocking(move || {
        let _browser_authority=store::workbench_accounts::BrowserAuthority::begin();
        let mut store = store
            .lock()
            .map_err(|_| Error::Internal("store lock poisoned".to_string()))?;
        let now = unix_seconds()?;
        store.expire_leases(now)?;
        operation(&mut store, now)
    })
    .await
    .map_err(|error| Error::Internal(error.to_string()))?
}

/// Read-only store execution path that avoids triggering `expire_leases`
/// (`TransactionBehavior::Immediate` SQLite write lock) on pure GET queries.
/// Lease expiry continues on the 2-second `sweep_leases` background ticker and write paths.
pub(crate) async fn stored_read<T: Send + 'static>(
    store: SharedStore,
    operation: impl FnOnce(&mut Store, i64) -> Result<T, Error> + Send + 'static,
) -> Result<T, Error> {
    tokio::task::spawn_blocking(move || {
        let _browser_authority = store::workbench_accounts::BrowserAuthority::begin();
        let mut store = store
            .lock()
            .map_err(|_| Error::Internal("store lock poisoned".to_string()))?;
        let now = unix_seconds()?;
        operation(&mut store, now)
    })
    .await
    .map_err(|error| Error::Internal(error.to_string()))?
}

fn unix_seconds() -> Result<i64, Error> {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|error| Error::Internal(error.to_string()))?
        .as_secs();
    i64::try_from(seconds).map_err(|error| Error::Internal(error.to_string()))
}

async fn intake_task(
    State(store): State<SharedStore>,
    Extension(policy): Extension<TaskIntakePolicy>,
    headers: HeaderMap,
    Json(request): Json<TaskIntake>,
) -> Result<Response, Error> {
    let bearer = human_api::bearer(&headers)?;
    match request {
        TaskIntake::Legacy(request) => {
            if !same_token(&bearer, &policy.engineering_token) {
                return Err(Error::Unauthorized);
            }
            if request.source == mcp_api::INTERNAL_SOURCE {
                return Err(Error::BadRequest("source is reserved for MCP"));
            }
            let (task, created) = stored(store, move |db, now| db.intake(request, now)).await?;
            Ok((intake_status(created), Json(task)).into_response())
        }
        TaskIntake::Workspace(request) => {
            if !policy.workspace_enabled || same_token(&bearer, &policy.engineering_token) {
                return Err(Error::Unauthorized);
            }
            let (task, created) = stored(store, move |db, now| {
                let principal = db.authenticate_workspace(&bearer)?;
                db.workbench_intake_workspace(&principal,request,now)
            })
            .await?;
            Ok((
                intake_status(created),
                [(header::CACHE_CONTROL, "no-store")],
                Json(task),
            )
                .into_response())
        }
    }
}

fn intake_status(created: bool) -> StatusCode {
    if created {
        StatusCode::CREATED
    } else {
        StatusCode::OK
    }
}

async fn task_status(
    State(store): State<SharedStore>,
    Extension(policy): Extension<TaskIntakePolicy>,
    Path(id): Path<i64>,
    headers: HeaderMap,
) -> Result<Response, Error> {
    let bearer = human_api::bearer(&headers)?;
    if same_token(&bearer, &policy.engineering_token) {
        let task = stored(store, move |db, _| db.get(id)).await?;
        return Ok(Json(task).into_response());
    }
    if !policy.workspace_enabled {
        return Err(Error::Unauthorized);
    }
    let task = stored(store, move |db, _| {
        let principal = db.authenticate_workspace(&bearer)?;
        db.get_workspace_task(&principal, id)
    })
    .await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(task)).into_response())
}

async fn confirm_workspace_mapping(
    State(store): State<SharedStore>,
    Json(mapping): Json<ConfirmWorkspaceMapping>,
) -> Result<Json<serde_json::Value>, Error> {
    let count = stored(store, move |db, now| {
        db.confirm_workspace_mapping(mapping, now)
    })
    .await?;
    Ok(Json(json!({"backfilled_tasks": count})))
}

async fn attempt_history(
    State(store): State<SharedStore>,
    Path(id): Path<i64>,
) -> Result<Response, Error> {
    let attempts = stored(store, move |db, _| db.history(id)).await?;
    Ok(Json(attempts).into_response())
}

async fn outbox(
    State(store): State<SharedStore>,
    Query(query): Query<OutboxQuery>,
) -> Result<Response, Error> {
    let entries = stored(store, move |db, _| db.outbox(query)).await?;
    Ok(Json(entries).into_response())
}

async fn release_task(
    State(store): State<SharedStore>,
    Extension(policy): Extension<Arc<HumanPolicy>>,
    Path(id): Path<i64>,
    headers: HeaderMap,
    Json(request): Json<Release>,
) -> Result<Response, Error> {
    let bearer = human_api::bearer(&headers)?;
    let task = stored(store, move |db, now| {
        let actor = db.authorize_human_task(id, &bearer, &policy, HumanAction::Release)?;
        db.release(id, request, now, &actor)
    })
    .await?;
    Ok(Json(task).into_response())
}

async fn release_waiting_task(
    State(store): State<SharedStore>,
    Extension(policy): Extension<Arc<HumanPolicy>>,
    Path(id): Path<i64>,
    headers: HeaderMap,
    Json(request): Json<plan_api::WaitingRelease>,
) -> Result<Json<crate::model::Task>, Error> {
    let bearer = human_api::bearer(&headers)?;
    stored(store, move |db, now| {
        let actor = db.authorize_human_task(id, &bearer, &policy, HumanAction::Release)?;
        db.release_with_basis(
            id,
            request.release,
            now,
            &actor,
            Some((request.expected_plan_version, request.basis_reference)),
        )
    })
    .await
    .map(Json)
}

async fn withdraw_asset(
    State(store): State<SharedStore>,
    Json(asset): Json<AssetRevision>,
) -> Result<Response, Error> {
    let (record, created) = stored(store, move |db, now| db.withdraw_asset(asset, now)).await?;
    let status = if created {
        StatusCode::CREATED
    } else {
        StatusCode::OK
    };
    Ok((status, Json(record)).into_response())
}

async fn claim_task(
    State(store): State<SharedStore>,
    Extension(principal): Extension<RunnerPrincipal>,
    Json(request): Json<ClaimRequest>,
) -> Result<Response, Error> {
    let claim = stored(store, move |db, now| db.claim(request, now, &principal)).await?;
    Ok(match claim {
        Some(claim) => Json(claim).into_response(),
        None => StatusCode::NO_CONTENT.into_response(),
    })
}

async fn renew(
    State(store): State<SharedStore>,
    Extension(principal): Extension<RunnerPrincipal>,
    Path(id): Path<i64>,
    Json(fence): Json<Fence>,
) -> Result<Response, Error> {
    let expires = runner_auth::stored_runner(store, principal, Some(id), move |db, now| {
        db.renew(id, fence, now)
    })
    .await?;
    Ok(Json(json!({"lease_expires_at": expires})).into_response())
}

async fn loaded(
    State(store): State<SharedStore>,
    Extension(principal): Extension<RunnerPrincipal>,
    Path(id): Path<i64>,
    Json(report): Json<Loaded>,
) -> Result<StatusCode, Error> {
    runner_auth::stored_runner(store, principal, Some(id), move |db, now| {
        db.loaded(id, report, now)
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn load_failed(
    State(store): State<SharedStore>,
    Extension(principal): Extension<RunnerPrincipal>,
    Path(id): Path<i64>,
    Json(report): Json<LoadFailed>,
) -> Result<StatusCode, Error> {
    runner_auth::stored_runner(store, principal, Some(id), move |db, now| {
        db.load_failed(id, report, now)
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn start(
    State(store): State<SharedStore>,
    Extension(principal): Extension<RunnerPrincipal>,
    Path(id): Path<i64>,
    Json(fence): Json<Fence>,
) -> Result<StatusCode, Error> {
    runner_auth::stored_runner(store, principal, Some(id), move |db, now| {
        db.start(id, fence, now)
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn checkpoint(
    State(store): State<SharedStore>,
    Extension(principal): Extension<RunnerPrincipal>,
    Path(id): Path<i64>,
    Json(report): Json<Checkpoint>,
) -> Result<StatusCode, Error> {
    runner_auth::stored_runner(store, principal, Some(id), move |db, now| {
        db.checkpoint(id, report, now)
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn lease_runtime_assist_credential(
    State(store): State<SharedStore>,
    Extension(principal): Extension<RunnerPrincipal>,
    Path(id): Path<i64>,
    Json(input): Json<store::runtime_assist::LeaseCredentialInput>,
) -> Result<Json<serde_json::Value>, Error> {
    let runner_id = principal
        .binding()
        .map(|b| b.runner_id().to_owned())
        .ok_or(Error::Forbidden("scoped runner credential required"))?;
    let res = runner_auth::stored_runner(store, principal, Some(id), move |db, now| {
        db.lease_attempt_login_credential(&runner_id, id, input, now)
    })
    .await?;
    Ok(Json(res))
}

async fn report_runtime_assist_outcome(
    State(store): State<SharedStore>,
    Extension(principal): Extension<RunnerPrincipal>,
    Path(id): Path<i64>,
    Json(input): Json<store::runtime_assist::ReportAssistInput>,
) -> Result<Json<serde_json::Value>, Error> {
    let runner_id = principal
        .binding()
        .map(|b| b.runner_id().to_owned())
        .ok_or(Error::Forbidden("scoped runner credential required"))?;
    let res = runner_auth::stored_runner(store, principal, Some(id), move |db, now| {
        db.report_attempt_login_outcome(&runner_id, id, input, now)
    })
    .await?;
    Ok(Json(res))
}

async fn upload_evidence(
    State(store): State<SharedStore>,
    Extension(principal): Extension<RunnerPrincipal>,
    Path(id): Path<i64>,
    Json(report): Json<EvidenceUpload>,
) -> Result<StatusCode, Error> {
    runner_auth::stored_runner(store, principal, Some(id), move |db, now| {
        db.upload_evidence(id, report, now)
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn submit(
    State(store): State<SharedStore>,
    Extension(principal): Extension<RunnerPrincipal>,
    Path(id): Path<i64>,
    Json(report): Json<Submission>,
) -> Result<Response, Error> {
    let task = runner_auth::stored_runner(store, principal, Some(id), move |db, now| {
        db.submit(id, report, now)
    })
    .await?;
    Ok(Json(task).into_response())
}

async fn revoke(
    State(store): State<SharedStore>,
    Extension(policy): Extension<Arc<HumanPolicy>>,
    Path(id): Path<i64>,
    headers: HeaderMap,
    Json(request): Json<Revoke>,
) -> Result<Response, Error> {
    let bearer = human_api::bearer(&headers)?;
    let task = stored(store, move |db, now| {
        db.authorize_human_task(id, &bearer, &policy, HumanAction::Control)?;
        db.revoke(id, request, now)
    })
    .await?;
    Ok(Json(task).into_response())
}

async fn stop_confirmed(
    State(store): State<SharedStore>,
    Path(id): Path<i64>,
    Json(report): Json<StopReceipt>,
) -> Result<StatusCode, Error> {
    stored(store, move |db, now| {
        db.require_legacy_inspector_attempt(id)?;
        db.stopped(id, report, now)
    }).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn register_inspector(
    State(store): State<SharedStore>,
    Json(registration): Json<RegisterNode>,
) -> Result<Response, Error> {
    let (registration, created) = stored(store, move |db, now| {
        db.require_legacy_inspector_registration(&registration.runner_id, &registration.inspector_id)?;
        db.register_inspector(registration, now)
    })
    .await?;
    let status = if created {
        StatusCode::CREATED
    } else {
        StatusCode::OK
    };
    Ok((status, Json(registration)).into_response())
}

async fn inspector_commands(
    State(store): State<SharedStore>,
    Path(inspector_id): Path<String>,
) -> Result<Response, Error> {
    let commands = stored(store, move |db, _| db.legacy_inspector_commands(&inspector_id)).await?;
    Ok(Json(commands).into_response())
}

async fn inspector_observation(
    State(store): State<SharedStore>,
    Json(report): Json<inspector::ObservationReport>,
) -> Result<StatusCode, Error> {
    stored(store, move |db, now| match report {
        inspector::ObservationReport::Sample(sample) => {
            db.require_legacy_inspector_attempt(sample.identity.attempt_id)?;
            db.inspector_observation(sample, now)
        }
        inspector::ObservationReport::Gap(gap) => {
            db.require_legacy_inspector_attempt(gap.attempt_id)?;
            db.record_inspector_gap(gap, now)
        }
    }).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn inspector_app_server_binding(
    State(store): State<SharedStore>,
    Path(id): Path<i64>,
    Json(binding): Json<inspector::AppServerBinding>,
) -> Result<StatusCode, Error> {
    stored(store, move |db, now| {
        db.require_legacy_inspector_attempt(id)?;
        db.bind_inspector_app_server(id,binding,now)
    }).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn inspector_receipt(
    State(store): State<SharedStore>,
    Path(id): Path<i64>,
    Json(input): Json<inspector::CommandReceiptInput>,
) -> Result<StatusCode, Error> {
    stored(store, move |db, now| {
        db.require_legacy_inspector_attempt(input.report.identity.attempt_id)?;
        db.receive_inspector_receipt(id,input,now)
    }).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn inspector_alerts(
    State(store): State<SharedStore>,
    Path(task_id): Path<i64>,
) -> Result<Response, Error> {
    let alerts = stored_read(store, move |db, _| db.inspector_alerts(task_id)).await?;
    Ok(Json(alerts).into_response())
}

async fn requeue(
    State(store): State<SharedStore>,
    Extension(policy): Extension<Arc<HumanPolicy>>,
    Path(id): Path<i64>,
    headers: HeaderMap,
    Json(report): Json<Requeue>,
) -> Result<Response, Error> {
    let bearer = human_api::bearer(&headers)?;
    let task = stored(store, move |db, now| {
        db.authorize_human_task(id, &bearer, &policy, HumanAction::Control)?;
        db.requeue(id, report, now)
    })
    .await?;
    Ok(Json(task).into_response())
}
