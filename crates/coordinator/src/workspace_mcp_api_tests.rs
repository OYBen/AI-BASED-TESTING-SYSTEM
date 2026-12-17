use std::time::Duration;

use reqwest::{Client, StatusCode};
use serde_json::{Value, json};

use super::*;
use crate::{
    evidence::digest,
    human_api::HumanPolicy,
    model::{Intake, RoleId},
    store::{Store, workspace_auth::TASK_LIST, workspace_scope::ConfirmWorkspaceMapping},
    workspace_auth_api,
};

const ADMIN: &str = "test-workspace-fixture-admin-token-00001";
const USER: &str = "test-workspace-workbench-user-token-00001";
const APPROVER: &str = "test-workspace-workbench-approver-token-00001";
const MCP: &str = "test-workspace-mcp-user-token-00001";
const BAD_AUDIENCE: &str = "test-workspace-mcp-wrong-audience-token-00001";
const SERVICE: &str = "test-workspace-mcp-service-token-00001";
const BRIDGE: &str = "test-workspace-dingtalk-bridge-token-00001";

async fn enroll(http: &Client, base: &str, command: Value) {
    let response = http
        .post(format!("{base}/v1/workspace-auth/local-enrollment"))
        .bearer_auth(ADMIN)
        .json(&json!({"reason":"isolated local acceptance fixture","enrollment":command}))
        .send()
        .await
        .unwrap();
    assert_eq!(
        response.status(),
        StatusCode::NO_CONTENT,
        "{}",
        response.text().await.unwrap()
    );
}

async fn rpc(
    client: &Client,
    endpoint: &str,
    token: &str,
    session: Option<&str>,
    message: Value,
) -> (StatusCode, Option<String>, Value) {
    let mut request = client
        .post(endpoint)
        .bearer_auth(token)
        .header("accept", "application/json, text/event-stream")
        .header("mcp-protocol-version", "2025-11-25");
    if let Some(session) = session {
        request = request.header("mcp-session-id", session);
    }
    let response = request.json(&message).send().await.unwrap();
    let status = response.status();
    let session = response
        .headers()
        .get("mcp-session-id")
        .map(|value| value.to_str().unwrap().to_owned());
    let text = response.text().await.unwrap();
    let body = serde_json::from_str(&text).unwrap_or_else(|_| {
        text.lines()
            .filter_map(|line| line.strip_prefix("data: "))
            .filter_map(|line| serde_json::from_str(line).ok())
            .next_back()
            .unwrap_or(Value::Null)
    });
    (status, session, body)
}

fn call(name: &str, args: Value) -> Value {
    json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":name,"arguments":args}})
}

fn initialize() -> Value {
    json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
        "protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"local-client","version":"1"}
    }})
}

#[tokio::test]
async fn current_delegation_is_enforced_in_the_same_streamable_http_session() {
    let temp = tempfile::tempdir().unwrap();
    let mut store = Store::open(
        &temp.path().join("coordinator.sqlite"),
        temp.path().join("evidence"),
    )
    .unwrap();
    let mut ids = Vec::new();
    for (legacy, project) in [("old-alpha", "alpha"), ("old-beta", "beta")] {
        let (task, _) = store
            .intake(
                Intake {
                    project_id: legacy.into(),
                    source: "local-auth-test".into(),
                    external_id: legacy.into(),
                    objective: format!("Synthetic task for {project}"),
                    role_id: RoleId::Worker,
                },
                1,
            )
            .unwrap();
        store
            .confirm_workspace_mapping(
                ConfirmWorkspaceMapping {
                    workspace_id: "space".into(),
                    organization_id: "org".into(),
                    project_id: project.into(),
                    legacy_project_id: legacy.into(),
                    delivery_type: "iteration".into(),
                },
                2,
            )
            .unwrap();
        ids.push(task.id);
    }
    let [alpha, beta]: &[i64; 2] = ids.as_slice().try_into().unwrap();
    let archived = br#"{"assertion":"synthetic passed"}"#;
    let archive_digest = digest(archived);
    crate::evidence::publish(
        &temp.path().join("evidence"),
        100,
        &archive_digest,
        archived,
    )
    .unwrap();
    let fixture_db = rusqlite::Connection::open(temp.path().join("coordinator.sqlite")).unwrap();
    fixture_db.execute(
        "INSERT INTO attempts (id, task_id, runner_id, generation, lease_expires_at, status, evidence)
         VALUES (100, ?1, 'synthetic-runner', 1, 1, 'submitted', ?2)",
        rusqlite::params![alpha, json!([{"digest":archive_digest,"reference":format!("{archive_digest}.json")}]).to_string()],
    ).unwrap();
    fixture_db.execute(
        "INSERT INTO evidence_uploads (attempt_id, digest, size_bytes, uploaded_at) VALUES (100, ?1, ?2, 1)",
        rusqlite::params![archive_digest, archived.len()],
    ).unwrap();
    let store = Arc::new(Mutex::new(store));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let mcp_endpoint = format!("{base}/mcp/workspace");
    let human_policy = Arc::new(HumanPolicy::new(
        true,
        "legacy".into(),
        None,
        None,
        None,
        &[],
    ));
    let router = workspace_routes(Arc::clone(&store))
        .merge(workspace_auth_api::routes(Some(ADMIN.into())))
        .layer(axum::Extension(human_policy))
        .with_state(Arc::clone(&store));
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let http = Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(4))
        .build()
        .unwrap();
    let expiry = crate::unix_seconds().unwrap() + 600;
    for (id, kind) in [
        ("principal", "person"),
        ("approver", "person"),
        ("service", "service"),
    ] {
        enroll(
            &http,
            &base,
            json!({"operation":"principal","principal_id":id,"kind":kind}),
        )
        .await;
    }
    for (principal, channel, issuer, tenant, subject) in [
        (
            "principal",
            "workbench",
            "local-idp",
            "local-tenant",
            "gui-user",
        ),
        (
            "approver",
            "workbench",
            "local-idp",
            "local-tenant",
            "gui-approver",
        ),
        (
            "principal",
            "mcp_user",
            "local-idp",
            "local-tenant",
            "mcp-subject",
        ),
        (
            "service",
            "mcp_service",
            "local-idp",
            "local-tenant",
            "bot-service",
        ),
        (
            "principal",
            "dingtalk",
            "fixture-app",
            "fixture-corp",
            "fixture-staff",
        ),
    ] {
        enroll(
            &http,
            &base,
            json!({
                "operation":"identity","principal_id":principal,"channel":channel,
                "issuer":issuer,"tenant":tenant,"subject":subject
            }),
        )
        .await;
    }
    for (principal, project, kind, id, action) in [
        ("principal", "alpha", "task", alpha.to_string(), TASK_READ),
        ("principal", "beta", "task", beta.to_string(), TASK_READ),
        ("principal", "alpha", "project", "alpha".into(), TASK_LIST),
        (
            "principal",
            "alpha",
            "task",
            alpha.to_string(),
            "acceptance.finalize",
        ),
        (
            "principal",
            "alpha",
            "project",
            "alpha".into(),
            "task.create",
        ),
        (
            "approver",
            "alpha",
            "task",
            alpha.to_string(),
            "acceptance.finalize.confirm",
        ),
        ("service", "alpha", "task", alpha.to_string(), TASK_READ),
        (
            "service",
            "alpha",
            "task",
            alpha.to_string(),
            "acceptance.finalize",
        ),
    ] {
        enroll(&http, &base, json!({
            "operation":"permission","principal_id":principal,"workspace_id":"space","project_id":project,
            "object_kind":kind,"object_id":id,"action":action
        })).await;
    }
    enroll(&http, &base, json!({
        "operation":"delegation","grant_id":"grant-1","principal_id":"principal","client_id":"client-a",
        "workspace_id":"space","project_id":"alpha","expires_at":expiry,
        "actions":["task.read","task.list","task.evidence.read","acceptance.finalize"]
    })).await;
    for (token, channel, audience, subject, client, grant) in [
        (
            USER,
            "workbench",
            "abts-workbench-local",
            "gui-user",
            None,
            None,
        ),
        (
            APPROVER,
            "workbench",
            "abts-workbench-local",
            "gui-approver",
            None,
            None,
        ),
        (
            MCP,
            "mcp_user",
            "abts-mcp-workspace-local",
            "mcp-subject",
            Some("client-a"),
            Some("grant-1"),
        ),
        (
            BAD_AUDIENCE,
            "mcp_user",
            "unexpected-resource",
            "mcp-subject",
            Some("client-a"),
            Some("grant-1"),
        ),
        (
            SERVICE,
            "mcp_service",
            "abts-mcp-workspace-local",
            "bot-service",
            Some("bot-client"),
            None,
        ),
    ] {
        enroll(&http, &base, json!({
            "operation":"token","token_sha256":digest(token.as_bytes()),"channel":channel,"issuer":"local-idp",
            "tenant":"local-tenant","subject":subject,"audience":audience,"client_id":client,
            "grant_id":grant,"expires_at":expiry
        })).await;
    }
    enroll(&http, &base, json!({
        "operation":"ding_talk_bridge","token_sha256":digest(BRIDGE.as_bytes()),"app_id":"fixture-app",
        "corp_id":"fixture-corp","expires_at":expiry
    })).await;
    enroll(
        &http,
        &base,
        json!({
            "operation":"ding_talk_conversation","app_id":"fixture-app","corp_id":"fixture-corp",
            "conversation_id":"fixture-chat","workspace_id":"space","project_id":"alpha"
        }),
    )
    .await;
    enroll(
        &http,
        &base,
        json!({
            "operation":"set_action_rule","workspace_id":"space","action":"acceptance.finalize",
            "mode":"confirmation_required","expected_version":0
        }),
    )
    .await;
    let workbench = http
        .get(format!("{base}/v1/workbench/workspace-tasks/{alpha}"))
        .bearer_auth(USER)
        .send()
        .await
        .unwrap();
    assert_eq!(workbench.status(), StatusCode::OK);
    let workbench = workbench.json::<Value>().await.unwrap();
    assert_eq!(workbench["principal_id"], "principal");

    let bridge = format!("{base}/v1/workspace-dingtalk/intake");
    let bridged_request = |sender: &str| {
        json!({
            "caller":{"corp_id":"fixture-corp","conversation_id":"fixture-chat","sender_staff_id":sender},
            "message_id":"local-message","objective":"Local synthetic DingTalk scope"
        })
    };
    let denied = http
        .post(&bridge)
        .bearer_auth(BRIDGE)
        .json(&bridged_request("unexpected-staff"))
        .send()
        .await
        .unwrap();
    assert_eq!(denied.status(), StatusCode::FORBIDDEN);
    let bridged = http
        .post(&bridge)
        .bearer_auth(BRIDGE)
        .json(&bridged_request("fixture-staff"))
        .send()
        .await
        .unwrap();
    assert_eq!(
        bridged.status(),
        StatusCode::CREATED,
        "{}",
        bridged.text().await.unwrap()
    );

    assert_eq!(
        rpc(&http, &mcp_endpoint, BAD_AUDIENCE, None, initialize())
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );
    let (status, session, _) = rpc(&http, &mcp_endpoint, MCP, None, initialize()).await;
    assert_eq!(status, StatusCode::OK);
    let session = session.expect("MCP must return a real session ID");
    let notification = json!({"jsonrpc":"2.0","method":"notifications/initialized"});
    assert_eq!(
        rpc(
            &http,
            &mcp_endpoint,
            MCP,
            Some(&session),
            notification.clone()
        )
        .await
        .0,
        StatusCode::ACCEPTED
    );
    let query = call("get_workspace_task", json!({"task_id":alpha}));
    let (_, _, output) = rpc(&http, &mcp_endpoint, MCP, Some(&session), query.clone()).await;
    let payload = &output["result"]["structuredContent"];
    assert_eq!(payload["task"]["id"], *alpha, "{output}");
    assert_eq!(payload["business_version"], workbench["business_version"]);
    let denied = rpc(
        &http,
        &mcp_endpoint,
        MCP,
        Some(&session),
        call("get_workspace_task", json!({"task_id":beta})),
    )
    .await
    .2;
    assert!(denied.get("error").is_some(), "{denied}");
    let listing = call(
        "list_workspace_tasks",
        json!({"workspace_id":"space","project_id":"alpha"}),
    );
    let list_before = rpc(&http, &mcp_endpoint, MCP, Some(&session), listing.clone())
        .await
        .2;
    assert_eq!(
        list_before["result"]["structuredContent"]["tasks"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let evidence = call(
        "get_workspace_evidence",
        json!({"task_id":alpha,"attempt_id":100,"digest":archive_digest}),
    );
    let unauthorized_evidence = rpc(&http, &mcp_endpoint, MCP, Some(&session), evidence.clone())
        .await
        .2;
    assert!(
        unauthorized_evidence.get("error").is_some(),
        "{unauthorized_evidence}"
    );
    enroll(&http, &base, json!({
        "operation":"permission","principal_id":"principal","workspace_id":"space","project_id":"alpha",
        "object_kind":"task","object_id":alpha.to_string(),"action":"task.evidence.read"
    })).await;
    let allowed_evidence = rpc(&http, &mcp_endpoint, MCP, Some(&session), evidence.clone())
        .await
        .2;
    assert_eq!(
        allowed_evidence["result"]["structuredContent"]["evidence"]["assertion"],
        "synthetic passed"
    );

    let input = digest(b"synthetic action inputs");
    let pending_call = call(
        "request_workspace_confirmation",
        json!({
            "task_id":alpha,"action":"acceptance.finalize","request_key":"confirm-1","input_sha256":input,
            "expected_business_version":payload["business_version"]
        }),
    );
    let pending = rpc(
        &http,
        &mcp_endpoint,
        MCP,
        Some(&session),
        pending_call.clone(),
    )
    .await
    .2;
    let pending_id = pending["result"]["structuredContent"]["confirmation"]["id"]
        .as_i64()
        .expect(&pending.to_string());
    let status_using_another_identity =
        rpc(&http, &mcp_endpoint, SERVICE, Some(&session), query.clone())
            .await
            .0;
    assert_eq!(status_using_another_identity, StatusCode::NOT_FOUND);
    let service_session = rpc(&http, &mcp_endpoint, SERVICE, None, initialize())
        .await
        .1
        .unwrap();
    assert_eq!(
        rpc(
            &http,
            &mcp_endpoint,
            SERVICE,
            Some(&service_session),
            notification
        )
        .await
        .0,
        StatusCode::ACCEPTED
    );
    let service_read = rpc(
        &http,
        &mcp_endpoint,
        SERVICE,
        Some(&service_session),
        query.clone(),
    )
    .await
    .2;
    assert_eq!(
        service_read["result"]["structuredContent"]["task"]["id"],
        *alpha
    );
    let service_denied = rpc(
        &http,
        &mcp_endpoint,
        SERVICE,
        Some(&service_session),
        pending_call,
    )
    .await
    .2;
    assert!(service_denied.get("error").is_some());

    let response = http
        .post(format!("{base}/v1/mcp/delegations/grant-1/revoke"))
        .bearer_auth(USER)
        .json(&json!({"expected_version":1, "reason":"fixture revocation"}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.json::<Value>().await.unwrap()["version"], 2);
    for message in [query, listing, evidence] {
        let (status, _, _) = rpc(&http, &mcp_endpoint, MCP, Some(&session), message).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
    }
    let attempt_confirmation = http
        .post(format!(
            "{base}/v1/workbench/mcp-confirmations/{pending_id}/confirm"
        ))
        .bearer_auth(APPROVER)
        .json(&json!({"expected_input_sha256":input, "reason":"fixture decision"}))
        .send()
        .await
        .unwrap();
    assert!(attempt_confirmation.status().is_client_error());
    let confirmation_status: String = fixture_db
        .query_row(
            "SELECT status FROM workspace_action_confirmations WHERE id = ?1",
            [pending_id],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(confirmation_status, "invalidated");
    let allowed_read: i64 = fixture_db.query_row(
        "SELECT count(*) FROM workspace_authorization_audit
         WHERE grant_id='grant-1' AND grant_version=1 AND principal_id='principal' AND client_id='client-a'
           AND outcome='allowed' AND action='task.evidence.read' AND object_version=1",
        [], |row| row.get(0),
    ).unwrap();
    assert_eq!(allowed_read, 1);
    let denied_requests: i64 = fixture_db.query_row(
        "SELECT count(*) FROM workspace_authorization_audit
         WHERE grant_id='grant-1' AND grant_version=2 AND principal_id='principal' AND client_id='client-a'
           AND outcome='denied' AND action='mcp.request'",
        [], |row| row.get(0),
    ).unwrap();
    assert_eq!(denied_requests, 3);
    server.abort();
}
