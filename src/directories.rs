//! A native picker runs in an owned helper process, separate from model commands.
use crate::errors;
use crate::errors::ErrorCode;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Directory,
    File,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PickRequest {
    pub id: String,
    pub kind: Kind,
    #[serde(default)]
    pub initial: String,
    #[serde(default)]
    pub session_id: Option<String>,
}

#[derive(Clone, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PickResult {
    Selecting { id: String },
    Selected { id: String, path: PathBuf },
    Cancelled { id: String },
    Failed { id: String, message: String },
}

#[derive(Default)]
pub struct Picker {
    pub active: Option<String>,
    pub results: std::collections::VecDeque<(String, PickResult)>,
}

pub enum OpenAction {
    Open,
    Reveal,
    Choose,
}

pub fn open_in_system(path: &std::path::Path, action: OpenAction) -> anyhow::Result<()> {
    let metadata = std::fs::metadata(path)
        .map_err(|_| errors::error(ErrorCode::NotFound, "文件或目录已不存在。"))?;
    crate::errors::require(
        metadata.is_file() || metadata.is_dir(),
        ErrorCode::InvalidPath,
        "请选择文件或目录。",
    )?;
    #[cfg(windows)]
    {
        use std::os::windows::{ffi::OsStrExt, process::CommandExt};
        let path = path.to_string_lossy();
        let display = if let Some(unc) = path.strip_prefix(r"\\?\UNC\") {
            format!(r"\\{unc}")
        } else {
            path.strip_prefix(r"\\?\").unwrap_or(&path).to_owned()
        };
        if matches!(action, OpenAction::Reveal) && metadata.is_file() {
            // Explorer expects /select followed by a quoted filename in the same argument.
            crate::errors::require(
                !display.contains('"'),
                ErrorCode::InvalidPath,
                "文件名含有非法字符。",
            )?;
            std::process::Command::new(std::env::var_os("WINDIR").map_or_else(
                || PathBuf::from(r"C:\Windows\explorer.exe"),
                |root| PathBuf::from(root).join("explorer.exe"),
            ))
            .raw_arg(format!("/select,\"{display}\""))
            .spawn()?;
        } else {
            let wide =
                |value: &std::ffi::OsStr| value.encode_wide().chain([0]).collect::<Vec<u16>>();
            let operation = wide(std::ffi::OsStr::new(
                if matches!(action, OpenAction::Choose) {
                    "openas"
                } else {
                    "open"
                },
            ));
            let target = wide(std::ffi::OsStr::new(&display));
            // SAFETY: The NUL-terminated strings remain valid for the call.
            let result = unsafe {
                windows_sys::Win32::UI::Shell::ShellExecuteW(
                    std::ptr::null_mut(),
                    operation.as_ptr(),
                    target.as_ptr(),
                    std::ptr::null(),
                    std::ptr::null(),
                    1,
                )
            };
            crate::errors::require(
                result as isize > 32,
                ErrorCode::FileOpenFailed,
                "Windows 无法打开此路径。",
            )?;
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = action;
        Err(errors::error(
            ErrorCode::FileOpenUnavailable,
            "此操作需要 Windows。",
        ))
    }
}

pub fn native(kind: Kind, initial: String) -> anyhow::Result<()> {
    #[cfg(windows)]
    {
        let parent = window::PickerWindow::new()?;
        let initial = PathBuf::from(initial);
        let mut picker = rfd::FileDialog::new()
            .set_parent(&parent)
            .set_title(match kind {
                Kind::Directory => "选择项目文件夹",
                Kind::File => "打开项目文件",
            });
        if initial.is_dir() {
            picker = picker.set_directory(initial);
        }
        let path = match kind {
            Kind::Directory => picker.pick_folder(),
            Kind::File => picker.pick_file(),
        };
        println!("{}", serde_json::to_string(&path)?);
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = (kind, initial);
        Err(errors::error(
            ErrorCode::PickerUnavailable,
            "系统目录选择器目前只支持 Windows，请输入路径。",
        ))
    }
}

#[cfg(windows)]
mod window {
    use raw_window_handle::{
        DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle, Win32WindowHandle,
        WindowHandle,
    };
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    };

    // A hidden topmost parent keeps the picker in front without borrowing or disabling
    // another process's browser window. The parent dies with the picker helper.
    pub struct PickerWindow(HWND);

    impl PickerWindow {
        pub fn new() -> anyhow::Result<Self> {
            let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
            // SAFETY: STATIC is a system window class; its name is terminated and live.
            // This thread owns the resulting hidden window until Drop.
            let handle = unsafe {
                CreateWindowExW(
                    WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
                    class.as_ptr(),
                    std::ptr::null(),
                    0,
                    0,
                    0,
                    0,
                    0,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null(),
                )
            };
            anyhow::ensure!(
                !handle.is_null(),
                "无法创建文件选择窗口：{}",
                std::io::Error::last_os_error()
            );
            Ok(Self(handle))
        }
    }

    impl HasWindowHandle for PickerWindow {
        fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
            let value =
                std::num::NonZeroIsize::new(self.0 as isize).ok_or(HandleError::Unavailable)?;
            // SAFETY: the handle is owned by this thread and outlives the borrowed handle.
            Ok(unsafe { WindowHandle::borrow_raw(Win32WindowHandle::new(value).into()) })
        }
    }

    impl HasDisplayHandle for PickerWindow {
        fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
            Ok(DisplayHandle::windows())
        }
    }

    impl Drop for PickerWindow {
        fn drop(&mut self) {
            // SAFETY: the owning thread destroys its own unique window after the dialog.
            unsafe {
                DestroyWindow(self.0);
            }
        }
    }
}

pub async fn start(
    app: std::sync::Arc<crate::application::Application>,
    request: PickRequest,
) -> anyhow::Result<PickResult> {
    crate::errors::require(
        !request.id.is_empty()
            && request.id.len() <= 80
            && request
                .id
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || ch == '-'),
        ErrorCode::InvalidPickerId,
        "目录选择请求无效",
    )?;
    let initial = if let Some(id) = &request.session_id {
        app.session(id)
            .await?
            .owner
            .lock()
            .await
            .project
            .to_string_lossy()
            .into_owned()
    } else {
        request.initial.clone()
    };
    let mut owner = app.picker.lock().await;
    if let Some((_, result)) = owner.results.iter().find(|(id, _)| *id == request.id) {
        return Ok(result.clone());
    }
    if let Some(active) = &owner.active {
        if *active == request.id {
            return Ok(PickResult::Selecting { id: active.clone() });
        }
        return Err(errors::error(
            ErrorCode::PickerBusy,
            "已有文件选择窗口打开，请完成或取消后再试。",
        ));
    }
    let root = if matches!(request.kind, Kind::File) {
        Some(
            app.session(
                request
                    .session_id
                    .as_deref()
                    .ok_or_else(|| errors::error(ErrorCode::MissingProject, "请先选择项目。"))?,
            )
            .await?
            .owner
            .lock()
            .await
            .project
            .clone(),
        )
    } else {
        None
    };
    owner.active = Some(request.id.clone());
    drop(owner);
    let id = request.id.clone();
    tokio::spawn(async move {
        let result = pick(&app, request.kind, initial, root).await;
        let result = match result {
            Ok(Some(path)) => PickResult::Selected {
                id: id.clone(),
                path,
            },
            Ok(None) => PickResult::Cancelled { id: id.clone() },
            Err(error) => PickResult::Failed {
                id: id.clone(),
                message: crate::files::error_result(&error)["error"]["message"]
                    .as_str()
                    .unwrap_or("无法打开系统选择器，请使用输入路径。")
                    .to_owned(),
            },
        };
        let mut owner = app.picker.lock().await;
        owner.active = None;
        owner.results.push_back((id, result));
        while owner.results.len() > 32 {
            owner.results.pop_front();
        }
    });
    Ok(PickResult::Selecting { id: request.id })
}

async fn pick(
    app: &crate::application::Application,
    kind: Kind,
    initial: String,
    root: Option<PathBuf>,
) -> anyhow::Result<Option<PathBuf>> {
    let mut command = tokio::process::Command::new(std::env::current_exe()?);
    command
        .arg("--native-picker")
        .arg(match kind {
            Kind::Directory => "directory",
            Kind::File => "file",
        })
        .arg("--picker-initial")
        .arg(initial)
        .kill_on_drop(true)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    #[cfg(windows)]
    command.creation_flags(0x0800_0000 | 0x0000_0004);
    let child = command.spawn()?;
    #[cfg(windows)]
    let _tree = crate::managed_process::ProcessTree::attach(&child)?;
    let output = tokio::select! {
        _ = app.shutdown.cancelled() => return Err(errors::error(ErrorCode::Stopping, "文件选择已取消。")),
        result = child.wait_with_output() => result?,
    };
    crate::errors::require(
        output.status.success(),
        ErrorCode::PickerFailed,
        "无法打开系统选择器，请使用输入路径",
    )?;
    let path: Option<PathBuf> = serde_json::from_slice(&output.stdout)?;
    let Some(path) = path else { return Ok(None) };
    if let Some(root) = root {
        let canonical = path.canonicalize()?;
        let relative = canonical
            .strip_prefix(&root)
            .map_err(|_| errors::error(ErrorCode::OutsideProject, "请选择当前项目内的文件。"))?;
        // Selection validates only the sandbox and file type. Decoding and preview size
        // belong to the document reader, not to the Windows chooser.
        let checked = crate::files::resolve_path(&root, &relative.to_string_lossy())?;
        crate::errors::require(
            checked.is_file(),
            ErrorCode::WrongType,
            "请选择项目中的普通文件",
        )?;
        Ok(Some(relative.to_path_buf()))
    } else {
        Ok(Some(errors::project_path(&path.to_string_lossy())?))
    }
}
