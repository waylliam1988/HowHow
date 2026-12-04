use anyhow::Context;
use howhow::server::{Options, Server, ServerControl, parse_launch};
use include_dir::{Dir, include_dir};
use std::{path::PathBuf, ptr::null, time::Duration};
use tao::{
    dpi::LogicalSize,
    event::{Event, WindowEvent},
    event_loop::{ControlFlow, EventLoop, EventLoopBuilder},
    platform::{run_return::EventLoopExtRunReturn, windows::WindowExtWindows},
    window::{Window, WindowBuilder},
};
use url::Url;
use windows_sys::Win32::{
    Foundation::HWND,
    System::LibraryLoader::GetModuleHandleW,
    UI::{Shell::ShellExecuteW, WindowsAndMessaging::*},
};
use wry::{NewWindowResponse, WebContext, WebView, WebViewBuilder};

static UI: Dir<'static> = include_dir!("$CARGO_MANIFEST_DIR/../ui");

fn embedded_asset(name: &str) -> Option<&'static [u8]> {
    UI.get_file(name).map(|asset| asset.contents())
}

enum DesktopEvent {
    Activity(bool),
    DraftFlushed,
    Stopped,
}

#[derive(PartialEq, Eq)]
enum ClosePhase {
    Open,
    Checking,
    SavingDraft,
    Stopping,
}

const FLUSH_DRAFT: &str = r#"
(() => {
    const done = () => window.ipc.postMessage('howhow:draft-flushed');
    window.addEventListener('howhow:draft-flushed', done, {once: true});
    const event = new Event('howhow:flush-draft', {cancelable: true});
    if (window.dispatchEvent(event)) done();
})();
"#;

pub fn run() -> anyhow::Result<()> {
    let Some(mut options) = parse_launch()? else {
        return Ok(());
    };
    configure_data(&mut options)?;
    let runtime = tokio::runtime::Runtime::new()?;
    let mut event_loop = EventLoopBuilder::<DesktopEvent>::with_user_event().build();
    let mut server = runtime.block_on(Server::start(options, Some(embedded_asset)))?;
    let control = server.control();
    let mut profile = WebContext::new(Some(control.data_dir().join("webview")));
    let (window, webview) = match create_window(&event_loop, &control, &mut profile) {
        Ok(surface) => surface,
        Err(error) => {
            control.shutdown();
            runtime.block_on(server.wait())?;
            return Err(error);
        }
    };

    let proxy = event_loop.create_proxy();
    let stop_proxy = proxy.clone();
    let stopped = runtime.spawn(async move {
        let result = server.wait().await;
        let _ = stop_proxy.send_event(DesktopEvent::Stopped);
        result
    });
    let mut close = ClosePhase::Open;
    window.set_visible(true);
    event_loop.run_return(|event, _, flow| {
        *flow = ControlFlow::Wait;
        match event {
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } if close == ClosePhase::Open => {
                close = ClosePhase::Checking;
                let proxy = proxy.clone();
                let control = control.clone();
                runtime.spawn(async move {
                    let _ = proxy.send_event(DesktopEvent::Activity(control.is_busy().await));
                });
            }
            Event::UserEvent(DesktopEvent::Activity(busy)) => {
                let hwnd = window.hwnd() as HWND;
                if busy && !confirm_close(hwnd) {
                    close = ClosePhase::Open;
                } else {
                    close = ClosePhase::SavingDraft;
                    window.set_title("HowHow · 正在退出");
                    if webview.evaluate_script(FLUSH_DRAFT).is_ok() {
                        let proxy = proxy.clone();
                        runtime.spawn(async move {
                            tokio::time::sleep(Duration::from_secs(2)).await;
                            let _ = proxy.send_event(DesktopEvent::DraftFlushed);
                        });
                    } else {
                        let _ = proxy.send_event(DesktopEvent::DraftFlushed);
                    }
                }
            }
            Event::UserEvent(DesktopEvent::DraftFlushed) if close == ClosePhase::SavingDraft => {
                close = ClosePhase::Stopping;
                control.shutdown();
            }
            Event::UserEvent(DesktopEvent::Stopped) => *flow = ControlFlow::Exit,
            _ => {}
        }
    });
    drop(webview);
    drop(window);
    drop(profile);
    control.shutdown();
    runtime.block_on(stopped)??;
    Ok(())
}

fn configure_data(options: &mut Options) -> anyhow::Result<()> {
    if options.data_dir.is_some() {
        return Ok(());
    }
    let exe = std::env::current_exe()?;
    let portable = exe
        .parent()
        .context("无法确定 HowHow 程序目录")?
        .join("data");
    let data = if portable.join("howhow.sqlite3").try_exists()? {
        portable
    } else {
        PathBuf::from(
            std::env::var_os("LOCALAPPDATA")
                .context("无法定位用户数据目录，请用 --data-dir 指定可写目录。")?,
        )
        .join("HowHow")
    };
    options.data_dir = Some(data);
    Ok(())
}

fn create_window(
    target: &EventLoop<DesktopEvent>,
    server: &ServerControl,
    profile: &mut WebContext,
) -> anyhow::Result<(Window, WebView)> {
    let window = WindowBuilder::new()
        .with_title("HowHow")
        .with_visible(false)
        .with_inner_size(LogicalSize::new(1240, 860))
        .build(target)?;
    set_icon(window.hwnd() as HWND);
    let url = Url::parse(&server.url())?;
    let origin = url.origin();
    let ipc_origin = origin.clone();
    let proxy = target.create_proxy();
    let webview = WebViewBuilder::new_with_web_context(profile)
        .with_url(url.as_str())
        .with_ipc_handler(move |request| {
            if request.body() == "howhow:draft-flushed"
                && Url::parse(&request.uri().to_string())
                    .is_ok_and(|url| url.origin() == ipc_origin)
            {
                let _ = proxy.send_event(DesktopEvent::DraftFlushed);
            }
        })
        .with_navigation_handler(move |destination| {
            let Ok(url) = Url::parse(&destination) else {
                return false;
            };
            if url.scheme() == "http"
                && url.origin() == origin
                && url.username().is_empty()
                && url.password().is_none()
            {
                return true;
            }
            if url.origin() != origin {
                open_external(&url);
            }
            false
        })
        .with_new_window_req_handler(|destination, _| {
            if let Ok(url) = Url::parse(&destination) {
                open_external(&url);
            }
            NewWindowResponse::Deny
        })
        .build(&window)
        .context("无法打开 HowHow 窗口。请确认已安装 Microsoft Edge WebView2 Runtime。");
    Ok((window, webview?))
}

fn set_icon(hwnd: HWND) {
    // SAFETY: Resource 1 is the icon in this executable. LoadIconW returns a shared handle.
    unsafe {
        let module = GetModuleHandleW(null());
        let icon = LoadIconW(module, std::ptr::without_provenance(1));
        if !icon.is_null() {
            SendMessageW(hwnd, WM_SETICON, ICON_BIG as usize, icon as isize);
            SendMessageW(hwnd, WM_SETICON, ICON_SMALL as usize, icon as isize);
        }
    }
}

fn open_external(url: &Url) {
    if matches!(url.scheme(), "http" | "https")
        && url.username().is_empty()
        && url.password().is_none()
    {
        let target = wide(url.as_str());
        // SAFETY: The URI is a NUL-terminated string and lives for the duration of the call.
        unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                null(),
                target.as_ptr(),
                null(),
                null(),
                SW_SHOWNORMAL,
            )
        };
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

fn message(hwnd: HWND, text: &str, flags: MESSAGEBOX_STYLE) -> MESSAGEBOX_RESULT {
    let text = wide(text);
    let title = wide("HowHow");
    // SAFETY: Both strings are NUL-terminated. The optional HWND belongs to the current window.
    unsafe { MessageBoxW(hwnd, text.as_ptr(), title.as_ptr(), flags) }
}

fn confirm_close(hwnd: HWND) -> bool {
    message(
        hwnd,
        "仍有任务或终端在运行。关闭将停止这些工作并退出 HowHow。确定关闭吗？",
        MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2,
    ) == IDYES
}

pub fn show_error(text: &str) {
    message(std::ptr::null_mut(), text, MB_OK | MB_ICONERROR);
}
