use std::sync::Arc;

use axum::{Router, middleware};
use rmcp::{
    ErrorData, ServerHandler,
    handler::server::wrapper::Parameters,
    model::{CallToolResult, Implementation, ServerCapabilities, ServerConfig},
    schemars, tool, tool_handler, tool_router,
    transport::streamable_http_server::{
        StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
    },
};
use serde::Deserialize;
use serde_json::json;

use crate::{
    SharedStore, authorize, evidence,
    model::{Error, Intake, RoleId},
    stored,
};

#[cfg(test)]
#[path = "mcp_api_tests.rs"]
mod tests;

pub(crate) const INTERNAL_SOURCE: &str = "mcp-synthetic";

#[path = "workspace_mcp_api.rs"]
mod workspace_mcp_api;
pub(crate) use workspace_mcp_api::workspace_routes;

#[derive(Deserialize, schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(rename_all = "snake_case")]
enum SyntheticScenario {
    Normal,
    Violation,
    Missing,
}

impl SyntheticScenario {
    fn objective(self) -> &'static str {
        match self {
            Self::Normal => "Synthetic refund fixture: normal",
            Self::Violation => "Synthetic refund fixture: violation",
            Self::Missing => "Synthetic refund fixture: missing",
        }
    }
}

#[derive(Deserialize, schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
struct SubmitSyntheticTask {
    /// Stable key scoped to the server-configured project.
    request_key: String,
    scenario: SyntheticScenario,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
struct GetSyntheticTask {
    task_id: i64,
}

#[derive(Clone)]
struct SyntheticTools {
    store: SharedStore,
    project_id: Arc<str>,
}

#[tool_router]
impl SyntheticTools {
    #[tool(description = "Submit one local synthetic refund fixture for the configured project.")]
    async fn submit_synthetic_task(
        &self,
        Parameters(request): Parameters<SubmitSyntheticTask>,
    ) -> Result<CallToolResult, ErrorData> {
        if request.request_key.is_empty()
            || request.request_key.len() > 128
            || !request.request_key.bytes().all(|byte| {
                byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.' | b':')
            })
        {
            return Err(ErrorData::invalid_params(
                "invalid synthetic request key",
                None,
            ));
        }
        let project_id = self.project_id.to_string();
        let identity = serde_json::to_vec(&[project_id.as_str(), request.request_key.as_str()])
            .map_err(|_| ErrorData::internal_error("could not encode synthetic key", None))?;
        let intake = Intake {
            project_id,
            source: INTERNAL_SOURCE.into(),
            external_id: evidence::digest(&identity),
            objective: request.scenario.objective().into(),
            role_id: RoleId::Worker,
        };
        let (task, created) = stored(Arc::clone(&self.store), move |db, now| {
            db.legacy_synthetic_mcp_allowed()?;
            db.intake(intake, now)
        })
        .await
        .map_err(tool_error)?;
        Ok(CallToolResult::structured(
            json!({ "task": task, "created": created }),
        ))
    }

    #[tool(description = "Read one synthetic refund fixture submitted through this MCP project.")]
    async fn get_synthetic_task(
        &self,
        Parameters(request): Parameters<GetSyntheticTask>,
    ) -> Result<CallToolResult, ErrorData> {
        if request.task_id <= 0 {
            return Err(ErrorData::invalid_params("invalid task ID", None));
        }
        let project_id = Arc::clone(&self.project_id);
        let task = stored(Arc::clone(&self.store), move |db, _| {
            db.legacy_synthetic_mcp_allowed()?;
            db.get_mcp_synthetic_task(request.task_id, &project_id)
        })
        .await
        .map_err(tool_error)?;
        Ok(CallToolResult::structured(json!({ "task": task })))
    }
}

#[tool_handler]
impl ServerHandler for SyntheticTools {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build()).with_server_info(
            Implementation::new("ABTS synthetic fixtures", env!("CARGO_PKG_VERSION")),
        )
    }
}

fn tool_error(error: Error) -> ErrorData {
    match error {
        Error::NotFound => ErrorData::invalid_params("synthetic task not found", None),
        Error::Unauthorized | Error::Forbidden(_) => {
            ErrorData::invalid_params("synthetic task authorization failed", None)
        }
        Error::Conflict(message) | Error::BadRequest(message) => {
            ErrorData::invalid_params(message, None)
        }
        Error::Unavailable(_) => ErrorData::internal_error("service unavailable", None),
        Error::Internal(details) => {
            eprintln!("MCP coordination error: {details}");
            ErrorData::internal_error("coordinator error", None)
        }
    }
}

pub(crate) fn routes(
    store: SharedStore,
    token: Option<Arc<str>>,
    project_id: Option<String>,
) -> Router<SharedStore> {
    let (Some(token), Some(project_id)) = (token, project_id) else {
        return Router::new();
    };
    let tools = SyntheticTools {
        store,
        project_id: project_id.into(),
    };
    let config = StreamableHttpServerConfig::default()
        .with_allowed_hosts(["localhost", "127.0.0.1", "::1"])
        .enforce_origin_validation()
        .with_max_request_body_bytes(16 * 1024)
        .with_legacy_session_mode(false)
        .with_json_response(true);
    let service = StreamableHttpService::new(
        move || Ok(tools.clone()),
        LocalSessionManager::default().into(),
        config,
    );
    Router::new()
        .route_service("/mcp", service)
        .route_layer(middleware::from_fn_with_state(token, authorize))
}
