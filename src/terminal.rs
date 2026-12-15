//! Operator-controlled ConPTY terminals; separate from model command approval.
use crate::errors::ErrorCode;
use crate::{application::Application, http::ApiResult};
use axum::{
    Json, Router,
    extract::{Path, Query, State},
    routing::{get, post, put},
};
use base64::Engine;
use portable_pty::{CommandBuilder, MasterPty, PtySize};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, VecDeque},
    io::{Read, Write},
    path::{Path as FsPath, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

#[derive(Clone, Debug, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum TerminalState {
    Running,
    Exited { code: u32 },
    Failed { message: String },
    Closing,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ReaderDrain {
    Running,
    Eof,
    Error,
}

struct Output {
    digest: Sha256,
    start: u64,
    data: VecDeque<u8>,
    head: Vec<u8>,
}
struct Terminal {
    id: String,
    session: String,
    title: Mutex<String>,
    pid: u32,
    agent: std::sync::atomic::AtomicBool,
    input_owner: Mutex<Option<InputOwner>>,
    master: Mutex<Option<Box<dyn MasterPty + Send>>>,
    writer: Mutex<Option<Box<dyn Write + Send>>>,
    state: Mutex<TerminalState>,
    output: Mutex<Output>,
    reader_done: tokio::sync::watch::Receiver<ReaderDrain>,
    #[cfg(windows)]
    tree: crate::managed_process::ProcessTree,
}
impl Terminal {
    fn is_active(&self) -> bool {
        self.state
            .lock()
            .is_ok_and(|state| matches!(*state, TerminalState::Running | TerminalState::Closing))
    }
}
struct InputOwner {
    client: uuid::Uuid,
    seen: Instant,
}

fn owns_input(owner: &Option<InputOwner>, client: Option<uuid::Uuid>) -> bool {
    match owner {
        Some(owner) => {
            Some(owner.client) == client && owner.seen.elapsed() <= Duration::from_secs(8)
        }
        None => client.is_none(),
    }
}
#[derive(Default)]
pub struct Registry {
    items: Mutex<HashMap<String, Arc<Terminal>>>,
    creation: tokio::sync::Mutex<()>,
}
impl Registry {
    pub fn is_active(&self) -> bool {
        self.items
            .lock()
            .is_ok_and(|items| items.values().any(|item| item.is_active()))
    }
    pub async fn stop(&self) {
        let _creation = self.creation.lock().await;
        self.close_all();
    }
    fn close_all(&self) {
        if let Ok(items) = self.items.lock() {
            for item in items.values() {
                #[cfg(windows)]
                let _ = item.tree.terminate_now();
            }
        }
    }
    fn find(&self, id: &str) -> anyhow::Result<Arc<Terminal>> {
        self.items
            .lock()
            .map_err(|_| crate::errors::error(ErrorCode::TerminalStore, "终端状态不可用"))?
            .get(id)
            .cloned()
            .ok_or_else(|| {
                crate::errors::error(
                    ErrorCode::TerminalNotFound,
                    "终端已结束或服务已重启，请新建终端",
                )
            })
    }
}
impl Drop for Registry {
    fn drop(&mut self) {
        self.close_all();
    }
}

pub fn routes() -> Router<Arc<Application>> {
    Router::new()
        .route("/api/terminal-shells", get(list_shells))
        .route("/api/sessions/{id}/terminals", get(list).post(create))
        .route("/api/terminals/{id}", get(read_output).put(rename))
        .route("/api/terminals/{id}/claim", post(claim))
        .route("/api/terminals/{id}/input", post(input))
        .route("/api/terminals/{id}/size", put(resize))
        .route("/api/terminals/{id}/close", post(close))
}

async fn list(State(app): State<Arc<Application>>, Path(id): Path<String>) -> ApiResult {
    app.session(&id).await?;
    let items = app
        .terminals
        .items
        .lock()
        .map_err(|_| crate::errors::error(ErrorCode::TerminalStore, "终端状态不可用"))?;
    let rows:Vec<_>=items.values().filter(|item|item.session==id).map(|item|json!({"id":item.id,"title":item.title.lock().ok().as_deref(),"state":item.state.lock().ok().as_deref()})).collect();
    Ok(Json(json!({"terminals":rows})))
}
#[derive(Deserialize)]
struct NewTerminal {
    #[serde(default)]
    cwd: String,
    #[serde(default)]
    shell: Shell,
    client: Option<uuid::Uuid>,
}

#[derive(Clone, Copy, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Shell {
    #[default]
    Default,
    Pwsh,
    #[serde(rename = "windows_power_shell")]
    Legacy,
    Cmd,
}

struct InstalledShell {
    id: Shell,
    title: &'static str,
    path: PathBuf,
}

fn installed_shells(default: &FsPath) -> Vec<InstalledShell> {
    let shell_title = |path: &FsPath| {
        if path
            .file_name()
            .is_some_and(|name| name.eq_ignore_ascii_case("pwsh.exe"))
        {
            "PowerShell 7"
        } else {
            "Windows PowerShell"
        }
    };
    let mut result = vec![InstalledShell {
        id: Shell::Default,
        title: shell_title(default),
        path: default.to_owned(),
    }];
    if let Some(root) = std::env::var_os("SystemRoot") {
        let system = PathBuf::from(root).join("System32");
        for (id, title, path) in [
            (
                Shell::Legacy,
                "Windows PowerShell",
                system.join("WindowsPowerShell/v1.0/powershell.exe"),
            ),
            (Shell::Cmd, "命令提示符", system.join("cmd.exe")),
        ] {
            if path.is_file() && result[0].title != title {
                result.push(InstalledShell { id, title, path });
            }
        }
    }
    if let Some(root) = std::env::var_os("ProgramFiles") {
        let path = PathBuf::from(root).join("PowerShell/7/pwsh.exe");
        if path.is_file() && result[0].title != "PowerShell 7" {
            result.push(InstalledShell {
                id: Shell::Pwsh,
                title: "PowerShell 7",
                path,
            });
        }
    }
    result
}

async fn list_shells(State(app): State<Arc<Application>>) -> ApiResult {
    let rows: Vec<_> = installed_shells(&app.shell.executable)
        .into_iter()
        .map(|shell| json!({"id":shell.id,"title":shell.title}))
        .collect();
    Ok(Json(json!({"shells":rows})))
}
async fn create(
    State(app): State<Arc<Application>>,
    Path(id): Path<String>,
    Json(request): Json<NewTerminal>,
) -> ApiResult {
    let owner = app.session(&id).await?.owner.lock().await.clone();
    crate::errors::require(
        owner.experience.permission != Some(crate::experience::PermissionPreset::ReadOnly),
        ErrorCode::ReadOnly,
        "当前会话为只读权限，请先调整权限再打开终端",
    )?;
    let root = crate::files::resolve_path(
        &owner.project,
        if request.cwd.is_empty() {
            "."
        } else {
            &request.cwd
        },
    )?;
    let shell = installed_shells(&app.shell.executable)
        .into_iter()
        .find(|shell| shell.id == request.shell)
        .ok_or_else(|| {
            crate::errors::error(ErrorCode::ShellNotFound, "此 Shell 已不可用，请重新选择。")
        })?;
    let mut command = CommandBuilder::new(console_path(&shell.path));
    if shell.id != Shell::Cmd {
        command.args(["-NoLogo", "-NoExit"]);
    }
    command.cwd(console_path(&root));
    let terminal = launch(
        &app,
        id,
        shell.title.to_owned(),
        command,
        request.client,
        None,
    )
    .await?;
    Ok(Json(
        json!({"id":terminal.id,"title":terminal.title.lock().ok().as_deref()}),
    ))
}

async fn launch(
    app: &Application,
    session: String,
    title: String,
    command: CommandBuilder,
    client: Option<uuid::Uuid>,
    gate: Option<PathBuf>,
) -> anyhow::Result<Arc<Terminal>> {
    let _creation = app.terminals.creation.lock().await;
    crate::errors::require(
        !app.shutdown.is_cancelled(),
        ErrorCode::Stopping,
        "服务正在退出，无法打开终端",
    )?;
    {
        let mut items = app
            .terminals
            .items
            .lock()
            .map_err(|_| crate::errors::error(ErrorCode::TerminalStore, "终端状态不可用"))?;
        if items.len() >= 128 {
            items.retain(|_, item| item.is_active());
        }
        crate::errors::require(
            items.len() < 128
                && items
                    .values()
                    .filter(|item| item.session == session && item.is_active())
                    .count()
                    < 16,
            ErrorCode::TooManyTerminals,
            "请先关闭不再使用的终端（每会话最多 16 个活动终端）",
        )?;
    }
    let terminal = tokio::task::spawn_blocking(move || -> anyhow::Result<Arc<Terminal>> {
        let pair = portable_pty::native_pty_system().openpty(PtySize {
            rows: 30,
            cols: 100,
            pixel_width: 0,
            pixel_height: 0,
        })?;
        let mut reader = pair.master.try_clone_reader()?;
        let writer = pair.master.take_writer()?;
        let mut child = pair.slave.spawn_command(command)?;
        drop(pair.slave);
        #[cfg(windows)]
        let tree = match child
            .process_id()
            .ok_or_else(|| crate::errors::error(ErrorCode::TerminalProcess, "无法确定终端进程"))
            .and_then(crate::managed_process::ProcessTree::attach_running)
        {
            Ok(tree) => tree,
            Err(error) => {
                let _ = child.kill();
                return Err(error);
            }
        };
        let pid = child.process_id().unwrap_or_default();
        let agent = gate.is_some();
        if let Some(gate) = gate
            && let Err(error) = std::fs::write(gate, [])
        {
            let _ = child.kill();
            return Err(error.into());
        }
        let (reader_done_tx, reader_done) = tokio::sync::watch::channel(ReaderDrain::Running);
        let terminal = Arc::new(Terminal {
            id: uuid::Uuid::new_v4().to_string(),
            session,
            title: Mutex::new(title),
            pid,
            agent: std::sync::atomic::AtomicBool::new(agent),
            input_owner: Mutex::new(client.map(|client| InputOwner {
                client,
                seen: Instant::now(),
            })),
            master: Mutex::new(Some(pair.master)),
            writer: Mutex::new(Some(writer)),
            state: Mutex::new(TerminalState::Running),
            output: Mutex::new(Output {
                digest: Sha256::new(),
                start: 0,
                data: VecDeque::new(),
                head: Vec::new(),
            }),
            reader_done,
            #[cfg(windows)]
            tree,
        });
        let output = terminal.clone();
        std::thread::spawn(move || {
            let mut buffer = [0u8; 8192];
            let mut initial_cursor_query = agent;
            let mut drain = ReaderDrain::Eof;
            loop {
                match reader.read(&mut buffer) {
                    Ok(0) => break,
                    Ok(count) => {
                        let mut chunk = &buffer[..count];
                        if initial_cursor_query && let Some(rest) = chunk.strip_prefix(b"\x1b[6n") {
                            if let Ok(mut writer) = output.writer.lock()
                                && let Some(writer) = writer.as_mut()
                            {
                                let _ = writer.write_all(b"\x1b[1;1R");
                                let _ = writer.flush();
                            }
                            chunk = rest;
                        }
                        initial_cursor_query = false;
                        if let Ok(mut target) = output.output.lock() {
                            if agent {
                                target.digest.update(chunk);
                            }
                            target.data.extend(chunk);
                            if target.data.len() > 1024 * 1024 {
                                if agent && target.start == 0 {
                                    // Keep lookahead for UTF-8 characters crossing the preview limit.
                                    target.head = target
                                        .data
                                        .iter()
                                        .copied()
                                        .take(crate::managed_process::PREVIEW_HEAD_BYTES + 3)
                                        .collect();
                                }
                                let remove = target.data.len() - 1024 * 1024;
                                target.data.drain(..remove);
                                target.start += remove as u64;
                            }
                        } else {
                            drain = ReaderDrain::Error;
                        }
                    }
                    Err(error) => {
                        drain = ReaderDrain::Error;
                        if let Ok(mut state) = output.state.lock()
                            && matches!(*state, TerminalState::Running)
                        {
                            *state = TerminalState::Failed {
                                message: error.to_string(),
                            };
                        }
                        break;
                    }
                }
            }
            let _ = reader_done_tx.send(drain);
        });
        let status = terminal.clone();
        std::thread::spawn(move || {
            let result = child.wait();
            if let Ok(mut state) = status.state.lock() {
                *state = match result {
                    Ok(result) => TerminalState::Exited {
                        code: result.exit_code(),
                    },
                    Err(error) => TerminalState::Failed {
                        message: error.to_string(),
                    },
                };
            }
        });
        Ok(terminal)
    })
    .await??;
    app.terminals
        .items
        .lock()
        .map_err(|_| crate::errors::error(ErrorCode::TerminalStore, "终端状态不可用"))?
        .insert(terminal.id.clone(), terminal.clone());
    Ok(terminal)
}
#[derive(Deserialize)]
struct Offset {
    #[serde(default)]
    offset: u64,
    client: Option<uuid::Uuid>,
}
async fn read_output(
    State(app): State<Arc<Application>>,
    Path(id): Path<String>,
    Query(request): Query<Offset>,
) -> ApiResult {
    let terminal = app.terminals.find(&id)?;
    let agent = terminal.agent.load(std::sync::atomic::Ordering::Acquire);
    let writable = {
        let mut owner = terminal
            .input_owner
            .lock()
            .map_err(|_| crate::errors::error(ErrorCode::TerminalInput, "输入暂不可用"))?;
        if !agent
            && let Some(client) = request.client
            && owner.as_ref().is_none_or(|owner| {
                owner.client == client || owner.seen.elapsed() > Duration::from_secs(8)
            })
        {
            *owner = Some(InputOwner {
                client,
                seen: Instant::now(),
            });
        }
        !agent && owns_input(&owner, request.client)
    };
    let output = terminal
        .output
        .lock()
        .map_err(|_| crate::errors::error(ErrorCode::TerminalOutput, "输出暂不可用"))?;
    let start = request
        .offset
        .max(output.start)
        .min(output.start + output.data.len() as u64);
    let index = (start - output.start) as usize;
    let bytes: Vec<_> = output
        .data
        .iter()
        .skip(index)
        .take(65536)
        .copied()
        .collect();
    Ok(Json(
        json!({"id":id,"title":terminal.title.lock().ok().as_deref(),"writable":writable,"agent":agent,"state":terminal.state.lock().ok().as_deref(),"data":base64::engine::general_purpose::STANDARD.encode(&bytes),"offset":start,"next":start+bytes.len()as u64,"truncated":request.offset<output.start}),
    ))
}
#[derive(Deserialize)]
struct Input {
    data: String,
    client: Option<uuid::Uuid>,
}
#[derive(Deserialize)]
struct Claim {
    client: uuid::Uuid,
}
async fn claim(
    State(app): State<Arc<Application>>,
    Path(id): Path<String>,
    Json(request): Json<Claim>,
) -> ApiResult {
    let terminal = app.terminals.find(&id)?;
    *terminal
        .input_owner
        .lock()
        .map_err(|_| crate::errors::error(ErrorCode::TerminalInput, "输入暂不可用"))? =
        Some(InputOwner {
            client: request.client,
            seen: Instant::now(),
        });
    terminal
        .agent
        .store(false, std::sync::atomic::Ordering::Release);
    Ok(Json(json!({"writable":true})))
}

#[derive(Deserialize)]
struct Rename {
    title: String,
}
async fn rename(
    State(app): State<Arc<Application>>,
    Path(id): Path<String>,
    Json(request): Json<Rename>,
) -> ApiResult {
    let title = request.title.trim();
    crate::errors::require(
        !title.is_empty() && title.chars().count() <= 100 && !title.contains(char::is_control),
        ErrorCode::InvalidTitle,
        "请输入 1 至 100 个字符的终端名称。",
    )?;
    let terminal = app.terminals.find(&id)?;
    *terminal
        .title
        .lock()
        .map_err(|_| crate::errors::error(ErrorCode::TerminalStore, "终端状态不可用"))? =
        title.to_owned();
    Ok(Json(json!({"title":title})))
}
async fn input(
    State(app): State<Arc<Application>>,
    Path(id): Path<String>,
    Json(request): Json<Input>,
) -> ApiResult {
    crate::errors::require(
        request.data.len() <= 64 * 1024,
        ErrorCode::TerminalInput,
        "一次输入最多 64 KiB",
    )?;
    let terminal = app.terminals.find(&id)?;
    let permission = app
        .session(&terminal.session)
        .await?
        .owner
        .lock()
        .await
        .experience
        .permission
        .clone();
    crate::errors::require(
        permission != Some(crate::experience::PermissionPreset::ReadOnly),
        ErrorCode::ReadOnly,
        "当前会话为只读权限，不能向终端发送输入",
    )?;
    tokio::task::spawn_blocking(move || -> anyhow::Result<()> {
        let owner = terminal
            .input_owner
            .lock()
            .map_err(|_| crate::errors::error(ErrorCode::TerminalInput, "输入暂不可用"))?;
        crate::errors::require(
            !terminal.agent.load(std::sync::atomic::Ordering::Acquire)
                && owns_input(&owner, request.client),
            ErrorCode::TerminalInputOwned,
            "另一个窗口正在输入，请先接管输入。",
        )?;
        let mut writer = terminal
            .writer
            .lock()
            .map_err(|_| crate::errors::error(ErrorCode::TerminalInput, "输入暂不可用"))?;
        let writer = writer.as_mut().ok_or_else(|| {
            crate::errors::error(ErrorCode::TerminalInput, "终端已关闭，无法输入")
        })?;
        writer.write_all(request.data.as_bytes())?;
        writer.flush()?;
        Ok(())
    })
    .await??;
    Ok(Json(json!({"accepted":true})))
}
#[derive(Deserialize)]
struct Size {
    cols: u16,
    rows: u16,
    client: Option<uuid::Uuid>,
}
async fn resize(
    State(app): State<Arc<Application>>,
    Path(id): Path<String>,
    Json(size): Json<Size>,
) -> ApiResult {
    crate::errors::require(
        (2..=500).contains(&size.cols) && (2..=500).contains(&size.rows),
        ErrorCode::TerminalSize,
        "行列范围为 2–500",
    )?;
    let terminal = app.terminals.find(&id)?;
    tokio::task::spawn_blocking(move || -> anyhow::Result<()> {
        let owner = terminal
            .input_owner
            .lock()
            .map_err(|_| crate::errors::error(ErrorCode::TerminalInput, "输入暂不可用"))?;
        crate::errors::require(
            !terminal.agent.load(std::sync::atomic::Ordering::Acquire)
                && owns_input(&owner, size.client),
            ErrorCode::TerminalInputOwned,
            "另一个窗口正在输入，请先接管输入。",
        )?;
        let master = terminal
            .master
            .lock()
            .map_err(|_| crate::errors::error(ErrorCode::TerminalSize, "终端暂不可用"))?;
        if let Some(master) = master.as_ref() {
            master.resize(PtySize {
                cols: size.cols,
                rows: size.rows,
                pixel_width: 0,
                pixel_height: 0,
            })?;
        }
        Ok(())
    })
    .await??;
    Ok(Json(json!({"resized":true})))
}
async fn close(State(app): State<Arc<Application>>, Path(id): Path<String>) -> ApiResult {
    let terminal = app.terminals.find(&id)?;
    if let Ok(mut state) = terminal.state.lock()
        && matches!(*state, TerminalState::Running)
    {
        *state = TerminalState::Closing;
    }
    #[cfg(windows)]
    terminal.tree.stop_and_wait().await?;
    Ok(Json(json!({"closed":true})))
}

pub async fn run_agent(
    app: &Application,
    handle: &crate::session::SessionHandle,
    id: &crate::approval::CommandId,
    binding: &crate::approval::CommandBinding,
    cancel: &tokio_util::sync::CancellationToken,
) -> anyhow::Result<crate::managed_process::ProcessResult> {
    use crate::approval::{CommandState, OutputProgress};
    use crate::managed_process::{ProcessOutcome, ProcessResult};
    let gate = tempfile::tempdir_in(&app.data_dir)?;
    let ready = gate.path().join("ready");
    let gate_path = console_path(&ready).to_string_lossy().replace('\'', "''");
    let script = format!(
        "$howhowDeadline = [DateTime]::UtcNow.AddSeconds(10); while (-not [IO.File]::Exists('{gate_path}')) {{ if ([DateTime]::UtcNow -ge $howhowDeadline) {{ exit 125 }}; Start-Sleep -Milliseconds 35 }}\n{}",
        binding.command,
    );
    let mut invocation = CommandBuilder::new(console_path(&binding.shell.executable));
    invocation.args([
        "-NoLogo",
        "-NoProfile",
        "-EncodedCommand",
        &crate::shell::encode_command(&script),
    ]);
    invocation.cwd(console_path(&binding.cwd));
    crate::errors::require(!cancel.is_cancelled(), ErrorCode::Cancelled, "已停止")?;
    let terminal = launch(
        app,
        binding.session_id.0.clone(),
        "PowerShell".into(),
        invocation,
        None,
        Some(ready),
    )
    .await?;
    {
        let mut owner = handle.owner.lock().await;
        if let Some(record) = owner.commands.iter_mut().find(|record| record.id == *id) {
            record.terminal_id = Some(terminal.id.clone());
            record.state = CommandState::Running { pid: terminal.pid };
        }
        if let Err(error) = app.publish(handle, &owner).await {
            eprintln!("保存终端状态失败：{error:#}");
        }
    }
    let outcome = loop {
        let state = terminal
            .state
            .lock()
            .map_err(|_| crate::errors::error(ErrorCode::TerminalStore, "TerminalStore"))?
            .clone();
        match state {
            TerminalState::Exited { code } => {
                break ProcessOutcome::Exited {
                    code: Some(code as i32),
                };
            }
            TerminalState::Failed { message } => {
                return Err(crate::errors::error(
                    ErrorCode::TerminalOutput,
                    message.to_string(),
                ));
            }
            _ => {}
        }
        let stop = tokio::select! {
            _ = cancel.cancelled() => Some(ProcessOutcome::Cancelled),
            _ = tokio::time::sleep(Duration::from_millis(35)) => None,
        };
        if let Some(outcome) = stop {
            break outcome;
        }
    };
    if matches!(outcome, ProcessOutcome::Cancelled)
        && let Ok(mut state) = terminal.state.lock()
        && matches!(*state, TerminalState::Running)
    {
        *state = TerminalState::Closing;
    }
    #[cfg(windows)]
    terminal.tree.stop_and_wait().await?;
    // Close the PTY handles to trigger EOF on ConPTY, then wait briefly for the reader thread to drain.
    let closer = terminal.clone();
    let close_pty = tokio::task::spawn_blocking(move || {
        if let Ok(mut writer) = closer.writer.lock() {
            writer.take();
        }
        if let Ok(mut master) = closer.master.lock() {
            master.take();
        }
    });
    let drained_cleanly = wait_for_reader_drain(
        terminal.reader_done.clone(),
        close_pty,
        Duration::from_millis(500),
    )
    .await;
    let output = {
        let output = terminal
            .output
            .lock()
            .map_err(|_| crate::errors::error(ErrorCode::TerminalOutput, "TerminalOutput"))?;
        let bytes: Vec<_> = output.data.iter().copied().collect();
        let text = String::from_utf8_lossy(&bytes).into_owned();
        let mut start = text.len().saturating_sub(8192);
        while !text.is_char_boundary(start) {
            start += 1;
        }
        let preview_head = if output.start != 0 {
            Some(
                crate::managed_process::preview_head(&String::from_utf8_lossy(&output.head))
                    .to_owned(),
            )
        } else if start != 0 {
            Some(crate::managed_process::preview_head(&text).to_owned())
        } else {
            None
        };
        (
            OutputProgress {
                sha256: drained_cleanly.then(|| output.digest.clone().finalize().into()),
                received_bytes: output.start + bytes.len() as u64,
                saved_bytes: text.len() as u64,
                tail: text[start..].to_owned(),
                preview_head,
                truncated: output.start != 0,
                ..OutputProgress::default()
            },
            text,
        )
    };
    tokio::fs::create_dir_all(&app.output_dir).await?;
    tokio::fs::write(crate::shell::log_path(app, id), output.1).await?;
    Ok(ProcessResult {
        outcome,
        output: output.0,
    })
}

async fn wait_for_reader_drain(
    mut reader_done: tokio::sync::watch::Receiver<ReaderDrain>,
    close_pty: impl std::future::Future<Output = Result<(), tokio::task::JoinError>>,
    timeout: Duration,
) -> bool {
    tokio::time::timeout(timeout, async {
        let _ = close_pty.await;
        reader_done
            .wait_for(|state| *state != ReaderDrain::Running)
            .await
            .is_ok_and(|state| *state == ReaderDrain::Eof)
    })
    .await
    .unwrap_or(false)
}

// PowerShell treats verbatim drive paths as UNC paths during module discovery.
// The sandbox has already resolved the path before it reaches the process boundary.
pub(crate) fn console_path(path: &std::path::Path) -> std::path::PathBuf {
    let path = path.to_string_lossy();
    if let Some(unc) = path.strip_prefix(r"\\?\UNC\") {
        return std::path::PathBuf::from(format!(r"\\{unc}"));
    }
    std::path::PathBuf::from(path.strip_prefix(r"\\?\").unwrap_or(&path))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn reader_drain_only_accepts_clean_eof_within_timeout() {
        let (tx, rx) = tokio::sync::watch::channel(ReaderDrain::Running);
        let _ = tx.send(ReaderDrain::Eof);
        assert!(wait_for_reader_drain(rx, async { Ok(()) }, Duration::from_millis(50)).await);

        let (tx, rx) = tokio::sync::watch::channel(ReaderDrain::Running);
        let _ = tx.send(ReaderDrain::Error);
        assert!(!wait_for_reader_drain(rx, async { Ok(()) }, Duration::from_millis(50)).await);

        let (tx, rx) = tokio::sync::watch::channel(ReaderDrain::Running);
        drop(tx);
        assert!(!wait_for_reader_drain(rx, async { Ok(()) }, Duration::from_millis(50)).await);

        let (_tx, rx) = tokio::sync::watch::channel(ReaderDrain::Running);
        assert!(!wait_for_reader_drain(rx, async { Ok(()) }, Duration::from_millis(20)).await);
    }

    #[test]
    fn console_paths_keep_unc_identity_and_unicode_without_verbatim_drive_prefix() {
        assert_eq!(
            console_path(std::path::Path::new(r"\\?\C:\工作区 空格")),
            std::path::PathBuf::from(r"C:\工作区 空格")
        );
        assert_eq!(
            console_path(std::path::Path::new(r"\\?\UNC\server\share\项目")),
            std::path::PathBuf::from(r"\\server\share\项目")
        );
    }
}
