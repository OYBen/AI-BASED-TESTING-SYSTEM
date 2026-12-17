use std::sync::Arc;

use axum::{
    Extension, Json, Router,
    extract::{Path, State},
    http::HeaderMap,
    middleware,
    routing::{get, post},
};
use serde::{Deserialize, Serialize};

use crate::{
    SharedStore, authorize,
    human_api::{self, HumanAction, HumanPolicy},
    model::{Error, Fence},
    runner_auth::{RunnerPrincipal, stored_runner},
    stored,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ResourceInput {
    pub(crate) resource_key: String,
}

#[derive(Serialize)]
pub(crate) struct Resource {
    pub(crate) resource_id: i64,
    pub(crate) project_id: String,
    pub(crate) resource_key: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Scope {
    pub(crate) resource_id: i64,
    pub(crate) tool_id: String,
    pub(crate) tool_version: String,
    pub(crate) min_value: i64,
    pub(crate) max_value: i64,
}

#[derive(Deserialize)]
pub(crate) struct Prepare {
    #[serde(flatten)]
    pub(crate) fence: Fence,
    pub(crate) operation_id: String,
    pub(crate) resource_id: i64,
    pub(crate) tool_id: String,
    pub(crate) tool_version: String,
    pub(crate) value: i64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ApprovalInput {
    pub(crate) attempt_id: i64,
    pub(crate) generation: i64,
    pub(crate) parameter_digest: String,
    pub(crate) expires_at: i64,
    pub(crate) decision: ApprovalDecision,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ApprovalDecision {
    Approve,
    Deny,
}

impl ApprovalDecision {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Approve => "approve",
            Self::Deny => "deny",
        }
    }
}

#[derive(Serialize)]
pub(crate) struct Approval {
    pub(crate) approval_id: i64,
    pub(crate) expires_at: i64,
    pub(crate) consumed_at: Option<i64>,
}

#[derive(Deserialize)]
pub(crate) struct Execute {
    #[serde(flatten)]
    pub(crate) fence: Fence,
    pub(crate) approval_id: i64,
    #[serde(default)]
    pub(crate) simulate_lost_reply: bool,
}

#[derive(Serialize)]
pub(crate) struct Operation {
    pub(crate) task_id: i64,
    pub(crate) operation_id: String,
    pub(crate) attempt_id: i64,
    pub(crate) generation: i64,
    pub(crate) resource_id: i64,
    pub(crate) parameter_digest: String,
    pub(crate) state: String,
    pub(crate) effect_reference: Option<String>,
}

pub(crate) fn human_routes(admin_token: Option<Arc<str>>) -> Router<SharedStore> {
    let routes = Router::new()
        .route("/v1/tasks/{id}/tool-scope", post(scope))
        .route("/v1/tasks/{id}/tool-operations/{operation}", get(status))
        .route(
            "/v1/tasks/{id}/tool-operations/{operation}/approval",
            post(approve),
        )
        .route(
            "/v1/tasks/{id}/tool-operations/{operation}/reconcile",
            post(reconcile),
        );
    if let Some(token) = admin_token {
        routes.merge(
            Router::new()
                .route(
                    "/v1/fixture-tool-projects/{project}/resources",
                    post(resource),
                )
                .route_layer(middleware::from_fn_with_state(token, authorize)),
        )
    } else {
        routes
    }
}

pub(crate) fn runner_routes() -> Router<SharedStore> {
    Router::new()
        .route("/v1/attempts/{id}/runtime-authorization/order",post(run_synthetic_order))
        .route("/v1/attempts/{id}/runtime-authorization/fixture",post(prepare_runtime_fixture))
        .route("/v1/attempts/{id}/runtime-authorization/fixture/{operation}",post(resume_runtime_fixture))
        .route("/v1/attempts/{id}/runtime-authorization/order-report",post(report_synthetic_order))
        .route("/v1/attempts/{id}/tool-operations", post(prepare))
        .route(
            "/v1/attempts/{id}/tool-operations/{operation}/execute",
            post(execute),
        )
}

async fn prepare_runtime_fixture(State(store):State<SharedStore>,Extension(principal):Extension<RunnerPrincipal>,
    Path(id):Path<i64>,Json(input):Json<Prepare>)->Result<Json<serde_json::Value>,Error>{
    if principal.binding().is_none(){return Err(Error::Forbidden("scoped execution credential required"))}
    stored_runner(store,principal,Some(id),move|db,now|db.prepare_runtime_fixture(id,input,now)).await.map(Json)
}
async fn resume_runtime_fixture(State(store):State<SharedStore>,Extension(principal):Extension<RunnerPrincipal>,
    Path((id,key)):Path<(i64,String)>,Json(fence):Json<Fence>)->Result<Json<serde_json::Value>,Error>{
    if principal.binding().is_none(){return Err(Error::Forbidden("scoped execution credential required"))}
    stored_runner(store,principal,Some(id),move|db,now|db.resume_runtime_fixture(id,&key,fence,now)).await.map(Json)
}

async fn run_synthetic_order(
    State(store):State<SharedStore>, Extension(principal):Extension<RunnerPrincipal>, Path(attempt):Path<i64>,
    Json(input):Json<crate::store::runtime_authorization::OrderInput>,
) -> Result<Json<serde_json::Value>,Error> {
    if principal.binding().is_none() {
        return Err(Error::Forbidden("scoped execution credential required"));
    }
    stored_runner(store,principal,Some(attempt),move |db,now|db.match_runtime_order(attempt,input,now))
        .await.map(Json)
}

async fn report_synthetic_order(
    State(store):State<SharedStore>, Extension(principal):Extension<RunnerPrincipal>, Path(attempt):Path<i64>,
    Json(input):Json<crate::store::runtime_authorization::ReportRuntimeActionV1>,
) -> Result<Json<serde_json::Value>,Error> {
    if principal.binding().is_none() {return Err(Error::Forbidden("scoped execution credential required"));}
    stored_runner(store,principal,Some(attempt),move |db,now|db.report_runtime_order(attempt,input,now))
        .await.map(Json)
}

async fn resource(
    State(store): State<SharedStore>,
    Path(project): Path<String>,
    Json(input): Json<ResourceInput>,
) -> Result<Json<Resource>, Error> {
    stored(store, move |db, _| {
        db.register_fixture_tool_resource(&project, &input.resource_key)
    })
    .await
    .map(Json)
}

async fn scope(
    State(store): State<SharedStore>,
    Extension(policy): Extension<Arc<HumanPolicy>>,
    Path(task): Path<i64>,
    headers: HeaderMap,
    Json(scope): Json<Scope>,
) -> Result<Json<Scope>, Error> {
    let bearer = human_api::bearer(&headers)?;
    stored(store, move |db, now| {
        let actor = db.authorize_human_task(task, &bearer, &policy, HumanAction::Control)?;
        db.set_fixture_tool_scope(task, scope, now, &actor)
    })
    .await
    .map(Json)
}

async fn prepare(
    State(store): State<SharedStore>,
    Extension(principal): Extension<RunnerPrincipal>,
    Path(attempt): Path<i64>,
    Json(input): Json<Prepare>,
) -> Result<Json<Operation>, Error> {
    stored_runner(store, principal, Some(attempt), move |db, now| {
        db.prepare_tool_operation(attempt, &input, now)
    })
    .await
    .map(Json)
}

async fn status(
    State(store): State<SharedStore>,
    Extension(policy): Extension<Arc<HumanPolicy>>,
    Path((task, operation)): Path<(i64, String)>,
    headers: HeaderMap,
) -> Result<Json<Operation>, Error> {
    let bearer = human_api::bearer(&headers)?;
    stored(store, move |db, _| {
        db.authorize_human_task(task, &bearer, &policy, HumanAction::AuditRead)?;
        db.read_tool_operation(task, &operation)
    })
    .await
    .map(Json)
}

async fn approve(
    State(store): State<SharedStore>,
    Extension(policy): Extension<Arc<HumanPolicy>>,
    Path((task, operation)): Path<(i64, String)>,
    headers: HeaderMap,
    Json(input): Json<ApprovalInput>,
) -> Result<Json<Approval>, Error> {
    let bearer = human_api::bearer(&headers)?;
    stored(store, move |db, now| {
        let actor = db.authorize_human_task(task, &bearer, &policy, HumanAction::Control)?;
        db.approve_tool_operation(task, &operation, &input, now, &actor)
    })
    .await
    .map(Json)
}

async fn execute(
    State(store): State<SharedStore>,
    Extension(principal): Extension<RunnerPrincipal>,
    Path((attempt, operation)): Path<(i64, String)>,
    Json(input): Json<Execute>,
) -> Result<Json<Operation>, Error> {
    stored_runner(store, principal, Some(attempt), move |db, now| {
        db.execute_fixture_operation(attempt, &operation, &input, now)
    })
    .await
    .map(Json)
}

async fn reconcile(
    State(store): State<SharedStore>,
    Extension(policy): Extension<Arc<HumanPolicy>>,
    Path((task, operation)): Path<(i64, String)>,
    headers: HeaderMap,
) -> Result<Json<Operation>, Error> {
    let bearer = human_api::bearer(&headers)?;
    stored(store, move |db, now| {
        let actor = db.authorize_human_task(task, &bearer, &policy, HumanAction::Control)?;
        db.reconcile_fixture_operation(task, &operation, now, &actor)
    })
    .await
    .map(Json)
}
