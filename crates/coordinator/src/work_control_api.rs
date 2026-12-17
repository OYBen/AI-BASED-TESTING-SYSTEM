use std::sync::Arc;

use axum::{
    Extension, Json, Router,
    extract::{Path, State},
    http::HeaderMap,
    routing::get,
};
use serde::{Deserialize, Serialize};

use crate::{
    SharedStore,
    human_api::{self, HumanAction, HumanPolicy},
    model::Error,
    stored,
};

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Decision {
    pub(crate) request_key: String,
    pub(crate) expected_version: i64,
    pub(crate) attempt_id: i64,
    pub(crate) generation: i64,
    pub(crate) action: Action,
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Action {
    Pause {
        reason: String,
    },
    TakeOver {
        reason: String,
    },
    HandBack {
        reconciliation_reference: String,
        recovery: Recovery,
    },
}

#[derive(Clone, Copy, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ControlDutyAction {
    Pause,
    TakeOver,
    HandBack,
}

impl ControlDutyAction {
    pub(crate) fn action_key(self) -> &'static str {
        match self {
            Self::Pause => "workspace.control.pause",
            Self::TakeOver => "workspace.control.take_over",
            Self::HandBack => "workspace.control.hand_back",
        }
    }

    pub(crate) fn target_mode(self) -> &'static str {
        match self {
            Self::Pause => "paused",
            Self::TakeOver => "manual",
            Self::HandBack => "automation",
        }
    }
}

impl Action {
    pub(crate) fn duty_action(&self) -> ControlDutyAction {
        match self {
            Self::Pause { .. } => ControlDutyAction::Pause,
            Self::TakeOver { .. } => ControlDutyAction::TakeOver,
            Self::HandBack { .. } => ControlDutyAction::HandBack,
        }
    }
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Recovery {
    RestartFromFrozenManifest { checkpoint_digest: Option<String> },
}

#[derive(Serialize)]
pub(crate) struct Current {
    pub(crate) task_id: i64,
    pub(crate) project_id: String,
    pub(crate) task_status: String,
    pub(crate) version: i64,
    pub(crate) state: String,
    pub(crate) attempt: Option<AttemptSnapshot>,
    pub(crate) decided_by: Option<String>,
    pub(crate) recovery_blockers: Vec<&'static str>,
    pub(crate) recovery_mode: &'static str,
}

#[derive(Serialize)]
pub(crate) struct AttemptSnapshot {
    pub(crate) attempt_id: i64,
    pub(crate) generation: i64,
    pub(crate) runner_id: String,
    pub(crate) status: String,
    pub(crate) lease_expires_at: i64,
    pub(crate) checkpoint_digest: Option<String>,
}

pub(crate) fn routes() -> Router<SharedStore> {
    Router::new().route("/v1/tasks/{id}/execution-control", get(status).post(decide))
}

async fn status(
    State(store): State<SharedStore>,
    Extension(policy): Extension<Arc<HumanPolicy>>,
    Path(id): Path<i64>,
    headers: HeaderMap,
) -> Result<Json<Current>, Error> {
    let bearer = human_api::bearer(&headers)?;
    stored(store, move |db, _| {
        db.authorize_human_task(id, &bearer, &policy, HumanAction::AuditRead)?;
        db.execution_control(id)
    })
    .await
    .map(Json)
}

async fn decide(
    State(store): State<SharedStore>,
    Extension(policy): Extension<Arc<HumanPolicy>>,
    Path(id): Path<i64>,
    headers: HeaderMap,
    Json(decision): Json<Decision>,
) -> Result<Json<Current>, Error> {
    let bearer = human_api::bearer(&headers)?;
    stored(store, move |db, now| {
        let actor = db.authorize_human_task(id, &bearer, &policy, HumanAction::Control)?;
        db.decide_execution_control(id, &decision, now, &actor)
    })
    .await
    .map(Json)
}
