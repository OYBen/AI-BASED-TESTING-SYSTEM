use std::sync::Arc;

use axum::{
    Extension, Json, Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde::{Deserialize, Serialize};

use crate::{
    SharedStore,
    human_api::{HumanAction, HumanPolicy, bearer},
    model::{Error, Evidence, Fence},
    runner_auth::{RunnerPrincipal, stored_runner},
    stored,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateReview {
    pub(crate) attempt_id: i64,
    pub(crate) objective: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Decision {
    Approve,
    RequestRework,
}

impl Decision {
    pub(crate) fn as_str(&self) -> &'static str {
        match self {
            Self::Approve => "approve",
            Self::RequestRework => "request_rework",
        }
    }

    pub(crate) fn status(&self) -> &'static str {
        match self {
            Self::Approve => "awaiting_acceptance",
            Self::RequestRework => "rework_requested",
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReviewDecision {
    pub(crate) auditor_attempt_id: i64,
    pub(crate) decision: Decision,
    pub(crate) note: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Acceptance {
    pub(crate) note: String,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum AcceptanceChoice {
    Archive,
    Return,
}

impl AcceptanceChoice {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Archive => "archive",
            Self::Return => "return",
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct VersionedAcceptance {
    pub(crate) expected_version: i64,
    pub(crate) report_identity: String,
    pub(crate) decision: AcceptanceChoice,
    pub(crate) note: String,
}

#[derive(Serialize)]
pub(crate) struct AcceptancePreview {
    pub(crate) review_id: i64,
    pub(crate) acceptance_version: i64,
    pub(crate) report_identity: String,
    pub(crate) acceptor_id: String,
    pub(crate) status: String,
    pub(crate) can_archive: bool,
    pub(crate) can_return: bool,
    pub(crate) draft: serde_json::Value,
}

#[derive(Serialize)]
pub(crate) struct AcceptanceResolution {
    pub(crate) decision: String,
    pub(crate) acceptance_version: i64,
    pub(crate) report_identity: String,
    pub(crate) note: String,
    pub(crate) actor_id: String,
    pub(crate) decided_at: i64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Rework {
    pub(crate) objective: String,
}

#[derive(Serialize)]
pub(crate) struct Review {
    pub(crate) id: i64,
    pub(crate) project_id: String,
    pub(crate) source_task_id: i64,
    pub(crate) source_attempt_id: i64,
    pub(crate) auditor_task_id: i64,
    pub(crate) status: String,
    pub(crate) created_at: i64,
    pub(crate) source_evidence: Vec<Evidence>,
    pub(crate) source_outcome: String,
    #[serde(skip)]
    pub(crate) source_workspace_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) auditor_attempt_id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) decision: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) review_note: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) reviewed_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) acceptance_note: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) accepted_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) acceptance_resolution: Option<AcceptanceResolution>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) rework_task_id: Option<i64>,
}

#[derive(Serialize)]
pub(crate) struct ReviewSource {
    pub(crate) task_id: i64,
    pub(crate) attempt_id: i64,
    pub(crate) project_id: String,
    pub(crate) evidence: Vec<Evidence>,
    pub(crate) outcome: String,
}

pub(crate) fn routes() -> Router<SharedStore> {
    Router::new()
        .route("/v1/reviews/{id}", get(review_status))
        .route("/v1/reviews/{id}/report", get(get_report))
        .route("/v1/tasks/{id}/reviews", post(create_review))
        .route("/v1/reviews/{id}/decisions", post(review_decision))
        .route("/v1/reviews/{id}/rework", post(create_rework))
        .route("/v1/reviews/{id}/acceptance", post(accept_review))
        .route(
            "/v1/reviews/{id}/acceptance-preview",
            get(acceptance_preview),
        )
        .route(
            "/v1/reviews/{id}/acceptance-decision",
            post(acceptance_decision),
        )
}

async fn acceptance_preview(
    State(store): State<SharedStore>,
    Extension(policy): Extension<Arc<HumanPolicy>>,
    Path(id): Path<i64>,
    headers: HeaderMap,
) -> Result<Response, Error> {
    let bearer = bearer(&headers)?;
    let preview = stored(store, move |db, _| {
        let actor = db.authorize_human_review(id, &bearer, &policy, HumanAction::Acceptance)?;
        db.acceptance_preview(id, &actor)
    })
    .await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(preview)).into_response())
}

async fn acceptance_decision(
    State(store): State<SharedStore>,
    Extension(policy): Extension<Arc<HumanPolicy>>,
    Path(id): Path<i64>,
    headers: HeaderMap,
    Json(request): Json<VersionedAcceptance>,
) -> Result<Json<Review>, Error> {
    let bearer = bearer(&headers)?;
    stored(store, move |db, now| {
        let actor = db.authorize_human_review(id, &bearer, &policy, HumanAction::Acceptance)?;
        db.decide_acceptance(id, request, now, &actor)
    })
    .await
    .map(Json)
}

async fn get_report(
    State(store): State<SharedStore>,
    Extension(policy): Extension<Arc<HumanPolicy>>,
    Path(id): Path<i64>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, Error> {
    let bearer = bearer(&headers)?;
    stored(store, move |db, _| {
        db.authorize_human_review(id, &bearer, &policy, HumanAction::ReviewRead)?;
        db.report_snapshot(id)
    })
    .await
    .map(Json)
}

async fn create_review(
    State(store): State<SharedStore>,
    Extension(policy): Extension<Arc<HumanPolicy>>,
    Path(task_id): Path<i64>,
    headers: HeaderMap,
    Json(request): Json<CreateReview>,
) -> Result<Response, Error> {
    let bearer = bearer(&headers)?;
    let (review, created) = stored(store, move |db, now| {
        let actor = db.authorize_human_task(task_id, &bearer, &policy, HumanAction::Review)?;
        db.create_review(task_id, request, now, &actor)
    })
    .await?;
    let status = if created {
        StatusCode::CREATED
    } else {
        StatusCode::OK
    };
    Ok((status, Json(review)).into_response())
}

async fn review_status(
    State(store): State<SharedStore>,
    Extension(policy): Extension<Arc<HumanPolicy>>,
    Path(id): Path<i64>,
    headers: HeaderMap,
) -> Result<Response, Error> {
    let bearer = bearer(&headers)?;
    let review = stored(store, move |db, _| {
        db.authorize_human_review(id, &bearer, &policy, HumanAction::ReviewRead)?;
        db.review(id)
    })
    .await?;
    Ok(Json(review).into_response())
}

async fn review_decision(
    State(store): State<SharedStore>,
    Extension(policy): Extension<Arc<HumanPolicy>>,
    Path(id): Path<i64>,
    headers: HeaderMap,
    Json(request): Json<ReviewDecision>,
) -> Result<Response, Error> {
    let bearer = bearer(&headers)?;
    let review = stored(store, move |db, now| {
        let actor = db.authorize_human_review(id, &bearer, &policy, HumanAction::Review)?;
        db.decide_review(id, request, now, &actor)
    })
    .await?;
    Ok(Json(review).into_response())
}

async fn accept_review(
    State(store): State<SharedStore>,
    Extension(policy): Extension<Arc<HumanPolicy>>,
    Path(id): Path<i64>,
    headers: HeaderMap,
    Json(request): Json<Acceptance>,
) -> Result<Response, Error> {
    let bearer = bearer(&headers)?;
    let review = stored(store, move |db, now| {
        let actor = db.authorize_human_review(id, &bearer, &policy, HumanAction::Acceptance)?;
        db.accept_review(id, request, now, &actor)
    })
    .await?;
    Ok(Json(review).into_response())
}

async fn create_rework(
    State(store): State<SharedStore>,
    Extension(policy): Extension<Arc<HumanPolicy>>,
    Path(id): Path<i64>,
    headers: HeaderMap,
    Json(request): Json<Rework>,
) -> Result<Response, Error> {
    let bearer = bearer(&headers)?;
    let (review, created) = stored(store, move |db, now| {
        let actor = db.authorize_human_review(id, &bearer, &policy, HumanAction::Review)?;
        db.create_rework(id, request, now, &actor)
    })
    .await?;
    let status = if created {
        StatusCode::CREATED
    } else {
        StatusCode::OK
    };
    Ok((status, Json(review)).into_response())
}

pub(crate) async fn review_input(
    State(store): State<SharedStore>,
    Extension(principal): Extension<RunnerPrincipal>,
    Path((attempt_id, digest)): Path<(i64, String)>,
    Json(fence): Json<Fence>,
) -> Result<Response, Error> {
    let bytes = stored_runner(store, principal, Some(attempt_id), move |db, now| {
        db.review_input(attempt_id, &digest, fence, now)
    })
    .await?;
    Ok((
        [
            (header::CONTENT_TYPE, "application/json"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        bytes,
    )
        .into_response())
}
