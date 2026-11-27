use std::sync::Arc;

use axum::{
    Extension, Json, Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    routing::{get, post, put},
};
use serde::{Deserialize, Serialize};

use crate::{
    SharedStore,
    human_api::{HumanAction, HumanPolicy, bearer},
    model::Error,
    stored,
};

#[derive(Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct SealContext {
    pub(crate) regression_id: i64,
    pub(crate) defect_id: i64,
    pub(crate) source_task_id: i64,
    pub(crate) source_attempt_id: i64,
    pub(crate) target_build_id: String,
    pub(crate) scenario: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SealPolicyInput {
    pub(crate) authority_task_id: i64,
    pub(crate) enabled: bool,
}

#[derive(Serialize)]
pub(crate) struct SealPolicy {
    pub(crate) project_id: String,
    pub(crate) authority_task_id: i64,
    pub(crate) enabled: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Membership {
    pub(crate) expected_revision: i64,
    pub(crate) defect_ids: Vec<i64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SealBuild {
    pub(crate) membership_revision: i64,
    pub(crate) target_build_id: String,
    pub(crate) deployment_attempt_id: i64,
    pub(crate) deployment_evidence_digest: String,
}

#[derive(Serialize)]
pub(crate) struct SealRegression {
    pub(crate) id: i64,
    pub(crate) project_id: String,
    pub(crate) release_version: String,
    pub(crate) membership_revision: i64,
    pub(crate) target_build_id: Option<String>,
    pub(crate) deployment_attempt_id: Option<i64>,
    pub(crate) deployment_evidence_digest: Option<String>,
    pub(crate) sealed_at: Option<i64>,
    pub(crate) sealed_by: Option<String>,
    pub(crate) enabled: bool,
    pub(crate) status: &'static str,
    pub(crate) conclusion: Option<&'static str>,
    pub(crate) members: Vec<SealMember>,
}

#[derive(Serialize)]
pub(crate) struct SealMember {
    pub(crate) defect_id: i64,
    pub(crate) source_task_id: Option<i64>,
    pub(crate) source_attempt_id: Option<i64>,
    pub(crate) source_evidence_digest: Option<String>,
    pub(crate) legacy_handoff: Option<crate::store::defects::Handoff>,
    pub(crate) verification_task_id: Option<i64>,
    pub(crate) verification_attempt_id: Option<i64>,
    pub(crate) verification_evidence_digest: Option<String>,
    pub(crate) result: Option<String>,
    pub(crate) result_reason: Option<String>,
    pub(crate) recorded_at: Option<i64>,
    pub(crate) task_status: Option<String>,
    pub(crate) scenario: Option<String>,
    pub(crate) requires_legacy_review: bool,
}

pub(crate) fn routes() -> Router<SharedStore> {
    Router::new()
        .route("/v1/projects/{project}/seal-regression-policy", put(policy))
        .route(
            "/v1/projects/{project}/seal-regressions/{version}",
            get(read),
        )
        .route(
            "/v1/projects/{project}/seal-regressions/{version}/membership",
            put(membership),
        )
        .route(
            "/v1/projects/{project}/seal-regressions/{version}/seal",
            post(seal),
        )
}

async fn policy(
    State(store): State<SharedStore>,
    Extension(policy): Extension<Arc<HumanPolicy>>,
    Path(project): Path<String>,
    headers: HeaderMap,
    Json(input): Json<SealPolicyInput>,
) -> Result<Json<SealPolicy>, Error> {
    let token = bearer(&headers)?;
    stored(store, move |db, now| {
        let actor = db.authorize_human_task(
            input.authority_task_id,
            &token,
            &policy,
            HumanAction::Control,
        )?;
        db.set_seal_policy(&project, input, now, &actor)
    })
    .await
    .map(Json)
}

async fn membership(
    State(store): State<SharedStore>,
    Extension(policy): Extension<Arc<HumanPolicy>>,
    Path((project, version)): Path<(String, String)>,
    headers: HeaderMap,
    Json(input): Json<Membership>,
) -> Result<Json<SealRegression>, Error> {
    let token = bearer(&headers)?;
    stored(store, move |db, now| {
        let authority = db.seal_policy(&project)?.authority_task_id;
        let actor = db.authorize_human_task(authority, &token, &policy, HumanAction::Control)?;
        db.set_seal_membership(&project, &version, input, now, &actor)
    })
    .await
    .map(Json)
}

async fn seal(
    State(store): State<SharedStore>,
    Extension(policy): Extension<Arc<HumanPolicy>>,
    Path((project, version)): Path<(String, String)>,
    headers: HeaderMap,
    Json(input): Json<SealBuild>,
) -> Result<(StatusCode, Json<SealRegression>), Error> {
    let token = bearer(&headers)?;
    let (regression, created) = stored(store, move |db, now| {
        let authority = db.seal_policy(&project)?.authority_task_id;
        let actor = db.authorize_human_task(authority, &token, &policy, HumanAction::Control)?;
        db.seal_build(&project, &version, input, now, &actor)
    })
    .await?;
    Ok((
        if created {
            StatusCode::CREATED
        } else {
            StatusCode::OK
        },
        Json(regression),
    ))
}

async fn read(
    State(store): State<SharedStore>,
    Extension(policy): Extension<Arc<HumanPolicy>>,
    Path((project, version)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Json<SealRegression>, Error> {
    let token = bearer(&headers)?;
    stored(store, move |db, _| {
        let authority = db.seal_policy(&project)?.authority_task_id;
        db.authorize_human_task(authority, &token, &policy, HumanAction::AuditRead)?;
        db.seal_regression(&project, &version)
    })
    .await
    .map(Json)
}
