use std::sync::Arc;

use axum::{
    Extension, Json, Router,
    extract::{Path, State},
    http::{HeaderMap, header},
    response::{Html, IntoResponse},
    routing::get,
};

use crate::{
    SharedStore,
    human_api::{HumanAction, HumanActor, HumanPolicy, bearer},
    model::Error,
    store::{Store, workbench::Workbench},
    stored,
};

pub(crate) fn routes() -> Router<SharedStore> {
    Router::new()
        .route("/workbench", get(page))
        .route("/v1/workbench/tasks/{id}", get(task))
        .route(
            "/v1/workbench/tasks/{id}/attempts/{attempt}/evidence/{digest}",
            get(evidence),
        )
}

async fn page() -> impl IntoResponse {
    (
        [
            (header::CACHE_CONTROL, "no-store"),
            (header::REFERRER_POLICY, "no-referrer"),
            (
                header::CONTENT_SECURITY_POLICY,
                "default-src 'none'; connect-src 'self'; style-src 'unsafe-inline'; script-src 'unsafe-inline'; form-action 'self'; base-uri 'none'; frame-ancestors 'none'",
            ),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        Html(include_str!("../../../examples/workbench/index.html")),
    )
}

async fn task(
    State(store): State<SharedStore>,
    Extension(policy): Extension<Arc<HumanPolicy>>,
    Path(id): Path<i64>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, Error> {
    let bearer = bearer(&headers)?;
    let view: Workbench = stored(store, move |db, now| {
        let actor = authorized_actor(db, id, &bearer, &policy)?;
        db.workbench(id, &actor, now)
    })
    .await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(view)))
}

async fn evidence(
    State(store): State<SharedStore>,
    Extension(policy): Extension<Arc<HumanPolicy>>,
    Path((id, attempt, digest)): Path<(i64, i64, String)>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, Error> {
    let bearer = bearer(&headers)?;
    let contents = stored(store, move |db, _| {
        authorized_actor(db, id, &bearer, &policy)?;
        db.workbench_evidence(id, attempt, &digest)
    })
    .await?;
    Ok((
        [
            (header::CACHE_CONTROL, "no-store"),
            (header::CONTENT_TYPE, "application/json; charset=utf-8"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (header::REFERRER_POLICY, "no-referrer"),
        ],
        contents,
    ))
}

fn authorized_actor(
    db: &Store,
    task: i64,
    token: &str,
    policy: &HumanPolicy,
) -> Result<HumanActor, Error> {
    let actor = db.authorize_human_task(task, token, policy, HumanAction::AuditRead)?;
    if actor.is_fixture() {
        return Err(Error::Forbidden(
            "workbench requires an enrolled project credential",
        ));
    }
    Ok(actor)
}
