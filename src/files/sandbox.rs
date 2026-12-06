//! Project boundaries, reparse classification, file versions and atomic replacement.
use super::*;
use crate::errors::ErrorCode;
pub fn atomic_write_path(path: &Path, bytes: &[u8], create_only: bool) -> anyhow::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| crate::errors::error(ErrorCode::ParentMissing, "文件没有父目录"))?;
    crate::errors::require(
        parent.is_dir(),
        ErrorCode::ParentMissing,
        "父目录不存在，请先选择已存在目录",
    )?;
    let permissions = match std::fs::metadata(path) {
        Ok(metadata) => {
            crate::errors::require(
                metadata.is_file(),
                ErrorCode::WrongType,
                "不能替换目录或特殊文件",
            )?;
            crate::errors::require(
                !metadata.permissions().readonly(),
                ErrorCode::PermissionDenied,
                "目标文件为只读",
            )?;
            Some(metadata.permissions())
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(error.into()),
    };
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    temporary.write_all(bytes)?;
    temporary.as_file().sync_all()?;
    if let Some(permissions) = permissions {
        temporary.as_file().set_permissions(permissions)?;
    }
    if create_only {
        temporary.persist_noclobber(path).map_err(|error| {
            crate::errors::error(ErrorCode::AlreadyExistsOrWriteFailed, format!("{error}"))
        })?;
    } else {
        temporary.persist(path).map_err(|error| {
            crate::errors::error(ErrorCode::AtomicWriteFailed, format!("{error}"))
        })?;
    }
    Ok(())
}

pub fn resolve_path(root: &Path, relative: &str) -> anyhow::Result<PathBuf> {
    crate::errors::require(
        !relative.is_empty()
            && !relative.contains(['\0', ':'])
            && !relative.starts_with(['/', '\\']),
        ErrorCode::OutsideProject,
        "请使用项目内相对路径",
    )?;
    let path = Path::new(relative);
    let mut current = root.to_owned();
    for component in path.components() {
        match component {
            Component::CurDir => continue,
            Component::Normal(name) => {
                let name_text = name
                    .to_str()
                    .ok_or_else(|| crate::errors::error(ErrorCode::InvalidPath, "InvalidPath"))?;
                let stem = name_text
                    .split('.')
                    .next()
                    .unwrap_or("")
                    .to_ascii_uppercase();
                let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
                    || stem
                        .strip_prefix("COM")
                        .or_else(|| stem.strip_prefix("LPT"))
                        .is_some_and(|suffix| {
                            matches!(suffix.as_bytes(), [b'1'..=b'9'])
                                || matches!(suffix, "¹" | "²" | "³")
                        });
                crate::errors::require(
                    !reserved
                        && !name_text.ends_with(['.', ' '])
                        && !name_text
                            .chars()
                            .any(|ch| ch < ' ' || "<>\"|?*".contains(ch)),
                    ErrorCode::InvalidPath,
                    "Windows 保留路径或名称",
                )?;
                current.push(name);
                if let Ok(metadata) = std::fs::symlink_metadata(&current) {
                    crate::errors::require(
                        !is_link(&current, &metadata)?,
                        ErrorCode::LinkRejected,
                        "不通过链接或 junction 访问文件",
                    )?;
                }
            }
            _ => {
                return Err(crate::errors::error(
                    ErrorCode::OutsideProject,
                    "不允许越界、绝对路径或设备路径",
                ));
            }
        }
    }
    if current.exists() {
        crate::errors::require(
            current.canonicalize()?.starts_with(root),
            ErrorCode::OutsideProject,
            "路径越界",
        )?;
    }
    Ok(current)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProtectedDataDir(PathBuf);

impl ProtectedDataDir {
    pub fn overlap(root: &Path, data_dir: &Path) -> anyhow::Result<Option<Self>> {
        let root = root.canonicalize()?;
        let data_dir = data_dir.canonicalize()?;
        Ok((data_dir.starts_with(&root) || root.starts_with(&data_dir)).then_some(Self(data_dir)))
    }

    pub(super) fn contains(&self, canonical_path: &Path) -> bool {
        canonical_path.starts_with(&self.0)
    }

    pub(super) fn matches_canonical_entry(&self, entry: &Path) -> bool {
        entry == self.0
    }
}

pub(crate) fn resolve_project_tool_path(
    root: &Path,
    relative: &str,
    data_dir: Option<&ProtectedDataDir>,
) -> anyhow::Result<PathBuf> {
    let path = resolve_path(root, relative)?;
    let Some(data_dir) = data_dir else {
        return Ok(path);
    };
    // For a new file, resolve its nearest existing ancestor to get the filesystem's spelling.
    for ancestor in path.ancestors() {
        match ancestor.canonicalize() {
            Ok(canonical) => {
                crate::errors::require(
                    !data_dir.contains(&canonical),
                    ErrorCode::ProtectedDataDirectory,
                    "目标位于 HowHow 运行数据目录",
                )?;
                return if ancestor == path {
                    Ok(canonical)
                } else {
                    Ok(canonical.join(path.strip_prefix(ancestor)?))
                };
            }
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                ) => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(path)
}

pub(super) fn is_redirecting_tag(tag: u32) -> bool {
    tag & 0x2000_0000 != 0
}

pub(super) fn is_link(path: &Path, metadata: &std::fs::Metadata) -> anyhow::Result<bool> {
    #[cfg(windows)]
    {
        use std::os::windows::{
            fs::{MetadataExt, OpenOptionsExt},
            io::AsRawHandle,
        };
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_ATTRIBUTE_TAG_INFO, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
            FILE_READ_ATTRIBUTES, FileAttributeTagInfo, GetFileInformationByHandleEx,
        };
        if metadata.file_attributes() & 0x400 == 0 {
            return Ok(false);
        }
        // Open the reparse point itself: reading its tag must never follow a redirect.
        let file = std::fs::OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
            .open(path)?;
        let mut info = FILE_ATTRIBUTE_TAG_INFO::default();
        // SAFETY: the file is owned and live; the output buffer has exactly the supplied size.
        let success = unsafe {
            GetFileInformationByHandleEx(
                file.as_raw_handle(),
                FileAttributeTagInfo,
                (&mut info as *mut FILE_ATTRIBUTE_TAG_INFO).cast(),
                std::mem::size_of_val(&info) as u32,
            )
        };
        crate::errors::require(
            success != 0,
            ErrorCode::ReparseTagUnavailable,
            format!(
                "无法核对文件重解析标记：{}",
                std::io::Error::last_os_error()
            ),
        )?;
        Ok(is_redirecting_tag(info.ReparseTag))
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        Ok(metadata.file_type().is_symlink())
    }
}

pub fn read_bytes(path: &Path) -> anyhow::Result<Vec<u8>> {
    let metadata = std::fs::metadata(path)?;
    read_bytes_with_metadata(path, &metadata)
}

pub(super) fn read_bytes_with_metadata(
    path: &Path,
    metadata: &std::fs::Metadata,
) -> anyhow::Result<Vec<u8>> {
    crate::errors::require(metadata.is_file(), ErrorCode::WrongType, "目标不是普通文件")?;
    crate::errors::require(
        metadata.len() <= MAX_FILE_BYTES as u64,
        ErrorCode::FileTooLarge,
        "单文件限制为 8 MiB，请缩小本次操作",
    )?;
    let file = std::fs::File::open(path)?;
    let mut bytes = Vec::new();
    file.take((MAX_FILE_BYTES + 1) as u64)
        .read_to_end(&mut bytes)?;
    crate::errors::require(
        bytes.len() <= MAX_FILE_BYTES,
        ErrorCode::FileTooLarge,
        "文件在读取时增长",
    )?;
    Ok(bytes)
}

pub fn version(bytes: &[u8]) -> FileVersion {
    FileVersion(format!("sha256:{:x}", Sha256::digest(bytes)))
}

pub fn canonical_relative(root: &Path, relative: &str) -> anyhow::Result<String> {
    let checked = resolve_path(root, relative)?;
    let absolute = if checked.exists() {
        checked.canonicalize()?
    } else {
        let parent = checked
            .parent()
            .ok_or_else(|| crate::errors::error(ErrorCode::ParentMissing, "ParentMissing"))?;
        crate::errors::require(
            parent.is_dir(),
            ErrorCode::ParentMissing,
            "父目录不存在，不会自动建树",
        )?;
        parent.canonicalize()?.join(
            checked
                .file_name()
                .ok_or_else(|| crate::errors::error(ErrorCode::WrongType, "WrongType"))?,
        )
    };
    Ok(absolute
        .strip_prefix(root)?
        .to_string_lossy()
        .replace('\\', "/"))
}
