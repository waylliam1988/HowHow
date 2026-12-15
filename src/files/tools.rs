//! Bounded discovery, reading, search, instruction loading and tool schemas.
use super::*;
use crate::errors::ErrorCode;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

pub fn glob_paths(
    root: &Path,
    request: &GlobRequest,
    data_dir: Option<&ProtectedDataDir>,
) -> anyhow::Result<Value> {
    validate_pattern_length(&request.pattern)?;
    let pattern = request.pattern.replace('\\', "/");
    let pattern = pattern.strip_prefix("./").unwrap_or(&pattern);
    let pattern = pattern.strip_suffix('/').unwrap_or(pattern);
    let normalized = GlobRequest {
        pattern: pattern.into(),
        path: request.path.clone(),
        limit: request.limit,
    };
    list_paths(root, &normalized, true, &[], None, false, data_dir)
}

pub(super) fn compile_relative_glob(pattern: &str) -> anyhow::Result<globset::GlobMatcher> {
    crate::errors::require(
        !pattern.starts_with('/')
            && !pattern.contains([':', '\0'])
            && !pattern
                .split('/')
                .any(|part| matches!(part, "" | "." | "..")),
        ErrorCode::InvalidPattern,
        "使用相对于 path 的模式，例如 **/*.rs；不允许绝对路径、../ 或空的路径组件",
    )?;
    Ok(globset::GlobBuilder::new(pattern)
        .literal_separator(true)
        .backslash_escape(false)
        .case_insensitive(false)
        .build()
        .map_err(|error| {
            crate::errors::error(
                ErrorCode::InvalidPattern,
                format!("{error}；示例：*、**/*.rs、src/**"),
            )
        })?
        .compile_matcher())
}

pub(super) fn validate_pattern_length(pattern: &str) -> anyhow::Result<()> {
    crate::errors::require(
        !pattern.trim().is_empty() && pattern.len() <= 4096,
        ErrorCode::InvalidPattern,
        "pattern 应为 1..4096 bytes；列目录示例：{\"path\":\"src\",\"pattern\":\"*\"}",
    )
}

pub fn list_paths(
    root: &Path,
    request: &GlobRequest,
    show_hidden: bool,
    exclusions: &[String],
    query: Option<&str>,
    respect_ignores: bool,
    data_dir: Option<&ProtectedDataDir>,
) -> anyhow::Result<Value> {
    const MAX_VISITED: usize = 10_000;
    const MAX_ENTRY_BYTES: usize = 16 * 1024;

    crate::errors::require(
        (1..=200).contains(&request.limit),
        ErrorCode::InvalidLimit,
        "limit 应为 1..200",
    )?;
    validate_pattern_length(&request.pattern)?;
    let base = resolve_project_tool_path(root, &request.path, data_dir)?;
    crate::errors::require(base.is_dir(), ErrorCode::WrongType, "path 必须是目录")?;
    let pattern = request.pattern.replace('\\', "/");
    let query = query.filter(|text| !text.is_empty()).map(str::to_lowercase);
    let matcher = compile_relative_glob(&pattern)?;

    let mut walk = ignore::WalkBuilder::new(&base);
    let searching = query.is_some();
    walk.follow_links(false)
        .standard_filters(searching && respect_ignores)
        .hidden(searching && !show_hidden);
    // Without **, no match can be deeper than the pattern's path components.
    if query.is_none() && !pattern.contains("**") {
        walk.max_depth(Some(
            pattern.bytes().filter(|byte| *byte == b'/').count() + 1,
        ));
    }
    let filter_root = root.to_path_buf();
    let filter_exclusions = exclusions.to_vec();
    let data_dir = data_dir.cloned();
    let skipped_data = Arc::new(AtomicBool::new(false));
    let filter_skipped_data = skipped_data.clone();
    walk.filter_entry(move |entry| {
        if entry.depth() == 0 {
            return true;
        }
        if data_dir
            .as_ref()
            .is_some_and(|dir| dir.matches_canonical_entry(entry.path()))
        {
            filter_skipped_data.store(true, Ordering::Relaxed);
            return false;
        }
        let name = entry.file_name().to_string_lossy();
        let relative = entry
            .path()
            .strip_prefix(&filter_root)
            .ok()
            .map(|path| path.to_string_lossy().replace('\\', "/"));
        let excluded = filter_exclusions.iter().any(|rule| {
            if rule.contains('/') {
                relative.as_ref() == Some(rule)
            } else {
                rule == &name
            }
        });
        if excluded || !show_hidden && name.starts_with('.') {
            return false;
        }
        !entry.file_type().is_some_and(|kind| kind.is_dir())
            || (!EXCLUDED_DIRECTORIES.contains(&name.as_ref())
                && !std::fs::symlink_metadata(entry.path())
                    .is_ok_and(|metadata| is_link(entry.path(), &metadata).unwrap_or(true)))
    });
    let mut walker = walk.build();
    let started = Instant::now();
    let mut visited = 0usize;
    let mut matches: Vec<(String, &'static str)> = Vec::new();
    let mut truncation = Vec::new();
    loop {
        if visited >= MAX_VISITED {
            truncation.push("scan_limit");
            break;
        }
        if started.elapsed() >= Duration::from_secs(5) {
            truncation.push("time_limit");
            break;
        }
        let Some(entry) = walker.next() else { break };
        let entry = match entry {
            Ok(entry) => entry,
            Err(_) if searching => {
                if !truncation.contains(&"scan_error") {
                    truncation.push("scan_error");
                }
                continue;
            }
            Err(error) => {
                return Err(crate::errors::error(
                    ErrorCode::GlobScanFailed,
                    format!("{error}"),
                ));
            }
        };
        if entry.depth() == 0 {
            continue;
        }
        visited += 1;
        let metadata = std::fs::symlink_metadata(entry.path())
            .map_err(|error| crate::errors::error(ErrorCode::GlobScanFailed, format!("{error}")))?;
        let name = entry.file_name().to_string_lossy();
        let relative = entry
            .path()
            .strip_prefix(root)?
            .to_string_lossy()
            .replace('\\', "/");
        if is_link(entry.path(), &metadata)? {
            continue;
        }
        let kind = if metadata.is_dir() {
            "directory"
        } else if metadata.is_file() {
            "file"
        } else {
            continue;
        };
        let matched = if let Some(query) = &query {
            let candidate = if query.contains('/') {
                &relative
            } else {
                name.as_ref()
            };
            candidate.to_lowercase().contains(query)
        } else {
            matcher.is_match(entry.path().strip_prefix(&base)?)
        };
        if !matched {
            continue;
        }
        let relative = entry
            .path()
            .strip_prefix(root)?
            .to_str()
            .ok_or_else(|| crate::errors::error(ErrorCode::InvalidPath, "路径不是有效 Unicode"))?
            .replace('\\', "/");
        matches.push((relative, kind));
    }
    matches.sort_by(|a, b| a.0.cmp(&b.0));
    let mut entries = Vec::new();
    let mut used_bytes = 2usize; // JSON array brackets.
    for (path, kind) in matches {
        if entries.len() >= request.limit {
            truncation.push("result_limit");
            break;
        }
        let item = json!({"path":path,"kind":kind});
        let item_bytes = serde_json::to_vec(&item)?.len() + usize::from(!entries.is_empty());
        if used_bytes + item_bytes > MAX_ENTRY_BYTES {
            truncation.push("output_limit");
            break;
        }
        used_bytes += item_bytes;
        entries.push(item);
    }
    let complete = truncation.is_empty();
    let mut result = json!({"path":request.path,"pattern":pattern,"entries":entries,
        "visited_entries":visited,"complete":complete,"truncation":truncation,
        "excluded_directories":EXCLUDED_DIRECTORIES,
        "next_action":(!complete).then_some("请缩小 path 或 pattern；没有 offset 分页。"),
        "notice":"pattern 相对于 path；返回路径相对于项目根目录。目录条目不包含子项；查看子项请使用 path 和 pattern:*。默认排除后代中的依赖/构建目录，显式指定 path 可查看。不跟随链接或 junction，未应用 .gitignore。",
        "instructions":instructions_for(root, &request.path)?});
    if skipped_data.load(Ordering::Relaxed) {
        result["skipped"] = json!({"app_data":1});
    }
    Ok(result)
}

pub fn read_file(
    root: &Path,
    run_id: &RunId,
    request: &ReadRequest,
) -> anyhow::Result<(Value, ReadReference)> {
    let bytes = read_bytes(&resolve_path(root, &request.path)?)?;
    read_lines_from_bytes(root, run_id, request, &bytes)
}

pub(super) fn preview_large_file(
    root: &Path,
    path: &Path,
    request: &ReadRequest,
    size: u64,
) -> anyhow::Result<Value> {
    use std::io::{BufRead, BufReader, Read};
    crate::errors::require(
        request.offset == 1,
        ErrorCode::InvalidOffset,
        "文件超过 8 MiB，仅支持从首行预览，请传 offset=1",
    )?;
    crate::errors::require(
        (1..=MAX_READ_LINES).contains(&request.limit),
        ErrorCode::InvalidLimit,
        "limit 为 1..2000 行",
    )?;
    let mut reader = BufReader::new(std::fs::File::open(path)?.take(MAX_READ_BYTES as u64));
    let mut bytes = Vec::new();
    let mut lines = 0;
    for _ in 0..request.limit {
        let start = bytes.len();
        if reader.read_until(b'\n', &mut bytes)? == 0 {
            break;
        }
        if !bytes.ends_with(b"\n") {
            check_binary(&bytes[start..])?;
            bytes.truncate(start);
            break;
        }
        lines += 1;
    }
    crate::errors::require(
        lines > 0,
        ErrorCode::LineTooLong,
        "大文件前 50 KiB 内没有完整文本行，无法预览",
    )?;
    validate_text_bytes(&bytes)?;
    Ok(
        json!({"path":request.path,"content":std::str::from_utf8(&bytes)?,
        "range":{"start_line":1,"end_line":lines},"file_bytes":size,"complete":false,
        "instructions":instructions_for(root,&request.path)?,
        "unit":"lines","truncation":"large_file","notice":"文件超过 8 MiB，仅预览开头，不支持编辑或删除。"}),
    )
}

pub(super) fn read_lines_from_bytes(
    root: &Path,
    run_id: &RunId,
    request: &ReadRequest,
    bytes: &[u8],
) -> anyhow::Result<(Value, ReadReference)> {
    crate::errors::require(
        request.offset >= 1,
        ErrorCode::InvalidOffset,
        "offset 是从 1 开始的行号",
    )?;
    crate::errors::require(
        (1..=MAX_READ_LINES).contains(&request.limit),
        ErrorCode::InvalidLimit,
        "limit 为 1..2000 行，每次最多 50 KiB",
    )?;
    validate_text_bytes(bytes)?;
    let mut starts = vec![0];
    for (index, byte) in bytes.iter().enumerate() {
        if *byte == b'\n' && index + 1 < bytes.len() {
            starts.push(index + 1);
        }
    }
    let total_lines = if bytes.is_empty() { 0 } else { starts.len() };
    crate::errors::require(
        request.offset <= total_lines || (total_lines == 0 && request.offset == 1),
        ErrorCode::InvalidOffset,
        format!(
            "offset {} 超过文件的 {} 行；请按 grep 的行号定位",
            request.offset, total_lines
        ),
    )?;
    let first = request.offset - 1;
    let start = starts.get(first).copied().unwrap_or(0);
    let wanted = first.saturating_add(request.limit).min(total_lines);
    let mut last = first;
    let mut end = start;
    while last < wanted {
        let line_end = starts.get(last + 1).copied().unwrap_or(bytes.len());
        if line_end - start > MAX_READ_BYTES {
            break;
        }
        last += 1;
        end = line_end;
    }
    crate::errors::require(
        total_lines == 0 || last > first,
        ErrorCode::LineTooLong,
        format!(
            "第 {} 行超过 50 KiB，未截成碎片，也未授予该行读取资格；请缩小到其他行或检查生成文件",
            request.offset
        ),
    )?;
    let (mut result, reference) = read_window(root, run_id, &request.path, bytes, start, end)?;
    result["unit"] = json!("lines");
    result["range"]["start_line"] = json!(request.offset);
    result["range"]["end_line"] = json!(last);
    result["total_lines"] = json!(total_lines);
    result["truncation"] = if last < wanted {
        json!("byte_limit")
    } else if last < total_lines {
        json!("line_limit")
    } else {
        Value::Null
    };
    result["next"] = if last < total_lines {
        json!({"path": request.path, "offset": last + 1, "limit": request.limit})
    } else {
        Value::Null
    };
    result["notice"] = json!(format!(
        "已返回第 {}–{} 行，共 {} 行。offset/limit 单位为行；next 仅供确实需要更多上下文时续读。找到目标后直接分析，无需逐页读完整文件。",
        request.offset, last, total_lines
    ));
    Ok((result, reference))
}

fn read_text_bytes(root: &Path, relative: &str) -> anyhow::Result<Vec<u8>> {
    let bytes = read_bytes(&resolve_path(root, relative)?)?;
    validate_text_bytes(&bytes)?;
    Ok(bytes)
}

fn check_binary(bytes: &[u8]) -> anyhow::Result<()> {
    crate::errors::require(
        !bytes.contains(&0),
        ErrorCode::BinaryFile,
        "不按文本读取二进制文件",
    )
}

pub(super) fn validate_text_bytes(bytes: &[u8]) -> anyhow::Result<()> {
    check_binary(bytes)?;
    std::str::from_utf8(bytes).map_err(|_| {
        crate::errors::error(
            ErrorCode::UnsupportedEncoding,
            "文件不是有效 UTF-8，未做有损转换",
        )
    })?;
    Ok(())
}

pub fn read_file_bytes(
    root: &Path,
    run_id: &RunId,
    request: &ByteReadRequest,
) -> anyhow::Result<(Value, ReadReference)> {
    crate::errors::require(
        (1..=MAX_PAGE_BYTES).contains(&request.limit),
        ErrorCode::InvalidLimit,
        "limit 应为 1..32768 bytes",
    )?;
    let bytes = read_text_bytes(root, &request.path)?;
    let text = std::str::from_utf8(&bytes)?;
    crate::errors::require(
        request.offset <= bytes.len() && text.is_char_boundary(request.offset),
        ErrorCode::InvalidOffset,
        "offset 必须是有效的 UTF-8 byte 边界，请使用上次返回的 next",
    )?;
    let mut end = (request.offset + request.limit).min(bytes.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    crate::errors::require(
        end > request.offset || end == bytes.len(),
        ErrorCode::InvalidLimit,
        "当前字符超过 limit，请将 limit 至少设为 4",
    )?;
    let (mut result, reference) =
        read_window(root, run_id, &request.path, &bytes, request.offset, end)?;
    result["unit"] = json!("utf8_bytes");
    result["next"] = if end < bytes.len() {
        json!({"path": request.path, "offset": end, "limit": request.limit})
    } else {
        Value::Null
    };
    Ok((result, reference))
}

fn read_window(
    root: &Path,
    run_id: &RunId,
    relative: &str,
    bytes: &[u8],
    start: usize,
    end: usize,
) -> anyhow::Result<(Value, ReadReference)> {
    let text = std::str::from_utf8(bytes)?;
    let start_line = bytes[..start].iter().filter(|byte| **byte == b'\n').count() + 1;
    let end_line = start_line
        + bytes[start..end]
            .iter()
            .filter(|byte| **byte == b'\n')
            .count();
    let reference = ReadReference {
        run_id: run_id.clone(),
        path: canonical_relative(root, relative)?,
        version: version(bytes),
        start_byte: start,
        end_byte: end,
        complete: start == 0 && end == bytes.len(),
        source: ReadSource::Read,
    };
    let result = json!({"path":relative,"content":&text[start..end],
        "range":{"start_byte":start,"end_byte":end,"start_line":start_line,"end_line":end_line,
            "starts_mid_line":start > 0 && bytes[start-1] != b'\n',
            "ends_mid_line":end < bytes.len() && end > 0 && bytes[end-1] != b'\n'},
        "file_bytes":bytes.len(),"complete":reference.complete,
        "instructions":instructions_for(root, relative)?});
    Ok((result, reference))
}

pub fn instructions_for(root: &Path, relative: &str) -> anyhow::Result<Value> {
    let path = resolve_path(root, relative)?;
    let directory = if path.is_dir() {
        path
    } else {
        path.parent().unwrap_or(root).to_owned()
    };
    let directory = directory.canonicalize()?;
    let mut ancestors = directory
        .ancestors()
        .take_while(|path| *path != root && path.starts_with(root))
        .collect::<Vec<_>>();
    ancestors.reverse();
    let mut instructions = Vec::new();
    for directory in ancestors {
        let path = directory
            .join("AGENTS.md")
            .strip_prefix(root)?
            .to_string_lossy()
            .replace('\\', "/");
        // An absent observation applies only to this checked ancestor.
        let content = read_instruction(root, &path)?;
        instructions.push(InstructionChange { path, content });
    }
    Ok(json!(instructions))
}

pub fn read_instruction(
    root: &Path,
    relative: &str,
) -> anyhow::Result<Option<std::sync::Arc<str>>> {
    let checked = resolve_path(root, relative)?;
    let metadata = match std::fs::symlink_metadata(&checked) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    crate::errors::require(
        !is_link(&checked, &metadata)?,
        ErrorCode::LinkRejected,
        "不通过链接或 junction 访问项目指令",
    )?;
    let bytes = read_bytes_with_metadata(&checked, &metadata)?;
    crate::errors::require(
        bytes.len() <= 64 * 1024,
        ErrorCode::InstructionsTooLarge,
        format!("{relative} 超过 64 KiB"),
    )?;
    Ok(Some(String::from_utf8(bytes)?.into()))
}

pub fn output_page(content: &str, request: &OutputRequest) -> anyhow::Result<Value> {
    crate::errors::require(
        (1..=MAX_PAGE_BYTES).contains(&request.limit),
        ErrorCode::InvalidLimit,
        "1..32768 bytes",
    )?;
    crate::errors::require(
        request.offset <= content.len() && content.is_char_boundary(request.offset),
        ErrorCode::InvalidOffset,
        "请使用返回的 next.offset（UTF-8 bytes）",
    )?;
    let mut end = (request.offset + request.limit).min(content.len());
    while !content.is_char_boundary(end) {
        end -= 1;
    }
    crate::errors::require(
        end > request.offset || end == content.len(),
        ErrorCode::InvalidLimit,
        "limit 至少设为 4",
    )?;
    Ok(
        json!({"output_id":request.output_id,"content":&content[request.offset..end],
        "offset":request.offset,"total_bytes":content.len(),"complete":end == content.len(),
        "notice":"历史正文不签发当前文件的读取授权。",
        "next":(end < content.len()).then(|| json!({"output_id":request.output_id,
            "offset":end,"limit":request.limit}))}),
    )
}

pub fn tool_schemas() -> Value {
    let page = json!({"offset":{"type":"integer","minimum":0},
        "limit":{"type":"integer","minimum":1,"maximum":32768}});
    let definitions = [
        (
            "run",
            "执行 PowerShell，留存输出和退出码。非交互模式不要启动常驻服务，长脚本建议定期打印进度。只有需要用户在终端输入时才用 interactive。",
            json!({"command":{"type":"string","description":"PowerShell 命令原文"},
                "cwd":{"type":"string","default":".","description":"项目内已有目录，优先使用相对路径"},
                "mode":{"type":"string","enum":["noninteractive","interactive"],"default":"noninteractive"}}),
            vec!["command"],
        ),
        (
            "glob",
            "查找文件和目录。pattern 相对于 path，返回项目相对路径。* 只匹配当前层，** 可递归。模式用 /，大小写精确。列某目录的子项时将该目录设为 path。截断时缩小范围。",
            json!({"path":{"type":"string","default":"."},
                "pattern":{"type":"string","default":"*","minLength":1,"maxLength":4096},
                "limit":{"type":"integer","default":100,"minimum":1,"maximum":200}}),
            vec![],
        ),
        (
            "read_file",
            "按行读取 UTF-8 原文，每次最多返回 50 KiB。可先 grep 定位，再读取目标附近。优先读足上下文，需要更多时用 next 续读。",
            json!({"path":{"type":"string"},
                "offset":{"type":"integer","minimum":1,"default":1,"description":"起始行号，与 grep.line 一致"},
                "limit":{"type":"integer","minimum":1,"maximum":2000,"default":2000,"description":"最多读取的行数"}}),
            vec!["path"],
        ),
        (
            "grep",
            "搜索文件正文。默认按正则匹配，regex=false 按字面匹配。ignore_case 忽略大小写，glob 过滤文件，context 附前后行。目录搜索默认遵守项目内 .gitignore。",
            json!({"path":{"type":"string"},"pattern":{"type":"string"},"regex":{"type":"boolean","default":search_regex_default()},
                "ignore_case":{"type":"boolean","default":false},
                "glob":{"type":"string","description":"*.rs 匹配任意深度的文件名；含 / 时相对于搜索目录"},
                "context":{"type":"integer","minimum":0,"maximum":MAX_SEARCH_CONTEXT,"default":0},
                "include_ignored":{"type":"boolean","default":false,"description":"搜索 .gitignore 忽略的文件"},
                "offset":page["offset"],"limit":{"type":"integer","minimum":1,"maximum":100}}),
            vec!["pattern"],
        ),
        (
            "read_output",
            "读取本会话已保存的工具结果。offset 和 limit 以 UTF-8 字节计，续读用 next。不会重跑工具或授予文件读取权限。",
            json!({"output_id":{"type":"string"},"offset":page["offset"],"limit":page["limit"]}),
            vec!["output_id"],
        ),
        (
            "write_file",
            "在已有父目录里创建新 UTF-8 文件。",
            json!({"path":{"type":"string"},"content":{"type":"string"}}),
            vec!["path", "content"],
        ),
        (
            "edit",
            "修改本轮已读或成功写入的文件。先收到 read_file 回执，首次读取和 edit 不能同批。content 完整覆盖与 replacements 二选一。完整覆盖须掌握整文件，局部替换限于已掌握范围。多项替换均匹配修改前的原文。old_string 优先精确匹配，空白兜底也须唯一。",
            json!({"path":{"type":"string"},
                "content":{"type":"string"},"replacements":{"type":"array","minItems":1,"maxItems":100,"items":{"type":"object",
                    "properties":{"old_string":{"type":"string"},"new_string":{"type":"string"}},
                    "required":["old_string","new_string"],"additionalProperties":false}}}),
            vec!["path"],
        ),
        (
            "delete_file",
            "删除已读的普通文件。服务端校验版本并备份。",
            json!({"path":{"type":"string"}}),
            vec!["path"],
        ),
    ];
    json!(
        definitions
            .into_iter()
            .map(|(name, description, properties, required)| json!({
        "type":"function","function":{"name":name,"description":description,
            "parameters":{"type":"object","properties":properties,"required":required,
                "additionalProperties":false}}}))
            .collect::<Vec<_>>()
    )
}
