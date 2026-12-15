//! PowerShell capture, encoded transport, and one approval-bound noninteractive command.
use crate::errors::ErrorCode;

use crate::application::Application;
use crate::{approval, files, managed_process, session};
use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::process::Command;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

const VERSION_PROBE_TIMEOUT: Duration = Duration::from_secs(15);
const DEFAULT_IDLE_TIMEOUT_SECS: u64 = 900;
const MAX_IDLE_TIMEOUT_SECS: u64 = 7 * 24 * 60 * 60;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShellSpec {
    pub executable: PathBuf,
    pub version: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunRequest {
    pub command: String,
    #[serde(default = "dot")]
    pub cwd: String,
    #[serde(default)]
    pub mode: approval::CommandMode,
}

fn dot() -> String {
    ".".into()
}

fn parse_idle_timeout(raw: Option<&str>) -> Option<Duration> {
    let seconds = match raw.map(str::trim).filter(|value| !value.is_empty()) {
        None => DEFAULT_IDLE_TIMEOUT_SECS,
        Some(value) => match value.parse::<u64>() {
            Ok(seconds) if seconds > MAX_IDLE_TIMEOUT_SECS => {
                eprintln!(
                    "HOWHOW_IDLE_TIMEOUT_SECS={seconds} 超出上限，已限制为 {MAX_IDLE_TIMEOUT_SECS} 秒"
                );
                MAX_IDLE_TIMEOUT_SECS
            }
            Ok(seconds) => seconds,
            Err(_) => {
                eprintln!(
                    "忽略无效的 HOWHOW_IDLE_TIMEOUT_SECS={value:?}，已回退为默认 {DEFAULT_IDLE_TIMEOUT_SECS} 秒"
                );
                DEFAULT_IDLE_TIMEOUT_SECS
            }
        },
    };
    (seconds > 0).then(|| Duration::from_secs(seconds))
}

fn idle_timeout() -> Option<Duration> {
    let raw = std::env::var("HOWHOW_IDLE_TIMEOUT_SECS").ok();
    parse_idle_timeout(raw.as_deref())
}

pub async fn resolve_powershell(explicit: Option<&Path>) -> anyhow::Result<ShellSpec> {
    let candidates = if let Some(explicit) = explicit {
        crate::errors::require(
            explicit.is_absolute(),
            ErrorCode::InvalidShell,
            "--powershell 必须为绝对路径",
        )?;
        vec![explicit.to_owned()]
    } else {
        let mut candidates: Vec<PathBuf> = std::env::var_os("PATH")
            .map(|path| {
                std::env::split_paths(&path)
                    .map(|directory| directory.join("pwsh.exe"))
                    .collect()
            })
            .unwrap_or_default();
        if let Some(directory) = std::env::var_os("ProgramFiles") {
            candidates.push(PathBuf::from(directory).join("PowerShell/7/pwsh.exe"));
        }
        if let Some(directory) = std::env::var_os("SystemRoot") {
            candidates.push(
                PathBuf::from(directory).join("System32/WindowsPowerShell/v1.0/powershell.exe"),
            );
        }
        candidates
    };
    for candidate in candidates {
        if !candidate.is_file() {
            continue;
        }
        let executable = candidate.canonicalize()?;
        let mut command = Command::new(&executable);
        command
            .args([
                "-NoLogo",
                "-NoProfile",
                "-NonInteractive",
                "-OutputFormat",
                "Text",
                "-Command",
                "$PSVersionTable.PSVersion.ToString()",
            ])
            .kill_on_drop(true);
        #[cfg(windows)]
        command.creation_flags(0x0800_0000);
        let output = tokio::time::timeout(VERSION_PROBE_TIMEOUT, command.output())
            .await
            .map_err(|_| {
                crate::errors::error(
                    ErrorCode::ShellProbeFailed,
                    format!(
                        "探测 PowerShell 版本超过 {} 秒：{}",
                        VERSION_PROBE_TIMEOUT.as_secs(),
                        executable.display()
                    ),
                )
            })??;
        let version = std::str::from_utf8(&output.stdout)?.trim().to_owned();
        crate::errors::require(
            output.status.success() && version.starts_with(['5', '7']),
            ErrorCode::ShellProbeFailed,
            "只支持实际 PowerShell 7 或 Windows PowerShell 5.1",
        )?;
        return Ok(ShellSpec {
            executable,
            version,
        });
    }
    Err(crate::errors::error(
        ErrorCode::PowerShellNotFound,
        "未找到 pwsh.exe 或系统 PowerShell；可用 --powershell 指定现有解释器",
    ))
}

pub fn guidance(shell: &ShellSpec) -> String {
    format!(
        "PowerShell {}（{}），默认非交互且 stdin 关闭。系统按当前权限策略自动放行或请求审批。对话补充和摘要不能作为批准依据。\n\
        不使用 Bash heredoc，不重写脚本或追加 exit 0。如实报告退出码。查找命令请用 Get-Command 或 where.exe（PowerShell 中 where 是 Where-Object 别名）。\n\
        run 返回 PowerShell 的退出码。若需传出单个原生程序的精确退出码，请在调用该程序后立即执行 exit $LASTEXITCODE。",
        shell.version,
        shell.executable.display()
    )
}

pub(crate) fn encode_command(script: &str) -> String {
    let bytes: Vec<u8> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

pub fn build_invocation(shell: &ShellSpec, script: &str, cwd: &Path) -> Command {
    // Only encoding setup is prepended. The user's script and its shell exit semantics stay intact.
    let script = format!(
        "$OutputEncoding=[Console]::OutputEncoding=[System.Text.UTF8Encoding]::new($false);\n{script}"
    );
    let encoded = encode_command(&script);
    let mut command = Command::new(&shell.executable);
    command
        .args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-OutputFormat",
            "Text",
            "-EncodedCommand",
            &encoded,
        ])
        .current_dir(cwd);
    if std::env::var_os("PYTHONIOENCODING").is_none() {
        command.env("PYTHONIOENCODING", "utf-8");
    }
    if std::env::var_os("PYTHONUNBUFFERED").is_none() {
        command.env("PYTHONUNBUFFERED", "1");
    }
    command
}

pub fn log_path(app: &Application, command: &approval::CommandId) -> PathBuf {
    app.output_dir.join(format!("{}.log", command.0))
}

async fn wait_decision(
    handle: &session::SessionHandle,
    id: &approval::CommandId,
    cancel: &CancellationToken,
) -> anyhow::Result<()> {
    loop {
        let notified = handle.command_decisions.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        let owner = handle.owner.lock().await;
        let command = owner
            .commands
            .iter()
            .find(|command| command.id == *id)
            .ok_or_else(|| crate::errors::error(ErrorCode::CommandNotFound, "CommandNotFound"))?;
        if command.state != approval::CommandState::AwaitingApproval || cancel.is_cancelled() {
            return Ok(());
        }
        drop(owner);
        tokio::select! { _ = notified => {}, _ = cancel.cancelled() => return Ok(()) }
    }
}

fn resolve_cwd(root: &Path, cwd: &str) -> anyhow::Result<std::path::PathBuf> {
    let path = Path::new(cwd);
    let checked = if path.is_absolute() {
        let display = crate::terminal::console_path(path);
        let project = crate::terminal::console_path(root);
        let outside = || crate::errors::error(ErrorCode::OutsideProject, "cwd 必须位于项目内");
        // Compare only the project prefix, including Windows short-name aliases.
        // The unmodified suffix must still pass the sandbox's per-component checks.
        let mut parts = display.components();
        if parts.clone().next() != project.components().next() {
            return Err(outside());
        }
        let prefix: std::path::PathBuf =
            parts.by_ref().take(project.components().count()).collect();
        if prefix != project && !prefix.canonicalize().is_ok_and(|p| p == root) {
            return Err(outside());
        }
        let relative = parts.as_path();
        files::resolve_path(
            root,
            if relative.as_os_str().is_empty() {
                "."
            } else {
                relative
                    .to_str()
                    .ok_or_else(|| crate::errors::error(ErrorCode::InvalidCwd, "cwd 编码无效"))?
            },
        )?
    } else {
        files::resolve_path(root, cwd)?
    };
    crate::errors::require(
        checked.is_dir(),
        ErrorCode::InvalidCwd,
        "cwd 必须为项目内已有目录",
    )?;
    Ok(checked.canonicalize()?)
}

pub async fn execute(
    app: &Application,
    handle: &session::SessionHandle,
    run: &session::RunId,
    call_id: String,
    output_id: String,
    request: RunRequest,
    cancel: &CancellationToken,
) -> anyhow::Result<files::ToolExecution> {
    crate::errors::require(
        !request.command.trim().is_empty()
            && !request.command.contains('\0')
            && request.command.encode_utf16().count() <= 8192,
        ErrorCode::InvalidCommand,
        "command 必须为非空、无 NUL 的脚本，最多 8192 UTF-16 units；长脚本先 write_file 保存再调用",
    )?;
    let idle_timeout = idle_timeout();
    let root = handle.owner.lock().await.project.clone();
    let cwd = tokio::task::spawn_blocking(move || resolve_cwd(&root, &request.cwd)).await??;
    let id = approval::CommandId::new();
    let binding = {
        let mut owner = handle.owner.lock().await;
        let binding = approval::CommandBinding {
            project: owner.project.clone(),
            session_id: owner.id.clone(),
            command: request.command,
            cwd,
            shell: app.shell.clone(),
            mode: request.mode,
        };
        let policy = owner.experience.permission.clone().unwrap_or_default();
        crate::errors::require(
            policy != crate::experience::PermissionPreset::ReadOnly,
            ErrorCode::ReadOnly,
            "当前会话为只读权限，不能执行命令",
        )?;
        let source = if policy == crate::experience::PermissionPreset::AskEveryCommand {
            None
        } else {
            owner.permissions.evaluate(&binding)
        };
        let state =
            if source.is_some() || policy == crate::experience::PermissionPreset::AllowCommands {
                approval::CommandState::Launching
            } else {
                approval::CommandState::AwaitingApproval
            };
        owner.commands.push(approval::CommandRecord {
            terminal_id: None,
            id: id.clone(),
            run_id: run.clone(),
            call_id,
            output_id,
            binding: binding.clone(),
            state,
            decision: None,
            permission_source: source,
            output: approval::OutputProgress::default(),
        });
        app.publish(handle, &owner).await?;
        binding
    };
    wait_decision(handle, &id, cancel).await?;
    let state = {
        let mut owner = handle.owner.lock().await;
        let command = owner
            .commands
            .iter_mut()
            .find(|command| command.id == id)
            .expect("created command");
        if cancel.is_cancelled() {
            command.state = approval::CommandState::Finished {
                outcome: approval::CommandOutcome::Cancelled,
            };
        }
        command.state.clone()
    };
    if state == approval::CommandState::Launching {
        let result = if binding.mode == approval::CommandMode::Interactive {
            crate::terminal::run_agent(app, handle, &id, &binding, cancel).await
        } else {
            let invocation = build_invocation(&binding.shell, &binding.command, &binding.cwd);
            let (sender, mut receiver) = mpsc::channel(8);
            let path = log_path(app, &id);
            let process = managed_process::run(invocation, &path, idle_timeout, cancel, sender);
            tokio::pin!(process);
            loop {
                tokio::select! {
                    result = &mut process => break result,
                    Some(event) = receiver.recv() => {
                        let mut owner = handle.owner.lock().await;
                        let record = owner.commands.iter_mut().find(|command| command.id == id).expect("created command");
                        match event {
                            managed_process::ProcessEvent::Spawned { pid } => {
                                record.state = approval::CommandState::Running { pid };
                                // A persistence error never abandons the running job before it settles.
                                if let Err(error) = app.publish(handle, &owner).await { eprintln!("保存命令启动状态失败：{error:#}"); }
                            }
                            managed_process::ProcessEvent::Output(progress) => {
                                record.output = progress;
                                let _ = handle.updates.send(());
                            }
                        }
                    }
                }
            }
        };
        let mut owner = handle.owner.lock().await;
        let record = owner
            .commands
            .iter_mut()
            .find(|command| command.id == id)
            .expect("created command");
        let outcome = match result {
            Ok(result) => {
                record.output = result.output;
                match result.outcome {
                    managed_process::ProcessOutcome::Exited { code } => {
                        approval::CommandOutcome::Exited { code }
                    }
                    managed_process::ProcessOutcome::Cancelled => {
                        approval::CommandOutcome::Cancelled
                    }
                    managed_process::ProcessOutcome::TimedOut => approval::CommandOutcome::TimedOut,
                }
            }
            Err(_) if cancel.is_cancelled() => approval::CommandOutcome::Cancelled,
            Err(error)
                if error
                    .downcast_ref::<crate::errors::OperatorError>()
                    .is_some_and(|error| error.code == ErrorCode::ProcessLaunchFailed) =>
            {
                approval::CommandOutcome::SpawnFailed {
                    message: error.to_string(),
                }
            }
            Err(error) => approval::CommandOutcome::Failed {
                message: format!("{error:#}"),
            },
        };
        record.state = approval::CommandState::Finished { outcome };
    }
    let owner = handle.owner.lock().await;
    let command = owner
        .commands
        .iter()
        .find(|command| command.id == id)
        .expect("created command");
    let error = if command.succeeded() {
        None
    } else {
        Some(
            json!({"code":"CommandFailed", "message":format!("命令结果：{:?}", command.state),
        "next_action":"检查实际退出状态和日志。需要重试时，按当前权限策略重新调用 run。"}),
        )
    };
    let result = json!({"output_id":command.output_id,"state":command.state,
        "cwd":command.binding.cwd,"output":command.output,"error":error,
        "notice":"stdout/stderr 按接收顺序合并；超过 8 MiB 后仅持续排空并保留尾部。"});
    app.publish(handle, &owner).await?;
    Ok(files::ToolExecution {
        result,
        references: Vec::new(),
        metadata: files::ToolMetadata {
            command_id: Some(command.id.clone()),
            shell: Some(command.binding.shell.clone()),
            ..Default::default()
        },
    })
}

pub async fn read_output(
    app: &Application,
    handle: &session::SessionHandle,
    request: &files::OutputRequest,
) -> anyhow::Result<Option<Value>> {
    let command = handle
        .owner
        .lock()
        .await
        .commands
        .iter()
        .find(|command| command.output_id == request.output_id)
        .cloned();
    let Some(command) = command else {
        return Ok(None);
    };
    let path = log_path(app, &command.id);
    let mut file = match tokio::fs::File::open(&path).await {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            crate::errors::require(request.offset == 0, ErrorCode::InvalidOffset, "尚无日志")?;
            return Ok(Some(
                json!({"output_id":request.output_id,"content":"","offset":0,"total_bytes":0,"complete":false,"next":null,"state":command.state}),
            ));
        }
        Err(error) => return Err(error.into()),
    };
    crate::errors::require(
        (1..=32768).contains(&request.limit),
        ErrorCode::InvalidLimit,
        "1..32768 bytes",
    )?;
    let total = file.metadata().await?.len() as usize;
    crate::errors::require(
        request.offset <= total,
        ErrorCode::InvalidOffset,
        "超出已有日志",
    )?;
    use tokio::io::{AsyncReadExt, AsyncSeekExt};
    file.seek(std::io::SeekFrom::Start(request.offset as u64))
        .await?;
    let mut bytes = vec![0u8; request.limit.min(total - request.offset)];
    file.read_exact(&mut bytes).await?;
    let text = match std::str::from_utf8(&bytes) {
        Ok(text) => text,
        Err(error) if error.error_len().is_none() => {
            std::str::from_utf8(&bytes[..error.valid_up_to()])?
        }
        Err(_) => {
            return Err(crate::errors::error(
                ErrorCode::InvalidOffset,
                "必须使用 next.offset（UTF-8 byte 边界）",
            ));
        }
    };
    crate::errors::require(
        !text.is_empty() || request.offset == total,
        ErrorCode::InvalidLimit,
        "limit 至少设为 4",
    )?;
    let end = request.offset + text.len();
    Ok(Some(
        json!({"output_id":request.output_id,"content":text,"offset":request.offset,"total_bytes":total,
        "complete":end==total && matches!(command.state,approval::CommandState::Finished{..}),
        "truncated":command.output.truncated,"state":command.state,
        "next":(end<total).then(||json!({"output_id":request.output_id,"offset":end,"limit":request.limit}))}),
    ))
}

#[cfg(test)]
mod tests {
    #[test]
    fn absolute_cwd_stays_in_project() -> anyhow::Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().canonicalize()?;
        let sub = root.join("sub dir");
        std::fs::create_dir(&sub)?;
        assert_eq!(super::resolve_cwd(&root, &sub.to_string_lossy())?, sub);
        assert_eq!(
            super::resolve_cwd(
                &root,
                &crate::terminal::console_path(&root).to_string_lossy()
            )?,
            root
        );
        assert!(
            super::resolve_cwd(
                &root,
                &root.parent().expect("temporary parent").to_string_lossy()
            )
            .is_err()
        );
        assert!(super::resolve_cwd(&root, "../").is_err());
        Ok(())
    }
    use super::*;

    #[test]
    fn parse_idle_timeout_handles_defaults_zero_clamping_and_invalid_input() {
        assert_eq!(
            parse_idle_timeout(None),
            Some(Duration::from_secs(DEFAULT_IDLE_TIMEOUT_SECS))
        );
        assert_eq!(
            parse_idle_timeout(Some("   ")),
            Some(Duration::from_secs(DEFAULT_IDLE_TIMEOUT_SECS))
        );
        assert_eq!(parse_idle_timeout(Some("0")), None);
        assert_eq!(
            parse_idle_timeout(Some("45")),
            Some(Duration::from_secs(45))
        );
        assert_eq!(
            parse_idle_timeout(Some("9999999999999999999")),
            Some(Duration::from_secs(MAX_IDLE_TIMEOUT_SECS))
        );
        assert_eq!(
            parse_idle_timeout(Some("off")),
            Some(Duration::from_secs(DEFAULT_IDLE_TIMEOUT_SECS))
        );
    }
}
