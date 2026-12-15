//! Bounded file tools, read authority, version checks, and durable-before-write ordering.
use crate::errors::ErrorCode;

use crate::session::RunId;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::io::Write;
use std::{
    collections::BTreeSet,
    io::Read,
    path::{Component, Path, PathBuf},
    time::{Duration, Instant},
};

const MAX_FILE_BYTES: usize = 8 * 1024 * 1024;
const MAX_PAGE_BYTES: usize = 32 * 1024;
const MAX_READ_LINES: usize = 2000;
const MAX_SEARCH_CONTEXT: usize = 20;
const MAX_READ_BYTES: usize = 50 * 1024;

const EXCLUDED_DIRECTORIES: &[&str] = &[".git", "target", "node_modules", ".venv", "__pycache__"];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct FileVersion(pub String);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReadSource {
    #[default]
    Read,
    Write,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ReadReference {
    pub run_id: RunId,
    pub path: String,
    pub version: FileVersion,
    pub start_byte: usize,
    pub end_byte: usize,
    pub complete: bool,
    #[serde(default)]
    pub source: ReadSource,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GlobRequest {
    #[serde(default = "dot")]
    pub path: String,
    #[serde(default = "glob_pattern")]
    pub pattern: String,
    #[serde(default = "glob_limit")]
    pub limit: usize,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReadRequest {
    pub path: String,
    #[serde(default = "first_line")]
    pub offset: usize,
    #[serde(default = "read_lines")]
    pub limit: usize,
}

/// Byte pagination belongs to document previews and saved outputs, never model file reads.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ByteReadRequest {
    pub path: String,
    #[serde(default)]
    pub offset: usize,
    #[serde(default = "page_limit")]
    pub limit: usize,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SearchRequest {
    #[serde(default = "dot")]
    pub path: String,
    pub pattern: String,
    #[serde(default = "search_regex_default")]
    pub regex: bool,
    #[serde(default)]
    pub ignore_case: bool,
    #[serde(default)]
    pub glob: Option<String>,
    #[serde(default)]
    pub context: usize,
    #[serde(default)]
    pub include_ignored: bool,
    #[serde(default)]
    pub offset: usize,
    #[serde(default = "search_limit")]
    pub limit: usize,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OutputRequest {
    pub output_id: String,
    #[serde(default)]
    pub offset: usize,
    #[serde(default = "page_limit")]
    pub limit: usize,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WriteRequest {
    pub path: String,
    pub content: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EditRequest {
    pub path: String,
    #[serde(default)]
    pub content: Option<String>,
    #[serde(default)]
    pub replacements: Option<Vec<crate::edit::Replacement>>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeleteRequest {
    pub path: String,
}

#[derive(Debug)]
pub enum MutationRequest {
    Create(WriteRequest),
    Edit(EditRequest),
    Delete(DeleteRequest),
}

impl MutationRequest {
    fn path(&self) -> &str {
        match self {
            Self::Create(request) => &request.path,
            Self::Edit(request) => &request.path,
            Self::Delete(request) => &request.path,
        }
    }
}

fn dot() -> String {
    ".".into()
}
fn glob_pattern() -> String {
    "*".into()
}
fn glob_limit() -> usize {
    100
}
fn page_limit() -> usize {
    16 * 1024
}
fn first_line() -> usize {
    1
}
fn read_lines() -> usize {
    MAX_READ_LINES
}
fn search_limit() -> usize {
    50
}

fn search_regex_default() -> bool {
    true
}

#[derive(Debug)]
pub enum ToolRequest {
    Glob(GlobRequest),
    ReadFile(ReadRequest),
    Search(SearchRequest),
    ReadOutput(OutputRequest),
    Mutation(MutationRequest),
    Run(crate::shell::RunRequest),
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ArgumentRepair {
    FilePathAlias,
    DecimalInteger { field: String },
    EditsAlias,
    ReplacementAliases,
    SingleReplacement,
    JsonReplacementArray,
}

pub fn decode_tool_args(
    name: &str,
    arguments: &str,
) -> anyhow::Result<(ToolRequest, Vec<ArgumentRepair>)> {
    let mut value: Value = serde_json::from_str(arguments)?;
    let map = value
        .as_object_mut()
        .ok_or_else(|| anyhow::anyhow!("参数必须为 JSON 对象"))?;
    let mut repairs = Vec::new();
    crate::errors::require(
        name != "run" || !map.contains_key("timeout_seconds"),
        ErrorCode::InvalidCommand,
        "run 不支持 timeout_seconds，请移除此参数。长任务请定期输出进度。",
    )?;
    if let Some(path) = map.remove("filePath") {
        crate::errors::require(
            !map.contains_key("path"),
            ErrorCode::ArgumentConflict,
            "path/filePath 不能同时提供",
        )?;
        map.insert("path".into(), path);
        repairs.push(ArgumentRepair::FilePathAlias);
    }
    for key in ["offset", "limit"]
        .into_iter()
        .chain((name == "grep").then_some("context"))
    {
        if let Some(Value::String(text)) = map.get(key) {
            crate::errors::require(
                !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit()),
                ErrorCode::InvalidInteger,
                format!("{key} 必须为非负 ASCII 十进制整数"),
            )?;
            let integer: u64 = text.parse()?;
            map.insert(key.into(), json!(integer));
            repairs.push(ArgumentRepair::DecimalInteger { field: key.into() });
        }
    }
    if name == "edit" && (map.contains_key("old_string") || map.contains_key("new_string")) {
        crate::errors::require(
            !["content", "replacements", "edits"]
                .iter()
                .any(|key| map.contains_key(*key)),
            ErrorCode::ArgumentConflict,
            "顶层 old_string/new_string 不能与 content、replacements 或 edits 同时提供",
        )?;
        let (old, new) = (map.remove("old_string"), map.remove("new_string"));
        let (Some(Value::String(old)), Some(Value::String(new))) = (old, new) else {
            return Err(crate::errors::error(
                ErrorCode::InvalidReplacement,
                "顶层 old_string 和 new_string 必须同时提供，且均为字符串",
            ));
        };
        map.insert(
            "replacements".into(),
            json!([{"old_string":old,"new_string":new}]),
        );
        repairs.push(ArgumentRepair::SingleReplacement);
    }
    if let Some(edits) = map.remove("edits") {
        crate::errors::require(
            !map.contains_key("replacements"),
            ErrorCode::ArgumentConflict,
            "edits/replacements 不能同时提供",
        )?;
        map.insert("replacements".into(), edits);
        repairs.push(ArgumentRepair::EditsAlias);
    }
    if let Some(replacements) = map.get_mut("replacements") {
        if let Some(text) = replacements.as_str() {
            let parsed: Value = serde_json::from_str(text)?;
            crate::errors::require(
                parsed.is_array(),
                ErrorCode::InvalidReplacements,
                "JSON 字符串必须是数组，只解码一次",
            )?;
            *replacements = parsed;
            repairs.push(ArgumentRepair::JsonReplacementArray);
        } else if replacements.is_object() {
            *replacements = serde_json::json!([replacements.clone()]);
            repairs.push(ArgumentRepair::SingleReplacement);
        }
        if let Some(items) = replacements.as_array_mut() {
            for item in items {
                let item = item.as_object_mut().ok_or_else(|| {
                    crate::errors::error(ErrorCode::InvalidReplacement, "每项必须为对象")
                })?;
                for (alias, official) in [("oldText", "old_string"), ("newText", "new_string")] {
                    if let Some(value) = item.remove(alias) {
                        crate::errors::require(
                            !item.contains_key(official),
                            ErrorCode::ArgumentConflict,
                            format!("{alias}/{official} 不能同时提供"),
                        )?;
                        item.insert(official.into(), value);
                        repairs.push(ArgumentRepair::ReplacementAliases);
                    }
                }
            }
        }
    }
    let request = match name {
        "run" => ToolRequest::Run(serde_json::from_value(value)?),
        "glob" => ToolRequest::Glob(serde_json::from_value(value)?),
        "read_file" => ToolRequest::ReadFile(serde_json::from_value(value)?),
        "grep" => ToolRequest::Search(serde_json::from_value(value)?),
        "read_output" => ToolRequest::ReadOutput(serde_json::from_value(value)?),
        "write_file" => {
            ToolRequest::Mutation(MutationRequest::Create(serde_json::from_value(value)?))
        }
        "edit" => ToolRequest::Mutation(MutationRequest::Edit(serde_json::from_value(value)?)),
        "delete_file" => {
            ToolRequest::Mutation(MutationRequest::Delete(serde_json::from_value(value)?))
        }
        _ => {
            return Err(crate::errors::error(
                ErrorCode::UnknownTool,
                "工具名称不受支持",
            ));
        }
    };
    Ok((request, repairs))
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstructionChange {
    pub path: String,
    /// None means this exact, checked path was absent.
    pub content: Option<std::sync::Arc<str>>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ToolMetadata {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub change: Option<crate::run_backup::FileDiff>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command_id: Option<crate::approval::CommandId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shell: Option<crate::shell::ShellSpec>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub instruction_paths: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub instruction_changes: Vec<InstructionChange>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image: Option<crate::image_resize::ModelImage>,
}

impl ToolMetadata {
    pub fn is_empty(&self) -> bool {
        self.change.is_none()
            && self.command_id.is_none()
            && self.shell.is_none()
            && self.instruction_paths.is_empty()
            && self.instruction_changes.is_empty()
            && self.image.is_none()
    }

    fn take_instructions(
        &mut self,
        result: &mut serde_json::Map<String, Value>,
    ) -> anyhow::Result<()> {
        if let Some(rows) = result.remove("instructions") {
            self.instruction_changes = serde_json::from_value(rows)?;
            self.instruction_paths.extend(
                self.instruction_changes
                    .iter()
                    .filter(|observation| observation.content.is_some())
                    .map(|observation| observation.path.clone()),
            );
        }
        Ok(())
    }
}

pub struct ToolExecution {
    pub result: Value,
    pub references: Vec<ReadReference>,
    pub metadata: ToolMetadata,
}

impl ToolExecution {
    pub fn new(result: Value) -> Self {
        Self {
            result,
            references: Vec::new(),
            metadata: ToolMetadata::default(),
        }
    }
}

pub fn execute(
    root: &Path,
    run_id: &RunId,
    request: ToolRequest,
    image_directory: Option<&Path>,
    data_dir: Option<&ProtectedDataDir>,
) -> anyhow::Result<ToolExecution> {
    let (mut result, reference) = match request {
        ToolRequest::Glob(request) => (glob_paths(root, &request, data_dir)?, None),
        ToolRequest::ReadFile(request) => {
            let (path, meta) = path_diagnostic::model_read_target(root, &request.path, data_dir)?;
            if meta.is_file() && meta.len() > MAX_FILE_BYTES as u64 {
                (
                    tools::preview_large_file(root, &path, &request, meta.len())?,
                    None,
                )
            } else {
                let bytes = sandbox::read_bytes_with_metadata(&path, &meta)?;
                if let Some(format) = crate::image_resize::supported_format(&bytes) {
                    let directory = image_directory.ok_or_else(|| {
                        crate::errors::error(ErrorCode::UnsupportedImage, "当前模型未启用视觉能力")
                    })?;
                    let image = crate::image_resize::prepare(&bytes, format)?;
                    let mut execution = ToolExecution::new(json!({
                        "kind":"image", "path":request.path, "mime":image.mime(),
                        "width":image.width, "height":image.height,
                        "original_width":image.original_width, "original_height":image.original_height,
                    }));
                    execution.metadata.image = Some(image.save(directory)?);
                    // Image reads do not discover directory instructions.
                    return Ok(execution);
                }
                let (result, reference) =
                    tools::read_lines_from_bytes(root, run_id, &request, &bytes)?;
                (result, Some(reference))
            }
        }
        ToolRequest::Search(request) => (search_files(root, &request, data_dir)?, None),
        ToolRequest::ReadOutput(_) => {
            return Err(crate::errors::error(
                ErrorCode::ReadOutput,
                "由会话所有者读取已有结果",
            ));
        }
        ToolRequest::Mutation(_) => {
            return Err(crate::errors::error(
                ErrorCode::FileMutation,
                "必须经过持久备份后再写入",
            ));
        }
        ToolRequest::Run(_) => {
            return Err(crate::errors::error(
                ErrorCode::CommandApproval,
                "命令必须经过审批拥有者",
            ));
        }
    };
    let mut metadata = ToolMetadata::default();
    if let Some(object) = result.as_object_mut() {
        metadata.take_instructions(object)?;
    }
    Ok(ToolExecution {
        result,
        references: reference.into_iter().collect(),
        metadata,
    })
}

pub fn error_result(error: &anyhow::Error) -> Value {
    present_error(error).1
}

pub fn present_error(error: &anyhow::Error) -> (crate::errors::ErrorKind, Value) {
    let (code, body) = if let Some(problem) = error.downcast_ref::<crate::errors::OperatorError>() {
        (problem.code, json!(problem))
    } else if let Some(diagnostic) = error.downcast_ref::<path_diagnostic::PathDiagnostic>() {
        (diagnostic.code, json!(diagnostic))
    } else if error.downcast_ref::<reqwest::Error>().is_some() {
        let code = ErrorCode::ModelConnectionFailed;
        (
            code,
            json!({"code":code,"message":"无法连接本地模型，请检查服务地址和运行状态。","details":error.to_string()}),
        )
    } else if let Some(diagnostic) = error.downcast_ref::<EditDiagnostic>() {
        let code = diagnostic.error.code;
        let mut body = json!({"code":code,"message":diagnostic.error.message});
        if let Some(index) = diagnostic.error.replacement_index {
            body["replacement_index"] = json!(index);
        }
        if !diagnostic.candidate_lines.is_empty() {
            body["candidate_lines"] = json!(diagnostic.candidate_lines);
        }
        if !diagnostic.context.is_empty() {
            body["context"] = json!(diagnostic.context);
        }
        if let Some((start_line, end_line)) = diagnostic.target_lines {
            body["target_range"] = json!({"start_line":start_line,"end_line":end_line});
            body["message"] = json!(format!(
                "目标在第 {start_line}–{end_line} 行。读取至第 {end_line} 行后重试编辑。"
            ));
        }
        if diagnostic.possibly_applied {
            body["hint"] = json!("已读范围内已有 new_string，这项修改可能已应用，请核对目标位置。");
        }
        if let Some((offset, limit)) = diagnostic.read_window {
            body["next_action"] = json!({"tool":"read_file","arguments":{
                "path":diagnostic.path,"offset":offset,"limit":limit}});
        } else if code == ErrorCode::NotFound && !diagnostic.possibly_applied {
            body["message"] =
                json!("old_string 未命中。请用 grep 搜索稳定的函数名或标识符，再读取命中位置。");
        }
        (code, body)
    } else if let Some(problem) = error.downcast_ref::<crate::edit::EditError>() {
        (
            problem.code,
            json!({"code":problem.code,"message":problem.message}),
        )
    } else {
        let code = ErrorCode::ToolError;
        (
            code,
            json!({"code":code,"message":error.to_string(),"details":format!("{error:#}")}),
        )
    };
    (code.kind(), json!({"error":body}))
}

mod mutation;
mod path_diagnostic;
mod sandbox;
mod search;
mod tools;
use mutation::EditDiagnostic;
pub use mutation::*;
use sandbox::is_link;
pub use sandbox::*;
pub use search::search_files;
pub use tools::*;
#[cfg(test)]
mod tests;
