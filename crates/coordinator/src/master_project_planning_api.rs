use axum::{
    Extension, Json, Router,
    extract::{Path, State},
    http::StatusCode,
    routing::{get, post},
};
use serde_json::Value;

use crate::{
    SharedStore,
    model::Error,
    runner_auth::RunnerPrincipal,
    store::{
        master_planning_reconciliation::ExitReceipt,
        master_project_planning::{
            PlanningClaim, PlanningLane, PlanningReceipt, PlanningResult, ReceiptStage,
        },
        master_questions::{Proposal as QuestionProposal, Resume as QuestionResume},
        master_scheduler::Heartbeat,
    },
    stored,
};

pub(crate) fn routes() -> Router<SharedStore> {
    Router::new()
        .route("/v1/master-planning/heartbeat", post(heartbeat))
        .route("/v1/master-planning/{id}/scope-changes",post(scope_change))
        .route("/v1/master-planning/available", post(available))
        .merge(lane_routes("/v1/master-planning", PlanningLane::Project))
        .merge(lane_routes(
            "/v1/master-direct-planning",
            PlanningLane::Direct,
        ))
}

async fn available(
    State(store): State<SharedStore>,
    Extension(runner): Extension<RunnerPrincipal>,
) -> Result<Json<Value>, Error> {
    stored(store, move |db, now| {
        db.available_master_planning_work(&runner, now)
    })
    .await
    .map(Json)
}

pub(crate) fn inspector_routes() -> Router<SharedStore> {
    Router::new()
        .route(
            "/v1/inspector/master-planning/{inspector}/stops",
            get(stops),
        )
        .route(
            "/v1/inspector/master-planning/stops/{id}/receipt",
            post(exit_receipt),
        )
}

async fn stops(
    State(store): State<SharedStore>,
    Path(inspector): Path<String>,
) -> Result<Json<Vec<Value>>, Error> {
    stored(store, move |db, now| {
        db.pending_master_stops(&inspector, now)
    })
    .await
    .map(Json)
}

async fn exit_receipt(
    State(store): State<SharedStore>,
    Path(id): Path<i64>,
    Json(input): Json<ExitReceipt>,
) -> Result<StatusCode, Error> {
    stored(store, move |db, now| {
        db.confirm_master_planning_exit(id, input, now)
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

fn lane_routes(prefix: &str, lane: PlanningLane) -> Router<SharedStore> {
    Router::new()
        .route(&format!("{prefix}/claims"), post(claim))
        .route(&format!("{prefix}/{{id}}/loaded"), post(loaded))
        .route(&format!("{prefix}/{{id}}/accepted"), post(accepted))
        .route(&format!("{prefix}/{{id}}/declined"), post(declined))
        .route(&format!("{prefix}/{{id}}/result"), post(planning_result))
        .route(
            &format!("{prefix}/{{id}}/questions"),
            post(propose_question),
        )
        .route(
            &format!("{prefix}/{{id}}/resumptions"),
            post(resume_questions),
        )
        .route(
            &format!("{prefix}/{{id}}/resumptions/{{question}}/ack"),
            post(acknowledge_resume),
        )
        .layer(Extension(lane))
}

async fn propose_question(
    State(store): State<SharedStore>,
    Extension(runner): Extension<RunnerPrincipal>,
    Extension(lane): Extension<PlanningLane>,
    Path(id): Path<i64>,
    Json(input): Json<QuestionProposal>,
) -> Result<Json<Value>, Error> {
    stored(store, move |db, now| {
        db.propose_master_question(&runner, id, input, lane, now)
    })
    .await
    .map(Json)
}

async fn resume_questions(
    State(store): State<SharedStore>,
    Extension(runner): Extension<RunnerPrincipal>,
    Extension(lane): Extension<PlanningLane>,
    Path(id): Path<i64>,
    Json(input): Json<QuestionResume>,
) -> Result<Json<Value>, Error> {
    stored(store, move |db, now| {
        db.resume_master_questions(&runner, id, input, lane, now)
    })
    .await
    .map(Json)
}

async fn acknowledge_resume(
    State(store): State<SharedStore>,
    Extension(runner): Extension<RunnerPrincipal>,
    Extension(lane): Extension<PlanningLane>,
    Path((id, question)): Path<(i64, i64)>,
    Json(input): Json<QuestionResume>,
) -> Result<StatusCode, Error> {
    stored(store, move |db, now| {
        db.acknowledge_master_resume(&runner, id, question, input, lane, now)
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn planning_result(
    State(store): State<SharedStore>,
    Extension(runner): Extension<RunnerPrincipal>,
    Extension(lane): Extension<PlanningLane>,
    Path(id): Path<i64>,
    Json(input): Json<PlanningResult>,
) -> Result<Json<Value>, Error> {
    stored(store, move |db, now| {
        db.submit_master_planning_result(&runner, id, input, lane, now)
    })
    .await
    .map(Json)
}

async fn heartbeat(
    State(store): State<SharedStore>,
    Extension(runner): Extension<RunnerPrincipal>,
    Json(input): Json<Heartbeat>,
) -> Result<StatusCode, Error> {
    stored(store, move |db, now| {
        db.master_planning_heartbeat(&runner, input, now)
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn declined(
    State(store): State<SharedStore>,
    Extension(runner): Extension<RunnerPrincipal>,
    Extension(lane): Extension<PlanningLane>,
    Path(id): Path<i64>,
    Json(input): Json<PlanningClaim>,
) -> Result<StatusCode, Error> {
    stored(store, move |db, now| {
        db.decline_master_planning_work(&runner, id, input, lane, now)
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn claim(
    State(store): State<SharedStore>,
    Extension(runner): Extension<RunnerPrincipal>,
    Extension(lane): Extension<PlanningLane>,
    Json(input): Json<PlanningClaim>,
) -> Result<Json<Value>, Error> {
    stored(store, move |db, now| {
        db.claim_master_planning_work(&runner, input, lane, now)
    })
    .await
    .map(Json)
}

async fn loaded(
    State(store): State<SharedStore>,
    Extension(runner): Extension<RunnerPrincipal>,
    Extension(lane): Extension<PlanningLane>,
    Path(id): Path<i64>,
    Json(input): Json<PlanningReceipt>,
) -> Result<Json<Value>, Error> {
    stored(store, move |db, now| {
        db.master_planning_receipt(&runner, id, input, ReceiptStage::Loaded, lane, now)
    })
    .await
    .map(Json)
}

async fn accepted(
    State(store): State<SharedStore>,
    Extension(runner): Extension<RunnerPrincipal>,
    Extension(lane): Extension<PlanningLane>,
    Path(id): Path<i64>,
    Json(input): Json<PlanningReceipt>,
) -> Result<Json<Value>, Error> {
    stored(store, move |db, now| {
        db.master_planning_receipt(&runner, id, input, ReceiptStage::Accepted, lane, now)
    })
    .await
    .map(Json)
}

async fn scope_change(
    State(store): State<SharedStore>,Extension(runner): Extension<RunnerPrincipal>,
    Path(id): Path<i64>, Json(input): Json<crate::store::shared_case_actions::LeaderRequest>,
) -> Result<Json<Value>, Error> {
    stored(store,move |db,now|db.decide_shared_scope(&runner,id,input,now)).await.map(Json)
}
