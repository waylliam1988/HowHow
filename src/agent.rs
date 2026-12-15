//! A request, then a sequential tool batch, then the next safe request boundary.
use crate::errors::ErrorCode;

use crate::{application::Application, files, provider, session, shell};
use serde_json::Value;
use std::sync::Arc;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
mod context_maintenance;
mod feedback;
mod tools;

use context_maintenance::{ContextMaintenance, PreparedRequest, prepare_request_context};
pub use tools::find_output;
use tools::{ToolBatch, ToolProgress, execute_tool_batch};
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
    start_run_inner(app, handle, id, text, retry).await
}

async fn start_run_inner(
    app: Arc<Application>,
    handle: Arc<session::SessionHandle>,
    id: session::MessageId,
    text: String,
    retry: Option<session::RunId>,
) -> anyhow::Result<session::RunId> {
    let owner = handle.owner.lock().await;
    crate::errors::require(
        !app.shutdown.is_cancelled(),
        ErrorCode::Stopping,
        "服务正在退出，输入保留",
    )?;
    if let Some(message) = owner.messages.iter().find(|message| message.id == id) {
        crate::errors::require(
            message.text() == text,
            ErrorCode::MessageIdConflict,
            "ID 与原文不一致",
        )?;
        return Ok(message.run_id.clone());
    }
    crate::errors::require(
        owner.active_run().is_none(),
        ErrorCode::RunActive,
        "此对话已有运行，请提交 steering",
    )?;
    crate::errors::require(
        owner.navigation.visibility == crate::navigation::Visibility::Active,
        ErrorCode::ArchivedSession,
        "请先取消归档，再继续此对话",
    )?;
    let settings = crate::experience::settings(&app).await?;
    let (mut connection, mut capability) = crate::experience::connection(&app, &owner).await?;
    let profile_images = settings
        .profiles
        .iter()
        .find(|profile| Some(&profile.id) == owner.experience.profile_id.as_ref())
        .is_some_and(|profile| profile.images);

    if let Some(selection) = &owner.model_selection {
        if connection.model != selection.model {
            capability = None;
        }
        connection.select_model(selection.model.clone());
        connection.reasoning = selection.reasoning;
    }
    // Verify once at admission; all later requests keep this captured selection.
    connection = crate::experience::capture(&app, connection, capability).await?;
    let vision_enabled = connection.vision.unwrap_or(profile_images);
    let instruction_source = owner.project_instructions.is_none().then(|| owner.clone());
    drop(owner);
    let instructions = if let Some(source) = instruction_source {
        let anchor = id.clone();
        Some(tokio::task::spawn_blocking(move || capture_instructions(&source, anchor)).await??)
    } else {
        None
    };
    let mut projects = app.projects.lock().await;
    let mut owner = handle.owner.lock().await;
    crate::errors::require(
        !app.shutdown.is_cancelled(),
        ErrorCode::Stopping,
        "服务正在退出，输入保留",
    )?;
    if let Some(message) = owner.messages.iter().find(|message| message.id == id) {
        crate::errors::require(
            message.text() == text,
            ErrorCode::MessageIdConflict,
            "ID 与原文不一致",
        )?;
        return Ok(message.run_id.clone());
    }
    crate::errors::require(
        owner.active_run().is_none(),
        ErrorCode::RunActive,
        "此对话已有运行，请提交 steering",
    )?;
    if let Some(ids) = owner.experience.message_attachments.get(&id.0) {
        crate::attachments::validate_vision(&owner, ids, vision_enabled)?;
    }
    if let Some(previous) = retry {
        crate::errors::require(
            owner
                .runs
                .last()
                .is_some_and(|run| run.id == previous && run.can_retry()),
            ErrorCode::Conflict,
            "此轮已不适合重试",
        )?;
    }
    crate::errors::require(
        !projects.contains_key(&owner.project),
        ErrorCode::ProjectBusy,
        "此项目已有活动运行",
    )?;
    if let Some(item) = owner.experience.queue.iter().find(|item| item.id == id.0) {
        crate::errors::require(
            matches!(item.state, crate::experience::QueueState::Sending),
            ErrorCode::QueueHeld,
            "排队消息已保留，未继续发送",
        )?;
    }
    let run_id = session::RunId::new();
    let mut next = owner.clone();
    if next.project_instructions.is_none() {
        next.project_instructions = instructions;
    }
    if next.experience.permission.is_none() {
        next.experience.permission = Some(settings.permission);
    }
    next.runs.push(session::Run {
        id: run_id.clone(),
        state: session::RunState::Preparing { step: 1 },
        connection,
        vision_enabled,
        error: None,
        provider_failure: None,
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
    app.store.save(&next).await?;
    *owner = next;
    app.index_session(&owner).await;
    projects.insert(owner.project.clone(), run_id.clone());
    drop(projects);
    let cancellation = app.shutdown.child_token();
    *handle.cancellation.lock().await = Some((run_id.clone(), cancellation.clone()));
    let _ = handle.updates.send(());
    let _ = app.session_updates.send(());
    drop(owner);
    let background_id = run_id.clone();
    let work_app = app.clone();
    let work_handle = handle.clone();
    let work_id = background_id.clone();
    let work_cancel = cancellation.clone();
    tokio::spawn(supervise_run(
        app,
        handle,
        background_id,
        cancellation,
        async move { drive_run(&work_app, &work_handle, &work_id, &work_cancel).await },
    ));
    Ok(run_id)
}

async fn check_cancel(cancel: &CancellationToken) -> anyhow::Result<()> {
    crate::errors::require(!cancel.is_cancelled(), ErrorCode::Cancelled, "已停止")?;
    Ok(())
}

fn capture_instructions(
    source: &session::Session,
    anchor: session::MessageId,
) -> anyhow::Result<session::ProjectInstructions> {
    let observed = source
        .messages
        .iter()
        .flat_map(|message| message.blocks.iter())
        .filter_map(|block| match &block.content {
            session::BlockContent::Tool { metadata, .. } => {
                metadata.as_ref().map(|meta| &meta.instruction_paths)
            }
            _ => None,
        })
        .flatten()
        .map(String::as_str)
        .filter(|path| *path != "AGENTS.md")
        .collect::<std::collections::BTreeSet<_>>();
    let mut recovered = Vec::new();
    for path in observed {
        if let Some(content) = files::read_instruction(&source.project, path)? {
            recovered.push(files::InstructionChange {
                path: files::canonical_relative(&source.project, path)?,
                content: Some(content),
            });
        }
    }
    recovered.sort_by(|left, right| left.path.cmp(&right.path));
    recovered.dedup_by(|left, right| left.path == right.path);
    Ok(session::ProjectInstructions {
        root: files::read_instruction(&source.project, "AGENTS.md")?,
        recovered_at: (!recovered.is_empty()).then_some(anchor),
        recovered,
    })
}

fn same_context(left: &session::Session, right: &session::Session) -> bool {
    left.messages.len() == right.messages.len()
        && left
            .messages
            .iter()
            .zip(&right.messages)
            .all(|(a, b)| a.same_revision(b))
        && left.projection == right.projection
        && provider::ToolSet::for_session(left) == provider::ToolSet::for_session(right)
}

async fn supervise_run<F>(
    app: Arc<Application>,
    handle: Arc<session::SessionHandle>,
    background_id: session::RunId,
    cancellation: CancellationToken,
    work: F,
) where
    F: std::future::Future<Output = anyhow::Result<()>> + Send + 'static,
{
    let (result, panicked) = match tokio::spawn(work).await {
        Ok(result) => (result, false),
        Err(join_error) => {
            let panicked = join_error.is_panic();
            cancellation.cancel();
            (
                Err(anyhow::anyhow!("运行任务异常中止：{join_error}")),
                panicked,
            )
        }
    };
    let mut owner = handle.owner.lock().await;
    match result {
        Ok(()) => {
            if owner.active_run().is_some() {
                owner.finish(&background_id, session::RunOutcome::Completed, None);
            }
        }
        Err(error) => {
            if cancellation.is_cancelled() && !panicked {
                owner.finish(&background_id, session::RunOutcome::Cancelled, None);
            } else {
                owner.finish(&background_id, session::RunOutcome::Failed, Some(error));
            }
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
}

async fn drive_run(
    app: &Application,
    handle: &session::SessionHandle,
    run_id: &session::RunId,
    cancel: &CancellationToken,
) -> anyhow::Result<()> {
    let (session_id, connection, vision_enabled, root_instructions) = {
        let mut owner = handle.owner.lock().await;
        let session_id = owner.id.clone();
        let root_instructions = owner
            .project_instructions
            .as_ref()
            .and_then(|base| base.root.clone());
        let run = owner.active_run_mut(run_id)?;
        (
            session_id,
            run.connection.clone(),
            run.vision_enabled,
            root_instructions,
        )
    };
    let shell_guidance = shell::guidance(&app.shell);
    let image_directory = vision_enabled.then(|| crate::image_resize::directory(&app.data_dir));
    let mut step = 0;
    let mut progress = ToolProgress::default();
    loop {
        check_cancel(cancel).await?;
        step += 1;
        crate::errors::require(
            step <= 256,
            ErrorCode::RunStepLimit,
            "本轮已达到 256 次模型请求，已停止继续空转；历史和未发送输入保留，请检查结果后继续",
        )?;
        let maintenance = ContextMaintenance {
            app,
            connection: &connection,
            run_id,
            session_id: &session_id,
            step,
            instructions: root_instructions.as_deref().unwrap_or_default(),
            shell_guidance: &shell_guidance,
            image_directory: image_directory.as_deref(),
            cancel,
        };
        let mut prepared = prepare_request_context(&maintenance, handle).await?;

        // Count off-lock. A concurrent Pending/withdraw decision rebuilds the request before
        // admission; no input is marked Included merely because tokenizer I/O started.
        let (request, batch, input_tokens) = loop {
            let PreparedRequest {
                source,
                request,
                budget,
            } = match prepared.take() {
                Some(prepared) => prepared,
                None => maintenance.measure_current(handle).await?,
            };
            let mut owner = handle.owner.lock().await;
            check_cancel(cancel).await?;
            if !same_context(&source, &owner) {
                continue;
            }
            if budget.input_tokens > budget.hard_input_limit {
                drop(owner);
                prepared = prepare_request_context(&maintenance, handle).await?;
                continue;
            }
            if !owner.pending(run_id).is_empty() {
                progress.on_user_input();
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
            break (
                request,
                ToolBatch {
                    message_id,
                    reads,
                    image_directory: image_directory.clone(),
                },
                input_tokens,
            );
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
            execute_tool_batch(app, handle, run_id, &batch, cancel, &mut progress).await?;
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
                    .ok_or_else(|| crate::errors::error(ErrorCode::MessageNotFound, "MessageNotFound"))?;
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::experience::{QueueState, QueuedInput};

    #[tokio::test]
    async fn supervise_run_recovers_lock_and_marks_failed_on_panic() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let data_dir = temp.path().join("data");
        let project = temp.path().join("project");
        std::fs::create_dir_all(&project)?;
        let project = project.canonicalize()?;
        let app = Application::open(
            crate::application::Options {
                native_picker: None,
                picker_initial: String::new(),
                port: 0,
                ui_dir: None,
                data_dir: Some(data_dir),
                powershell: None,
            },
            None,
        )
        .await?;

        for cancel_before_panic in [false, true] {
            let run_id = session::RunId::new();
            let mut conversation = session::Session::new(project.clone());
            conversation.runs.push(session::Run {
                id: run_id.clone(),
                state: session::RunState::Preparing { step: 1 },
                connection: provider::Connection::default(),
                vision_enabled: false,
                error: None,
                provider_failure: None,
                budget: None,
                files: Vec::new(),
                undo: None,
                finished_ms: None,
                final_message_id: None,
            });
            conversation.experience.queue.push(QueuedInput {
                id: "queued-1".into(),
                text: "follow up".into(),
                attachments: Vec::new(),
                state: QueueState::Pending,
            });
            app.store.save(&conversation).await?;
            let handle = Arc::new(session::SessionHandle::new(conversation));
            let cancel = app.shutdown.child_token();
            app.projects
                .lock()
                .await
                .insert(project.clone(), run_id.clone());
            *handle.cancellation.lock().await = Some((run_id.clone(), cancel.clone()));
            if cancel_before_panic {
                cancel.cancel();
            }

            supervise_run(
                app.clone(),
                handle.clone(),
                run_id.clone(),
                cancel.clone(),
                async move {
                    panic!("simulated boom");
                },
            )
            .await;

            assert!(app.projects.lock().await.is_empty());
            assert!(handle.cancellation.lock().await.is_none());
            assert!(cancel.is_cancelled());
            let owner = handle.owner.lock().await;
            let run = owner.runs.last().expect("recorded run");
            assert_eq!(
                run.state,
                session::RunState::Finished {
                    outcome: session::RunOutcome::Failed,
                }
            );
            assert!(
                run.error
                    .as_deref()
                    .is_some_and(|message| message.contains("simulated boom")),
                "unexpected error: {:?}",
                run.error
            );
            assert!(matches!(
                owner.experience.queue.first().map(|item| &item.state),
                Some(QueueState::Held { .. })
            ));
        }

        // Normal cancellation without panic records Cancelled with no run error.
        let run_id = session::RunId::new();
        let mut conversation = session::Session::new(project.clone());
        conversation.runs.push(session::Run {
            id: run_id.clone(),
            state: session::RunState::Preparing { step: 1 },
            connection: provider::Connection::default(),
            vision_enabled: false,
            error: None,
            provider_failure: None,
            budget: None,
            files: Vec::new(),
            undo: None,
            finished_ms: None,
            final_message_id: None,
        });
        app.store.save(&conversation).await?;
        let handle = Arc::new(session::SessionHandle::new(conversation));
        let cancel = app.shutdown.child_token();
        app.projects
            .lock()
            .await
            .insert(project.clone(), run_id.clone());
        *handle.cancellation.lock().await = Some((run_id.clone(), cancel.clone()));
        cancel.cancel();

        supervise_run(
            app.clone(),
            handle.clone(),
            run_id.clone(),
            cancel.clone(),
            async move { check_cancel(&cancel).await },
        )
        .await;

        assert!(app.projects.lock().await.is_empty());
        assert!(handle.cancellation.lock().await.is_none());
        let owner = handle.owner.lock().await;
        let run = owner.runs.last().expect("cancelled run");
        assert_eq!(
            run.state,
            session::RunState::Finished {
                outcome: session::RunOutcome::Cancelled,
            }
        );
        assert_eq!(run.error, None);
        Ok(())
    }
}
