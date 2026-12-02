use super::{ApiResult, session_view};
use crate::errors::ErrorCode;
use crate::{application::Application, navigation, session};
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
        .route("/api/sessions", get(list_sessions))
        .route("/api/sessions/search", post(search_sessions))
        .route(
            "/api/navigation",
            get(get_navigation).post(update_navigation),
        )
        .route(
            "/api/sessions/{id}/navigation",
            post(update_session_navigation),
        )
}
pub(super) async fn session_summaries(app: &Application) -> Vec<session::SessionSummary> {
    let handles: Vec<_> = app.sessions.read().await.values().cloned().collect();
    let mut sessions = Vec::new();
    for handle in handles {
        let owner = handle.owner.lock().await;
        sessions.push(owner.summary());
    }
    sessions.sort_by(|a, b| {
        b.updated_ms
            .cmp(&a.updated_ms)
            .then_with(|| a.id.0.cmp(&b.id.0))
    });
    sessions
}

async fn list_sessions(State(app): State<Arc<Application>>) -> ApiResult {
    Ok(Json(
        json!({"sessions":session_summaries(&app).await,"navigation":navigation_view(&app).await}),
    ))
}

pub(super) async fn navigation_view(app: &Application) -> navigation::Navigation {
    app.navigation.lock().await.clone()
}

async fn get_navigation(State(app): State<Arc<Application>>) -> ApiResult {
    Ok(Json(json!(navigation_view(&app).await)))
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum NavigationAction {
    RenameProject {
        project: std::path::PathBuf,
        title: String,
    },
    RemoveProject {
        project: std::path::PathBuf,
    },
    ReorderProjects {
        order: Vec<std::path::PathBuf>,
    },
    AddProject {
        project: String,
    },
    View {
        group_by: navigation::GroupBy,
        order_by: navigation::OrderBy,
        archived_filter: navigation::ArchivedFilter,
    },
    Collapse {
        project: std::path::PathBuf,
        collapsed: bool,
    },
    Reorder {
        key: String,
        order: Vec<session::SessionId>,
    },
}

#[cfg(test)]
pub(super) fn parse_navigation_sample(body: &str) -> serde_json::Result<()> {
    serde_json::from_str::<NavigationAction>(body).map(drop)
}

async fn update_navigation(
    State(app): State<Arc<Application>>,
    Json(action): Json<NavigationAction>,
) -> ApiResult {
    let project = if let NavigationAction::AddProject { project } = &action {
        let raw = project.clone();
        Some(
            tokio::task::spawn_blocking(move || -> anyhow::Result<_> {
                crate::errors::project_path(&raw)
            })
            .await??,
        )
    } else {
        None
    };
    if let NavigationAction::Reorder { key, order } = &action {
        let rows = session_summaries(&app).await;
        let registered = app.navigation.lock().await.projects.clone();
        let unique: std::collections::HashSet<_> = order.iter().collect();
        if !(unique.len() == order.len()
            && order.iter().all(|id| {
                rows.iter().any(|row| {
                    row.id == *id
                        && (key == "$flat"
                            || key == "$ungrouped" && !registered.contains(&row.project)
                            || row.project.to_string_lossy() == *key)
                })
            }))
        {
            return Err(crate::errors::error(
                ErrorCode::InvalidOrder,
                "排序包含重复项或其他项目的会话",
            )
            .into());
        }
    }
    let mut owner = app.navigation.lock().await;
    let mut next = owner.clone();
    match action {
        NavigationAction::RenameProject { project, title } => next.rename(&project, title)?,
        NavigationAction::RemoveProject { project } => next.remove(&project),
        NavigationAction::ReorderProjects { order } => {
            if !(order.len() == next.projects.len()
                && order.iter().collect::<std::collections::HashSet<_>>().len() == order.len()
                && order.iter().all(|path| next.projects.contains(path)))
            {
                return Err(crate::errors::error(
                    ErrorCode::InvalidOrder,
                    "工作区顺序已变化，请刷新后再试。",
                )
                .into());
            }
            next.projects = order;
        }
        NavigationAction::AddProject { .. } => {
            if let Some(path) = project {
                next.register(path);
            }
        }
        NavigationAction::View {
            group_by,
            order_by,
            archived_filter,
        } => {
            next.group_by = group_by;
            next.order_by = order_by;
            next.archived_filter = archived_filter;
        }
        NavigationAction::Collapse { project, collapsed } => {
            next.collapsed.retain(|path| *path != project);
            if collapsed {
                next.collapsed.push(project);
            }
        }
        NavigationAction::Reorder { key, order } => {
            next.order_by = navigation::OrderBy::Manual;
            next.session_orders.insert(key, order);
        }
    }
    app.store
        .save_preference("navigation", &serde_json::to_string(&next)?)
        .await?;
    *owner = next.clone();
    drop(owner);
    let _ = app.session_updates.send(());
    Ok(Json(json!(next)))
}

async fn update_session_navigation(
    State(app): State<Arc<Application>>,
    Path(id): Path<String>,
    Json(action): Json<navigation::SessionAction>,
) -> ApiResult {
    let handle = app.session(&id).await?;
    let mut owner = handle.owner.lock().await;
    let mut next = owner.clone();
    navigation::apply(&mut next, action)?;
    app.publish(&handle, &next).await?;
    *owner = next;
    Ok(Json(session_view(&owner)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SearchSessions {
    query: String,
    archived_filter: navigation::ArchivedFilter,
}

async fn search_sessions(
    State(app): State<Arc<Application>>,
    Json(request): Json<SearchSessions>,
) -> ApiResult {
    let query = request.query.trim();
    if query.is_empty() || query.contains('\0') || query.encode_utf16().count() > 500 {
        return Err(
            crate::errors::error(ErrorCode::InvalidQuery, "搜索文本须为 1–500 个字符").into(),
        );
    }
    let handles: Vec<_> = app.sessions.read().await.values().cloned().collect();
    let mut hits = Vec::new();
    for handle in handles {
        let owner = handle.owner.lock().await;
        let archived = owner.navigation.visibility == navigation::Visibility::Archived;
        if matches!(request.archived_filter, navigation::ArchivedFilter::Default) && archived
            || matches!(request.archived_filter, navigation::ArchivedFilter::Only) && !archived
        {
            continue;
        }
        if let Some(hit) = navigation::search(&owner, query) {
            hits.push(hit);
        }
    }
    Ok(Json(json!({"hits":hits})))
}
