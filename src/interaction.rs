//! Plans, operator questions and read-only child tasks have explicit owners and states.
use crate::{
    application::Application,
    experience::{Origin, PermissionPreset, PlanItem, QueueState, QueuedInput},
    files,
    http::ApiResult,
    session,
};
use axum::{
    Json, Router,
    extract::{Path, State},
    routing::get,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Tool {
    UpdatePlan {
        steps: Vec<PlanItem>,
    },
    AskUser {
        question: String,
        #[serde(default)]
        options: Vec<String>,
    },
    AskUserQuestion {
        questions: Vec<crate::questions::Item>,
        timeout: Option<i64>,
    },
    SpawnTask {
        prompt: String,
        #[serde(default)]
        title: String,
    },
    TaskStatus {
        session_id: String,
        #[serde(default)]
        wait: bool,
    },
}
pub fn decode(name: &str, args: &str) -> Option<anyhow::Result<Tool>> {
    if !matches!(
        name,
        "update_plan" | "ask_user" | "ask_user_question" | "spawn_task" | "task_status"
    ) {
        return None;
    }
    Some((|| {
        let mut value: Value = serde_json::from_str(args)?;
        let map = value
            .as_object_mut()
            .ok_or_else(|| anyhow::anyhow!("InvalidArguments: 参数必须为对象"))?;
        anyhow::ensure!(
            !map.contains_key("kind"),
            "InvalidArguments: 不要自行提供 kind"
        );
        map.insert("kind".into(), json!(name));
        Ok(serde_json::from_value(value)?)
    })())
}
pub fn schemas() -> Vec<Value> {
    let schema = |name: &str, description: &str, properties: Value, required: Value| json!({"type":"function","function":{"name":name,"description":description,"parameters":{"type":"object","properties":properties,"required":required,"additionalProperties":false}}});
    let (description, properties, required) = crate::questions::schema();
    vec![
        schema(
            "update_plan",
            "更新当前任务的简短计划；每项 state 为 pending/running/done/cancelled。",
            json!({"steps":{"type":"array","items":{"type":"object","properties":{"text":{"type":"string"},"state":{"type":"string","enum":["pending","running","done","cancelled"]}},"required":["text","state"],"additionalProperties":false}}}),
            json!(["steps"]),
        ),
        schema("ask_user_question", description, properties, required),
        schema(
            "spawn_task",
            "启动独立的只读子任务以检查文件或分析问题；子任务不能修改文件或执行命令。返回 session_id 后用 task_status 查看。",
            json!({"prompt":{"type":"string"},"title":{"type":"string"}}),
            json!(["prompt"]),
        ),
        schema(
            "task_status",
            "查看本会话创建的只读子任务；wait:true 等待该子任务结束。不要密集轮询。",
            json!({"session_id":{"type":"string"},"wait":{"type":"boolean"}}),
            json!(["session_id"]),
        ),
    ]
}
pub fn routes() -> Router<Arc<Application>> {
    Router::new().route("/api/sessions/{id}/tasks", get(list_tasks).post(new_task))
}

pub async fn create_task(
    app: &Application,
    source: &session::Session,
    prompt: String,
    title: String,
) -> anyhow::Result<session::Session> {
    let _creation = app.task_creation.lock().await;
    let latest = app.session(&source.id.0).await?.owner.lock().await.clone();
    anyhow::ensure!(
        latest.navigation.visibility == crate::navigation::Visibility::Active
            && !app.shutdown.is_cancelled(),
        "TaskClosed: 当前会话已关闭，未启动子任务"
    );
    anyhow::ensure!(
        !latest
            .active_run()
            .is_some_and(|run| matches!(run.state, session::RunState::Stopping)),
        "Stopping: 父任务正在停止，未启动子任务"
    );
    anyhow::ensure!(
        source.experience.parent_task.is_none(),
        "NestedTask: 子任务不能再创建子任务"
    );
    anyhow::ensure!(
        !prompt.trim().is_empty() && prompt.len() <= 256 * 1024,
        "InvalidTask: 子任务说明为空或超过限制"
    );
    let handles: Vec<_> = app.sessions.read().await.values().cloned().collect();
    let mut running = 0;
    for handle in handles {
        let owner = handle.owner.lock().await;
        if owner
            .experience
            .parent_task
            .as_ref()
            .is_some_and(|parent| parent.session_id == source.id)
            && (owner.active_run().is_some()
                || owner
                    .experience
                    .queue
                    .iter()
                    .any(|item| matches!(item.state, QueueState::Pending | QueueState::Sending)))
        {
            running += 1;
        }
    }
    anyhow::ensure!(running < 4, "TooManyTasks: 当前会话最多同时运行四个子任务");
    let mut child = session::Session::new(source.project.clone());
    child.title = if title.trim().is_empty() {
        prompt.chars().take(40).collect()
    } else {
        title.chars().take(80).collect()
    };
    child.navigation.renamed = true;
    child.model_selection = source.model_selection.clone();
    child.experience.profile_id = source.experience.profile_id.clone();
    child.experience.permission = Some(PermissionPreset::ReadOnly);
    child.experience.parent_task = Some(Origin {
        inherited_through: None,
        session_id: source.id.clone(),
        message_id: source
            .messages
            .last()
            .map(|message| message.id.clone())
            .unwrap_or_else(session::MessageId::new),
        title: source.title.clone(),
    });
    child.experience.queue.push(QueuedInput {
        id: uuid::Uuid::new_v4().to_string(),
        text: format!("只读子任务：不能修改文件或执行命令。完成分析后给出检查结论。\n{prompt}"),
        attachments: Vec::new(),
        state: QueueState::Pending,
    });
    app.store.save(&child).await?;
    app.sessions.write().await.insert(
        child.id.clone(),
        Arc::new(session::SessionHandle::new(child.clone())),
    );
    let _ = app.session_updates.send(());
    Ok(child)
}
#[derive(Deserialize)]
struct TaskRequest {
    prompt: String,
    #[serde(default)]
    title: String,
}
async fn new_task(
    State(app): State<Arc<Application>>,
    Path(id): Path<String>,
    Json(request): Json<TaskRequest>,
) -> ApiResult {
    let source = app.session(&id).await?.owner.lock().await.clone();
    let child = create_task(&app, &source, request.prompt, request.title).await?;
    Ok(Json(crate::http::session_view(&child)))
}
async fn list_tasks(State(app): State<Arc<Application>>, Path(id): Path<String>) -> ApiResult {
    app.session(&id).await?;
    let handles: Vec<_> = app.sessions.read().await.values().cloned().collect();
    let mut tasks = Vec::new();
    for handle in handles {
        let owner = handle.owner.lock().await;
        if owner
            .experience
            .parent_task
            .as_ref()
            .is_some_and(|parent| parent.session_id.0 == id)
        {
            tasks.push(owner.summary());
        }
    }
    Ok(Json(json!({"tasks":tasks})))
}
pub async fn execute(
    app: &Application,
    handle: &session::SessionHandle,
    run: &session::RunId,
    block_id: &session::BlockId,
    call_id: &str,
    tool: Tool,
    cancel: &CancellationToken,
) -> anyhow::Result<files::ToolExecution> {
    let result = match tool {
        Tool::UpdatePlan { steps } => {
            anyhow::ensure!(
                steps.len() <= 100
                    && steps
                        .iter()
                        .all(|item| !item.text.trim().is_empty() && item.text.len() < 4096),
                "InvalidPlan: 计划最多 100 项，每项需有简短说明"
            );
            let mut owner = handle.owner.lock().await;
            owner.experience.plan = steps;
            app.publish(handle, &owner).await?;
            json!({"plan":owner.experience.plan})
        }
        Tool::AskUser { question, options } => {
            let prompt = crate::questions::Prompt {
                question,
                options,
                questions: Vec::new(),
                timeout: None,
            };
            crate::questions::ask(app, handle, run, block_id, call_id, prompt, cancel).await?
        }
        Tool::AskUserQuestion { questions, timeout } => {
            let prompt = crate::questions::Prompt {
                question: String::new(),
                options: Vec::new(),
                questions,
                timeout: Some(timeout.unwrap_or(crate::questions::DEFAULT_TIMEOUT)),
            };
            crate::questions::ask(app, handle, run, block_id, call_id, prompt, cancel).await?
        }
        Tool::SpawnTask { prompt, title } => {
            let source = handle.owner.lock().await.clone();
            let child = create_task(app, &source, prompt, title).await?;
            json!({"session_id":child.id,"title":child.title,"state":"queued","notice":"子任务为只读，可用 task_status(wait:true) 等待结论"})
        }
        Tool::TaskStatus { session_id, wait } => {
            let parent = handle.owner.lock().await.id.clone();
            let child = app.session(&session_id).await?;
            let mut updates = child.updates.subscribe();
            loop {
                let owner = child.owner.lock().await;
                anyhow::ensure!(
                    owner
                        .experience
                        .parent_task
                        .as_ref()
                        .is_some_and(|source| source.session_id == parent),
                    "TaskNotOwned: 只能查看本会话创建的子任务"
                );
                let queued =
                    owner.experience.queue.iter().any(|item| {
                        matches!(item.state, QueueState::Pending | QueueState::Sending)
                    });
                let pending = owner.active_run().is_some() || queued;
                if !wait || !pending {
                    let answer = owner
                        .messages
                        .iter()
                        .rev()
                        .find(|message| {
                            message.role == session::Role::Assistant
                                && message.finish_reason.as_deref() == Some("stop")
                        })
                        .map(|message| message.text());
                    break json!({"session_id":owner.id,"status":owner.summary().status,"answer":answer,"queue":owner.experience.queue});
                }
                drop(owner);
                tokio::select! {_=updates.recv()=>{},_=cancel.cancelled()=>anyhow::bail!("Cancelled: 用户已停止，未继续等待子任务")}
            }
        }
    };
    Ok(files::ToolExecution {
        result,
        reference: None,
    })
}

/// Cancellation follows task ownership; queued prompts remain visible and held.
pub async fn cancel_children(app: &Application, parent: &str) {
    let _creation = app.task_creation.lock().await;
    let handles: Vec<_> = app.sessions.read().await.values().cloned().collect();
    for handle in handles {
        let mut owner = handle.owner.lock().await;
        if owner
            .experience
            .parent_task
            .as_ref()
            .is_none_or(|origin| origin.session_id.0 != parent)
        {
            continue;
        }
        crate::experience::hold_queue(&mut owner, "父任务已停止；原文保留");
        if let Some((_, cancel)) = &*handle.cancellation.lock().await {
            cancel.cancel();
        }
        if let Err(error) = app.publish(&handle, &owner).await {
            eprintln!("保存子任务停止状态失败：{error:#}");
        }
    }
}
