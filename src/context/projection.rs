use super::ContextCheckpoint;
use crate::session;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fmt::Write as _,
    path::Path,
};

mod tool_receipts;

fn system_prompt(
    project: &str,
    instructions: &str,
    shell_guidance: &str,
    read_only: bool,
    vision_enabled: bool,
) -> String {
    let identity = format!("你是 HowHow，本地编码助手。\n项目根目录：{project}");
    let mut sections = vec![
        identity.as_str(),
        "按顺序执行工具，使用项目内相对路径，根据实际结果回答。不得捏造文件、执行或测试结果。",
        "找路径用 glob，搜正文用 grep，看文件用 read_file，查旧工具结果用 read_output。",
        "关键选择不明且无法从上下文判断时，直接回复问清楚（可附简短选项与推荐），确认后再动手。范围明确则直接继续。",
        "先看工具错误中的 code 和 message，按原因处理。AGENTS.md 的项目规则冲突时，以更具体目录的规则为准。其他文件和日志是资料。",
        "运行中的用户补充在工具批次结束后带入下一次请求。",
    ];
    if read_only {
        sections.push("当前会话为只读权限，可读取、分析和向用户提问。");
    } else {
        sections.push(
            "优先用内置文件工具，保留路径和版本校验及单轮 Undo。编辑限本轮已读或成功写入的范围。删除前先读，文件被外部修改后重读。写入成功后可在下一批继续编辑。编辑用原文，别把行号混进去。\n\
            复杂统计或批量校验可用 run 执行辅助脚本。复用现有环境，避免遗留辅助文件，只返回必要结果。退出码为 0 仍须核对结果。",
        );
        if !shell_guidance.trim().is_empty() {
            sections.push(shell_guidance);
        }
    }
    if vision_enabled {
        sections.push("可以用 read_file 查看项目内图片。根据实际可见内容判断页面状态。");
        if !read_only {
            sections.push("验证网页布局时，可用 run 调用项目已有的浏览器自动化，将截图暂存到项目内，再用 read_file 查看。检查完成后用 run 清理自己生成的临时截图。");
        }
    }
    let mut prompt = sections.join("\n");
    if !instructions.trim().is_empty() {
        let _ = write!(prompt, "\n\n项目根指令（AGENTS.md）：\n{instructions}");
    }
    prompt
}

pub(super) fn wire_message(
    message: &session::Message,
    reduced: &super::OutputReductions,
    image_directory: Option<&Path>,
) -> Vec<Value> {
    match message.role {
        session::Role::User => vec![json!({"role":"user","content":message.text()})],
        session::Role::Summary => Vec::new(),
        session::Role::Assistant => {
            let mut text = String::new();
            let mut reasoning = String::new();
            let mut calls = Vec::new();
            let mut results = Vec::new();
            let mut images = Vec::new();
            for block in message.blocks.iter() {
                match &block.content {
                    session::BlockContent::Text { text: body } => text.push_str(body),
                    session::BlockContent::Reasoning { text } => reasoning.push_str(text),
                    session::BlockContent::Tool {
                        call_id,
                        name,
                        arguments,
                        state,
                        result,
                        output_id,
                        metadata,
                        ..
                    } => {
                        if call_id.is_empty() || name.is_empty() {
                            continue;
                        }
                        let result = result.clone().unwrap_or_else(|| json!({"error":{
                            "code":"Interrupted","message":"此工具未执行完成，不得重放或推断成功。"}}));
                        let is_reduced = output_id
                            .as_ref()
                            .is_some_and(|id| reduced.reduced_output_ids.contains(id));
                        let omit_arguments =
                            is_reduced && large_write(name, state, &result, arguments);
                        let reduce_receipt = is_reduced && !omit_arguments;
                        let projected =
                            omit_arguments.then(|| omitted_write(name, &result).to_string());
                        let arguments = projected.as_ref().unwrap_or(arguments);
                        calls.push(json!({"id":call_id,"type":"function",
                            "function":{"name":name,"arguments":arguments}}));
                        let image = metadata.as_ref().and_then(|meta| meta.image.as_ref());
                        let result = if let Some(image) = image {
                            let mut result = result;
                            if is_reduced {
                                result["notice"] = json!(
                                    "这张历史图片已从上下文移出，需要重看时请调用 read_file。"
                                );
                            } else if let Some(directory) = image_directory {
                                match image.wire_part(directory) {
                                    Ok(part) => {
                                        images.push(json!({"type":"text","text":format!(
                                            "read_file 读取的项目图片 {}（工具回执 {}）：", result["path"], call_id
                                        )}));
                                        images.push(part);
                                    }
                                    Err(_) => {
                                        result["notice"] =
                                            json!("图片副本已不可用，需要重看时请调用 read_file。")
                                    }
                                }
                            } else {
                                result["notice"] = json!("当前连接以文本模式处理这张历史图片。");
                            }
                            result
                        } else if reduce_receipt {
                            let id = output_id.as_deref().unwrap_or("");
                            reduce_result(&result, id, state, reduced.stale_read_ids.contains(id))
                        } else {
                            result
                        };
                        results.push(json!({"role":"tool","tool_call_id":call_id,
                            "content":render_tool_content(name, state, result, reduce_receipt)}));
                    }
                }
            }
            let mut assistant = json!({"role":"assistant","content":text});
            if !reasoning.is_empty() {
                assistant["reasoning_content"] = json!(reasoning);
            }
            if !calls.is_empty() {
                assistant["tool_calls"] = json!(calls);
            }
            let mut messages = vec![assistant];
            messages.extend(results);
            if !images.is_empty() {
                messages.push(json!({"role":"user","content":images}));
            }
            messages
        }
    }
}

fn render_tool_content(
    name: &str,
    state: &session::ToolState,
    mut result: Value,
    is_reduced: bool,
) -> String {
    if !is_reduced
        && result["kind"] != "image"
        && let Some(content) = tool_receipts::render(name, state, &result)
    {
        return content;
    }
    if matches!(state, session::ToolState::Ok)
        && !is_reduced
        && result["error"].is_null()
        && result["kind"] != "image"
        && let Some(path) = result["path"].as_str()
    {
        if name == "read_file"
            && result["truncation"] == "large_file"
            && let (Some(body), Some(notice)) =
                (result["content"].as_str(), result["notice"].as_str())
        {
            return format!(
                "{path} · 第 1–{} 行 · {notice}\n\n{body}",
                result["range"]["end_line"]
            );
        }
        if name == "read_file"
            && let (Some(body), Some(first), Some(last), Some(total)) = (
                result["content"].as_str(),
                result["range"]["start_line"].as_u64(),
                result["range"]["end_line"].as_u64(),
                result["total_lines"].as_u64(),
            )
        {
            let mut text = if total == 0 {
                format!("{path} · 空文件")
            } else {
                format!("{path} · 第 {first}–{last} 行，共 {total} 行\n\n{body}")
            };
            if let (Some(offset), Some(limit)) = (
                result["next"]["offset"].as_u64(),
                result["next"]["limit"].as_u64(),
            ) {
                let reason = if result["truncation"] == "byte_limit" {
                    "（字节上限）"
                } else {
                    ""
                };
                text.push_str(&format!(
                    "\n\n[续读{reason}：同一路径，offset={offset}，limit={limit}]"
                ));
            }
            if let Some(notice) = result["read_notice"].as_str() {
                text.push_str(&format!("\n\n[提示：{notice}]"));
            }
            return text;
        }

        let receipt = match (name, result["status"].as_str()) {
            ("write_file", Some("created")) => Some(format!("已创建 {path}")),
            ("delete_file", Some("deleted")) => Some(format!("已删除 {path}")),
            ("edit", Some("unchanged")) => Some(format!(
                "{path} 无变化。应用本次编辑后的内容与当前文件相同，未写入。"
            )),
            ("edit", Some("modified")) => result["matches"].as_array().map(|matches| {
                if matches.len() == 1 && matches[0]["kind"] == "full_content" {
                    format!("已覆盖 {path} 全文")
                } else {
                    let mut receipt = format!("已编辑 {path}（{} 处替换）", matches.len());
                    let lines = matches
                        .iter()
                        .filter_map(|item| {
                            let start = item["start_line"].as_u64()?;
                            let end = item["end_line"].as_u64()?;
                            Some(if start == end {
                                start.to_string()
                            } else {
                                format!("{start}–{end}")
                            })
                        })
                        .take(8)
                        .collect::<Vec<_>>();
                    if !lines.is_empty() {
                        let _ = write!(
                            receipt,
                            "，原文第 {} 行{}",
                            lines.join("、"),
                            if matches.len() > 8 { "等" } else { "" }
                        );
                    }
                    receipt
                }
            }),
            _ => None,
        };
        if let Some(mut text) = receipt {
            if let Some(notice) = result["notice"].as_str() {
                text.push_str(&format!("\n[提示：{notice}]"));
            }
            return text;
        }
    }
    prune_tool_result(name, &mut result);
    result.to_string()
}

fn prune_tool_result(name: &str, result: &mut Value) {
    let Some(body) = result.as_object_mut() else {
        return;
    };
    if body.get("error").is_some_and(|error| !error.is_null()) {
        return;
    }
    let complete = body.get("complete").and_then(Value::as_bool) == Some(true);
    match name {
        "read_file" => {
            body.remove("read_scope");
            for key in ["next", "truncation"] {
                if body.get(key).is_some_and(Value::is_null) {
                    body.remove(key);
                }
            }
            if body.contains_key("content") && !body.contains_key("next") {
                body.remove("notice");
            }
        }
        "glob" if complete && body.contains_key("entries") => {
            for key in [
                "notice",
                "truncation",
                "excluded_directories",
                "next_action",
            ] {
                body.remove(key);
            }
        }
        _ => {}
    }
}

fn reduce_result(
    result: &Value,
    output_id: &str,
    state: &session::ToolState,
    stale: bool,
) -> Value {
    if stale {
        return json!({"reduced":true,"output_id":output_id,"tool_state":state,"path":result["path"],
            "notice":"该路径后续已变更，旧版本正文已省略。如需当前内容，请重新调用 read_file。"});
    }
    let body = serde_json::to_string(result).unwrap_or_default();
    let mut reduced = json!({"reduced":true,"output_id":output_id,"tool_state":state,
        "original_bytes":body.len(),
        "read_output":{"output_id":output_id,"offset":0,"limit":16384},
        "notice":"需要原结果时调用 read_output，无需重新执行原工具。"});
    for key in [
        "error",
        "path",
        "status",
        "exit_code",
        "unit",
        "range",
        "next",
        "total_lines",
        "read_notice",
        "complete",
    ] {
        if let Some(value) = result.get(key).filter(|value| !value.is_null()) {
            reduced[key] = value.clone();
        }
    }
    reduced
}

fn recovery_note(owner: &session::Session, message: &session::Message) -> Option<String> {
    use crate::approval::{CommandOutcome, CommandState};
    use session::{RunOutcome, RunState};
    if message.delivery.is_some() {
        return None;
    }
    let text = message.text();
    let task = text.trim_start();
    if !task.starts_with("继续")
        && !task.starts_with("接着")
        && !matches!(
            task.split(|c: char| !c.is_alphanumeric() && c != '_')
                .next()?
                .to_ascii_lowercase()
                .as_str(),
            "continue" | "resume"
        )
    {
        return None;
    }
    let prior = owner
        .runs
        .windows(2)
        .find(|pair| pair[1].id == message.run_id)?
        .first()?;
    let cause = match prior.state {
        RunState::Finished {
            outcome: RunOutcome::Failed,
        } => "失败",
        RunState::Finished {
            outcome: RunOutcome::Cancelled,
        } => "取消",
        RunState::Finished {
            outcome: RunOutcome::Interrupted,
        } => "中断",
        _ => return None,
    };
    let mut note = format!("上轮{cause}，本轮修改前请重新 read_file，不要自动重放命令。");
    if let Some(line) = prior
        .error
        .as_deref()
        .and_then(|s| s.lines().find(|line| !line.trim().is_empty()))
    {
        let _ = write!(
            note,
            "\n停止原因 {}",
            line.chars().take(160).collect::<String>()
        );
    }
    if prior.undo.is_some() {
        note.push_str("\n上轮执行过撤回，请重新核对工作区。");
    } else if !prior.files.is_empty() {
        let paths = prior
            .files
            .iter()
            .take(6)
            .map(|f| f.path.as_str())
            .collect::<Vec<_>>();
        let _ = write!(
            note,
            "\n涉及 {} 个文件（需复核） {}",
            prior.files.len(),
            paths.join("、")
        );
    }
    let mut seen = HashSet::new();
    for cmd in owner
        .commands
        .iter()
        .rev()
        .filter(|cmd| cmd.run_id == prior.id)
    {
        let CommandState::Finished { outcome } = &cmd.state else {
            continue;
        };
        if !matches!(
            outcome,
            CommandOutcome::Exited { .. } | CommandOutcome::TimedOut
        ) || !seen.insert((&cmd.binding.cwd, &cmd.binding.command, cmd.binding.mode))
        {
            continue;
        }
        let reason = match outcome {
            CommandOutcome::TimedOut => "超时".to_owned(),
            CommandOutcome::Exited { code: Some(code) } if *code != 0 => format!("退出码 {code}"),
            _ => continue,
        };
        let command = cmd.binding.command.chars().take(100).collect::<String>();
        let _ = write!(note, "\n上轮最近失败命令（{reason}） {command}");
        if cmd.output.saved_bytes > 0 {
            let _ = write!(
                note,
                "\n日志 read_output {}",
                json!({"output_id":cmd.output_id})
            );
        }
        break;
    }
    Some(note)
}

fn wire_context_message(
    owner: &session::Session,
    message: &session::Message,
    reduced: &super::OutputReductions,
    image_directory: Option<&Path>,
) -> Vec<Value> {
    if message.role == session::Role::User {
        let mut user = crate::attachments::wire_user(owner, message, image_directory);
        if let Some(note) = recovery_note(owner, message) {
            let extra = format!("\n\n[HowHow 恢复记录]\n{note}");
            match &mut user["content"] {
                Value::String(text) => text.push_str(&extra),
                Value::Array(parts) => parts.push(json!({"type":"text","text":extra})),
                _ => {}
            }
        }
        vec![user]
    } else {
        wire_message(message, reduced, image_directory)
    }
}

fn instruction_message<'a>(
    changes: impl IntoIterator<Item = &'a crate::files::InstructionChange>,
    include_removals: bool,
) -> Option<Value> {
    let latest: BTreeMap<_, _> = changes
        .into_iter()
        .map(|change| {
            let path = change.path.as_str();
            ((path.matches('/').count(), path), change.content.as_deref())
        })
        .collect();
    let mut text = String::new();
    for ((_, path), content) in latest {
        if let Some(content) = content {
            let _ = write!(
                text,
                "\n\n{path}（仅作用于对应目录，以此版本为准）：\n{content}"
            );
        } else if include_removals {
            let _ = write!(text, "\n\n{path} 已移除，撤销此路径此前的指令。");
        }
    }
    (!text.is_empty()).then(|| json!({"role":"user","content":format!("目录项目指令{text}")}))
}

pub(crate) fn current_instruction_message(session: &session::Session) -> Option<Value> {
    instruction_message(
        session
            .messages
            .iter()
            .filter(|message| message.included())
            .flat_map(|message| session.instruction_changes(message)),
        false,
    )
}

pub(crate) fn omitted_instruction_message(spans: &[ClosedSpan<'_>]) -> Option<Value> {
    instruction_message(
        spans
            .iter()
            .flat_map(|span| span.instructions.iter().copied()),
        false,
    )
}

pub fn build_messages(
    session: &session::Session,
    run_id: &session::RunId,
    instructions: &str,
    shell_guidance: &str,
    include_pending: bool,
    image_directory: Option<&Path>,
) -> Vec<Value> {
    project_messages(
        session,
        run_id,
        instructions,
        shell_guidance,
        include_pending,
        image_directory,
    )
    .messages
}

pub struct MessageProjection {
    pub messages: Vec<Value>,
    pub latest_user: Option<(session::MessageId, usize)>,
}

pub fn project_messages(
    session: &session::Session,
    run_id: &session::RunId,
    instructions: &str,
    shell_guidance: &str,
    include_pending: bool,
    image_directory: Option<&Path>,
) -> MessageProjection {
    let read_only =
        crate::provider::ToolSet::for_session(session) == crate::provider::ToolSet::ReadOnly;
    let mut messages = vec![json!({"role":"system", "content":system_prompt(
        &session.project.display().to_string(), instructions, shell_guidance, read_only, image_directory.is_some())})];
    let mut latest_user = None;
    let checkpoints = CheckpointIndex::new(session);
    for message in &session.messages {
        let pending = message.run_id == *run_id
            && matches!(message.delivery, Some(session::SteeringState::Pending));
        if !message.included() && !(include_pending && pending) {
            continue;
        }
        if let Some(checkpoint) = checkpoints.sources.get(&message.id) {
            if checkpoint.source_ids.first() == Some(&message.id)
                && let Some((_, summary)) = checkpoints.messages.get(&checkpoint.summary_id)
            {
                messages.extend(wire_checkpoint(
                    summary,
                    checkpoint,
                    &checkpoints,
                    checkpoint_instructions(session, checkpoint, &checkpoints),
                ));
            }
            continue;
        }
        if message.role == session::Role::User {
            latest_user = Some((message.id.clone(), messages.len()));
        }
        messages.extend(wire_context_message(
            session,
            message,
            &session.projection.reductions,
            image_directory,
        ));
        messages.extend(instruction_message(
            session.instruction_changes(message),
            true,
        ));
    }
    MessageProjection {
        messages,
        latest_user,
    }
}

fn checkpoint_instructions<'a>(
    session: &'a session::Session,
    checkpoint: &ContextCheckpoint,
    index: &CheckpointIndex<'a>,
) -> Vec<&'a crate::files::InstructionChange> {
    checkpoint
        .source_ids
        .iter()
        .filter_map(|id| index.messages.get(id).map(|(_, message)| *message))
        .filter(|message| message.included())
        .flat_map(|message| session.instruction_changes(message))
        .collect()
}

fn wire_checkpoint<'a>(
    message: &session::Message,
    checkpoint: &ContextCheckpoint,
    index: &CheckpointIndex<'_>,
    instructions: impl IntoIterator<Item = &'a crate::files::InstructionChange>,
) -> Vec<Value> {
    let mut content = format!("Current project state:\n{}", message.text());
    content.push_str(&file_ledger(checkpoint, index));
    let mut wire = vec![json!({"role":"assistant", "content":content})];
    wire.extend(instruction_message(instructions, true));
    wire
}

#[derive(Default)]
struct CheckpointIndex<'a> {
    sources: HashMap<&'a session::MessageId, &'a ContextCheckpoint>,
    messages: HashMap<&'a session::MessageId, (usize, &'a session::Message)>,
    restored: HashSet<(&'a session::RunId, &'a str)>,
    inherited_through: Option<usize>,
}

impl<'a> CheckpointIndex<'a> {
    fn new(session: &'a session::Session) -> Self {
        if session.projection.checkpoints.is_empty() {
            return Self::default();
        }
        let messages: HashMap<_, _> = session
            .messages
            .iter()
            .enumerate()
            .map(|(position, message)| (&message.id, (position, message)))
            .collect();
        let sources = session
            .projection
            .checkpoints
            .iter()
            .filter(|checkpoint| {
                messages
                    .get(&checkpoint.summary_id)
                    .is_some_and(|(_, message)| message.role == session::Role::Summary)
            })
            .flat_map(|checkpoint| checkpoint.source_ids.iter().map(move |id| (id, checkpoint)))
            .collect();
        let restored = session
            .runs
            .iter()
            .filter_map(|run| run.undo.as_ref().map(|undo| (&run.id, undo)))
            .flat_map(|(run, undo)| undo.restored.iter().map(move |path| (run, path.as_str())))
            .collect();
        let inherited_through = session
            .experience
            .origin
            .as_ref()
            .and_then(|origin| origin.inherited_through.as_ref())
            .and_then(|id| messages.get(id))
            .map(|(position, _)| *position);
        Self {
            sources,
            messages,
            restored,
            inherited_through,
        }
    }
}

#[derive(Clone, Copy)]
struct FileOperation {
    action: &'static str,
    undone: bool,
    inherited: bool,
}

fn file_ledger(checkpoint: &ContextCheckpoint, index: &CheckpointIndex<'_>) -> String {
    const HEADER: &str =
        "\n\n已压缩历史中的文件操作（历史工具回执，确认当前状态或编辑前请重新读取）：";
    const MAX_PATHS: usize = 16;
    const MAX_BYTES: usize = 1024;

    let mut changes = HashMap::new();
    let mut recent_paths = Vec::new();
    for (position, message) in checkpoint
        .source_ids
        .iter()
        .rev()
        .filter_map(|id| index.messages.get(id))
    {
        let inherited = index.inherited_through.is_some_and(|end| *position <= end);
        for block in message.blocks.iter().rev() {
            let session::BlockContent::Tool {
                name,
                state: session::ToolState::Ok,
                result: Some(result),
                ..
            } = &block.content
            else {
                continue;
            };
            let action = match (name.as_str(), result["status"].as_str()) {
                ("write_file", Some("created")) => "创建",
                ("edit", Some("modified")) => "修改",
                ("delete_file", Some("deleted")) => "删除",
                _ => continue,
            };
            let Some(path) = result["path"].as_str().filter(|path| !path.is_empty()) else {
                continue;
            };
            let operation = FileOperation {
                action,
                undone: index.restored.contains(&(&message.run_id, path)),
                inherited,
            };
            let (latest, earlier) = changes.entry(path).or_insert_with(|| {
                recent_paths.push(path);
                (operation, None)
            });
            if latest.undone && !operation.undone && earlier.is_none() {
                *earlier = Some(operation);
            }
        }
    }
    if recent_paths.is_empty() {
        return String::new();
    }

    let total = recent_paths.len();
    let mut rows = Vec::new();
    let mut bytes = HEADER.len();
    for path in recent_paths {
        if rows.len() == MAX_PATHS {
            break;
        }
        let (latest, earlier) = changes[path];
        let status = match (latest.undone, earlier) {
            (false, _) if latest.inherited => format!("曾{}（继承回执）", latest.action),
            (false, _) => latest.action.into(),
            (true, Some(operation)) if operation.inherited => {
                format!("曾{}（继承回执，较晚操作已撤回）", operation.action)
            }
            (true, Some(operation)) => format!("曾{}（较晚操作已撤回）", operation.action),
            (true, None) => format!("{}已撤回", latest.action),
        };
        let row = format!("\n{path}：{status}");
        let remaining = total - rows.len() - 1;
        let reserve = if remaining == 0 {
            0
        } else {
            format!("\n其余 {remaining} 项省略").len()
        };
        if bytes + row.len() + reserve <= MAX_BYTES {
            bytes += row.len();
            rows.push((path, row));
        }
    }
    rows.sort_unstable_by_key(|(path, _)| *path);
    let mut ledger = HEADER.to_owned();
    let omitted = total - rows.len();
    for (_, row) in rows {
        ledger.push_str(&row);
    }
    if omitted > 0 {
        ledger.push_str(&format!("\n其余 {omitted} 项省略"));
    }
    ledger
}

fn omitted_write(name: &str, result: &Value) -> Value {
    if name == "edit"
        && result["matches"]
            .as_array()
            .is_some_and(|items| items.iter().any(|m| m["kind"] != "full_content"))
    {
        json!({"path":result["path"],"replacements":[{"old_string":"[历史原文已省略，勿重放]","new_string":"[历史替换已省略，勿重放]"}]})
    } else {
        json!({"path":result["path"],"content":"[历史写入参数已省略，勿重放]"})
    }
}

fn large_write(name: &str, state: &session::ToolState, result: &Value, arguments: &str) -> bool {
    matches!(state, session::ToolState::Ok)
        && matches!(
            (name, result["status"].as_str()),
            ("edit", Some("modified")) | ("write_file", Some("created"))
        )
        && result["path"].is_string()
        && arguments.len() >= 4096
}

fn smaller_receipt(
    name: &str,
    state: &session::ToolState,
    result: &Value,
    id: &str,
    stale: bool,
) -> bool {
    let size = render_tool_content(name, state, result.clone(), false)
        .chars()
        .count();
    if !stale && size < 2400 {
        return false;
    }
    let reduced = reduce_result(result, id, state, stale);
    render_tool_content(name, state, reduced, true)
        .chars()
        .count()
        < size
}

pub fn reduce_old_outputs(
    session: &mut session::Session,
    minimum: usize,
    image_directory: Option<&Path>,
) -> bool {
    // Looking for candidates only needs the persisted receipts.
    let spans = closed_spans(session, None);
    let latest_tool = spans.iter().rposition(|span| span.has_tools);
    let mut outputs = Vec::new();
    // Walk backwards so a successful later mutation supersedes only earlier reads.
    let mut changed = HashSet::new();
    let mut stale_reads = Vec::new();
    let mut newly_stale = 0;
    for (index, span) in spans.iter().enumerate().rev() {
        if span.checkpoint.is_some() {
            continue;
        }
        for block in span.message.blocks.iter().rev() {
            let session::BlockContent::Tool {
                output_id: Some(id),
                result: Some(result),
                name,
                state,
                metadata,
                arguments,
                ..
            } = &block.content
            else {
                continue;
            };
            if !matches!(state, session::ToolState::Ok | session::ToolState::Error) {
                continue;
            }
            let path = result["path"].as_str().map(|s| {
                let path = s
                    .split(['/', '\\'])
                    .filter(|part| !matches!(*part, "" | "."))
                    .collect::<Vec<_>>()
                    .join("/");
                if cfg!(windows) {
                    path.to_lowercase()
                } else {
                    path
                }
            });
            if *state == session::ToolState::Ok
                && matches!(
                    result["status"].as_str(),
                    Some("modified" | "created" | "deleted")
                )
                && let Some(path) = &path
            {
                changed.insert(path.clone());
            }
            if Some(index) == latest_tool || index >= spans.len().saturating_sub(2) {
                continue;
            }
            let stale = name == "read_file"
                && *state == session::ToolState::Ok
                && result["kind"] != "image"
                && path.is_some_and(|p| changed.contains(&p));
            let existing = &session.projection.reductions;
            if existing.reduced_output_ids.contains(id) {
                if stale && !existing.stale_read_ids.contains(id) {
                    stale_reads.push(id.clone());
                    newly_stale += 1;
                }
                continue;
            }
            let image = image_directory.is_some()
                && metadata.as_ref().is_some_and(|meta| meta.image.is_some());
            if image
                || large_write(name, state, result, arguments)
                || smaller_receipt(name, state, result, id, stale)
            {
                outputs.push(id.clone());
                if stale {
                    stale_reads.push(id.clone());
                }
            }
        }
    }
    if outputs.len() + newly_stale < minimum {
        return false;
    }
    session
        .projection
        .reductions
        .stale_read_ids
        .extend(stale_reads);
    session
        .projection
        .reductions
        .reduced_output_ids
        .extend(outputs.into_iter().rev());
    true
}
#[derive(Clone)]
pub struct ClosedSpan<'a> {
    pub(crate) message: &'a session::Message,
    pub(super) checkpoint: Option<&'a ContextCheckpoint>,
    pub wire: Vec<Value>,
    pub(super) has_tools: bool,
    pub(super) instructions: Vec<&'a crate::files::InstructionChange>,
}

impl ClosedSpan<'_> {
    pub(super) fn summary_wire(&self) -> &[Value] {
        // Snapshots are replayed from their source messages, outside summary text.
        &self.wire[..self.wire.len() - usize::from(!self.instructions.is_empty())]
    }
}

pub fn closed_spans<'a>(
    session: &'a session::Session,
    image_directory: Option<&Path>,
) -> Vec<ClosedSpan<'a>> {
    let checkpoints = CheckpointIndex::new(session);
    session
        .messages
        .iter()
        .filter_map(|message| {
            if message.role == session::Role::Summary || !message.included() {
                return None;
            }
            if let Some(checkpoint) = checkpoints.sources.get(&message.id) {
                if checkpoint.source_ids.first() != Some(&message.id) {
                    return None;
                }
                let (_, summary) = checkpoints.messages.get(&checkpoint.summary_id)?;
                let instructions = checkpoint_instructions(session, checkpoint, &checkpoints);
                return Some(ClosedSpan {
                    message: summary,
                    checkpoint: Some(checkpoint),
                    wire: wire_checkpoint(
                        summary,
                        checkpoint,
                        &checkpoints,
                        instructions.iter().copied(),
                    ),
                    has_tools: false,
                    instructions,
                });
            }
            let mut has_tools = false;
            for block in message.blocks.iter() {
                if let session::BlockContent::Tool {
                    call_id,
                    state,
                    result,
                    ..
                } = &block.content
                {
                    if call_id.is_empty()
                        || matches!(
                            state,
                            session::ToolState::Preparing | session::ToolState::Running
                        )
                        || result.is_none()
                    {
                        return None;
                    }
                    has_tools = true;
                }
            }
            let instructions: Vec<_> = session.instruction_changes(message).collect();
            let mut wire = wire_context_message(
                session,
                message,
                &session.projection.reductions,
                image_directory,
            );
            wire.extend(instruction_message(instructions.iter().copied(), true));
            Some(ClosedSpan {
                message,
                checkpoint: None,
                wire,
                has_tools,
                instructions,
            })
        })
        .collect()
}
