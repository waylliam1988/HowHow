use super::{
    ApiResult,
    session_view::{HistoryQuery, history_view},
};
use crate::{application::Application, files, session};
use axum::{
    Json, Router,
    extract::{Path, Query, State},
    routing::{get, post, put},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;
pub(super) fn routes() -> Router<Arc<Application>> {
    Router::new()
        .route("/api/sessions", post(create_session))
        .route("/api/sessions/{id}", get(snapshot))
        .route("/api/sessions/{id}/draft", put(save_draft))
        .route("/api/sessions/{id}/file", post(preview_file))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewSession {
    project: String,
    #[serde(default = "register_project_default")]
    register_project: bool,
}

fn register_project_default() -> bool {
    true
}

async fn create_session(
    State(app): State<Arc<Application>>,
    Json(request): Json<NewSession>,
) -> ApiResult {
    let project = tokio::task::spawn_blocking(move || -> anyhow::Result<_> {
        crate::errors::project_path(&request.project)
    })
    .await??;
    if request.register_project {
        let mut owner = app.navigation.lock().await;
        let mut next = owner.clone();
        next.register(project.clone());
        app.store
            .save_preference("navigation", &serde_json::to_string(&next)?)
            .await?;
        *owner = next;
    }
    let mut session = session::Session::new(project);
    session.experience.permission = Some(crate::experience::settings(&app).await?.permission);
    app.store.save(&session).await?;
    app.sessions.write().await.insert(
        session.id.clone(),
        Arc::new(session::SessionHandle::new(session.clone())),
    );
    let _ = app.session_updates.send(());
    Ok(Json(json!(session)))
}

async fn snapshot(
    State(app): State<Arc<Application>>,
    Path(id): Path<String>,
    Query(query): Query<HistoryQuery>,
) -> ApiResult {
    let handle = app.session(&id).await?;
    let owner = handle.owner.lock().await;
    Ok(Json(history_view(&owner, &query)))
}
#[derive(serde::Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum PreviewRequest {
    Lines { path: String, line: usize },
    Bytes(files::ByteReadRequest),
}

async fn preview_file(
    State(app): State<Arc<Application>>,
    Path(id): Path<String>,
    Json(request): Json<PreviewRequest>,
) -> ApiResult {
    let project = app.session(&id).await?.owner.lock().await.project.clone();
    let result = tokio::task::spawn_blocking(move || -> anyhow::Result<Value> {
        // Viewing a document never registers a model read reference or grants edit authority.
        let (mut result, reference) = match request {
            PreviewRequest::Lines { path, line } => files::read_file(
                &project,
                &session::RunId::new(),
                &files::ReadRequest {
                    path,
                    offset: line,
                    limit: 2000,
                },
            )?,
            PreviewRequest::Bytes(request) => {
                files::read_file_bytes(&project, &session::RunId::new(), &request)?
            }
        };
        if let Some(object) = result.as_object_mut() {
            object.remove("instructions");
            object.insert("version".into(), json!(reference.version));
        }
        Ok(result)
    })
    .await??;
    Ok(Json(result))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DraftRequest {
    text: String,
}

async fn save_draft(
    State(app): State<Arc<Application>>,
    Path(id): Path<String>,
    Json(request): Json<DraftRequest>,
) -> ApiResult {
    let handle = app.session(&id).await?;
    let mut owner = handle.owner.lock().await;
    let mut next = owner.clone();
    next.draft.text = request.text;
    let visibility_changed = owner.summary().blank != next.summary().blank;
    app.store.save(&next).await?;
    *owner = next;
    if visibility_changed {
        let _ = app.session_updates.send(());
    }
    Ok(Json(json!(owner.draft)))
}
