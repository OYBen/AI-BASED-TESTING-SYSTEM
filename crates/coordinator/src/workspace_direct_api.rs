use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::HeaderMap,
    routing::{get, post},
};
use serde_json::Value;

use crate::{
    SharedStore,
    human_api::bearer,
    model::Error,
    plan_api::{Approve, Plan},
    review_api::{CreateReview, Review, ReviewDecision, VersionedAcceptance},
    store::workspace_direct::{DirectRelease, TransferCompletion, TransferRequest},
    stored,
};

pub(crate) fn routes() -> Router<SharedStore> {
    Router::new()
        .route("/v1/workbench/workspace-tasks/{id}/details", get(details))
        .route("/v1/workbench/workspace-tasks/{id}/release", post(release))
        .route("/v1/workbench/workspace-tasks/{id}/plan/approval",
            get(preview_workspace_plan_approval).post(approve_workspace_plan))
        .route(
            "/v1/workbench/workspace-tasks/{id}/reviews",
            post(create_review),
        )
        .route("/v1/tasks/{id}/scope-transfers", post(request_transfer))
        .route(
            "/v1/tasks/{id}/scope-transfers/complete",
            post(complete_transfer),
        )
        .route(
            "/v1/workbench/workspace-reviews/{id}/decision",
            post(decide_review),
        )
        .route(
            "/v1/workbench/workspace-reviews/{id}/acceptance",
            get(preview_acceptance).post(accept_review),
        )
        .route(
            "/v1/workbench/workspace-reviews/{id}/report",
            get(archived_report),
        )
}

async fn archived_report(
    State(store): State<SharedStore>,
    Path(id): Path<i64>,
    headers: HeaderMap,
) -> Result<Json<Value>, Error> {
    let token = bearer(&headers)?;
    stored(store, move |db, _| {
        let who = db.authenticate_workspace(&token)?;
        db.workspace_archived_report(id, &who)
    })
    .await
    .map(Json)
}

async fn details(
    State(store): State<SharedStore>,
    Path(id): Path<i64>,
    headers: HeaderMap,
) -> Result<Json<Value>, Error> {
    let token = bearer(&headers)?;
    stored(store, move |db, now| {
        db.require_workspace_direct()?;
        let actor = db.authenticate_workspace(&token)?;
        let _ = db.backfill_interrupted_login_assist(id, &actor, now);
        db.direct_details(id, &actor, db.workbench_platform_reader(&token)?)
    })
    .await
    .map(Json)
}

async fn release(
    State(store): State<SharedStore>,
    Path(id): Path<i64>,
    headers: HeaderMap,
    Json(input): Json<DirectRelease>,
) -> Result<Json<Value>, Error> {
    let token = bearer(&headers)?;
    stored(store, move |db, now| {
        let actor = db.authenticate_workspace(&token)?;
        db.release_direct(id, &actor, input, now)
    })
    .await
    .map(Json)
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct PlanApprovalQuery {
    #[serde(default)]
    demand_delivery: bool,
}

async fn preview_workspace_plan_approval(
    State(store): State<SharedStore>, Path(task): Path<i64>, headers: HeaderMap,
    Query(query): Query<PlanApprovalQuery>,
) -> Result<Json<Value>, Error> {
    let token = bearer(&headers)?;
    stored(store, move |db, now| {
        let principal=db.authenticate_workspace(&token)?;
        db.workspace_plan_approval_preview(task,&principal,query.demand_delivery,now)
    }).await.map(Json)
}

async fn approve_workspace_plan(
    State(store): State<SharedStore>, Path(task): Path<i64>, headers: HeaderMap,
    Json(request): Json<Approve>,
) -> Result<Json<Plan>, Error> {
    let token = bearer(&headers)?;
    stored(store, move |db, now| {
        let principal = db.authenticate_workspace(&token)?;
        db.workspace_approve_plan(task, request, now, &principal)
    }).await.map(Json)
}

async fn request_transfer(
    State(store): State<SharedStore>,
    Path(id): Path<i64>,
    headers: HeaderMap,
    Json(input): Json<TransferRequest>,
) -> Result<Json<Value>, Error> {
    let token = bearer(&headers)?;
    stored(store, move |db, now| {
        let actor = db.authenticate_workspace(&token)?;
        db.request_scope_transfer(id, &actor, input, now)
    })
    .await
    .map(Json)
}

async fn complete_transfer(
    State(store): State<SharedStore>,
    Path(id): Path<i64>,
    headers: HeaderMap,
    Json(input): Json<TransferCompletion>,
) -> Result<Json<Value>, Error> {
    let token = bearer(&headers)?;
    stored(store, move |db, now| {
        let actor = db.authenticate_workspace(&token)?;
        db.complete_scope_transfer(id, &actor, input, now)
    })
    .await
    .map(Json)
}

async fn create_review(
    State(store): State<SharedStore>,
    Path(id): Path<i64>,
    headers: HeaderMap,
    Json(input): Json<CreateReview>,
) -> Result<Json<Review>, Error> {
    let token = bearer(&headers)?;
    stored(store, move |db, now| {
        let who = db.authenticate_workspace(&token)?;
        let actor = db.direct_actor(id, &who, "task.review.create", "leader")?;
        db.require_current_attempt_scope(id, input.attempt_id)?;
        db.create_review(id, input, now, &actor).map(|r| r.0)
    })
    .await
    .map(Json)
}

async fn decide_review(
    State(store): State<SharedStore>,
    Path(id): Path<i64>,
    headers: HeaderMap,
    Json(input): Json<ReviewDecision>,
) -> Result<Json<Review>, Error> {
    let token = bearer(&headers)?;
    stored(store, move |db, now| {
        let who = db.authenticate_workspace(&token)?;
        let task = db.direct_review_task(id)?;
        let actor = db.direct_actor(task, &who, "task.review.decide", "reviewer")?;
        db.decide_review(id, input, now, &actor)
    })
    .await
    .map(Json)
}

async fn preview_acceptance(
    State(store): State<SharedStore>,
    Path(id): Path<i64>,
    headers: HeaderMap,
) -> Result<Json<Value>, Error> {
    let token = bearer(&headers)?;
    stored(store, move |db, now| {
        let who = db.authenticate_workspace(&token)?;
        db.workbench_single_acceptance(id, &who, now)
    })
    .await
    .map(Json)
}

async fn accept_review(
    State(store): State<SharedStore>,
    Path(id): Path<i64>,
    headers: HeaderMap,
    Json(input): Json<VersionedAcceptance>,
) -> Result<Json<Review>, Error> {
    let token = bearer(&headers)?;
    stored(store, move |db, now| {
        let who = db.authenticate_workspace(&token)?;
        let task = db.direct_review_task(id)?;
        let actor = db.direct_actor(task, &who, "task.accept", "acceptor")?;
        db.decide_acceptance(id, input, now, &actor)
    })
    .await
    .map(Json)
}
