use std::{sync::Mutex, time::Duration};

use reqwest::{Client, StatusCode};
use rusqlite::{Connection, params};
use serde_json::{Value, json};

use super::*;
use crate::{human_api::HumanPolicy, store::Store};

const ALPHA: &str = "local-fixture-alpha-runner-credential-only";
const BETA: &str = "local-fixture-beta-runner-credential-only";
const PEER: &str = "local-fixture-peer-runner-credential-only";
const LEGACY: &str = "old-local-fixture-token";
const ADMIN: &str = "fixture-runner-credential-admin";
const INSPECTOR: &str = "fixture-inspector";

fn binding(token: &str, runner_id: &str, project: &str) -> Value {
    json!({
        "token_sha256": evidence::digest(token.as_bytes()),
        "runner_id": runner_id, "projects": [project], "roles": ["test-worker"]
    })
}

#[test]
fn scoped_configuration_rejects_shared_credentials_and_private_fixture_mode() {
    let primary = binding(ALPHA, "alpha-node", "alpha-project");
    let repeated_runner =
        json!([primary.clone(), binding(BETA, "alpha-node", "beta-project")]).to_string();
    let repeated_token =
        json!([primary.clone(), binding(ALPHA, "beta-node", "beta-project")]).to_string();
    for invalid in [&repeated_runner, &repeated_token] {
        assert!(
            RunnerPolicy::parse_config(true, Some("project-required"), Some(invalid), None, &[])
                .is_err()
        );
    }
    let valid = json!([primary]).to_string();
    let alpha_service_token: Arc<str> = ALPHA.into();
    assert!(
        RunnerPolicy::parse_config(
            true,
            Some("project-required"),
            Some(&valid),
            None,
            &[Some(&alpha_service_token)]
        )
        .is_err()
    );
    assert!(
        RunnerPolicy::parse_config(false, Some("local-fixture"), None, Some(LEGACY.into()), &[])
            .is_err()
    );
    assert!(RunnerPolicy::parse_config(false, None, None, Some(LEGACY.into()), &[]).is_err());
    assert!(RunnerPolicy::parse_config(false, None, Some(&valid), None, &[]).is_ok());
}

struct Fixture {
    client: Client,
    origin: String,
    server: tokio::task::JoinHandle<()>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Fixture {
    async fn open(store: SharedStore, policy: RunnerPolicy) -> Self {
        let intake: Arc<str> = "fixture-intake".into();
        let policy = Arc::new(policy);
        let app = crate::router(
            Arc::clone(&store),
            Arc::clone(&intake),
            Arc::clone(&policy),
            Some(INSPECTOR.into()),
            None,
            None,
            None,
            None,
            Arc::new(HumanPolicy::new(true, intake, None, None, None, &[])),
            None,
            None,
        )
        .merge(crate::runner_revocation_api::routes(ADMIN.into(), policy).with_state(store));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(3))
            .build()
            .unwrap();
        Self {
            client,
            origin,
            server,
        }
    }

    async fn post(&self, token: &str, path: &str, request: Value) -> reqwest::Response {
        self.client
            .post(format!("{}{path}", self.origin))
            .bearer_auth(token)
            .json(&request)
            .send()
            .await
            .unwrap()
    }
}

fn ready(db: &Connection, project: &str, role: &str, key: &str) -> i64 {
    let manifest = json!({ "digest": evidence::digest(b"[]"), "assets": [] }).to_string();
    db.execute(
        "INSERT INTO tasks(project_id, source, external_id, objective, status, created_at, expectation, manifest, role_id)
         VALUES (?1, 'runner-auth-fixture', ?2, 'synthetic runner isolation', 'ready', 1,
             'fixture expectation', ?3, ?4)",
        params![project, key, manifest, role],
    ).unwrap();
    db.last_insert_rowid()
}

fn preexisting_attempt(db: &Connection, task: i64, role: &str) -> i64 {
    db.execute(
        "INSERT INTO attempts(task_id, runner_id, generation, lease_expires_at, status, role_id)
         VALUES (?1, 'alpha-node', 1, 9999999999, 'claimed', ?2)",
        params![task, role],
    )
    .unwrap();
    db.execute("UPDATE tasks SET status = 'claimed' WHERE id = ?1", [task])
        .unwrap();
    db.last_insert_rowid()
}

#[tokio::test]
async fn scoped_runner_reserves_its_project_and_cannot_reuse_another_binding_or_legacy_token() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("coordinator.sqlite");
    let store = Store::open(&path, temp.path().join("evidence")).unwrap();
    let db = Connection::open(path).unwrap();
    let beta_id = ready(&db, "beta-project", "test-worker", "beta-worker");
    let role_attempt = preexisting_attempt(
        &db,
        ready(&db, "alpha-project", "test-auditor", "old-auditor"),
        "test-auditor",
    );
    let project_attempt = preexisting_attempt(
        &db,
        ready(&db, "beta-project", "test-worker", "old-project"),
        "test-worker",
    );
    let alpha_id = ready(&db, "alpha-project", "test-worker", "alpha-worker");
    drop(db);

    let config = json!([
        binding(ALPHA, "alpha-node", "alpha-project"),
        binding(BETA, "beta-node", "beta-project"),
        binding(PEER, "peer-node", "alpha-project")
    ])
    .to_string();
    let policy = RunnerPolicy::parse_config(
        true,
        Some("project-required"),
        Some(&config),
        Some(LEGACY.into()),
        &[],
    )
    .unwrap();
    let api = Fixture::open(Arc::new(Mutex::new(store)), policy).await;
    let valid = json!({ "runner_id": "alpha-node", "role_ids": ["test-worker"], "manifest_envelope_version": 1 });
    for (token, payload, status) in [
        (
            ALPHA,
            json!({"runner_id":"beta-node", "manifest_envelope_version": 1}),
            StatusCode::FORBIDDEN,
        ),
        (
            ALPHA,
            json!({"runner_id":"alpha-node", "role_ids":["test-auditor"], "manifest_envelope_version": 1}),
            StatusCode::FORBIDDEN,
        ),
        (
            ALPHA,
            json!({"runner_id":"alpha-node"}),
            StatusCode::BAD_REQUEST,
        ),
        (LEGACY, valid.clone(), StatusCode::UNAUTHORIZED),
    ] {
        assert_eq!(
            api.post(token, "/v1/claims", payload).await.status(),
            status
        );
    }
    let claim = api.post(ALPHA, "/v1/claims", valid).await;
    assert_eq!(claim.status(), StatusCode::OK);
    let claim = claim.json::<Value>().await.unwrap();
    assert_eq!(claim["task_id"], alpha_id);
    assert_eq!(claim["project_id"], "alpha-project");
    assert_eq!(claim["manifest"]["envelope"]["schema_version"], 1);
    let attempt = claim["attempt_id"].as_i64().unwrap();
    let fence = json!({ "runner_id": "alpha-node", "role_id": "test-worker", "generation": claim["generation"] });
    for denied in [BETA, PEER] {
        for suffix in [
            "renew".to_string(),
            "evidence".into(),
            "submit".into(),
            format!("review-inputs/{}", "0".repeat(64)),
            format!("asset-inputs/{}", "0".repeat(64)),
        ] {
            assert_eq!(
                api.post(
                    denied,
                    &format!("/v1/attempts/{attempt}/{suffix}"),
                    fence.clone()
                )
                .await
                .status(),
                StatusCode::NOT_FOUND
            );
        }
    }
    for denied in [role_attempt, project_attempt] {
        assert_eq!(
            api.post(
                ALPHA,
                &format!("/v1/attempts/{denied}/renew"),
                fence.clone()
            )
            .await
            .status(),
            StatusCode::NOT_FOUND
        );
    }
    assert_eq!(
        api.post(
            ALPHA,
            &format!("/v1/attempts/{attempt}/renew"),
            fence.clone()
        )
        .await
        .status(),
        StatusCode::OK
    );
    assert_eq!(
        api.post(
            ALPHA,
            &format!("/v1/attempts/{attempt}/stop-confirmed"),
            fence
        )
        .await
        .status(),
        StatusCode::UNAUTHORIZED
    );
    let beta = api
        .post(
            BETA,
            "/v1/claims",
            json!({ "runner_id": "beta-node", "manifest_envelope_version": 1 }),
        )
        .await;
    assert_eq!(beta.status(), StatusCode::OK);
    assert_eq!(beta.json::<Value>().await.unwrap()["task_id"], beta_id);
}

#[tokio::test]
async fn runner_credential_revocation_fences_attempts_and_requires_inspector_exit() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("coordinator.sqlite");
    let store = Store::open(&path, temp.path().join("evidence")).unwrap();
    let db = Connection::open(&path).unwrap();
    let first = ready(&db, "alpha-project", "test-worker", "alpha-first");
    let second = ready(&db, "alpha-project", "test-worker", "alpha-second");
    let peer = ready(&db, "peer-project", "test-worker", "peer");
    let now = crate::unix_seconds().unwrap();
    let expiry = now + 20;
    let mut alpha_binding = binding(ALPHA, "alpha-node", "alpha-project");
    alpha_binding["expires_at"] = expiry.into();
    let mut beta_binding = binding(BETA, "beta-node", "beta-project");
    beta_binding["expires_at"] = now.into();
    let config = json!([
        alpha_binding,
        beta_binding,
        binding(PEER, "peer-node", "peer-project")
    ]);
    let policy = || {
        RunnerPolicy::parse_config(
            true,
            Some("project-required"),
            Some(&config.to_string()),
            None,
            &[],
        )
        .unwrap()
    };
    let api = Fixture::open(Arc::new(Mutex::new(store)), policy()).await;
    let request = |runner| json!({"runner_id":runner,"manifest_envelope_version":1});
    assert_eq!(
        api.post(BETA, "/v1/claims", request("beta-node"))
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let first_claim: Value = api
        .post(ALPHA, "/v1/claims", request("alpha-node"))
        .await
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let second_claim: Value = api
        .post(ALPHA, "/v1/claims", request("alpha-node"))
        .await
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let peer_claim: Value = api
        .post(PEER, "/v1/claims", request("peer-node"))
        .await
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(first_claim["task_id"], first);
    assert_eq!(second_claim["task_id"], second);
    assert_eq!(peer_claim["task_id"], peer);
    assert_eq!(first_claim["lease_expires_at"], expiry);
    let first_attempt = first_claim["attempt_id"].as_i64().unwrap();
    let second_attempt = second_claim["attempt_id"].as_i64().unwrap();
    let peer_attempt = peer_claim["attempt_id"].as_i64().unwrap();
    let first_fence = json!({"runner_id":"alpha-node","generation":first_claim["generation"],"role_id":"test-worker"});
    let renew = api
        .post(
            ALPHA,
            &format!("/v1/attempts/{first_attempt}/renew"),
            first_fence.clone(),
        )
        .await;
    assert_eq!(renew.status(), StatusCode::OK);
    assert_eq!(
        renew.json::<Value>().await.unwrap()["lease_expires_at"],
        expiry
    );
    let manifest = &first_claim["manifest"];
    assert_eq!(api.post(ALPHA, &format!("/v1/attempts/{first_attempt}/loaded"), json!({
        "runner_id":"alpha-node","generation":first_claim["generation"],"role_id":"test-worker",
        "workspace_id":"alpha-credential-live", "manifest_digest":manifest["digest"], "assets":manifest["assets"],
        "manifest_id":manifest["envelope"]["manifest_id"],
        "manifest_envelope_digest":manifest["envelope"]["integrity_digest"]
    })).await.status(), StatusCode::NO_CONTENT);
    assert_eq!(
        api.post(
            ALPHA,
            &format!("/v1/attempts/{first_attempt}/start"),
            first_fence.clone()
        )
        .await
        .status(),
        StatusCode::NO_CONTENT
    );

    let route = "/v1/runner-auth/credentials/revoke";
    let revoke = json!({"token_sha256":evidence::digest(ALPHA.as_bytes()),"reason":"synthetic credential retirement"});
    assert_eq!(
        api.post(ALPHA, route, revoke.clone()).await.status(),
        StatusCode::UNAUTHORIZED
    );
    let response = api.post(ADMIN, route, revoke.clone()).await;
    assert_eq!(response.status(), StatusCode::CREATED);
    let revoked: Value = response.json().await.unwrap();
    assert_eq!(
        revoked["fenced_attempt_ids"],
        json!([first_attempt, second_attempt])
    );
    assert!(!revoked.to_string().contains(ALPHA));
    for suffix in [
        "renew",
        "loaded",
        "load-failed",
        "start",
        "checkpoint",
        "evidence",
        "submit",
    ] {
        assert_eq!(
            api.post(
                ALPHA,
                &format!("/v1/attempts/{first_attempt}/{suffix}"),
                first_fence.clone()
            )
            .await
            .status(),
            StatusCode::UNAUTHORIZED
        );
    }
    assert_eq!(
        api.post(ALPHA, "/v1/claims", request("alpha-node"))
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let status = |task| {
        db.query_row("SELECT status FROM tasks WHERE id = ?1", [task], |row| {
            row.get::<_, String>(0)
        })
        .unwrap()
    };
    assert_eq!(status(first), "stop_pending");
    assert_eq!(status(second), "stop_pending");
    assert_eq!(status(peer), "claimed");
    assert_eq!(
        api.post(
            PEER,
            &format!("/v1/attempts/{peer_attempt}/renew"),
            json!({"runner_id":"peer-node","generation":peer_claim["generation"]})
        )
        .await
        .status(),
        StatusCode::OK
    );
    let mut receipt = json!({
        "inspector_id":"alpha-inspector", "runner_id":"alpha-node", "attempt_id":first_attempt,
        "generation":first_claim["generation"],"role_id":"test-worker","workspace_id":"alpha-credential-live",
        "sequence":1, "observed_at":crate::unix_seconds().unwrap(),
        "exit_observed":false,"observation":"fixture supervisor awaiting exit"
    });
    assert_eq!(
        api.post(
            INSPECTOR,
            &format!("/v1/attempts/{first_attempt}/stop-confirmed"),
            receipt.clone()
        )
        .await
        .status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        api.post(
            INSPECTOR,
            "/v1/inspector/nodes",
            json!({
                "inspector_id":"alpha-inspector","runner_id":"alpha-node"
            })
        )
        .await
        .status(),
        StatusCode::CREATED
    );
    let commands: Vec<Value> = api
        .client
        .get(format!(
            "{}/v1/inspector/nodes/alpha-inspector/commands",
            api.origin
        ))
        .bearer_auth(INSPECTOR)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(commands.len(), 2);
    assert_eq!(commands[0]["attempt_id"], first_attempt);
    let command = format!("/v1/inspector/commands/{}/receipt", commands[0]["id"]);
    assert_eq!(
        api.post(INSPECTOR, &command, receipt.clone())
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(status(first), "stop_pending");
    receipt["sequence"] = 2.into();
    receipt["exit_observed"] = true.into();
    receipt["observation"] = "fixture supervisor observed exit".into();
    assert_eq!(
        api.post(INSPECTOR, &command, receipt).await.status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(status(first), "stopped");
    assert_eq!(status(second), "stop_pending");

    drop(api);
    let restarted = Store::open(&path, temp.path().join("evidence")).unwrap();
    let api = Fixture::open(Arc::new(Mutex::new(restarted)), policy()).await;
    assert_eq!(
        api.post(ALPHA, "/v1/claims", request("alpha-node"))
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let replay = api.post(ADMIN, route, revoke.clone()).await;
    assert_eq!(replay.status(), StatusCode::OK);
    assert_eq!(replay.json::<Value>().await.unwrap(), revoked);
    let mut conflicting = revoke;
    conflicting["reason"] = "different reason".into();
    assert_eq!(
        api.post(ADMIN, route, conflicting).await.status(),
        StatusCode::CONFLICT
    );

    drop(api);
    let rotated_task = ready(&db, "alpha-project", "test-worker", "alpha-next-credential");
    let rotated_token = "local-fixture-rotated-alpha-credential-only";
    let rotated_config = json!([binding(rotated_token, "alpha-node", "alpha-project")]).to_string();
    let rotated_policy = RunnerPolicy::parse_config(
        true,
        Some("project-required"),
        Some(&rotated_config),
        None,
        &[],
    )
    .unwrap();
    let restarted = Store::open(&path, temp.path().join("evidence")).unwrap();
    let api = Fixture::open(Arc::new(Mutex::new(restarted)), rotated_policy).await;
    assert_eq!(
        api.post(
            rotated_token,
            &format!("/v1/attempts/{first_attempt}/renew"),
            first_fence
        )
        .await
        .status(),
        StatusCode::NOT_FOUND
    );
    let claim: Value = api
        .post(rotated_token, "/v1/claims", request("alpha-node"))
        .await
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(claim["task_id"], rotated_task);
}
