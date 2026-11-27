use std::sync::Arc;

use axum::{
    Extension, Json, Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use serde::{Deserialize, Serialize};

use crate::{
    SharedStore,
    human_api::{HumanAction, HumanPolicy, bearer},
    model::Error,
    stored,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateRuleChange {
    pub(crate) change_key: String,
    pub(crate) new_basis_version: String,
    pub(crate) new_basis_reference: String,
    pub(crate) new_expectation: String,
    pub(crate) reason: String,
}

#[derive(Serialize)]
pub(crate) struct RuleChange {
    pub(crate) source_review_id: i64,
    pub(crate) source_task_id: i64,
    pub(crate) source_attempt_id: i64,
    pub(crate) change_key: String,
    pub(crate) new_basis_version: String,
    pub(crate) new_basis_reference: String,
    pub(crate) original_expectation: String,
    pub(crate) new_expectation: String,
    pub(crate) reason: String,
    pub(crate) authorized_by: String,
    pub(crate) authorized_at: i64,
    pub(crate) new_task_id: i64,
    pub(crate) new_task_status: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateGroupedRuleChange {
    pub(crate) expected_plan_version: i64,
    pub(crate) report_digest: String,
    pub(crate) item_key: String,
    pub(crate) change_key: String,
    pub(crate) new_basis_version: String,
    pub(crate) new_basis_reference: String,
    pub(crate) new_expectation: String,
    pub(crate) reason: String,
}

#[derive(Serialize)]
pub(crate) struct GroupedRuleChange {
    pub(crate) source_demand_task_id: i64,
    pub(crate) source_plan_version: i64,
    pub(crate) source_report_digest: String,
    pub(crate) item_key: String,
    #[serde(flatten)]
    pub(crate) change: RuleChange,
}

pub(crate) fn routes() -> Router<SharedStore> {
    Router::new()
        .route(
            "/v1/reviews/{id}/formal-rule-changes",
            get(list).post(create),
        )
        .route(
            "/v1/tasks/{id}/formal-rule-changes",
            get(list_grouped).post(create_grouped),
        )
}

async fn create_grouped(
    State(store): State<SharedStore>,
    Path(id): Path<i64>,
    Extension(policy): Extension<Arc<HumanPolicy>>,
    headers: HeaderMap,
    Json(input): Json<CreateGroupedRuleChange>,
) -> Result<Response, Error> {
    let token = bearer(&headers)?;
    let (change, created) = stored(store, move |db, now| {
        let actor = db.authorize_human_task(id, &token, &policy, HumanAction::Plan)?;
        db.create_grouped_rule_change(id, input, now, &actor)
    })
    .await?;
    Ok((
        if created {
            StatusCode::CREATED
        } else {
            StatusCode::OK
        },
        [(header::CACHE_CONTROL, "no-store")],
        Json(change),
    )
        .into_response())
}

async fn list_grouped(
    State(store): State<SharedStore>,
    Path(id): Path<i64>,
    Extension(policy): Extension<Arc<HumanPolicy>>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, Error> {
    let token = bearer(&headers)?;
    let result = stored(store, move |db, _| {
        let actor = db.authorize_human_task(id, &token, &policy, HumanAction::AuditRead)?;
        if actor.is_fixture() {
            return Err(Error::Forbidden(
                "grouped rule changes require a scoped project credential",
            ));
        }
        db.grouped_rule_changes(id)
    })
    .await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(result)))
}

async fn create(
    State(store): State<SharedStore>,
    Path(id): Path<i64>,
    Extension(policy): Extension<Arc<HumanPolicy>>,
    headers: HeaderMap,
    Json(input): Json<CreateRuleChange>,
) -> Result<(StatusCode, Json<RuleChange>), Error> {
    let token = bearer(&headers)?;
    let (change, created) = stored(store, move |db, now| {
        let actor = db.authorize_human_review(id, &token, &policy, HumanAction::Plan)?;
        db.create_rule_change(id, input, now, &actor)
    })
    .await?;
    Ok((
        if created {
            StatusCode::CREATED
        } else {
            StatusCode::OK
        },
        Json(change),
    ))
}

async fn list(
    State(store): State<SharedStore>,
    Path(id): Path<i64>,
    Extension(policy): Extension<Arc<HumanPolicy>>,
    headers: HeaderMap,
) -> Result<Json<Vec<RuleChange>>, Error> {
    let token = bearer(&headers)?;
    stored(store, move |db, _| {
        db.authorize_human_review(id, &token, &policy, HumanAction::AuditRead)?;
        db.rule_changes(id)
    })
    .await
    .map(Json)
}
