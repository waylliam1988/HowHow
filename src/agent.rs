//! A request, then a sequential tool batch, then the next safe request boundary.

use crate::{application::Application, context, files, provider, session, shell};
use serde_json::Value;
use std::sync::Arc;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
mod context_maintenance;
mod tools;

use context_maintenance::{ContextMaintenance, measured_budget, prepare_request_context};
pub use tools::find_output;
use tools::{FailureStreak, ReadProgress, ToolBatch, execute_tool_batch};
pub async fn start_run(
    app: Arc<Application>,
    handle: Arc<session::SessionHandle>,
    id: session::MessageId,
    text: String,
) -> anyhow::Result<session::RunId> {
    start_run_checked(app, handle, id, text, None).await
}

pub async fn start_run_checked(
    app: Arc<Application>,
    handle: Arc<session::SessionHandle>,
    id: session::MessageId,
    text: String,
    retry: Option<session::RunId>,
) -> anyhow::Result<session::RunId> {
    start_run_inner(app, handle, id, text, retry, None).await
}

pub async fn start_question_reply(
    app: Arc<Application>,
    handle: Arc<session::SessionHandle>,
    reply: crate::questions::LateReply,
    text: String,
) -> anyhow::Result<session::RunId> {
    start_run_inner(
        app,
        handle,
        reply.message_id.clone(),
        text,
        None,
        Some(reply),
    )
    .await
}

async fn start_run_inner(
    app: Arc<Application>,
    handle: Arc<session::SessionHandle>,
    id: session::MessageId,
    text: String,
    retry: Option<session::RunId>,
    reply: Option<crate::questions::LateReply>,
) -> anyhow::Result<session::RunId> {
    let references = if reply.is_some() {
        Vec::new()
    } else {
        crate::references::prepare(&app, &handle, &id.0, &text).await?
    };
    let owner = handle.owner.lock().await;
    anyhow::ensure!(
        !app.shutdown.is_cancelled(),
        "Stopping: 服务正在退出，输入保留"
    );
    if let Some(message) = owner.messages.iter().find(|message| message.id == id) {
        anyhow::ensure!(message.text() == text, "MessageIdConflict: ID 与原文不一致");
        return Ok(message.run_id.clone());
    }
    anyhow::ensure!(
        owner.active_run().is_none(),
        "RunActive: 此对话已有运行，请提交 steering"
    );
    anyhow::ensure!(
        owner.navigation.visibility == crate::navigation::Visibility::Active,
        "ArchivedSession: 请先取消归档，再继续此对话"
    );
    let settings = crate::experience::settings(&app).await?;
    let (mut connection, mut capability) = crate::experience::connection(&app, &owner).await?;
    if let Some(profile) = settings
        .profiles
        .iter()
        .find(|profile| Some(&profile.id) == owner.experience.profile_id.as_ref())
        && !profile.images
    {
        let has_images = owner
            .experience
            .message_attachments
            .get(&id.0)
            .into_iter()
            .flatten()
            .any(|id| {
                owner
                    .experience
                    .attachments
                    .iter()
                    .any(|file| &file.id == id && file.mime.starts_with("image/"))
            });
        anyhow::ensure!(
            !has_images,
            "UnsupportedImage: 此模型连接未启用图片输入，请在模型设置中确认能力或改用文本附件"
        );
    }

    if let Some(selection) = &owner.model_selection {
        if connection.model != selection.model {
            capability = None;
        }
        connection.select_model(selection.model.clone());
        connection.reasoning = selection.reasoning;
    }
    // Verify once at admission; all later requests keep this captured selection.
    connection = crate::experience::capture(&app, connection, capability).await?;
    drop(owner);
    let mut projects = app.projects.lock().await;
    let mut owner = handle.owner.lock().await;
    if let Some(message) = owner.messages.iter().find(|message| message.id == id) {
        anyhow::ensure!(message.text() == text, "MessageIdConflict: ID 与原文不一致");
        return Ok(message.run_id.clone());
    }
    anyhow::ensure!(
        owner.active_run().is_none(),
        "RunActive: 此对话已有运行，请提交 steering"
    );
    if let Some(previous) = retry {
        anyhow::ensure!(
            owner
                .runs
                .last()
                .is_some_and(|run| run.id == previous && run.can_retry()),
            "Conflict: 此轮已不适合重试"
        );
    }
    anyhow::ensure!(
        !projects.contains_key(&owner.project) || owner.experience.parent_task.is_some(),
        "ProjectBusy: 此项目已有活动运行"
    );
    if let Some(item) = owner.experience.queue.iter().find(|item| item.id == id.0) {
        anyhow::ensure!(
            matches!(item.state, crate::experience::QueueState::Sending),
            "QueueHeld: 排队消息已保留，未继续发送"
        );
    }
    let run_id = session::RunId::new();
    let mut next = owner.clone();
    if let Some(reply) = reply {
        anyhow::ensure!(
            next.navigation.visibility == crate::navigation::Visibility::Active,
            "ArchivedSession: 请先取消归档，再继续此对话"
        );
        reply.admit(&mut next)?;
    }
    if !references.is_empty() {
        next.experience
            .message_references
            .insert(id.0.clone(), references);
    }
    if next.experience.permission.is_none() {
        next.experience.permission = Some(settings.permission);
    }
    next.runs.push(session::Run {
        id: run_id.clone(),
        state: session::RunState::Preparing { step: 1 },
        connection,
        error: None,
        budget: None,
        files: Vec::new(),
        undo: None,
        finished_ms: None,
        final_message_id: None,
    });
    if next.messages.is_empty() && !next.navigation.renamed {
        next.title = text.chars().take(40).collect();
    }
    next.messages
        .push(session::Message::user(id, run_id.clone(), text, false));
    next.projection.pinned_user_ids = next
        .messages
        .iter()
        .filter(|message| message.run_id == run_id && message.role == session::Role::User)
        .map(|message| message.id.clone())
        .collect();
    app.store.save(&next).await?;
    *owner = next;
    app.index_session(&owner).await;
    if owner.experience.parent_task.is_none() && !projects.contains_key(&owner.project) {
        projects.insert(owner.project.clone(), run_id.clone());
    }
    drop(projects);
    let cancellation = CancellationToken::new();
    *handle.cancellation.lock().await = Some((run_id.clone(), cancellation.clone()));
    let _ = handle.updates.send(());
    let _ = app.session_updates.send(());
    drop(owner);
    let background_id = run_id.clone();
    tokio::spawn(async move {
        let result = drive_run(&app, &handle, &background_id, &cancellation).await;
        let mut owner = handle.owner.lock().await;
        match result {
            Ok(()) => {
                if owner.active_run().is_some() {
                    owner.finish(&background_id, session::RunOutcome::Completed, None);
                }
            }
            Err(error) => {
                let outcome = if cancellation.is_cancelled() {
                    session::RunOutcome::Cancelled
                } else {
                    session::RunOutcome::Failed
                };
                owner.finish(&background_id, outcome, Some(format!("{error:#}")));
            }
        }
        if owner.runs.last().is_some_and(|run| {
            !matches!(
                run.state,
                session::RunState::Finished {
                    outcome: session::RunOutcome::Completed
                }
            )
        }) {
            crate::experience::hold_queue(&mut owner, "运行未完成；请检查结果后手动继续排队消息");
        }
        if let Err(error) = app.publish(&handle, &owner).await {
            eprintln!("保存运行终态失败：{error:#}");
        }
        let project = owner.project.clone();
        drop(owner);
        let mut gates = app.projects.lock().await;
        if gates.get(&project) == Some(&background_id) {
            gates.remove(&project);
        }
        *handle.cancellation.lock().await = None;
        drop(gates);
        let _ = app.session_updates.send(());
    });
    Ok(run_id)
}

async fn check_cancel(cancel: &CancellationToken) -> anyhow::Result<()> {
    anyhow::ensure!(!cancel.is_cancelled(), "Cancelled: 已停止");
    Ok(())
}

pub(crate) async fn instructions(handle: &session::SessionHandle) -> anyhow::Result<String> {
    let owner = handle.owner.lock().await;
    let project = owner.project.clone();
    let references = owner.read_references.clone();
    let observed: Vec<String> = owner
        .messages
        .iter()
        .flat_map(|message| message.blocks.iter())
        .filter_map(|block| match &block.content {
            session::BlockContent::Tool {
                result: Some(result),
                ..
            } => result["instructions"].as_array(),
            _ => None,
        })
        .flatten()
        .filter_map(|item| item["path"].as_str().map(str::to_owned))
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    drop(owner);
    tokio::task::spawn_blocking(move || {
        files::current_instructions(&project, &references, &observed)
    })
    .await?
}

fn same_context(left: &session::Session, right: &session::Session) -> bool {
    left.messages.len() == right.messages.len()
        && left
            .messages
            .iter()
            .zip(&right.messages)
            .all(|(a, b)| a.same_revision(b))
        && left.projection == right.projection
}
async fn drive_run(
    app: &Application,
    handle: &session::SessionHandle,
    run_id: &session::RunId,
    cancel: &CancellationToken,
) -> anyhow::Result<()> {
    let (session_id, connection) = {
        let mut owner = handle.owner.lock().await;
        (
            owner.id.clone(),
            owner.active_run_mut(run_id)?.connection.clone(),
        )
    };
    let mut step = 0;
    let mut previous_failure = FailureStreak::None;
    let mut read_progress = ReadProgress::Advancing;
    loop {
        check_cancel(cancel).await?;
        step += 1;
        anyhow::ensure!(
            step <= 256,
            "RunStepLimit: 本轮已达到 256 次模型请求，已停止继续空转；历史和未发送输入保留，请检查结果后继续"
        );
        let instructions = format!(
            "{}\n{}",
            instructions(handle).await?,
            shell::guidance(&app.shell)
        );
        let maintenance = ContextMaintenance {
            app,
            connection: &connection,
            run_id,
            session_id: &session_id,
            instructions: &instructions,
            cancel,
        };
        prepare_request_context(&maintenance, handle, step).await?;

        // Count off-lock. A concurrent Pending/withdraw decision rebuilds the request before
        // admission; no input is marked Included merely because tokenizer I/O started.
        let (request, batch, input_tokens) = loop {
            let source = handle.owner.lock().await.clone();
            let request = provider::request(
                &connection,
                context::build_messages(&source, run_id, &instructions, true),
                true,
            );
            let budget = measured_budget(app, &connection, &request, cancel).await?;
            let mut owner = handle.owner.lock().await;
            check_cancel(cancel).await?;
            if !same_context(&source, &owner) {
                continue;
            }
            if budget.input_tokens > budget.hard_input_limit {
                drop(owner);
                prepare_request_context(&maintenance, handle, step).await?;
                continue;
            }
            if !owner.pending(run_id).is_empty() {
                read_progress = ReadProgress::Advancing;
            }
            owner.take_steering(run_id, step);
            let run = owner.active_run_mut(run_id)?;
            run.state = session::RunState::Requesting { step };
            let input_tokens = budget.input_tokens;
            run.budget = Some(budget);
            let message_id = session::MessageId::new();
            owner.messages.push(session::Message {
                id: message_id.clone(),
                run_id: run_id.clone(),
                role: session::Role::Assistant,
                blocks: Vec::new().into(),
                delivery: None,
                step,
                finish_reason: None,
                created_ms: Some(session::now_millis()),
                usage: None,
            });
            app.publish(handle, &owner).await?;
            // Calls in this batch were generated before any of its reads could return.
            let reads = source
                .read_references
                .into_iter()
                .filter(|read| read.run_id == *run_id)
                .collect();
            break (request, ToolBatch { message_id, reads }, input_tokens);
        };
        let trace = crate::trajectory::Request::new(
            session_id.clone(),
            batch.message_id.clone(),
            run_id.clone(),
            "coding",
            input_tokens,
            &request,
        );
        if let Err(error) = app.store.start_model_request(trace).await {
            eprintln!("保存模型请求失败：{error:#}");
        }
        let started = std::time::Instant::now();
        let timing = tokio::sync::Mutex::new(provider::Timing::default());
        let generation = generate_into_message(
            app,
            handle,
            &connection,
            request,
            &batch.message_id,
            cancel,
            &timing,
        )
        .await;
        crate::trajectory::settle(
            app,
            &session_id,
            &batch.message_id,
            started,
            &generation,
            false,
            &timing.into_inner(),
        )
        .await;
        let generation = generation?;
        check_cancel(cancel).await?;
        let has_tools = generation.tool_count() > 0;
        if has_tools {
            execute_tool_batch(
                app,
                handle,
                run_id,
                &batch,
                cancel,
                &mut previous_failure,
                &mut read_progress,
            )
            .await?;
        }
        // Taking steering and deciding the terminal outcome are serialized with submit/withdraw.
        let mut owner = handle.owner.lock().await;
        check_cancel(cancel).await?;
        let completed = !has_tools && owner.pending(run_id).is_empty();
        if completed {
            owner.active_run_mut(run_id)?.final_message_id = Some(batch.message_id);
            owner.finish(run_id, session::RunOutcome::Completed, None);
        } else {
            owner.active_run_mut(run_id)?.state = session::RunState::Preparing { step: step + 1 };
        }
        app.publish(handle, &owner).await?;
        if completed {
            return Ok(());
        }
    }
}

async fn generate_into_message(
    app: &Application,
    handle: &session::SessionHandle,
    connection: &provider::Connection,
    request: Value,
    message_id: &session::MessageId,
    cancel: &CancellationToken,
    timing: &tokio::sync::Mutex<provider::Timing>,
) -> anyhow::Result<provider::Generation> {
    let (sender, mut receiver) = mpsc::channel(8);
    let generation =
        provider::stream_generation(&app.client, connection, request, cancel, sender, timing);
    tokio::pin!(generation);
    loop {
        tokio::select! {
            result = &mut generation => {
                let result = result?;
                let mut owner = handle.owner.lock().await;
                let message = owner.messages.iter_mut().find(|message| message.id == *message_id)
                    .ok_or_else(|| anyhow::anyhow!("MessageNotFound"))?;
                message.blocks = result.blocks.clone().into();
                message.finish_reason = result.finish_reason.clone();
                message.usage = result.usage.clone();
                app.publish(handle, &owner).await?;
                return Ok(result);
            }
            update = receiver.recv() => {
                if let Some(update) = update {
                    let mut owner = handle.owner.lock().await;
                    if let Some(message) = owner.messages.iter_mut().find(|message| message.id == *message_id) {
                        message.blocks = update.blocks.into();
                    }
                    let _ = handle.updates.send(());
                }
            }
        }
    }
}
