//! One before/after pair per touched path. This is not a checkpoint repository or shell undo.
use crate::errors::ErrorCode;

use crate::{files, session::RunId};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UndoEligibility {
    Tracked,
    ExternallyModified,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Confirmation {
    Unknown,
    Confirmed,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BackupFile {
    Absent,
    Present {
        file_name: String,
        version: files::FileVersion,
    },
}

impl BackupFile {
    fn version(&self) -> Option<&files::FileVersion> {
        match self {
            Self::Absent => None,
            Self::Present { version, .. } => Some(version),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FileChange {
    pub path: String,
    pub key: String,
    pub before: BackupFile,
    pub after: Option<BackupFile>,
    pub eligibility: UndoEligibility,
    pub confirmation: Confirmation,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UndoOutcome {
    Complete,
    Conflict,
    Partial,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UndoProblem {
    pub path: String,
    pub reason: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UndoReport {
    pub outcome: UndoOutcome,
    pub restored: Vec<String>,
    pub conflicts: Vec<UndoProblem>,
    pub failed: Vec<UndoProblem>,
}

fn run_directory(data: &Path, run: &RunId) -> PathBuf {
    data.join(&run.0)
}

fn store_snapshot(
    data: &Path,
    run: &RunId,
    file_name: &str,
    bytes: Option<&[u8]>,
) -> anyhow::Result<BackupFile> {
    match bytes {
        None => Ok(BackupFile::Absent),
        Some(bytes) => {
            let directory = run_directory(data, run);
            std::fs::create_dir_all(&directory)?;
            files::atomic_write_path(&directory.join(file_name), bytes, false)?;
            Ok(BackupFile::Present {
                file_name: file_name.into(),
                version: files::version(bytes),
            })
        }
    }
}

pub fn load_snapshot(
    data: &Path,
    run: &RunId,
    snapshot: &BackupFile,
) -> anyhow::Result<Option<Vec<u8>>> {
    match snapshot {
        BackupFile::Absent => Ok(None),
        BackupFile::Present { file_name, version } => {
            crate::errors::require(
                Path::new(file_name).components().count() == 1
                    && !file_name.contains(['/', '\\', ':']),
                ErrorCode::InvalidBackupPath,
                "备份记录路径无效",
            )?;
            let bytes = files::read_bytes(&run_directory(data, run).join(file_name))?;
            crate::errors::require(
                files::version(&bytes) == *version,
                ErrorCode::BackupCorrupt,
                "备份版本不匹配，未写项目",
            )?;
            Ok(Some(bytes))
        }
    }
}

pub fn capture_before(
    data: &Path,
    run: &RunId,
    changes: &mut Vec<FileChange>,
    path: &str,
    bytes: Option<&[u8]>,
) -> anyhow::Result<()> {
    if let Some(existing) = changes.iter_mut().find(|file| file.path == path) {
        load_snapshot(data, run, &existing.before)?;
        existing.confirmation = Confirmation::Unknown;
        return Ok(());
    }
    let key = uuid::Uuid::new_v4().to_string();
    let before = store_snapshot(data, run, &format!("{key}.before"), bytes)?;
    changes.push(FileChange {
        path: path.into(),
        key,
        before,
        after: None,
        eligibility: UndoEligibility::Tracked,
        confirmation: Confirmation::Unknown,
    });
    Ok(())
}

pub fn record_tool_after(
    data: &Path,
    run: &RunId,
    change: &mut FileChange,
    bytes: Option<&[u8]>,
) -> anyhow::Result<()> {
    let after = store_snapshot(data, run, &format!("{}.after", change.key), bytes)?;
    change.after = Some(after);
    change.confirmation = Confirmation::Confirmed;
    // Deliberately do not change eligibility or the original before snapshot.
    Ok(())
}

pub fn observe_version(
    changes: &mut [FileChange],
    path: &str,
    current: Option<&files::FileVersion>,
) -> bool {
    if let Some(change) = changes.iter_mut().find(|file| file.path == path)
        && let Some(after) = &change.after
        && after.version() != current
        && change.eligibility != UndoEligibility::ExternallyModified
    {
        change.eligibility = UndoEligibility::ExternallyModified;
        return true;
    }
    false
}

pub fn current_bytes(root: &Path, relative: &str) -> anyhow::Result<Option<Vec<u8>>> {
    let path = files::resolve_path(root, relative)?;
    match std::fs::symlink_metadata(&path) {
        Ok(_) => Ok(Some(files::read_bytes(&path)?)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn current_version(root: &Path, path: &str) -> anyhow::Result<Option<files::FileVersion>> {
    Ok(current_bytes(root, path)?.as_deref().map(files::version))
}

pub fn restore_run(
    root: &Path,
    data: &Path,
    run: &RunId,
    changes: &mut [FileChange],
    data_dir: Option<&files::ProtectedDataDir>,
) -> anyhow::Result<UndoReport> {
    if data_dir.is_some() {
        for change in changes.iter() {
            files::resolve_project_tool_path(root, &change.path, data_dir)?;
        }
    }
    let mut report = UndoReport {
        outcome: UndoOutcome::Complete,
        restored: Vec::new(),
        conflicts: Vec::new(),
        failed: Vec::new(),
    };
    // Preflight every tracked path before restoring even one of them.
    for change in changes.iter_mut() {
        let reason = if change.eligibility == UndoEligibility::ExternallyModified {
            Some("ExternallyModified: 含外部修改，本轮不能自动 Undo".into())
        } else if change.confirmation != Confirmation::Confirmed || change.after.is_none() {
            Some("Unconfirmed: 文件工具结果未确认；保留备份供检查，不能自动 Undo".into())
        } else {
            let checked = (|| -> anyhow::Result<()> {
                load_snapshot(data, run, &change.before)?;
                let after = change
                    .after
                    .as_ref()
                    .ok_or_else(|| crate::errors::error(ErrorCode::Unconfirmed, "Unconfirmed"))?;
                load_snapshot(data, run, after)?;
                let version = current_version(root, &change.path)?;
                if version.as_ref() != change.before.version()
                    && version.as_ref() != after.version()
                {
                    change.eligibility = UndoEligibility::ExternallyModified;
                    return Err(crate::errors::error(
                        ErrorCode::ExternallyModified,
                        "当前版本既不是 before 也不是工具 after",
                    ));
                }
                Ok(())
            })();
            checked.err().map(|error| error.to_string())
        };
        if let Some(reason) = reason {
            report.conflicts.push(UndoProblem {
                path: change.path.clone(),
                reason,
            });
        }
    }
    if !report.conflicts.is_empty() {
        report.outcome = UndoOutcome::Conflict;
        return Ok(report);
    }
    for (index, change) in changes.iter_mut().enumerate() {
        let restored = (|| -> anyhow::Result<()> {
            let current = current_version(root, &change.path)?;
            if current.as_ref() == change.before.version() {
                return Ok(());
            }
            let after = change
                .after
                .as_ref()
                .ok_or_else(|| crate::errors::error(ErrorCode::Unconfirmed, "Unconfirmed"))?;
            if current.as_ref() != after.version() {
                change.eligibility = UndoEligibility::ExternallyModified;
                return Err(crate::errors::error(
                    ErrorCode::ExternallyModified,
                    "预检后文件又发生变化，未覆盖",
                ));
            }
            let path = files::resolve_project_tool_path(root, &change.path, data_dir)?;
            match load_snapshot(data, run, &change.before)? {
                Some(before) => files::atomic_write_path(&path, &before, false)?,
                None => std::fs::remove_file(&path)?,
            }
            Ok(())
        })();
        match restored {
            Ok(()) => report.restored.push(change.path.clone()),
            Err(error) => {
                report.failed.push(UndoProblem {
                    path: change.path.clone(),
                    reason: error.to_string(),
                });
                report.outcome = UndoOutcome::Partial;
                for pending in &changes[index + 1..] {
                    report.failed.push(UndoProblem {
                        path: pending.path.clone(),
                        reason: "前一项失败，尚未恢复；备份保留。".into(),
                    });
                }
                return Ok(report);
            }
        }
    }
    Ok(report)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FileDiff {
    pub path: String,
    pub eligibility: UndoEligibility,
    pub confirmation: Confirmation,
    pub before_version: Option<files::FileVersion>,
    pub after_version: Option<files::FileVersion>,
    pub added: usize,
    pub removed: usize,
    pub diff: String,
}

pub fn diff(data: &Path, run: &RunId, change: &FileChange) -> anyhow::Result<FileDiff> {
    if change.confirmation == Confirmation::Unknown {
        return Ok(FileDiff {
            path: change.path.clone(),
            eligibility: change.eligibility.clone(),
            confirmation: Confirmation::Unknown,
            before_version: change.before.version().cloned(),
            after_version: change.after.as_ref().and_then(BackupFile::version).cloned(),
            added: 0,
            removed: 0,
            diff: String::new(),
        });
    }
    let before = load_snapshot(data, run, &change.before)?;
    let after = change
        .after
        .as_ref()
        .map(|after| load_snapshot(data, run, after))
        .transpose()?
        .flatten();
    let before = before.as_deref().map(std::str::from_utf8).transpose()?;
    let after = after.as_deref().map(std::str::from_utf8).transpose()?;
    let patch = crate::text_diff::compare(&change.path, before, after);
    Ok(FileDiff {
        path: change.path.clone(),
        eligibility: change.eligibility.clone(),
        confirmation: change.confirmation.clone(),
        before_version: change.before.version().cloned(),
        after_version: change.after.as_ref().and_then(BackupFile::version).cloned(),
        added: patch.added,
        removed: patch.removed,
        diff: patch.text,
    })
}

pub async fn undo(
    app: std::sync::Arc<crate::application::Application>,
    handle: std::sync::Arc<crate::session::SessionHandle>,
    run: RunId,
) -> anyhow::Result<UndoReport> {
    let (root, changes) = {
        // Match run admission: acquire the project lock before the session lock.
        let mut projects = app.projects.lock().await;
        let owner = handle.owner.lock().await;
        let record = owner
            .runs
            .iter()
            .find(|record| record.id == run)
            .ok_or_else(|| crate::errors::error(ErrorCode::RunNotFound, "RunNotFound"))?;
        crate::errors::require(
            !record.state.active(),
            ErrorCode::ProjectBusy,
            "运行尚未结束，不能 Undo",
        )?;
        crate::errors::require(
            !projects.contains_key(&owner.project),
            ErrorCode::ProjectBusy,
            "项目存在活动运行或 Undo",
        )?;
        projects.insert(owner.project.clone(), run.clone());
        (owner.project.clone(), record.files.clone())
    };
    // Dropping the HTTP future never releases the project while filesystem work is still running.
    tokio::spawn(async move {
        let data = app.backup_dir.clone();
        let data_dir = app.data_dir.clone();
        let work_root = root.clone();
        let work_run = run.clone();
        let work = tokio::task::spawn_blocking(move || {
            let mut changes = changes;
            let result =
                files::ProtectedDataDir::overlap(&work_root, &data_dir).and_then(|protected| {
                    restore_run(
                        &work_root,
                        &data,
                        &work_run,
                        &mut changes,
                        protected.as_ref(),
                    )
                });
            (changes, result)
        })
        .await;
        let result = async {
            let (changes, restored) = work?;
            let mut owner = handle.owner.lock().await;
            let record = owner
                .runs
                .iter_mut()
                .find(|record| record.id == run)
                .ok_or_else(|| crate::errors::error(ErrorCode::RunNotFound, "RunNotFound"))?;
            record.files = changes;
            if let Ok(report) = &restored {
                record.undo = Some(report.clone());
            }
            app.publish(&handle, &owner).await?;
            restored
        }
        .await;
        app.projects.lock().await.remove(&root);
        result
    })
    .await?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protected_data_stops_undo_before_restoring_any_file() -> anyhow::Result<()> {
        let project = tempfile::tempdir()?;
        let root = project.path().canonicalize()?;
        std::fs::create_dir(root.join("runtime"))?;
        let data_dir = root.join("runtime").canonicalize()?;
        let backups = data_dir.join("backups");
        let run = RunId::new();
        let mut changes = Vec::new();
        for path in ["notes.txt", "runtime/internal.txt"] {
            capture_before(&backups, &run, &mut changes, path, Some(b"before"))?;
            record_tool_after(
                &backups,
                &run,
                changes.last_mut().expect("recorded change"),
                Some(b"after"),
            )?;
            std::fs::write(root.join(path), b"after")?;
        }
        let protected =
            files::ProtectedDataDir::overlap(&root, &data_dir)?.expect("overlapping data dir");
        let failure = restore_run(&root, &backups, &run, &mut changes, Some(&protected))
            .expect_err("protected data");
        assert_eq!(
            files::error_result(&failure)["error"]["code"],
            "ProtectedDataDirectory"
        );
        assert_eq!(std::fs::read(root.join("notes.txt"))?, b"after");
        assert_eq!(std::fs::read(data_dir.join("internal.txt"))?, b"after");
        Ok(())
    }

    #[test]
    fn first_before_is_never_replaced() -> anyhow::Result<()> {
        let data = tempfile::tempdir()?;
        let run = crate::session::RunId::new();
        let mut files = Vec::new();
        capture_before(data.path(), &run, &mut files, "a", Some(b"original"))?;
        record_tool_after(data.path(), &run, &mut files[0], Some(b"first"))?;
        capture_before(data.path(), &run, &mut files, "a", Some(b"first"))?;
        record_tool_after(data.path(), &run, &mut files[0], Some(b"second"))?;
        assert_eq!(
            load_snapshot(data.path(), &run, &files[0].before)?,
            Some(b"original".to_vec())
        );
        assert_eq!(files.len(), 1);
        Ok(())
    }

    #[test]
    fn external_modification_survives_later_tool_writes_and_matching_after() -> anyhow::Result<()> {
        let data = tempfile::tempdir()?;
        let project = tempfile::tempdir()?;
        let root = project.path().canonicalize()?;
        let run = crate::session::RunId::new();
        let mut files = Vec::new();
        capture_before(data.path(), &run, &mut files, "a", Some(b"original"))?;
        record_tool_after(data.path(), &run, &mut files[0], Some(b"first"))?;
        observe_version(&mut files, "a", Some(&crate::files::version(b"formatter")));
        assert_eq!(files[0].eligibility, UndoEligibility::ExternallyModified);
        record_tool_after(data.path(), &run, &mut files[0], Some(b"later"))?;
        std::fs::write(root.join("a"), b"later")?;
        let result = restore_run(&root, data.path(), &run, &mut files, None)?;
        assert_eq!(result.outcome, UndoOutcome::Conflict);
        assert_eq!(std::fs::read(root.join("a"))?, b"later");
        assert_eq!(files[0].eligibility, UndoEligibility::ExternallyModified);
        Ok(())
    }

    #[test]
    fn no_git_undo_restores_create_edit_delete_and_is_idempotent() -> anyhow::Result<()> {
        let data = tempfile::tempdir()?;
        let project = tempfile::tempdir()?;
        let root = project.path().canonicalize()?;
        let run = crate::session::RunId::new();
        let mut files = Vec::new();
        for (path, before, after) in [
            ("create", None, Some(&b"created"[..])),
            (
                "edit",
                Some(&b"\xef\xbb\xbfbefore\r\n"[..]),
                Some(&b"after\r\n"[..]),
            ),
            ("delete", Some(&b"deleted"[..]), None),
        ] {
            capture_before(data.path(), &run, &mut files, path, before)?;
            record_tool_after(
                data.path(),
                &run,
                files.last_mut().ok_or_else(|| anyhow::anyhow!("missing"))?,
                after,
            )?;
            if let Some(after) = after {
                std::fs::write(root.join(path), after)?;
            }
        }
        assert_eq!(
            restore_run(&root, data.path(), &run, &mut files, None)?.outcome,
            UndoOutcome::Complete
        );
        assert!(!root.join("create").exists());
        assert_eq!(std::fs::read(root.join("edit"))?, b"\xef\xbb\xbfbefore\r\n");
        assert_eq!(std::fs::read(root.join("delete"))?, b"deleted");
        assert_eq!(
            restore_run(&root, data.path(), &run, &mut files, None)?.outcome,
            UndoOutcome::Complete
        );
        Ok(())
    }

    #[test]
    fn conflict_preflight_never_restores_other_files_and_unknown_is_not_safe() -> anyhow::Result<()>
    {
        let data = tempfile::tempdir()?;
        let project = tempfile::tempdir()?;
        let root = project.path().canonicalize()?;
        let run = crate::session::RunId::new();
        let mut files = Vec::new();
        for path in ["a", "b"] {
            capture_before(data.path(), &run, &mut files, path, Some(b"before"))?;
            record_tool_after(
                data.path(),
                &run,
                files.last_mut().ok_or_else(|| anyhow::anyhow!("missing"))?,
                Some(b"after"),
            )?;
            std::fs::write(root.join(path), b"after")?;
        }
        std::fs::write(root.join("b"), b"external")?;
        assert_eq!(
            restore_run(&root, data.path(), &run, &mut files, None)?.outcome,
            UndoOutcome::Conflict
        );
        assert_eq!(std::fs::read(root.join("a"))?, b"after");
        assert_eq!(files[1].eligibility, UndoEligibility::ExternallyModified);
        files[0].confirmation = Confirmation::Unknown;
        assert_eq!(
            restore_run(&root, data.path(), &run, &mut files, None)?.outcome,
            UndoOutcome::Conflict
        );
        Ok(())
    }

    #[test]
    fn backup_failure_is_observable_before_any_project_write() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let bad = directory.path().join("not-a-directory");
        std::fs::write(&bad, b"file")?;
        let mut files = Vec::new();
        assert!(
            capture_before(
                &bad,
                &crate::session::RunId::new(),
                &mut files,
                "a",
                Some(b"before")
            )
            .is_err()
        );
        assert!(files.is_empty());
        Ok(())
    }

    #[test]
    fn io_failure_reports_restored_and_unexecuted_paths_and_preserves_backups() -> anyhow::Result<()>
    {
        let data = tempfile::tempdir()?;
        let project = tempfile::tempdir()?;
        let root = project.path().canonicalize()?;
        let run = RunId::new();
        let mut changes = Vec::new();
        for path in ["first", "readonly", "pending"] {
            capture_before(data.path(), &run, &mut changes, path, Some(b"before"))?;
            record_tool_after(
                data.path(),
                &run,
                changes.last_mut().expect("captured"),
                Some(b"after"),
            )?;
            std::fs::write(root.join(path), b"after")?;
        }
        let blocked = root.join("readonly");
        let original = std::fs::metadata(&blocked)?.permissions();
        let mut readonly = original.clone();
        readonly.set_readonly(true);
        std::fs::set_permissions(&blocked, readonly)?;
        let result = restore_run(&root, data.path(), &run, &mut changes, None);
        // Clear the test's read-only attribute before TempDir attempts cleanup on Windows.
        std::fs::set_permissions(&blocked, original)?;
        let result = result?;
        assert_eq!(result.outcome, UndoOutcome::Partial);
        assert_eq!(result.restored, ["first"]);
        assert_eq!(
            result
                .failed
                .iter()
                .map(|file| file.path.as_str())
                .collect::<Vec<_>>(),
            ["readonly", "pending"]
        );
        assert_eq!(std::fs::read(root.join("first"))?, b"before");
        assert_eq!(std::fs::read(&blocked)?, b"after");
        assert_eq!(std::fs::read(root.join("pending"))?, b"after");
        for change in &changes {
            assert_eq!(
                load_snapshot(data.path(), &run, &change.before)?,
                Some(b"before".to_vec())
            );
        }
        assert_eq!(
            restore_run(&root, data.path(), &run, &mut changes, None)?.outcome,
            UndoOutcome::Complete
        );
        Ok(())
    }
}
