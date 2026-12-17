use axum::{
    Json, Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
};

use crate::{
    SharedStore,
    human_api::bearer,
    inspector::{AppServerBinding, CommandReceiptInput, ObservationReport, RegisterNode},
    model::{Error, Fence, StopReceipt},
    store::shared_codex_turn::{SharedTurnBinding, SharedTurnStop},
    stored,
};

pub(crate) fn routes() -> Router<SharedStore> {
    Router::new()
        .route("/v1/execution-nodes/component-status",post(component_status))
        .route("/v1/execution-nodes/startup-preview",get(startup_preview))
        .route("/v1/enrolled-inspector/register", post(register))
        .route("/v1/enrolled-inspector/commands", get(commands))
        .route("/v1/enrolled-inspector/readiness", post(readiness))
        .route("/v1/enrolled-inspector/master-planning/{id}/admit", post(admit_planning))
        .route("/v1/enrolled-inspector/master-planning/exits",post(normal_exit))
        .route("/v1/enrolled-inspector/master-planning/stops",get(planning_stops))
        .route("/v1/enrolled-inspector/master-planning/stops/{id}/receipt",post(planning_exit))
        .route("/v1/enrolled-inspector/attempts/{id}/admit", post(admit))
        .route("/v1/enrolled-inspector/observations", post(observation))
        .route(
            "/v1/enrolled-inspector/attempts/{id}/binding",
            post(binding),
        )
        .route(
            "/v1/enrolled-inspector/attempts/{id}/stop-confirmed",
            post(stopped),
        )
        .route(
            "/v1/enrolled-inspector/attempts/{id}/shared-codex-binding",
            post(shared_binding),
        )
        .route(
            "/v1/enrolled-inspector/commands/{id}/receipt",
            post(receipt),
        )
}

async fn register(State(store): State<SharedStore>, headers: HeaderMap) -> Result<Response, Error> {
    let token = bearer(&headers)?;
    let (registration, created) = stored(store, move |db, now| {
        let identity = db.enrolled_inspector(&token)?;
        db.register_inspector(
            RegisterNode {
                runner_id: identity.runner_id,
                inspector_id: identity.inspector_id,
            },
            now,
        )
    })
    .await?;
    Ok((
        if created {
            StatusCode::CREATED
        } else {
            StatusCode::OK
        },
        Json(registration),
    )
        .into_response())
}

async fn commands(State(store): State<SharedStore>, headers: HeaderMap) -> Result<Response, Error> {
    let token = bearer(&headers)?;
    let result = stored(store, move |db, _| {
        let identity = db.enrolled_inspector(&token)?;
        db.enrolled_inspector_commands(&identity)
    })
    .await?;
    Ok(Json(result).into_response())
}

async fn observation(
    State(store): State<SharedStore>,
    headers: HeaderMap,
    Json(report): Json<ObservationReport>,
) -> Result<StatusCode, Error> {
    let token = bearer(&headers)?;
    stored(store, move |db, now| {
        let identity = db.enrolled_inspector(&token)?;
        match report {
            ObservationReport::Sample(report) => {
                let reference = &report.identity;
                db.require_enrolled_inspector_attempt(
                    &identity,
                    reference.attempt_id,
                    &reference.inspector_id,
                    &reference.fence.runner_id,
                    reference.fence.generation,
                )?;
                db.inspector_observation(report, now)
            }
            ObservationReport::Gap(report) => {
                db.require_enrolled_inspector_attempt(
                    &identity,
                    report.attempt_id,
                    &report.inspector_id,
                    &report.fence.runner_id,
                    report.fence.generation,
                )?;
                db.record_inspector_gap(report, now)
            }
        }
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn binding(
    State(store): State<SharedStore>,
    Path(id): Path<i64>,
    headers: HeaderMap,
    Json(report): Json<AppServerBinding>,
) -> Result<StatusCode, Error> {
    let token = bearer(&headers)?;
    stored(store, move |db, now| {
        let identity = db.enrolled_inspector(&token)?;
        db.require_enrolled_inspector_attempt(
            &identity,
            id,
            &report.inspector_id,
            &report.fence.runner_id,
            report.fence.generation,
        )?;
        db.bind_inspector_app_server(id, report, now)
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn stopped(
    State(store): State<SharedStore>,
    Path(id): Path<i64>,
    headers: HeaderMap,
    Json(mut payload): Json<serde_json::Value>,
) -> Result<StatusCode, Error> {
    let token = bearer(&headers)?;
    let kind = payload.as_object_mut().ok_or(Error::BadRequest("invalid stop receipt"))?.remove("kind");
    if let Some(kind) = kind {
        if kind != "codex_turn_terminated_v1" {
            return Err(Error::BadRequest("unsupported stop evidence kind"));
        }
        let report: SharedTurnStop =
            serde_json::from_value(payload).map_err(|_| Error::BadRequest("invalid shared terminal receipt"))?;
        stored(store, move |db, now| {
            let identity = db.enrolled_inspector(&token)?;
            let binding = &report.binding;
            db.require_enrolled_inspector_attempt(
                &identity, id, &binding.inspector_id, &binding.fence.runner_id, binding.fence.generation,
            )?;
            db.confirm_shared_codex_stop(id, report, now)
        }).await?;
        return Ok(StatusCode::NO_CONTENT);
    }
    let report: StopReceipt =
        serde_json::from_value(payload).map_err(|_| Error::BadRequest("invalid process stop receipt"))?;
    stored(store, move |db, now| {
        let identity = db.enrolled_inspector(&token)?;
        db.require_enrolled_inspector_attempt(
            &identity,
            id,
            &report.inspector_id,
            &report.fence.runner_id,
            report.fence.generation,
        )?;
        db.stopped(id, report, now)
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn shared_binding(
    State(store): State<SharedStore>,
    Path(id): Path<i64>,
    headers: HeaderMap,
    Json(report): Json<SharedTurnBinding>,
) -> Result<StatusCode, Error> {
    let token = bearer(&headers)?;
    stored(store, move |db, now| {
        let identity = db.enrolled_inspector(&token)?;
        db.require_enrolled_inspector_attempt(
            &identity, id, &report.inspector_id, &report.fence.runner_id, report.fence.generation,
        )?;
        db.bind_shared_codex_turn(id, report, now)
    }).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn receipt(
    State(store): State<SharedStore>,
    Path(id): Path<i64>,
    headers: HeaderMap,
    Json(report): Json<CommandReceiptInput>,
) -> Result<StatusCode, Error> {
    let token = bearer(&headers)?;
    stored(store, move |db, now| {
        let identity = db.enrolled_inspector(&token)?;
        let reference = &report.report.identity;
        db.require_enrolled_inspector_attempt(
            &identity,
            reference.attempt_id,
            &reference.inspector_id,
            &reference.fence.runner_id,
            reference.fence.generation,
        )?;
        db.receive_inspector_receipt(id, report, now)
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn readiness(
    release:Option<axum::Extension<Option<std::sync::Arc<crate::execution_node_release::ExecutionNodeRelease>>>>,
    State(store): State<SharedStore>,
    headers: HeaderMap,
) -> Result<StatusCode, Error> {
    let token = bearer(&headers)?;
    stored(store, move |db, now| {
        db.record_enrolled_production_readiness(&token, now)?;
        if let Some(r)=release.and_then(|v|v.0).filter(|r|headers.get("x-specus-team").is_some_and(|v|v=="116") && r.matches_pair(&headers)){
            db.promote_validated_node(&token,now,r.production_supported(),r.planner_supported())?;
        }
        Ok(())
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn admit(
    State(store): State<SharedStore>,
    Path(id): Path<i64>,
    headers: HeaderMap,
    Json(fence): Json<Fence>,
) -> Result<StatusCode, Error> {
    let token = bearer(&headers)?;
    stored(store, move |db, now| {
        db.admit_enrolled_attempt(&token, id, &fence, now)
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn admit_planning(State(store):State<SharedStore>,Path(work):Path<i64>,headers:HeaderMap,
    Json(input):Json<crate::store::master_case_planning::Admission>,
)->Result<StatusCode,Error>{
    let token=bearer(&headers)?;
    stored(store,move|db,now|db.admit_case_planner(&token,work,input,now)).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn planning_stops(State(store):State<SharedStore>,headers:HeaderMap)
    ->Result<Json<Vec<serde_json::Value>>,Error>
{
    let token=bearer(&headers)?;
    stored(store,move|db,now|{
        let who=db.enrolled_inspector(&token)?;
        db.master_stops_for_inspector(&who.inspector_id,now,true)
    }).await.map(Json)
}

async fn planning_exit(State(store):State<SharedStore>,Path(id):Path<i64>,headers:HeaderMap,
    Json(input):Json<crate::store::master_planning_reconciliation::ExitReceipt>,
)->Result<StatusCode,Error>{
    let token=bearer(&headers)?;
    stored(store,move|db,now|{
        let who=db.enrolled_inspector(&token)?;
        db.planning_exit_for_inspector(id,input,now,Some(&who))
    }).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn normal_exit(State(store):State<SharedStore>,headers:HeaderMap,
    Json(input):Json<crate::store::master_case_planning::NormalExit>)->Result<StatusCode,Error>{
    let token=bearer(&headers)?;
    stored(store,move|db,now|db.normal_exit(&token,input,now)).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn component_status(State(store):State<SharedStore>,headers:HeaderMap,Json(body):Json<serde_json::Value>)->Result<Json<serde_json::Value>,Error>{
    let token=bearer(&headers)?;
    stored(store,move|db,now|db.supervise_node(&token,body,now)).await.map(Json)
}
async fn startup_preview(State(store):State<SharedStore>,headers:HeaderMap)->Result<Json<serde_json::Value>,Error>{
    let token=bearer(&headers)?;
    stored(store,move|db,now|db.startup_preview(&token,now)).await.map(Json)
}
