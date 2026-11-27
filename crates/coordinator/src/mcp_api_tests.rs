use std::{sync::Mutex, time::Duration};

use reqwest::{Client, StatusCode};
use serde_json::{Value, json};

use super::*;
use crate::store::Store;

const FIXTURE_TOKEN: &str = "local-mcp-fixture-only";

struct LoopbackMcp {
    client: Client,
    endpoint: String,
    server: tokio::task::JoinHandle<()>,
}

impl LoopbackMcp {
    async fn open(store: SharedStore, project: &str) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}/mcp", listener.local_addr().unwrap());
        let router = routes(
            Arc::clone(&store),
            Some(FIXTURE_TOKEN.into()),
            Some(project.into()),
        )
        .with_state(store);
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let client = Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(3))
            .build()
            .unwrap();
        Self {
            client,
            endpoint,
            server,
        }
    }

    fn post(&self, request: &Value) -> reqwest::RequestBuilder {
        self.client
            .post(&self.endpoint)
            .header("accept", "application/json, text/event-stream")
            .header("mcp-protocol-version", "2025-11-25")
            .json(request)
    }

    async fn rpc(&self, method: &str, params: Value) -> Value {
        let request = json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params });
        let response = self
            .post(&request)
            .bearer_auth(FIXTURE_TOKEN)
            .send()
            .await
            .unwrap();
        let status = response.status();
        let text = response.text().await.unwrap();
        assert!(
            status.is_success(),
            "unexpected fixture MCP HTTP status {status}: {text}"
        );
        serde_json::from_str(&text).unwrap()
    }

    async fn tool(&self, name: &str, args: Value) -> Value {
        self.rpc("tools/call", json!({ "name": name, "arguments": args }))
            .await
    }
}

impl Drop for LoopbackMcp {
    fn drop(&mut self) {
        self.server.abort();
    }
}

fn result(reply: &Value) -> &Value {
    assert!(
        reply.get("error").is_none(),
        "unexpected MCP error: {reply}"
    );
    assert_ne!(
        reply["result"]["isError"], true,
        "unexpected MCP tool error: {reply}"
    );
    &reply["result"]["structuredContent"]
}

fn rejected(reply: &Value) -> bool {
    reply.get("error").is_some() || reply["result"]["isError"] == true
}

#[tokio::test]
async fn streamable_http_requires_token_and_scopes_synthetic_intake_and_lookup() {
    let temporary = tempfile::tempdir().unwrap();
    let mut store = Store::open(
        &temporary.path().join("coordinator.sqlite"),
        temporary.path().join("evidence"),
    )
    .unwrap();
    let (non_mcp, _) = store
        .intake(
            Intake {
                project_id: "fixture-alpha".into(),
                source: "fixture-direct".into(),
                external_id: "direct-1".into(),
                objective: "unrelated local mock task".into(),
                role_id: RoleId::Worker,
            },
            1,
        )
        .unwrap();
    let store = Arc::new(Mutex::new(store));
    let alpha = LoopbackMcp::open(Arc::clone(&store), "fixture-alpha").await;
    let beta = LoopbackMcp::open(store, "fixture-beta").await;
    let unauthenticated = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" });
    let denied = alpha.post(&unauthenticated).send().await.unwrap();
    assert_eq!(denied.status(), StatusCode::UNAUTHORIZED);
    let denied = alpha
        .post(&unauthenticated)
        .bearer_auth(FIXTURE_TOKEN)
        .header("origin", "http://fixture.invalid")
        .send()
        .await
        .unwrap();
    assert!(denied.status().is_client_error());

    let initialized = alpha
        .rpc(
            "initialize",
            json!({
                "protocolVersion": "2025-11-25", "capabilities": {},
                "clientInfo": { "name": "local-fixture", "version": "1" }
            }),
        )
        .await;
    assert_eq!(initialized["result"]["protocolVersion"], "2025-11-25");
    let listing = alpha.rpc("tools/list", json!({})).await;
    let mut names: Vec<_> = listing["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    names.sort_unstable();
    assert_eq!(names, ["get_synthetic_task", "submit_synthetic_task"]);

    let args = json!({ "request_key": "same-key", "scenario": "normal" });
    let created = alpha.tool("submit_synthetic_task", args.clone()).await;
    let first = result(&created);
    assert_eq!(first["created"], true);
    assert_eq!(first["task"]["project_id"], "fixture-alpha");
    assert_eq!(first["task"]["role_id"], "test-worker");
    assert_eq!(first["task"]["status"], "received");
    let id = first["task"]["id"].as_i64().unwrap();

    let duplicate = alpha.tool("submit_synthetic_task", args.clone()).await;
    assert_eq!(result(&duplicate)["created"], false);
    assert_eq!(result(&duplicate)["task"]["id"], id);
    let scoped = beta.tool("submit_synthetic_task", args).await;
    assert_ne!(result(&scoped)["task"]["id"], id);
    assert_eq!(result(&scoped)["task"]["project_id"], "fixture-beta");

    let read = alpha
        .tool("get_synthetic_task", json!({ "task_id": id }))
        .await;
    assert_eq!(result(&read)["task"]["id"], id);
    assert!(rejected(
        &beta
            .tool("get_synthetic_task", json!({ "task_id": id }))
            .await
    ));
    assert!(rejected(
        &alpha
            .tool("get_synthetic_task", json!({ "task_id": non_mcp.id }))
            .await
    ));
    assert!(rejected(
        &alpha
            .tool(
                "submit_synthetic_task",
                json!({
                    "request_key": "same-key", "scenario": "violation"
                })
            )
            .await
    ));
    assert!(rejected(
        &alpha
            .tool(
                "submit_synthetic_task",
                json!({
                    "request_key": "new-key", "scenario": "normal", "project_id": "fixture-beta",
                    "role_id": "test-auditor"
                })
            )
            .await
    ));
}
