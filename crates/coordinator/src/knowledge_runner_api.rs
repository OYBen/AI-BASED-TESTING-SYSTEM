use crate::{
    SharedStore,
    model::Error,
    runner_auth::RunnerPrincipal,
    store::knowledge_runner::{Receipt, SyncReport},
    stored,
};
use axum::{
    Extension, Json, Router,
    extract::{Path, State},
    routing::{get, post},
};
use serde_json::Value;

pub(crate) fn routes() -> Router<SharedStore> {
    Router::new()
        .route("/v1/runner-knowledge/memory", post(memory))
        .route("/v1/runner-knowledge/manifest", get(manifest))
        .route("/v1/attempts/{id}/knowledge", get(attempt_manifest))
        .route("/v1/attempts/{id}/knowledge/search", post(search))
        .route("/v1/runner-knowledge/sync", post(sync))
        .route("/v1/runner-knowledge/receipts", post(receipt))
}
async fn attempt_manifest(
    State(store): State<SharedStore>,
    Extension(runner): Extension<RunnerPrincipal>,
    Path(attempt): Path<i64>,
) -> Result<Json<Value>, Error> {
    stored(store, move |db, now| {
        let mut manifest = db.knowledge_attempt_manifest(
            runner.binding().ok_or(Error::Unauthorized)?,
            attempt,
            now,
        )?;
        if crate::hindsight::configured() {
            manifest["managed_search"] = Value::Bool(true)
        }
        Ok(manifest)
    })
    .await
    .map(Json)
}

async fn manifest(
    State(store): State<SharedStore>,
    Extension(runner): Extension<RunnerPrincipal>,
) -> Result<Json<Value>, Error> {
    stored(store, move |db, now| {
        db.knowledge_manifest(runner.binding().ok_or(Error::Unauthorized)?, now)
    })
    .await
    .map(Json)
}
async fn sync(
    State(store): State<SharedStore>,
    Extension(runner): Extension<RunnerPrincipal>,
    Json(input): Json<SyncReport>,
) -> Result<Json<Value>, Error> {
    stored(store, move |db, now| {
        db.knowledge_sync_report(runner.binding().ok_or(Error::Unauthorized)?, input, now)
    })
    .await
    .map(Json)
}
async fn receipt(
    State(store): State<SharedStore>,
    Extension(runner): Extension<RunnerPrincipal>,
    Json(input): Json<Receipt>,
) -> Result<Json<Value>, Error> {
    stored(store, move |db, now| {
        db.knowledge_receipt(runner.binding().ok_or(Error::Unauthorized)?, input, now)
    })
    .await
    .map(Json)
}

async fn search(
    State(store): State<SharedStore>,
    Extension(runner): Extension<RunnerPrincipal>,
    Path(attempt): Path<i64>,
    Json(input): Json<Value>,
) -> Result<Json<Value>, Error> {
    let query = input["query"]
        .as_str()
        .filter(|q| !q.trim().is_empty() && q.chars().count() <= 160)
        .ok_or(Error::BadRequest("invalid knowledge query"))?
        .to_owned();
    let access = crate::hindsight::Access::Active {
        store,
        runner,
        attempt: Some(attempt),
        input: serde_json::json!({"query":query}),
    };
    let Some(plan) = access.plan().await? else {
        return Ok(Json(serde_json::json!({"references":[]})));
    };
    let rank = plan.search(&access).await;
    if !access.plan().await?.is_some_and(|p| p.matches(&plan)) {
        return Err(Error::Forbidden("knowledge scope changed"));
    }
    Ok(Json(serde_json::json!({"references":rank.hits})))
}

async fn memory(
    State(store): State<SharedStore>,
    Extension(runner): Extension<RunnerPrincipal>,
    Json(input): Json<Value>,
) -> Result<Json<Value>, Error> {
    let mut external = None;
    // When an explicit manifest is configured it is authoritative even on a miss.
    // A disabled or unmatched manifest cannot fall through to a broader index.
    let explicit = crate::hindsight::configured();
    if input["action"] == "query" && !explicit && crate::store::project_index::enabled() {
        let (r, i) = (runner.clone(), input.clone());
        let prepared = stored(store.clone(), move |db, now| {
            let work = i["work"].as_i64().unwrap_or_default();
            let preflight = db.project_memory(
                r.binding().ok_or(Error::Unauthorized)?,
                i,
                now,
                Some(&mut None),
                None,
                None,
            )?;
            let Some(snapshot) = preflight["index_snapshot"].as_str() else {
                return Ok(None);
            };
            let allowed = serde_json::from_value::<std::collections::BTreeSet<String>>(
                preflight["permitted"].clone(),
            )?;
            if allowed.is_empty() {
                return Ok(None);
            }
            Ok(db
                .index_scope(work)?
                .map(|scope| (scope, snapshot.to_owned(), allowed)))
        })
        .await?;
        if let Some((scope, snapshot, allowed)) = prepared {
            let query = input["query"].as_str().unwrap_or_default();
            external = crate::store::project_index::lookup(scope, query, &allowed)
                .await
                .map(|hits| (snapshot, hits));
        }
    }
    let mut ranked = None;
    if input["action"] == "query" && explicit {
        let access = crate::hindsight::Access::Active {
            store: store.clone(),
            runner: runner.clone(),
            attempt: None,
            input: input.clone(),
        };
        if let Some(plan) = access.plan().await? {
            let ranking = plan.search(&access).await;
            ranked = Some((plan, ranking));
        }
    }
    stored(store, move |db, now| {
        db.project_memory(
            runner.binding().ok_or(Error::Unauthorized)?,
            input,
            now,
            None,
            ranked,
            external,
        )
    })
    .await
    .map(Json)
}
