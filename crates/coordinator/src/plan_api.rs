use std::sync::Arc;

use axum::{
    Extension, Json, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde::{Deserialize, Serialize};

use crate::{
    SharedStore,
    human_api::{HumanAction, HumanPolicy, bearer},
    model::{Error, Manifest},
    stored,
};

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ProposalKind {
    LeaderPlan,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ProposalDisposition {
    Ready,
    NeedsClarification,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum WaitReason {
    MissingExpectation,
    ConflictingBasis,
    MissingTarget,
    PolicyDecision,
}

impl WaitReason {
    pub(crate) fn as_str(&self) -> &'static str {
        match self {
            Self::MissingExpectation => "missing_expectation",
            Self::ConflictingBasis => "conflicting_basis",
            Self::MissingTarget => "missing_target",
            Self::PolicyDecision => "policy_decision",
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ProposalDocument {
    // Deserialization enforces the single permitted document kind.
    #[serde(rename = "kind")]
    pub(crate) _kind: ProposalKind,
    pub(crate) disposition: ProposalDisposition,
    pub(crate) question: Option<String>,
    pub(crate) wait_reason: Option<WaitReason>,
    #[serde(default)]
    pub(crate) items: Vec<DraftItem>,
    #[serde(rename = "planner_receipt")]
    pub(crate) _planner_receipt: Option<serde_json::Value>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DraftItem {
    pub(crate) key: String,
    pub(crate) objective: String,
    pub(crate) expectation: String,
    pub(crate) manifest: Manifest,
    pub(crate) wait_reason: Option<WaitReason>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Propose {
    pub(crate) leader_attempt_id: i64,
    pub(crate) proposal_digest: String,
    pub(crate) expected_version: i64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Approve {
    pub(crate) leader_attempt_id: i64,
    pub(crate) proposal_digest: String,
    pub(crate) expected_version: i64,
    pub(crate) note: String,
    #[serde(default)]
    pub(crate) demand_delivery: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct WaitingRelease {
    pub(crate) expected_plan_version: i64,
    pub(crate) basis_reference: String,
    pub(crate) release: crate::model::Release,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Clarify {
    pub(crate) expected_version: i64,
    pub(crate) reply_key: String,
    pub(crate) decision: ClarificationDecision,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum ClarificationDecision {
    ProvideBasis {
        basis_reference: String,
        note: String,
    },
    Decline {
        note: String,
    },
}

impl ClarificationDecision {
    pub(crate) fn kind(&self) -> &'static str {
        match self {
            Self::ProvideBasis { .. } => "provide_basis",
            Self::Decline { .. } => "decline",
        }
    }

    pub(crate) fn note(&self) -> &str {
        match self {
            Self::ProvideBasis { note, .. } | Self::Decline { note } => note,
        }
    }

    pub(crate) fn basis_reference(&self) -> Option<&str> {
        match self {
            Self::ProvideBasis {
                basis_reference, ..
            } => Some(basis_reference),
            Self::Decline { .. } => None,
        }
    }
}

#[derive(Serialize)]
pub(crate) struct PlanClarification {
    pub(crate) kind: String,
    pub(crate) note: String,
    pub(crate) created_at: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) reply_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) resolver_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) basis_reference: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PlanQuery {
    version: Option<i64>,
}

#[derive(Serialize)]
pub(crate) struct PlanItem {
    pub(crate) key: String,
    pub(crate) objective: String,
    pub(crate) expectation: String,
    pub(crate) manifest: Manifest,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) wait_reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) worker_task_id: Option<i64>,
}

#[derive(Serialize)]
pub(crate) struct Plan {
    pub(crate) task_id: i64,
    pub(crate) project_id: String,
    pub(crate) version: i64,
    pub(crate) leader_task_id: i64,
    pub(crate) leader_attempt_id: i64,
    pub(crate) proposal_digest: String,
    pub(crate) status: String,
    pub(crate) items: Vec<PlanItem>,
    pub(crate) created_at: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) question: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) wait_reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) clarification_state: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) clarification: Option<PlanClarification>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) approved_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) approval_note: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) followup_leader_task_id: Option<i64>,
}

pub(crate) fn routes() -> Router<SharedStore> {
    Router::new()
        .route("/v1/tasks/{id}/plan", get(read_plan))
        .route("/v1/tasks/{id}/plan/proposals", post(propose))
        .route("/v1/tasks/{id}/plan/approval", post(approve))
        .route("/v1/tasks/{id}/plan/clarifications", post(clarify))
}

async fn read_plan(
    State(store): State<SharedStore>,
    Extension(policy): Extension<Arc<HumanPolicy>>,
    Path(task): Path<i64>,
    headers: HeaderMap,
    Query(query): Query<PlanQuery>,
) -> Result<Response, Error> {
    let bearer = bearer(&headers)?;
    let plan = stored(store, move |db, _| {
        db.authorize_human_task(task, &bearer, &policy, HumanAction::Plan)?;
        db.plan(task, query.version)
    })
    .await?;
    Ok(Json(plan).into_response())
}

async fn propose(
    State(store): State<SharedStore>,
    Extension(policy): Extension<Arc<HumanPolicy>>,
    Path(task): Path<i64>,
    headers: HeaderMap,
    Json(request): Json<Propose>,
) -> Result<Response, Error> {
    let bearer = bearer(&headers)?;
    let (plan, created) = stored(store, move |db, now| {
        let actor = db.authorize_human_task(task, &bearer, &policy, HumanAction::Plan)?;
        db.propose_plan(task, request, now, &actor)
    })
    .await?;
    let status = if created {
        StatusCode::CREATED
    } else {
        StatusCode::OK
    };
    Ok((status, Json(plan)).into_response())
}

async fn approve(
    State(store): State<SharedStore>,
    Extension(policy): Extension<Arc<HumanPolicy>>,
    Path(task): Path<i64>,
    headers: HeaderMap,
    Json(request): Json<Approve>,
) -> Result<Response, Error> {
    let bearer = bearer(&headers)?;
    let plan = stored(store, move |db, now| {
        let actor = db.authorize_human_task(task, &bearer, &policy, HumanAction::Plan)?;
        db.approve_plan(task, request, now, &actor)
    })
    .await?;
    Ok(Json(plan).into_response())
}

async fn clarify(
    State(store): State<SharedStore>,
    Extension(policy): Extension<Arc<HumanPolicy>>,
    Path(task): Path<i64>,
    headers: HeaderMap,
    Json(request): Json<Clarify>,
) -> Result<Response, Error> {
    let bearer = bearer(&headers)?;
    let (plan, created) = stored(store, move |db, now| {
        let actor = db.authorize_human_task(task, &bearer, &policy, HumanAction::Plan)?;
        db.clarify_plan(task, request, now, &actor)
    })
    .await?;
    let status = if created {
        StatusCode::CREATED
    } else {
        StatusCode::OK
    };
    Ok((status, Json(plan)).into_response())
}
