use crate::{
    SharedStore,
    model::Error,
    runner_auth::RunnerPrincipal,
    store::knowledge_runner::{Receipt, SyncReport},
    stored,
};
use axum::{
    Extension, Json, Router,
    extract::{Path, State},
    routing::{get, post},
};
use serde_json::Value;

pub(crate) fn routes() -> Router<SharedStore> {
    Router::new()
        .route("/v1/runner-knowledge/memory",post(memory))
        .route("/v1/runner-knowledge/manifest", get(manifest))
        .route("/v1/attempts/{id}/knowledge", get(attempt_manifest))
        .route("/v1/runner-knowledge/sync", post(sync))
        .route("/v1/runner-knowledge/receipts", post(receipt))
}
async fn attempt_manifest(
    State(store): State<SharedStore>,
    Extension(runner): Extension<RunnerPrincipal>,
    Path(attempt): Path<i64>,
) -> Result<Json<Value>, Error> {
    stored(store, move |db, now| {
        db.knowledge_attempt_manifest(runner.binding().ok_or(Error::Unauthorized)?, attempt, now)
    })
    .await
    .map(Json)
}

async fn manifest(
    State(store): State<SharedStore>,
    Extension(runner): Extension<RunnerPrincipal>,
) -> Result<Json<Value>, Error> {
    stored(store, move |db, now| {
        db.knowledge_manifest(runner.binding().ok_or(Error::Unauthorized)?, now)
    })
    .await
    .map(Json)
}
async fn sync(
    State(store): State<SharedStore>,
    Extension(runner): Extension<RunnerPrincipal>,
    Json(input): Json<SyncReport>,
) -> Result<Json<Value>, Error> {
    stored(store, move |db, now| {
        db.knowledge_sync_report(runner.binding().ok_or(Error::Unauthorized)?, input, now)
    })
    .await
    .map(Json)
}
async fn receipt(
    State(store): State<SharedStore>,
    Extension(runner): Extension<RunnerPrincipal>,
    Json(input): Json<Receipt>,
) -> Result<Json<Value>, Error> {
    stored(store, move |db, now| {
        db.knowledge_receipt(runner.binding().ok_or(Error::Unauthorized)?, input, now)
    })
    .await
    .map(Json)
}

async fn memory(
    State(store): State<SharedStore>,
    Extension(runner): Extension<RunnerPrincipal>,
    Json(input): Json<Value>,
) -> Result<Json<Value>, Error> {
    stored(store, move |db, now| {
        db.project_memory(runner.binding().ok_or(Error::Unauthorized)?, input, now)
    })
    .await
    .map(Json)
}
