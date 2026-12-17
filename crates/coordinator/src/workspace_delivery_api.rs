use axum::{
    Json, Router,
    extract::{Path, State},
    http::HeaderMap,
    routing::{get, post},
};
use serde_json::Value;

use crate::{
    SharedStore,
    human_api::bearer,
    model::Error,
    store::workspace_delivery::{
        AssetAdoption, AssetPublication, AssetWithdraw, IterationLink, ProjectReport,
        PublicationRecord, ReportReference, SnapshotKind,
    },
    stored,
};

pub(crate) fn routes() -> Router<SharedStore> {
    Router::new()
        .route(
            "/v1/workspaces/{workspace}/projects/{project}/iteration-links",
            get(list_iteration_links).post(add_iteration_link),
        )
        .route(
            "/v1/workspaces/{workspace}/projects/{project}/reports",
            post(create_project_report),
        )
        .route(
            "/v1/workspaces/{workspace}/projects/{project}/report-references",
            post(add_report_reference),
        )
        .route(
            "/v1/workspaces/{workspace}/projects/{project}/reports/{version}",
            get(project_report),
        )
        .route(
            "/v1/tasks/{task}/report-snapshots/{kind}/{snapshot}/identity",
            get(report_source_identity),
        )
        .route(
            "/v1/workspaces/{workspace}/asset-revisions/{revision}/publications",
            post(publish_asset),
        )
        .route(
            "/v1/workspaces/{workspace}/asset-revisions/{revision}/withdraw",
            post(withdraw_asset),
        )
        .route(
            "/v1/workspaces/{workspace}/asset-publications/{id}",
            get(read_asset_publication),
        )
        .route(
            "/v1/workspaces/{workspace}/asset-publications/{id}/tasks/{task}/adopt",
            post(adopt_asset),
        )
        .merge(crate::asset_catalog_api::workspace_routes())
}

async fn add_iteration_link(
    State(store): State<SharedStore>,
    Path((workspace, project)): Path<(String, String)>,
    headers: HeaderMap,
    Json(input): Json<IterationLink>,
) -> Result<Json<Value>, Error> {
    let token = bearer(&headers)?;
    stored(store, move |store, now| {
        let actor = store.authenticate_workspace(&token)?;
        store.add_iteration_link(&actor, &workspace, &project, input, now)
    })
    .await
    .map(Json)
}

async fn list_iteration_links(
    State(store): State<SharedStore>,
    Path((workspace, project)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Json<Value>, Error> {
    let token = bearer(&headers)?;
    stored(store, move |store, _| {
        let actor = store.authenticate_workspace(&token)?;
        store.iteration_links(&actor, &workspace, &project)
    })
    .await
    .map(Json)
}

async fn create_project_report(
    State(store): State<SharedStore>,
    Path((workspace, project)): Path<(String, String)>,
    headers: HeaderMap,
    Json(input): Json<ProjectReport>,
) -> Result<Json<Value>, Error> {
    let token = bearer(&headers)?;
    stored(store, move |store, now| {
        let actor = store.authenticate_workspace(&token)?;
        store.create_project_report(&actor, &workspace, &project, input, now)
    })
    .await
    .map(Json)
}

async fn add_report_reference(
    State(store): State<SharedStore>,
    Path((workspace, project)): Path<(String, String)>,
    headers: HeaderMap,
    Json(input): Json<ReportReference>,
) -> Result<Json<Value>, Error> {
    let token = bearer(&headers)?;
    stored(store, move |store, now| {
        let actor = store.authenticate_workspace(&token)?;
        store.add_report_reference(&actor, &workspace, &project, input, now)
    })
    .await
    .map(Json)
}

async fn project_report(
    State(store): State<SharedStore>,
    Path((workspace, project, version)): Path<(String, String, i64)>,
    headers: HeaderMap,
) -> Result<Json<Value>, Error> {
    let token = bearer(&headers)?;
    stored(store, move |store, _| {
        let actor = store.authenticate_workspace(&token)?;
        store.project_report_references(&actor, &workspace, &project, version)
    })
    .await
    .map(Json)
}

async fn report_source_identity(
    State(store): State<SharedStore>,
    Path((task, kind, snapshot)): Path<(i64, SnapshotKind, i64)>,
    headers: HeaderMap,
) -> Result<Json<Value>, Error> {
    let token = bearer(&headers)?;
    stored(store, move |store, _| {
        let actor = store.authenticate_workspace(&token)?;
        store.report_source_identity(&actor, task, kind, snapshot)
    })
    .await
    .map(Json)
}

async fn publish_asset(
    State(store): State<SharedStore>,
    Path((workspace, revision)): Path<(String, i64)>,
    headers: HeaderMap,
    Json(input): Json<AssetPublication>,
) -> Result<Json<PublicationRecord>, Error> {
    let token = bearer(&headers)?;
    stored(store, move |store, now| {
        let actor = store.authenticate_workspace(&token)?;
        store.publish_workspace_asset(&actor, &workspace, revision, input, now)
    })
    .await
    .map(Json)
}

async fn read_asset_publication(
    State(store): State<SharedStore>,
    Path((workspace, id)): Path<(String, i64)>,
    headers: HeaderMap,
) -> Result<Json<Value>, Error> {
    let token = bearer(&headers)?;
    stored(store, move |store, now| {
        let actor = store.authenticate_workspace(&token)?;
        store.workspace_asset_publication(&actor, &workspace, id, now)
    })
    .await
    .map(Json)
}

async fn adopt_asset(
    State(store): State<SharedStore>,
    Path((workspace, id, task)): Path<(String, i64, i64)>,
    headers: HeaderMap,
    Json(input): Json<AssetAdoption>,
) -> Result<Json<Value>, Error> {
    let token = bearer(&headers)?;
    stored(store, move |store, now| {
        let actor = store.authenticate_workspace(&token)?;
        store.adopt_workspace_asset(&actor, &workspace, id, task, input, now)
    })
    .await
    .map(Json)
}

async fn withdraw_asset(
    State(store): State<SharedStore>,
    Path((workspace, revision)): Path<(String, i64)>,
    headers: HeaderMap,
    Json(input): Json<AssetWithdraw>,
) -> Result<Json<Value>, Error> {
    let token = bearer(&headers)?;
    stored(store, move |store, now| {
        let actor = store.authenticate_workspace(&token)?;
        store.withdraw_workspace_asset(&actor, &workspace, revision, input, now)
    })
    .await
    .map(Json)
}
