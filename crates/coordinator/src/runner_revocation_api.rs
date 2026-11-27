use std::sync::Arc;

use axum::{
    Extension, Json, Router,
    extract::{DefaultBodyLimit, State},
    http::StatusCode,
    middleware,
    routing::post,
};

use crate::{
    SharedStore, authorize, evidence,
    model::Error,
    runner_auth::RunnerPolicy,
    store::runner_auth::{CredentialRevocation, RevokeCredential},
    stored,
};

pub(crate) fn routes(token: Arc<str>, policy: Arc<RunnerPolicy>) -> Router<SharedStore> {
    Router::new()
        .route("/v1/runner-auth/credentials/revoke", post(revoke))
        .route_layer(middleware::from_fn_with_state(token, authorize))
        .layer(Extension(policy))
        .layer(DefaultBodyLimit::max(4 * 1024))
}

async fn revoke(
    State(store): State<SharedStore>,
    Extension(policy): Extension<Arc<RunnerPolicy>>,
    Json(request): Json<RevokeCredential>,
) -> Result<(StatusCode, Json<CredentialRevocation>), Error> {
    if !evidence::valid_digest(&request.token_sha256) {
        return Err(Error::BadRequest("invalid runner credential digest"));
    }
    let binding = policy
        .credential(&request.token_sha256)
        .ok_or(Error::NotFound)?;
    let (receipt, created) = stored(store, move |db, now| {
        db.revoke_runner_credential(&binding, request, now)
    })
    .await?;
    let status = if created {
        StatusCode::CREATED
    } else {
        StatusCode::OK
    };
    Ok((status, Json(receipt)))
}
