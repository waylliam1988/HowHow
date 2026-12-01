use super::{QueueState, QueuedInput, validate_text};
use crate::{application::Application, http::ApiResult, session};
use axum::{
    Json, Router,
    extract::{Path, State},
    routing::{post, put},
};
use serde::Deserialize;
use serde_json::json;
use std::sync::Arc;
pub(super) fn routes() -> Router<Arc<Application>> {
    Router::new()
        .route("/api/sessions/{id}/queue", post(enqueue))
        .route("/api/sessions/{id}/queue/{message}", put(update_queue))
}
#[derive(Deserialize)]
pub(crate) struct QueueRequest {
    id: String,
    pub(crate) text: String,
    #[serde(default)]
    attachments: Vec<String>,
}
async fn enqueue(
    State(app): State<Arc<Application>>,
    Path(id): Path<String>,
    Json(request): Json<QueueRequest>,
) -> ApiResult {
    uuid::Uuid::parse_str(&request.id)?;
    validate_text(&request.text)?;
    let handle = app.session(&id).await?;
    let mut owner = handle.owner.lock().await;
    if let Some(item) = owner
        .experience
        .queue
        .iter()
        .find(|item| item.id == request.id)
    {
        crate::errors::require(
            item.text == request.text && item.attachments == request.attachments,
            "MessageIdConflict: 消息 ID 对应不同原文",
        )?;
        return Ok(Json(json!(item)));
    }
    crate::errors::require(
        !owner
            .messages
            .iter()
            .any(|message| message.id.0 == request.id),
        "MessageIdConflict: 消息 ID 已用于聊天记录",
    )?;
    crate::errors::require(
        owner
            .experience
            .queue
            .iter()
            .filter(|item| matches!(item.state, QueueState::Pending | QueueState::Held { .. }))
            .count()
            < 100,
        "QueueFull: 队列已满，请先处理待发送消息",
    )?;
    crate::attachments::validate_ids(&owner, &request.attachments)?;
    let item = QueuedInput {
        id: request.id,
        text: request.text,
        attachments: request.attachments,
        state: QueueState::Pending,
    };
    let mut next = owner.clone();
    next.experience.queue.push(item.clone());
    app.publish(&handle, &next).await?;
    *owner = next;
    Ok(Json(json!(item)))
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
enum QueueAction {
    Edit { text: String },
    Remove,
    Resume,
    Steer { run_id: session::RunId },
}
async fn update_queue(
    State(app): State<Arc<Application>>,
    Path((id, message)): Path<(String, String)>,
    Json(action): Json<QueueAction>,
) -> ApiResult {
    let handle = app.session(&id).await?;
    let prepared = if matches!(action, QueueAction::Steer { .. }) {
        let text = handle
            .owner
            .lock()
            .await
            .experience
            .queue
            .iter()
            .find(|item| item.id == message)
            .map(|item| item.text.clone())
            .ok_or_else(|| anyhow::anyhow!("MessageNotFound: 排队消息不存在"))?;
        let references = crate::references::prepare(&app, &handle, &message, &text).await?;
        Some((text, references))
    } else {
        None
    };
    let mut owner = handle.owner.lock().await;
    let mut next = owner.clone();
    let item = next
        .experience
        .queue
        .iter_mut()
        .find(|item| item.id == message)
        .ok_or_else(|| anyhow::anyhow!("MessageNotFound: 排队消息不存在"))?;
    if let QueueAction::Steer { run_id } = &action
        && matches!(&item.state, QueueState::Included { run_id: admitted } if admitted == run_id)
        && next
            .messages
            .iter()
            .any(|row| row.id.0 == message && row.delivery.is_some())
    {
        return Ok(Json(json!(item)));
    }
    crate::errors::require(
        matches!(item.state, QueueState::Pending | QueueState::Held { .. }),
        "AlreadyIncluded: 消息已开始发送，不能编辑或移除",
    )?;
    match action {
        QueueAction::Edit { text } => {
            validate_text(&text)?;
            item.text = text;
        }
        QueueAction::Remove => item.state = QueueState::Removed,
        QueueAction::Resume => item.state = QueueState::Pending,
        QueueAction::Steer { run_id } => {
            let (text, references) = prepared.expect("steering references");
            crate::errors::require(item.text == text, "Conflict: 排队消息已经编辑，请重试")?;
            let attachments = item.attachments.clone();
            item.state = QueueState::Included {
                run_id: run_id.clone(),
            };
            let result = json!(item);
            next.submit_steering(&run_id, session::MessageId(message.clone()), text)?;
            next.experience
                .message_attachments
                .insert(message.clone(), attachments);
            next.experience
                .message_references
                .insert(message, references);
            app.publish(&handle, &next).await?;
            *owner = next;
            return Ok(Json(result));
        }
    };
    let result = json!(item);
    app.publish(&handle, &next).await?;
    *owner = next;
    Ok(Json(result))
}
pub fn hold_queue(owner: &mut session::Session, reason: &str) {
    for item in &mut owner.experience.queue {
        if matches!(item.state, QueueState::Pending | QueueState::Sending) {
            item.state = QueueState::Held {
                reason: reason.into(),
            };
        }
    }
}
pub async fn queue_worker(app: Arc<Application>) {
    let mut updates = app.session_updates.subscribe();
    loop {
        tokio::select! {_=app.shutdown.cancelled()=>return,_=updates.recv()=>{}}
        let handles: Vec<_> = app.sessions.read().await.values().cloned().collect();
        for handle in handles {
            let mut owner = handle.owner.lock().await;
            if owner.active_run().is_some()
                || owner.navigation.visibility != crate::navigation::Visibility::Active
            {
                continue;
            }
            if owner.experience.parent_task.is_none() {
                let Ok(projects) = app.projects.try_lock() else {
                    continue;
                };
                if projects.contains_key(&owner.project) {
                    continue;
                }
            }
            let Some(index) = owner
                .experience
                .queue
                .iter()
                .position(|item| matches!(item.state, QueueState::Pending))
            else {
                continue;
            };
            let item = owner.experience.queue[index].clone();
            owner.experience.queue[index].state = QueueState::Sending;
            owner
                .experience
                .message_attachments
                .insert(item.id.clone(), item.attachments.clone());
            if let Err(error) = app.store.save(&owner).await {
                owner.experience.queue[index].state = QueueState::Held {
                    reason: format!("保存失败，原文保留：{error}"),
                };
                let _ = handle.updates.send(());
                continue;
            }
            drop(owner);
            let result = crate::agent::start_run(
                app.clone(),
                handle.clone(),
                session::MessageId(item.id.clone()),
                item.text,
            )
            .await;
            let mut owner = handle.owner.lock().await;
            let state = match result {
                Ok(run_id) => QueueState::Included { run_id },
                Err(error) => QueueState::Held {
                    reason: format!("{error:#}"),
                },
            };
            if let Some(record) = owner
                .experience
                .queue
                .iter_mut()
                .find(|record| record.id == item.id)
            {
                // A concurrent Stop holds pending messages, but cannot unsend an admitted run.
                if matches!(state, QueueState::Included { .. })
                    || matches!(record.state, QueueState::Sending)
                {
                    record.state = state;
                }
            }
            if let Err(error) = app.publish(&handle, &owner).await {
                eprintln!("保存排队状态失败：{error:#}");
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stopping_queue_preserves_originals_and_never_requeues_included_inputs() {
        let mut owner = session::Session::new(std::path::PathBuf::from("project"));
        owner.experience.queue = vec![
            QueuedInput {
                id: "pending".into(),
                text: "未发送原文".into(),
                attachments: vec!["file".into()],
                state: QueueState::Pending,
            },
            QueuedInput {
                id: "sending".into(),
                text: "发送中".into(),
                attachments: vec![],
                state: QueueState::Sending,
            },
            QueuedInput {
                id: "included".into(),
                text: "已接纳".into(),
                attachments: vec![],
                state: QueueState::Included {
                    run_id: session::RunId::new(),
                },
            },
        ];
        hold_queue(&mut owner, "用户停止");
        hold_queue(&mut owner, "重启");
        assert!(
            matches!(&owner.experience.queue[0].state, QueueState::Held { reason } if reason == "用户停止")
        );
        assert!(matches!(
            owner.experience.queue[1].state,
            QueueState::Held { .. }
        ));
        assert!(matches!(
            owner.experience.queue[2].state,
            QueueState::Included { .. }
        ));
        assert_eq!(owner.experience.queue[0].text, "未发送原文");
        assert_eq!(owner.experience.queue[0].attachments, ["file"]);
    }
}
