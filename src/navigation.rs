//! Persisted sidebar organization. Chat/run state stays owned by each session.
use crate::errors::ErrorCode;

use crate::session;
use serde::{Deserialize, Serialize};
use std::{collections::HashMap, path::PathBuf};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Visibility {
    #[default]
    Active,
    Archived,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SessionNavigation {
    pub pinned: bool,
    pub visibility: Visibility,
    pub renamed: bool,
    #[serde(default)]
    pub reading: Option<ReadingState>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ReadingState {
    pub run_id: session::RunId,
    pub read: bool,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GroupBy {
    #[default]
    Workspace,
    WorkspaceTree,
    Flat,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OrderBy {
    #[default]
    Updated,
    Manual,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArchivedFilter {
    #[default]
    Default,
    Show,
    Only,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Navigation {
    pub version: u8,
    pub projects: Vec<PathBuf>,
    pub project_names: HashMap<String, String>,
    pub project_created_ms: HashMap<String, u64>,
    pub group_by: GroupBy,
    pub order_by: OrderBy,
    pub archived_filter: ArchivedFilter,
    pub collapsed: Vec<PathBuf>,
    pub session_orders: HashMap<String, Vec<session::SessionId>>,
}

impl Navigation {
    pub fn register(&mut self, path: PathBuf) {
        if !self.projects.contains(&path) {
            self.project_created_ms
                .insert(path.to_string_lossy().into_owned(), session::now_millis());
            self.projects.push(path);
        }
    }

    pub fn rename(&mut self, project: &std::path::Path, title: String) -> anyhow::Result<()> {
        crate::errors::require(
            self.projects.iter().any(|path| path == project),
            ErrorCode::ProjectNotFound,
            "工作区已移除，请刷新列表",
        )?;
        let title = title.trim();
        crate::errors::require(
            !title.is_empty()
                && title.chars().count() <= 160
                && !title.contains(['\n', '\r', '\0']),
            ErrorCode::InvalidTitle,
            "名称须为 1–160 个字符的单行文本",
        )?;
        crate::errors::require(
            !self.projects.iter().any(|path| {
                path != project
                    && self
                        .project_names
                        .get(&path.to_string_lossy().into_owned())
                        .map(String::as_str)
                        .unwrap_or_else(|| {
                            path.file_name()
                                .and_then(|name| name.to_str())
                                .unwrap_or("")
                        })
                        == title
            }),
            ErrorCode::DuplicateProjectName,
            "已有同名工作区，请换一个名称",
        )?;
        self.project_names
            .insert(project.to_string_lossy().into_owned(), title.to_owned());
        Ok(())
    }

    pub fn remove(&mut self, project: &std::path::Path) {
        self.projects.retain(|path| path != project);
        self.project_names
            .remove(&project.to_string_lossy().into_owned());
        self.project_created_ms
            .remove(&project.to_string_lossy().into_owned());
        self.collapsed.retain(|path| path != project);
    }
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum SessionAction {
    Rename {
        title: String,
    },
    Pin {
        pinned: bool,
    },
    Archive,
    Restore,
    Read {
        run_id: session::RunId,
        read: bool,
        manual: bool,
    },
}

pub fn apply(session: &mut session::Session, action: SessionAction) -> anyhow::Result<()> {
    match action {
        SessionAction::Rename { title } => {
            let title = title.trim();
            crate::errors::require(
                !title.is_empty()
                    && title.chars().count() <= 160
                    && !title.contains(['\n', '\r', '\0']),
                ErrorCode::InvalidTitle,
                "标题须为 1–160 个字符的单行文本",
            )?;
            session.title = title.into();
            session.navigation.renamed = true;
        }
        SessionAction::Pin { pinned } => session.navigation.pinned = pinned,
        SessionAction::Archive => {
            crate::errors::require(
                session.active_run().is_none(),
                ErrorCode::RunActive,
                "请先停止当前任务，再归档对话",
            )?;
            session.navigation.visibility = Visibility::Archived;
        }
        SessionAction::Restore => session.navigation.visibility = Visibility::Active,
        SessionAction::Read {
            run_id,
            read,
            manual,
        } => {
            let current = session.navigation.reading.as_ref();
            if matches!(session.summary().status, session::SessionStatus::Finished { run_id: latest, .. } if latest == run_id)
                && (manual || current.is_none_or(|state| state.run_id != run_id))
            {
                session.navigation.reading = Some(ReadingState { run_id, read });
            }
        }
    }
    Ok(())
}

#[derive(Serialize)]
pub struct SearchHit {
    pub session_id: session::SessionId,
    pub snippet: String,
}

pub fn search(session: &session::Session, query: &str) -> Option<SearchHit> {
    let needle = query.to_lowercase();
    let (text, found) = std::iter::once(session.title.clone())
        .chain(std::iter::once(
            session.project.to_string_lossy().into_owned(),
        ))
        .chain(session.messages.iter().map(|message| {
            message
                .blocks
                .iter()
                .map(|block| match &block.content {
                    session::BlockContent::Text { text }
                    | session::BlockContent::Reasoning { text } => text.clone(),
                    session::BlockContent::Tool {
                        name,
                        arguments,
                        result,
                        ..
                    } => format!(
                        "{name} {arguments} {}",
                        result.as_ref().map_or(String::new(), ToString::to_string)
                    ),
                })
                .collect::<Vec<_>>()
                .join("\n")
        }))
        .find_map(|text| text.to_lowercase().find(&needle).map(|found| (text, found)))?;
    // Map the lowercase byte position back to original characters without a per-suffix scan.
    let mut lowered_bytes = 0;
    let mut at: usize = 0;
    for ch in text.chars() {
        if lowered_bytes >= found {
            break;
        }
        lowered_bytes += ch.to_lowercase().map(char::len_utf8).sum::<usize>();
        at += 1;
    }
    let start = at.saturating_sub(24);
    let snippet = text
        .chars()
        .skip(start)
        .take(140)
        .collect::<String>()
        .replace(['\n', '\r'], " ");
    Some(SearchHit {
        session_id: session.id.clone(),
        snippet,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_names_and_removal_never_touch_paths_or_repopulate() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let path = root.path().canonicalize()?;
        let mut navigation = Navigation {
            version: 1,
            ..Default::default()
        };
        navigation.register(path.clone());
        navigation.rename(&path, " 显示名 ".into())?;
        assert_eq!(
            navigation.project_names[&path.to_string_lossy().into_owned()],
            "显示名"
        );
        navigation.remove(&path);
        let reloaded: Navigation = serde_json::from_str(&serde_json::to_string(&navigation)?)?;
        assert!(reloaded.projects.is_empty());
        assert_eq!(reloaded.version, 1);
        assert!(path.is_dir());
        Ok(())
    }

    #[test]
    fn metadata_changes_preserve_run_draft_and_original_messages() -> anyhow::Result<()> {
        let mut data = session::Session::new(PathBuf::from("D:/temporary"));
        data.draft.text = "unsent".into();
        apply(
            &mut data,
            SessionAction::Rename {
                title: " 新标题 ".into(),
            },
        )?;
        apply(&mut data, SessionAction::Pin { pinned: true })?;
        apply(&mut data, SessionAction::Archive)?;
        assert_eq!(data.title, "新标题");
        assert_eq!(data.navigation.visibility, Visibility::Archived);
        assert!(data.navigation.pinned);
        assert_eq!(data.draft.text, "unsent");
        assert!(data.messages.is_empty());
        assert!(apply(&mut data, SessionAction::Rename { title: "\n".into() }).is_err());
        apply(&mut data, SessionAction::Restore)?;
        assert_eq!(data.navigation.visibility, Visibility::Active);
        assert_eq!(
            search(&data, "标题").map(|hit| hit.snippet),
            Some("新标题".into())
        );
        Ok(())
    }
}
