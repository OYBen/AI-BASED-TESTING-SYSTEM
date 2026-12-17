use std::sync::Arc;

use axum::{
    Extension, Json, Router,
    extract::{Path, State},
    http::{HeaderMap, header},
    response::IntoResponse,
    routing::{get, post},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    SharedStore,
    human_api::{self, HumanAction, HumanPolicy},
    model::Error,
    stored,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Decision {
    pub(crate) expected_plan_version: i64,
    pub(crate) report_digest: String,
    pub(crate) disposition: Disposition,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Disposition {
    Archive { note: String },
    Return { note: String, review_id: i64 },
}

impl Disposition {
    pub(crate) fn data(&self) -> (&'static str, &str, Option<i64>) {
        match self {
            Self::Archive { note } => ("archive", note, None),
            Self::Return { note, review_id } => ("return", note, Some(*review_id)),
        }
    }
}

#[derive(Serialize)]
pub(crate) struct Progress {
    pub(crate) task_id: i64,
    pub(crate) plan_version: i64,
    pub(crate) state: &'static str,
    pub(crate) can_archive: bool,
    pub(crate) returnable_review_ids: Vec<i64>,
    pub(crate) blockers: Vec<AcceptanceBlocker>,
    pub(crate) defect_progress: Vec<DefectProgress>,
    pub(crate) items: Vec<ItemProgress>,
    pub(crate) report_digest: Option<String>,
    pub(crate) document: Option<Value>,
}

#[derive(Serialize)]
pub(crate) struct AcceptanceBlocker {
    pub(crate) item_key: String,
    pub(crate) task_id: i64,
    pub(crate) review_id: Option<i64>,
    pub(crate) code: &'static str,
    pub(crate) defect_id: Option<i64>,
    pub(crate) status: Option<String>,
}

#[derive(Serialize)]
pub(crate) struct DefectProgress {
    pub(crate) item_key: String,
    pub(crate) defect_id: i64,
    pub(crate) external_id: String,
    pub(crate) source_task_id: i64,
    pub(crate) status: String,
    pub(crate) fix_verification: Option<FixVerification>,
    pub(crate) fix_impact: Option<FixImpact>,
}

#[derive(Deserialize, Serialize)]
pub(crate) struct FixVerification {
    pub(crate) build_id: i64,
    pub(crate) target_build_id: String,
    pub(crate) task_id: i64,
    pub(crate) attempt_id: Option<i64>,
    pub(crate) outcome: Option<String>,
}

#[derive(Serialize)]
pub(crate) struct FixImpact {
    pub(crate) state: String,
    pub(crate) assessment_build_id: Option<i64>,
}

#[derive(Deserialize, Serialize)]
pub(crate) struct ItemProgress {
    pub(crate) item_key: String,
    pub(crate) source_task_id: i64,
    pub(crate) current_task_id: i64,
    pub(crate) state: String,
    pub(crate) waiting_reason: Option<String>,
    pub(crate) review_id: Option<i64>,
}

pub(crate) fn routes() -> Router<SharedStore> {
    Router::new()
        .route("/v1/tasks/{id}/group-delivery", get(progress))
        .route("/v1/tasks/{id}/group-delivery/decision", post(decide))
        .route("/v1/workbench/workspace-tasks/{id}/group-acceptance", get(workbench_preview).post(workbench_decide))
}

async fn progress(
    State(store): State<SharedStore>,
    Extension(policy): Extension<Arc<HumanPolicy>>,
    Path(task): Path<i64>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, Error> {
    let bearer = human_api::bearer(&headers)?;
    let progress = stored(store, move |db, _| {
        db.authorize_human_task(task, &bearer, &policy, HumanAction::AuditRead)?;
        db.demand_progress(task)
    })
    .await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(progress)))
}

async fn decide(
    State(store): State<SharedStore>,
    Extension(policy): Extension<Arc<HumanPolicy>>,
    Path(task): Path<i64>,
    headers: HeaderMap,
    Json(decision): Json<Decision>,
) -> Result<Json<Progress>, Error> {
    let bearer = human_api::bearer(&headers)?;
    stored(store, move |db, now| {
        let actor = db.authorize_human_task(task, &bearer, &policy, HumanAction::Acceptance)?;
        db.decide_demand_delivery(task, &decision, now, &actor)
    })
    .await
    .map(Json)
}


async fn workbench_preview(
    State(store):State<SharedStore>, Path(task):Path<i64>, headers:HeaderMap,
) -> Result<Json<Value>,Error> {
    let token=human_api::bearer(&headers)?;
    stored(store,move |db,now| {
        let principal=db.authenticate_workspace(&token)?;
        db.workspace_demand_preview(task,&principal,now)
    }).await.map(Json)
}

async fn workbench_decide(
    State(store):State<SharedStore>, Path(task):Path<i64>, headers:HeaderMap, Json(decision):Json<Decision>,
) -> Result<Json<Progress>,Error> {
    let token=human_api::bearer(&headers)?;
    stored(store,move |db,now| {
        let principal=db.authenticate_workspace(&token)?;
        db.workspace_demand_decide(task,&decision,now,&principal)
    }).await.map(Json)
}
