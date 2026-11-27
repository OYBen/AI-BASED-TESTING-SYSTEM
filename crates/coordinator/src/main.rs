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
mod manifest_contract;
mod mcp_api;
mod model;
mod plan_api;
mod repeat_api;
mod review_api;
mod role_assets;
mod rule_change_api;
mod runner_auth;
mod runner_revocation_api;
mod seal_api;
mod store;
mod tool_broker_api;
mod work_control_api;
mod workbench_api;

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
    inspector::{CommandReceipt, Observation, RegisterNode},
    model::{
        AssetRevision, Checkpoint, ClaimRequest, Error, EvidenceUpload, Fence, Intake, LoadFailed,
        Loaded, OutboxQuery, Release, Requeue, Revoke, StopReceipt, Submission,
    },
    runner_auth::{RunnerPolicy, RunnerPrincipal, RunnerRequestGate},
    store::Store,
};

type SharedStore = Arc<Mutex<Store>>;

impl IntoResponse for Error {
    fn into_response(self) -> Response {
        let (code, message) = match self {
            Self::BadRequest(message) => (StatusCode::BAD_REQUEST, message),
            Self::Unauthorized => (StatusCode::UNAUTHORIZED, "invalid bearer token"),
            Self::Forbidden(message) => (StatusCode::FORBIDDEN, message),
            Self::NotFound => (StatusCode::NOT_FOUND, "task or attempt not found"),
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
    let address: SocketAddr = env::var("COORDINATOR_ADDR")
        .unwrap_or_else(|_| "127.0.0.1:8787".to_string())
        .parse()?;
    let listen_scope = match env::var("COORDINATOR_LISTEN_SCOPE") {
        Ok(scope) => scope,
        Err(env::VarError::NotPresent) => "loopback".into(),
        Err(error) => return Err(error.into()),
    };
    validate_listen_scope(address, &listen_scope)?;
    let workbench = match env::var("COORDINATOR_ENABLE_WORKBENCH").as_deref() {
        Ok("1") if address.ip().is_loopback() => true,
        Ok("0") | Err(env::VarError::NotPresent) => false,
        _ => return Err("workbench can only be enabled on a loopback listener".into()),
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
    let store = Store::open(&database, evidence).map_err(|error| format!("database: {error:?}"))?;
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
    let human_policy = Arc::new(human_policy);
    let store = Arc::new(Mutex::new(store));
    let listener = TcpListener::bind(address).await?;
    println!("coordinator listening on {}", listener.local_addr()?);
    let lease_sweep = tokio::spawn(sweep_leases(Arc::clone(&store)));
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
    );
    if let Some(token) = runner_admin_token {
        app = app.merge(
            runner_revocation_api::routes(token, runner_policy).with_state(Arc::clone(&store)),
        );
    }
    if workbench {
        app = app.merge(
            workbench_api::routes()
                .layer(Extension(human_policy))
                .with_state(store),
        );
    }
    let server = axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await;
    lease_sweep.abort();
    server.map_err(Into::into)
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
    loop {
        ticker.tick().await;
        // This also runs without client traffic. Reconcile still requires a stop receipt.
        if let Err(error) = stored(Arc::clone(&store), |db, now| db.tick_repeats(now)).await {
            eprintln!("lease and repeat sweep failed: {error:?}");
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
) -> Router {
    let intake = Router::new()
        .route("/v1/tasks", post(intake_task))
        .route("/v1/tasks/{id}", get(task_status))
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
        .merge(tool_broker_api::runner_routes())
        .route_layer(middleware::from_fn_with_state(
            RunnerRequestGate::new(Arc::clone(&store), runner_policy),
            runner_auth::authorize,
        ));
    let app = Router::new()
        .route("/healthz", get(|| async { StatusCode::NO_CONTENT }))
        .route("/v1/tasks/{id}/release", post(release_task))
        .route("/v1/tasks/{id}/waiting-release", post(release_waiting_task))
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

fn unix_seconds() -> Result<i64, Error> {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|error| Error::Internal(error.to_string()))?
        .as_secs();
    i64::try_from(seconds).map_err(|error| Error::Internal(error.to_string()))
}

async fn intake_task(
    State(store): State<SharedStore>,
    Json(request): Json<Intake>,
) -> Result<Response, Error> {
    if request.source == mcp_api::INTERNAL_SOURCE {
        return Err(Error::BadRequest("source is reserved for MCP"));
    }
    let (task, created) = stored(store, move |db, now| db.intake(request, now)).await?;
    let status = if created {
        StatusCode::CREATED
    } else {
        StatusCode::OK
    };
    Ok((status, Json(task)).into_response())
}

async fn task_status(
    State(store): State<SharedStore>,
    Path(id): Path<i64>,
) -> Result<Response, Error> {
    let task = stored(store, move |db, _| db.get(id)).await?;
    Ok(Json(task).into_response())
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
    stored(store, move |db, now| db.stopped(id, report, now)).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn register_inspector(
    State(store): State<SharedStore>,
    Json(registration): Json<RegisterNode>,
) -> Result<Response, Error> {
    let (registration, created) = stored(store, move |db, now| {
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
    let commands = stored(store, move |db, _| db.inspector_commands(&inspector_id)).await?;
    Ok(Json(commands).into_response())
}

async fn inspector_observation(
    State(store): State<SharedStore>,
    Json(report): Json<Observation>,
) -> Result<StatusCode, Error> {
    stored(store, move |db, now| db.inspector_observation(report, now)).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn inspector_receipt(
    State(store): State<SharedStore>,
    Path(id): Path<i64>,
    Json(report): Json<CommandReceipt>,
) -> Result<StatusCode, Error> {
    stored(store, move |db, now| db.inspector_receipt(id, report, now)).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn inspector_alerts(
    State(store): State<SharedStore>,
    Path(task_id): Path<i64>,
) -> Result<Response, Error> {
    let alerts = stored(store, move |db, _| db.inspector_alerts(task_id)).await?;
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
