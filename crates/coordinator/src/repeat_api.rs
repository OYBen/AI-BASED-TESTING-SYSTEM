use std::sync::Arc;

use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::StatusCode,
    middleware,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde::{Deserialize, Serialize};

use crate::{SharedStore, authorize, model::Error, stored};

#[derive(Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum RepeatOverlap {
    #[default]
    Queue,
    MergeWaiting,
}

impl RepeatOverlap {
    pub(crate) fn as_str(&self) -> &'static str {
        match self {
            Self::Queue => "queue",
            Self::MergeWaiting => "merge_waiting",
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateRepeatPlan {
    pub(crate) plan_key: String,
    pub(crate) first_due_at: i64,
    pub(crate) interval_seconds: i64,
    #[serde(default)]
    pub(crate) overlap: RepeatOverlap,
}

#[derive(Serialize)]
pub(crate) struct RepeatPlan {
    pub(crate) id: i64,
    pub(crate) source_review_id: i64,
    pub(crate) source_task_id: i64,
    pub(crate) source_attempt_id: i64,
    pub(crate) source_outcome: String,
    pub(crate) project_id: String,
    pub(crate) plan_key: String,
    pub(crate) first_due_at: i64,
    pub(crate) next_due_at: i64,
    pub(crate) interval_seconds: i64,
    pub(crate) overlap: String,
    pub(crate) created_at: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) retired_at: Option<i64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RepeatQuery {
    pub(crate) after_due_at: Option<i64>,
    pub(crate) limit: Option<i64>,
}

#[derive(Serialize)]
pub(crate) struct RepeatOccurrence {
    pub(crate) due_at: i64,
    pub(crate) recorded_at: i64,
    pub(crate) state: String,
    pub(crate) reason: Option<String>,
    pub(crate) repeat_task_id: Option<i64>,
    pub(crate) coalesced_into_due_at: Option<i64>,
    pub(crate) task_status: Option<String>,
    pub(crate) task_outcome: Option<String>,
    pub(crate) defect_waits: Vec<RepeatDefectWait>,
}

#[derive(Serialize)]
pub(crate) struct RepeatDefectWait {
    pub(crate) defect_id: i64,
    pub(crate) first_blocked_at: i64,
    pub(crate) initial_status: String,
    pub(crate) current_status: String,
    pub(crate) verified_build_id: Option<i64>,
    pub(crate) verified_at: Option<i64>,
}

#[derive(Serialize)]
pub(crate) struct RepeatContext {
    pub(crate) source_task_id: i64,
    pub(crate) source_attempt_id: i64,
    pub(crate) period_due_at: i64,
}

#[derive(Serialize)]
pub(crate) struct RepeatQuality {
    pub(crate) source_task_id: i64,
    pub(crate) source_attempt_id: i64,
    pub(crate) original_outcome: String,
    pub(crate) current_outcome: String,
    pub(crate) latest_replay: Option<ReplayConclusion>,
}

#[derive(Serialize)]
pub(crate) struct ReplayConclusion {
    pub(crate) task_id: i64,
    pub(crate) attempt_id: i64,
    pub(crate) due_at: i64,
    pub(crate) outcome: String,
}

pub(crate) fn routes(token: Option<Arc<str>>) -> Router<SharedStore> {
    let Some(token) = token else {
        return Router::new();
    };
    Router::new()
        .route("/v1/reviews/{id}/repeat-plans", post(create))
        .route("/v1/repeat-plans/{id}", get(plan))
        .route("/v1/repeat-plans/{id}/occurrences", get(occurrences))
        .route("/v1/repeat-plans/{id}/retirement", post(retire))
        .route("/v1/tasks/{id}/repeat-quality", get(quality))
        .route_layer(middleware::from_fn_with_state(token, authorize))
}

async fn quality(
    State(store): State<SharedStore>,
    Path(id): Path<i64>,
) -> Result<Json<RepeatQuality>, Error> {
    stored(store, move |db, _| db.repeat_quality(id))
        .await
        .map(Json)
}

async fn create(
    State(store): State<SharedStore>,
    Path(review_id): Path<i64>,
    Json(request): Json<CreateRepeatPlan>,
) -> Result<Response, Error> {
    let (plan, created) = stored(store, move |db, now| {
        db.create_repeat_plan(review_id, request, now)
    })
    .await?;
    let status = if created {
        StatusCode::CREATED
    } else {
        StatusCode::OK
    };
    Ok((status, Json(plan)).into_response())
}

async fn plan(
    State(store): State<SharedStore>,
    Path(id): Path<i64>,
) -> Result<Json<RepeatPlan>, Error> {
    Ok(Json(stored(store, move |db, _| db.repeat_plan(id)).await?))
}

async fn occurrences(
    State(store): State<SharedStore>,
    Path(id): Path<i64>,
    Query(query): Query<RepeatQuery>,
) -> Result<Json<Vec<RepeatOccurrence>>, Error> {
    Ok(Json(
        stored(store, move |db, _| db.repeat_occurrences(id, query)).await?,
    ))
}

async fn retire(
    State(store): State<SharedStore>,
    Path(id): Path<i64>,
) -> Result<Json<RepeatPlan>, Error> {
    Ok(Json(
        stored(store, move |db, now| db.retire_repeat_plan(id, now)).await?,
    ))
}
