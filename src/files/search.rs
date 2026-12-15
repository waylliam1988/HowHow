//! Bounded line search and project-local ignore rules.
use super::*;
use ignore::gitignore::{Gitignore, GitignoreBuilder};
use std::ops::Range;

const MAX_OFFSET: usize = 100_000;
const MAX_ERROR_BYTES: usize = 1024;
const MAX_IGNORE_BYTES: usize = 64 * 1024;

#[derive(Default)]
struct SearchErrors {
    entries: Vec<String>,
    bytes: usize,
    truncated: bool,
}

impl SearchErrors {
    fn push(&mut self, message: String) {
        let bytes = Value::String(message.clone()).to_string().len() + 1;
        if self.bytes + bytes > MAX_ERROR_BYTES {
            self.truncated = true;
        } else {
            self.entries.push(message);
            self.bytes += bytes;
        }
    }
}

fn load_ignore(root: &Path, directory: &Path) -> anyhow::Result<Option<Gitignore>> {
    let path = directory.join(".gitignore");
    let metadata = match std::fs::symlink_metadata(&path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let relative = path.strip_prefix(root)?.to_str().ok_or_else(|| {
        crate::errors::error(ErrorCode::InvalidPath, ".gitignore 路径不是有效 Unicode")
    })?;
    let checked = resolve_path(root, relative)?;
    crate::errors::require(
        metadata.len() <= MAX_IGNORE_BYTES as u64,
        ErrorCode::FileTooLarge,
        ".gitignore 超过 64 KiB",
    )?;
    let bytes = read_bytes(&checked)?;
    crate::errors::require(
        bytes.len() <= MAX_IGNORE_BYTES,
        ErrorCode::FileTooLarge,
        ".gitignore 超过 64 KiB",
    )?;
    tools::validate_text_bytes(&bytes)?;
    let text = std::str::from_utf8(&bytes)?;
    let mut builder = GitignoreBuilder::new(directory);
    for (index, line) in text.trim_start_matches('\u{feff}').lines().enumerate() {
        builder
            .add_line(None, line)
            .map_err(|error| anyhow::anyhow!("第 {} 行：{error}", index + 1))?;
    }
    Ok(Some(builder.build()?))
}

fn load_directory_rules(
    root: &Path,
    directory: &Path,
    rules: &mut Vec<Gitignore>,
    errors: &mut SearchErrors,
) {
    match load_ignore(root, directory) {
        Ok(Some(rule)) if !rule.is_empty() => rules.push(rule),
        Ok(_) => {}
        Err(error) => errors.push(format!(
            "{}: {error}",
            directory
                .strip_prefix(root)
                .unwrap_or(directory)
                .join(".gitignore")
                .display()
        )),
    }
}

fn ignored(rules: &[Gitignore], path: &Path, is_directory: bool) -> bool {
    rules
        .iter()
        .rev()
        .find_map(|rule| match rule.matched(path, is_directory) {
            ignore::Match::Ignore(_) => Some(true),
            ignore::Match::Whitelist(_) => Some(false),
            ignore::Match::None => None,
        })
        .unwrap_or(false)
}

fn excerpt(line: &str) -> (String, bool) {
    let snippet: String = line.chars().take(500).collect();
    let truncated = snippet.len() < line.len();
    (snippet, truncated)
}

#[derive(Default)]
struct SearchContext {
    windows: Vec<(Value, usize)>,
    bytes: usize,
    truncated: bool,
}

impl SearchContext {
    fn collect(&mut self, path: &str, text: &str, hits: &[usize], radius: usize) {
        if radius == 0 || hits.is_empty() || self.truncated {
            return;
        }
        let mut ranges: Vec<Range<usize>> = Vec::new();
        for &hit in hits {
            let range = hit.saturating_sub(radius)..hit + radius + 1;
            if let Some(previous) = ranges
                .last_mut()
                .filter(|previous| previous.end >= range.start)
            {
                previous.end = range.end;
            } else {
                ranges.push(range);
            }
        }
        let mut source = text.lines().enumerate().peekable();
        for range in ranges {
            while source.next_if(|(index, _)| *index < range.start).is_some() {}
            let mut lines = Vec::new();
            let mut end = range.start;
            let mut bytes =
                json!({"path":path,"start_line":range.start+1,"end_line":range.end,"lines":[]})
                    .to_string()
                    .len()
                    + 1;
            while let Some((index, line)) = source.next_if(|(index, _)| *index < range.end) {
                if hits.binary_search(&index).is_err() {
                    let (content, truncated) = excerpt(line);
                    let row = json!({"line":index+1,"content":content,"line_truncated":truncated});
                    let row_bytes = row.to_string().len() + 1;
                    if self.bytes + bytes + row_bytes > MAX_PAGE_BYTES {
                        self.truncated = true;
                        break;
                    }
                    bytes += row_bytes;
                    lines.push(row);
                }
                end = index + 1;
            }
            if !lines.is_empty() {
                let window =
                    json!({"path":path,"start_line":range.start+1,"end_line":end,"lines":lines});
                self.bytes += bytes;
                self.windows.push((window, bytes));
            }
            if self.truncated {
                break;
            }
        }
    }
}

pub fn search_files(
    root: &Path,
    request: &SearchRequest,
    data_dir: Option<&ProtectedDataDir>,
) -> anyhow::Result<Value> {
    crate::errors::require(
        (1..=100).contains(&request.limit)
            && request.offset <= MAX_OFFSET
            && request.context <= MAX_SEARCH_CONTEXT,
        ErrorCode::InvalidPage,
        format!("limit 为 1..100，offset 不超过 {MAX_OFFSET}，context 为 0..{MAX_SEARCH_CONTEXT}"),
    )?;
    crate::errors::require(
        !request.pattern.is_empty() && request.pattern.len() <= 4096,
        ErrorCode::InvalidPattern,
        "搜索词应为 1..4096 bytes",
    )?;
    let regex = if request.regex || request.ignore_case {
        let pattern = if request.regex {
            std::borrow::Cow::Borrowed(request.pattern.as_str())
        } else {
            std::borrow::Cow::Owned(regex::escape(&request.pattern))
        };
        Some(
            regex::RegexBuilder::new(&pattern)
                .case_insensitive(request.ignore_case)
                .size_limit(1024 * 1024)
                .build()
                .map_err(|error| {
                    crate::errors::error(
                        ErrorCode::InvalidRegex,
                        format!("{error}；若需字面搜索，显式设置 regex=false"),
                    )
                })?,
        )
    } else {
        None
    };
    let glob = request
        .glob
        .as_ref()
        .map(|raw| -> anyhow::Result<_> {
            tools::validate_pattern_length(raw)?;
            let pattern = raw.replace('\\', "/");
            let pattern = pattern.strip_prefix("./").unwrap_or(&pattern);
            Ok((
                tools::compile_relative_glob(pattern)?,
                pattern.contains('/'),
            ))
        })
        .transpose()?;

    let path = resolve_project_tool_path(root, &request.path, data_dir)?;
    let metadata = std::fs::metadata(&path).map_err(|error| {
        path_diagnostic::missing_io(
            root,
            &request.path,
            path_diagnostic::CandidateKind::Either,
            "搜索路径不存在",
            error,
        )
    })?;
    let is_directory = metadata.is_dir();
    let glob_base = if is_directory {
        path.as_path()
    } else {
        path.parent().unwrap_or(root)
    };
    let use_ignores = is_directory && !request.include_ignored;
    let started = Instant::now();
    let mut result = json!({"path":request.path,"pattern":request.pattern,"regex":request.regex});
    if request.ignore_case {
        result["ignore_case"] = json!(true);
    }
    if let Some(pattern) = &request.glob {
        result["glob"] = json!(pattern);
    }
    if request.context > 0 {
        result["context"] = json!(request.context);
    }
    if request.include_ignored {
        result["include_ignored"] = json!(true);
    }
    let mut continuation = result.clone();
    // Allow for the original query, the next query, diagnostics and structural fields.
    let mut response_bytes = result.to_string().len() * 2 + MAX_ERROR_BYTES + 512;
    let mut matches = Vec::new();
    let mut context = SearchContext::default();
    let mut errors = SearchErrors::default();
    let mut rules = Vec::new();
    let mut skipped = std::collections::BTreeMap::new();
    let mut count = 0;
    let mut scanned = 0;
    let mut scanned_bytes = 0;
    let mut stopped = None;
    let mut scope_ignored = false;
    if use_ignores {
        let ancestors: Vec<_> = path
            .ancestors()
            .skip(1)
            .take_while(|directory| directory.starts_with(root))
            .collect();
        for ancestor in ancestors.into_iter().rev() {
            if ignored(&rules, ancestor, true) {
                scope_ignored = true;
                *skipped.entry("gitignore").or_insert(0usize) += 1;
                break;
            }
            load_directory_rules(root, ancestor, &mut rules, &mut errors);
        }
    }
    let mut walker = walkdir::WalkDir::new(&path)
        .follow_links(false)
        .sort_by_file_name()
        .into_iter();
    while !scope_ignored && let Some(entry) = walker.next() {
        if scanned >= 5000
            || scanned_bytes > 64 * 1024 * 1024
            || started.elapsed() > Duration::from_secs(5)
        {
            stopped = Some("scan_limit: 请将 path 缩小到子目录后搜索");
            break;
        }
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                errors.push(error.to_string());
                continue;
            }
        };
        if data_dir.is_some_and(|dir| dir.matches_canonical_entry(entry.path())) {
            walker.skip_current_dir();
            *skipped.entry("app_data").or_insert(0usize) += 1;
            continue;
        }
        let relative = entry
            .path()
            .strip_prefix(root)?
            .to_string_lossy()
            .replace('\\', "/");
        let metadata = match std::fs::symlink_metadata(entry.path()) {
            Ok(metadata) => metadata,
            Err(error) => {
                errors.push(format!("{relative}: {error}"));
                continue;
            }
        };
        let directory = entry.file_type().is_dir();
        let excluded_directory = entry.depth() > 0
            && directory
            && entry
                .file_name()
                .to_str()
                .is_some_and(|name| EXCLUDED_DIRECTORIES.contains(&name));
        while rules
            .last()
            .is_some_and(|rule| !entry.path().starts_with(rule.path()))
        {
            rules.pop();
        }
        let reason = if excluded_directory {
            Some("excluded_directory")
        } else if is_link(entry.path(), &metadata)? {
            Some("link")
        } else if ignored(&rules, entry.path(), directory) {
            Some("gitignore")
        } else {
            None
        };
        if let Some(reason) = reason {
            if directory {
                walker.skip_current_dir();
            }
            *skipped.entry(reason).or_insert(0usize) += 1;
            continue;
        }
        if directory && use_ignores {
            load_directory_rules(root, entry.path(), &mut rules, &mut errors);
        }
        if !metadata.is_file() {
            continue;
        }
        if let Some((matcher, scoped)) = &glob {
            let candidate = if *scoped {
                entry.path().strip_prefix(glob_base)?
            } else {
                Path::new(entry.file_name())
            };
            if !matcher.is_match(candidate) {
                continue;
            }
        }
        scanned += 1;
        let bytes = match read_bytes(entry.path()) {
            Ok(bytes) => bytes,
            Err(error) => {
                errors.push(format!("{relative}: {error}"));
                continue;
            }
        };
        scanned_bytes += bytes.len();
        let text = match std::str::from_utf8(&bytes) {
            Ok(text) if !bytes.contains(&0) => text,
            _ => {
                *skipped.entry("binary_or_non_utf8").or_insert(0) += 1;
                continue;
            }
        };
        let mut hits = Vec::new();
        for (line_index, line) in text.lines().enumerate() {
            if !regex
                .as_ref()
                .map_or_else(|| line.contains(&request.pattern), |re| re.is_match(line))
            {
                continue;
            }
            if count >= request.offset {
                if matches.len() >= request.limit {
                    stopped = Some("page_limit");
                    break;
                }
                let (content, truncated) = excerpt(line);
                let item = json!({"path":relative,"line":line_index+1,"content":content,"line_truncated":truncated});
                let bytes = item.to_string().len() + 1;
                if !matches.is_empty() && response_bytes + bytes > MAX_PAGE_BYTES {
                    stopped = Some("output_limit");
                    break;
                }
                response_bytes += bytes;
                matches.push(item);
                hits.push(line_index);
            }
            count += 1;
        }
        context.collect(&relative, text, &hits, request.context);
        if stopped.is_some() {
            break;
        }
    }

    if matches!(stopped, Some("page_limit" | "output_limit")) {
        let next = request.offset + matches.len();
        if next <= MAX_OFFSET {
            continuation["offset"] = json!(next);
            continuation["limit"] = json!(request.limit);
            result["next"] = continuation;
        } else {
            stopped = Some("offset_limit: 请缩小搜索路径或模式");
        }
    }
    result["complete"] = json!(stopped.is_none() && errors.entries.is_empty() && !errors.truncated);
    result["truncation"] = json!(stopped);
    result["matches"] = json!(matches);
    result["errors"] = json!(errors.entries);
    result["scanned_files"] = json!(scanned);
    if errors.truncated {
        result["errors_truncated"] = json!(true);
    }
    if !skipped.is_empty() {
        result["skipped"] = json!(skipped);
    }
    let mut windows = Vec::new();
    for (mut window, mut bytes) in context.windows {
        if response_bytes + bytes > MAX_PAGE_BYTES {
            context.truncated = true;
            let lines = window["lines"].as_array_mut().expect("context rows");
            while response_bytes + bytes > MAX_PAGE_BYTES
                && let Some(line) = lines.pop()
            {
                bytes -= line.to_string().len() + 1;
            }
            if let Some(last) = lines.last() {
                window["end_line"] = last["line"].clone();
                windows.push(window);
            }
            break;
        }
        response_bytes += bytes;
        windows.push(window);
    }
    if !windows.is_empty() {
        result["context_windows"] = json!(windows);
    }
    if context.truncated {
        result["context_truncated"] = json!(true);
    }
    result["instructions"] = instructions_for(root, &request.path)?;
    Ok(result)
}
