//! Persisted conversation interactions and operator-owned configuration.
use crate::errors::ErrorCode;
use crate::{application::Application, context, files, http::ApiResult, provider, session};
use axum::{
    Json, Router,
    extract::{Path, State},
    routing::{get, post},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::HashMap, sync::Arc};
mod fork;
mod queue;
mod settings;

pub(crate) use queue::QueueRequest;
pub use queue::{hold_queue, queue_worker};
pub(crate) use settings::environment_credential;
pub use settings::{capture, connection, settings};
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PermissionPreset {
    ReadOnly,
    AskEveryCommand,
    #[default]
    RememberExact,
    AllowCommands,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Profile {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_name: Option<String>,
    pub connection: provider::Connection,
    #[serde(default)]
    pub capability: Option<crate::models::Capability>,
    #[serde(default)]
    pub images: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential_env: Option<String>,
    #[serde(default, skip_serializing)]
    pub credential_source: Option<String>,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Settings {
    pub profiles: Vec<Profile>,
    pub permission: PermissionPreset,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Origin {
    pub session_id: session::SessionId,
    pub message_id: session::MessageId,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inherited_through: Option<session::MessageId>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Conversation {
    pub origin: Option<Origin>,
    pub profile_id: Option<String>,
    pub permission: Option<PermissionPreset>,
    #[serde(default)]
    pub queue: Vec<QueuedInput>,
    #[serde(default)]
    pub attachments: Vec<crate::attachments::Attachment>,
    #[serde(default)]
    pub message_attachments: HashMap<String, Vec<String>>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum QueueState {
    Pending,
    Held { reason: String },
    Sending,
    Included { run_id: session::RunId },
    Removed,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct QueuedInput {
    pub id: String,
    pub text: String,
    pub attachments: Vec<String>,
    pub state: QueueState,
}

pub fn routes() -> Router<Arc<Application>> {
    Router::new()
        .merge(settings::routes())
        .merge(queue::routes())
        .merge(fork::routes())
        .route("/api/sessions/{id}/files", post(list_files))
        .route("/api/sessions/{id}/context", get(context_info))
}
async fn list_files(
    State(app): State<Arc<Application>>,
    Path(id): Path<String>,
    Json(request): Json<FileBrowserRequest>,
) -> ApiResult {
    let project = app.session(&id).await?.owner.lock().await.project.clone();
    crate::errors::require(
        request
            .query
            .as_ref()
            .is_none_or(|query| query.len() <= 4096),
        ErrorCode::InvalidPattern,
        "文件搜索最多接受 4096 字节。",
    )?;
    crate::errors::require(
        request.exclusions.len() <= 64
            && request.exclusions.iter().all(|rule| {
                !rule.is_empty()
                    && rule.len() <= 256
                    && !rule.contains(['\\', ':', '\0'])
                    && rule.split('/').all(|part| !matches!(part, "" | "." | ".."))
            }),
        ErrorCode::InvalidPattern,
        "排除项须为名称或工作区相对路径。",
    )?;
    let result = tokio::task::spawn_blocking(move || {
        files::list_paths(
            &project,
            &files::GlobRequest {
                path: request.path,
                pattern: request.pattern,
                limit: request.limit,
            },
            request.show_hidden,
            &request.exclusions,
            request.query.as_deref(),
            request.respect_ignores,
            None,
        )
    })
    .await??;
    Ok(Json(result))
}

#[derive(Deserialize)]
struct FileBrowserRequest {
    #[serde(default = "file_root")]
    path: String,
    #[serde(default = "file_pattern")]
    pattern: String,
    #[serde(default = "file_limit")]
    limit: usize,
    #[serde(default)]
    show_hidden: bool,
    #[serde(default)]
    exclusions: Vec<String>,
    query: Option<String>,
    #[serde(default = "respect_ignores")]
    respect_ignores: bool,
}

fn respect_ignores() -> bool {
    true
}

fn file_root() -> String {
    ".".into()
}
fn file_pattern() -> String {
    "*".into()
}
fn file_limit() -> usize {
    200
}

async fn context_info(State(app): State<Arc<Application>>, Path(id): Path<String>) -> ApiResult {
    let owner = app.session(&id).await?.owner.lock().await.clone();
    let instructions = if let Some(base) = &owner.project_instructions {
        base.root.clone()
    } else {
        let project = owner.project.clone();
        tokio::task::spawn_blocking(move || crate::files::read_instruction(&project, "AGENTS.md"))
            .await??
    };
    let image_directory = crate::image_resize::directory(&app.data_dir);
    let vision = owner
        .runs
        .last()
        .and_then(|run| run.image_directory(&image_directory));
    let messages = context::build_messages(
        &owner,
        &owner
            .runs
            .last()
            .map(|run| run.id.clone())
            .unwrap_or_else(session::RunId::new),
        instructions.as_deref().unwrap_or_default(),
        &crate::shell::guidance(&app.shell),
        false,
        vision,
    );
    let system = context::estimate_value(&messages.first().cloned().unwrap_or(Value::Null));
    let tools = context::estimate_value(&provider::tool_schemas(
        provider::ToolSet::for_session(&owner).with_vision(vision.is_some()),
    ));
    let conversation = context::estimate_value(&json!(&messages[1..]));
    Ok(Json(
        json!({"system":system,"tools":tools,"messages":conversation,"counting":"estimated","notice":"组成按同一 UTF-8 估算器计算，不冒充服务端逐项 tokenizer 结果"}),
    ))
}
pub(crate) fn validate_text(text: &str) -> anyhow::Result<()> {
    crate::errors::require(
        !text.trim().is_empty() && text.len() <= 256 * 1024,
        ErrorCode::InvalidMessage,
        "消息为空或超过 256 KiB",
    )?;
    Ok(())
}
