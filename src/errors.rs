//! Operator-facing errors keep stable codes out of readable messages.
use serde::Serialize;

#[derive(Debug, Serialize, thiserror::Error)]
#[error("{code}: {message}")]
pub struct OperatorError {
    pub code: ErrorCode,
    pub message: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorKind {
    NotFound,
    Conflict,
    Invalid,
}

macro_rules! error_codes {
    ($($kind:ident => [$($code:ident),+ $(,)?]),+ $(,)?) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, serde::Deserialize)]
        pub enum ErrorCode { $($($code,)+)+ }

        impl ErrorCode {
            pub fn kind(self) -> ErrorKind {
                match self { $($(Self::$code)|+ => ErrorKind::$kind,)+ }
            }
        }

        impl std::fmt::Display for ErrorCode {
            fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str(match self { $($(Self::$code => stringify!($code),)+)+ })
            }
        }
    };
}

error_codes! {
    NotFound => [
        AssetNotFound,
        AttachmentNotFound,
        CommandNotFound,
        MessageNotFound,
        ModelNotFound,
        NotFound,
        OutputNotFound,
        PickerNotFound,
        PowerShellNotFound,
        ProfileNotFound,
        ProjectNotFound,
        QuestionNotFound,
        ReadReferenceNotFound,
        RunNotFound,
        SessionNotFound,
        TerminalNotFound,
        ToolNotFound,
    ],
    Conflict => [
        AlreadyAnswered,
        AlreadyIncluded,
        AttachmentIdConflict,
        CommandConflict,
        DecisionConflict,
        MessageIdConflict,
        PickerBusy,
        ProfileChanged,
        ProjectBusy,
        QueueHeld,
        RunActive,
        RunEnded,
        Stopping,
        UndoConflict,
        VersionConflict,
    ],
    Invalid => [
        AlreadyExists,
        AlreadyExistsOrWriteFailed,
        Ambiguous,
        AmbiguousToolIdentity,
        ArchivedSession,
        ArgumentConflict,
        AtomicWriteFailed,
        AttachmentTooLarge,
        BackupCorrupt,
        BackupRecordMissing,
        BinaryFile,
        Cancelled,
        CommandApproval,
        CommandFailed,
        Conflict,
        ContextCannotFit,
        ContextCapacityRequired,
        DatabaseUnavailable,
        DuplicateProjectName,
        EditModeConflict,
        EmptyOldString,
        EmptyResponse,
        ExternallyModified,
        FileMutation,
        FileOpenFailed,
        FileOpenUnavailable,
        FileTooLarge,
        GitBaseMissing,
        GitChanged,
        GitCommitsMissing,
        GitDiffTooLarge,
        GitNotCheckout,
        GitReadFailed,
        GitUnavailable,
        GlobScanFailed,
        IncompleteGeneration,
        IncompleteRead,
        IncompleteStream,
        InstructionsTooLarge,
        InteractionOwner,
        Interrupted,
        InvalidArguments,
        InvalidAsset,
        InvalidAttachment,
        InvalidBackupPath,
        InvalidCapability,
        InvalidCapacity,
        InvalidCommand,
        InvalidConnection,
        InvalidCredential,
        InvalidCwd,
        InvalidDocument,
        InvalidFork,
        InvalidGitBase,
        InvalidGitCommits,
        InvalidGitContext,
        InvalidInteger,
        InvalidLimit,
        InvalidMessage,
        InvalidOffset,
        InvalidOldText,
        InvalidOrder,
        InvalidPage,
        InvalidPath,
        InvalidPattern,
        InvalidPickerId,
        InvalidProfile,
        InvalidProfiles,
        InvalidProject,
        InvalidQuery,
        InvalidQuestion,
        InvalidRegex,
        InvalidReplacement,
        InvalidReplacements,
        InvalidRetry,
        InvalidSearch,
        InvalidShell,
        InvalidStream,
        InvalidSummary,
        InvalidTimeout,
        InvalidTitle,
        InvalidToolArguments,
        InvalidToolIdentity,
        LineTooLong,
        LinkRejected,
        LocalModelOnly,
        MissingModel,
        MissingProject,
        ModelCapacityChanged,
        ModelChanged,
        ModelConnectionFailed,
        NoCompletedTurn,
        NoConnection,
        NoLocalModel,
        OfficeUnavailable,
        OutOfReadRange,
        OutputDecodeFailed,
        OutputPathMissing,
        OutsideProject,
        OverlappingEdits,
        ParentMissing,
        PermissionDenied,
        PickerFailed,
        PickerUnavailable,
        PreviewBusy,
        PreviewFailed,
        PreviewTooLarge,
        ProcessHandleMissing,
        ProcessIdMissing,
        ProcessLaunchFailed,
        ProjectAccessDenied,
        ProjectIsFile,
        ProjectUnavailable,
        ProviderError,
        ProviderHttp,
        ProviderTimeout,
        ProviderTransport,
        QuestionClosed,
        QuestionMustBeAlone,
        AfterRecordFailed,
        QueueFull,
        ReadOnly,
        ReadOutput,
        ReadRequired,
        ReparseTagUnavailable,
        RepeatedRead,
        RepeatedToolError,
        ResumeFailed,
        RunStepLimit,
        ShellNotFound,
        ShellProbeFailed,
        StaleRead,
        StderrMissing,
        StdoutMissing,
        StreamClosed,
        StreamTooLarge,
        SummaryCannotFit,
        SummaryNotSmaller,
        SummaryRunChanged,
        SummarySourceChanged,
        SuspendedThreadNotFound,
        TerminalInput,
        TerminalInputOwned,
        TerminalOutput,
        TerminalProcess,
        TerminalSize,
        TerminalStore,
        TokenCountFailed,
        TooManyAttachments,
        TooManyTerminals,
        TooManyTools,
        ToolError,
        Unconfirmed,
        UnknownTool,
        UnsupportedAttachment,
        UnsupportedEncoding,
        UnsupportedImage,
        UnsupportedIndent,
        UnsupportedPlatform,
        UnsupportedReasoning,
        WrongType,
    ],
}

pub fn error(code: ErrorCode, message: impl Into<String>) -> anyhow::Error {
    OperatorError {
        code,
        message: message.into(),
    }
    .into()
}

pub fn require(condition: bool, code: ErrorCode, message: impl Into<String>) -> anyhow::Result<()> {
    if condition {
        Ok(())
    } else {
        Err(error(code, message))
    }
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
        return Err(error(
            ErrorCode::InvalidProject,
            "请输入实际项目目录的绝对路径。",
        ));
    }
    let metadata = std::fs::metadata(&path).map_err(|failure| match failure.kind() {
        std::io::ErrorKind::NotFound => {
            error(ErrorCode::ProjectNotFound, "这个目录不存在，请重新选择。")
        }
        std::io::ErrorKind::PermissionDenied => error(
            ErrorCode::ProjectAccessDenied,
            "无法访问这个目录，请检查权限。",
        ),
        _ => error(
            ErrorCode::ProjectUnavailable,
            format!("无法读取这个目录：{failure}"),
        ),
    })?;
    if !metadata.is_dir() {
        return Err(error(
            ErrorCode::ProjectIsFile,
            "请选择项目文件夹，而不是文件。",
        ));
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
            ErrorCode::ProjectIsFile
        );
        assert!(project_path("relative").is_err());
        Ok(())
    }
}
