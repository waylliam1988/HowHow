use super::Origin;
use crate::errors::ErrorCode;
use crate::{application::Application, context, http::ApiResult, session};
use axum::{
    Json, Router,
    extract::{Path, State},
    routing::post,
};
use serde::Deserialize;
use std::{collections::HashMap, sync::Arc};
pub(super) fn routes() -> Router<Arc<Application>> {
    Router::new().route("/api/sessions/{id}/fork", post(fork))
}
#[derive(Deserialize)]
struct ForkRequest {
    message_id: Option<String>,
}
async fn fork(
    State(app): State<Arc<Application>>,
    Path(id): Path<String>,
    Json(request): Json<ForkRequest>,
) -> ApiResult {
    let source = app.session(&id).await?.owner.lock().await.clone();
    let target = source
        .messages
        .iter()
        .rposition(|message| {
            request.message_id.as_ref().map_or_else(
                || {
                    source
                        .runs
                        .iter()
                        .any(|run| run.final_message_id.as_ref() == Some(&message.id))
                },
                |id| message.id.0 == *id,
            )
        })
        .ok_or_else(|| {
            crate::errors::error(ErrorCode::NoCompletedTurn, "没有可分叉的已完成回答")
        })?;
    let boundary = &source.messages[target];
    crate::errors::require(
        source.runs.iter().any(|run| {
            run.id == boundary.run_id && matches!(run.state, session::RunState::Finished { .. })
        }) && boundary.role == session::Role::Assistant
            && boundary.finish_reason.as_deref() == Some("stop")
            && !boundary
                .blocks
                .iter()
                .any(|block| matches!(block.content, session::BlockContent::Tool { .. })),
        ErrorCode::InvalidFork,
        "请选择完整的助手回答",
    )?;
    let mut child = session::Session::new(source.project.clone());
    child.title = format!(
        "{} · 分支",
        source.title.chars().take(60).collect::<String>()
    );
    child.navigation.renamed = true;
    child.model_selection = source.model_selection.clone();
    child.experience = source.experience.clone();
    child.experience.queue.clear();
    child.experience.origin = Some(Origin {
        session_id: source.id.clone(),
        message_id: boundary.id.clone(),
        title: source.title.clone(),
        inherited_through: None,
    });
    child.messages = source.messages[..=target].to_vec();
    let mut run_ids = HashMap::new();
    let mut message_ids = HashMap::new();
    for message in &mut child.messages {
        let original = message.id.0.clone();
        message.id = session::MessageId::new();
        message_ids.insert(original, message.id.clone());
        message.run_id = run_ids
            .entry(message.run_id.0.clone())
            .or_insert_with(session::RunId::new)
            .clone();
        for block in message.blocks_mut() {
            block.id = session::BlockId::new();
        }
    }
    child.runs = source
        .runs
        .iter()
        .filter(|run| run_ids.contains_key(&run.id.0))
        .cloned()
        .map(|mut run| {
            run.id = run_ids[&run.id.0].clone();
            run.files.clear();
            run.undo = None;
            run.final_message_id = run
                .final_message_id
                .and_then(|id| message_ids.get(&id.0).cloned());
            run
        })
        .collect();
    if let Some(origin) = &mut child.experience.origin {
        origin.inherited_through = child.messages.last().map(|message| message.id.clone());
    }
    child.experience.message_attachments = source
        .experience
        .message_attachments
        .iter()
        .filter_map(|(id, items)| {
            message_ids
                .get(id)
                .map(|next| (next.0.clone(), items.clone()))
        })
        .collect();
    child.projection = source.projection.clone();
    child.projection.covered_through = child
        .projection
        .covered_through
        .and_then(|id| message_ids.get(&id.0).cloned());
    child.projection.summary_message_id = child
        .projection
        .summary_message_id
        .and_then(|id| message_ids.get(&id.0).cloned());
    child.projection.pinned_user_ids.clear();
    child.projection.checkpoints.retain_mut(|checkpoint| {
        let Some(summary_id) = message_ids.get(&checkpoint.summary_id.0) else {
            return false;
        };
        let Some(source_ids) = checkpoint
            .source_ids
            .iter()
            .map(|id| message_ids.get(&id.0).cloned())
            .collect::<Option<Vec<_>>>()
        else {
            return false;
        };
        checkpoint.summary_id = summary_id.clone();
        checkpoint.source_ids = source_ids;
        true
    });
    child.projection.last_attempt = context::CompactionAttempt::None;
    child.project_instructions = source.project_instructions;
    if let Some(base) = &mut child.project_instructions
        && let Some(anchor) = base.recovered_at.take()
    {
        base.recovered_at = message_ids.get(&anchor.0).cloned();
        if base.recovered_at.is_none() {
            base.recovered.clear();
        }
    }
    app.store.save(&child).await?;
    app.index_session(&child).await;
    let result = crate::http::session_view(&child);
    app.sessions.write().await.insert(
        child.id.clone(),
        Arc::new(session::SessionHandle::new(child)),
    );
    let _ = app.session_updates.send(());
    Ok(Json(result))
}
