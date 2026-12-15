use super::check_cancel;
use crate::approval::{CommandMode, CommandOutcome, CommandRecord, CommandState};
use crate::errors::ErrorCode;
use crate::{application::Application, files, session, shell};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;
pub(super) struct ToolBatch {
    pub image_directory: Option<std::path::PathBuf>,
    pub(super) message_id: session::MessageId,
    pub(super) reads: Arc<[files::ReadReference]>,
}

#[derive(Default)]
enum FailureStreak {
    #[default]
    None,
    Repeating {
        signature: String,
        count: u8,
    },
}
impl FailureStreak {
    fn record(&mut self, signature: String) -> bool {
        let count = match self {
            Self::Repeating {
                signature: old,
                count,
            } if *old == signature => *count + 1,
            _ => 1,
        };
        *self = Self::Repeating { signature, count };
        count >= 3
    }
}

#[derive(Default)]
enum ReadProgress {
    #[default]
    Advancing,
    Repeating {
        count: u8,
    },
}

impl ReadProgress {
    fn observe(&mut self, previous: &[files::ReadReference], current: &files::ReadReference) -> u8 {
        let mut ranges: Vec<_> = previous
            .iter()
            .filter(|old| {
                old.run_id == current.run_id
                    && old.path == current.path
                    && old.version == current.version
                    && old.source == files::ReadSource::Read
            })
            .map(|old| (old.start_byte, old.end_byte))
            .collect();
        ranges.sort_unstable();
        let mut covered = current.start_byte;
        for &(start, end) in &ranges {
            if start > covered {
                break;
            }
            covered = covered.max(end);
        }
        if ranges.is_empty() || covered < current.end_byte {
            *self = Self::Advancing;
            return 0;
        }
        let count = match self {
            Self::Repeating { count } => *count + 1,
            Self::Advancing => 1,
        };
        *self = Self::Repeating { count };
        count
    }
}

#[derive(Hash, PartialEq, Eq)]
struct CommandObservation {
    command: String,
    cwd: PathBuf,
    mode: CommandMode,
    code: Option<i32>,
    output: String,
}

#[derive(Default)]
pub(super) struct ToolProgress {
    failure: FailureStreak,
    reads: ReadProgress,
    edits: BTreeMap<String, (String, BTreeMap<String, u8>)>,
    commands: HashMap<CommandObservation, u8>,
}

impl ToolProgress {
    pub(super) fn on_user_input(&mut self) {
        self.reads = ReadProgress::Advancing;
        self.edits.clear();
        self.commands.clear();
    }

    fn observe_edit(
        &mut self,
        result: &mut Value,
        intent: Option<files::FileVersion>,
    ) -> anyhow::Result<()> {
        let (Some(path), Some(status)) = (result["path"].as_str(), result["status"].as_str())
        else {
            return Ok(());
        };
        if matches!(status, "created" | "modified" | "deleted") {
            self.edits.remove(path);
            self.commands.clear();
        }
        let (Some(intent), Some(version), "unchanged") =
            (intent, result["version"].as_str(), status)
        else {
            return Ok(());
        };
        let (observed_version, counts) = self.edits.entry(path.to_owned()).or_default();
        if observed_version != version {
            version.clone_into(observed_version);
            counts.clear();
        }
        let count = counts.entry(intent.0).or_default();
        *count += 1;
        if *count >= 3 {
            let notice =
                format!("本轮已对同一版本的 {path} 提交三次相同编辑，文件无变化，已停止。");
            result["notice"] = json!(&notice);
            return Err(crate::errors::error(ErrorCode::RepeatedEdit, notice));
        }
        if *count == 2 {
            result["notice"] =
                json!("本轮已两次提交相同编辑，文件无变化。请核对已有内容，避免再次提交相同编辑。");
        }
        Ok(())
    }

    fn observe_command(&mut self, record: &CommandRecord) -> u8 {
        let CommandState::Finished {
            outcome: CommandOutcome::Exited { code },
        } = record.state
        else {
            return 0;
        };
        let output = &record.output;
        if output.truncated
            || output.encoding_loss
            || output.saved_bytes != output.tail.len() as u64
        {
            return 0;
        }
        let count = self
            .commands
            .entry(CommandObservation {
                command: record.binding.command.clone(),
                cwd: record.binding.cwd.clone(),
                mode: record.binding.mode,
                code,
                output: output.tail.clone(),
            })
            .or_default();
        *count += 1;
        *count
    }
}

pub(super) async fn execute_tool_batch(
    app: &Application,
    handle: &session::SessionHandle,
    run_id: &session::RunId,
    batch: &ToolBatch,
    cancel: &CancellationToken,
    progress: &mut ToolProgress,
) -> anyhow::Result<()> {
    let message_id = &batch.message_id;
    let (blocks, mut instructions) = {
        let owner = handle.owner.lock().await;
        let blocks = owner
            .messages
            .iter()
            .find(|message| message.id == *message_id)
            .ok_or_else(|| crate::errors::error(ErrorCode::MessageNotFound, "MessageNotFound"))?
            .blocks
            .clone();
        let instructions = owner
            .messages
            .iter()
            .filter(|message| message.included())
            .flat_map(session::Message::instruction_changes)
            .map(|change| (change.path.clone(), change.content.clone()))
            .collect::<BTreeMap<_, _>>();
        (blocks, instructions)
    };
    for block in blocks.iter().cloned() {
        let session::BlockContent::Tool {
            name,
            arguments,
            call_id,
            ..
        } = block.content
        else {
            continue;
        };
        check_cancel(cancel).await?;
        let started = std::time::Instant::now();
        let mut timing = session::ToolTiming {
            started_ms: session::now_millis(),
            elapsed_ms: None,
        };
        {
            let mut owner = handle.owner.lock().await;
            owner.active_run_mut(run_id)?.state = session::RunState::ExecutingTools {
                call_id: call_id.clone(),
            };
            set_tool_result(
                &mut owner,
                message_id,
                &block.id,
                session::ToolState::Running,
                None,
                (name == "run").then(|| block.id.0.clone()),
                timing.clone(),
            )?;
            app.publish(handle, &owner).await?;
        }
        let decoded = files::decode_tool_args(&name, &arguments);
        let mut repairs = Vec::new();
        let mut edit_intent = None;
        let execution = match decoded {
            Err(error) => Err(error),
            Ok((request, normalized)) => {
                repairs = normalized;
                match request {
                    files::ToolRequest::Run(request) => {
                        shell::execute(
                            app,
                            handle,
                            run_id,
                            call_id.clone(),
                            block.id.0.clone(),
                            request,
                            cancel,
                        )
                        .await
                    }
                    files::ToolRequest::Mutation(request) => {
                        if handle.owner.lock().await.experience.permission
                            == Some(crate::experience::PermissionPreset::ReadOnly)
                        {
                            Err(crate::errors::error(
                                ErrorCode::ReadOnly,
                                "当前会话为只读权限，不能修改文件",
                            ))
                        } else {
                            if let files::MutationRequest::Edit(edit) = &request {
                                edit_intent = Some(files::version(&serde_json::to_vec(&(
                                    &edit.content,
                                    &edit.replacements,
                                ))?));
                            }
                            files::execute_mutation(
                                app,
                                handle,
                                run_id,
                                batch.reads.clone(),
                                request,
                            )
                            .await
                        }
                    }
                    files::ToolRequest::ReadOutput(request) => {
                        match shell::read_output(app, handle, &request).await {
                            Ok(Some(result)) => Ok(files::ToolExecution::new(result)),
                            Ok(None) => {
                                let owner = handle.owner.lock().await;
                                find_output(&owner, &request).map(files::ToolExecution::new)
                            }
                            Err(error) => Err(error),
                        }
                    }
                    request => {
                        let root = handle.owner.lock().await.project.clone();
                        let run_id = run_id.clone();
                        // Await blocking work even after Stop, retaining the project gate until it settles.
                        let image_directory = batch.image_directory.clone();
                        let data_dir = app.data_dir.clone();
                        tokio::task::spawn_blocking(move || {
                            let protected = files::ProtectedDataDir::overlap(&root, &data_dir)?;
                            files::execute(
                                &root,
                                &run_id,
                                request,
                                image_directory.as_deref(),
                                protected.as_ref(),
                            )
                        })
                        .await?
                    }
                }
            }
        };
        let mut owner = handle.owner.lock().await;
        let mut stop = None;
        let (mut result, metadata, state) = match execution {
            Ok(mut execution) => {
                let mut has_read = false;
                for reference in execution.references {
                    if reference.source == files::ReadSource::Write {
                        owner.read_references.push(reference);
                        continue;
                    }
                    has_read = true;
                    let repeated = progress.reads.observe(&owner.read_references, &reference);
                    if repeated >= 2 {
                        execution.result["read_notice"] = json!(format!(
                            "同一版本的该范围已返回，连续 {} 次没有新读取覆盖。请根据已有正文给出结论，或用 grep 定位真正缺少的代码。继续递增到未读范围属于正常分页。",
                            repeated
                        ));
                    }
                    crate::run_backup::observe_version(
                        &mut owner.active_run_mut(run_id)?.files,
                        &reference.path,
                        Some(&reference.version),
                    );
                    let file_bytes = execution.result["file_bytes"]
                        .as_u64()
                        .unwrap_or(reference.end_byte as u64)
                        as usize;
                    let reference = files::register_read_reference(
                        &mut owner.read_references,
                        reference,
                        file_bytes,
                    );
                    execution.result["read_scope"] = json!({"start_byte":reference.start_byte,
                        "end_byte":reference.end_byte,"complete":reference.complete});
                }
                let command = execution.metadata.command_id.as_ref().and_then(|id| {
                    owner
                        .commands
                        .iter()
                        .rev()
                        .find(|command| &command.id == id)
                });
                let state = if execution
                    .result
                    .get("error")
                    .is_some_and(|error| !error.is_null())
                {
                    // Completed commands have their own output-aware repetition guard below.
                    if command.and_then(CommandRecord::exit_code).is_some() {
                        progress.failure = FailureStreak::None;
                    } else {
                        let failure = format!("{name}\n{arguments}\n{}", execution.result["error"]);
                        if progress.failure.record(failure.clone()) {
                            stop = Some(crate::errors::error(
                                ErrorCode::RepeatedToolError,
                                format!("相同参数和错误连续三次，停止空转。\n{failure}"),
                            ));
                        }
                    }
                    session::ToolState::Error
                } else {
                    if !has_read {
                        progress.reads = ReadProgress::Advancing;
                    }
                    progress.failure = FailureStreak::None;
                    session::ToolState::Ok
                };
                if state == session::ToolState::Ok {
                    execution.metadata.instruction_changes.retain(|change| {
                        if instructions.get(&change.path).and_then(Option::as_ref)
                            == change.content.as_ref()
                        {
                            return false;
                        }
                        instructions.insert(change.path.clone(), change.content.clone());
                        true
                    });
                } else {
                    execution.metadata.instruction_changes.clear();
                }
                if matches!(name.as_str(), "edit" | "write_file" | "delete_file") {
                    if execution.result["notice"].is_null()
                        && let Some(hint) =
                            super::feedback::edit_hint(&owner, run_id, &execution.result)
                    {
                        execution.result["notice"] = json!(hint);
                    }
                    stop = stop.or(progress
                        .observe_edit(&mut execution.result, edit_intent)
                        .err());
                }
                if let Some(command) = command {
                    let count = progress.observe_command(command);
                    if let Some(hint) = super::feedback::command_hint(command, &owner.commands) {
                        execution.result["command_hint"] = json!(hint);
                    }
                    if count >= 5 {
                        let notice = "本轮已五次执行相同命令，退出状态和输出相同，已停止。";
                        execution.result["repeat_notice"] = json!(notice);
                        stop.get_or_insert_with(|| {
                            crate::errors::error(ErrorCode::RepeatedCommand, notice)
                        });
                    } else if count >= 2 {
                        execution.result["repeat_notice"] = json!(
                            "本轮已执行相同命令，退出状态和输出相同。请根据已有结果决定下一步。"
                        );
                    }
                }
                (execution.result, execution.metadata, state)
            }
            Err(error) => {
                let result = files::error_result(&error);
                let failure = format!("{name}\n{arguments}\n{result}");
                if progress.failure.record(failure.clone()) {
                    stop = Some(crate::errors::error(
                        ErrorCode::RepeatedToolError,
                        format!("相同参数和错误连续三次，停止空转。\n{failure}"),
                    ));
                }
                (result, Default::default(), session::ToolState::Error)
            }
        };
        let output_id = block.id.0.clone();
        if !repairs.is_empty() {
            result["argument_repairs"] = json!(repairs);
        }
        result["output_id"] = json!(output_id);
        timing.elapsed_ms = Some(started.elapsed().as_millis() as u64);
        set_tool_result(
            &mut owner,
            message_id,
            &block.id,
            state,
            Some((result, metadata)),
            Some(output_id),
            timing,
        )?;
        app.publish(handle, &owner).await?;
        if let Some(failure) = stop {
            return Err(failure);
        }
    }
    crate::errors::require(
        !matches!(progress.reads, ReadProgress::Repeating { count: 5.. }),
        ErrorCode::RepeatedRead,
        "连续五次读取已覆盖的相同版本范围，未取得新代码；已保留真实结果，请检查已有内容后继续。",
    )?;
    Ok(())
}

fn set_tool_result(
    owner: &mut session::Session,
    message_id: &session::MessageId,
    block_id: &session::BlockId,
    tool_state: session::ToolState,
    result_value: Option<(Value, files::ToolMetadata)>,
    saved_output: Option<String>,
    tool_timing: session::ToolTiming,
) -> anyhow::Result<()> {
    let block = owner
        .messages
        .iter_mut()
        .find(|message| message.id == *message_id)
        .and_then(|message| {
            message
                .blocks_mut()
                .iter_mut()
                .find(|block| block.id == *block_id)
        })
        .ok_or_else(|| crate::errors::error(ErrorCode::ToolNotFound, "ToolNotFound"))?;
    if let session::BlockContent::Tool {
        state,
        result,
        metadata,
        output_id,
        timing,
        ..
    } = &mut block.content
    {
        *state = tool_state;
        let (value, meta) = result_value.map_or((None, Default::default()), |(value, meta)| {
            (Some(value), meta)
        });
        *result = value;
        *metadata = (!meta.is_empty()).then(|| Box::new(meta));
        *output_id = saved_output;
        *timing = Some(tool_timing);
    }
    Ok(())
}

pub fn find_output(
    owner: &session::Session,
    request: &files::OutputRequest,
) -> anyhow::Result<Value> {
    let result = owner
        .messages
        .iter()
        .flat_map(|message| message.blocks.iter())
        .find_map(|block| match &block.content {
            session::BlockContent::Tool {
                output_id: Some(id),
                result: Some(result),
                ..
            } if id == &request.output_id => Some(result),
            _ => None,
        })
        .ok_or_else(|| {
            crate::errors::error(
                ErrorCode::OutputNotFound,
                "此会话没有该已保存输出；不会重新执行",
            )
        })?;
    files::output_page(&serde_json::to_string(result)?, request)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn read_progress_counts_covered_ranges_but_accepts_new_pages_versions_and_runs() {
        let run = session::RunId::new();
        let make = |start, end| files::ReadReference {
            run_id: run.clone(),
            path: "sample.rs".into(),
            version: files::FileVersion("v1".into()),
            start_byte: start,
            end_byte: end,
            complete: false,
            source: files::ReadSource::Read,
        };
        let first = make(0, 100);
        let mut progress = ReadProgress::Advancing;
        assert_eq!(progress.observe(&[], &first), 0);
        let written = files::ReadReference {
            source: files::ReadSource::Write,
            ..first.clone()
        };
        assert_eq!(progress.observe(&[written], &first), 0);
        for count in 1..=5 {
            assert_eq!(
                progress.observe(std::slice::from_ref(&first), &make(10, 80)),
                count
            );
        }
        assert_eq!(
            progress.observe(std::slice::from_ref(&first), &make(90, 200)),
            0
        );
        let mut changed = first.clone();
        changed.version = files::FileVersion("v2".into());
        assert_eq!(progress.observe(std::slice::from_ref(&first), &changed), 0);
        changed.version = first.version.clone();
        changed.run_id = session::RunId::new();
        assert_eq!(progress.observe(std::slice::from_ref(&first), &changed), 0);
        let previous = vec![make(0, 50), make(50, 100)];
        assert_eq!(progress.observe(&previous, &make(0, 100)), 1);
        let previous = vec![make(0, 40), make(50, 100)];
        assert_eq!(progress.observe(&previous, &make(0, 100)), 0);
    }
}
