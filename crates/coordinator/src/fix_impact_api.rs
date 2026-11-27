use std::sync::Arc;

use axum::{
    Extension, Json, Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    routing::get,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    SharedStore,
    human_api::{HumanAction, HumanPolicy, bearer},
    model::Error,
    store::fix_impact::Assessment,
    stored,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct AssessmentInput {
    pub(crate) scope: String,
    pub(crate) rationale: String,
    pub(crate) residual_risk: String,
    pub(crate) decision: String,
    pub(crate) scenarios: Vec<Value>,
}

#[derive(Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct ImpactContext {
    pub(crate) assessment_build_id: i64,
    pub(crate) defect_id: i64,
    pub(crate) source_task_id: i64,
    pub(crate) source_attempt_id: i64,
    pub(crate) target_build_id: String,
    pub(crate) scenario: String,
}

pub(crate) fn routes() -> Router<SharedStore> {
    Router::new().route(
        "/v1/defects/{id}/target-builds/{build_id}/impact-assessment",
        get(read).put(record),
    )
}

async fn record(
    State(store): State<SharedStore>,
    Extension(policy): Extension<Arc<HumanPolicy>>,
    Path((id, build)): Path<(i64, i64)>,
    headers: HeaderMap,
    Json(input): Json<AssessmentInput>,
) -> Result<(StatusCode, Json<Assessment>), Error> {
    let token = bearer(&headers)?;
    let (assessment, created) = stored(store, move |db, now| {
        let source = db.defect(id)?.source_task_id;
        let actor = db.authorize_human_task(source, &token, &policy, HumanAction::Control)?;
        db.record_fix_impact(id, build, input, now, &actor)
    })
    .await?;
    Ok((
        if created {
            StatusCode::CREATED
        } else {
            StatusCode::OK
        },
        Json(assessment),
    ))
}

async fn read(
    State(store): State<SharedStore>,
    Extension(policy): Extension<Arc<HumanPolicy>>,
    Path((id, build)): Path<(i64, i64)>,
    headers: HeaderMap,
) -> Result<Json<Assessment>, Error> {
    let token = bearer(&headers)?;
    stored(store, move |db, _| {
        let source = db.defect(id)?.source_task_id;
        db.authorize_human_task(source, &token, &policy, HumanAction::AuditRead)?;
        db.fix_impact(id, build)
    })
    .await
    .map(Json)
}
