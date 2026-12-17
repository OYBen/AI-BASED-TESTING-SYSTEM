use std::sync::Arc;

use axum::{
    Extension, Json, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    middleware,
    response::IntoResponse,
    routing::{get, post},
};
use serde::Deserialize;

use crate::{
    SharedStore, authorize,
    human_api::{self, HumanAction, HumanPolicy},
    model::Error,
    store::delivery::{Claim, Delivery, Enqueue, Queue, Report},
    stored,
};

pub(crate) fn human_routes() -> Router<SharedStore> {
    Router::new()
        .route("/v1/workbench/outbox/{id}/deliveries", post(enqueue_authorized_report))
        .route("/v1/workbench/scoped-deliveries/{id}/retry-preview", get(preview_report_retry))
        .route("/v1/deliveries/{id}/request-retry", post(request_retry))
        .route(
            "/v1/deliveries/{id}/record-reconciliation",
            post(record_reconciliation),
        )
}

async fn enqueue_authorized_report(
    State(store): State<SharedStore>,
    Path(id): Path<i64>,
    headers: HeaderMap,
    Json(request): Json<Enqueue>,
) -> Result<(StatusCode, Json<Delivery>), Error> {
    let token = human_api::bearer(&headers)?;
    let delivery = stored(store, move |db, now| {
        let principal = db.authenticate_workspace(&token)?;
        db.schedule_authorized_report_delivery(id, request, &principal, now)
    }).await?;
    Ok((StatusCode::CREATED, Json(delivery)))
}

async fn preview_report_retry(
    State(store): State<SharedStore>,
    Path(id): Path<i64>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, Error> {
    let token = human_api::bearer(&headers)?;
    let preview = stored(store, move |db, now| {
        let principal = db.authenticate_workspace(&token)?;
        db.authorized_report_retry_preview(id, &principal, now)
    }).await?;
    Ok(([(axum::http::header::CACHE_CONTROL, "no-store")], Json(preview)))
}

async fn record_reconciliation(
    State(store): State<SharedStore>,
    Extension(policy): Extension<Arc<HumanPolicy>>,
    Path(id): Path<i64>,
    headers: HeaderMap,
    Json(request): Json<Report>,
) -> Result<Json<Delivery>, Error> {
    let bearer = human_api::bearer(&headers)?;
    stored(store, move |db, now| {
        let task_id = db.delivery(id, now)?.task_id;
        let actor = db.authorize_human_task(task_id, &bearer, &policy, HumanAction::Control)?;
        if actor.is_fixture() {
            return Err(Error::Forbidden(
                "reconciliation requires a project credential",
            ));
        }
        db.record_human_reconciliation(id, request, actor.actor_id(), now)
    })
    .await
    .map(Json)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RetryDelivery {
    expected_generation: i64,
}

async fn request_retry(
    State(store): State<SharedStore>,
    Extension(policy): Extension<Arc<HumanPolicy>>,
    Path(id): Path<i64>,
    headers: HeaderMap,
    Json(request): Json<RetryDelivery>,
) -> Result<Json<Delivery>, Error> {
    let bearer = human_api::bearer(&headers)?;
    stored(store, move |db, now| {
        let task_id = db.delivery(id, now)?.task_id;
        let actor = db.authorize_human_task(task_id, &bearer, &policy, HumanAction::Control)?;
        db.request_delivery_retry(id, request.expected_generation, now, &actor)
    })
    .await
    .map(Json)
}

pub(crate) fn intake_routes() -> Router<SharedStore> {
    Router::new()
        .route("/v1/outbox/{id}/deliveries", post(enqueue))
        .route("/v1/deliveries/{id}", get(read_delivery))
        .route("/v1/deliveries/{id}/reconcile", post(reconcile))
}

pub(crate) fn adapter_routes(token: Arc<str>) -> Router<SharedStore> {
    Router::new()
        .route("/v1/deliveries", get(queue))
        .route("/v1/deliveries/{id}/claim", post(claim))
        .route("/v1/deliveries/{id}/report", post(report))
        .route("/v1/outbox/{id}/report", get(report_document))
        .route_layer(middleware::from_fn_with_state(token, authorize))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReportClaim {
    delivery_id: i64,
    generation: i64,
}

async fn report_document(
    State(store): State<SharedStore>,
    Path(event_id): Path<i64>,
    Query(claim): Query<ReportClaim>,
) -> Result<Json<serde_json::Value>, Error> {
    stored(store, move |db, now| {
        db.delivery_report(event_id, claim.delivery_id, claim.generation, now)
    })
    .await
    .map(Json)
}

async fn enqueue(
    State(store): State<SharedStore>,
    Path(id): Path<i64>,
    Json(request): Json<Enqueue>,
) -> Result<(StatusCode, Json<Delivery>), Error> {
    let (delivery, created) =
        stored(store, move |db, now| db.schedule_delivery(id, request, now)).await?;
    Ok((
        if created {
            StatusCode::CREATED
        } else {
            StatusCode::OK
        },
        Json(delivery),
    ))
}

async fn read_delivery(
    State(store): State<SharedStore>,
    Path(id): Path<i64>,
) -> Result<Json<Delivery>, Error> {
    stored(store, move |db, now| db.delivery(id, now))
        .await
        .map(Json)
}

async fn queue(
    State(store): State<SharedStore>,
    Query(request): Query<Queue>,
) -> Result<Json<Vec<Delivery>>, Error> {
    stored(store, move |db, now| db.delivery_queue(request, now))
        .await
        .map(Json)
}

async fn claim(
    State(store): State<SharedStore>,
    Path(id): Path<i64>,
    Json(request): Json<Claim>,
) -> Result<Json<Delivery>, Error> {
    stored(store, move |db, now| db.claim_delivery(id, request, now))
        .await
        .map(Json)
}

async fn report(
    State(store): State<SharedStore>,
    Path(id): Path<i64>,
    Json(request): Json<Report>,
) -> Result<Json<Delivery>, Error> {
    stored(store, move |db, now| {
        db.report_delivery(id, request, false, now)
    })
    .await
    .map(Json)
}

async fn reconcile(
    State(store): State<SharedStore>,
    Path(id): Path<i64>,
    Json(request): Json<Report>,
) -> Result<Json<Delivery>, Error> {
    stored(store, move |db, now| {
        db.report_delivery(id, request, true, now)
    })
    .await
    .map(Json)
}
