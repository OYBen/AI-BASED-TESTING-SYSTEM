use std::{
    borrow::Cow,
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use axum::{
    Router,
    body::{Body, to_bytes},
    extract::{Request, State},
    http::{Method, request::Parts},
    middleware::{self, Next},
    response::Response,
};
use rmcp::{
    ErrorData, ServerHandler,
    handler::server::{tool::Extension, wrapper::Parameters},
    model::{CallToolResult, Implementation, ProtocolVersion, ServerCapabilities, ServerConfig},
    schemars, tool, tool_handler, tool_router,
    transport::streamable_http_server::{
        StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
    },
};
use serde::Deserialize;
use serde_json::json;

use crate::{
    SharedStore,
    human_api::bearer,
    model::{Error,RoleId},
    store::workspace_auth::{ActionRequest, McpIdentity, TASK_READ},
    store::workspace_scope::WorkspaceIntake,
    stored,
};

#[cfg(test)]
#[path = "workspace_mcp_api_tests.rs"]
mod tests;

const SESSION_HEADER: &str = "mcp-session-id";
const SESSION_IDLE_LIMIT: Duration = Duration::from_secs(1_800);

#[derive(Deserialize, schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
struct GetTask {
    task_id: i64,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
struct ListTasks {
    workspace_id: String,
    project_id: Option<String>,
    #[serde(default)]
    after_task_id: i64,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
struct CreateTask {
    workspace_id:String,
    project_id:Option<String>,
    request_key:String,
    objective:String,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
struct SubmitMaterial {
    task_id:i64,
    expected_plan_version:i64,
    request_key:String,
    basis_reference:String,
    note:String,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
struct GetEvidence {
    task_id: i64,
    attempt_id: i64,
    digest: String,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
struct RequestConfirmation {
    task_id: i64,
    action: String,
    request_key: String,
    input_sha256: String,
    expected_business_version: i64,
}

#[derive(Clone)]
struct WorkspaceTools {
    store: SharedStore,
}

fn principal(parts: &Parts) -> Result<McpIdentity, ErrorData> {
    parts
        .extensions
        .get::<McpIdentity>()
        .cloned()
        .ok_or_else(|| ErrorData::invalid_params("workspace authorization failed", None))
}

fn tool_error(error: Error) -> ErrorData {
    match error {
        Error::NotFound | Error::Unauthorized | Error::Forbidden(_) => {
            ErrorData::invalid_params("workspace object unavailable or authorization failed", None)
        }
        Error::Conflict(message) | Error::BadRequest(message) => {
            ErrorData::invalid_params(message, None)
        }
        Error::Unavailable(_) => ErrorData::internal_error("service unavailable", None),
        Error::Internal(details) => {
            eprintln!("workspace MCP error: {details}");
            ErrorData::internal_error("coordinator error", None)
        }
    }
}

#[tool_router]
impl WorkspaceTools {
    #[tool(description = "Supply requested material to the current Leader clarification for one authorized task.")]
    async fn supplement_workspace_task(&self,Parameters(input):Parameters<SubmitMaterial>,Extension(parts):Extension<Parts>)
        ->Result<CallToolResult,ErrorData> {
        use crate::plan_api::{Clarify,ClarificationDecision};
        let identity=principal(&parts)?;
        let (_,applied)=stored(Arc::clone(&self.store),move |db,now|db.mcp_clarify_workspace(&identity,input.task_id,
            Clarify{expected_version:input.expected_plan_version,reply_key:input.request_key,
                decision:ClarificationDecision::ProvideBasis{basis_reference:input.basis_reference,note:input.note}},now))
            .await.map_err(tool_error)?;
        Ok(CallToolResult::structured(json!({"applied":applied})))
    }

    #[tool(description = "Submit a test request within the delegated workspace and project.")]
    async fn create_workspace_task(
        &self, Parameters(input):Parameters<CreateTask>, Extension(parts):Extension<Parts>,
    ) -> Result<CallToolResult,ErrorData> {
        let identity=principal(&parts)?;
        let (task,created)=stored(Arc::clone(&self.store),move |db,now| {
            db.mcp_intake_workspace(&identity,WorkspaceIntake{workspace_id:input.workspace_id,
                role_id:Some(if input.project_id.is_some(){RoleId::Leader}else{RoleId::Worker}),
                project_id:input.project_id,external_id:input.request_key,objective:input.objective},now)
        }).await.map_err(tool_error)?;
        Ok(CallToolResult::structured(json!({"task":task,"created":created})))
    }

    #[tool(
        description = "Read one task and its current business version within your authorized workspace scope."
    )]
    async fn get_workspace_task(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(request): Parameters<GetTask>,
    ) -> Result<CallToolResult, ErrorData> {
        let identity = principal(&parts)?;
        let document = stored(Arc::clone(&self.store), move |db, now| {
            db.authorize_workspace_mcp_task(&identity, request.task_id, TASK_READ, now)?;
            let task = db.get_workspace_task(&identity.principal_id, request.task_id)?;
            let version = db.workspace_task_business_version(request.task_id)?;
            Ok(json!({"task": task, "business_version": version}))
        })
        .await
        .map_err(tool_error)?;
        Ok(CallToolResult::structured(document))
    }

    #[tool(
        description = "List up to 100 authorized tasks in one explicitly authorized workspace or project."
    )]
    async fn list_workspace_tasks(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(request): Parameters<ListTasks>,
    ) -> Result<CallToolResult, ErrorData> {
        let identity = principal(&parts)?;
        let (tasks, next) = stored(Arc::clone(&self.store), move |db, now| {
            let ids = db.list_workspace_mcp_tasks(
                &identity,
                &request.workspace_id,
                request.project_id.as_deref(),
                request.after_task_id,
                now,
            )?;
            let next = if ids.len() == 100 {
                ids.last().copied()
            } else {
                None
            };
            let tasks = ids
                .into_iter()
                .map(|id| db.get_workspace_task(&identity.principal_id, id))
                .collect::<Result<Vec<_>, _>>()?;
            Ok((tasks, next))
        })
        .await
        .map_err(tool_error)?;
        Ok(CallToolResult::structured(
            json!({"tasks": tasks, "next_after_task_id": next}),
        ))
    }

    #[tool(
        description = "Read one archived evidence attachment with separate current evidence permission."
    )]
    async fn get_workspace_evidence(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(request): Parameters<GetEvidence>,
    ) -> Result<CallToolResult, ErrorData> {
        let identity = principal(&parts)?;
        let content = stored(Arc::clone(&self.store), move |db, now| {
            db.authorize_workspace_mcp_evidence(
                &identity,
                request.task_id,
                request.attempt_id,
                now,
            )?;
            let content =
                db.workspace_read_mcp_evidence(&identity.principal_id,request.task_id,request.attempt_id,&request.digest,now)?;
            Ok(serde_json::from_slice::<serde_json::Value>(&content)?)
        })
        .await
        .map_err(tool_error)?;
        Ok(CallToolResult::structured(json!({"evidence": content})))
    }

    #[tool(
        description = "Register a pending human confirmation for an explicitly classified task action. This tool makes no business change."
    )]
    async fn request_workspace_confirmation(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(request): Parameters<RequestConfirmation>,
    ) -> Result<CallToolResult, ErrorData> {
        let identity = principal(&parts)?;
        let pending = stored(Arc::clone(&self.store), move |db, now| {
            db.request_workspace_mcp_confirmation(
                &identity,
                ActionRequest {
                    task_id: request.task_id,
                    action: request.action,
                    request_key: request.request_key,
                    input_sha256: request.input_sha256,
                    expected_business_version: request.expected_business_version,
                },
                now,
            )
        })
        .await
        .map_err(tool_error)?;
        Ok(CallToolResult::structured(json!({"confirmation": pending})))
    }
}

#[tool_handler]
impl ServerHandler for WorkspaceTools {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build()).with_server_info(
            Implementation::new("ABTS local workspace tools", env!("CARGO_PKG_VERSION")),
        )
    }

    fn supported_protocol_versions(&self) -> Cow<'static, [ProtocolVersion]> {
        static VERSIONS: [ProtocolVersion; 1] = [ProtocolVersion::V_2025_11_25];
        Cow::Borrowed(&VERSIONS)
    }
}

#[derive(Clone)]
struct TransportAuth {
    store: SharedStore,
    sessions: Arc<Mutex<HashMap<String, SessionIdentity>>>,
}

struct SessionIdentity {
    identity: McpIdentity,
    last_seen: Instant,
}

async fn authenticate(
    State(state): State<TransportAuth>,
    mut request: Request,
    next: Next,
) -> Result<Response, Error> {
    let token = bearer(request.headers())?;
    let identity = stored(Arc::clone(&state.store), move |db, now| {
        db.authenticate_mcp_workspace(&token, now)
    })
    .await?;
    let session_id = request
        .headers()
        .get(SESSION_HEADER)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    let method = request.method().clone();
    if session_id.is_none() && method == Method::POST {
        let (parts, body) = request.into_parts();
        let bytes = to_bytes(body, 16 * 1024)
            .await
            .map_err(|_| Error::BadRequest("workspace MCP request exceeds the body limit"))?;
        let initialize: serde_json::Value = serde_json::from_slice(&bytes)
            .map_err(|_| Error::BadRequest("invalid workspace MCP request"))?;
        if initialize["method"] != "initialize"
            || initialize["params"]["protocolVersion"] != "2025-11-25"
        {
            return Err(Error::BadRequest(
                "workspace MCP requires a stateful 2025-11-25 session",
            ));
        }
        request = Request::from_parts(parts, Body::from(bytes));
    }
    {
        let mut sessions = state
            .sessions
            .lock()
            .map_err(|_| Error::Internal("MCP session identity lock poisoned".into()))?;
        sessions.retain(|_, entry| entry.last_seen.elapsed() < SESSION_IDLE_LIMIT);
        if let Some(id) = &session_id {
            let entry = sessions.get_mut(id).ok_or(Error::NotFound)?;
            if entry.identity != identity {
                return Err(Error::NotFound);
            }
            entry.last_seen = Instant::now();
        } else if sessions.len() >= 256 {
            return Err(Error::Conflict("workspace MCP session limit reached"));
        }
    }
    request.extensions_mut().insert(identity.clone());
    let response = next.run(request).await;
    if response.status().is_success() {
        let mut sessions = state
            .sessions
            .lock()
            .map_err(|_| Error::Internal("MCP session identity lock poisoned".into()))?;
        if method == Method::DELETE {
            if let Some(id) = &session_id {
                sessions.remove(id);
            }
        } else if session_id.is_none()
            && let Some(id) = response
                .headers()
                .get(SESSION_HEADER)
                .and_then(|value| value.to_str().ok())
        {
            sessions.insert(
                id.to_owned(),
                SessionIdentity {
                    identity,
                    last_seen: Instant::now(),
                },
            );
        }
    }
    Ok(response)
}

pub(crate) fn workspace_routes(store: SharedStore) -> Router<SharedStore> {
    let tools = WorkspaceTools {
        store: Arc::clone(&store),
    };
    let config = StreamableHttpServerConfig::default()
        .with_allowed_hosts(["localhost", "127.0.0.1", "::1"])
        .enforce_origin_validation()
        .with_max_request_body_bytes(16 * 1024)
        .with_legacy_session_mode(true);
    let service = StreamableHttpService::new(
        move || Ok(tools.clone()),
        LocalSessionManager::default().into(),
        config,
    );
    let transport_auth = TransportAuth {
        store,
        sessions: Arc::new(Mutex::new(HashMap::new())),
    };
    Router::new()
        .route_service("/mcp/workspace", service)
        .route_layer(middleware::from_fn_with_state(transport_auth, authenticate))
}
