//! File authority, prepared edits and durable backup-before-write ordering.
use super::*;
use crate::errors::ErrorCode;
use std::{collections::HashMap, ops::Range, sync::Arc};

pub(super) fn authorized_ranges(
    references: &[ReadReference],
    run: &RunId,
    path: &str,
    current: &[u8],
    require_read: bool,
) -> anyhow::Result<Vec<Range<usize>>> {
    let eligible = || {
        references
            .iter()
            .filter(|reference| !require_read || reference.source == ReadSource::Read)
    };
    let latest = eligible()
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
    let ranges = merged_read_ranges(latest, eligible());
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
        references
            .iter()
            .filter(|old| old.source == ReadSource::Read)
            .chain(std::iter::once(&reference)),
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
    after_read_ranges: Vec<Range<usize>>,
}

fn remap_ranges(
    ranges: Vec<Range<usize>>,
    replacements: &[crate::edit::AppliedReplacement],
) -> Vec<Range<usize>> {
    let mut replacements = replacements.iter().peekable();
    let mut shift = 0isize;
    let mut remap = |offset: usize| {
        while let Some(edit) = replacements.next_if(|edit| edit.range.end <= offset) {
            shift += edit.inserted_bytes as isize - edit.range.len() as isize;
        }
        offset
            .checked_add_signed(shift)
            .expect("applied edits map valid byte offsets")
    };
    ranges
        .into_iter()
        .map(|range| remap(range.start)..remap(range.end))
        .collect()
}

#[derive(Debug)]
pub(super) struct EditDiagnostic {
    pub(super) error: crate::edit::EditError,
    pub(super) path: String,
    pub(super) candidate_lines: Vec<usize>,
    pub(super) context: Vec<Value>,
    pub(super) read_window: Option<(usize, usize)>,
    pub(super) target_lines: Option<(usize, usize)>,
    pub(super) possibly_applied: bool,
}

impl EditDiagnostic {
    fn new(
        error: crate::edit::EditError,
        path: String,
        bytes: &[u8],
        replacements: &[crate::edit::Replacement],
        authorized: &[Range<usize>],
    ) -> Self {
        let line_at = |offset| {
            bytes[..offset]
                .iter()
                .filter(|&&byte| byte == b'\n')
                .count()
                + 1
        };
        let candidate_lines: Vec<_> = error
            .candidate_offsets
            .iter()
            .map(|&offset| line_at(offset))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let target_lines = error
            .matched_span
            .as_ref()
            .map(|span| (line_at(span.start), line_at(span.end - 1)));
        let replacement = (error.code == ErrorCode::NotFound)
            .then(|| {
                error
                    .replacement_index
                    .and_then(|index| replacements.get(index))
            })
            .flatten();
        let mut windows: Vec<Range<usize>> = Vec::new();
        let mut context = Vec::new();
        if target_lines.is_none()
            && let Ok(text) = std::str::from_utf8(bytes)
        {
            if let Some(replacement) = replacement {
                let old = &replacement.old_string;
                windows.extend(multiline_edit_window(text, old).or_else(|| {
                    closest_edit_line(text, old).map(|line| line.saturating_sub(2).max(1)..line + 3)
                }));
            } else {
                for &line in &candidate_lines {
                    let start = line.saturating_sub(2).max(1);
                    let end = line + 3;
                    if let Some(previous) = windows.last_mut().filter(|window| start <= window.end)
                    {
                        previous.end = end;
                    } else {
                        windows.push(start..end);
                    }
                }
            }
            context = edit_excerpts(text, &windows, authorized);
        }
        let read_window = target_lines
            .map(|(first, last)| (first, (last - first + 1).min(MAX_READ_LINES)))
            .or_else(|| windows.first().map(|window| (window.start, window.len())));
        Self {
            error,
            path,
            candidate_lines,
            context,
            read_window,
            target_lines,
            possibly_applied: replacement.is_some_and(|replacement| {
                already_applied(bytes, authorized, &replacement.new_string)
            }),
        }
    }
}

fn edit_excerpts(text: &str, windows: &[Range<usize>], authorized: &[Range<usize>]) -> Vec<Value> {
    let mut excerpts: Vec<(usize, usize, String)> = Vec::new();
    let mut window = windows.iter().peekable();
    let mut offset = 0;
    let mut budget = 1200;
    for (index, raw_line) in text.split_inclusive('\n').enumerate() {
        let line = index + 1;
        while window.next_if(|range| range.end <= line).is_some() {}
        let Some(range) = window.peek() else { break };
        let start = offset;
        offset += raw_line.len();
        if line < range.start
            || !authorized
                .iter()
                .any(|range| range.start <= start && offset <= range.end)
        {
            continue;
        }
        let body = raw_line.lines().next().unwrap_or_default();
        let excerpt = match excerpts.last_mut() {
            Some(excerpt) if excerpt.1 + 1 == line => {
                excerpt.1 = line;
                excerpt.2.push('\n');
                budget -= 1;
                excerpt
            }
            _ => {
                excerpts.push((line, line, String::new()));
                excerpts.last_mut().expect("just added excerpt")
            }
        };
        let limit = budget.min(160);
        if let Some((end, _)) = body.char_indices().nth(limit).filter(|_| limit > 0) {
            let ellipsis = body[..end]
                .char_indices()
                .next_back()
                .map_or(0, |(at, _)| at);
            excerpt.2.push_str(&body[..ellipsis]);
            excerpt.2.push('…');
            budget -= limit;
        } else {
            excerpt.2.push_str(body);
            budget -= body.chars().count();
        }
        if budget <= 1 {
            break;
        }
    }
    excerpts
        .into_iter()
        .map(|(first, last, content)| json!({"start_line":first,"end_line":last,"content":content}))
        .collect()
}

fn multiline_edit_window(text: &str, old: &str) -> Option<Range<usize>> {
    const MAX_PROBES: usize = 24;
    const MAX_HITS: usize = 64;
    let mut probes = HashMap::new();
    for (index, line) in old.lines().take(32_768).enumerate() {
        let line = line.trim();
        if line.len() <= 320 && line.chars().any(char::is_alphanumeric) {
            probes.entry(line).or_insert((index, Vec::new()));
            if probes.len() == MAX_PROBES {
                break;
            }
        }
    }
    if probes.len() < 2 {
        return None;
    }
    for (index, line) in text.lines().take(32_768).enumerate() {
        if line.len() <= 320
            && let Some((_, hits)) = probes.get_mut(line.trim().trim_start_matches('\u{feff}'))
            && hits.len() <= MAX_HITS
        {
            hits.push(index);
        }
    }
    let mut wanted = 0;
    let mut votes = HashMap::<usize, (usize, usize)>::new();
    for (offset, hits) in probes
        .into_values()
        .filter(|(_, hits)| hits.len() <= MAX_HITS)
    {
        wanted += 1;
        for index in hits {
            if let Some(first) = index.checked_sub(offset) {
                let (count, last) = votes.entry(first + 1).or_default();
                *count += 1;
                *last = (*last).max(index + 1);
            }
        }
    }
    let mut ranked: Vec<_> = votes.into_iter().collect();
    ranked.sort_unstable_by_key(|(_, (count, _))| std::cmp::Reverse(*count));
    let &(first, (count, last)) = ranked.first()?;
    if count < 2
        || count * 2 < wanted
        || ranked.get(1).is_some_and(|(_, (other, _))| *other == count)
    {
        return None;
    }
    let start = first.saturating_sub(2).max(1);
    Some(start..(last + 3).min(start + 12))
}

fn already_applied(bytes: &[u8], authorized: &[Range<usize>], new: &str) -> bool {
    let new = new.trim().replace("\r\n", "\n");
    if new.chars().take(20).count() < 20 {
        return false;
    }
    let mut hits = 0;
    for range in authorized {
        if let Ok(text) = std::str::from_utf8(&bytes[range.clone()]) {
            hits += text.replace("\r\n", "\n").matches(&new).take(2).count();
            if hits > 1 {
                return false;
            }
        }
    }
    hits == 1
}

fn closest_edit_line(text: &str, old: &str) -> Option<usize> {
    let wanted = old.lines().map(str::trim).find(|line| !line.is_empty())?;
    if wanted.len() > 320 {
        return None;
    }
    let mut best = None;
    let mut tied = false;
    for (index, line) in text.lines().take(32_768).enumerate() {
        if line.len() > 320 {
            continue;
        }
        let line = line.trim().trim_start_matches('\u{feff}');
        let score = if wanted == line {
            0
        } else if wanted.len() >= 8 && line.contains(wanted) {
            1
        } else if let Some(distance) = similar_text(wanted, line) {
            1 + distance
        } else {
            continue;
        };
        match best {
            Some((best_score, _)) if score > best_score => {}
            Some((best_score, _)) if score == best_score => tied = true,
            _ => {
                best = Some((score, index + 1));
                tied = false;
            }
        }
    }
    best.filter(|_| !tied).map(|(_, line)| line)
}

// Compare one small differing region between common prefixes and suffixes.
fn similar_text(wanted: &str, actual: &str) -> Option<usize> {
    if wanted.len() > 320 || actual.len() > 320 {
        return None;
    }
    let wanted_len = wanted.chars().count();
    if wanted_len < 4 {
        return None;
    }
    let shortest = wanted_len.min(actual.chars().count());
    let longest = wanted_len.max(actual.chars().count());
    let prefix = wanted
        .chars()
        .zip(actual.chars())
        .take_while(|(a, b)| a == b)
        .count();
    let suffix = wanted
        .chars()
        .rev()
        .zip(actual.chars().rev())
        .take(shortest - prefix)
        .take_while(|(a, b)| a == b)
        .count();
    let distance = longest - prefix - suffix;
    (distance <= (wanted_len / 4).clamp(1, 8)).then_some(distance)
}

fn missing_parent_hint(root: &Path, relative: &str) -> anyhow::Result<Option<String>> {
    let checked = resolve_path(root, relative)?;
    let Some(parent) = checked.parent() else {
        return Ok(None);
    };
    let display = |path: &Path| -> anyhow::Result<String> {
        Ok(path
            .strip_prefix(root)?
            .to_string_lossy()
            .replace('\\', "/"))
    };
    let mut ancestor = root.to_owned();
    for component in parent.strip_prefix(root)?.components() {
        let child = ancestor.join(component);
        match std::fs::symlink_metadata(&child) {
            Ok(metadata) if is_link(&child, &metadata)? => return Ok(None),
            Ok(metadata) if metadata.is_dir() => ancestor = child,
            Ok(_) => {
                return Ok(Some(format!(
                    "{} 是文件或特殊条目，需要目录。",
                    display(&child)?
                )));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let missing = component.as_os_str().to_string_lossy().to_ascii_lowercase();
                let mut suggestions = Vec::new();
                for entry in std::fs::read_dir(&ancestor)?.take(512).flatten() {
                    let name = entry.file_name();
                    if let Some(distance) = name
                        .to_str()
                        .and_then(|name| similar_text(&missing, &name.to_ascii_lowercase()))
                        && let Ok(metadata) = std::fs::symlink_metadata(entry.path())
                        && metadata.is_dir()
                        && !is_link(&entry.path(), &metadata).unwrap_or(true)
                    {
                        suggestions.push((distance, display(&entry.path())?));
                    }
                }
                suggestions.sort_unstable();
                let names = suggestions
                    .into_iter()
                    .take(3)
                    .map(|(_, path)| path)
                    .collect::<Vec<_>>();
                let mut message = format!("父目录 {} 不存在，不会自动建树。", display(&child)?);
                if !names.is_empty() {
                    message.push_str(&format!(
                        "相近的现有目录：{}。请核对路径。",
                        names.join("、")
                    ));
                }
                return Ok(Some(message));
            }
            Err(error) => return Err(error.into()),
        }
    }
    Ok(None)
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
    let (after, matches, kind, after_read_ranges) = match request {
        MutationRequest::Create(request) => {
            crate::errors::require(
                before.is_none(),
                ErrorCode::AlreadyExists,
                "write_file 只创建新文件；请 read_file → edit",
            )?;
            let content = request.content.into_bytes();
            let ranges = std::iter::once(0..content.len()).collect();
            (Some(content), Vec::new(), MutationKind::Create, ranges)
        }
        MutationRequest::Edit(request) => {
            let bytes = before.as_deref().ok_or_else(|| {
                crate::errors::error(ErrorCode::NotFound, "文件不存在，请用 write_file 创建")
            })?;
            let ranges = authorized_ranges(references, run, &path, bytes, false)?;
            match (request.content, request.replacements) {
                (Some(content), None) => {
                    crate::errors::require(
                        covers_file(&ranges, bytes.len()),
                        ErrorCode::IncompleteRead,
                        "完整覆盖需要读完同一版本的文件",
                    )?;
                    let content = crate::edit::replace_content(bytes, &content)?;
                    let ranges = std::iter::once(0..content.len()).collect();
                    (
                        Some(content),
                        vec![json!({"kind":"full_content",
                        "start_byte":0,"end_byte":bytes.len()})],
                        MutationKind::Edit,
                        ranges,
                    )
                }
                (None, Some(replacements)) => {
                    let edit =
                        crate::edit::prepare(bytes, &replacements, &ranges).map_err(|error| {
                            EditDiagnostic::new(error, path.clone(), bytes, &replacements, &ranges)
                        })?;
                    let ranges = remap_ranges(ranges, &edit.replacements);
                    (
                        Some(edit.bytes),
                        edit.matches
                            .into_iter()
                            .map(|value| serde_json::to_value(value).unwrap_or_default())
                            .collect(),
                        MutationKind::Edit,
                        ranges,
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
            authorized_ranges(references, run, &path, bytes, true)?;
            (None, Vec::new(), MutationKind::Delete, Vec::new())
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
        after_read_ranges,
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
            let path = canonical_relative(&root, request.path()).map_err(|error| {
                if matches!(request, MutationRequest::Create(_))
                    && error
                        .downcast_ref::<crate::errors::OperatorError>()
                        .is_some_and(|error| error.code == ErrorCode::ParentMissing)
                    && let Ok(Some(hint)) = missing_parent_hint(&root, request.path())
                {
                    return crate::errors::error(ErrorCode::ParentMissing, hint);
                }
                error
            })?;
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
            references: Vec::new(),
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
    let (plan, changes, diff, references, notice) = {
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
            let mut references = Vec::new();
            let mut notice = None;
            if let Some(after) = plan.after.as_deref() {
                match crate::run_backup::current_bytes(&root, &plan.path) {
                    Ok(current) if current.as_deref() == Some(after) => {
                        if !after.contains(&0) {
                            let version = version(after);
                            references.extend(plan.after_read_ranges.iter().map(|range| {
                                ReadReference {
                                    run_id: run.clone(),
                                    path: plan.path.clone(),
                                    version: version.clone(),
                                    start_byte: range.start,
                                    end_byte: range.end,
                                    complete: range.start == 0 && range.end == after.len(),
                                    source: ReadSource::Write,
                                }
                            }));
                        }
                    }
                    Ok(current) => {
                        crate::run_backup::observe_version(
                            std::slice::from_mut(change),
                            &plan.path,
                            current.as_deref().map(version).as_ref(),
                        );
                        notice = Some("文件写入后发生了外部变化，继续编辑前请重新读取。");
                    }
                    Err(_) => {
                        notice = Some("文件已写入，但无法复核当前内容，继续编辑前请重新读取。")
                    }
                }
            }
            let diff = crate::run_backup::diff(&data, &run, change)?;
            Ok((plan, changes, diff, references, notice))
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
    let mut result = json!({"status":match plan.kind {
        MutationKind::Create => "created", MutationKind::Edit => "modified", MutationKind::Delete => "deleted" },
        "path":plan.path,"matches":plan.matches,"added":diff.added,"removed":diff.removed});
    if let Some(notice) = notice {
        result["notice"] = json!(notice);
    }
    Ok(ToolExecution {
        result,
        references,
        metadata: super::ToolMetadata {
            change: Some(diff),
            ..Default::default()
        },
    })
}
