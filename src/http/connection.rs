use super::{ApiResult, session_view};
use crate::errors::ErrorCode;
use crate::{application::Application, provider};
use axum::{
    Json, Router,
    extract::{Path, State},
    routing::{get, post, put},
};
use serde::Deserialize;
use serde_json::json;
use std::sync::Arc;
pub(super) fn routes() -> Router<Arc<Application>> {
    Router::new()
        .route("/api/bootstrap", get(bootstrap))
        .route("/api/connection", put(connect))
        .route("/api/models", post(discover_models))
        .route("/api/pickers", post(start_picker))
        .route("/api/pickers/{id}", get(picker_status))
        .route("/api/sessions/{id}/model", put(select_model))
}
async fn bootstrap(State(app): State<Arc<Application>>) -> ApiResult {
    let connection = app.connection.read().await.clone();
    Ok(Json(
        json!({"connection":connection,"model_name":connection.as_ref().map(|connection|crate::models::short_name(&connection.model)),"stage":3,"shell":app.shell}),
    ))
}

async fn start_picker(
    State(app): State<Arc<Application>>,
    Json(request): Json<crate::directories::PickRequest>,
) -> ApiResult {
    Ok(Json(json!(crate::directories::start(app, request).await?)))
}

async fn picker_status(State(app): State<Arc<Application>>, Path(id): Path<String>) -> ApiResult {
    let owner = app.picker.lock().await;
    if let Some((_, result)) = owner.results.iter().find(|(key, _)| key == &id) {
        return Ok(Json(json!(result)));
    }
    if owner.active.as_ref() == Some(&id) {
        return Ok(Json(json!({"kind":"selecting","id":id})));
    }
    Err(crate::errors::error(ErrorCode::PickerNotFound, "选择记录已过期，请重新打开。").into())
}

async fn select_model(
    State(app): State<Arc<Application>>,
    Path(id): Path<String>,
    Json(selection): Json<crate::models::Selection>,
) -> ApiResult {
    let handle = app.session(&id).await?;
    let snapshot = handle.owner.lock().await.clone();
    let profile_id = snapshot.experience.profile_id.clone();
    let (mut connection, mut capability) = crate::experience::connection(&app, &snapshot).await?;
    if connection.model != selection.model {
        capability = None;
    }
    connection.select_model(selection.model.clone());
    connection.reasoning = selection.reasoning;
    crate::experience::capture(&app, connection, capability).await?;
    let mut owner = handle.owner.lock().await;
    let mut next = owner.clone();
    crate::errors::require(
        next.experience.profile_id == profile_id,
        ErrorCode::ProfileChanged,
        "连接已变更，请重新选择模型",
    )?;
    next.model_selection = Some(selection);
    app.publish(&handle, &next).await?;
    *owner = next;
    Ok(Json(session_view(&owner)))
}

async fn connect(
    State(app): State<Arc<Application>>,
    Json(connection): Json<provider::Connection>,
) -> ApiResult {
    let connection = provider::capture_connection(&app.client, connection).await?;
    app.store
        .save_preference("connection", &serde_json::to_string(&connection)?)
        .await?;
    *app.connection.write().await = Some(connection.clone());
    Ok(Json(
        json!({"model_name":crate::models::short_name(&connection.model),"connection":connection}),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DiscoverRequest {
    base_url: String,
    profile_id: Option<String>,
    credential: Option<String>,
    credential_env: Option<String>,
    protocol: Option<provider::Protocol>,
}

async fn discover_models(
    State(app): State<Arc<Application>>,
    Json(request): Json<DiscoverRequest>,
) -> ApiResult {
    let profile = if let Some(id) = request.profile_id {
        crate::experience::settings(&app)
            .await?
            .profiles
            .into_iter()
            .find(|profile| {
                profile.id == id
                    && profile.connection.base_url == request.base_url.trim().trim_end_matches('/')
            })
    } else {
        None
    };
    let protocol = request
        .protocol
        .or_else(|| profile.as_ref().map(|profile| profile.connection.protocol))
        .unwrap_or_default();
    let credential = request
        .credential
        .or_else(|| profile.as_ref()?.credential.clone())
        .filter(|key| !key.is_empty());
    let credential_env = request
        .credential_env
        .or_else(|| profile?.credential_env)
        .filter(|name| !name.is_empty());
    let credential = if credential.is_none()
        && let Some(name) = credential_env
    {
        crate::experience::environment_credential(&name)?
    } else {
        credential
    };
    let (base_url, models) =
        crate::models::discover(&app.client, &request.base_url, credential, protocol).await?;
    Ok(Json(json!({"base_url":base_url,"data":models})))
}
