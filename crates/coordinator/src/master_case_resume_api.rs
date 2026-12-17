use std::sync::Arc;

use crate::{
    SharedStore,
    human_api::{HumanPolicy, bearer},
    model::Error,
    store::{
        master_case_resume::Change, master_notifications::CaseDelivery,
        workbench_accounts::INTERNAL_SESSION_PREFIX, workspace_auth::DingTalkCaller,
    },
    stored,
};
use axum::{
    Extension, Json, Router,
    extract::State,
    http::{HeaderMap, StatusCode, header},
    response::IntoResponse,
    routing::post,
};
use serde::Deserialize;

pub(crate) fn workbench_routes() -> Router<SharedStore> {
    Router::new().route("/v1/workbench/master-case-resume", post(change))
}

pub(crate) fn bridge_routes() -> Router<SharedStore> {
    Router::new().route("/v1/workspace-dingtalk/master-case-delivery", post(deliver))
}

async fn change(
    State(store): State<SharedStore>,
    Extension(policy): Extension<Arc<HumanPolicy>>,
    headers: HeaderMap,
    Json(change): Json<Change>,
) -> Result<impl IntoResponse, Error> {
    let token = bearer(&headers)?;
    let receipt = stored(store, move |db, now| {
        let secret = token
            .strip_prefix(INTERNAL_SESSION_PREFIX)
            .ok_or(Error::Unauthorized)?;
        let actor = db.workbench_identity(secret, now)?;
        if actor.password_change_required {
            return Err(Error::Forbidden(
                "change password before administering case",
            ));
        }
        db.change_master_case_resume(&actor, &policy, change, now)
    })
    .await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(receipt)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    caller: DingTalkCaller,
    action: CaseDelivery,
}

async fn deliver(
    State(store): State<SharedStore>,
    headers: HeaderMap,
    Json(request): Json<Envelope>,
) -> Result<impl IntoResponse, Error> {
    let token = bearer(&headers)?;
    let empty = matches!(
        &request.action,
        CaseDelivery::Authorize { .. } | CaseDelivery::Report { .. }
    );
    let receipt = stored(store, move |db, now| {
        db.closed_case_delivery(&token, &request.caller, request.action, now)
    })
    .await?;
    let headers = [(header::CACHE_CONTROL, "no-store")];
    Ok(if empty {
        (StatusCode::NO_CONTENT, headers).into_response()
    } else {
        (headers, Json(receipt)).into_response()
    })
}
