use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

use axum::{
    Extension, Json, Router,
    extract::{Path as AxumPath, State},
    http::header,
    middleware,
    response::IntoResponse,
    routing::{get, post},
};
use rusqlite::{Connection, OpenFlags};
use serde_json::{Value, json};

use crate::{
    SharedStore, authorize,
    model::Error,
    store::dingtalk_integration::WorkbenchOperation,
    stored, stored_read,
};

#[derive(Clone)]
struct OpsContext {
    db_path: Arc<PathBuf>,
    started_at: Instant,
}

pub(crate) fn routes(
    token: Arc<str>,
    db_path: PathBuf,
    started_at: Instant,
    store: SharedStore,
) -> Router {
    let context = OpsContext {
        db_path: Arc::new(db_path),
        started_at,
    };
    Router::new()
        .route("/v1/ops/metrics", get(metrics))
        .route("/v1/ops/dingtalk/{workspace}", get(dingtalk_status))
        .route(
            "/v1/ops/dingtalk/{workspace}/operations",
            post(dingtalk_operation),
        )
        .layer(Extension(context))
        .route_layer(middleware::from_fn_with_state(token, authorize))
        .with_state(store)
}

async fn metrics(Extension(ctx): Extension<OpsContext>) -> Result<impl IntoResponse, Error> {
    let db_path = Arc::clone(&ctx.db_path);
    let uptime_seconds = ctx.started_at.elapsed().as_secs();
    let payload = tokio::task::spawn_blocking(move || read_metrics(&db_path, uptime_seconds))
        .await
        .map_err(|error| Error::Internal(error.to_string()))??;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(payload)))
}

async fn dingtalk_status(
    State(store): State<SharedStore>,
    AxumPath(workspace): AxumPath<String>,
) -> Result<impl IntoResponse, Error> {
    let status = stored_read(store, move |db, _| {
        db.ops_dingtalk_integration_status(&workspace)
    })
    .await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(status)))
}

async fn dingtalk_operation(
    State(store): State<SharedStore>,
    AxumPath(workspace): AxumPath<String>,
    Json(input): Json<WorkbenchOperation>,
) -> Result<impl IntoResponse, Error> {
    let status = stored(store, move |db, _| {
        db.ops_dingtalk_integration_operation(&workspace, input)
    })
    .await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(status)))
}

fn read_metrics(db_path: &Path, uptime_seconds: u64) -> Result<Value, Error> {
    let db = Connection::open_with_flags(
        db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    db.busy_timeout(Duration::from_millis(2000))?;

    let schema_version: i64 = db.pragma_query_value(None, "user_version", |row| row.get(0))?;
    let tasks_total: i64 = db.query_row("SELECT COUNT(*) FROM tasks", [], |row| row.get(0))?;

    let mut tasks_by_status = BTreeMap::<String, i64>::new();
    {
        let mut stmt = db.prepare("SELECT status, COUNT(*) FROM tasks GROUP BY status")?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        })?;
        for row in rows {
            let (status, count) = row?;
            tasks_by_status.insert(status, count);
        }
    }

    let active_leases: i64 = db.query_row(
        "SELECT COUNT(*) FROM attempts WHERE status IN ('leased', 'running')",
        [],
        |row| row.get(0),
    )?;
    let pending_intake_cases: i64 = db.query_row(
        "SELECT COUNT(*) FROM master_intakes WHERE state IN ('received', 'needs_clarification')",
        [],
        |row| row.get(0),
    )?;
    let online_execution_nodes: i64 = db.query_row(
        "SELECT COUNT(*) FROM execution_nodes WHERE state = 'active'",
        [],
        |row| row.get(0),
    )?;
    let dingtalk_enabled_workspaces: i64 = db.query_row(
        "SELECT COUNT(*) FROM dingtalk_integration_owners WHERE state <> 'stopping'",
        [],
        |row| row.get(0),
    )?;

    Ok(json!({
        "schema_version": schema_version,
        "uptime_seconds": uptime_seconds,
        "tasks_total": tasks_total,
        "tasks_by_status": tasks_by_status,
        "active_leases": active_leases,
        "pending_intake_cases": pending_intake_cases,
        "online_execution_nodes": online_execution_nodes,
        "dingtalk_enabled_workspaces": dingtalk_enabled_workspaces,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Store;
    use axum::{
        body::Body,
        http::{Request, StatusCode},
    };
    use std::sync::Mutex;
    use tower::ServiceExt;

    fn temp_store(name: &str) -> (PathBuf, SharedStore) {
        let dir = std::env::temp_dir().join(format!(
            "specus-ops-api-{name}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("coordinator.sqlite");
        let store = Store::open(&db_path, dir.join("evidence")).unwrap();
        (db_path, Arc::new(Mutex::new(store)))
    }

    #[tokio::test]
    async fn ops_metrics_requires_token_and_reads_via_readonly_connection() {
        let (db_path, store) = temp_store("metrics");
        let app = routes(
            Arc::from("ops-secret-token"),
            db_path.clone(),
            Instant::now(),
            store,
        );

        let unauth = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/v1/ops/metrics")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

        let ok = app
            .oneshot(
                Request::builder()
                    .uri("/v1/ops/metrics")
                    .header("authorization", "Bearer ops-secret-token")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(ok.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(ok.into_body(), 16 * 1024)
            .await
            .unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        assert!(body["schema_version"].as_i64().unwrap() >= 120);
        assert_eq!(body["tasks_total"].as_i64(), Some(0));
        assert_eq!(body["active_leases"].as_i64(), Some(0));
        assert_eq!(body["dingtalk_enabled_workspaces"].as_i64(), Some(0));

        let _ = std::fs::remove_dir_all(db_path.parent().unwrap());
    }

    #[tokio::test]
    async fn ops_dingtalk_rejects_preflight_and_unknown_workspace() {
        let (db_path, store) = temp_store("dingtalk");
        let app = routes(
            Arc::from("ops-secret-token"),
            db_path.clone(),
            Instant::now(),
            store,
        );

        let missing = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/v1/ops/dingtalk/no-such-ws")
                    .header("authorization", "Bearer ops-secret-token")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(missing.status(), StatusCode::NOT_FOUND);

        let bad_op = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/ops/dingtalk/no-such-ws/operations")
                    .header("authorization", "Bearer ops-secret-token")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"operation":"preflight"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(bad_op.status(), StatusCode::BAD_REQUEST);

        let _ = std::fs::remove_dir_all(db_path.parent().unwrap());
    }
}
