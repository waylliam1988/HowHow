use super::*;
use std::{fs, io};

#[derive(Debug, Serialize, thiserror::Error)]
#[error("{code}: {message}")]
pub(super) struct PathDiagnostic {
    pub(super) code: ErrorCode,
    message: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    candidates: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    next_action: Option<Value>,
}

#[derive(Clone, Copy)]
pub(super) enum CandidateKind {
    File,
    Directory,
    Either,
}

pub(super) fn model_read_bytes(
    root: &Path,
    relative: &str,
    data_dir: Option<&ProtectedDataDir>,
) -> anyhow::Result<Vec<u8>> {
    let path = resolve_project_tool_path(root, relative, data_dir)?;
    let describe = |error| missing_io(root, relative, CandidateKind::File, "文件不存在", error);
    let metadata = fs::metadata(&path).map_err(describe)?;
    if metadata.is_dir() {
        return Err(PathDiagnostic {
            code: ErrorCode::WrongType,
            message: "目标是目录，请用 glob 查看内容。".into(),
            candidates: Vec::new(),
            next_action: Some(json!({"tool":"glob","arguments":{"path":relative,"pattern":"*"}})),
        }
        .into());
    }
    sandbox::read_bytes_with_metadata(&path, &metadata).map_err(|error| {
        if let Some(io) = error.downcast_ref::<io::Error>()
            && io.kind() == io::ErrorKind::NotFound
        {
            return missing_path(
                root,
                relative,
                CandidateKind::File,
                ErrorCode::NotFound,
                "文件不存在",
            );
        }
        error
    })
}

pub(super) fn missing_io(
    root: &Path,
    relative: &str,
    candidate_kind: CandidateKind,
    message: &str,
    error: io::Error,
) -> anyhow::Error {
    if error.kind() == io::ErrorKind::NotFound {
        missing_path(root, relative, candidate_kind, ErrorCode::NotFound, message)
    } else {
        error.into()
    }
}

pub(super) fn missing_path(
    root: &Path,
    relative: &str,
    candidate_kind: CandidateKind,
    code: ErrorCode,
    message: &str,
) -> anyhow::Error {
    match describe_missing(root, relative, candidate_kind, code, message) {
        Ok(Some(diagnostic)) => diagnostic.into(),
        _ => crate::errors::error(code, message),
    }
}

fn describe_missing(
    root: &Path,
    relative: &str,
    candidate_kind: CandidateKind,
    code: ErrorCode,
    message: &str,
) -> anyhow::Result<Option<PathDiagnostic>> {
    let checked = resolve_path(root, relative)?;
    let mut components = checked.strip_prefix(root)?.components().peekable();
    let mut parent = root.to_path_buf();
    while let Some(component) = components.next() {
        let child = parent.join(component);
        let intermediate = components.peek().is_some();
        let mut diagnostic = PathDiagnostic {
            code,
            message: message.into(),
            candidates: Vec::new(),
            next_action: None,
        };
        match fs::symlink_metadata(&child) {
            Ok(metadata) if is_link(&child, &metadata)? => return Ok(None),
            Ok(metadata) if intermediate && metadata.is_dir() => parent = child,
            Ok(_) if intermediate => {
                diagnostic.message =
                    format!("{} 是文件或特殊条目，需要目录。", display(root, &child)?);
                return Ok(Some(diagnostic));
            }
            Ok(_) => return Ok(None),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let kind = if intermediate {
                    diagnostic.message = format!("父目录 {} 不存在。", display(root, &child)?);
                    if code == ErrorCode::ParentMissing {
                        diagnostic.message.push_str("不会自动建树。");
                    }
                    CandidateKind::Directory
                } else {
                    candidate_kind
                };
                if let Some(name) = component.as_os_str().to_str() {
                    diagnostic.candidates =
                        candidates(root, &parent, name, kind).unwrap_or_default();
                }
                if intermediate && !diagnostic.candidates.is_empty() {
                    diagnostic.message.push_str(&format!(
                        "相近的现有目录：{}。请核对路径。",
                        diagnostic.candidates.join("、")
                    ));
                } else if !diagnostic.candidates.is_empty() {
                    diagnostic.message = "目标路径不存在，请核对候选路径。".into();
                }
                return Ok(Some(diagnostic));
            }
            Err(error) => return Err(error.into()),
        }
    }
    Ok(None)
}

fn display(root: &Path, path: &Path) -> anyhow::Result<String> {
    Ok(path
        .strip_prefix(root)?
        .to_string_lossy()
        .replace('\\', "/"))
}

fn candidates(
    root: &Path,
    parent: &Path,
    target: &str,
    kind: CandidateKind,
) -> anyhow::Result<Vec<String>> {
    // Validate the directory again before enumerating it for an error hint.
    let relative_parent = display(root, parent)?;
    resolve_path(
        root,
        if relative_parent.is_empty() {
            "."
        } else {
            &relative_parent
        },
    )?;
    let target = target.to_ascii_lowercase();
    let mut ranked = Vec::new();
    for entry in fs::read_dir(parent)?.take(512).flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let path = entry.path();
        let Ok(metadata) = fs::symlink_metadata(&path) else {
            continue;
        };
        let directory = metadata.is_dir();
        if (directory && matches!(kind, CandidateKind::File))
            || (!directory && (!metadata.is_file() || matches!(kind, CandidateKind::Directory)))
        {
            continue;
        }
        if let Some(score) = candidate_score(&target, &name.to_ascii_lowercase(), directory)
            && !is_link(&path, &metadata).unwrap_or(true)
        {
            let relative = display(root, &path)?;
            if resolve_path(root, &relative).is_ok() {
                ranked.push((score, relative));
            }
        }
    }
    ranked.sort_unstable();
    Ok(ranked.into_iter().take(3).map(|(_, path)| path).collect())
}

fn candidate_score(target: &str, name: &str, directory: bool) -> Option<(u8, usize)> {
    if target == name {
        return Some((0, 0));
    }
    if !directory
        && let (Some(target), Some(name)) =
            (Path::new(target).file_stem(), Path::new(name).file_stem())
        && let (Some(target), Some(name)) = (target.to_str(), name.to_str())
    {
        if target == name {
            return Some((1, 0));
        }
        if target.len().min(name.len()) >= 4 && (target.contains(name) || name.contains(target)) {
            return Some((2, target.len().abs_diff(name.len())));
        }
    }
    similar_text(target, name).map(|distance| (3, distance))
}

// Compare one small differing region between common prefixes and suffixes.
pub(super) fn similar_text(wanted: &str, actual: &str) -> Option<usize> {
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
