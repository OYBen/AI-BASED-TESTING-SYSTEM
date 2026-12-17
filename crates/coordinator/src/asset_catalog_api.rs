use axum::{
    Json, Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode, header},
    routing::{get, post},
};
use serde::Serialize;

use crate::{
    SharedStore,
    model::Error,
    store::asset_catalog::{
        Content, CrossSpaceAdopt, CrossSpacePublish, Grant, Project, ProjectRevision, Publish,
        RegisterProject, RegisterRevision, Revision, Select, Selection, Validate, Verification,
        Verify, Withdraw,
    },
    stored,
};

pub(crate) fn engineering_routes() -> Router<SharedStore> {
    Router::new()
        .route("/v1/asset-catalog/projects", post(register_project))
        .route("/v1/asset-catalog/revisions", post(register_revision))
        .route("/v1/asset-catalog/revisions/{id}/validate", post(validate))
        .route("/v1/asset-catalog/revisions/{id}/publish", post(publish))
        .route("/v1/asset-catalog/revisions/{id}/withdraw", post(withdraw))
}

pub(crate) fn project_routes() -> Router<SharedStore> {
    Router::new()
        .route(
            "/v1/asset-catalog/projects/{project}/revisions",
            get(list_revisions),
        )
        .route(
            "/v1/asset-catalog/projects/{project}/revisions/{id}",
            get(visible_revision),
        )
        .route(
            "/v1/asset-catalog/projects/{project}/revisions/{id}/content",
            get(visible_content),
        )
        .route(
            "/v1/asset-catalog/projects/{project}/revisions/{id}/verify",
            post(verify),
        )
        .route(
            "/v1/asset-catalog/projects/{project}/revisions/{id}/select",
            post(select),
        )
        .route(
            "/v1/asset-catalog/projects/{project}/selections/{id}",
            get(visible_selection),
        )
}

pub(crate) fn workspace_routes() -> Router<SharedStore> {
    Router::new()
        .route(
            "/v1/workspaces/{workspace}/asset-revisions/{id}/cross-space-publications",
            post(publish_cross_space),
        )
        .route(
            "/v1/workspaces/{workspace}/projects/{project}/asset-revisions/{id}/adopt",
            post(adopt_cross_space),
        )
}

async fn publish_cross_space(
    State(store): State<SharedStore>,
    Path((workspace, id)): Path<(String, i64)>,
    headers: HeaderMap,
    Json(input): Json<CrossSpacePublish>,
) -> Result<(StatusCode, Json<Grant>), Error> {
    let token = crate::human_api::bearer(&headers)?;
    let result = stored(store, move |db, now| {
        let actor = db.authenticate_workspace(&token)?;
        db.publish_cross_space_asset(&actor, &workspace, id, input, now)
    })
    .await?;
    Ok(created_json(result.0, result.1))
}

async fn adopt_cross_space(
    State(store): State<SharedStore>,
    Path((workspace, project, id)): Path<(String, String, i64)>,
    headers: HeaderMap,
    Json(input): Json<CrossSpaceAdopt>,
) -> Result<(StatusCode, Json<Selection>), Error> {
    let token = crate::human_api::bearer(&headers)?;
    let result = stored(store, move |db, now| {
        let actor = db.authenticate_workspace(&token)?;
        db.adopt_cross_space_asset(&actor, &workspace, &project, id, input, now)
    })
    .await?;
    Ok(created_json(result.0, result.1))
}

async fn list_revisions(
    State(store): State<SharedStore>,
    Path(project): Path<String>,
    headers: HeaderMap,
) -> Result<Json<Vec<ProjectRevision>>, Error> {
    let token = crate::human_api::bearer(&headers)?;
    stored(store, move |db, _| {
        db.catalog_project_revisions(&project, &token)
    })
    .await
    .map(Json)
}

async fn register_project(
    State(store): State<SharedStore>,
    Json(input): Json<RegisterProject>,
) -> Result<(StatusCode, Json<Project>), Error> {
    let (project, created) = stored(store, move |db, now| {
        db.catalog_register_project(input, now)
    })
    .await?;
    Ok(created_json(project, created))
}

async fn register_revision(
    State(store): State<SharedStore>,
    Json(input): Json<RegisterRevision>,
) -> Result<(StatusCode, Json<Revision>), Error> {
    let (revision, created) = stored(store, move |db, now| {
        db.catalog_register_revision(input, now)
    })
    .await?;
    Ok(created_json(revision, created))
}

async fn validate(
    State(store): State<SharedStore>,
    Path(id): Path<i64>,
    Json(input): Json<Validate>,
) -> Result<Json<Revision>, Error> {
    stored(store, move |db, now| db.catalog_validate(id, input, now))
        .await
        .map(Json)
}

async fn publish(
    State(store): State<SharedStore>,
    Path(id): Path<i64>,
    Json(input): Json<Publish>,
) -> Result<(StatusCode, Json<Grant>), Error> {
    let (grant, created) = stored(store, move |db, now| db.catalog_publish(id, input, now)).await?;
    Ok(created_json(grant, created))
}

async fn withdraw(
    State(store): State<SharedStore>,
    Path(id): Path<i64>,
    Json(input): Json<Withdraw>,
) -> Result<Json<Revision>, Error> {
    stored(store, move |db, now| db.catalog_withdraw(id, input, now))
        .await
        .map(Json)
}

async fn visible_revision(
    State(store): State<SharedStore>,
    Path((project, id)): Path<(String, i64)>,
    headers: HeaderMap,
) -> Result<Json<ProjectRevision>, Error> {
    let token = project_token(&headers)?;
    stored(store, move |db, _| {
        db.catalog_project_revision(&project, &token, id)
    })
    .await
    .map(Json)
}

async fn visible_content(
    State(store): State<SharedStore>,
    Path((project, id)): Path<(String, i64)>,
    headers: HeaderMap,
) -> Result<Json<Content>, Error> {
    let token = project_token(&headers)?;
    stored(store, move |db, _| db.catalog_content(&project, &token, id))
        .await
        .map(Json)
}

async fn verify(
    State(store): State<SharedStore>,
    Path((project, id)): Path<(String, i64)>,
    headers: HeaderMap,
    Json(input): Json<Verify>,
) -> Result<(StatusCode, Json<Verification>), Error> {
    let token = project_token(&headers)?;
    let (verification, created) = stored(store, move |db, now| {
        db.catalog_verify(&project, &token, id, input, now)
    })
    .await?;
    Ok(created_json(verification, created))
}

async fn select(
    State(store): State<SharedStore>,
    Path((project, id)): Path<(String, i64)>,
    headers: HeaderMap,
    Json(input): Json<Select>,
) -> Result<(StatusCode, Json<Selection>), Error> {
    let token = project_token(&headers)?;
    let (selection, created) = stored(store, move |db, now| {
        db.catalog_select(&project, &token, id, input, now)
    })
    .await?;
    Ok(created_json(selection, created))
}

async fn visible_selection(
    State(store): State<SharedStore>,
    Path((project, id)): Path<(String, i64)>,
    headers: HeaderMap,
) -> Result<Json<Selection>, Error> {
    let token = project_token(&headers)?;
    stored(store, move |db, _| {
        db.catalog_selection(&project, &token, id)
    })
    .await
    .map(Json)
}

fn project_token(headers: &HeaderMap) -> Result<String, Error> {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|header| header.strip_prefix("Bearer "))
        .map(str::to_owned)
        .ok_or(Error::NotFound)
}

fn created_json<T: Serialize>(value: T, created: bool) -> (StatusCode, Json<T>) {
    (
        if created {
            StatusCode::CREATED
        } else {
            StatusCode::OK
        },
        Json(value),
    )
}
