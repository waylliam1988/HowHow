//! Operator-facing errors keep stable codes out of readable messages.
use serde::Serialize;

#[derive(Debug, Serialize)]
pub struct OperatorError {
    pub code: &'static str,
    pub message: String,
}

impl std::fmt::Display for OperatorError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for OperatorError {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorKind {
    NotFound,
    Conflict,
    Invalid,
}
impl ErrorKind {
    pub fn from_code(code: &str) -> Self {
        match code {
            "NotFound"
            | "ProjectNotFound"
            | "RunNotFound"
            | "CommandNotFound"
            | "PickerNotFound"
            | "SessionNotFound"
            | "MessageNotFound"
            | "ToolNotFound"
            | "OutputNotFound"
            | "AssetNotFound"
            | "ReadReferenceNotFound"
            | "ModelNotFound"
            | "PowerShellNotFound"
            | "ProfileNotFound"
            | "TerminalNotFound"
            | "AttachmentNotFound"
            | "QuestionNotFound" => Self::NotFound,
            "AlreadyIncluded"
            | "RunEnded"
            | "RunActive"
            | "ProjectBusy"
            | "PickerBusy"
            | "MessageIdConflict"
            | "DecisionConflict"
            | "CommandConflict"
            | "UndoConflict"
            | "VersionConflict"
            | "Stopping"
            | "AttachmentIdConflict"
            | "AlreadyAnswered"
            | "ProfileChanged"
            | "QueueHeld" => Self::Conflict,
            _ => Self::Invalid,
        }
    }
}

pub fn error(code: &'static str, message: impl Into<String>) -> anyhow::Error {
    OperatorError {
        code,
        message: message.into(),
    }
    .into()
}

pub fn require(condition: bool, message: &str) -> anyhow::Result<()> {
    anyhow::ensure!(condition, "{message}");
    Ok(())
}

pub fn project_path(raw: &str) -> anyhow::Result<std::path::PathBuf> {
    let trimmed = raw.trim();
    let text = if trimmed.len() >= 2
        && ((trimmed.starts_with('"') && trimmed.ends_with('"'))
            || (trimmed.starts_with('\'') && trimmed.ends_with('\'')))
    {
        &trimmed[1..trimmed.len() - 1]
    } else {
        trimmed
    };
    let path = std::path::PathBuf::from(text);
    if !path.is_absolute() {
        return Err(error("InvalidProject", "请输入实际项目目录的绝对路径。"));
    }
    let metadata = std::fs::metadata(&path).map_err(|failure| match failure.kind() {
        std::io::ErrorKind::NotFound => error("ProjectNotFound", "这个目录不存在，请重新选择。"),
        std::io::ErrorKind::PermissionDenied => {
            error("ProjectAccessDenied", "无法访问这个目录，请检查权限。")
        }
        _ => error("ProjectUnavailable", format!("无法读取这个目录：{failure}")),
    })?;
    if !metadata.is_dir() {
        return Err(error("ProjectIsFile", "请选择项目文件夹，而不是文件。"));
    }
    Ok(path.canonicalize()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn project_validation_accepts_quoted_directories_and_distinguishes_files() -> anyhow::Result<()>
    {
        let temp = tempfile::tempdir()?;
        let input = format!("  \"{}\"  ", temp.path().display());
        assert_eq!(project_path(&input)?, temp.path().canonicalize()?);
        std::fs::write(temp.path().join("one.txt"), b"one")?;
        assert_eq!(
            project_path(&temp.path().join("one.txt").to_string_lossy())
                .expect_err("file")
                .downcast_ref::<OperatorError>()
                .expect("typed error")
                .code,
            "ProjectIsFile"
        );
        assert!(project_path("relative").is_err());
        Ok(())
    }
}
