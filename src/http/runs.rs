use super::ApiResult;
use crate::{
    agent,
    application::Application,
    experience::{QueueRequest, validate_text},
    files, run_backup, session, shell,
};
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
        .route("/api/sessions/{id}/runs", post(submit_run))
        .route("/api/sessions/{id}/retry", post(retry_run))
        .route("/api/sessions/{id}/outputs", post(read_output))
        .route("/api/runs/{run_id}/stop", post(stop))
        .route("/api/runs/{run_id}/changes", get(changes))
        .route("/api/runs/{run_id}/undo", post(undo))
        .route("/api/runs/{run_id}/steering", post(steer))
        .route(
            "/api/runs/{run_id}/steering/{message_id}",
            get(get_steering),
        )
        .route(
            "/api/runs/{run_id}/steering/{message_id}/withdraw",
            post(withdraw),
        )
        .route(
            "/api/sessions/{id}/restore-draft/{message_id}",
            post(restore_draft),
        )
        .route("/api/runs/{id}/steering/{message}/edit", put(edit_steering))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Submission {
    client_message_id: String,
    text: String,
    #[serde(default)]
    attachments: Vec<String>,
}

impl Submission {
    fn check_attachment_match(&self, existing: &[String]) -> anyhow::Result<()> {
        crate::errors::require(
            existing == self.attachments,
            "MessageIdConflict: 附件与原消息不一致",
        )
    }
}

fn validate_submission(request: &Submission) -> anyhow::Result<()> {
    uuid::Uuid::parse_str(&request.client_message_id)?;
    crate::experience::validate_text(&request.text)
}

async fn submit_run(
    State(app): State<Arc<Application>>,
    Path(id): Path<String>,
    Json(request): Json<Submission>,
) -> ApiResult {
    validate_submission(&request)?;
    let handle = app.session(&id).await?;
    {
        let owner = handle.owner.lock().await;
        let existing = owner
            .experience
            .message_attachments
            .get(&request.client_message_id)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        if owner
            .messages
            .iter()
            .any(|message| message.id.0 == request.client_message_id)
            || !existing.is_empty()
        {
            request.check_attachment_match(existing)?;
        }
    }
    if !request.attachments.is_empty() {
        let mut owner = handle.owner.lock().await;
        crate::attachments::validate_ids(&owner, &request.attachments)?;
        if let Some(existing) = owner
            .experience
            .message_attachments
            .get(&request.client_message_id)
        {
            request.check_attachment_match(existing)?;
        } else {
            let mut next = owner.clone();
            next.experience.message_attachments.insert(
                request.client_message_id.clone(),
                request.attachments.clone(),
            );
            app.store.save(&next).await?;
            *owner = next;
        }
    }
    let run_id = agent::start_run(
        app,
        handle,
        session::MessageId(request.client_message_id),
        request.text,
    )
    .await?;
    Ok(Json(json!({"run_id":run_id})))
}

async fn run_handle(app: &Application, id: &str) -> anyhow::Result<Arc<session::SessionHandle>> {
    app.run_session(id).await
}

#[derive(Deserialize)]
struct RetryRequest {
    run_id: session::RunId,
    client_message_id: String,
}

async fn retry_run(
    State(app): State<Arc<Application>>,
    Path(id): Path<String>,
    Json(request): Json<RetryRequest>,
) -> ApiResult {
    uuid::Uuid::parse_str(&request.client_message_id)?;
    let handle = app.session(&id).await?;
    let run_id = agent::start_run_checked(
        app,
        handle,
        session::MessageId(request.client_message_id),
        String::new(),
        Some(request.run_id),
    )
    .await?;
    Ok(Json(json!({"run_id":run_id})))
}

async fn steer(
    State(app): State<Arc<Application>>,
    Path(id): Path<String>,
    Json(request): Json<Submission>,
) -> ApiResult {
    validate_submission(&request)?;
    let handle = run_handle(&app, &id).await?;
    let references =
        crate::references::prepare(&app, &handle, &request.client_message_id, &request.text)
            .await?;
    let mut owner = handle.owner.lock().await;
    let mut next = owner.clone();
    if !references.is_empty() {
        next.experience
            .message_references
            .insert(request.client_message_id.clone(), references);
    }
    if next
        .messages
        .iter()
        .any(|message| message.id.0 == request.client_message_id)
    {
        let existing = next
            .experience
            .message_attachments
            .get(&request.client_message_id)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        request.check_attachment_match(existing)?;
    }
    crate::attachments::validate_ids(&next, &request.attachments)?;
    if let Some(existing) = next
        .experience
        .message_attachments
        .get(&request.client_message_id)
    {
        request.check_attachment_match(existing)?;
    } else if !request.attachments.is_empty() {
        next.experience
            .message_attachments
            .insert(request.client_message_id.clone(), request.attachments);
    }
    let message = next.submit_steering(
        &session::RunId(id),
        session::MessageId(request.client_message_id),
        request.text,
    )?;
    app.store.save(&next).await?;
    *owner = next;
    let _ = handle.updates.send(());
    let _ = app.session_updates.send(());
    Ok(Json(json!(message)))
}

async fn withdraw(
    State(app): State<Arc<Application>>,
    Path((run_id, message_id)): Path<(String, String)>,
) -> ApiResult {
    let handle = run_handle(&app, &run_id).await?;
    let mut owner = handle.owner.lock().await;
    let mut next = owner.clone();
    let message =
        next.withdraw_steering(&session::RunId(run_id), &session::MessageId(message_id))?;
    app.store.save(&next).await?;
    *owner = next;
    let _ = handle.updates.send(());
    Ok(Json(json!(message)))
}

async fn get_steering(
    State(app): State<Arc<Application>>,
    Path((run_id, message_id)): Path<(String, String)>,
) -> ApiResult {
    let handle = run_handle(&app, &run_id).await?;
    let owner = handle.owner.lock().await;
    let message = owner
        .messages
        .iter()
        .find(|message| message.id.0 == message_id && message.run_id.0 == run_id)
        .ok_or_else(|| anyhow::anyhow!("MessageNotFound"))?;
    Ok(Json(json!(message)))
}

async fn restore_draft(
    State(app): State<Arc<Application>>,
    Path((id, message_id)): Path<(String, String)>,
) -> ApiResult {
    let handle = app.session(&id).await?;
    let mut owner = handle.owner.lock().await;
    let mut next = owner.clone();
    let draft = next.restore_to_draft(&session::MessageId(message_id))?;
    app.store.save(&next).await?;
    *owner = next;
    Ok(Json(json!(draft)))
}

async fn stop(State(app): State<Arc<Application>>, Path(id): Path<String>) -> ApiResult {
    let handle = run_handle(&app, &id).await?;
    let mut owner = handle.owner.lock().await;
    let run_id = session::RunId(id);
    if let Ok(run) = owner.active_run_mut(&run_id) {
        run.state = session::RunState::Stopping;
        crate::experience::hold_queue(&mut owner, "用户已停止；排队原文保留，需手动继续");
        if let Some((active, cancel)) = &*handle.cancellation.lock().await
            && *active == run_id
        {
            cancel.cancel();
        }
        app.publish(&handle, &owner).await?;
    }
    let response = json!(owner.runs.iter().find(|run| run.id == run_id));
    let parent_id = owner.id.0.clone();
    drop(owner);
    crate::interaction::cancel_children(&app, &parent_id).await;
    Ok(Json(response))
}

async fn changes(State(app): State<Arc<Application>>, Path(id): Path<String>) -> ApiResult {
    let handle = run_handle(&app, &id).await?;
    let (root, record) = {
        let owner = handle.owner.lock().await;
        let record = owner
            .runs
            .iter()
            .find(|run| run.id.0 == id)
            .ok_or_else(|| anyhow::anyhow!("RunNotFound"))?
            .clone();
        (owner.project.clone(), record)
    };
    let busy = app.projects.lock().await.contains_key(&root);
    let data = app.backup_dir.clone();
    let (record, diffs) = tokio::task::spawn_blocking(move || -> anyhow::Result<_> {
        let diffs = record
            .files
            .iter()
            .map(|change| run_backup::diff(&data, &record.id, change))
            .collect::<anyhow::Result<Vec<_>>>()?;
        Ok((record, diffs))
    })
    .await??;
    Ok(Json(
        json!({"run_id":record.id,"files":diffs,"undo":record.undo,"project_busy":busy,
        "notice":"Undo 仅恢复文件工具改动；Shell 可能产生额外修改。"}),
    ))
}

async fn undo(State(app): State<Arc<Application>>, Path(id): Path<String>) -> ApiResult {
    let handle = run_handle(&app, &id).await?;
    let report = run_backup::undo(app, handle, session::RunId(id)).await?;
    Ok(Json(json!(report)))
}

async fn read_output(
    State(app): State<Arc<Application>>,
    Path(id): Path<String>,
    Json(request): Json<files::OutputRequest>,
) -> ApiResult {
    let handle = app.session(&id).await?;
    if let Some(page) = shell::read_output(&app, &handle, &request).await? {
        return Ok(Json(page));
    }
    let owner = handle.owner.lock().await;
    Ok(Json(agent::find_output(&owner, &request)?))
}
async fn edit_steering(
    State(app): State<Arc<Application>>,
    Path((id, message)): Path<(String, String)>,
    Json(request): Json<QueueRequest>,
) -> ApiResult {
    validate_text(&request.text)?;
    let handle = app.run_session(&id).await?;
    let references = crate::references::prepare(&app, &handle, &message, &request.text).await?;
    let mut owner = handle.owner.lock().await;
    let mut next = owner.clone();
    let item = next
        .messages
        .iter_mut()
        .find(|item| item.id.0 == message && item.run_id.0 == id)
        .ok_or_else(|| anyhow::anyhow!("MessageNotFound: 补充消息不存在"))?;
    crate::errors::require(
        matches!(item.delivery, Some(session::SteeringState::Pending)),
        "AlreadyIncluded: 已取走的消息不能编辑",
    )?;
    *item.blocks_mut() = vec![session::Block {
        id: session::BlockId::new(),
        content: session::BlockContent::Text { text: request.text },
    }];
    let result = json!(item);
    next.experience
        .message_references
        .insert(message, references);
    app.publish(&handle, &next).await?;
    *owner = next;
    Ok(Json(result))
}
