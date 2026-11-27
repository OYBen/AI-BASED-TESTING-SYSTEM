use std::sync::Arc;

use axum::{
    Extension, Json, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use serde::{Deserialize, Serialize};

use crate::{
    SharedStore,
    human_api::{HumanAction, HumanPolicy, bearer},
    model::Error,
    repeat_api::{CreateRepeatPlan, RepeatOccurrence, RepeatPlan, RepeatQuery, ReplayConclusion},
    stored,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateGroupRepeat {
    pub(crate) report_digest: String,
    pub(crate) plan_key: String,
    pub(crate) first_due_at: i64,
    pub(crate) interval_seconds: i64,
    #[serde(default)]
    pub(crate) overlap: crate::repeat_api::RepeatOverlap,
}

impl CreateGroupRepeat {
    pub(crate) fn into_schedule(self) -> (String, CreateRepeatPlan) {
        (
            self.report_digest,
            CreateRepeatPlan {
                plan_key: self.plan_key,
                first_due_at: self.first_due_at,
                interval_seconds: self.interval_seconds,
                overlap: self.overlap,
            },
        )
    }
}

#[derive(Serialize)]
pub(crate) struct GroupRepeat {
    pub(crate) id: i64,
    pub(crate) demand_task_id: i64,
    pub(crate) plan_version: i64,
    pub(crate) report_digest: String,
    pub(crate) project_id: String,
    pub(crate) plan_key: String,
    pub(crate) first_due_at: i64,
    pub(crate) interval_seconds: i64,
    pub(crate) overlap: String,
    pub(crate) created_at: i64,
    pub(crate) members: Vec<GroupRepeatMember>,
}

#[derive(Serialize)]
pub(crate) struct GroupRepeatMember {
    pub(crate) item_key: String,
    pub(crate) source_task_id: i64,
    pub(crate) auditor_task_id: i64,
    pub(crate) auditor_attempt_id: i64,
    pub(crate) repeat_plan: RepeatPlan,
    pub(crate) occurrences: Vec<RepeatOccurrence>,
    pub(crate) latest_replay: Option<ReplayConclusion>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GroupRepeatQuery {
    after_due_at: Option<i64>,
    limit: Option<i64>,
    #[serde(default)]
    latest: bool,
}

pub(crate) fn routes() -> Router<SharedStore> {
    Router::new().route("/v1/tasks/{id}/group-repeat-plans", get(list).post(create))
}

async fn list(
    State(store): State<SharedStore>,
    Extension(policy): Extension<Arc<HumanPolicy>>,
    Path(id): Path<i64>,
    Query(query): Query<GroupRepeatQuery>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, Error> {
    let token = bearer(&headers)?;
    let result = stored(store, move |db, _| {
        let actor = db.authorize_human_task(id, &token, &policy, HumanAction::AuditRead)?;
        if actor.is_fixture() {
            return Err(Error::Forbidden(
                "group repeat reads require a scoped project credential",
            ));
        }
        let page = RepeatQuery {
            after_due_at: query.after_due_at,
            limit: query.limit,
        };
        db.group_repeats(id, &page, query.latest)
    })
    .await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(result)))
}

async fn create(
    State(store): State<SharedStore>,
    Extension(policy): Extension<Arc<HumanPolicy>>,
    Path(id): Path<i64>,
    headers: HeaderMap,
    Json(request): Json<CreateGroupRepeat>,
) -> Result<Response, Error> {
    let token = bearer(&headers)?;
    let (result, created) = stored(store, move |db, now| {
        let actor = db.authorize_human_task(id, &token, &policy, HumanAction::Acceptance)?;
        db.create_group_repeat(id, request, now, &actor)
    })
    .await?;
    let status = if created {
        StatusCode::CREATED
    } else {
        StatusCode::OK
    };
    Ok((status, [(header::CACHE_CONTROL, "no-store")], Json(result)).into_response())
}
