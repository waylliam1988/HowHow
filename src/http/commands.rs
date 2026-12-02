use super::ApiResult;
use crate::errors::ErrorCode;
use crate::{application::Application, approval, session};
use axum::{
    Json, Router,
    extract::{Path, State},
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::json;
use std::sync::Arc;
pub(super) fn routes() -> Router<Arc<Application>> {
    Router::new()
        .route("/api/commands/{id}", get(command_snapshot))
        .route("/api/commands/{id}/decision", post(command_decision))
        .route(
            "/api/commands/{id}/revoke-permission",
            post(revoke_permission),
        )
}
async fn command_handle(
    app: &Application,
    id: &str,
) -> anyhow::Result<Arc<session::SessionHandle>> {
    app.command_session(id).await
}

async fn command_snapshot(
    State(app): State<Arc<Application>>,
    Path(id): Path<String>,
) -> ApiResult {
    let handle = command_handle(&app, &id).await?;
    let owner = handle.owner.lock().await;
    Ok(Json(json!(
        owner.commands.iter().find(|command| command.id.0 == id)
    )))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DecisionRequest {
    decision: approval::Decision,
}

async fn command_decision(
    State(app): State<Arc<Application>>,
    Path(id): Path<String>,
    Json(request): Json<DecisionRequest>,
) -> ApiResult {
    let handle = command_handle(&app, &id).await?;
    let mut owner = handle.owner.lock().await;
    let mut next = owner.clone();
    let command = approval::apply_decision(&mut next, &approval::CommandId(id), request.decision)?;
    app.store.save(&next).await?;
    *owner = next;
    let _ = handle.updates.send(());
    handle.command_decisions.notify_waiters();
    Ok(Json(json!(command)))
}

async fn revoke_permission(
    State(app): State<Arc<Application>>,
    Path(id): Path<String>,
) -> ApiResult {
    let handle = command_handle(&app, &id).await?;
    let mut owner = handle.owner.lock().await;
    let binding = owner
        .commands
        .iter()
        .find(|command| command.id.0 == id)
        .ok_or_else(|| crate::errors::error(ErrorCode::CommandNotFound, "CommandNotFound"))?
        .binding
        .clone();
    owner.permissions.revoke(&binding);
    let _ = handle.updates.send(());
    Ok(Json(json!({"revoked":true})))
}
