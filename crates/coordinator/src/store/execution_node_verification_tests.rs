use std::sync::{Arc, Mutex};

use axum::{
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use serde_json::{Value, json};
use tower::ServiceExt;

use crate::{
    execution_node_api,
    human_api::HumanPolicy,
    store::{
        Store, digest, execution_nodes::NodeChange, workbench_accounts::AccountIdentity,
        workspace_scope::ConfirmWorkspaceMapping,
    },
    unix_seconds,
};

const RUNNER: &str = "test-runner-registration-credential-x";
const INSPECTOR: &str = "test-inspector-registration-credential-x";

fn adjust(
    store: &mut Store,
    actor: &AccountIdentity,
    policy: &HumanPolicy,
    release: &str,
    now: i64,
    command: Value,
) -> Value {
    store
        .change_execution_node(
            actor,
            serde_json::from_value::<NodeChange>(command).unwrap(),
            Some(release),
            false,
            false,
            policy,
            now,
        )
        .unwrap()
}

async fn request(
    app: &axum::Router,
    who: &str,
    token: &str,
    event: Option<Value>,
) -> (StatusCode, Value) {
    let mut request = Request::builder()
        .uri(format!("/v1/execution-node-validation/{who}"))
        .header("authorization", format!("Bearer {token}"));
    let body = match event {
        Some(value) => {
            request = request
                .method("POST")
                .header("content-type", "application/json");
            Body::from(value.to_string())
        }
        None => Body::empty(),
    };
    let response = app
        .clone()
        .oneshot(request.body(body).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let data = to_bytes(response.into_body(), 65536).await.unwrap();
    (status, serde_json::from_slice(&data).unwrap_or(Value::Null))
}

fn event(assignment: &Value, body: Value) -> Value {
    json!({"node_id":assignment["node_id"],"generation":assignment["generation"],
        "challenge":assignment["challenge"],"event":body})
}

#[tokio::test]
async fn enrollment_two_components_retry_activate_and_rotate() {
    let temp = tempfile::tempdir().unwrap();
    let mut store =
        Store::open(&temp.path().join("test.db"), temp.path().join("evidence")).unwrap();
    let now = unix_seconds().unwrap();
    store.ensure_workbench_superadmin(now).unwrap();
    let principal_id = store
        .db
        .query_row(
            "SELECT principal_id FROM workbench_accounts WHERE superadministrator=1",
            [],
            |r| r.get::<_, String>(0),
        )
        .unwrap();
    let actor = AccountIdentity {
        username: "superadmin".into(),
        display_name: "test".into(),
        principal_id,
        administrator: true,
        superadministrator: true,
        password_change_required: false,
        verified_email: None,
    };
    store
        .confirm_workspace_mapping(
            ConfirmWorkspaceMapping {
                workspace_id: "lab".into(),
                organization_id: "synthetic".into(),
                project_id: "trial".into(),
                legacy_project_id: "legacy".into(),
                delivery_type: "other".into(),
            },
            now,
        )
        .unwrap();
    let release = digest(b"synthetic test package");
    let policy = HumanPolicy::new(true, Arc::from("release-fixture"), None, None, None, &[]);
    let issued = adjust(
        &mut store,
        &actor,
        &policy,
        &release,
        now,
        json!({"action":"issue","node_name":"verification fixture",
        "workspace_id":"lab","project_id":"trial","roles":["test-worker"],"capabilities":["script","browser","codex"],"package_sha256":release}),
    );
    let node_id = issued["node"]["node_id"].as_str().unwrap();
    let enrolled=store.exchange_execution_node(&policy,serde_json::from_value(json!({
        "code":issued["registration_code"],"installation_id":digest(b"installation"),"runner_sha256":digest(RUNNER.as_bytes()),
        "inspector_sha256":digest(INSPECTOR.as_bytes()),"package_sha256":release
    })).unwrap(),now).unwrap();
    adjust(
        &mut store,
        &actor,
        &policy,
        &release,
        now,
        json!({"action":"start_validation","node_id":node_id,"expected_version":enrolled["version"]}),
    );
    let state = Arc::new(Mutex::new(store));
    let app = execution_node_api::routes().with_state(state.clone());
    let (status, first) = request(&app, "runner", RUNNER, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        request(&app, "inspector", RUNNER, None).await.0,
        StatusCode::UNAUTHORIZED
    );
    let process = json!({"pid":142,"created_filetime":"134222222222222222"});
    let wrong = json!({"pid":142,"created_filetime":"134222222222222223"});
    let bind = event(&first, json!({"kind":"bind","process":process}));
    assert_eq!(
        request(&app, "runner", RUNNER, Some(bind.clone())).await.0,
        StatusCode::OK
    );
    assert_eq!(
        request(&app, "runner", RUNNER, Some(bind)).await.0,
        StatusCode::OK
    );
    let result = event(
        &first,
        json!({"kind":"runner_result","process":process,"checks":{"script":true,"browser":false,"codex":true}}),
    );
    assert_eq!(
        request(&app, "runner", RUNNER, Some(result.clone()))
            .await
            .0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        request(
            &app,
            "inspector",
            INSPECTOR,
            Some(event(&first, json!({"kind":"attach","process":wrong})))
        )
        .await
        .0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        request(
            &app,
            "inspector",
            INSPECTOR,
            Some(event(&first, json!({"kind":"attach","process":process})))
        )
        .await
        .0,
        StatusCode::OK
    );
    assert_eq!(
        request(&app, "runner", RUNNER, Some(result)).await.0,
        StatusCode::OK
    );
    let (_, failed) = request(
        &app,
        "inspector",
        INSPECTOR,
        Some(event(
            &first,
            json!({"kind":"inspector_exit","process":process,"exit_code":0}),
        )),
    )
    .await;
    assert_eq!(failed["outcome"], "failed");
    assert_eq!(failed["state"], "pending_validation");
    let read_state = || {
        state
            .lock()
            .unwrap()
            .execution_nodes(&actor, Some("lab"), Some("trial"))
            .unwrap()["nodes"][0]
            .clone()
    };
    {
        let before = read_state();
        let mut store = state.lock().unwrap();
        adjust(
            &mut store,
            &actor,
            &policy,
            &release,
            now,
            json!({"action":"start_validation","node_id":node_id,"expected_version":before["version"]}),
        );
    }
    let (_, second) = request(&app, "runner", RUNNER, None).await;
    assert_eq!(second["generation"], 2);
    assert_eq!(
        request(
            &app,
            "runner",
            RUNNER,
            Some(event(&first, json!({"kind":"bind","process":wrong})))
        )
        .await
        .0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        request(
            &app,
            "runner",
            RUNNER,
            Some(event(&second, json!({"kind":"bind","process":wrong})))
        )
        .await
        .0,
        StatusCode::OK
    );
    assert_eq!(
        request(
            &app,
            "inspector",
            INSPECTOR,
            Some(event(&second, json!({"kind":"attach","process":wrong})))
        )
        .await
        .0,
        StatusCode::OK
    );
    let run = event(
        &second,
        json!({"kind":"runner_result","process":wrong,"checks":{"script":true,"browser":true,"codex":true}}),
    );
    let exit = event(
        &second,
        json!({"kind":"inspector_exit","process":wrong,"exit_code":0}),
    );
    let responses = tokio::join!(
        request(&app, "runner", RUNNER, Some(run.clone())),
        request(&app, "inspector", INSPECTOR, Some(exit))
    );
    assert_eq!(responses.0.0, StatusCode::OK);
    assert_eq!(responses.1.0, StatusCode::OK);
    assert_eq!(
        request(&app, "runner", RUNNER, Some(run)).await.1["outcome"],
        "passed"
    );
    let active = read_state();
    let leased_attempt = check_production_http(&state, node_id, now).await;
    assert_eq!(active["state"], "active");
    assert!(active["validation"]["enabled_at"].is_i64());
    assert_eq!(active["validation"]["rounds"][1]["outcome"], "failed");
    {
        let mut store = state.lock().unwrap();
        let audited = store
            .db
            .query_row(
                "SELECT count(*) FROM workspace_authorization_audit
            WHERE action='execution_node.auto_enable'",
                [],
                |r| r.get::<_, i64>(0),
            )
            .unwrap();
        assert_eq!(audited, 1);
        let revoked = adjust(
            &mut store,
            &actor,
            &policy,
            &release,
            now,
            json!({"action":"revoke_component","node_id":node_id,
            "expected_version":active["version"],"component":"inspector"}),
        );
        assert_eq!(revoked["state"], "pending_validation");
        assert!(revoked["validation"]["enabled_at"].is_null());
        let state = store
            .db
            .query_row(
                "SELECT status FROM attempts WHERE id=?1",
                [leased_attempt],
                |r| r.get::<_, String>(0),
            )
            .unwrap();
        assert_eq!(state, "stop_pending");
        assert!(
            store
                .enrolled_runner_binding(&digest(RUNNER.as_bytes()))
                .is_err()
        );
        assert!(store.enrolled_inspector(INSPECTOR).is_err());
    }
    assert_eq!(
        request(&app, "runner", RUNNER, None).await.0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        request(&app, "inspector", INSPECTOR, None).await.0,
        StatusCode::UNAUTHORIZED
    );
    let replacement = "fixture-rotated-inspector-credential";
    {
        let before = read_state();
        let mut store = state.lock().unwrap();
        let rotated = adjust(
            &mut store,
            &actor,
            &policy,
            &release,
            now,
            json!({"action":"rotate_component","node_id":node_id,
            "expected_version":before["version"],"component":"inspector","replacement_sha256":digest(replacement.as_bytes())}),
        );
        adjust(
            &mut store,
            &actor,
            &policy,
            &release,
            now,
            json!({"action":"start_validation","node_id":node_id,"expected_version":rotated["version"]}),
        );
    }
    assert_eq!(
        request(&app, "inspector", INSPECTOR, None).await.0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        request(&app, "inspector", replacement, None).await.0,
        StatusCode::OK
    );
    assert_eq!(
        request(&app, "runner", RUNNER, None).await.0,
        StatusCode::OK
    );
    {
        let store = state.lock().unwrap();
        store
            .db
            .execute(
                "UPDATE workspace_projects SET status='inactive' WHERE workspace_id='lab' AND id='trial'",
                [],
            )
            .unwrap();
    }
    assert_eq!(
        request(&app, "runner", RUNNER, None).await.0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        request(&app, "inspector", replacement, None).await.0,
        StatusCode::UNAUTHORIZED
    );
}

async fn check_production_http(state: &crate::SharedStore, node_id: &str, now: i64) -> i64 {
    const OLD: &str = "legacy-synthetic-regression";
    let fixture_policy = crate::runner_auth::RunnerPolicy::parse_config(
        true,
        Some("local-fixture"),
        None,
        Some(Arc::from(OLD)),
        &[],
    )
    .unwrap();
    let intake = Arc::from("synthetic-intake");
    let app = crate::router(
        state.clone(),
        Arc::clone(&intake),
        Arc::new(fixture_policy),
        None,
        None,
        None,
        None,
        None,
        Arc::new(HumanPolicy::new(false, intake, None, None, None, &[])),
        None,
        None,
    );
    let release = json!({"digest":digest(b"fixture manifest"),"assets":[]}).to_string();
    let (target, other) = {
        let store = state.lock().unwrap();
        for scope in ["other", "lab"] {
            if scope == "other" {
                store
                    .db
                    .execute(
                        "INSERT INTO workspaces(id,organization_id) VALUES('other','synthetic')",
                        [],
                    )
                    .unwrap();
                store
                    .db
                    .execute(
                        "INSERT INTO workspace_projects(workspace_id,id) VALUES('other','trial')",
                        [],
                    )
                    .unwrap();
            }
            store.db.execute("INSERT INTO tasks(project_id,source,external_id,objective,created_at,status,expectation,manifest,role_id)
                VALUES('legacy','enrollment-test',?1,'fixture',?2,'ready','fixture',?3,'test-worker')",rusqlite::params![scope,now,release]).unwrap();
            store.db.execute("UPDATE task_scopes SET workspace_id=?1 WHERE task_id=last_insert_rowid()",[scope]).unwrap();
        }
        let target = store.db.last_insert_rowid();
        (target, target - 1)
    };
    let claim = json!({"runner_id":node_id,"role_ids":["test-worker"],"manifest_envelope_version":crate::manifest_contract::VERSION});
    assert_eq!(
        raw_endpoint(&app, "/v1/claims", RUNNER, claim.clone())
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );
    {
        // The release fixture stands in for a configured production-capable, verified catalog.
        let store = state.lock().unwrap();
        store
            .db
            .execute(
                "UPDATE execution_nodes SET production_manifest=1 WHERE id=?1",
                [node_id],
            )
            .unwrap();
    }
    assert_eq!(
        raw_endpoint(&app, "/v1/claims", RUNNER, claim.clone())
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        raw_endpoint(&app, "/v1/enrolled-inspector/register", RUNNER, json!({}))
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );
    let (status, registration) = raw_endpoint(
        &app,
        "/v1/enrolled-inspector/register",
        INSPECTOR,
        json!({}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(registration["runner_id"], node_id);
    assert_eq!(
        raw_endpoint(
            &app,
            "/v1/enrolled-inspector/readiness",
            INSPECTOR,
            json!({})
        )
        .await
        .0,
        StatusCode::NO_CONTENT
    );
    {
        let store = state.lock().unwrap();
        assert!(
            store
                .require_enrolled_production_ready(node_id, now + 60)
                .is_err()
        );
    }
    let mut foreign = claim.clone();
    foreign["runner_id"] = json!("another-node");
    assert_eq!(
        raw_endpoint(&app, "/v1/claims", RUNNER, foreign).await.0,
        StatusCode::FORBIDDEN
    );
    let mut unsupported = claim.clone();
    unsupported["role_ids"] = json!(["test-auditor"]);
    assert_eq!(
        raw_endpoint(&app, "/v1/claims", RUNNER, unsupported)
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    let results = tokio::join!(
        raw_endpoint(&app, "/v1/claims", RUNNER, claim.clone()),
        raw_endpoint(&app, "/v1/claims", RUNNER, claim)
    );
    let (granted, idle) = if results.0.0 == StatusCode::OK {
        (results.0, results.1)
    } else {
        (results.1, results.0)
    };
    assert_eq!(granted.0, StatusCode::OK);
    assert_eq!(idle.0, StatusCode::NO_CONTENT);
    assert_eq!(granted.1["task_id"], target);
    let attempt = granted.1["attempt_id"].as_i64().unwrap();
    let generation = granted.1["generation"].as_i64().unwrap();
    {
        let store = state.lock().unwrap();
        let identity = store.enrolled_inspector(INSPECTOR).unwrap();
        store
            .require_enrolled_inspector_attempt(
                &identity,
                attempt,
                &identity.inspector_id,
                node_id,
                generation,
            )
            .unwrap();
        assert!(
            store
                .require_enrolled_inspector_attempt(
                    &identity,
                    attempt,
                    &identity.inspector_id,
                    node_id,
                    generation + 1
                )
                .is_err()
        );
    }
    let fence = json!({"runner_id":node_id,"generation":generation,"role_id":"test-worker"});
    let mut loaded = fence.clone();
    loaded["manifest_digest"] = json!(digest(b"fixture manifest"));
    loaded["assets"] = json!([]);
    loaded["workspace_id"] = json!("fixture-loaded-workspace");
    loaded["manifest_id"] = granted.1["manifest"]["envelope"]["manifest_id"].clone();
    loaded["manifest_envelope_digest"] =
        granted.1["manifest"]["envelope"]["integrity_digest"].clone();
    let context = format!("/v1/attempts/{attempt}");
    let loaded = raw_endpoint(&app, &format!("{context}/loaded"), RUNNER, loaded).await;
    assert_eq!(
        loaded.0,
        StatusCode::NO_CONTENT,
        "loaded response: {:?}",
        loaded.1
    );
    let start = format!("{context}/start");
    let admit = format!("/v1/enrolled-inspector/attempts/{attempt}/admit");
    assert_eq!(
        raw_endpoint(&app, &start, RUNNER, fence.clone()).await.0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        raw_endpoint(&app, &admit, RUNNER, fence.clone()).await.0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        raw_endpoint(&app, &admit, INSPECTOR, fence.clone()).await.0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        raw_endpoint(&app, &start, RUNNER, fence.clone()).await.0,
        StatusCode::NO_CONTENT
    );
    {
        let store = state.lock().unwrap();
        assert!(store.require_legacy_inspector_attempt(attempt).is_err());
        store
            .db
            .execute(
                "UPDATE execution_node_inspector_readiness SET seen_at=?1 WHERE node_id=?2",
                rusqlite::params![now - 60, node_id],
            )
            .unwrap();
    }
    assert_eq!(
        raw_endpoint(&app, &format!("{context}/renew"), RUNNER, fence)
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    let legacy = raw_endpoint(
        &app,
        "/v1/claims",
        OLD,
        json!({"runner_id":"legacy-runner","role_ids":["test-worker"]}),
    )
    .await;
    assert_eq!(legacy.0, StatusCode::OK);
    assert_eq!(legacy.1["task_id"], other);
    attempt
}

async fn raw_endpoint(
    app: &axum::Router,
    path: &str,
    token: &str,
    value: Value,
) -> (StatusCode, Value) {
    let request = Request::builder()
        .uri(path)
        .method("POST")
        .header("authorization", format!("Bearer {token}"))
        .header("content-type", "application/json")
        .body(Body::from(value.to_string()))
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let data = to_bytes(response.into_body(), 65536).await.unwrap();
    (status, serde_json::from_slice(&data).unwrap_or(Value::Null))
}
