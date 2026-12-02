//! File authority, prepared edits and durable backup-before-write ordering.
use super::*;
use crate::errors::ErrorCode;
use std::{ops::Range, sync::Arc};

pub(super) fn authorized_ranges(
    references: &[ReadReference],
    run: &RunId,
    path: &str,
    current: &[u8],
) -> anyhow::Result<Vec<Range<usize>>> {
    let latest = references
        .iter()
        .rfind(|reference| reference.run_id == *run && reference.path == path)
        .ok_or_else(|| {
            crate::errors::error(
                ErrorCode::ReadRequired,
                "请先调用 read_file 读取目标文件，收到结果后再修改",
            )
        })?;
    crate::errors::require(
        latest.version == version(current),
        ErrorCode::StaleRead,
        "文件在读取后已变化，请重新 read_file",
    )?;
    let ranges = merged_read_ranges(latest, references.iter());
    crate::errors::require(
        ranges
            .iter()
            .all(|range| range.start <= range.end && range.end <= current.len()),
        ErrorCode::OutOfReadRange,
        "读取范围无效",
    )?;
    Ok(ranges)
}

fn merged_read_ranges<'a>(
    read: &ReadReference,
    references: impl Iterator<Item = &'a ReadReference>,
) -> Vec<Range<usize>> {
    let mut ranges: Vec<_> = references
        .filter(|previous| {
            previous.run_id == read.run_id
                && previous.path == read.path
                && previous.version == read.version
        })
        .map(|previous| (previous.start_byte, previous.end_byte))
        .collect();
    ranges.sort_unstable();
    let mut merged: Vec<Range<usize>> = Vec::new();
    for (start, end) in ranges {
        if let Some(last) = merged.last_mut().filter(|last| start <= last.end) {
            last.end = last.end.max(end);
        } else {
            merged.push(start..end);
        }
    }
    merged
}

fn covers_file(ranges: &[Range<usize>], file_bytes: usize) -> bool {
    matches!(ranges, [range] if range.start == 0 && range.end == file_bytes)
}

pub fn register_read_reference(
    references: &mut Vec<ReadReference>,
    mut reference: ReadReference,
    file_bytes: usize,
) -> ReadReference {
    let ranges = merged_read_ranges(
        &reference,
        references.iter().chain(std::iter::once(&reference)),
    );
    if covers_file(&ranges, file_bytes) {
        reference.start_byte = 0;
        reference.end_byte = file_bytes;
        reference.complete = true;
    }
    references.push(reference.clone());
    reference
}

#[derive(Clone, Copy, Debug)]
pub enum MutationKind {
    Create,
    Edit,
    Delete,
}

#[derive(Debug)]
pub struct PreparedMutation {
    pub path: String,
    pub before: Option<Vec<u8>>,
    pub after: Option<Vec<u8>>,
    pub matches: Vec<Value>,
    pub kind: MutationKind,
}

#[derive(Debug)]
pub(super) struct EditDiagnostic {
    pub(super) error: crate::edit::EditError,
    pub(super) path: String,
    pub(super) context: String,
}

impl std::fmt::Display for EditDiagnostic {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.error.fmt(formatter)
    }
}
impl std::error::Error for EditDiagnostic {}

pub fn prepare_mutation(
    root: &Path,
    run: &RunId,
    references: &[ReadReference],
    request: MutationRequest,
    before: Option<Vec<u8>>,
) -> anyhow::Result<PreparedMutation> {
    let path = canonical_relative(root, request.path())?;
    let (after, matches, kind) = match request {
        MutationRequest::Create(request) => {
            crate::errors::require(
                before.is_none(),
                ErrorCode::AlreadyExists,
                "write_file 只创建新文件；请 read_file → edit",
            )?;
            (
                Some(request.content.into_bytes()),
                Vec::new(),
                MutationKind::Create,
            )
        }
        MutationRequest::Edit(request) => {
            let bytes = before.as_deref().ok_or_else(|| {
                crate::errors::error(ErrorCode::NotFound, "文件不存在，请用 write_file 创建")
            })?;
            let ranges = authorized_ranges(references, run, &path, bytes)?;
            match (request.content, request.replacements) {
                (Some(content), None) => {
                    crate::errors::require(
                        covers_file(&ranges, bytes.len()),
                        ErrorCode::IncompleteRead,
                        "完整覆盖需要读完同一版本的文件",
                    )?;
                    (
                        Some(crate::edit::replace_content(bytes, &content)?),
                        vec![json!({"kind":"full_content",
                        "start_byte":0,"end_byte":bytes.len()})],
                        MutationKind::Edit,
                    )
                }
                (None, Some(replacements)) => {
                    let edit =
                        crate::edit::prepare(bytes, &replacements, &ranges).map_err(|error| {
                            EditDiagnostic {
                                error,
                                path: path.clone(),
                                context: String::from_utf8_lossy(bytes)
                                    .chars()
                                    .take(2000)
                                    .collect(),
                            }
                        })?;
                    (
                        Some(edit.bytes),
                        edit.matches
                            .into_iter()
                            .map(|value| serde_json::to_value(value).unwrap_or_default())
                            .collect(),
                        MutationKind::Edit,
                    )
                }
                _ => {
                    return Err(crate::errors::error(
                        ErrorCode::EditModeConflict,
                        "content 与 replacements 必须且只能提供一种",
                    ));
                }
            }
        }
        MutationRequest::Delete(_) => {
            let bytes = before
                .as_deref()
                .ok_or_else(|| crate::errors::error(ErrorCode::NotFound, "文件不存在，未删除"))?;
            authorized_ranges(references, run, &path, bytes)?;
            (None, Vec::new(), MutationKind::Delete)
        }
    };
    crate::errors::require(
        after
            .as_ref()
            .is_none_or(|bytes| bytes.len() <= MAX_FILE_BYTES),
        ErrorCode::FileTooLarge,
        "单文件工具写入上限为 8 MiB",
    )?;
    Ok(PreparedMutation {
        path,
        before,
        after,
        matches,
        kind,
    })
}

fn commit_prepared(root: &Path, plan: &PreparedMutation) -> anyhow::Result<()> {
    let path = resolve_path(root, &plan.path)?;
    let current = crate::run_backup::current_bytes(root, &plan.path)?;
    crate::errors::require(
        current.as_deref().map(version) == plan.before.as_deref().map(version),
        ErrorCode::StaleRead,
        "备份后目标又发生变化，未写入；请重新读取",
    )?;
    match &plan.after {
        Some(after) => atomic_write_path(&path, after, matches!(plan.kind, MutationKind::Create))?,
        None => std::fs::remove_file(&path)?,
    }
    Ok(())
}

pub async fn execute_mutation(
    app: &crate::application::Application,
    handle: &crate::session::SessionHandle,
    run: &RunId,
    references: Arc<[ReadReference]>,
    request: MutationRequest,
) -> anyhow::Result<ToolExecution> {
    let root = handle.owner.lock().await.project.clone();
    let (path, before, request) = {
        let root = root.clone();
        tokio::task::spawn_blocking(move || -> anyhow::Result<_> {
            let path = canonical_relative(&root, request.path())?;
            let before = crate::run_backup::current_bytes(&root, &path)?;
            Ok((path, before, request))
        })
        .await??
    };
    {
        let mut owner = handle.owner.lock().await;
        let current_version = before.as_deref().map(version);
        let changed = crate::run_backup::observe_version(
            &mut owner.active_run_mut(run)?.files,
            &path,
            current_version.as_ref(),
        );
        if changed {
            app.publish(handle, &owner).await?;
        }
    }
    let plan = {
        let root = root.clone();
        let run = run.clone();
        tokio::task::spawn_blocking(move || {
            prepare_mutation(&root, &run, &references, request, before)
        })
        .await??
    };
    if plan.before == plan.after {
        return Ok(ToolExecution {
            result: json!({"status":"unchanged","path":path,
            "matches":plan.matches}),
            reference: None,
            metadata: Default::default(),
        });
    }
    let changes = handle.owner.lock().await.active_run_mut(run)?.files.clone();
    let (plan, changes) = {
        let data = app.backup_dir.clone();
        let run = run.clone();
        tokio::task::spawn_blocking(move || -> anyhow::Result<_> {
            let mut changes = changes;
            crate::run_backup::capture_before(
                &data,
                &run,
                &mut changes,
                &plan.path,
                plan.before.as_deref(),
            )?;
            Ok((plan, changes))
        })
        .await??
    };
    {
        let mut owner = handle.owner.lock().await;
        owner.active_run_mut(run)?.files = changes.clone();
        // Durable Unknown is committed before touching project bytes. Restart never infers success.
        app.publish(handle, &owner).await?;
    }
    let (plan, committed) = {
        let root = root.clone();
        tokio::task::spawn_blocking(move || {
            let result = commit_prepared(&root, &plan);
            (plan, result)
        })
        .await?
    };
    if let Err(error) = committed {
        let root = root.clone();
        let path = path.clone();
        let observed =
            tokio::task::spawn_blocking(move || crate::run_backup::current_bytes(&root, &path))
                .await?;
        if let Ok(current) = observed {
            let mut owner = handle.owner.lock().await;
            crate::run_backup::observe_version(
                &mut owner.active_run_mut(run)?.files,
                &plan.path,
                current.as_deref().map(version).as_ref(),
            );
            app.publish(handle, &owner).await?;
        }
        return Err(error);
    }
    let (plan, changes, diff) = {
        let data = app.backup_dir.clone();
        let run = run.clone();
        tokio::task::spawn_blocking(move || -> anyhow::Result<_> {
            let mut changes = changes;
            let change = changes
                .iter_mut()
                .find(|change| change.path == plan.path)
                .ok_or_else(|| {
                    crate::errors::error(
                        ErrorCode::BackupRecordMissing,
                        "已写入但缺少备份记录，不能自动 Undo",
                    )
                })?;
            crate::run_backup::record_tool_after(&data, &run, change, plan.after.as_deref())?;
            let diff = crate::run_backup::diff(&data, &run, change)?;
            Ok((plan, changes, diff))
        })
        .await??
    };
    {
        let mut owner = handle.owner.lock().await;
        let current = owner.active_run_mut(run)?;
        current.files = changes;
        if let Err(error) = app.publish(handle, &owner).await {
            if let Some(change) = owner
                .active_run_mut(run)?
                .files
                .iter_mut()
                .find(|change| change.path == plan.path)
            {
                change.confirmation = crate::run_backup::Confirmation::Unknown;
            }
            return Err(crate::errors::error(
                ErrorCode::AfterRecordFailed,
                format!("文件已写入，但确认记录失败；本条不能自动 Undo。{error:#}"),
            ));
        }
    }
    Ok(ToolExecution {
        result: json!({"status":match plan.kind {
        MutationKind::Create => "created", MutationKind::Edit => "modified", MutationKind::Delete => "deleted" },
        "path":plan.path,"matches":plan.matches,"added":diff.added,"removed":diff.removed}),
        reference: None,
        metadata: super::ToolMetadata {
            change: Some(diff),
            ..Default::default()
        },
    })
}
