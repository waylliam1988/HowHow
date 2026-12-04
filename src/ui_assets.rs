use crate::{
    errors::{self, ErrorCode},
    files,
};
use std::{
    borrow::Cow,
    path::{Path, PathBuf},
};

/// A packaged entry point provides immutable assets by their relative URL path.
pub type EmbeddedAssets = fn(&str) -> Option<&'static [u8]>;

pub(crate) enum UiAssets {
    Directory(PathBuf),
    Embedded(EmbeddedAssets),
}

impl UiAssets {
    pub fn resolve(
        directory: Option<PathBuf>,
        embedded: Option<EmbeddedAssets>,
        install_dir: &Path,
        source_dir: &Path,
    ) -> anyhow::Result<Self> {
        let directory = match (directory, embedded) {
            (Some(directory), _) => directory,
            (None, Some(embedded)) => {
                anyhow::ensure!(embedded("index.html").is_some(), "内嵌 UI 缺少 index.html");
                return Ok(Self::Embedded(embedded));
            }
            (None, None) => {
                let beside_executable = install_dir.join("ui");
                if beside_executable.is_dir() {
                    beside_executable
                } else {
                    source_dir.join("ui")
                }
            }
        }
        .canonicalize()?;
        anyhow::ensure!(directory.join("index.html").is_file(), "ui/index.html 缺失");
        Ok(Self::Directory(directory))
    }

    pub fn description(&self) -> String {
        match self {
            Self::Directory(root) => root.display().to_string(),
            Self::Embedded(_) => "内嵌资源".into(),
        }
    }

    pub async fn read(&self, name: &str) -> anyhow::Result<Cow<'static, [u8]>> {
        match self {
            Self::Directory(root) => {
                let path = files::resolve_path(root, name)?;
                tokio::fs::read(&path)
                    .await
                    .map(Cow::Owned)
                    .map_err(|error| {
                        errors::error(
                            ErrorCode::AssetNotFound,
                            format!("{}: {error}", path.display()),
                        )
                    })
            }
            Self::Embedded(embedded) => embedded(name).map(Cow::Borrowed).ok_or_else(|| {
                errors::error(ErrorCode::AssetNotFound, format!("静态文件不存在：{name}"))
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn packaged_assets_win_over_sibling_files_unless_overridden() -> anyhow::Result<()> {
        let install = tempfile::tempdir()?;
        let ui = install.path().join("ui");
        std::fs::create_dir(&ui)?;
        std::fs::write(ui.join("index.html"), "disk")?;
        let embedded: EmbeddedAssets = |name| (name == "index.html").then_some(b"embedded");
        let package = UiAssets::resolve(None, Some(embedded), install.path(), install.path())?;
        assert_eq!(package.read("index.html").await?.as_ref(), b"embedded");
        let development =
            UiAssets::resolve(Some(ui), Some(embedded), install.path(), install.path())?;
        assert_eq!(development.read("index.html").await?.as_ref(), b"disk");
        Ok(())
    }
}
