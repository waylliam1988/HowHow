use super::{
    HttpError,
    navigation::{navigation_view, session_summaries},
    session_view::{HistoryQuery, history_view, public_message, session_view},
};
use crate::{application::Application, session};
use axum::{
    Router,
    extract::{Path, Query, State},
    response::{IntoResponse, Response, Sse, sse::Event},
    routing::get,
};
use serde_json::{Value, json};
use std::{convert::Infallible, sync::Arc, time::Duration};

#[cfg(test)]
mod wire_contracts;

pub(super) fn routes() -> Router<Arc<Application>> {
    Router::new()
        .route("/api/sessions/events", get(session_events))
        .route("/api/sessions/{id}/events", get(events))
}
async fn session_events(State(app): State<Arc<Application>>) -> Response {
    // Only durable state boundaries notify this index; token/output progress remains session-local.
    let mut updates = app.session_updates.subscribe();
    let stream = async_stream::stream! {
        loop {
            yield Ok::<Event, Infallible>(Event::default().event("snapshot")
                  .json_data(json!({"sessions":session_summaries(&app).await,"navigation":navigation_view(&app).await}))
                .unwrap_or_else(|_| Event::default().event("error")));
            let received = tokio::select! { _ = app.shutdown.cancelled() => break, received = updates.recv() => received };
            if matches!(received, Err(tokio::sync::broadcast::error::RecvError::Closed)) { break; }
            while updates.try_recv().is_ok() {}
        }
    };
    Sse::new(stream)
        .keep_alive(axum::response::sse::KeepAlive::new().interval(Duration::from_secs(15)))
        .into_response()
}
fn session_patch(
    previous: &session::Session,
    current: &session::Session,
    offset: usize,
    command_deltas: bool,
) -> Value {
    let changed: Vec<_> = current
        .messages
        .iter()
        .enumerate()
        .skip(offset)
        .filter(|(index, message)| {
            previous
                .messages
                .get(*index)
                .is_none_or(|old| !old.same_revision(message))
        })
        .map(|(index, message)| json!({"index":index-offset,"message":public_message(message)}))
        .collect();
    let mut metadata = current.clone();
    metadata.messages.clear();
    if command_deltas {
        metadata.commands.clear();
    }
    let mut view = session_view(&metadata);
    view.as_object_mut()
        .expect("session object")
        .remove("messages");
    view["summary"] = json!(current.summary());
    let mut old_metadata = previous.clone();
    old_metadata.messages.clear();
    if command_deltas {
        old_metadata.commands.clear();
    }
    let mut old_view = session_view(&old_metadata);
    old_view["summary"] = json!(previous.summary());
    view.as_object_mut()
        .expect("session object")
        .retain(|key, value| key == "id" || old_view.get(key) != Some(value));
    let mut patch = json!({
        "session": view, "messages": changed,
        "message_count": current.messages.len().saturating_sub(offset)
    });
    if command_deltas {
        let commands: Vec<_> = current
            .commands
            .iter()
            .enumerate()
            .filter(|(index, command)| previous.commands.get(*index) != Some(*command))
            .map(|(index, command)| json!({"index": index, "command": command}))
            .collect();
        if !commands.is_empty() || previous.commands.len() != current.commands.len() {
            patch["commands"] = json!(commands);
            patch["command_count"] = json!(current.commands.len());
        }
    }
    patch
}

async fn events(
    State(app): State<Arc<Application>>,
    Path(id): Path<String>,
    Query(query): Query<HistoryQuery>,
) -> Result<Response, HttpError> {
    let handle = app.session(&id).await?;
    // Subscribe first. Any update concurrent with the first snapshot prompts another snapshot.
    let mut updates = handle.updates.subscribe();
    let shutdown = app.shutdown.clone();
    let stream = async_stream::stream! {
        let mut previous = handle.owner.lock().await.clone();
        let offset = query.range(&previous).start;
        let command_deltas = query.command_deltas;
        let stream_query = if query.paged() { HistoryQuery::from_offset(offset) } else { query };
        yield Ok::<Event, Infallible>(Event::default().event("snapshot")
            .json_data(history_view(&previous, &stream_query)).unwrap_or_else(|_| Event::default().event("error")));
        const MIN_PATCH_INTERVAL: Duration = Duration::from_millis(40);
        let mut last_sent: Option<tokio::time::Instant> = None;
        loop {
            let received = tokio::select! { _ = shutdown.cancelled() => break, received = updates.recv() => received };
            if matches!(received, Err(tokio::sync::broadcast::error::RecvError::Closed)) { break; }
            if let Some(previous_sent) = last_sent {
                let remaining = MIN_PATCH_INTERVAL.saturating_sub(previous_sent.elapsed());
                if !remaining.is_zero() {
                    tokio::select! { _ = shutdown.cancelled() => break, _ = tokio::time::sleep(remaining) => {} }
                }
            }
            while !matches!(updates.try_recv(), Err(tokio::sync::broadcast::error::TryRecvError::Empty | tokio::sync::broadcast::error::TryRecvError::Closed)) {}
            let snapshot = handle.owner.lock().await.clone();
            let patch = session_patch(&previous, &snapshot, offset, command_deltas);
            previous=snapshot;
            last_sent = Some(tokio::time::Instant::now());
            yield Ok(Event::default().event("patch").json_data(patch)
                .unwrap_or_else(|_| Event::default().event("error")));
        }
    };
    Ok(Sse::new(stream)
        .keep_alive(axum::response::sse::KeepAlive::new().interval(Duration::from_secs(15)))
        .into_response())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stream_patch_does_not_repeat_old_tool_bodies() {
        let mut before = session::Session::new(std::path::PathBuf::from("project"));
        let run = session::RunId::new();
        let mut message = session::Message::user(
            session::MessageId::new(),
            run.clone(),
            "x".repeat(1024 * 1024),
            false,
        );
        message.role = session::Role::Assistant;
        before.messages.push(message);
        let mut after = before.clone();
        after.messages.push(session::Message::user(
            session::MessageId::new(),
            run,
            "steering".into(),
            true,
        ));
        let patch = session_patch(&before, &after, 0, true);
        assert_eq!(patch["messages"].as_array().expect("array").len(), 1);
        assert!(serde_json::to_vec(&patch).expect("json").len() < 8192);
        let summary = patch["session"]
            .get("summary")
            .cloned()
            .unwrap_or_else(|| json!(before.summary()));
        assert_eq!(summary, json!(after.summary()));
    }

    #[test]
    fn snapshots_and_patches_keep_instruction_bodies_private() {
        let before = session::Session::new("project".into());
        let mut after = before.clone();
        after.project_instructions = Some(session::ProjectInstructions {
            root: Some("PRIVATE_ROOT_RULE".into()),
            recovered_at: None,
            recovered: Vec::new(),
        });
        let mut message = session::Message::user(
            session::MessageId::new(),
            session::RunId::new(),
            String::new(),
            false,
        );
        message.role = session::Role::Assistant;
        message.blocks_mut()[0].content = session::BlockContent::Tool {
            call_id: "instruction-tool".into(),
            name: "read_file".into(),
            arguments: "{}".into(),
            state: session::ToolState::Ok,
            result: Some(json!({"content":"public-code"})),
            metadata: Some(Box::new(crate::files::ToolMetadata {
                instruction_paths: vec!["src/AGENTS.md".into()],
                instruction_changes: vec![crate::files::InstructionChange {
                    path: "src/AGENTS.md".into(),
                    content: Some("PRIVATE_CHILD_RULE".into()),
                }],
                ..Default::default()
            })),
            output_id: None,
            timing: None,
        };
        after.messages.push(message);
        let persisted = json!(after).to_string();
        assert!(
            persisted.contains("PRIVATE_ROOT_RULE") && persisted.contains("PRIVATE_CHILD_RULE")
        );
        for view in [
            session_view(&after),
            session_patch(&before, &after, 0, true),
        ] {
            let public = view.to_string();
            assert!(public.contains("public-code") && public.contains("src/AGENTS.md"));
            assert!(
                !public.contains("PRIVATE_ROOT_RULE") && !public.contains("PRIVATE_CHILD_RULE")
            );
        }
    }

    #[test]
    fn command_deltas_send_changed_records_and_preserve_full_snapshots() {
        use crate::approval::{
            CommandBinding, CommandId, CommandMode, CommandRecord, CommandState, OutputProgress,
        };

        let mut before = session::Session::new("project".into());
        let run = session::RunId::new();
        before.commands = (0..100)
            .map(|index| CommandRecord {
                id: CommandId(index.to_string()),
                run_id: run.clone(),
                call_id: format!("call-{index}"),
                output_id: format!("output-{index}"),
                binding: CommandBinding {
                    project: before.project.clone(),
                    session_id: before.id.clone(),
                    command: "Write-Output test".into(),
                    cwd: before.project.clone(),
                    shell: crate::shell::ShellSpec {
                        executable: "pwsh.exe".into(),
                        version: "7".into(),
                    },
                    mode: CommandMode::default(),
                },
                timeout_seconds: 30,
                state: CommandState::Running { pid: 1 },
                decision: None,
                permission_source: None,
                output: OutputProgress {
                    tail: "x".repeat(8192),
                    ..OutputProgress::default()
                },
                terminal_id: None,
            })
            .collect();
        let mut after = before.clone();
        after.commands[98].output.tail = "new output".into();
        after.commands[98].output.received_bytes = 10;
        after.commands[98].state = CommandState::Finished {
            outcome: crate::approval::CommandOutcome::Exited { code: Some(0) },
        };
        let mut added = before.commands[0].clone();
        added.id = CommandId("100".into());
        added.output = OutputProgress::default();
        after.commands.push(added);

        let patch = session_patch(&before, &after, 3, true);
        assert!(patch["session"].get("commands").is_none());
        assert_eq!(patch["command_count"], 101);
        assert_eq!(
            patch["commands"],
            json!([
                {"index": 98, "command": after.commands[98]},
                {"index": 100, "command": after.commands[100]},
            ])
        );
        assert!(patch.to_string().len() < 4096);
        assert_eq!(session_view(&after)["commands"], json!(after.commands));
        let legacy = session_patch(&before, &after, 3, false);
        assert_eq!(legacy["session"]["commands"], json!(after.commands));
        assert!(legacy.get("command_count").is_none());
        assert!(
            session_patch(&after, &after, 0, true)
                .get("command_count")
                .is_none()
        );

        let removed = session_patch(&after, &before, 0, true);
        assert_eq!(removed["command_count"], 100);
        assert_eq!(
            removed["commands"],
            json!([{"index": 98, "command": before.commands[98]}])
        );
    }
}
