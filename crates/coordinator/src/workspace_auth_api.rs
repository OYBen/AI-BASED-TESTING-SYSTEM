use std::sync::Arc;

use axum::{
    Extension, Json, Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode, header},
    middleware,
    response::IntoResponse,
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::json;

use crate::{
    SharedStore, authorize, evidence,
    human_api::{HumanPolicy, bearer},
    model::Error,
    store::{
        conversation_records::{Capture, CapturedIntake, SendReport, SourceChange},
        workspace_auth::{Configure, ConfirmAction, DingTalkCaller, RevokeDelegation},
        workspace_scope::WorkspaceIntake,
    },
    stored,
};

pub(crate) fn routes(admin_token: Option<Arc<str>>) -> Router<SharedStore> {
    let Some(admin_token) = admin_token else {
        return Router::new();
    };
    let configuration = Router::new()
        .route("/v1/workspace-auth/local-enrollment", post(configure))
        .route(
            "/v1/workspace-auth/conversation-sources",
            post(conversation_source),
        )
        .route(
            "/v1/workspace-auth/role-migration/shadow",
            post(shadow_roles),
        )
        .route(
            "/v1/workspace-auth/role-migration/switch",
            post(switch_roles),
        )
        .route_layer(middleware::from_fn_with_state(admin_token, authorize));
    Router::new()
        .merge(configuration)
        .route(
            "/v1/mcp/role-delegations/connect",
            post(connect_role_delegation),
        )
        .route(
            "/v1/mcp/role-delegations/apply",
            post(apply_role_delegation),
        )
        .route("/v1/workbench/workspace-tasks/{id}", get(workbench_task))
        .route(
            "/v1/workbench/workspace-tasks/{id}/attempts/{attempt}/evidence/{digest}",
            get(workbench_evidence),
        )
        .route("/v1/mcp/delegations/{id}/revoke", post(revoke_delegation))
        .route(
            "/v1/mcp/delegations/{id}/restrict-to-query",
            post(restrict_delegation),
        )
        .route(
            "/v1/workbench/mcp-confirmations/{id}/confirm",
            post(confirm_action),
        )
        .route("/v1/workspace-dingtalk/intake", post(dingtalk_intake))
        .route(
            "/v1/workspace-dingtalk/master-intake",
            post(dingtalk_master_intake),
        )
        .route(
            "/v1/workspace-dingtalk/master-intake/check",
            post(dingtalk_master_intake_check),
        )
        .route(
            "/v1/workspace-dingtalk/master-intake/answer",
            post(dingtalk_master_answer),
        )
        .route(
            "/v1/workspace-dingtalk/master-notifications",
            post(master_notifications),
        )
        .route(
            "/v1/workspace-dingtalk/master-notifications/{id}/claim",
            post(claim_master_notification),
        )
        .route(
            "/v1/workspace-dingtalk/master-notifications/{id}/report",
            post(report_master_notification),
        )
        .route(
            "/v1/workspace-dingtalk/master-notifications/{id}/authorize-send",
            post(authorize_master_notification),
        )
        .route(
            "/v1/workspace-dingtalk/replies/{id}/claim",
            post(claim_conversation_reply),
        )
        .route(
            "/v1/workspace-dingtalk/replies/{id}/report",
            post(report_conversation_reply),
        )
}

async fn master_notifications(
    State(store): State<SharedStore>,
    headers: HeaderMap,
    Json(caller): Json<DingTalkCaller>,
) -> Result<impl IntoResponse, Error> {
    if !cfg!(test) {
        return Err(Error::NotFound);
    }
    let token = bearer(&headers)?;
    let results = stored(store, move |db, now| {
        let identity = db.authenticate_dingtalk_workspace(&token, &caller, now)?;
        db.list_master_notifications(&caller, &identity, now)
    })
    .await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(results)))
}

async fn claim_master_notification(
    State(store): State<SharedStore>,
    Path(id): Path<i64>,
    headers: HeaderMap,
    Json(caller): Json<DingTalkCaller>,
) -> Result<impl IntoResponse, Error> {
    if !cfg!(test) {
        return Err(Error::NotFound);
    }
    let token = bearer(&headers)?;
    let result = stored(store, move |db, now| {
        let identity = db.authenticate_dingtalk_workspace(&token, &caller, now)?;
        db.claim_master_notification(&caller, &identity, id, now)
    })
    .await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(result)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MasterTransport {
    caller: DingTalkCaller,
    report: crate::store::master_notifications::Transport,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SendAuthorization {
    caller: DingTalkCaller,
    generation: i64,
    body_sha256: Option<String>,
}

async fn authorize_master_notification(
    State(store): State<SharedStore>,
    Path(id): Path<i64>,
    headers: HeaderMap,
    Json(input): Json<SendAuthorization>,
) -> Result<StatusCode, Error> {
    if !cfg!(test) {
        return Err(Error::NotFound);
    }
    let token = bearer(&headers)?;
    stored(store, move |db, now| {
        let identity = db.authenticate_dingtalk_workspace(&token, &input.caller, now)?;
        db.authorize_master_notification(
            &input.caller,
            &identity,
            id,
            input.generation,
            input.body_sha256.as_deref(),
            now,
        )
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}
async fn report_master_notification(
    State(store): State<SharedStore>,
    Path(id): Path<i64>,
    headers: HeaderMap,
    Json(input): Json<MasterTransport>,
) -> Result<StatusCode, Error> {
    if !cfg!(test) {
        return Err(Error::NotFound);
    }
    let token = bearer(&headers)?;
    stored(store, move |db, now| {
        let identity = db.authenticate_dingtalk_workspace(&token, &input.caller, now)?;
        db.report_master_notification(&input.caller, &identity, id, input.report, now)
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn conversation_source(
    State(store): State<SharedStore>,
    Json(input): Json<SourceChange>,
) -> Result<impl IntoResponse, Error> {
    let result = stored(store, move |db, now| {
        db.configure_conversation_source(input, now)
    })
    .await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(result)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReplyReport {
    caller: DingTalkCaller,
    report: SendReport,
}

async fn claim_conversation_reply(
    State(store): State<SharedStore>,
    Path(id): Path<i64>,
    headers: HeaderMap,
    Json(caller): Json<DingTalkCaller>,
) -> Result<impl IntoResponse, Error> {
    if !cfg!(test) {
        return Err(Error::NotFound);
    }
    let token = bearer(&headers)?;
    let result = stored(store, move |db, now| {
        let identity = db.authenticate_dingtalk_workspace(&token, &caller, now)?;
        db.claim_conversation_reply(&caller, &identity, id, now)
    })
    .await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(result)))
}

async fn report_conversation_reply(
    State(store): State<SharedStore>,
    Path(id): Path<i64>,
    headers: HeaderMap,
    Json(input): Json<ReplyReport>,
) -> Result<StatusCode, Error> {
    if !cfg!(test) {
        return Err(Error::NotFound);
    }
    let token = bearer(&headers)?;
    stored(store, move |db, now| {
        let identity = db.authenticate_dingtalk_workspace(&token, &input.caller, now)?;
        db.report_conversation_reply(&input.caller, &identity, id, input.report, now)
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn apply_role_delegation(
    State(store): State<SharedStore>,
    headers: HeaderMap,
    Json(input): Json<crate::store::workspace_delegation::ClientApplication>,
) -> Result<impl IntoResponse, Error> {
    let token = bearer(&headers)?;
    let value = stored(store, move |db, now| {
        db.submit_client_application(&token, input, now)
    })
    .await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(value)))
}

async fn connect_role_delegation(
    State(store): State<SharedStore>,
    headers: HeaderMap,
    Json(input): Json<crate::store::workspace_delegation::ConnectionRequest>,
) -> Result<impl IntoResponse, Error> {
    let token = bearer(&headers)?;
    let value = stored(store, move |db, now| {
        db.connect_role_delegation(&token, input, now)
    })
    .await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(value)))
}

async fn shadow_roles(State(store): State<SharedStore>) -> Result<Json<serde_json::Value>, Error> {
    stored(store, |db, now| db.inspect_workspace_role_migration(now))
        .await
        .map(Json)
}

async fn switch_roles(State(store): State<SharedStore>) -> Result<Json<serde_json::Value>, Error> {
    stored(store, |db, now| db.switch_role_access(now))
        .await
        .map(Json)
}

async fn configure(
    State(store): State<SharedStore>,
    Extension(policy): Extension<Arc<HumanPolicy>>,
    Json(input): Json<Configure>,
) -> Result<StatusCode, Error> {
    stored(store, move |db, now| {
        db.configure_workspace_auth(input, &policy, now)
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn revoke_delegation(
    State(store): State<SharedStore>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(input): Json<RevokeDelegation>,
) -> Result<impl IntoResponse, Error> {
    let token = bearer(&headers)?;
    let version = stored(store, move |db, now| {
        db.revoke_workspace_delegation(&token, &id, input, now)
    })
    .await?;
    Ok((
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({"status":"revoked","version":version})),
    ))
}

async fn restrict_delegation(
    State(store): State<SharedStore>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(input): Json<RevokeDelegation>,
) -> Result<impl IntoResponse, Error> {
    let token = bearer(&headers)?;
    let version = stored(store, move |db, now| {
        db.restrict_workspace_delegation(&token, &id, input, now)
    })
    .await?;
    Ok((
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({"status":"active","version":version})),
    ))
}

async fn confirm_action(
    State(store): State<SharedStore>,
    Path(id): Path<i64>,
    headers: HeaderMap,
    Json(input): Json<ConfirmAction>,
) -> Result<StatusCode, Error> {
    let token = bearer(&headers)?;
    stored(store, move |db, now| {
        db.confirm_workspace_mcp_action(&token, id, input, now)
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn workbench_task(
    State(store): State<SharedStore>,
    Path(id): Path<i64>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, Error> {
    let token = bearer(&headers)?;
    let view = stored(store, move |db, _| {
        let principal_id = db.authenticate_workspace(&token)?;
        let task =
            db.workbench_task_view(&principal_id, id, db.workbench_platform_reader(&token)?)?;
        let version = if task["attribution_pending"] == true {
            None
        } else {
            Some(db.workspace_task_business_version(id)?)
        };
        Ok(json!({"principal_id": principal_id, "task": task, "business_version": version}))
    })
    .await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(view)))
}

async fn workbench_evidence(
    State(store): State<SharedStore>,
    Path((id, attempt, digest)): Path<(i64, i64, String)>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, Error> {
    let token = bearer(&headers)?;
    let contents = stored(store, move |db, now| {
        let principal = db.authenticate_workspace(&token)?;
        db.workspace_workbench_evidence(&principal, id, attempt, &digest, now)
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

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DingTalkIntake {
    caller: DingTalkCaller,
    message_id: String,
    objective: String,
    capture: Option<Capture>,
}

async fn dingtalk_intake(
    State(store): State<SharedStore>,
    headers: HeaderMap,
    Json(input): Json<DingTalkIntake>,
) -> Result<impl IntoResponse, Error> {
    let require_master = match headers.get("x-specus-required-intake-mode") {
        None => false,
        Some(value) if value == "master" => true,
        Some(_) => return Err(Error::BadRequest("unsupported requested intake mode")),
    };
    dingtalk_intake_mode(store, headers, input, require_master).await
}

async fn dingtalk_master_intake(
    State(store): State<SharedStore>,
    headers: HeaderMap,
    Json(input): Json<DingTalkIntake>,
) -> Result<impl IntoResponse, Error> {
    dingtalk_intake_mode(store, headers, input, true).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MasterIntakeAnswer {
    caller: DingTalkCaller,
    message_id: String,
    notification_id: i64,
    answer: String,
    capture: Option<Capture>,
}

async fn dingtalk_master_answer(
    State(store): State<SharedStore>,
    headers: HeaderMap,
    Json(input): Json<MasterIntakeAnswer>,
) -> Result<impl IntoResponse, Error> {
    if !cfg!(test) {
        return Err(Error::NotFound);
    }
    let token = bearer(&headers)?;
    let (answer, inserted) = stored(store, move |db, now| {
        let identity = db.authenticate_dingtalk_workspace(&token, &input.caller, now)?;
        db.answer_master_intake(
            &input.caller,
            &identity,
            input.notification_id,
            &input.message_id,
            &input.answer,
            input.capture.as_ref(),
            now,
        )
    })
    .await?;
    Ok((
        if inserted {
            StatusCode::ACCEPTED
        } else {
            StatusCode::OK
        },
        [(header::CACHE_CONTROL, "no-store")],
        Json(answer),
    ))
}

async fn dingtalk_master_intake_check(
    State(store): State<SharedStore>,
    headers: HeaderMap,
    Json(caller): Json<DingTalkCaller>,
) -> Result<impl IntoResponse, Error> {
    if !cfg!(test) {
        return Err(Error::NotFound);
    }
    let token = bearer(&headers)?;
    let allowed = stored(store, move |db, now| {
        let identity = db.authenticate_dingtalk_workspace(&token, &caller, now)?;
        Ok(db.master_intake_ready(&caller, &identity, now))
    })
    .await?;
    if !allowed {
        return Err(Error::Conflict(
            "Master intake is not enabled for this source",
        ));
    }
    Ok((
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({"mode":"master","contract_version":1})),
    ))
}

async fn dingtalk_intake_mode(
    store: SharedStore,
    headers: HeaderMap,
    input: DingTalkIntake,
    require_master: bool,
) -> Result<impl IntoResponse, Error> {
    if !cfg!(test) {
        return Err(Error::NotFound);
    }
    let token = bearer(&headers)?;
    if input.message_id.is_empty()
        || input.message_id.len() > 256
        || input
            .message_id
            .chars()
            .any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(Error::BadRequest("invalid DingTalk message ID"));
    }
    use crate::store::master_intake::{Ingress, acknowledgement};
    let (task, response_status) = stored(store, move |db, now| {
        let identity = db.authenticate_dingtalk_workspace(&token, &input.caller, now)?;
        let capture = input
            .capture
            .as_ref()
            .map(|item| (item.body.as_str(), item.sent_at));
        match db.master_ingress(
            &input.caller,
            &identity,
            &input.message_id,
            &input.objective,
            capture,
            require_master || identity.managed_segment.is_some(),
            now,
        )? {
            Ingress::Legacy => {}
            Ingress::AlreadyRecorded => {
                return Ok((json!({"status":"already_recorded"}), StatusCode::OK));
            }
            Ingress::Master {
                key,
                state,
                created,
            } => {
                return Ok((
                    acknowledgement(key, state),
                    if created {
                        StatusCode::ACCEPTED
                    } else {
                        StatusCode::OK
                    },
                ));
            }
        }
        let external = serde_json::to_vec(&[&input.caller.conversation_id, &input.message_id])?;
        let request = WorkspaceIntake {
            workspace_id: identity.workspace_id.clone(),
            project_id: identity.project_id.clone(),
            external_id: evidence::digest(&external),
            objective: input.objective,
            role_id: None,
        };
        let result = match input.capture {
            Some(capture) => db.intake_with_conversation(
                &input.caller,
                &identity,
                &input.message_id,
                request,
                capture,
                now,
            ),
            None => db
                .superseded_conversation_replay(&input.caller, &identity, &input.message_id)
                .and_then(|superseded| {
                    if superseded {
                        return Ok(CapturedIntake::AlreadyRecorded);
                    }
                    db.intake_workspace(
                        &identity.principal_id,
                        &identity.source_instance,
                        request,
                        now,
                    )
                    .map(|(task, created)| CapturedIntake::Accepted {
                        task,
                        created,
                        reply_message_id: None,
                    })
                }),
        };
        match result {
            Ok(CapturedIntake::AlreadyRecorded) => {
                Ok((json!({"status":"already_recorded"}), StatusCode::OK))
            }
            Ok(CapturedIntake::Accepted {
                task,
                created,
                reply_message_id,
            }) => {
                db.record_dingtalk_intake(&input.caller, &identity, true, now)?;
                let mut task = serde_json::to_value(task)?;
                if let Some(reply_id) = reply_message_id {
                    task["conversation_reply_id"] = json!(reply_id);
                }
                Ok((
                    task,
                    if created {
                        StatusCode::CREATED
                    } else {
                        StatusCode::OK
                    },
                ))
            }
            Err(error) => {
                db.record_dingtalk_intake(&input.caller, &identity, false, now)?;
                Err(error)
            }
        }
    })
    .await?;
    Ok((
        response_status,
        [(header::CACHE_CONTROL, "no-store")],
        Json(task),
    ))
}
