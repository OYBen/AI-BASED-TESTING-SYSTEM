use std::{collections::HashSet, sync::Arc};

use axum::{
    Extension, Json, Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode, header},
    middleware,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde::{Deserialize, Serialize};

use crate::{SharedStore, authorize, evidence::digest, model::Error, stored};

pub(crate) use crate::store::human::HumanActor;

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum HumanRole {
    Leader,
    Reviewer,
    Acceptor,
}

impl HumanRole {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Leader => "leader",
            Self::Reviewer => "reviewer",
            Self::Acceptor => "acceptor",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum HumanAction {
    Release,
    Plan,
    Review,
    Acceptance,
    ReviewRead,
    AuditRead,
    Control,
}

impl HumanAction {
    pub(crate) fn allows(self, role: &str) -> bool {
        match self {
            Self::Release | Self::Plan | Self::Control => role == "leader",
            Self::Review => role == "reviewer",
            Self::Acceptance => role == "acceptor",
            Self::ReviewRead => matches!(role, "reviewer" | "acceptor"),
            Self::AuditRead => matches!(role, "leader" | "reviewer" | "acceptor"),
        }
    }
}

pub(crate) struct HumanPolicy {
    pub(crate) project_required: bool,
    release_token: Arc<str>,
    plan_token: Option<Arc<str>>,
    review_token: Option<Arc<str>>,
    acceptance_token: Option<Arc<str>>,
    pub(crate) reserved_digests: HashSet<String>,
}

impl HumanPolicy {
    pub(crate) fn new(
        project_required: bool,
        release_token: Arc<str>,
        plan_token: Option<Arc<str>>,
        review_token: Option<Arc<str>>,
        acceptance_token: Option<Arc<str>>,
        service_tokens: &[Option<&Arc<str>>],
    ) -> Self {
        Self {
            project_required,
            release_token,
            plan_token,
            review_token,
            acceptance_token,
            reserved_digests: service_tokens
                .iter()
                .flatten()
                .map(|token| digest(token.as_bytes()))
                .collect(),
        }
    }

    pub(crate) fn fixture_actor(
        &self,
        input: &str,
        action: HumanAction,
    ) -> Option<(&'static str, HumanRole)> {
        let options = [
            (
                HumanAction::Release,
                Some(&self.release_token),
                "fixture-release",
                HumanRole::Leader,
            ),
            (
                HumanAction::Plan,
                self.plan_token.as_ref(),
                "fixture-plan",
                HumanRole::Leader,
            ),
            (
                HumanAction::Review,
                self.review_token.as_ref(),
                "fixture-review",
                HumanRole::Reviewer,
            ),
            (
                HumanAction::Acceptance,
                self.acceptance_token.as_ref(),
                "fixture-acceptance",
                HumanRole::Acceptor,
            ),
        ];
        options
            .into_iter()
            .find_map(|(purpose, token, actor, role)| {
                let fits = match (action, purpose) {
                    (HumanAction::AuditRead, _) => true,
                    (HumanAction::ReviewRead, HumanAction::Review | HumanAction::Acceptance) => {
                        true
                    }
                    (HumanAction::Control, HumanAction::Release) => true,
                    _ => action == purpose,
                };
                (fits && token.is_some_and(|token| crate::same_token(input, token)))
                    .then_some((actor, role))
            })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RegisterCredential {
    pub(crate) actor_id: String,
    pub(crate) role: HumanRole,
    pub(crate) token_sha256: String,
}

#[derive(Serialize)]
pub(crate) struct Credential {
    pub(crate) id: i64,
    pub(crate) project_id: String,
    pub(crate) actor_id: String,
    pub(crate) role: String,
    pub(crate) issued_at: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) revoked_at: Option<i64>,
}

#[derive(Serialize)]
pub(crate) struct AuditEntry {
    pub(crate) event_id: i64,
    pub(crate) task_id: i64,
    pub(crate) event_task_id: i64,
    pub(crate) attempt_id: Option<i64>,
    pub(crate) project_id: String,
    pub(crate) actor_id: String,
    pub(crate) role: String,
    pub(crate) credential_id: Option<i64>,
    pub(crate) auth_mode: String,
    pub(crate) action: String,
    pub(crate) at: i64,
}

pub(crate) fn bearer(headers: &HeaderMap) -> Result<String, Error> {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .filter(|value| {
            !value.is_empty()
                && value.len() <= 512
                && value.bytes().all(|byte| byte.is_ascii_graphic())
        })
        .map(str::to_owned)
        .ok_or(Error::Unauthorized)
}

pub(crate) fn routes(admin_token: Option<Arc<str>>) -> Router<SharedStore> {
    let mut routes = Router::new().route("/v1/tasks/{id}/human-audit", get(read_audit));
    if let Some(token) = admin_token {
        routes = routes.merge(
            Router::new()
                .route(
                    "/v1/human-auth/projects/{project}/credentials",
                    post(register),
                )
                .route(
                    "/v1/human-auth/projects/{project}/credentials/{id}/revoke",
                    post(revoke),
                )
                .route_layer(middleware::from_fn_with_state(token, authorize)),
        );
    }
    routes
}

async fn register(
    State(store): State<SharedStore>,
    Extension(policy): Extension<Arc<HumanPolicy>>,
    Path(project): Path<String>,
    Json(request): Json<RegisterCredential>,
) -> Result<Response, Error> {
    let (credential, created) = stored(store, move |db, now| {
        db.register_human_credential(project, request, &policy, now)
    })
    .await?;
    let status = if created {
        StatusCode::CREATED
    } else {
        StatusCode::OK
    };
    Ok((status, Json(credential)).into_response())
}

async fn revoke(
    State(store): State<SharedStore>,
    Path((project, id)): Path<(String, i64)>,
) -> Result<Json<Credential>, Error> {
    let credential = stored(store, move |db, now| {
        db.revoke_human_credential(&project, id, now)
    })
    .await?;
    Ok(Json(credential))
}

async fn read_audit(
    State(store): State<SharedStore>,
    Extension(policy): Extension<Arc<HumanPolicy>>,
    Path(id): Path<i64>,
    headers: HeaderMap,
) -> Result<Json<Vec<AuditEntry>>, Error> {
    let bearer = bearer(&headers)?;
    let entries = stored(store, move |db, _| {
        db.authorize_human_task(id, &bearer, &policy, HumanAction::AuditRead)?;
        db.human_audit(id)
    })
    .await?;
    Ok(Json(entries))
}

#[cfg(test)]
mod tests {
    use std::{
        path::{Path, PathBuf},
        sync::Mutex,
    };

    use axum::{
        body::{Body, to_bytes},
        http::Request,
    };
    use serde_json::{Value, json};
    use tower::ServiceExt;

    use super::*;

    const LEADER: &str = "local-project-leader-fixture-only-01";
    const REVIEWER: &str = "local-project-review-fixture-only-02";

    async fn call(
        app: &Router,
        method: &str,
        path: &str,
        credential: &str,
        body: Value,
    ) -> (u16, Value) {
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header("Authorization", format!("Bearer {credential}"))
            .header("Content-Type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let response = app.clone().oneshot(request).await.unwrap();
        let status = response.status().as_u16();
        let bytes = to_bytes(response.into_body(), 64 * 1024).await.unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    #[tokio::test]
    async fn human_provisioning_and_release_routes_enforce_project_and_role() {
        let store = crate::store::Store::open(Path::new(":memory:"), PathBuf::new()).unwrap();
        let intake = Arc::<str>::from("local-intake-fixture");
        let runner = Arc::<str>::from("local-runner-fixture");
        let admin = Arc::<str>::from("local-admin-fixture");
        let policy = Arc::new(HumanPolicy::new(
            false,
            intake.clone(),
            None,
            None,
            None,
            &[Some(&intake), Some(&runner), Some(&admin)],
        ));
        let app = crate::router(
            Arc::new(Mutex::new(store)),
            intake,
            Arc::new(
                crate::runner_auth::RunnerPolicy::parse_config(true, None, None, Some(runner), &[])
                    .unwrap(),
            ),
            None,
            None,
            None,
            None,
            None,
            policy,
            Some(admin),
            None,
        );
        let new = |project| json!({"project_id":project,"source":"smoke","external_id":project,"objective":"Synthetic case"});
        let task_a = call(&app, "POST", "/v1/tasks", "local-intake-fixture", new("A"))
            .await
            .1;
        let task_b = call(&app, "POST", "/v1/tasks", "local-intake-fixture", new("B"))
            .await
            .1;
        let a = task_a["id"].as_i64().unwrap();
        let b = task_b["id"].as_i64().unwrap();
        let register = "/v1/human-auth/projects/A/credentials";
        let leader =
            json!({"actor_id":"alice","role":"leader","token_sha256":digest(LEADER.as_bytes())});
        assert_eq!(
            call(
                &app,
                "POST",
                register,
                "local-intake-fixture",
                leader.clone()
            )
            .await
            .0,
            401
        );
        let (status, created) = call(&app, "POST", register, "local-admin-fixture", leader).await;
        assert_eq!(status, 201);
        assert!(created.get("token_sha256").is_none());
        assert_eq!(
            call(
                &app,
                "POST",
                register,
                "local-admin-fixture",
                json!({
                    "actor_id":"bob","role":"reviewer","token_sha256":digest(REVIEWER.as_bytes()),
                })
            )
            .await
            .0,
            201
        );

        let release = json!({"expectation":"Observe only the synthetic fixture", "manifest":{"digest":digest(b"[]"),"assets":[]}});
        let release_a = format!("/v1/tasks/{a}/release");
        let release_b = format!("/v1/tasks/{b}/release");
        assert_eq!(
            call(
                &app,
                "POST",
                &release_a,
                "local-intake-fixture",
                release.clone()
            )
            .await
            .0,
            403
        );
        assert_eq!(
            call(&app, "POST", &release_a, REVIEWER, release.clone())
                .await
                .0,
            403
        );
        assert_eq!(
            call(
                &app,
                "POST",
                &release_a,
                "local-runner-fixture",
                release.clone()
            )
            .await
            .0,
            401
        );
        assert_eq!(
            call(&app, "POST", &release_b, LEADER, release.clone())
                .await
                .0,
            404
        );
        assert_eq!(
            call(
                &app,
                "POST",
                &release_b,
                "local-intake-fixture",
                release.clone()
            )
            .await
            .0,
            200
        );
        assert_eq!(
            call(&app, "POST", &release_a, LEADER, release.clone())
                .await
                .0,
            200
        );
        assert_eq!(
            call(&app, "POST", &release_a, LEADER, release.clone())
                .await
                .0,
            200
        );
        let audit_a = format!("/v1/tasks/{a}/human-audit");
        let entries = call(&app, "GET", &audit_a, LEADER, Value::Null).await.1;
        assert_eq!(entries.as_array().unwrap().len(), 1);
        assert_eq!(entries[0]["actor_id"], "alice");
        assert_eq!(entries[0]["auth_mode"], "project");
        let revoke = format!("{register}/{}/revoke", created["id"]);
        assert_eq!(
            call(&app, "POST", &revoke, "local-admin-fixture", Value::Null)
                .await
                .0,
            200
        );
        assert_eq!(
            call(&app, "POST", &release_a, LEADER, release.clone())
                .await
                .0,
            401
        );
        assert_eq!(
            call(&app, "POST", &release_a, "local-intake-fixture", release)
                .await
                .0,
            403
        );
        assert_eq!(
            call(&app, "GET", &audit_a, REVIEWER, Value::Null).await.1,
            entries
        );
    }
}
