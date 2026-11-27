use std::sync::Arc;

use axum::{
    Extension, Json, Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    routing::{get, post},
};
use serde::{Deserialize, Serialize};

use crate::{
    SharedStore,
    human_api::{HumanAction, HumanPolicy, bearer},
    model::Error,
    store::defects::{Build, Defect, FileDefect, Handoff, TargetBuild},
    stored,
};

#[derive(Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct DefectContext {
    pub(crate) defect_id: i64,
    pub(crate) source_task_id: i64,
    pub(crate) source_attempt_id: i64,
    pub(crate) target_build_id: String,
    pub(crate) scenario: String,
}

pub(crate) fn routes() -> Router<SharedStore> {
    Router::new()
        .route("/v1/reviews/{id}/defects", post(file))
        .route("/v1/defects/{id}", get(read))
        .route("/v1/defects/{id}/target-builds", post(target_build))
        .route("/v1/defects/{id}/legacy-handoff", post(handoff))
}

async fn file(
    State(store): State<SharedStore>,
    Extension(policy): Extension<Arc<HumanPolicy>>,
    Path(id): Path<i64>,
    headers: HeaderMap,
    Json(request): Json<FileDefect>,
) -> Result<(StatusCode, Json<Defect>), Error> {
    let token = bearer(&headers)?;
    let (defect, created) = stored(store, move |db, now| {
        let task = db.review(id)?.source_task_id;
        let actor = db.authorize_human_task(task, &token, &policy, HumanAction::Review)?;
        db.file_defect(id, request, now, &actor)
    })
    .await?;
    Ok((created_status(created), Json(defect)))
}

async fn read(
    State(store): State<SharedStore>,
    Extension(policy): Extension<Arc<HumanPolicy>>,
    Path(id): Path<i64>,
    headers: HeaderMap,
) -> Result<Json<Defect>, Error> {
    let token = bearer(&headers)?;
    stored(store, move |db, _| {
        let defect = db.defect(id)?;
        db.authorize_human_task(
            defect.source_task_id,
            &token,
            &policy,
            HumanAction::AuditRead,
        )?;
        Ok(defect)
    })
    .await
    .map(Json)
}

async fn target_build(
    State(store): State<SharedStore>,
    Extension(policy): Extension<Arc<HumanPolicy>>,
    Path(id): Path<i64>,
    headers: HeaderMap,
    Json(request): Json<TargetBuild>,
) -> Result<(StatusCode, Json<Build>), Error> {
    let token = bearer(&headers)?;
    let (build, created) = stored(store, move |db, now| {
        let defect = db.defect(id)?;
        let actor =
            db.authorize_human_task(defect.source_task_id, &token, &policy, HumanAction::Release)?;
        db.register_defect_build(id, request, now, &actor)
    })
    .await?;
    Ok((created_status(created), Json(build)))
}

async fn handoff(
    State(store): State<SharedStore>,
    Extension(policy): Extension<Arc<HumanPolicy>>,
    Path(id): Path<i64>,
    headers: HeaderMap,
    Json(request): Json<Handoff>,
) -> Result<Json<Defect>, Error> {
    let token = bearer(&headers)?;
    stored(store, move |db, now| {
        let defect = db.defect(id)?;
        let actor = db.authorize_human_task(
            defect.source_task_id,
            &token,
            &policy,
            HumanAction::Acceptance,
        )?;
        db.handoff_defect(id, request, now, &actor)
    })
    .await
    .map(Json)
}

fn created_status(created: bool) -> StatusCode {
    if created {
        StatusCode::CREATED
    } else {
        StatusCode::OK
    }
}
