use axum::{
    Extension, Json, Router,
    extract::{Path, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};

use crate::{
    SharedStore,
    model::Error,
    runner_auth::{RunnerPrincipal, stored_runner},
    store::asset_tasks::{AssetTask, Create, InputAccess},
    stored,
};

pub(crate) fn engineering_routes() -> Router<SharedStore> {
    Router::new()
        .route("/v1/reviews/{id}/asset-tasks", post(create))
        .route("/v1/asset-tasks/{id}", get(status))
        .route("/v1/asset-tasks/{id}/candidate", get(candidate))
}

pub(crate) fn runner_routes() -> Router<SharedStore> {
    Router::new().route(
        "/v1/attempts/{id}/asset-inputs/{digest}",
        post(source_input),
    )
}

async fn create(
    State(store): State<SharedStore>,
    Path(id): Path<i64>,
    Json(request): Json<Create>,
) -> Result<(StatusCode, Json<AssetTask>), Error> {
    let (task, created) =
        stored(store, move |db, now| db.create_asset_task(id, request, now)).await?;
    let status = if created {
        StatusCode::CREATED
    } else {
        StatusCode::OK
    };
    Ok((status, Json(task)))
}

async fn status(
    State(store): State<SharedStore>,
    Path(id): Path<i64>,
) -> Result<Json<AssetTask>, Error> {
    stored(store, move |db, _| db.asset_task(id))
        .await
        .map(Json)
}

async fn source_input(
    State(store): State<SharedStore>,
    Extension(principal): Extension<RunnerPrincipal>,
    Path((id, digest)): Path<(i64, String)>,
    Json(access): Json<InputAccess>,
) -> Result<Response, Error> {
    let bytes = stored_runner(store, principal, Some(id), move |db, now| {
        db.asset_input(id, &digest, access, now)
    })
    .await?;
    Ok(evidence_response(bytes))
}

async fn candidate(
    State(store): State<SharedStore>,
    Path(id): Path<i64>,
) -> Result<Response, Error> {
    let bytes = stored(store, move |db, _| db.asset_candidate(id)).await?;
    Ok(evidence_response(bytes))
}

fn evidence_response(bytes: Vec<u8>) -> Response {
    (
        [
            (header::CONTENT_TYPE, "application/json"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        bytes,
    )
        .into_response()
}
