use std::net::{Ipv4Addr, SocketAddr};

use axum::{
    Json, Router,
    extract::State,
    http::{StatusCode, header},
    response::{Html, IntoResponse},
    routing::get,
};
use serde_json::json;

use crate::{SharedStore, unix_seconds};

const BUILD: &str = "refund-fixture-v1";
const REFUND: &str = "RF-DEMO-001";
const ORDER: &str = "ORD-DEMO-001";
const STATUS: &str = "settled";
const AMOUNT: i64 = 1999;
const CURRENCY: &str = "CNY";
const HEADERS: [(header::HeaderName, &str); 3] = [
    (header::CACHE_CONTROL, "no-store"),
    (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
    (
        header::CONTENT_SECURITY_POLICY,
        "default-src 'none'; frame-ancestors 'none'",
    ),
];

pub(crate) fn enabled(mode: Option<&str>, address: SocketAddr) -> Result<bool, &'static str> {
    match mode {
        None | Some("0") => Ok(false),
        Some("1") if address == (Ipv4Addr::LOCALHOST, 8791).into() => Ok(true),
        _ => Err("the refund pilot fixture requires explicit 127.0.0.1:8791 scope"),
    }
}

pub(crate) fn routes(store: SharedStore) -> Router {
    fixture_routes().with_state(store)
}

fn fixture_routes() -> Router<SharedStore> {
    Router::new()
        .route("/refunds/normal", get(receipt))
        .route("/ui/normal", get(observation))
}

fn authorize_target(store: &SharedStore) -> Result<(), StatusCode> {
    let unavailable = StatusCode::NOT_FOUND;
    let now = unix_seconds().map_err(|_| unavailable)?;
    let store = store.lock().map_err(|_| unavailable)?;
    if store.pilot_refund_target_available(now).map_err(|_| unavailable)? {
        Ok(())
    } else {
        Err(unavailable)
    }
}

async fn receipt(State(store): State<SharedStore>) -> Result<impl IntoResponse, StatusCode> {
    authorize_target(&store)?;
    Ok((
        HEADERS,
        Json(json!({
            "build_id": BUILD, "refund_id": REFUND, "order_id": ORDER,
            "receipt": {"status": STATUS, "amount_minor": AMOUNT, "currency": CURRENCY},
        })),
    ))
}

async fn observation(State(store): State<SharedStore>) -> Result<impl IntoResponse, StatusCode> {
    authorize_target(&store)?;
    Ok((
        HEADERS,
        Html(format!(
            r#"<!doctype html>
<html lang="zh-CN">
<head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1"><title>退款观测</title></head>
<body><main><h1>退款观测</h1><dl>
<dt>样例构建</dt><dd data-observation="build_id" data-field="build-id">{BUILD}</dd>
<dt>退款编号</dt><dd data-observation="refund_id" data-field="refund-id">{REFUND}</dd>
<dt>订单编号</dt><dd data-observation="order_id" data-field="order-id">{ORDER}</dd></dl>
<dl data-receipt>
<dt>回单状态</dt><dd data-observation="status" data-field="status">{STATUS}</dd>
<dt>退款金额（最小货币单位）</dt><dd data-observation="amount_minor" data-field="amount-minor">{AMOUNT}</dd>
<dt>币种</dt><dd data-observation="currency" data-field="currency">{CURRENCY}</dd></dl>
</main></body></html>"#
        )),
    ))
}

use axum::{
    body::{Body, to_bytes},
    http::{Method, Request},
};
use tower::ServiceExt;


use std::sync::{Arc, Mutex};
use crate::store::Store;

pub(crate) async fn verify_without_listener() {
    let addr = "127.0.0.1:8791".parse().unwrap();
    assert!(!enabled(None,addr).unwrap());
    assert!(!enabled(Some("0"),addr).unwrap());
    assert!(enabled(Some("1"),addr).unwrap());
    assert!(enabled(Some("1"), "127.0.0.1:8792".parse().unwrap()).is_err());
    assert!(enabled(Some("1"), "0.0.0.0:8791".parse().unwrap()).is_err());
    let request = |method, uri| Request::builder().method(method).uri(uri).body(Body::empty()).unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let database = tmp.path().join("test.sqlite");
    let fence = tmp.path().join("fence.sqlite");
    let mut store = Store::open(&database,tmp.path().join("evidence")).unwrap();
    store.enable_conversation_recovery_fence(&database,&fence,false).unwrap();
    let conn=rusqlite::Connection::open(&database).unwrap();
    let store=Arc::new(Mutex::new(store));
    let app=routes(Arc::clone(&store));
    for path in ["/refunds/normal","/ui/normal"] {
        assert_eq!(app.clone().oneshot(request(Method::GET,path)).await.unwrap().status(),StatusCode::NOT_FOUND);
    }
    conn.execute_batch(r#"
        INSERT INTO workspaces(id,organization_id,display_name) VALUES('system-test-ws','fixture','Fixture');
        INSERT INTO workspace_projects(workspace_id,id,display_name,delivery_type)
            VALUES('system-test-ws','cr-client-pilot-0cc193ac','Fixture','other');
        INSERT INTO workspace_principals(id,kind) VALUES('fixture-subject','person');
        INSERT INTO workspace_dingtalk_bridges(token_sha256,app_id,corp_id,expires_at)
            VALUES('fixture-bridge','fixture-app','fixture-corp',unixepoch()+120);
        INSERT INTO workspace_dingtalk_conversations(app_id,corp_id,conversation_id,workspace_id,project_id)
            VALUES('fixture-app','fixture-corp','fixture-chat','system-test-ws','cr-client-pilot-0cc193ac');
        INSERT INTO conversation_segments(id,app_id,corp_id,source_conversation,binding_version,workspace_id,project_id,display_name,kind,robot_name,retention_seconds,body_allowed)
            VALUES(1,'fixture-app','fixture-corp','fixture-chat',1,'system-test-ws','cr-client-pilot-0cc193ac','Fixture','direct','Fixture',15552000,1);
        INSERT INTO master_dingtalk_route_windows VALUES
            (1,'fixture-app','fixture-corp','fixture-chat',1,'fixture-subject','fixture-user','fixture-bridge',unixepoch()-1,unixepoch()+120,NULL);
    "#).unwrap();
    let now=unix_seconds().unwrap();
    let scope=serde_json::from_value(json!({
        "app_id":"fixture-app","corp_id":"fixture-corp","conversation_id":"fixture-chat",
        "sender_staff_id":"fixture-user","principal_id":"fixture-subject","workspace_id":"system-test-ws",
        "project_id":"cr-client-pilot-0cc193ac","expires_at":now+120,"objective_sha256":"a".repeat(64)
    })).unwrap();
    store.lock().unwrap().enable_master_trial(scope,now).unwrap();

    for path in ["/refunds/missing", "/refunds/violation", "/ui/violation"] {
        assert_eq!(app.clone().oneshot(request(Method::GET, path)).await.unwrap().status(),StatusCode::NOT_FOUND);
    }
    assert_eq!(app.clone().oneshot(request(Method::POST, "/refunds/normal")).await.unwrap().status(),StatusCode::METHOD_NOT_ALLOWED);
    let api=app.clone().oneshot(request(Method::GET,"/refunds/normal")).await.unwrap();
    assert_eq!(api.status(),StatusCode::OK);
    assert_eq!(api.headers()[header::CACHE_CONTROL],"no-store");
    let value: serde_json::Value=serde_json::from_slice(&to_bytes(api.into_body(),4096).await.unwrap()).unwrap();
    assert_eq!(value,json!({"build_id":"refund-fixture-v1","refund_id":"RF-DEMO-001",
      "order_id":"ORD-DEMO-001","receipt":{"status":"settled","amount_minor":1999,"currency":"CNY"}}));
    let browser=app.clone().oneshot(request(Method::GET,"/ui/normal")).await.unwrap();
    assert_eq!(browser.status(),StatusCode::OK);
    let rendered=String::from_utf8(to_bytes(browser.into_body(),4096).await.unwrap().to_vec()).unwrap();
    for (field,value) in [("build-id",BUILD),("refund-id",REFUND),("order-id",ORDER),
        ("status",STATUS),("amount-minor","1999"),("currency",CURRENCY)] {
        assert!(rendered.contains(&format!("data-field=\"{field}\">{value}</dd>")));
    }
    assert!(rendered.contains("<dl data-receipt>"));
    assert!(!store.lock().unwrap().pilot_refund_target_available(now+120).unwrap());
    conn.execute("UPDATE conversation_segments SET retention_seconds=3600 WHERE id=1",[]).unwrap();
    assert_eq!(app.clone().oneshot(request(Method::GET,"/refunds/normal")).await.unwrap().status(),StatusCode::NOT_FOUND);
    conn.execute("UPDATE conversation_segments SET retention_seconds=15552000 WHERE id=1",[]).unwrap();
    conn.execute("UPDATE master_dingtalk_route_windows SET expires_at=unixepoch()",[]).unwrap();
    assert_eq!(app.clone().oneshot(request(Method::GET,"/refunds/normal")).await.unwrap().status(),StatusCode::NOT_FOUND);
    conn.execute("UPDATE master_dingtalk_route_windows SET expires_at=unixepoch()+120,closed_at=unixepoch()",[]).unwrap();
    assert_eq!(app.oneshot(request(Method::GET,"/ui/normal")).await.unwrap().status(),StatusCode::NOT_FOUND);
}

#[cfg(test)]
#[tokio::test]
async fn exact_refund_target_is_available_only_during_the_audited_trial() {
    verify_without_listener().await;
}
