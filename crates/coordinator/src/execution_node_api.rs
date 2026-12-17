use std::sync::Arc;

use axum::{
    Extension, Json, Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode, header},
    response::IntoResponse,
    routing::{get, post},
};

use crate::{
    SharedStore,
    human_api::{HumanPolicy, bearer},
    model::Error,
    store::{
        execution_node_verification::{Component, Report},
        execution_nodes::Exchange,
    },
    stored,
};

pub(crate) fn routes() -> Router<SharedStore> {
    Router::new()
        .route("/v1/execution-node-enrollment/exchange", post(exchange))
        .route(
            "/v1/execution-node-validation/{component}",
            get(validation_assignment).post(validation_report),
        )
}

async fn exchange(
    State(store): State<SharedStore>,
    Extension(policy): Extension<Arc<HumanPolicy>>,
    Json(input): Json<Exchange>,
) -> Result<impl IntoResponse, Error> {
    let result = stored(store, move |db, now| {
        db.exchange_execution_node(&policy, input, now)
    })
    .await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(result)))
}

async fn validation_assignment(
    State(store): State<SharedStore>,
    Path(component): Path<Component>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, Error> {
    let token = bearer(&headers)?;
    let result = stored(store, move |db, now| {
        db.execution_node_validation_assignment(component, &token, now)
    })
    .await?;
    let headers = [(header::CACHE_CONTROL, "no-store")];
    Ok(match result {
        Some(assignment) => (headers, Json(assignment)).into_response(),
        None => (StatusCode::NO_CONTENT, headers).into_response(),
    })
}

async fn validation_report(
    State(store): State<SharedStore>,
    Path(component): Path<Component>,
    headers: HeaderMap,
    Json(report): Json<Report>,
) -> Result<impl IntoResponse, Error> {
    let token = bearer(&headers)?;
    let result = stored(store, move |db, now| {
        db.record_execution_node_validation(component, &token, report, now)
    })
    .await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(result)))
}
