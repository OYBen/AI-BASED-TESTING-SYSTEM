use super::*;
use axum::{
    Json, Router,
    extract::{Request, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::any,
};
use std::fs;
use std::sync::{Arc, Mutex};

#[derive(Default)]
struct Fixture {
    docs: BTreeMap<String, String>,
    writes: usize,
    queries: usize,
    deletes: usize,
    lose_ack: bool,
    async_ready: bool,
    query: Value,
    foreign: bool,
    revoke_during_search: Option<PathBuf>,
}
type Shared = Arc<Mutex<Fixture>>;
async fn serve(State(shared): State<Shared>, req: Request) -> Response {
    if req.headers().get("authorization").unwrap() != "Bearer synthetic-only" {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let path = req.uri().path().to_owned();
    let method = req.method().clone();
    let bytes = axum::body::to_bytes(req.into_body(), MAX_RESPONSE)
        .await
        .unwrap();
    let body: Value = serde_json::from_slice(&bytes).unwrap_or_default();
    let mut state = shared.lock().unwrap();
    let memory = path.starts_with("/v1/default/banks/demo/");
    assert!(memory || path.starts_with("/v1/default/knowledge-banks/demo/"));
    if path.ends_with("/config") {
        return Json(json!({"config":{"enable_graph_retrieval":false}})).into_response();
    }
    if path.ends_with("/operations/o1") {
        return Json(json!({"status":if state.async_ready{"completed"}else{"running"}}))
            .into_response();
    }
    if let Some((_, tail)) = path.split_once("/documents/") {
        let id = tail.trim_end_matches("/file");
        if method == Method::DELETE {
            state.docs.remove(id);
            state.deletes += 1;
            return StatusCode::NO_CONTENT.into_response();
        }
        let Some(text) = state.docs.get(id) else {
            return StatusCode::NOT_FOUND.into_response();
        };
        if memory {
            return Json(json!({"original_text":text})).into_response();
        }
        return text.to_owned().into_response();
    }
    if path.ends_with("/ingest") || path.ends_with("/memories") {
        let item = &body["items"][0];
        let key = item["document_id"].as_str().unwrap();
        assert!(valid_digest(key));
        state.writes += 1;
        if state.lose_ack {
            return StatusCode::BAD_GATEWAY.into_response();
        }
        state.docs.insert(
            key.to_owned(),
            item[if memory { "content" } else { "text" }]
                .as_str()
                .unwrap()
                .to_owned(),
        );
        if memory {
            return Json(json!({"success":true,"bank_id":"demo","operation_id":"o1"}))
                .into_response();
        }
        return Json(json!({"document_ids":[if state.foreign{"alien"}else{key}]})).into_response();
    }
    assert!(path.ends_with("/search") || path.ends_with("/memories/recall"));
    state.queries += 1;
    state.query = body["query"].clone();
    if let Some(policy) = state.revoke_during_search.take() {
        fs::write(policy, b"{}").unwrap();
    }
    let key = state.docs.keys().next().unwrap();
    Json(json!({"results":[{"document_id":"foreign","text":"bad"},{"document_id":key,"text":"discard"},{"document_id":key}]})).into_response()
}
const TEXT: &str = "潮汐观测站低电量时，将校验结果保存在本地。";
fn policy(plan: &Plan) {
    fs::write(
        plan.root.join("policy.json"),
        json!({"endpoint":plan.endpoint,"grants":[plan.grant]}).to_string(),
    )
    .unwrap();
}
async fn setup(memory: bool) -> (tempfile::TempDir, Plan, Shared) {
    let root = tempfile::tempdir().unwrap();
    let s = Shared::default();
    let router = Router::new().fallback(any(serve)).with_state(s.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    fs::write(root.path().join("token"), "synthetic-only").unwrap();
    fs::create_dir(root.path().join("content")).unwrap();
    let hash = digest(TEXT.as_bytes());
    fs::write(root.path().join("content").join(&hash), TEXT).unwrap();
    let d = Document {
        id: if memory { "event" } else { "90" }.into(),
        revision: "v4".into(),
        sha256: hash,
        path: if memory { "" } else { "tide.md" }.into(),
        index_revision: (!memory).then_some(4),
    };
    let domain = if memory {
        Domain::Memory
    } else {
        Domain::Knowledge
    };
    let grant = Grant {
        bank: "demo".into(),
        domain,
        epoch: 1,
        workspace: "water".into(),
        project: "east".into(),
        subject: "lee".into(),
        allow_model: true,
        allow_copy: true,
        allow_external_storage: true,
        allow_index: true,
        query_terms: vec!["潮汐".into()],
        documents: vec![d],
        mode: Mode::Rank,
    };
    let plan = Plan {
        root: root.path().to_owned(),
        endpoint: format!("http://{addr}"),
        grant,
        snapshot: "g1".into(),
        query: String::new(),
    };
    policy(&plan);
    let p = Plan::select(
        plan.root,
        domain,
        "water",
        "east",
        "lee",
        "g1",
        "潮汐，用户消息不传出",
    )
    .unwrap();
    (root, p, s)
}

#[tokio::test]
async fn scoped_search_reconcile_and_retire() {
    let (_root, mut p, s) = setup(false).await;
    let result = settle(&p, true).await;
    assert_eq!(result.hits, vec![p.grant.documents[0].reference()]);
    assert_eq!(result.audit["ranks"][0]["rank"], 2);
    assert!(!result.audit.to_string().contains("discard"));
    assert_eq!(s.lock().unwrap().query, "潮汐");
    p.grant.mode = Mode::Shadow;
    policy(&p);
    let shadow = settle(&p, true).await;
    assert!(shadow.hits.is_empty());
    assert_eq!(shadow.audit["status"], "queried");
    assert_eq!(s.lock().unwrap().writes, 1);
    let old = p.clone();
    p.grant.mode = Mode::Withdraw;
    policy(&p);
    assert!(!old.current());
    p.withdraw().await.unwrap();
    p.withdraw().await.unwrap();
    assert_eq!(s.lock().unwrap().deletes, 1);
    policy(&old);
    assert!(settle(&old, true).await.hits.is_empty());
    assert_eq!(s.lock().unwrap().writes, 1);
}
#[tokio::test]
async fn memory_acceptance_is_not_delivery() {
    let (_t, p, s) = setup(true).await;
    assert!(settle(&p, true).await.hits.is_empty());
    assert_eq!(
        p.state(&p.grant.documents[0]).unwrap().unwrap().0,
        "accepted"
    );
    assert!(settle(&p, true).await.hits.is_empty());
    assert_eq!(s.lock().unwrap().queries, 0);
    s.lock().unwrap().async_ready = true;
    assert_eq!(settle(&p, true).await.hits, vec![json!("event")]);
    assert_eq!(s.lock().unwrap().writes, 1);
    let key = p.grant.documents[0].key();
    let f = json!({"items":[{"id":"x","source_memory_ids":["a","b"]},{"id":"y","source_memory_ids":["a"]},{"id":"a","document_id":key}]});
    let (hits, trace) = p.resolve(
        &[
            json!({"id":"x","type":"observation"}),
            json!({"id":"y","type":"observation"}),
        ],
        &f,
    );
    assert_eq!(hits, vec![json!("event")]);
    assert_eq!(trace.len(), 1);
    assert_eq!(trace[0]["rank"], 2);
}
#[tokio::test]
async fn unknown_write_survives_reopen_no_resend() {
    let (_t, p, s) = setup(false).await;
    s.lock().unwrap().lose_ack = true;
    assert!(settle(&p, true).await.hits.is_empty());
    let p = Plan::select(
        p.root,
        Domain::Knowledge,
        "water",
        "east",
        "lee",
        "g1",
        "潮汐",
    )
    .unwrap();
    assert!(settle(&p, true).await.hits.is_empty());
    assert_eq!(s.lock().unwrap().writes, 1);
    s.lock()
        .unwrap()
        .docs
        .insert(p.grant.documents[0].key(), TEXT.to_owned());
    assert_eq!(settle(&p, true).await.hits.len(), 1);
    assert_eq!(s.lock().unwrap().writes, 1);
}
#[tokio::test]
async fn changed_scope_and_late_response_are_denied() {
    let (_t, p, s) = setup(true).await;
    for (ws, project, actor) in [
        ("air", "east", "lee"),
        ("water", "west", "lee"),
        ("water", "east", "li"),
    ] {
        assert!(
            Plan::select(
                p.root.clone(),
                Domain::Memory,
                ws,
                project,
                actor,
                "g1",
                "潮汐"
            )
            .is_none()
        )
    }
    assert!(p.memory_visible(&[(json!({"id":"event","revision":"v4"}), json!({"fact":TEXT}))]));
    assert!(!p.memory_visible(&[(json!({"id":"event","revision":"v5"}), json!({"fact":TEXT}))]));
    assert!(!p.memory_visible(&[]));
    assert!(settle(&p, false).await.hits.is_empty());
    assert_eq!(s.lock().unwrap().writes, 0);
    let mut other = p.clone();
    other.snapshot = "g2".into();
    assert!(!p.matches(&other));
    other.grant.allow_model = false;
    policy(&other);
    assert!(!p.matches(&p));
    assert!(Plan::select(p.root, Domain::Memory, "water", "east", "lee", "g1", "潮汐").is_none())
}
#[tokio::test]
async fn scope_repo_hash_and_ingest_id_must_match() {
    let (_t, p, s) = setup(false).await;
    let mut m = json!({"repositories":[{"source_id":90,"workspace_id":"water","project_id":"east","commit":"v4","index_revision":4}]});
    assert!(p.files_visible(&m));
    m["repositories"][0]["index_revision"] = json!(5);
    assert!(!p.files_visible(&m));
    let path = p.root.join("content").join(&p.grant.documents[0].sha256);
    fs::write(&path, "changed").unwrap();
    assert!(settle(&p, true).await.hits.is_empty());
    assert_eq!(s.lock().unwrap().writes, 0);
    fs::write(path, TEXT).unwrap();
    s.lock().unwrap().foreign = true;
    assert!(settle(&p, true).await.hits.is_empty());
    assert!(settle(&p, true).await.hits.is_empty());
    assert_eq!(s.lock().unwrap().queries, 0);
    assert_eq!(s.lock().unwrap().writes, 1);
}
async fn settle(p: &Plan, valid: bool) -> Ranking {
    let access = Access::Fixture(valid);
    let _ = p.sync(&access).await;
    p.try_search(&access).await.unwrap_or_default()
}
#[tokio::test]
async fn pending_index_serves_native_then_ranks_on_next_request() {
    let (_root, p, s) = setup(false).await;
    let a = Access::Fixture(true);
    let first = p.search(&a).await;
    assert_eq!(first.audit["status"], "native_index_pending");
    assert!(first.hits.is_empty());
    for _ in 0..150 {
        if p.ready() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(p.search(&a).await.hits.len(), 1);
    assert_eq!(s.lock().unwrap().writes, 1);
    let audit: String = p
        .db()
        .unwrap()
        .query_row("SELECT group_concat(metadata) FROM queries", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert!(
        audit.contains("queried") && !audit.contains("潮汐") && !audit.contains("synthetic-only")
    );
}
#[tokio::test]
async fn restored_wrong_original_and_lost_ledger_are_not_trusted() {
    let (_t, mut p, s) = setup(false).await;
    let access = Access::Fixture(true);
    p.sync(&access).await.unwrap();
    let key = p.grant.documents[0].key();
    s.lock()
        .unwrap()
        .docs
        .insert(key.clone(), "unrelated".into());
    let r = p.search(&access).await;
    assert!(r.hits.is_empty());
    assert_eq!(r.audit["status"], "native_fallback");
    s.lock().unwrap().docs.insert(key, TEXT.into());
    p.db()
        .unwrap()
        .execute("DELETE FROM documents", [])
        .unwrap();
    p.grant.mode = Mode::Withdraw;
    policy(&p);
    assert!(p.withdraw().await.is_none());
    assert_eq!(s.lock().unwrap().deletes, 0);
}
#[tokio::test]
async fn ambiguous_policy_or_unapproved_storage_stays_native() {
    let (_t, mut p, _s) = setup(false).await;
    let allowed = |p: &Plan| {
        Plan::select(
            p.root.clone(),
            Domain::Knowledge,
            "water",
            "east",
            "lee",
            "g1",
            "潮汐",
        )
        .is_some()
    };
    p.grant.allow_external_storage = false;
    policy(&p);
    assert!(!allowed(&p));
    p.grant.allow_external_storage = true;
    let mut other = p.grant.clone();
    other.bank = "second".into();
    fs::write(
        p.root.join("policy.json"),
        json!({"endpoint":p.endpoint,"grants":[p.grant,other]}).to_string(),
    )
    .unwrap();
    assert!(!allowed(&p));
    p.endpoint = "http://example.invalid".into();
    policy(&p);
    assert!(!allowed(&p));
}
#[tokio::test]
async fn revoked_while_http_in_flight_returns_no_ranked_reference() {
    let (_t, p, s) = setup(false).await;
    let access = Access::Fixture(true);
    p.sync(&access).await.unwrap();
    s.lock().unwrap().revoke_during_search = Some(p.root.join("policy.json"));
    let rank = p.search(&access).await;
    assert_eq!(s.lock().unwrap().queries, 1);
    assert_eq!(rank.audit["status"], "native_fallback");
    assert!(rank.hits.is_empty());
}
