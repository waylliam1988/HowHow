//! Project boundaries, reparse classification, file versions and atomic replacement.
use super::*;
pub fn atomic_write_path(path: &Path, bytes: &[u8], create_only: bool) -> anyhow::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| anyhow::anyhow!("ParentMissing: 文件没有父目录"))?;
    anyhow::ensure!(
        parent.is_dir(),
        "ParentMissing: 父目录不存在，请先选择已存在目录"
    );
    let permissions = match std::fs::metadata(path) {
        Ok(metadata) => {
            anyhow::ensure!(metadata.is_file(), "WrongType: 不能替换目录或特殊文件");
            anyhow::ensure!(
                !metadata.permissions().readonly(),
                "PermissionDenied: 目标文件为只读"
            );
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
        temporary
            .persist_noclobber(path)
            .map_err(|error| anyhow::anyhow!("AlreadyExistsOrWriteFailed: {error}"))?;
    } else {
        temporary
            .persist(path)
            .map_err(|error| anyhow::anyhow!("AtomicWriteFailed: {error}"))?;
    }
    Ok(())
}

pub fn resolve_path(root: &Path, relative: &str) -> anyhow::Result<PathBuf> {
    anyhow::ensure!(
        !relative.is_empty()
            && !relative.contains(['\0', ':'])
            && !relative.starts_with(['/', '\\']),
        "OutsideProject: 请使用项目内相对路径"
    );
    let path = Path::new(relative);
    let mut current = root.to_owned();
    for component in path.components() {
        match component {
            Component::CurDir => continue,
            Component::Normal(name) => {
                let name_text = name
                    .to_str()
                    .ok_or_else(|| anyhow::anyhow!("InvalidPath"))?;
                let stem = name_text
                    .split('.')
                    .next()
                    .unwrap_or("")
                    .to_ascii_uppercase();
                let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
                    || ((stem.starts_with("COM") || stem.starts_with("LPT"))
                        && stem.len() == 4
                        && matches!(stem.as_bytes()[3], b'1'..=b'9'));
                anyhow::ensure!(
                    !reserved
                        && !name_text.ends_with(['.', ' '])
                        && !name_text
                            .chars()
                            .any(|ch| ch < ' ' || "<>\"|?*".contains(ch)),
                    "InvalidPath: Windows 保留路径或名称"
                );
                current.push(name);
                if let Ok(metadata) = std::fs::symlink_metadata(&current) {
                    anyhow::ensure!(
                        !is_link(&current, &metadata)?,
                        "LinkRejected: 不通过链接或 junction 访问文件"
                    );
                }
            }
            _ => anyhow::bail!("OutsideProject: 不允许越界、绝对路径或设备路径"),
        }
    }
    if current.exists() {
        anyhow::ensure!(
            current.canonicalize()?.starts_with(root),
            "OutsideProject: 路径越界"
        );
    }
    Ok(current)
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
        anyhow::ensure!(
            success != 0,
            "ReparseTagUnavailable: 无法核对文件重解析标记：{}",
            std::io::Error::last_os_error()
        );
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
    anyhow::ensure!(metadata.is_file(), "WrongType: 目标不是普通文件");
    anyhow::ensure!(
        metadata.len() <= MAX_FILE_BYTES as u64,
        "FileTooLarge: 单文件限制为 8 MiB，请缩小本次操作"
    );
    let file = std::fs::File::open(path)?;
    let mut bytes = Vec::new();
    file.take((MAX_FILE_BYTES + 1) as u64)
        .read_to_end(&mut bytes)?;
    anyhow::ensure!(
        bytes.len() <= MAX_FILE_BYTES,
        "FileTooLarge: 文件在读取时增长"
    );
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
            .ok_or_else(|| anyhow::anyhow!("ParentMissing"))?;
        anyhow::ensure!(parent.is_dir(), "ParentMissing: 父目录不存在，不会自动建树");
        parent.canonicalize()?.join(
            checked
                .file_name()
                .ok_or_else(|| anyhow::anyhow!("WrongType"))?,
        )
    };
    Ok(absolute
        .strip_prefix(root)?
        .to_string_lossy()
        .replace('\\', "/"))
}
