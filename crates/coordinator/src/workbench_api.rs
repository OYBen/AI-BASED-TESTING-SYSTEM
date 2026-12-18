use std::{borrow::Cow, path::PathBuf, sync::Arc};

use axum::{
    Extension, Json, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, header},
    response::{Html, IntoResponse},
    routing::{get, post},
};
use serde::Deserialize;

use crate::{
    SharedStore,
    execution_node_release::ExecutionNodeRelease,
    human_api::{HumanAction, HumanActor, HumanPolicy, bearer},
    model::Error,
    store::{
        Store,
        execution_nodes::NodeChange,
        master_attribution::{AttributionChange, PilotSourceBinding, SourceSnapshot},
        master_routes::RouteChange,
        runtime_assist::{
            CreateAssistInput, CreateIdentityInput, ProjectBindingInput, ResolveAssistInput,
            UpdateIdentityInput,
        },
        workbench::Workbench,
        workbench_accounts::{AccountIdentity, INTERNAL_SESSION_PREFIX},
        workbench_publication::{PublicationQuery, PublicationState},
        workbench_scopes::{RecordQuery, ScopeChange},
        workspace_roles::RoleChange,
        workspace_duties::{TaskContent,IssueDuty,RevokeDuty,ManualArtifact},
        workspace_duty_appointments::EvidenceAppointmentChange,
        workspace_business_duties::BusinessDutyChange,
        workspace_project_duties::ProjectDutyChange,
        workspace_duty_authority_sources::SourceRevocation,
        workspace_memberships::{MembershipChange,MembershipDecision,MembershipSwitch,FutureMigrationApproval},
        workspace_delegation::{ClientRegistration,DelegationRequest,DelegationChange,EvidencePolicy},
    },
    stored, stored_read,
};

#[derive(Clone)]
struct WorkspaceEnabled(bool);
#[derive(Clone)]
struct EngineeringMode(bool);
#[derive(Clone, Default)]
pub(crate) struct WorkbenchAssetDir(pub(crate) Option<Arc<PathBuf>>);

fn load_workbench_asset(
    dir: &WorkbenchAssetDir,
    filename: &'static str,
    fallback: &'static str,
) -> (Cow<'static, str>, bool) {
    if let Some(base) = &dir.0 {
        let candidate = base.join(filename);
        if let Ok(content) = std::fs::read_to_string(&candidate) {
            return (Cow::Owned(content), true);
        }
    }
    (Cow::Borrowed(fallback), false)
}

fn resolve_python_bin() -> PathBuf {
    if let Some(configured) = std::env::var_os("COORDINATOR_PYTHON_BIN")
        && !configured.is_empty()
    {
        return PathBuf::from(configured);
    }
    PathBuf::from("python")
}

pub(crate) fn routes(workspace_enabled: bool, engineering_mode: bool) -> Router<SharedStore> {
    Router::new()
        .route("/workbench", get(page))
        .route("/workbench/platform.js", get(platform_script))
        .route("/v1/workbench/master-dingtalk-route", post(master_route_change))
        .route("/v1/workbench/master-pilot-sender", post(master_pilot_sender_change))
        .route("/workbench/platform.css", get(platform_style))
        .route("/workbench/tabler-1.7.4.min.css", get(tabler_style))
        .route(
            "/workbench/brand/specus-evidence-hero.png",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "image/png")],
                    &include_bytes!("../../../examples/workbench/brand/specus-evidence-hero.png")[..],
                )
            }),
        )
        .route(
            "/workbench/brand/specus-auth-workstation.webp",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "image/webp")],
                    &include_bytes!("../../../examples/workbench/brand/specus-auth-workstation.webp")[..],
                )
            }),
        )
        .route(
            "/workbench/brand/specus-arches-v1.ico",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "image/x-icon")],
                    &include_bytes!("../../../examples/workbench/brand/specus-arches-v1.ico")[..],
                )
            }),
        )
        .route(
            "/workbench/brand/specus-wordmark.svg",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "image/svg+xml")],
                    include_str!("../../../examples/workbench/brand/specus-wordmark.svg"),
                )
            }),
        )
        .route(
            "/workbench/brand/specus-symbol.svg",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "image/svg+xml")],
                    include_str!("../../../examples/workbench/brand/specus-symbol.svg"),
                )
            }),
        )
        .route("/v1/workbench/overview", get(overview))
        .route("/v1/workbench/workspaces/{space}/service-integrations/dingtalk",
            get(dingtalk_integration_status).put(dingtalk_integration_save))
        .route("/v1/workbench/workspaces/{space}/service-integrations/dingtalk/credentials/reveal",post(dingtalk_reveal_credential))
        .route("/v1/workbench/workspaces/{space}/service-integrations/dingtalk/operations",
            post(dingtalk_integration_operation))
        .route("/v1/workspace-dingtalk/managed/connection", post(dingtalk_managed_driver_state))
        .route("/v1/workspace-dingtalk/managed/messages", post(dingtalk_managed_driver_receive))
        .route("/v1/workspace-dingtalk/managed/generic-reply", post(dingtalk_generic_reply))
        .route("/v1/workspace-dingtalk/managed/bot-reply", post(dingtalk_bot_reply))
        .route("/v1/workspace-dingtalk/managed/case-card-authorize", post(dingtalk_case_card_authorize))
        .route("/v1/workspace-dingtalk/managed/case-card-action", post(dingtalk_case_card_action))
        .route("/v1/workspace-dingtalk/managed/pending-routes",post(dingtalk_pending_routes))
        .route("/v1/workspace-dingtalk/managed/completion",post(dingtalk_completion))
        .route("/v1/workspace-dingtalk/managed/assist-notify",post(dingtalk_assist_notify))
        .route("/v1/workspace-dingtalk/managed/case-reply",post(dingtalk_case_reply))
        .route("/v1/workspace-dingtalk/managed-fixture/connection", post(dingtalk_driver_state))
        .route("/v1/workspace-dingtalk/managed-fixture/messages", post(dingtalk_driver_receive))
        .route("/v1/workbench/runtime-authorization/rules/preview",post(runtime_rule_preview))
        .route("/v1/workbench/runtime-authorization/rules",get(runtime_rules).post(runtime_rule_publish))
        .route("/v1/workbench/runtime-authorization/rules/{id}",get(runtime_rule_detail))
        .route("/v1/workbench/runtime-authorization/capabilities",get(runtime_capabilities))
        .route("/v1/workbench/runtime-authorization/catalog",get(runtime_catalog))
        .route("/v1/workbench/runtime-authorization/requests",get(runtime_requests))
        .route("/v1/workbench/runtime-authorization/requests/{id}",get(runtime_request_detail))
        .route("/v1/workbench/runtime-authorization/requests/{id}/decision",post(runtime_fixture_decision))
        .route("/v1/workbench/runtime-authorization/rules/{id}/withdraw",post(runtime_rule_withdraw))
        .route("/v1/workbench/knowledge-sources/verify-git",post(knowledge_verify_git))
        .route("/v1/workbench/knowledge-sources",get(knowledge_directory).post(knowledge_source_write))
        .route("/v1/workbench/knowledge/categories",post(knowledge_category_write))
        .route("/v1/workbench/knowledge-inheritance",get(knowledge_inheritance).post(knowledge_inheritance_write))
        .route("/v1/workbench/runner-knowledge",get(runner_knowledge))
        .route("/v1/workbench/projects/{space}/{project}/board",get(project_board))
        .route("/v1/workbench/projects/{space}/{project}/execution-nodes",
            get(project_execution_nodes).put(change_project_execution_nodes))
        .route("/v1/workbench/projects/{space}/{project}/agents",get(project_agents))
        .route("/v1/workbench/projects/{space}/{project}/agent-log",get(project_agent_log))
        .route("/v1/workbench/tasks/{id}/delegation",get(task_delegation))
        .route("/v1/workbench/workspaces/{space}/delegations",get(space_delegation))
        .route("/v1/workbench/workspaces/{space}/checklist",get(checklist_get).post(checklist_post))
        .route("/v1/workbench/workspaces/{space}/evolution/insights",get(insights).post(insights))
        .route("/v1/workbench/workspaces/{space}/evolution/walks",get(walks).post(walks))
        .route("/v1/workbench/workspaces/{space}/evolution",get(evolution).post(evolution))
        .route("/v1/workbench/workspaces/{space}/role-guides",get(role_guides).post(role_guides))
        .route("/v1/workbench/workspaces/{space}/agent-observations", get(agent_observations))
        .route("/v1/workbench/workspaces/{space}/agent-observations/{event}/{mode}", post(observation_experiment))
        .route("/v1/workbench/workspaces/{space}/agent-tasks/{task}",get(direct_agents))
        .route("/v1/workbench/workspaces/{space}/agent-tasks/{task}/log",get(direct_agent_log))
        .route("/v1/workbench/conversation-messages",get(conversation_messages))
        .route("/v1/workbench/summary", get(workspace_summary))
        .route("/v1/workbench/execution-nodes", get(execution_nodes).post(change_execution_node))
        .route("/v1/workbench/execution-node-release", get(execution_node_manifest))
        .route("/v1/workbench/execution-node-release/download", get(download_execution_node))
        .route("/v1/workbench/access", get(role_access).post(change_role_access))
        .route("/v1/workbench/workspace-tasks/{id}/content",get(task_content).post(task_content_change))
        .route("/v1/workbench/workspace-tasks/{id}/publication-state", get(workspace_publication_state))
        .route("/v1/workbench/workspace-tasks/{id}/manual-artifacts",
            get(task_manual_artifacts).post(submit_task_manual_artifact))
        .route("/v1/workbench/workspace-tasks/{id}/evidence-duties",get(task_evidence_duties).post(task_issue_evidence_duty))
        .route("/v1/workbench/workspace-tasks/{id}/evidence-duties/revoke",post(task_revoke_evidence_duty))
        .route("/v1/workbench/workspace-tasks/{id}/evidence-appointments",
            get(task_evidence_appointments).post(task_evidence_appointment_change))
        .route("/v1/workbench/workspace-tasks/{id}/business-duties",
            get(task_business_duties).post(task_business_duty_change))
        .route("/v1/workbench/workspaces/{space}/projects/{project}/project-duties",
            get(project_duties).post(project_duty_change))
        .route("/v1/workbench/workspaces/{space}/test-identities",
            get(workspace_test_identities).post(create_workspace_test_identity))
        .route("/v1/workbench/workspaces/{space}/test-identities/{id}",
            post(update_workspace_test_identity))
        .route("/v1/workbench/workspaces/{space}/projects/{project}/test-identities",
            get(project_test_identities).post(update_project_test_identity))
        .route("/v1/workbench/runtime-assists",
            get(runtime_assists).post(open_runtime_assist))
        .route("/v1/workbench/runtime-assists/{id}/resolve",
            post(resolve_runtime_assist))
        .route("/v1/workbench/runtime-assists/{id}/interrupt",
            post(interrupt_runtime_assist))
        .route("/v1/workbench/workspace-tasks/{id}/reconcile-offline-exit",
            post(reconcile_offline_exit))
        .route("/v1/workbench/workspaces/{space}/external-inspector/alerts",
            get(external_inspector_alerts))
        .route("/v1/workbench/scoped-duty-sources/{source}/revoke",post(revoke_duty_source))
        .route("/v1/workbench/memberships",get(membership_directory).post(membership_change))
        .route("/v1/workbench/master-planning/{id}/release",get(master_release_preview).post(master_plan_release))
        .route("/v1/workbench/memberships/preview",post(membership_preview))
        .route("/v1/workbench/membership-migration",get(membership_migration))
        .route("/v1/workbench/membership-migration/decisions",post(membership_approve))
        .route("/v1/workbench/membership-migration/future-approvals",post(future_migration_approval))
        .route("/v1/workbench/membership-migration/business-approvals",post(future_migration_approval))
        .route("/v1/workbench/membership-migration/switch",post(membership_switch))
        .route("/v1/workbench/mcp-clients", get(mcp_clients).post(register_mcp_client))
        .route("/v1/workbench/mcp-clients/{id}/disable", post(disable_mcp_client))
        .route("/v1/workbench/mcp-clients/{id}/enable", post(enable_mcp_client))
        .route("/v1/workbench/mcp-evidence-policy", post(set_mcp_evidence_policy))
        .route("/v1/workbench/mcp-delegations", post(create_role_delegation))
        .route("/v1/workbench/mcp-delegations/{id}/changes", post(change_role_delegation))
        .route(
            "/v1/workbench/scope-admin",
            get(scope_admin).post(change_scope_admin),
        )
        .route(
            "/v1/workbench/master-attribution/{intake_key}/{ordinal}",
            get(master_attribution).post(change_master_attribution),
        )
        .route("/v1/workbench/master-attributions",get(master_attributions))
        .route("/v1/workbench/master-cases",get(master_cases))
        .route("/v1/workbench/master-cases/{id}",get(master_case).post(change_master_case))
        .route("/v1/workbench/master-cases/{id}/handoff",post(handoff_master_case))
        .route("/v1/workbench/master-cases/{id}/delivery",post(change_delivery))
        .route("/v1/workbench/master-tasks/{task}/questions",get(master_questions))
        .route("/v1/workbench/master-tasks/{task}/questions/{id}",get(master_question).post(master_question_decision))
        .route("/v1/workbench/master-tasks/{task}/questions/{id}/followups",post(master_question_followup))
        .route(
            "/v1/workbench/master-attribution-sources",
            post(seed_master_attribution_source),
        )
        .route(
            "/v1/workbench/master-pilot-source-binding",
            post(bind_master_pilot_source),
        )
        .route("/v1/workbench/records/{surface}", get(scope_records))
        .route(
            "/v1/workbench/workspace-tasks/{id}/control",
            post(scope_control),
        )
        .route(
            "/v1/workbench/workspace-tasks/{id}/lifecycle-control",
            get(workspace_task_lifecycle).post(change_workspace_task_lifecycle),
        )
        .route(
            "/v1/workbench/scoped-deliveries/{id}/retry",
            post(scope_delivery_retry),
        )
        .route_layer(Extension(WorkspaceEnabled(workspace_enabled)))
        .route_layer(Extension(EngineeringMode(engineering_mode)))
        .route("/v1/workbench/tasks/{id}", get(task))
        .route(
            "/v1/workbench/tasks/{id}/attempts/{attempt}/evidence/{digest}",
            get(evidence),
        )
}

#[derive(Deserialize)]
struct MembershipQuery { workspace_id:Option<String> }

#[derive(Deserialize)]
struct RuntimeAssistQuery {
    workspace_id: Option<String>,
    task_id: Option<i64>,
}

async fn workspace_test_identities(
    State(store): State<SharedStore>,
    headers: HeaderMap,
    Path(space): Path<String>,
) -> Result<impl IntoResponse, Error> {
    let token = bearer(&headers)?;
    let res = stored_read(store, move |db, now| {
        let ident = account(db, &token, now)?;
        db.authorize_runtime_assist_scope(&ident, &space, false)?;
        db.list_workspace_test_identities(&space)
    })
    .await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(res)))
}

async fn create_workspace_test_identity(
    State(store): State<SharedStore>,
    headers: HeaderMap,
    Path(space): Path<String>,
    Json(input): Json<CreateIdentityInput>,
) -> Result<impl IntoResponse, Error> {
    let token = bearer(&headers)?;
    let res = stored(store, move |db, now| {
        let ident = account(db, &token, now)?;
        db.authorize_runtime_assist_scope(&ident, &space, true)?;
        db.create_workspace_test_identity(&space, &ident.principal_id, input, now)
    })
    .await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(res)))
}

async fn update_workspace_test_identity(
    State(store): State<SharedStore>,
    headers: HeaderMap,
    Path((space, id)): Path<(String, String)>,
    Json(input): Json<UpdateIdentityInput>,
) -> Result<impl IntoResponse, Error> {
    let token = bearer(&headers)?;
    let res = stored(store, move |db, now| {
        let ident = account(db, &token, now)?;
        db.authorize_runtime_assist_scope(&ident, &space, true)?;
        db.update_workspace_test_identity(&space, &id, &ident.principal_id, input, now)
    })
    .await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(res)))
}

async fn project_test_identities(
    State(store): State<SharedStore>,
    headers: HeaderMap,
    Path((space, project)): Path<(String, String)>,
) -> Result<impl IntoResponse, Error> {
    let token = bearer(&headers)?;
    let res = stored_read(store, move |db, now| {
        let ident = account(db, &token, now)?;
        db.authorize_runtime_assist_scope(&ident, &space, false)?;
        db.list_project_test_identities(&space, &project)
    })
    .await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(res)))
}

async fn update_project_test_identity(
    State(store): State<SharedStore>,
    headers: HeaderMap,
    Path((space, project)): Path<(String, String)>,
    Json(input): Json<ProjectBindingInput>,
) -> Result<impl IntoResponse, Error> {
    let token = bearer(&headers)?;
    let res = stored(store, move |db, now| {
        let ident = account(db, &token, now)?;
        db.authorize_runtime_assist_scope(&ident, &space, true)?;
        db.update_project_test_identity(&space, &project, &ident.principal_id, input, now)
    })
    .await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(res)))
}

async fn runtime_assists(
    State(store): State<SharedStore>,
    headers: HeaderMap,
    Query(query): Query<RuntimeAssistQuery>,
) -> Result<impl IntoResponse, Error> {
    let token = bearer(&headers)?;
    let res = stored_read(store, move |db, now| {
        let ident = account(db, &token, now)?;
        if let Some(ws) = query.workspace_id.as_deref() {
            db.authorize_runtime_assist_scope(&ident, ws, false)?;
        } else if let Some(tid) = query.task_id {
            let ws = db.task_workspace_id(tid)?;
            db.authorize_runtime_assist_scope(&ident, &ws, false)?;
        } else if !ident.superadministrator {
            return Err(Error::BadRequest("workspace_id or task_id required"));
        }
        if let Some(tid) = query.task_id {
            let _ = db.backfill_interrupted_login_assist(tid, &ident.principal_id, now);
        }
        let items = db.list_runtime_assists(query.workspace_id.as_deref(), query.task_id)?;
        Ok(serde_json::json!({"items": items}))
    })
    .await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(res)))
}

async fn open_runtime_assist(
    State(store): State<SharedStore>,
    headers: HeaderMap,
    Json(input): Json<CreateAssistInput>,
) -> Result<impl IntoResponse, Error> {
    let token = bearer(&headers)?;
    let res = stored(store, move |db, now| {
        let ident = account(db, &token, now)?;
        let ws = db.task_workspace_id(input.task_id)?;
        db.authorize_runtime_assist_scope(&ident, &ws, false)?;
        db.open_or_merge_runtime_assist(&ident.principal_id, input, now)
    })
    .await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(res)))
}

async fn resolve_runtime_assist(
    State(store): State<SharedStore>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(input): Json<ResolveAssistInput>,
) -> Result<impl IntoResponse, Error> {
    let token = bearer(&headers)?;
    let res = stored(store, move |db, now| {
        let ident = account(db, &token, now)?;
        let ws = db.assist_workspace_id(&id)?;
        db.authorize_runtime_assist_scope(&ident, &ws, false)?;
        db.resolve_runtime_assist(&id, &ident.principal_id, input, now)
    })
    .await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(res)))
}

#[derive(Deserialize)]
struct InterruptAssistInput {
    #[serde(default)]
    reason: String,
}

async fn interrupt_runtime_assist(
    State(store): State<SharedStore>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(input): Json<InterruptAssistInput>,
) -> Result<impl IntoResponse, Error> {
    let token = bearer(&headers)?;
    let res = stored(store, move |db, now| {
        let ident = account(db, &token, now)?;
        let ws = db.assist_workspace_id(&id)?;
        db.authorize_runtime_assist_scope(&ident, &ws, false)?;
        let reason = if input.reason.trim().is_empty() {
            "协作会话已标记中断，等待冷恢复"
        } else {
            input.reason.trim()
        };
        db.mark_runtime_assist_interrupted(&id, &ident.principal_id, reason, now)
    })
    .await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(res)))
}

async fn reconcile_offline_exit(
    State(store): State<SharedStore>,
    headers: HeaderMap,
    Path(id): Path<i64>,
    Json(input): Json<crate::store::external_inspector::ReconcileOfflineExitInput>,
) -> Result<impl IntoResponse, Error> {
    let token = bearer(&headers)?;
    let res = stored(store, move |db, now| {
        let ident = account(db, &token, now)?;
        let ws = db.task_workspace_id(id)?;
        db.authorize_runtime_assist_scope(&ident, &ws, true)?;
        db.reconcile_offline_exit(id, &ident.principal_id, "workbench", input, now)
    })
    .await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(res)))
}

#[derive(Deserialize)]
struct ExternalInspectorAlertQuery {
    task_id: Option<i64>,
}

async fn external_inspector_alerts(
    State(store): State<SharedStore>,
    headers: HeaderMap,
    Path(space): Path<String>,
    Query(query): Query<ExternalInspectorAlertQuery>,
) -> Result<impl IntoResponse, Error> {
    let token = bearer(&headers)?;
    let res = stored_read(store, move |db, now| {
        let ident = account(db, &token, now)?;
        db.authorize_runtime_assist_scope(&ident, &space, false)?;
        let items = db.list_external_inspector_alerts(&space, query.task_id)?;
        Ok(serde_json::json!({"items": items}))
    })
    .await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(res)))
}

async fn membership_directory(State(store):State<SharedStore>,headers:HeaderMap,Query(query):Query<MembershipQuery>)
 -> Result<Json<serde_json::Value>,Error> {
    let token=bearer(&headers)?;
    Ok(Json(stored(store,move |db,now| db.workspace_membership_directory(&account(db,&token,now)?,query.workspace_id.as_deref())).await?))
}
async fn membership_preview(State(store):State<SharedStore>,headers:HeaderMap,Json(input):Json<MembershipChange>)
 -> Result<Json<serde_json::Value>,Error> {
    let token=bearer(&headers)?;
    Ok(Json(stored(store,move |db,now| db.preview_membership_change(&account(db,&token,now)?,input,now)).await?))
}
async fn membership_change(State(store):State<SharedStore>,headers:HeaderMap,Json(input):Json<MembershipChange>)
 -> Result<Json<serde_json::Value>,Error> {
    let token=bearer(&headers)?;
    Ok(Json(stored(store,move |db,now| db.workspace_membership_change(&account(db,&token,now)?,input,now)).await?))
}
async fn membership_migration(State(store):State<SharedStore>,headers:HeaderMap)
 -> Result<Json<serde_json::Value>,Error> {
    let token=bearer(&headers)?;
    Ok(Json(stored(store,move |db,now| db.inspect_membership_migration(&account(db,&token,now)?)).await?))
}
async fn membership_approve(State(store):State<SharedStore>,headers:HeaderMap,Json(input):Json<MembershipDecision>)
 -> Result<Json<serde_json::Value>,Error> {
    let token=bearer(&headers)?;
    Ok(Json(stored(store,move |db,now| db.approve_membership_difference(&account(db,&token,now)?,input,now)).await?))
}
async fn future_migration_approval(
    State(store): State<SharedStore>, headers: HeaderMap, Json(input): Json<FutureMigrationApproval>,
) -> Result<Json<serde_json::Value>, Error> {
    let token = bearer(&headers)?;
    Ok(Json(stored(store, move |db, now| {
        let identity = account(db, &token, now)?;
        db.change_future_migration_approval(&identity, input, now)
    }).await?))
}
async fn membership_switch(State(store):State<SharedStore>,headers:HeaderMap,Json(input):Json<MembershipSwitch>)
 -> Result<Json<serde_json::Value>,Error> {
    let token=bearer(&headers)?;
    Ok(Json(stored(store,move |db,now| db.switch_membership_authority(&account(db,&token,now)?,input,now)).await?))
}

async fn task_manual_artifacts(
    State(store): State<SharedStore>, headers: HeaderMap, Path(id): Path<i64>,
) -> Result<Json<serde_json::Value>, Error> {
    let token=bearer(&headers)?;
    Ok(Json(stored(store,move |db,now| db.workspace_manual_artifacts(&account(db,&token,now)?,id)).await?))
}

async fn submit_task_manual_artifact(
    State(store): State<SharedStore>, headers: HeaderMap, Path(id): Path<i64>, Json(input): Json<ManualArtifact>,
) -> Result<Json<serde_json::Value>, Error> {
    let token=bearer(&headers)?;
    Ok(Json(stored(store,move |db,now| db.submit_workspace_manual_artifact(&account(db,&token,now)?,id,input,now)).await?))
}

async fn task_delegation(State(store):State<SharedStore>,headers:HeaderMap,Path(id):Path<i64>)->Result<impl IntoResponse,Error>{
    let token=bearer(&headers)?;
    let result=stored(store,move |db,now|db.delegations(&account(db,&token,now)?,None,Some(id),now)).await?;
    Ok(([(header::CACHE_CONTROL,"no-store")],Json(result)))
}
async fn space_delegation(State(store):State<SharedStore>,headers:HeaderMap,Path(space):Path<String>)->Result<impl IntoResponse,Error>{
    let token=bearer(&headers)?;
    let result=stored(store,move |db,now|db.delegations(&account(db,&token,now)?,Some(&space),None,now)).await?;
    Ok(([(header::CACHE_CONTROL,"no-store")],Json(result)))
}
async fn task_content(State(store):State<SharedStore>,headers:HeaderMap,Path(id):Path<i64>)->Result<Json<serde_json::Value>,Error>{
    let token=bearer(&headers)?;
    Ok(Json(stored(store,move |db,now| db.workspace_task_content(&account(db,&token,now)?,id)).await?))
}
async fn task_content_change(State(store):State<SharedStore>,headers:HeaderMap,Path(id):Path<i64>,Json(change):Json<TaskContent>)
 ->Result<Json<serde_json::Value>,Error>{
    let token=bearer(&headers)?;
    Ok(Json(stored(store,move |db,now| db.change_workspace_task_content(&account(db,&token,now)?,id,change,now)).await?))
}
async fn task_evidence_duties(State(store):State<SharedStore>,headers:HeaderMap,Path(id):Path<i64>)
 ->Result<Json<serde_json::Value>,Error>{
    let token=bearer(&headers)?;
    Ok(Json(stored(store,move |db,now| db.evidence_duty_options(&account(db,&token,now)?,id,now)).await?))
}
async fn task_issue_evidence_duty(State(store):State<SharedStore>,headers:HeaderMap,Path(id):Path<i64>,Json(input):Json<IssueDuty>)
 ->Result<Json<serde_json::Value>,Error>{
    let token=bearer(&headers)?;
    Ok(Json(stored(store,move |db,now| db.issue_evidence_duty(&account(db,&token,now)?,id,input,now)).await?))
}
async fn task_revoke_evidence_duty(State(store):State<SharedStore>,headers:HeaderMap,Path(id):Path<i64>,Json(input):Json<RevokeDuty>)
 ->Result<Json<serde_json::Value>,Error>{
    let token=bearer(&headers)?;
    Ok(Json(stored(store,move |db,now| db.revoke_evidence_duty(&account(db,&token,now)?,id,input,now)).await?))
}

async fn revoke_duty_source(
    State(store):State<SharedStore>, headers:HeaderMap, Path(source):Path<String>, Json(input):Json<SourceRevocation>,
) -> Result<Json<serde_json::Value>,Error> {
    let token=bearer(&headers)?;
    Ok(Json(stored(store,move |db,now| db.revoke_duty_source(&account(db,&token,now)?,&source,input,now)).await?))
}

async fn project_duties(
    State(store):State<SharedStore>, headers:HeaderMap, Path((space,project)):Path<(String,String)>,
) -> Result<Json<serde_json::Value>,Error> {
    let token=bearer(&headers)?;
    Ok(Json(stored(store,move |db,now| db.list_project_duties(&account(db,&token,now)?,&space,&project,now)).await?))
}

async fn project_duty_change(
    State(store):State<SharedStore>, headers:HeaderMap, Path((space,project)):Path<(String,String)>,
    Json(input):Json<ProjectDutyChange>,
) -> Result<Json<serde_json::Value>,Error> {
    let token=bearer(&headers)?;
    Ok(Json(stored(store,move |db,now| db.change_project_duty(&account(db,&token,now)?,&space,&project,input,now)).await?))
}

async fn task_business_duties(
    State(store): State<SharedStore>, headers: HeaderMap, Path(id): Path<i64>,
) -> Result<Json<serde_json::Value>, Error> {
    let token=bearer(&headers)?;
    Ok(Json(stored(store,move |db,now| db.list_business_duties(&account(db,&token,now)?,id,now)).await?))
}

async fn task_business_duty_change(
    State(store): State<SharedStore>, headers: HeaderMap, Path(id): Path<i64>, Json(input): Json<BusinessDutyChange>,
) -> Result<Json<serde_json::Value>, Error> {
    let token=bearer(&headers)?;
    Ok(Json(stored(store,move |db,now| db.change_business_duty(&account(db,&token,now)?,id,input,now)).await?))
}

async fn task_evidence_appointments(
    State(store): State<SharedStore>, headers: HeaderMap, Path(id): Path<i64>,
) -> Result<Json<serde_json::Value>, Error> {
    let token = bearer(&headers)?;
    Ok(Json(stored(store, move |db, now| {
        db.evidence_appointments(&account(db, &token, now)?, id, now)
    }).await?))
}

async fn task_evidence_appointment_change(
    State(store): State<SharedStore>, headers: HeaderMap, Path(id): Path<i64>,
    Json(change): Json<EvidenceAppointmentChange>,
) -> Result<Json<serde_json::Value>, Error> {
    let token = bearer(&headers)?;
    Ok(Json(stored(store, move |db, now| {
        let identity = account(db, &token, now)?;
        db.change_evidence_appointment(&identity, id, change, now)
    }).await?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ExecutionNodeQuery {
    workspace_id: Option<String>,
    project_id: Option<String>,
}

async fn execution_nodes(
    State(store): State<SharedStore>,
    Extension(workspace): Extension<WorkspaceEnabled>,
    Query(query): Query<ExecutionNodeQuery>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, Error> {
    if !workspace.0 {
        return Err(Error::NotFound);
    }
    let token = bearer(&headers)?;
    let result = stored(store, move |db, now| {
        let actor = account(db, &token, now)?;
        db.execution_nodes(&actor, query.workspace_id.as_deref(), query.project_id.as_deref())
    }).await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(result)))
}

async fn change_execution_node(
    State(store): State<SharedStore>,
    Extension(workspace): Extension<WorkspaceEnabled>,
    headers: HeaderMap,
    Extension(release): Extension<Option<Arc<ExecutionNodeRelease>>>,
    Extension(policy): Extension<Arc<HumanPolicy>>,
    Json(input): Json<NodeChange>,
) -> Result<impl IntoResponse, Error> {
    if !workspace.0 {
        return Err(Error::NotFound);
    }
    let token = bearer(&headers)?;
    let result = stored(store, move |db, now| {
        let actor = account(db, &token, now)?;
        if matches!(&input,NodeChange::Issue{capacity:Some(2),..}) && !release.as_ref().is_some_and(|r|r.dual()){
            return Err(Error::BadRequest("package lacks parallel isolation"));
        }
        db.change_execution_node(&actor,input,release.as_ref().map(|r|r.sha256.as_str()),
            release.as_ref().is_some_and(|r|r.production_supported()),
            release.as_ref().is_some_and(|r|r.planner_supported()),&policy,now)
    }).await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(result)))
}

async fn execution_node_release_for_actor(
    store: SharedStore,
    query: ExecutionNodeQuery,
    headers: &HeaderMap,
    release: Option<Arc<ExecutionNodeRelease>>,
) -> Result<Arc<ExecutionNodeRelease>, Error> {
    let token = bearer(headers)?;
    stored(store, move |db, now| {
        let actor = account(db, &token, now)?;
        db.authorize_execution_node_release(&actor, query.workspace_id.as_deref(), query.project_id.as_deref())
    }).await?;
    release.ok_or(Error::NotFound)
}

async fn execution_node_manifest(
    State(store): State<SharedStore>,
    Extension(release): Extension<Option<Arc<ExecutionNodeRelease>>>,
    Extension(workspace): Extension<WorkspaceEnabled>,
    Query(query): Query<ExecutionNodeQuery>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, Error> {
    if !workspace.0 { return Err(Error::NotFound); }
    let release = execution_node_release_for_actor(store, query, &headers, release).await?;
    Ok(([(header::CACHE_CONTROL, "private, no-store")], Json(release.catalog.clone())))
}

async fn download_execution_node(
    State(store): State<SharedStore>,
    Extension(release): Extension<Option<Arc<ExecutionNodeRelease>>>,
    Extension(workspace): Extension<WorkspaceEnabled>,
    Query(query): Query<ExecutionNodeQuery>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, Error> {
    if !workspace.0 { return Err(Error::NotFound); }
    let release = execution_node_release_for_actor(store, query, &headers, release).await?;
    Ok(([
        (header::CACHE_CONTROL, "private, no-store".to_owned()),
        (header::CONTENT_TYPE, "application/zip".to_owned()),
        (header::CONTENT_DISPOSITION, format!("attachment; filename=\"{}\"", release.name)),
    ], release.zip.clone()))
}

async fn master_pilot_sender_change(
    State(store): State<SharedStore>,
    headers: HeaderMap,
    Json(input): Json<crate::store::master_pilot_sender::SenderChange>,
) -> Result<impl IntoResponse, Error> {
    let token=bearer(&headers)?;
    Ok(Json(stored(store,move |db,now|{
        let actor=account(db,&token,now)?;
        db.change_master_pilot_sender(&actor,input,now)
    }).await?))
}

async fn master_route_change(
    State(store): State<SharedStore>,
    Extension(policy): Extension<Arc<HumanPolicy>>,
    headers: HeaderMap,
    Json(input): Json<RouteChange>,
) -> Result<impl IntoResponse, Error> {
    let token=bearer(&headers)?;
    Ok(Json(stored(store,move |db,now|{
        let actor=account(db,&token,now)?;
        db.change_master_route(&actor,&policy,input,now)
    }).await?))
}

async fn platform_script(
    assets: Option<Extension<WorkbenchAssetDir>>,
) -> impl IntoResponse {
    let dir = assets.map(|ext| ext.0).unwrap_or_default();
    let (content, external) = load_workbench_asset(
        &dir,
        "platform.js",
        include_str!("../../../examples/workbench/platform.js"),
    );
    (
        [
            (header::CONTENT_TYPE, "text/javascript; charset=utf-8"),
            (
                header::CACHE_CONTROL,
                if external { "no-store" } else { "no-cache" },
            ),
        ],
        content,
    )
}

async fn tabler_style() -> impl IntoResponse {
    (
        [
            (header::CONTENT_TYPE, "text/css; charset=utf-8"),
            (header::CACHE_CONTROL, "public, max-age=31536000, immutable"),
        ],
        include_str!("../../../examples/workbench/vendor/tabler-1.7.4.min.css"),
    )
}

async fn platform_style(
    assets: Option<Extension<WorkbenchAssetDir>>,
) -> impl IntoResponse {
    let dir = assets.map(|ext| ext.0).unwrap_or_default();
    let (content, external) = load_workbench_asset(
        &dir,
        "platform.css",
        include_str!("../../../examples/workbench/platform.css"),
    );
    (
        [
            (header::CONTENT_TYPE, "text/css; charset=utf-8"),
            (
                header::CACHE_CONTROL,
                if external { "no-store" } else { "no-cache" },
            ),
        ],
        content,
    )
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum TaskCreatedOrder {
    CreatedAsc,
    CreatedDesc,
}

#[derive(Deserialize)]
struct OverviewQuery {
    task_id: Option<i64>,
    after: Option<i64>,
    task_order: Option<TaskCreatedOrder>,
    after_created_at: Option<i64>,
    workspace_id: Option<String>,
    project_id: Option<String>,
    unmapped: Option<bool>,
    q: Option<String>,
    limit: Option<usize>,
}

async fn conversation_messages(State(store):State<SharedStore>,
    Query(query):Query<crate::store::conversation_records::MessageQuery>,headers:HeaderMap)
    -> Result<impl IntoResponse,Error> {
    let token=bearer(&headers)?;
    let result=stored(store,move|db,now|{
        let actor=db.authenticate_workspace(&token)?;
        db.conversation_messages(&actor,query,now)
    }).await?;
    Ok(([(header::CACHE_CONTROL,"no-store")],Json(result)))
}

async fn project_execution_nodes(
    State(store): State<SharedStore>,
    Path((space,project)): Path<(String,String)>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, Error> {
    let token=bearer(&headers)?;
    let result=stored(store,move|db,now|{
        let actor=account(db,&token,now)?;
        db.project_execution_nodes(&actor,&space,&project,now)
    }).await?;
    Ok(([(header::CACHE_CONTROL,"no-store")],Json(result)))
}

async fn change_project_execution_nodes(
    State(store): State<SharedStore>,
    Path((space,project)): Path<(String,String)>,
    headers: HeaderMap,
    Json(change): Json<crate::store::project_execution_nodes::Change>,
) -> Result<impl IntoResponse, Error> {
    let token=bearer(&headers)?;
    let result=stored(store,move|db,now|{
        let actor=account(db,&token,now)?;
        db.change_project_execution_nodes(&actor,&space,&project,change,now)
    }).await?;
    Ok(([(header::CACHE_CONTROL,"no-store")],Json(result)))
}

async fn project_board(
    State(store): State<SharedStore>,
    Path((space,project)): Path<(String,String)>,
    Query(query): Query<crate::store::projects::BoardQuery>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, Error> {
    let token = bearer(&headers)?;
    let result = stored(store,move |db,now| {
        account(db,&token,now)?;
        let actor = db.authenticate_workspace(&token)?;
        let platform = crate::store::workbench_accounts::browser_system_authority(&actor);
        db.project_board(&actor,platform,&space,&project,query)
    }).await?;
    Ok(([(header::CACHE_CONTROL,"no-store")],Json(result)))
}

async fn project_agents(
    State(store): State<SharedStore>,
    Path((space,project)): Path<(String,String)>,
    Query(query): Query<crate::store::projects::AgentQuery>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, Error> {
    let token = bearer(&headers)?;
    let result = stored(store,move |db,now| {
        account(db,&token,now)?;
        let actor = db.authenticate_workspace(&token)?;
        let platform = crate::store::workbench_accounts::browser_system_authority(&actor);
        db.project_agents(&actor,platform,&space,&project,query,now)
    }).await?;
    Ok(([(header::CACHE_CONTROL,"no-store")],Json(result)))
}

async fn walks(State(store):State<SharedStore>,Extension(workspace):Extension<WorkspaceEnabled>,
    Path(space):Path<String>,headers:HeaderMap,method:axum::http::Method,body:axum::body::Bytes)->Result<impl IntoResponse,Error>{
    if !workspace.0{return Err(Error::NotFound)}
    let token=bearer(&headers)?.to_owned();
    let input=if method==axum::http::Method::POST{
        Some(serde_json::from_slice(&body).map_err(|_|Error::BadRequest("走查参数有误"))?)
    }else{None};
    let (data,start)=stored(store.clone(),move|db,now|{
        let user=account(db,&token,now)?;
        db.walks(&user,&space,input,now)
    }).await?;
    if let Some(job)=start{
        tokio::task::spawn_blocking(move||crate::store::walks::run(store,job));
    }
    Ok(([(header::CACHE_CONTROL,"no-store")],Json(data)))
}

async fn evolution(State(store):State<SharedStore>, Extension(workspace):Extension<WorkspaceEnabled>,
    Path(space):Path<String>,headers:HeaderMap,method:axum::http::Method,body:axum::body::Bytes)->Result<impl IntoResponse,Error>{
    if !workspace.0{return Err(Error::NotFound)}
    let token=bearer(&headers)?;
    let input:Option<serde_json::Value>=if method==axum::http::Method::POST{
        Some(serde_json::from_slice(&body).map_err(|_|Error::BadRequest("评测请求格式有误"))?)
    }else{None};
    let apply=move |proof|{
        let (store,space,token,input)=(store.clone(),space.clone(),token.clone(),input.clone());
        stored(store,move|db,now|{
            let user=account(db,&token,now)?;
            db.evolution(&user,&space,input,proof,now)
        })
    };
    let mut data=apply(None).await?;
    if data.get("pending").is_some(){
        static SLOT:tokio::sync::Semaphore=tokio::sync::Semaphore::const_new(1);
        let _permit=SLOT.try_acquire().map_err(|_|Error::Conflict("评测运行中"))?;
        let proof=tokio::task::spawn_blocking(move||crate::store::evolution::run_shadow(data,crate::unix_seconds()?))
            .await.map_err(|_|Error::Unavailable("隔离评测未完成"))??;
        data=apply(Some(proof)).await?;
    }
    Ok(([(header::CACHE_CONTROL,"no-store")],Json(data)))
}

async fn role_guides(State(store):State<SharedStore>, Extension(workspace):Extension<WorkspaceEnabled>,
    Path(space):Path<String>,headers:HeaderMap,method:axum::http::Method,body:axum::body::Bytes)->Result<impl IntoResponse,Error>{
    if !workspace.0{return Err(Error::NotFound)}
    let token=bearer(&headers)?;
    let data=stored(store,move|db,now|{
        let user=account(db,&token,now)?;
        if !user.superadministrator{return Err(Error::Forbidden("需要系统管理权限"))}
        db.role_guides(&space,&user.principal_id,if method==axum::http::Method::POST{Some(serde_json::from_slice(&body).map_err(|_|Error::BadRequest("模板数据格式有误"))?)}else{None},now)
    }).await?;
    Ok(([(header::CACHE_CONTROL,"no-store")],Json(data)))
}

async fn observation_experiment(
    State(store): State<SharedStore>,
    Extension(workspace): Extension<WorkspaceEnabled>,
    Path((space,event,mode)): Path<(String,i64,String)>,
    headers: HeaderMap,
) -> Result<impl IntoResponse,Error> {
    if !workspace.0 { return Err(Error::NotFound); }
    let token=bearer(&headers)?;
    let snapshot=stored(store,move |db,now| {
        let actor=account(db,&token,now)?;
        db.frozen_decision(&actor,&space,event,now)
    }).await?;
    let result=crate::store::agent_observation::experiment(&mode,snapshot)?;
    Ok(([(header::CACHE_CONTROL,"no-store")],Json(result)))
}

async fn agent_observations(
    State(store): State<SharedStore>,
    Extension(workspace): Extension<WorkspaceEnabled>,
    Path(space): Path<String>,
    Query(query): Query<crate::store::agent_observation::ObservationQuery>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, Error> {
    if !workspace.0 {
        return Err(Error::NotFound);
    }
    let token = bearer(&headers)?;
    let result = stored(store, move |db, now| {
        let actor = account(db, &token, now)?;
        db.agent_observations(&actor, &space, query, now)
    }).await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(result)))
}

async fn project_agent_log(
    State(store): State<SharedStore>,
    Path((space,project)): Path<(String,String)>,
    Query(query): Query<crate::store::project_agent_log::LogQuery>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, Error> {
    let token=bearer(&headers)?;
    let result=stored(store,move |db,now| {
        account(db,&token,now)?;
        let actor=db.authenticate_workspace(&token)?;
        let platform=crate::store::workbench_accounts::browser_system_authority(&actor);
        db.agent_work_log(&actor,platform,&space,Some(&project),None,query,now)
    }).await?;
    Ok(([(header::CACHE_CONTROL,"no-store")],Json(result)))
}

async fn direct_agents(
    State(store): State<SharedStore>,
    Path((space,task)): Path<(String,i64)>,
    Query(query): Query<crate::store::projects::AgentQuery>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, Error> {
    let token=bearer(&headers)?;
    let result=stored(store,move |db,now| {
        account(db,&token,now)?;
        let actor=db.authenticate_workspace(&token)?;
        let platform=crate::store::workbench_accounts::browser_system_authority(&actor);
        db.direct_agent_view(&actor,platform,&space,task,query,now)
    }).await?;
    Ok(([(header::CACHE_CONTROL,"no-store")],Json(result)))
}

async fn direct_agent_log(
    State(store): State<SharedStore>,
    Path((space,task)): Path<(String,i64)>,
    Query(query): Query<crate::store::project_agent_log::LogQuery>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, Error> {
    let token=bearer(&headers)?;
    let result=stored(store,move |db,now| {
        account(db,&token,now)?;
        let actor=db.authenticate_workspace(&token)?;
        let platform=crate::store::workbench_accounts::browser_system_authority(&actor);
        db.agent_work_log(&actor,platform,&space,None,Some(task),query,now)
    }).await?;
    Ok(([(header::CACHE_CONTROL,"no-store")],Json(result)))
}

type RuntimeQuery = crate::store::runtime_authorization::RuntimeQuery;

async fn runtime_index(store:SharedStore,headers:HeaderMap,query:RuntimeQuery,resource:&'static str)
    ->Result<Json<serde_json::Value>,Error> {
    let token=bearer(&headers)?;
    stored(store,move|db,now|db.runtime_index(&account(db,&token,now)?,query,resource,now)).await.map(Json)
}
async fn runtime_capabilities(State(store):State<SharedStore>,Query(query):Query<RuntimeQuery>,headers:HeaderMap)
    ->Result<Json<serde_json::Value>,Error> {runtime_index(store,headers,query,"capabilities").await}
async fn runtime_catalog(State(store):State<SharedStore>,Query(query):Query<RuntimeQuery>,headers:HeaderMap)
    ->Result<Json<serde_json::Value>,Error> {runtime_index(store,headers,query,"catalog").await}
async fn runtime_rules(State(store):State<SharedStore>,Query(query):Query<RuntimeQuery>,headers:HeaderMap)
    ->Result<Json<serde_json::Value>,Error> {runtime_index(store,headers,query,"rules").await}
async fn runtime_requests(State(store):State<SharedStore>,Query(query):Query<RuntimeQuery>,headers:HeaderMap)
    ->Result<Json<serde_json::Value>,Error> {runtime_index(store,headers,query,"requests").await}

async fn runtime_rule_detail(State(store):State<SharedStore>,Path(id):Path<i64>,headers:HeaderMap)
    ->Result<Json<serde_json::Value>,Error> {
    let token=bearer(&headers)?;
    stored(store,move|db,now|db.runtime_rule_detail(&account(db,&token,now)?,id,now)).await.map(Json)
}
async fn runtime_request_detail(State(store):State<SharedStore>,Path(id):Path<i64>,headers:HeaderMap)
    ->Result<Json<serde_json::Value>,Error> {
    let token=bearer(&headers)?;
    stored(store,move|db,now|db.runtime_request_detail(&account(db,&token,now)?,id,now)).await.map(Json)
}

async fn runtime_fixture_decision(State(store):State<SharedStore>,Path(id):Path<i64>,headers:HeaderMap,
    Json(input):Json<crate::store::runtime_fixture::Decision>) -> Result<Json<serde_json::Value>,Error> {
    let token=bearer(&headers)?;
    stored(store,move|db,now|db.runtime_fixture_decision(&account(db,&token,now)?.principal_id,id,input,now)).await.map(Json)
}

async fn runtime_rule_preview(State(store):State<SharedStore>,headers:HeaderMap,
    Json(input):Json<crate::store::runtime_authorization::RuleInput>) -> Result<Json<serde_json::Value>,Error> {
    let token=bearer(&headers)?;
    stored(store,move|db,now|db.preview_runtime_rule(&account(db,&token,now)?,&input,now)).await.map(Json)
}
async fn runtime_rule_publish(State(store):State<SharedStore>,headers:HeaderMap,
    Json(input):Json<crate::store::runtime_authorization::RuleInput>) -> Result<Json<serde_json::Value>,Error> {
    let token=bearer(&headers)?;
    stored(store,move|db,now|db.publish_runtime_rule(&account(db,&token,now)?,input,now)).await.map(Json)
}
async fn runtime_rule_withdraw(State(store):State<SharedStore>,Path(id):Path<i64>,headers:HeaderMap,
    Json(input):Json<crate::store::runtime_authorization::WithdrawInput>) -> Result<Json<serde_json::Value>,Error> {
    let token=bearer(&headers)?;
    if input.expected_version!=id {return Err(Error::Conflict("rule version changed"));}
    stored(store,move|db,now|db.revoke_runtime_rule(&account(db,&token,now)?,id,now)).await.map(Json)
}

async fn knowledge_directory(State(store):State<SharedStore>, Query(query):Query<crate::store::knowledge_sources::DirectoryQuery>, headers:HeaderMap)
    -> Result<impl IntoResponse,Error> {
    let token=bearer(&headers)?;
    let result=stored(store,move|db,now|db.knowledge_directory(&account(db,&token,now)?.principal_id,query)).await?;
    Ok(([(header::CACHE_CONTROL,"no-store")],Json(result)))
}
async fn knowledge_verify_git(State(store):State<SharedStore>,headers:HeaderMap,Json(body):Json<serde_json::Value>)
    -> Result<Json<serde_json::Value>,Error> {
    crate::store::knowledge_sources::git_verify::verify(store,bearer(&headers)?,body).await.map(Json)
}
async fn knowledge_source_write(State(store):State<SharedStore>,headers:HeaderMap,Json(input):Json<crate::store::knowledge_sources::SourceWrite>)
    -> Result<Json<serde_json::Value>,Error> {
    let token=bearer(&headers)?;
    stored(store,move|db,now|db.knowledge_source_write(&account(db,&token,now)?.principal_id,input,now)).await.map(Json)
}
async fn knowledge_category_write(State(store):State<SharedStore>,headers:HeaderMap,Json(input):Json<crate::store::knowledge_sources::CategoryWrite>)
    -> Result<Json<serde_json::Value>,Error> {
    let token=bearer(&headers)?;
    stored(store,move|db,now|db.knowledge_category_write(&account(db,&token,now)?.principal_id,input,now)).await.map(Json)
}
async fn knowledge_inheritance(State(store):State<SharedStore>,Query(query):Query<crate::store::knowledge_sources::ProjectQuery>,headers:HeaderMap)
    -> Result<impl IntoResponse,Error> {
    let token=bearer(&headers)?;
    let result=stored(store,move|db,now|db.knowledge_inheritance(&account(db,&token,now)?.principal_id,query)).await?;
    Ok(([(header::CACHE_CONTROL,"no-store")],Json(result)))
}
async fn knowledge_inheritance_write(State(store):State<SharedStore>,Query(query):Query<crate::store::knowledge_sources::ProjectQuery>,
    headers:HeaderMap,Json(input):Json<crate::store::knowledge_sources::InheritanceWrite>)
    -> Result<Json<serde_json::Value>,Error> {
    let token=bearer(&headers)?;
    stored(store,move|db,now|db.knowledge_inheritance_write(&account(db,&token,now)?.principal_id,query,input,now)).await.map(Json)
}

async fn runner_knowledge(State(store):State<SharedStore>,Extension(policy):Extension<Arc<crate::runner_auth::RunnerPolicy>>,Query(query):Query<crate::store::knowledge_runner::RunnerKnowledgeQuery>,headers:HeaderMap)
    -> Result<impl IntoResponse,Error> {
    let token=bearer(&headers)?;
    let result=stored(store,move|db,now|db.runner_knowledge(&account(db,&token,now)?.principal_id,query,&policy,now)).await?;
    Ok(([(header::CACHE_CONTROL,"no-store")],Json(result)))
}

async fn overview(
    State(store): State<SharedStore>,
    Extension(policy): Extension<Arc<HumanPolicy>>,
    Extension(workspace): Extension<WorkspaceEnabled>,
    Query(query): Query<OverviewQuery>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, Error> {
    let token = bearer(&headers)?;
    let document = stored_read(store, move |db, now| {
        let mut overview = db.workbench_overview(
            &token,
            &policy,
            query.task_id,
            query.after.unwrap_or(0),
            now,
            workspace.0,
            query.workspace_id.as_deref(),
            query.project_id.as_deref(),
            query.unmapped.unwrap_or(false),
            query.q.as_deref(),
            match query.task_order {
                Some(order) => Some((matches!(order, TaskCreatedOrder::CreatedAsc), query.after_created_at)),
                None if query.after_created_at.is_none() => None,
                None => return Err(Error::BadRequest("task timestamp cursor requires a creation order")),
            },
            query.limit,
        )?;
        if workspace.0 && let Ok(actor) = db.authenticate_workspace(&token) {
            overview["conversation_workspaces"] = serde_json::json!(db.conversation_workspaces(&actor)?);
            if let Some(ws) = query.workspace_id.as_deref() {
                overview["external_inspector_alerts"] = serde_json::json!(
                    db.list_external_inspector_alerts(ws, None).unwrap_or_default()
                );
            }
        }
        Ok(overview)
    })
    .await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(document)))
}

#[derive(Deserialize)]
struct SummaryQuery {
    workspace_id: String,
    day: Option<String>,
    after: Option<i64>,
}

async fn workspace_summary(
    State(store): State<SharedStore>,
    Extension(workspace): Extension<WorkspaceEnabled>,
    Query(query): Query<SummaryQuery>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, Error> {
    if !workspace.0 {
        return Err(Error::NotFound);
    }
    let token = bearer(&headers)?;
    let result = stored_read(store, move |db, now| {
        account(db, &token, now)?;
        db.workbench_summary(&token, &query.workspace_id, query.day.as_deref(), query.after.unwrap_or(0), now)
    }).await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(result)))
}

async fn workspace_publication_state(
    State(store): State<SharedStore>,
    Extension(workspace): Extension<WorkspaceEnabled>,
    Path(task): Path<i64>,
    Query(query): Query<PublicationQuery>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, Error> {
    if !workspace.0 { return Err(Error::NotFound); }
    let token = bearer(&headers)?;
    let state = stored(store, move |db, now| {
        let identity = match account(db, &token, now) {
            Ok(identity) => identity,
            Err(Error::Forbidden(_)) => return Ok(PublicationState::Forbidden),
            Err(error) => return Err(error),
        };
        db.workspace_publication_state(&identity.principal_id, task, query, now)
    }).await?;
    let status = match state {
        PublicationState::Forbidden => axum::http::StatusCode::FORBIDDEN,
        PublicationState::ReadFailed => axum::http::StatusCode::SERVICE_UNAVAILABLE,
        _ => axum::http::StatusCode::OK,
    };
    Ok((status, [(header::CACHE_CONTROL, "no-store")], Json(state)))
}

pub(crate) fn account(db: &Store, token: &str, now: i64) -> Result<AccountIdentity, Error> {
    let secret = token
        .strip_prefix(INTERNAL_SESSION_PREFIX)
        .ok_or(Error::Unauthorized)?;
    let identity = db.workbench_identity(secret, now)?;
    if identity.password_change_required {
        return Err(Error::Forbidden(
            "change password before administering scopes",
        ));
    }
    Ok(identity)
}

async fn role_access(State(store): State<SharedStore>, headers: HeaderMap) -> Result<impl IntoResponse, Error> {
    let token = bearer(&headers)?;
    let content = stored(store, move |db, now| db.role_access(&account(db, &token, now)?)).await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(content)))
}

async fn change_role_access(State(store): State<SharedStore>, headers: HeaderMap, Json(input): Json<RoleChange>) -> Result<impl IntoResponse, Error> {
    let token = bearer(&headers)?;
    let content = stored(store, move |db, now| {
        let identity = account(db, &token, now)?;
        db.change_role_access(&identity, input, now)
    }).await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(content)))
}

async fn mcp_clients(State(store):State<SharedStore>,headers:HeaderMap)->Result<impl IntoResponse,Error>{
    let token=bearer(&headers)?;
    let value=stored(store,move |db,now|db.workbench_mcp_clients(&account(db,&token,now)?)).await?;
    Ok(([(header::CACHE_CONTROL,"no-store")],Json(value)))
}
async fn register_mcp_client(State(store):State<SharedStore>,headers:HeaderMap,Json(input):Json<ClientRegistration>)->Result<impl IntoResponse,Error>{
    let token=bearer(&headers)?;
    let value=stored(store,move |db,now| { let a=account(db,&token,now)?; db.register_mcp_client(&a,input,now) }).await?;
    Ok(([(header::CACHE_CONTROL,"no-store")],Json(value)))
}
async fn disable_mcp_client(State(store):State<SharedStore>,headers:HeaderMap,Path(id):Path<String>)->Result<impl IntoResponse,Error>{
    let token=bearer(&headers)?;
    stored(store,move |db,now| { let a=account(db,&token,now)?; db.disable_mcp_client(&a,&id,now) }).await?;
    Ok(axum::http::StatusCode::NO_CONTENT)
}
async fn enable_mcp_client(State(store):State<SharedStore>,headers:HeaderMap,Path(id):Path<String>)->Result<impl IntoResponse,Error>{
    let token=bearer(&headers)?;
    let value=stored(store,move |db,now| { let a=account(db,&token,now)?; db.enable_mcp_client(&a,&id,now) }).await?;
    Ok(([(header::CACHE_CONTROL,"no-store")],Json(value)))
}
async fn set_mcp_evidence_policy(State(store):State<SharedStore>,headers:HeaderMap,Json(input):Json<EvidencePolicy>)
    ->Result<impl IntoResponse,Error>{
    let token=bearer(&headers)?;
    stored(store,move |db,now| { let a=account(db,&token,now)?; db.set_mcp_evidence_policy(&a,input,now) }).await?;
    Ok(axum::http::StatusCode::NO_CONTENT)
}
async fn create_role_delegation(State(store):State<SharedStore>,headers:HeaderMap,Json(input):Json<DelegationRequest>)->Result<impl IntoResponse,Error>{
    let token=bearer(&headers)?;
    let value=stored(store,move |db,now| { let a=account(db,&token,now)?; db.create_role_delegation(&a,input,now) }).await?;
    Ok(([(header::CACHE_CONTROL,"no-store")],Json(value)))
}
async fn change_role_delegation(State(store):State<SharedStore>,headers:HeaderMap,Path(id):Path<String>,
    Json(input):Json<DelegationChange>)->Result<impl IntoResponse,Error>{
    let token=bearer(&headers)?;
    let value=stored(store,move |db,now| { let a=account(db,&token,now)?; db.change_role_delegation(&a,&id,input,now) }).await?;
    Ok(([(header::CACHE_CONTROL,"no-store")],Json(value)))
}

#[derive(Deserialize)]
struct ScopeAdminQuery {
    workspace_id: Option<String>,
}

async fn scope_admin(
    State(store): State<SharedStore>,
    headers: HeaderMap,
    Query(query): Query<ScopeAdminQuery>,
) -> Result<impl IntoResponse, Error> {
    let token = bearer(&headers)?;
    let result = stored(store, move |db, now| {
        db.browse_scope_admin(&account(db, &token, now)?,query.workspace_id.as_deref())
    })
    .await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(result)))
}

async fn change_scope_admin(
    State(store): State<SharedStore>,
    headers: HeaderMap,
    Json(input): Json<ScopeChange>,
) -> Result<axum::http::StatusCode, Error> {
    let token = bearer(&headers)?;
    stored(store, move |db, now| {
        let actor = account(db, &token, now)?;
        db.change_scope_admin(&actor, input, now)
    })
    .await?;
    Ok(axum::http::StatusCode::NO_CONTENT)
}

async fn master_release_preview(
    State(store): State<SharedStore>, Extension(workspace): Extension<WorkspaceEnabled>,
    Path(id): Path<i64>, headers: HeaderMap,
) -> Result<impl IntoResponse, Error> {
    if !workspace.0 { return Err(Error::NotFound); }
    let token=bearer(&headers)?;
    let result=stored(store,move |db,now| {
        let actor=account(db,&token,now)?;
        db.master_plan_release_preview(&actor,id,now)
    }).await?;
    Ok(([(header::CACHE_CONTROL,"no-store")],Json(result)))
}

async fn master_plan_release(
    State(store): State<SharedStore>, Extension(workspace): Extension<WorkspaceEnabled>,
    Path(id): Path<i64>, headers: HeaderMap,
    Json(input): Json<crate::store::master_planning_release::ReleaseRequest>,
) -> Result<impl IntoResponse, Error> {
    if !workspace.0 { return Err(Error::NotFound); }
    let token=bearer(&headers)?;
    let result=stored(store,move |db,now| {
        let actor=account(db,&token,now)?;
        db.master_plan_release(&actor,id,input,now)
    }).await?;
    Ok(([(header::CACHE_CONTROL,"no-store")],Json(result)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MasterAttributionQuery {
    workspace_id:Option<String>,
    view_scope:Option<String>,
    after_key:Option<String>,
    after_ordinal:Option<i64>,
}

async fn master_attributions(
    State(store):State<SharedStore>,Extension(workspace):Extension<WorkspaceEnabled>,
    Query(query):Query<MasterAttributionQuery>,headers:HeaderMap,
)->Result<impl IntoResponse,Error>{
    if !workspace.0 {return Err(Error::NotFound);}
    let token=bearer(&headers)?;
    let rows=stored(store,move |db,now|{
        let actor=account(db,&token,now)?;
        db.list_master_attributions(&actor,query.workspace_id.as_deref(),platform_master_view(query.view_scope.as_deref())?,query.after_key.as_deref(),query.after_ordinal,now)
    }).await?;
    Ok(([(header::CACHE_CONTROL,"no-store")],Json(rows)))
}

#[derive(Deserialize)]
struct MasterCasesQuery {
    workspace_id: String,
    after: Option<i64>,
    view: Option<String>,
    limit: Option<usize>,
    order: Option<String>,
}

async fn master_cases(
    State(store):State<SharedStore>,Extension(workspace):Extension<WorkspaceEnabled>,
    Query(query):Query<MasterCasesQuery>,headers:HeaderMap,
)->Result<impl IntoResponse, Error>{
    if !workspace.0 { return Err(Error::NotFound); }
    let pending_only = match query.view.as_deref() {
        None | Some("") | Some("all") => false,
        Some("pending_intake") => true,
        Some(_) => return Err(Error::BadRequest("invalid master cases view")),
    };
    let descending = match query.order.as_deref() {
        None | Some("") | Some("asc") => pending_only,
        Some("desc") => true,
        Some(_) => return Err(Error::BadRequest("invalid master cases order")),
    };
    let limit = query.limit.unwrap_or(if pending_only { 20 } else { 50 });
    let token=bearer(&headers)?;
    let result=stored_read(store,move |db,now|{
        let actor=account(db,&token,now)?;
        db.list_master_cases(&actor,&query.workspace_id,query.after.unwrap_or(0),pending_only,descending,limit,now)
    }).await?;
    Ok(([(header::CACHE_CONTROL,"no-store")],Json(result)))
}

async fn handoff_master_case(
    State(store): State<SharedStore>,
    Path(case): Path<i64>,
    headers: HeaderMap,
    Json(input): Json<crate::store::master_case_planning::Handoff>,
) -> Result<impl IntoResponse,Error>{
    let token=bearer(&headers)?;
    let result=stored(store,move|db,now|{
        let actor=account(db,&token,now)?;
        db.handoff_master_case(&actor,case,input,now)
    }).await?;
    Ok(([(header::CACHE_CONTROL,"no-store")],Json(result)))
}

async fn master_case(
    State(store):State<SharedStore>,Extension(workspace):Extension<WorkspaceEnabled>,
    Path(id):Path<i64>,headers:HeaderMap,
)->Result<impl IntoResponse, Error>{
    if !workspace.0 { return Err(Error::NotFound); }
    let token=bearer(&headers)?;
    let result=stored_read(store,move |db,now|{
        let actor=account(db,&token,now)?;
        db.read_master_case(&actor,id,now)
    }).await?;
    Ok(([(header::CACHE_CONTROL,"no-store")],Json(result)))
}

async fn change_master_case(
    State(store):State<SharedStore>,Extension(workspace):Extension<WorkspaceEnabled>,
    Path(id):Path<i64>,headers:HeaderMap,Json(input):Json<crate::store::master_cases::Change>,
)->Result<impl IntoResponse, Error>{
    if !workspace.0 { return Err(Error::NotFound); }
    let token=bearer(&headers)?;
    let result=stored(store,move |db,now|{
        let actor=account(db,&token,now)?;
        db.change_master_case(&actor,id,input,now)
    }).await?;
    Ok(([(header::CACHE_CONTROL,"no-store")],Json(result)))
}

async fn master_questions(
    State(store):State<SharedStore>,Extension(workspace):Extension<WorkspaceEnabled>,
    Path(task):Path<i64>,headers:HeaderMap,
)->Result<impl IntoResponse,Error>{
    if !workspace.0 { return Err(Error::NotFound); }
    let token=bearer(&headers)?;
    let answer=stored(store,move|db,now|{
        let actor=account(db,&token,now)?;
        db.list_master_questions(&actor,task,now)
    }).await?;
    Ok(([(header::CACHE_CONTROL,"no-store")],Json(answer)))
}

async fn master_question(
    State(store):State<SharedStore>,Extension(workspace):Extension<WorkspaceEnabled>,
    Path((task,id)):Path<(i64,i64)>,headers:HeaderMap,
)->Result<impl IntoResponse,Error>{
    if !workspace.0 { return Err(Error::NotFound); }
    let token=bearer(&headers)?;
    let answer=stored(store,move|db,now|{
        let actor=account(db,&token,now)?;
        db.master_question(&actor,task,id,now)
    }).await?;
    Ok(([(header::CACHE_CONTROL,"no-store")],Json(answer)))
}

async fn master_question_followup(
    State(store):State<SharedStore>,Extension(workspace):Extension<WorkspaceEnabled>,
    Path((task,id)):Path<(i64,i64)>,headers:HeaderMap,Json(input):Json<crate::store::master_questions::Followup>,
)->Result<impl IntoResponse,Error>{
    if !workspace.0 {return Err(Error::NotFound);}
    let token=bearer(&headers)?;
    let answer=stored(store,move|db,now|{
        let actor=account(db,&token,now)?;
        db.submit_master_followup(&actor,task,id,input,now)
    }).await?;
    Ok(([(header::CACHE_CONTROL,"no-store")],Json(answer)))
}

async fn master_question_decision(
    State(store):State<SharedStore>,Extension(workspace):Extension<WorkspaceEnabled>,
    Path((task,id)):Path<(i64,i64)>,headers:HeaderMap,Json(input):Json<crate::store::master_questions::Decision>,
)->Result<impl IntoResponse,Error>{
    if !workspace.0 { return Err(Error::NotFound); }
    let token=bearer(&headers)?;
    let answer=stored(store,move|db,now|{
        let actor=account(db,&token,now)?;
        db.decide_master_question(&actor,task,id,input,now)
    }).await?;
    Ok(([(header::CACHE_CONTROL,"no-store")],Json(answer)))
}

#[derive(Deserialize)]
struct MasterAttributionDetailQuery {view_scope:Option<String>}
fn platform_master_view(scope:Option<&str>)->Result<bool,Error>{
    match scope {
        None|Some("mine")=>Ok(false),
        Some("platform")=>Ok(true),
        _=>Err(Error::BadRequest("invalid Master visibility scope")),
    }
}

async fn master_attribution(
    State(store): State<SharedStore>,
    Extension(workspace): Extension<WorkspaceEnabled>,
    Path((intake_key, ordinal)): Path<(String, i64)>,
    Query(query):Query<MasterAttributionDetailQuery>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, Error> {
    if !workspace.0 {
        return Err(Error::NotFound);
    }
    let token = bearer(&headers)?;
    let result = stored(store, move |db, now| {
        let actor = account(db, &token, now)?;
        db.read_master_attribution(&actor, &intake_key, ordinal, now,platform_master_view(query.view_scope.as_deref())?)
    })
    .await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(result)))
}

async fn change_master_attribution(
    State(store): State<SharedStore>,
    Extension(workspace): Extension<WorkspaceEnabled>,
    Path((intake_key, ordinal)): Path<(String, i64)>,
    headers: HeaderMap,
    Json(input): Json<AttributionChange>,
) -> Result<impl IntoResponse, Error> {
    if !workspace.0 {
        return Err(Error::NotFound);
    }
    let token = bearer(&headers)?;
    let result = stored(store, move |db, now| {
        let actor = account(db, &token, now)?;
        db.change_master_attribution(&actor, &intake_key, ordinal, input, now)
    })
    .await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(result)))
}

async fn bind_master_pilot_source(
    State(store): State<SharedStore>,
    Extension(workspace): Extension<WorkspaceEnabled>,
    headers: HeaderMap,
    Json(input): Json<PilotSourceBinding>,
) -> Result<Json<serde_json::Value>, Error> {
    if !workspace.0 {
        return Err(Error::NotFound);
    }
    let token = bearer(&headers)?;
    stored(store, move |db, now| {
        let actor = account(db, &token, now)?;
        db.bind_master_pilot_source(&actor, input, now)
    })
    .await
    .map(Json)
}

async fn seed_master_attribution_source(
    State(store): State<SharedStore>,
    Extension(workspace): Extension<WorkspaceEnabled>,
    headers: HeaderMap,
    Json(input): Json<SourceSnapshot>,
) -> Result<axum::http::StatusCode, Error> {
    if !workspace.0 {
        return Err(Error::NotFound);
    }
    let token = bearer(&headers)?;
    stored(store, move |db, now| {
        let actor = account(db, &token, now)?;
        db.seed_master_attribution_source(&actor, input, now)
    })
    .await?;
    Ok(axum::http::StatusCode::NO_CONTENT)
}

async fn scope_records(
    State(store): State<SharedStore>,
    Path(surface): Path<String>,
    Query(query): Query<RecordQuery>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, Error> {
    let operations = match surface.as_str() {
        "operations" => true,
        "integration" => false,
        _ => return Err(Error::NotFound),
    };
    let token = bearer(&headers)?;
    let result = stored(store, move |db, _| {
        let actor = db.authenticate_workspace(&token)?;
        db.workbench_records(
            &actor,
            db.workbench_platform_reader(&token)?,
            operations,
            query,
        )
    })
    .await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(result)))
}

async fn workspace_task_lifecycle(
    State(store):State<SharedStore>,Path(task):Path<i64>,headers:HeaderMap,
) -> Result<impl IntoResponse,Error> {
    let token=bearer(&headers)?;
    let data=stored(store,move |db,now| {
        let actor=account(db,&token,now)?;
        db.task_lifecycle(&actor.principal_id,task,now)
    }).await?;
    Ok(([(header::CACHE_CONTROL,"no-store")],Json(data)))
}

async fn change_workspace_task_lifecycle(
    State(store):State<SharedStore>,Path(task):Path<i64>,headers:HeaderMap,
    Json(input):Json<crate::store::task_lifecycle::Decision>,
) -> Result<impl IntoResponse,Error> {
    let token=bearer(&headers)?;
    let data=stored(store,move |db,now| {
        let actor=account(db,&token,now)?;
        db.change_task_lifecycle(&actor.principal_id,task,input,now)
    }).await?;
    Ok(([(header::CACHE_CONTROL,"no-store")],Json(data)))
}

async fn scope_control(
    State(store): State<SharedStore>,
    Path(id): Path<i64>,
    headers: HeaderMap,
    Json(decision): Json<crate::work_control_api::Decision>,
) -> Result<impl IntoResponse, Error> {
    let token = bearer(&headers)?;
    let result = stored(store, move |db, now| {
        let actor = db.authenticate_workspace(&token)?;
        let operator = db.workspace_control_actor(id, &actor)?;
        db.require_current_attempt_scope(id, decision.attempt_id)?;
        db.decide_execution_control(id, &decision, now, &operator)
    })
    .await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(result)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Retry {
    expected_generation: i64,
}

async fn scope_delivery_retry(
    State(store): State<SharedStore>,
    Path(id): Path<i64>,
    headers: HeaderMap,
    Json(input): Json<Retry>,
) -> Result<impl IntoResponse, Error> {
    let token = bearer(&headers)?;
    let result = stored(store, move |db, now| {
        let actor = db.authenticate_workspace(&token)?;
        db.retry_scoped_delivery(&actor, id, input.expected_generation, now)
    })
    .await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(result)))
}

const WORKBENCH_REVISION: &str = if cfg!(feature="access-recovery") {
    "2026-12-04-cr-v0.3.19-minimals-recovery"
} else {
    "2026-12-14-checklist-r4"
};

async fn page(
    Extension(mode): Extension<EngineeringMode>,
    assets: Option<Extension<WorkbenchAssetDir>>,
) -> impl IntoResponse {
    let dir = assets.map(|ext| ext.0).unwrap_or_default();
    let (template, _) = load_workbench_asset(
        &dir,
        "index.html",
        include_str!("../../../examples/workbench/index.html"),
    );
    (
        [
            (header::CACHE_CONTROL.as_str(), "no-store"),
            ("x-workbench-revision", WORKBENCH_REVISION),
            (header::REFERRER_POLICY.as_str(), "no-referrer"),
            (
                header::CONTENT_SECURITY_POLICY.as_str(),
                "default-src 'none'; connect-src 'self'; img-src 'self'; style-src 'self' 'unsafe-inline'; script-src 'self' 'unsafe-inline'; form-action 'self'; base-uri 'none'; frame-ancestors 'none'",
            ),
            (header::X_CONTENT_TYPE_OPTIONS.as_str(), "nosniff"),
        ],
        Html(
            template.replace(
                "__WORKBENCH_AUTH_MODE__",
                if mode.0 { "engineering" } else { "account" },
            ),
        ),
    )
}

async fn task(
    State(store): State<SharedStore>,
    Extension(policy): Extension<Arc<HumanPolicy>>,
    Path(raw_id): Path<String>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, Error> {
    let bearer = bearer(&headers)?;
    let view: Workbench = stored_read(store, move |db, now| {
        let id = db.resolve_task_ref(&raw_id)?.ok_or(Error::NotFound)?;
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
    let contents = stored_read(store, move |db, _| {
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


async fn dingtalk_integration_status(
    State(store): State<SharedStore>, Path(workspace): Path<String>, headers: HeaderMap,
) -> Result<impl IntoResponse, Error> {
    let token = bearer(&headers)?;
    let status = stored_read(store, move |db, now| {
        let actor = account(db, &token, now)?;
        db.dingtalk_integration_status(&actor.principal_id, &workspace)
    }).await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(status)))
}


async fn dingtalk_integration_save(
    State(store): State<SharedStore>, Path(workspace): Path<String>, headers: HeaderMap,
    Json(input): Json<crate::store::dingtalk_integration::ConfigInput>,
) -> Result<impl IntoResponse, Error> {
    let token = bearer(&headers)?;
    let precheck_token=token.clone();
    let precheck_workspace=workspace.clone();
    let precheck_input=input.clone();
    let proof = stored(store.clone(), move |db, now| {
        let actor = account(db, &precheck_token, now)?;
        db.dingtalk_application_verification(&actor.principal_id,&precheck_workspace,&precheck_input)
    }).await?;
    let verified = if let Some((id,secret))=proof {
        let id=tokio::task::spawn_blocking(move || {
            crate::dingtalk_host::authenticate(&id,&secret)?;
            Ok::<String,Error>(id)
        }).await.map_err(|_| Error::Unavailable("DingTalk application verifier unavailable"))??;
        Some(id)
    } else { None };
    let status = stored(store, move |db, now| {
        let actor = account(db, &token, now)?;
        db.dingtalk_integration_save(&actor.principal_id, &workspace, input, verified.as_deref())
    }).await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(status)))
}

async fn dingtalk_integration_operation(
    State(store): State<SharedStore>, Path(workspace): Path<String>, headers: HeaderMap,
    Json(input): Json<crate::store::dingtalk_integration::WorkbenchOperation>,
) -> Result<impl IntoResponse, Error> {
    let token = bearer(&headers)?;
    let precheck_token=token.clone();
    let precheck_workspace=workspace.clone();
    let precheck_input=input.clone();
    let proof = stored(store.clone(), move |db, now| {
        let actor=account(db,&precheck_token,now)?;
        db.dingtalk_preflight_verification(&actor.principal_id,&precheck_workspace,&precheck_input)
    }).await?;
    if let Some((id, secret, revision)) = proof {
        let verification = tokio::task::spawn_blocking(move || {
            crate::dingtalk_host::authenticate(&id, &secret)
        })
        .await
        .unwrap_or(Err(Error::Unavailable("DingTalk application verifier unavailable")));
        let (http_status, code, failure) = match verification {
            Ok(()) => (axum::http::StatusCode::OK, None, None),
            Err(error @ Error::BadRequest(_)) => (
                axum::http::StatusCode::BAD_REQUEST, Some("credential_check_rejected"), Some(error),
            ),
            Err(error) => (
                axum::http::StatusCode::SERVICE_UNAVAILABLE, Some("credential_check_unavailable"), Some(error),
            ),
        };
        let status = stored(store, move |db, now| {
            let actor = account(db, &token, now)?;
            db.record_managed_dingtalk_credential_check(&actor.principal_id, &workspace, revision, failure.as_ref())
        }).await?;
        let body = match code {
            Some(code) => serde_json::json!({"code":code,
                "credential_check_status": status["credential_check_status"],
                "last_credential_check_at_ms": status["last_credential_check_at_ms"]}),
            None => status,
        };
        return Ok((http_status, [(header::CACHE_CONTROL, "no-store")], Json(body)).into_response());
    }
    let status = stored(store, move |db, now| {
        let actor = account(db, &token, now)?;
        db.dingtalk_integration_operation(&actor.principal_id, &workspace, input, None)
    }).await;
    let status = match status {
        Err(Error::Conflict("integration ownership is occupied")) => return Ok((
            axum::http::StatusCode::CONFLICT,
            [(header::CACHE_CONTROL, "no-store")],
            Json(serde_json::json!({"code":"robot_ownership_occupied"})),
        ).into_response()),
        outcome => outcome?,
    };
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(status)).into_response())
}

async fn dingtalk_driver_state(
    State(store): State<SharedStore>, headers: HeaderMap,
    Json(input): Json<crate::store::dingtalk_integration::DriverInput>,
) -> Result<impl IntoResponse, Error> {
    let token = bearer(&headers)?;
    let cursor = stored(store, move |db, _| db.dingtalk_driver_state(&token, input, false)).await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(cursor)))
}

async fn dingtalk_driver_receive(
    State(store): State<SharedStore>, headers: HeaderMap,
    Json(input): Json<crate::store::dingtalk_integration::DriverMessage>,
) -> Result<impl IntoResponse, Error> {
    let token = bearer(&headers)?;
    let status = stored(store, move |db, _| db.dingtalk_driver_receive(&token, input, false)).await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(status)))
}

async fn dingtalk_managed_driver_state(
    State(store): State<SharedStore>, headers: HeaderMap,
    Json(input): Json<crate::store::dingtalk_integration::DriverInput>,
) -> Result<impl IntoResponse, Error> {
    let token = bearer(&headers)?;
    let data = stored(store, move |db, _| db.dingtalk_driver_state(&token, input, true)).await?;
    Ok(([(header::CACHE_CONTROL,"no-store")],Json(data)))
}
async fn dingtalk_completion(
    State(store):State<SharedStore>,headers:HeaderMap,
    Json(input):Json<crate::store::dingtalk_integration::Completion>,
)->Result<impl IntoResponse,Error>{
    let token=bearer(&headers)?;
    let data=stored(store,move |db,now|db.managed_completion(&token,input,now)).await?;
    Ok(([(header::CACHE_CONTROL,"no-store")],Json(data)))
}
async fn dingtalk_assist_notify(
    State(store):State<SharedStore>,headers:HeaderMap,
    Json(input):Json<crate::store::dingtalk_integration::AssistNotify>,
)->Result<impl IntoResponse,Error>{
    let token=bearer(&headers)?;
    let data=stored(store,move |db,now|db.managed_assist_notify(&token,input,now)).await?;
    Ok(([(header::CACHE_CONTROL,"no-store")],Json(data)))
}
async fn dingtalk_pending_routes(
    State(store):State<SharedStore>,headers:HeaderMap,
    Json(cursor):Json<crate::store::dingtalk_integration::Cursor>,
)->Result<impl IntoResponse,Error>{
    let token=bearer(&headers)?;
    let data=stored(store,move |db,_|db.pending_routes(&token,cursor)).await?;
    Ok(([(header::CACHE_CONTROL,"no-store")],Json(data)))
}
async fn dingtalk_case_reply(
    State(store):State<SharedStore>,headers:HeaderMap,
    Json(input):Json<crate::store::dingtalk_integration::CaseReply>,
)->Result<impl IntoResponse,Error>{
    let token=bearer(&headers)?;
    let data=stored(store,move |db,now|db.managed_case_reply(&token,input,now)).await?;
    Ok(([(header::CACHE_CONTROL,"no-store")],Json(data)))
}

async fn dingtalk_case_card_authorize(
    State(store):State<SharedStore>,headers:HeaderMap,
    Json(input):Json<crate::store::master_case_project_cards::SendAuthorization>,
)->Result<impl IntoResponse,Error>{
    let token=bearer(&headers)?;
    stored(store,move|db,now|db.authorize_dingtalk_case_card(&token,input,now)).await?;
    Ok(([(header::CACHE_CONTROL,"no-store")],Json(serde_json::json!({"state":"authorized"}))))
}

async fn dingtalk_case_card_action(
    State(store):State<SharedStore>,headers:HeaderMap,
    Json(input):Json<crate::store::master_case_project_cards::Action>,
)->Result<impl IntoResponse,Error>{
    let token=bearer(&headers)?;
    let result=stored(store,move|db,now|db.dingtalk_case_card_action(&token,input,now)).await?;
    Ok(([(header::CACHE_CONTROL,"no-store")],Json(result)))
}

async fn dingtalk_bot_reply(
    State(store): State<SharedStore>, headers: HeaderMap,
    Json(input): Json<crate::store::dingtalk_integration::GenericReply>,
) -> Result<impl IntoResponse, Error> {
    let token = bearer(&headers)?;
    let data = stored(store,move |db, now| db.dingtalk_bot_reply(&token,input,now)).await?;
    Ok(([(header::CACHE_CONTROL,"no-store")],Json(data)))
}

async fn dingtalk_generic_reply(
    State(store): State<SharedStore>, headers: HeaderMap,
    Json(input): Json<crate::store::dingtalk_integration::GenericReply>,
) -> Result<impl IntoResponse, Error> {
    let token = bearer(&headers)?;
    let data = stored(store,move |db, now| db.trusted_dingtalk_generic_reply(&token,input,now)).await?;
    Ok(([(header::CACHE_CONTROL,"no-store")],Json(data)))
}

async fn dingtalk_managed_driver_receive(
    State(store): State<SharedStore>, headers: HeaderMap,
    Json(input): Json<crate::store::dingtalk_integration::DriverMessage>,
) -> Result<impl IntoResponse, Error> {
    let token = bearer(&headers)?;
    let data = stored(store, move |db, _| db.dingtalk_driver_receive(&token, input, true)).await?;
    Ok(([(header::CACHE_CONTROL,"no-store")],Json(data)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DingTalkCredentialReveal {
    expected_revision: i64,
}

async fn dingtalk_reveal_credential(
    State(store): State<SharedStore>, Path(workspace): Path<String>, headers: HeaderMap,
    Json(input): Json<DingTalkCredentialReveal>,
) -> axum::response::Response {
    let result = async {
        let token=bearer(&headers)?;
        stored(store, move|db,now| {
            let actor=account(db,&token,now)?;
            db.reveal_managed_dingtalk_credentials(&actor.principal_id,&workspace,input.expected_revision)
        }).await
    }.await;
    let mut response=match result {
        Ok(value)=>Json(value).into_response(),
        Err(error)=>error.into_response(),
    };
    response.headers_mut().insert(header::CACHE_CONTROL, header::HeaderValue::from_static("no-store"));
    response.headers_mut().insert(header::PRAGMA, header::HeaderValue::from_static("no-cache"));
    response
}

async fn checklist_get(State(store):State<SharedStore>,Extension(enabled):Extension<WorkspaceEnabled>,Path(space):Path<String>,Query(q):Query<crate::store::checklist::Query>,headers:HeaderMap)->Result<impl IntoResponse,Error>{
 if !enabled.0{return Err(Error::NotFound)}
 let token=bearer(&headers)?;
 let out=stored(store,move|db,now|db.checklist(&account(db,&token,now)?,&space,q,None,now)).await?;
 Ok(([(header::CACHE_CONTROL,"no-store")],Json(out)))
}
async fn checklist_post(State(store):State<SharedStore>,Extension(enabled):Extension<WorkspaceEnabled>,Path(space):Path<String>,Query(q):Query<crate::store::checklist::Query>,headers:HeaderMap,Json(body):Json<serde_json::Value>)->Result<impl IntoResponse,Error>{
 if !enabled.0{return Err(Error::NotFound)}
 let token=bearer(&headers)?;
 if body["action"]=="read_source" || body["action"]=="collect" {
   let out=crate::store::checklist_provider::fetch(store,token,space,body).await?;
   return Ok(([(header::CACHE_CONTROL,"no-store")],Json(out)))
 }
 let out=stored(store,move|db,now|db.checklist(&account(db,&token,now)?,&space,q,Some(body),now)).await?;
 Ok(([(header::CACHE_CONTROL,"no-store")],Json(out)))
}

async fn change_delivery(
    State(store):State<SharedStore>,Extension(workspace):Extension<WorkspaceEnabled>,
    Path(id):Path<i64>,headers:HeaderMap,Json(input):Json<crate::store::shared_case_actions::Action>,
)->Result<impl IntoResponse,Error>{
    if !workspace.0{return Err(Error::NotFound)}
    let token=bearer(&headers)?;
    let result=stored(store,move |db,now|{
        let actor=account(db,&token,now)?;
        db.delivery_action(id,&actor.principal_id,input,now)
    }).await?;
    Ok(([(header::CACHE_CONTROL,"no-store")],Json(result)))
}
static OBS_PID:std::sync::atomic::AtomicU32=std::sync::atomic::AtomicU32::new(0);
fn inspection_cmd()->Result<std::process::Command,Error>{
    use std::process::Command;
    let fail=||Error::Conflict("独立运行分析不可用，未改动业务记录");
    let dir=std::env::current_exe().map_err(|_|fail())?.parent().ok_or_else(fail)?.to_owned();
    let script=dir.join("insight.py");
    if std::fs::read(&script).map_err(|_|fail())?.as_slice()!=include_bytes!("../../../insight.py"){return Err(fail())}
    if std::fs::read(dir.join("evidence_trace.py")).map_err(|_|fail())?.as_slice()!=include_bytes!("../../../evidence_trace.py"){return Err(fail())}
    if std::fs::read(dir.join("improvements.py")).map_err(|_|fail())?.as_slice()!=include_bytes!("../../../improvements.py"){return Err(fail())}
    if std::fs::read(dir.join("adoption.py")).map_err(|_|fail())?.as_slice()!=include_bytes!("../../../adoption.py"){return Err(fail())}
    let script=dir.join("observer.py");
    if std::fs::read(&script).map_err(|_|fail())?.as_slice()!=include_bytes!("../../../observer.py"){return Err(fail())}
    let mut cmd=Command::new(resolve_python_bin());
    cmd.current_dir(&dir).args(["-I","-B","-X","utf8"]).arg(script).env_clear();
    for key in ["USERPROFILE","LOCALAPPDATA","APPDATA","TEMP","TMP","PATH","SystemRoot","COORDINATOR_DB","COORDINATOR_MANAGED_MASTER_CODEX_BIN"]{
        if let Some(value)=std::env::var_os(key){cmd.env(key,value);}
    }
    #[cfg(windows)] {use std::os::windows::process::CommandExt;cmd.creation_flags(0x08000000);}
    Ok(cmd)
}
pub(crate) fn supervise_inspector(){
    use std::sync::atomic::Ordering;
    let _=std::thread::Builder::new().name("platform-inspector".into()).spawn(||loop{
        if let Ok(mut cmd)=inspection_cmd(){
            use std::process::Stdio;
            if let Ok(mut p)=cmd.env_remove("COORDINATOR_MANAGED_MASTER_CODEX_BIN").args(["watch",&std::process::id().to_string()]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn(){
                OBS_PID.store(p.id(),Ordering::Release);
                let _=p.wait();
                OBS_PID.store(0,Ordering::Release);
            }
        }
        std::thread::sleep(std::time::Duration::from_secs(4));
    });
}
fn insight_process(input:serde_json::Value)->Result<serde_json::Value,Error>{
    use std::{io::Write,process::Stdio};
    let fail=||Error::Conflict("独立运行分析不可用，未改动业务记录");
    let mut cmd=inspection_cmd()?;
    cmd.env("OBSERVER_PID",OBS_PID.load(std::sync::atomic::Ordering::Acquire).to_string());
    let mut child=cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().map_err(|_|fail())?;
    child.stdin.take().ok_or_else(fail)?.write_all(input.to_string().as_bytes()).map_err(|_|fail())?;
    let r=child.wait_with_output().map_err(|_|fail())?;
    if !r.status.success(){return Err(fail())}
    serde_json::from_slice(&r.stdout).map_err(|_|fail())
}
pub(crate) async fn insight_watch(){
    loop{
        tokio::time::sleep(std::time::Duration::from_secs(60)).await;
        let _=tokio::task::spawn_blocking(||insight_process(serde_json::json!({"op":"tick"}))).await;
    }
}
async fn insights(State(store):State<SharedStore>,Extension(workspace):Extension<WorkspaceEnabled>,
    Path(space):Path<String>,headers:HeaderMap,method:axum::http::Method,body:axum::body::Bytes)->Result<impl IntoResponse,Error>{
    if !workspace.0{return Err(Error::NotFound)}
    let token=bearer(&headers)?.to_owned();
    let check=||{
        let (token,space)=(token.clone(),space.clone());
        stored(store.clone(),move|db,now|{
            let user=account(db,&token,now)?;
            db.walks(&user,&space,None,now)?;
            Ok(user.principal_id)
        })
    };
    let actor=check().await?;
    let mut q:serde_json::Value=if method==axum::http::Method::POST{
        serde_json::from_slice(&body).map_err(|_|Error::BadRequest("分析参数错误"))?
    }else{serde_json::json!({"op":"read"})};
    if !matches!(q["op"].as_str(),Some("read"|"policy"|"manual")){return Err(Error::BadRequest("分析参数错误"))}
    q["actor"]=serde_json::json!(actor);
    q["space"]=serde_json::json!(space);
    let result=tokio::task::spawn_blocking(move||insight_process(q)).await.map_err(|_|Error::Conflict("分析未完成"))??;
    if check().await?!=actor{return Err(Error::NotFound)}
    Ok(([(header::CACHE_CONTROL,"no-store")],Json(result)))
}
