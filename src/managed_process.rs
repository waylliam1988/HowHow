//! Noninteractive processes: suspended job assignment, drained pipes and confirmed tree shutdown.
use crate::errors::ErrorCode;

use crate::approval::OutputProgress;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, Command};
use tokio::sync::mpsc;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

const MAX_LOG_BYTES: usize = 8 * 1024 * 1024;
const MAX_TAIL_BYTES: usize = 8192;
const LINE_BUFFER_BYTES: usize = 8192;
const IDLE_CPU_THRESHOLD_100NS: u64 = 5_000_000;
const IDLE_IO_THRESHOLD_BYTES: u64 = 4096;
const MIN_WATCHDOG_POLL_INTERVAL: Duration = Duration::from_millis(250);
const MAX_WATCHDOG_POLL_INTERVAL: Duration = Duration::from_secs(30);
pub(crate) const PREVIEW_HEAD_BYTES: usize = 2048;
pub(crate) const PREVIEW_TAIL_BYTES: usize = MAX_TAIL_BYTES - PREVIEW_HEAD_BYTES;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct ActivitySnapshot {
    cpu_100ns: u64,
    io_bytes: u64,
}

impl ActivitySnapshot {
    fn advanced_since(self, before: Self) -> bool {
        self.cpu_100ns.saturating_sub(before.cpu_100ns) >= IDLE_CPU_THRESHOLD_100NS
            || self.io_bytes.saturating_sub(before.io_bytes) >= IDLE_IO_THRESHOLD_BYTES
    }
}

fn watchdog_poll_interval(idle_timeout: Duration) -> Duration {
    (idle_timeout / 4)
        .clamp(MIN_WATCHDOG_POLL_INTERVAL, MAX_WATCHDOG_POLL_INTERVAL)
        .min(idle_timeout)
}

fn next_deadline(now: Instant, interval: Option<Duration>) -> Option<Instant> {
    interval.and_then(|window| now.checked_add(window))
}

pub(crate) fn preview_head(text: &str) -> &str {
    &text[..text.floor_char_boundary(PREVIEW_HEAD_BYTES.min(text.len()))]
}

pub enum ProcessEvent {
    Spawned { pid: u32 },
    Output(OutputProgress),
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ProcessOutcome {
    Exited { code: Option<i32> },
    Cancelled,
    TimedOut,
}

pub struct ProcessResult {
    pub outcome: ProcessOutcome,
    pub output: OutputProgress,
}

#[derive(Clone, Copy)]
enum Pipe {
    Stdout,
    Stderr,
}

struct Chunk {
    pipe: Pipe,
    text: String,
    source_bytes: usize,
    encoding_loss: bool,
}

fn tail_push(tail: &mut String, text: &str) {
    tail.push_str(text);
    if tail.len() > MAX_TAIL_BYTES {
        let mut start = tail.len() - MAX_TAIL_BYTES;
        while !tail.is_char_boundary(start) {
            start += 1;
        }
        tail.drain(..start);
    }
}

#[cfg(windows)]
fn legacy_output_encoding() -> Option<&'static encoding_rs::Encoding> {
    use windows_sys::Win32::Globalization::GetACP;

    let code_page = unsafe { GetACP() };
    match code_page {
        65001 => None,
        932 => Some(encoding_rs::SHIFT_JIS),
        936 => Some(encoding_rs::GBK),
        949 => Some(encoding_rs::EUC_KR),
        950 => Some(encoding_rs::BIG5),
        _ => encoding_rs::Encoding::for_label(format!("windows-{code_page}").as_bytes()),
    }
}

#[cfg(not(windows))]
fn legacy_output_encoding() -> Option<&'static encoding_rs::Encoding> {
    None
}

fn decode_output(
    decoder: &mut encoding_rs::Decoder,
    bytes: &[u8],
    text: &mut String,
    end: bool,
) -> anyhow::Result<bool> {
    // decode_to_string writes into spare capacity and does not grow the string.
    text.reserve(bytes.len() * 3 + 16);
    let (_, consumed, loss) = decoder.decode_to_string(bytes, text, end);
    crate::errors::require(
        consumed == bytes.len(),
        ErrorCode::OutputDecodeFailed,
        "OutputDecodeFailed",
    )?;
    Ok(loss)
}

struct OutputLines {
    fallback: &'static encoding_rs::Encoding,
    pending: Vec<u8>,
    long_line: Option<encoding_rs::Decoder>,
}

impl OutputLines {
    fn new(fallback: &'static encoding_rs::Encoding) -> Self {
        Self {
            fallback,
            pending: Vec::new(),
            long_line: None,
        }
    }

    fn push(&mut self, bytes: &[u8], text: &mut String, eof: bool) -> anyhow::Result<bool> {
        let mut loss = false;
        for mut part in bytes.split_inclusive(|byte| matches!(byte, b'\r' | b'\n')) {
            let ends_line = part
                .last()
                .is_some_and(|byte| matches!(byte, b'\r' | b'\n'));
            if self.long_line.is_none() {
                if self.pending.is_empty() {
                    let ascii = part.iter().take_while(|byte| byte.is_ascii()).count();
                    text.push_str(std::str::from_utf8(&part[..ascii])?);
                    part = &part[ascii..];
                }
                let count = part.len().min(LINE_BUFFER_BYTES - self.pending.len());
                self.pending.extend_from_slice(&part[..count]);
                part = &part[count..];
                if ends_line && part.is_empty() {
                    loss |= self.finish_line(text);
                } else if self.pending.len() == LINE_BUFFER_BYTES {
                    // Keep the same decoder for the rest of this long line, including incomplete
                    // characters across the buffer limit and subsequent reads.
                    let encoding = match std::str::from_utf8(&self.pending) {
                        Err(error) if error.error_len().is_some() => self.fallback,
                        _ => encoding_rs::UTF_8,
                    };
                    let mut decoder = encoding.new_decoder_without_bom_handling();
                    loss |= decode_output(&mut decoder, &self.pending, text, false)?;
                    self.pending.clear();
                    self.long_line = Some(decoder);
                }
            }
            if let Some(decoder) = &mut self.long_line {
                loss |= decode_output(decoder, part, text, ends_line)?;
                if ends_line {
                    self.long_line = None;
                }
            }
        }
        if eof {
            if let Some(mut decoder) = self.long_line.take() {
                loss |= decode_output(&mut decoder, &[], text, true)?;
            } else {
                loss |= self.finish_line(text);
            }
        }
        Ok(loss)
    }

    fn finish_line(&mut self, text: &mut String) -> bool {
        let mut loss = false;
        match std::str::from_utf8(&self.pending) {
            Ok(line) => text.push_str(line),
            Err(_) => {
                let (line, replaced) = self.fallback.decode_without_bom_handling(&self.pending);
                text.push_str(&line);
                loss = replaced;
            }
        }
        self.pending.clear();
        loss
    }
}

async fn drain(
    mut reader: impl AsyncRead + Unpin,
    pipe: Pipe,
    sender: mpsc::Sender<Chunk>,
) -> anyhow::Result<()> {
    let mut decoder = encoding_rs::UTF_8.new_decoder_without_bom_handling();
    let mut lines = legacy_output_encoding().map(OutputLines::new);
    let mut buffer = [0u8; 8192];
    loop {
        let count = reader.read(&mut buffer).await?;
        let mut text = String::with_capacity(count);
        let encoding_loss = match &mut lines {
            Some(lines) => lines.push(&buffer[..count], &mut text, count == 0)?,
            None => decode_output(&mut decoder, &buffer[..count], &mut text, count == 0)?,
        };
        if sender
            .send(Chunk {
                pipe,
                text,
                source_bytes: count,
                encoding_loss,
            })
            .await
            .is_err()
        {
            break;
        }
        if count == 0 {
            break;
        }
    }
    Ok(())
}

async fn append_log(
    log: &mut tokio::fs::File,
    progress: &mut OutputProgress,
    head: &mut String,
    digest: &mut Sha256,
    chunk: Chunk,
) -> anyhow::Result<()> {
    // Include the merged output in log order, even after the saved prefix is full.
    digest.update(chunk.text.as_bytes());
    if progress.saved_bytes == head.len() as u64 && head.len() < PREVIEW_HEAD_BYTES {
        // Once a scalar crosses the limit, retain a contiguous prefix.
        let end = chunk
            .text
            .floor_char_boundary((PREVIEW_HEAD_BYTES - head.len()).min(chunk.text.len()));
        head.push_str(&chunk.text[..end]);
    }
    progress.received_bytes += chunk.source_bytes as u64;
    progress.encoding_loss |= chunk.encoding_loss;
    tail_push(&mut progress.tail, &chunk.text);
    if matches!(chunk.pipe, Pipe::Stderr) {
        tail_push(&mut progress.stderr_tail, &chunk.text);
    }
    if progress.truncated {
        return Ok(());
    }
    let remaining = MAX_LOG_BYTES.saturating_sub(progress.saved_bytes as usize);
    let mut end = remaining.min(chunk.text.len());
    while !chunk.text.is_char_boundary(end) {
        end -= 1;
    }
    if end < chunk.text.len() {
        progress.truncated = true;
    }
    // Once capped, keep the saved prefix contiguous rather than adding later fragments to a gap.
    if end > 0 && progress.saved_bytes < MAX_LOG_BYTES as u64 {
        log.write_all(&chunk.text.as_bytes()[..end]).await?;
        progress.saved_bytes += end as u64;
    }
    Ok(())
}

pub async fn run(
    mut command: Command,
    log_path: &Path,
    idle_timeout: Option<Duration>,
    cancel: &CancellationToken,
    updates: mpsc::Sender<ProcessEvent>,
) -> anyhow::Result<ProcessResult> {
    let parent = log_path
        .parent()
        .ok_or_else(|| crate::errors::error(ErrorCode::OutputPathMissing, "OutputPathMissing"))?;
    tokio::fs::create_dir_all(parent).await?;
    let mut log = tokio::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(log_path)
        .await?;
    if cancel.is_cancelled() {
        return Ok(ProcessResult {
            outcome: ProcessOutcome::Cancelled,
            output: OutputProgress::default(),
        });
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000 | 0x0000_0004); // CREATE_NO_WINDOW | CREATE_SUSPENDED
    let mut child = command.spawn().map_err(|error| {
        crate::errors::error(ErrorCode::ProcessLaunchFailed, format!("{error}"))
    })?;
    let tree = match ProcessTree::attach(&child) {
        Ok(tree) => tree,
        Err(error) => {
            let _ = child.kill().await;
            return Err(error);
        }
    };
    let pid = child
        .id()
        .ok_or_else(|| crate::errors::error(ErrorCode::ProcessIdMissing, "ProcessIdMissing"))?;
    let _ = updates.send(ProcessEvent::Spawned { pid }).await;
    let (sender, mut chunks) = mpsc::channel(32);
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| crate::errors::error(ErrorCode::StdoutMissing, "StdoutMissing"))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| crate::errors::error(ErrorCode::StderrMissing, "StderrMissing"))?;
    let stdout_task = tokio::spawn(drain(stdout, Pipe::Stdout, sender.clone()));
    let stderr_task = tokio::spawn(drain(stderr, Pipe::Stderr, sender));
    let now = Instant::now();
    let poll_interval = idle_timeout.map(watchdog_poll_interval);
    let mut baseline = idle_timeout.and_then(|_| tree.activity());
    let mut last_active = now;
    let mut output_since_sample = false;
    let mut next_check = next_deadline(now, poll_interval);
    let mut progress = OutputProgress::default();
    let mut head = String::new();
    let mut digest = Sha256::new();
    let mut next_publish = now;
    let settled = async {
        let outcome = loop {
            let watchdog = async {
                match next_check {
                    Some(deadline) => tokio::time::sleep_until(deadline).await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                biased;
                _ = cancel.cancelled() => break ProcessOutcome::Cancelled,
                _ = watchdog => {
                    let now = Instant::now();
                    let current = tree.activity();
                    if current.is_none() {
                        eprintln!("查询进程树活动状态失败，暂不触发空闲超时");
                        baseline = None;
                        last_active = now;
                        output_since_sample = false;
                    } else if output_since_sample {
                        baseline = current;
                        output_since_sample = false;
                    } else if let (Some(before), Some(after)) = (baseline, current) {
                        if after.advanced_since(before) {
                            baseline = current;
                            last_active = now;
                        } else if idle_timeout
                            .is_some_and(|window| now.saturating_duration_since(last_active) >= window)
                        {
                            break ProcessOutcome::TimedOut;
                        }
                    } else {
                        baseline = current;
                        last_active = now;
                    }
                    next_check = next_deadline(now, poll_interval);
                }
                status = child.wait() => break ProcessOutcome::Exited { code: status?.code() },
                Some(chunk) = chunks.recv() => {
                    let has_output = chunk.source_bytes > 0;
                    append_log(&mut log, &mut progress, &mut head, &mut digest, chunk).await?;
                    let now = Instant::now();
                    if has_output && idle_timeout.is_some() {
                        last_active = now;
                        output_since_sample = true;
                    }
                    if now >= next_publish {
                        let _ = updates.send(ProcessEvent::Output(progress.clone())).await;
                        next_publish = now + Duration::from_millis(100);
                    }
                }
            }
        };
        Ok::<_, anyhow::Error>(outcome)
    }
    .await;
    // Even a normally exiting parent may leave a background descendant. Stop the whole owned job.
    tree.stop_and_wait().await?;
    let _ = child.wait().await?;
    while let Some(chunk) = chunks.recv().await {
        if let Err(error) = append_log(&mut log, &mut progress, &mut head, &mut digest, chunk).await
        {
            stdout_task.abort();
            stderr_task.abort();
            return Err(error);
        }
    }
    stdout_task.await??;
    stderr_task.await??;
    log.flush().await?;
    if !progress.encoding_loss {
        progress.sha256 = Some(digest.finalize().into());
    }
    // The field is the actual readable log length, including at a multibyte cap boundary.
    progress.saved_bytes = log.metadata().await?.len();
    if progress.truncated || progress.saved_bytes > progress.tail.len() as u64 {
        progress.preview_head = Some(head);
    }
    Ok(ProcessResult {
        outcome: settled?,
        output: progress,
    })
}

#[cfg(windows)]
pub(crate) use windows::ProcessTree;

#[cfg(windows)]
mod windows {
    use super::*;
    use std::io;
    use std::mem;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::Foundation::{HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp;
    use windows_sys::Win32::System::JobObjects;
    use windows_sys::Win32::System::Threading;

    pub struct ProcessTree {
        job: OwnedHandle,
    }

    fn check(result: i32) -> io::Result<()> {
        if result == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }

    fn own(handle: HANDLE) -> io::Result<OwnedHandle> {
        if handle.is_null() || handle == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: this helper is called only with newly acquired, uniquely owned kernel handles.
        Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
    }

    impl ProcessTree {
        pub fn attach_running(pid: u32) -> anyhow::Result<Self> {
            // SAFETY: newly acquired process/job handles are uniquely owned here.
            // Interactive shells accept no user input until this assignment returns.
            unsafe {
                let process = own(Threading::OpenProcess(
                    Threading::PROCESS_SET_QUOTA | Threading::PROCESS_TERMINATE,
                    0,
                    pid,
                ))?;
                let job = own(JobObjects::CreateJobObjectW(
                    std::ptr::null(),
                    std::ptr::null(),
                ))?;
                let mut limits = JobObjects::JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
                limits.BasicLimitInformation.LimitFlags =
                    JobObjects::JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                check(JobObjects::SetInformationJobObject(
                    job.as_raw_handle(),
                    JobObjects::JobObjectExtendedLimitInformation,
                    (&limits as *const JobObjects::JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                    mem::size_of_val(&limits) as u32,
                ))?;
                check(JobObjects::AssignProcessToJobObject(
                    job.as_raw_handle(),
                    process.as_raw_handle(),
                ))?;
                Ok(Self { job })
            }
        }

        pub fn terminate_now(&self) -> anyhow::Result<()> {
            // SAFETY: the job handle remains owned throughout the call.
            unsafe {
                check(JobObjects::TerminateJobObject(self.job.as_raw_handle(), 1))?;
            }
            Ok(())
        }

        pub fn attach(child: &Child) -> anyhow::Result<Self> {
            let pid = child.id().ok_or_else(|| {
                crate::errors::error(ErrorCode::ProcessIdMissing, "ProcessIdMissing")
            })?;
            let process = child.raw_handle().ok_or_else(|| {
                crate::errors::error(ErrorCode::ProcessHandleMissing, "ProcessHandleMissing")
            })?;
            // SAFETY: the child is suspended until job assignment. The handles are owned and live;
            // every pointer below refers to an initialized struct of exactly the supplied size.
            unsafe {
                let job = own(JobObjects::CreateJobObjectW(
                    std::ptr::null(),
                    std::ptr::null(),
                ))?;
                let mut limits = JobObjects::JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
                limits.BasicLimitInformation.LimitFlags =
                    JobObjects::JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                check(JobObjects::SetInformationJobObject(
                    job.as_raw_handle(),
                    JobObjects::JobObjectExtendedLimitInformation,
                    (&limits as *const JobObjects::JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                    mem::size_of_val(&limits) as u32,
                ))?;
                check(JobObjects::AssignProcessToJobObject(
                    job.as_raw_handle(),
                    process,
                ))?;
                let tree = Self { job };
                let snapshot = own(ToolHelp::CreateToolhelp32Snapshot(
                    ToolHelp::TH32CS_SNAPTHREAD,
                    0,
                ))?;
                let mut entry = ToolHelp::THREADENTRY32 {
                    dwSize: mem::size_of::<ToolHelp::THREADENTRY32>() as u32,
                    ..Default::default()
                };
                let mut found = ToolHelp::Thread32First(snapshot.as_raw_handle(), &mut entry);
                while found != 0 {
                    if entry.th32OwnerProcessID == pid {
                        let thread = own(Threading::OpenThread(
                            Threading::THREAD_SUSPEND_RESUME,
                            0,
                            entry.th32ThreadID,
                        ))?;
                        crate::errors::require(
                            Threading::ResumeThread(thread.as_raw_handle()) != u32::MAX,
                            ErrorCode::ResumeFailed,
                            format!("{}", io::Error::last_os_error()),
                        )?;
                        return Ok(tree);
                    }
                    found = ToolHelp::Thread32Next(snapshot.as_raw_handle(), &mut entry);
                }
                Err(crate::errors::error(
                    ErrorCode::SuspendedThreadNotFound,
                    "SuspendedThreadNotFound",
                ))
            }
        }

        pub(super) fn activity(&self) -> Option<ActivitySnapshot> {
            let mut info = JobObjects::JOBOBJECT_BASIC_AND_IO_ACCOUNTING_INFORMATION::default();
            // SAFETY: Query writes into a valid accounting struct with its exact byte size.
            unsafe {
                check(JobObjects::QueryInformationJobObject(
                    self.job.as_raw_handle(),
                    JobObjects::JobObjectBasicAndIoAccountingInformation,
                    (&mut info as *mut JobObjects::JOBOBJECT_BASIC_AND_IO_ACCOUNTING_INFORMATION)
                        .cast(),
                    mem::size_of_val(&info) as u32,
                    std::ptr::null_mut(),
                ))
                .ok()?;
            }
            let cpu_100ns = (info.BasicInfo.TotalUserTime.max(0) as u64)
                .saturating_add(info.BasicInfo.TotalKernelTime.max(0) as u64);
            // Ignore OtherTransferCount because OS/runtime metadata noise can tick while idle.
            let io_bytes = info
                .IoInfo
                .ReadTransferCount
                .saturating_add(info.IoInfo.WriteTransferCount);
            Some(ActivitySnapshot {
                cpu_100ns,
                io_bytes,
            })
        }

        pub async fn stop_and_wait(&self) -> anyhow::Result<()> {
            // SAFETY: the job handle is owned for this entire wait. Breakaway is not enabled.
            unsafe {
                check(JobObjects::TerminateJobObject(self.job.as_raw_handle(), 1))?;
            }
            loop {
                let mut accounting = JobObjects::JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
                // SAFETY: Query writes into a valid accounting struct with its exact byte size.
                unsafe {
                    check(JobObjects::QueryInformationJobObject(
                        self.job.as_raw_handle(),
                        JobObjects::JobObjectBasicAccountingInformation,
                        (&mut accounting
                            as *mut JobObjects::JOBOBJECT_BASIC_ACCOUNTING_INFORMATION)
                            .cast(),
                        mem::size_of_val(&accounting) as u32,
                        std::ptr::null_mut(),
                    ))?;
                }
                if accounting.ActiveProcesses == 0 {
                    return Ok(());
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }
    }
}

#[cfg(not(windows))]
struct ProcessTree;

#[cfg(not(windows))]
impl ProcessTree {
    fn attach(_: &Child) -> anyhow::Result<Self> {
        return Err(crate::errors::error(
            ErrorCode::UnsupportedPlatform,
            "v1 命令管理仅支持 Windows",
        )
        .into());
    }
    fn activity(&self) -> Option<ActivitySnapshot> {
        None
    }
    async fn stop_and_wait(&self) -> anyhow::Result<()> {
        Ok(())
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use crate::shell;
    use std::path::PathBuf;

    #[test]
    fn mixed_output_lines_keep_their_encoding_and_report_real_loss() -> anyhow::Result<()> {
        let mut lines = OutputLines::new(encoding_rs::GBK);
        let mut text = String::new();
        assert!(!lines.push(b"prompt: ", &mut text, false)?);
        assert_eq!(text, "prompt: ");
        assert!(!lines.push("中文\r\n".as_bytes(), &mut text, false)?);
        assert!(!lines.push(b"\xCF\xB5\xCD\xB3", &mut text, false)?);
        assert!(!lines.push(b"\xD5", &mut text, false)?);
        assert!(!lines.push(b"\xD2\r", &mut text, false)?);
        assert_eq!(text, "prompt: 中文\r\n系统找\r");
        assert!(!lines.push(b"\xCF", &mut text, false)?);
        assert!(lines.push(b"", &mut text, true)?);
        assert_eq!(text, "prompt: 中文\r\n系统找\r\u{fffd}");
        Ok(())
    }

    #[test]
    fn long_output_lines_keep_characters_split_at_the_limit() -> anyhow::Result<()> {
        let unicode = "中".repeat(LINE_BUFFER_BYTES / 3 + 2);
        let legacy_characters = LINE_BUFFER_BYTES / 2;
        let mut gbk = b"\xD6\xD0a".to_vec();
        gbk.extend(b"\xD6\xD0".repeat(legacy_characters));
        for (bytes, expected) in [
            (unicode.as_bytes(), unicode.clone()),
            (&gbk[..], format!("中a{}", "中".repeat(legacy_characters))),
        ] {
            let mut lines = OutputLines::new(encoding_rs::GBK);
            let mut text = String::new();
            let (first, rest) = bytes.split_at(LINE_BUFFER_BYTES);
            assert!(!lines.push(first, &mut text, false)?);
            assert!(!lines.push(rest, &mut text, false)?);
            assert!(!lines.push(b"\n", &mut text, false)?);
            assert!(!lines.push("后续\n".as_bytes(), &mut text, true)?);
            assert_eq!(text, format!("{expected}\n后续\n"));
        }
        Ok(())
    }

    async fn execute(
        spec: &shell::ShellSpec,
        script: &str,
        root: &Path,
        idle_timeout: Option<Duration>,
        cancel: &CancellationToken,
    ) -> anyhow::Result<ProcessResult> {
        let (sender, mut receiver) = mpsc::channel(8);
        let drain = tokio::spawn(async move { while receiver.recv().await.is_some() {} });
        let result = run(
            shell::build_invocation(spec, script, root),
            &root.join(format!("{}.log", uuid::Uuid::new_v4())),
            idle_timeout,
            cancel,
            sender,
        )
        .await;
        drain.await?;
        result
    }

    #[tokio::test]
    async fn actual_ps7_and_ps51_handle_unicode_multiline_stderr_and_real_exit()
    -> anyhow::Result<()> {
        let project = tempfile::tempdir()?;
        let root = project.path().join("中文 空格");
        std::fs::create_dir(&root)?;
        let preferred = shell::resolve_powershell(None).await?;
        let legacy = shell::resolve_powershell(Some(
            &PathBuf::from(std::env::var_os("SystemRoot").expect("Windows"))
                .join("System32/WindowsPowerShell/v1.0/powershell.exe"),
        ))
        .await?;
        for spec in [preferred, legacy] {
            let result = execute(&spec,"Write-Output '中文 第一行'\n[Console]::Error.WriteLine('stderr 不是失败')\nWrite-Output (Get-Location).Path\nexit 7",&root,Some(Duration::from_secs(10)),&CancellationToken::new()).await?;
            assert!(matches!(
                result.outcome,
                ProcessOutcome::Exited { code: Some(7) }
            ));
            assert!(
                result.output.tail.contains("中文 第一行"),
                "{}",
                result.output.tail
            );
            assert!(result.output.tail.contains("中文 空格"));
            assert!(result.output.stderr_tail.contains("stderr 不是失败"));
            assert!(!result.output.encoding_loss);
            let result = execute(
                &spec,
                "[Console]::Error.WriteLine('warning only')\nexit 0",
                &root,
                Some(Duration::from_secs(10)),
                &CancellationToken::new(),
            )
            .await?;
            assert!(matches!(
                result.outcome,
                ProcessOutcome::Exited { code: Some(0) }
            ));
        }
        Ok(())
    }

    #[tokio::test]
    async fn timeout_and_cancel_stop_descendants_even_after_the_parent_exits() -> anyhow::Result<()>
    {
        use base64::Engine;
        let spec = shell::resolve_powershell(None).await?;
        for mode in ["cancel", "timeout", "parent-exit"] {
            let project = tempfile::tempdir()?;
            let root = project.path();
            let script = if mode == "timeout" {
                "[IO.File]::WriteAllText('heartbeat.txt', 'started'); Start-Sleep -Seconds 30"
            } else {
                "while ($true) { [IO.File]::AppendAllText('heartbeat.txt', 'tick'); Start-Sleep -Milliseconds 30 }"
            };
            let encoded = base64::engine::general_purpose::STANDARD.encode(
                script
                    .encode_utf16()
                    .flat_map(u16::to_le_bytes)
                    .collect::<Vec<_>>(),
            );
            let parent = format!(
                "Start-Process -FilePath (Get-Process -Id $PID).Path -ArgumentList '-NoProfile','-NonInteractive','-EncodedCommand','{encoded}' -WindowStyle Hidden\n{}",
                if mode == "parent-exit" {
                    "Start-Sleep -Seconds 2\nexit 0"
                } else {
                    "Start-Sleep -Seconds 30"
                }
            );
            let cancel = CancellationToken::new();
            let canceller = if mode == "cancel" {
                let token = cancel.clone();
                let heartbeat = root.join("heartbeat.txt");
                Some(tokio::spawn(async move {
                    let started = Instant::now();
                    while std::fs::metadata(&heartbeat).map_or(true, |metadata| metadata.len() < 8)
                        && started.elapsed() < Duration::from_secs(10)
                    {
                        tokio::time::sleep(Duration::from_millis(30)).await;
                    }
                    token.cancel();
                }))
            } else {
                None
            };
            let result = execute(
                &spec,
                &parent,
                root,
                Some(Duration::from_secs(if mode == "timeout" { 2 } else { 20 })),
                &cancel,
            )
            .await?;
            if let Some(canceller) = canceller {
                canceller.await?;
            }
            assert!(
                root.join("heartbeat.txt").is_file(),
                "descendant never started: {mode}"
            );
            let before = std::fs::read(root.join("heartbeat.txt"))?;
            tokio::time::sleep(Duration::from_millis(200)).await;
            assert_eq!(
                std::fs::read(root.join("heartbeat.txt"))?,
                before,
                "descendant outlived {mode}"
            );
            match mode {
                "cancel" => assert!(matches!(result.outcome, ProcessOutcome::Cancelled)),
                "timeout" => assert!(matches!(result.outcome, ProcessOutcome::TimedOut)),
                _ => assert!(matches!(
                    result.outcome,
                    ProcessOutcome::Exited { code: Some(0) }
                )),
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn log_cap_keeps_draining_and_preserves_the_final_tail() -> anyhow::Result<()> {
        let project = tempfile::tempdir()?;
        let spec = shell::resolve_powershell(None).await?;
        let result = execute(
            &spec,
            "[Console]::Out.Write(('x' * 2047)); [Console]::Out.Write('中文'); [Console]::Out.Write(('y' * (9*1024*1024))); [Console]::Out.Write('最终尾部')",
            project.path(),
            Some(Duration::from_secs(20)),
            &CancellationToken::new(),
        )
        .await?;
        assert!(result.output.truncated);
        assert!(result.output.received_bytes > MAX_LOG_BYTES as u64);
        assert!(result.output.saved_bytes <= MAX_LOG_BYTES as u64);
        assert!(result.output.tail.ends_with("最终尾部"));
        let mut expected = Sha256::new();
        expected.update([b'x'; 2047]);
        expected.update("中文");
        for _ in 0..9 * 1024 {
            expected.update([b'y'; 1024]);
        }
        expected.update("最终尾部");
        assert_eq!(result.output.sha256, Some(expected.finalize().into()));
        assert_eq!(
            result.output.preview_head.as_deref(),
            Some("x".repeat(2047).as_str())
        );
        assert!(matches!(
            result.outcome,
            ProcessOutcome::Exited { code: Some(0) }
        ));
        Ok(())
    }

    #[tokio::test]
    async fn activity_watchdog_keeps_silent_work_alive_and_stops_idle_process() -> anyhow::Result<()>
    {
        let project = tempfile::tempdir()?;
        let spec = shell::resolve_powershell(None).await?;
        let cancel = CancellationToken::new();

        // Silent CPU work running longer than the idle window must survive.
        let busy = execute(
            &spec,
            "$end = [DateTime]::UtcNow.AddSeconds(3.5); $n = 0; while ([DateTime]::UtcNow -lt $end) { $n++ }; exit 0",
            project.path(),
            Some(Duration::from_secs(2)),
            &cancel,
        )
        .await?;
        assert!(matches!(
            busy.outcome,
            ProcessOutcome::Exited { code: Some(0) }
        ));

        // Truly idle process with no output, CPU, or read/write I/O must time out.
        let idle = execute(
            &spec,
            "Start-Sleep -Seconds 30",
            project.path(),
            Some(Duration::from_secs(1)),
            &cancel,
        )
        .await?;
        assert!(matches!(idle.outcome, ProcessOutcome::TimedOut));

        // Watchdog disabled (None) lets silent sleep complete normally.
        let disabled = execute(
            &spec,
            "Start-Sleep -Milliseconds 300; exit 0",
            project.path(),
            None,
            &cancel,
        )
        .await?;
        assert!(matches!(
            disabled.outcome,
            ProcessOutcome::Exited { code: Some(0) }
        ));
        Ok(())
    }

    #[test]
    fn activity_snapshot_filters_minor_jitter_and_handles_overflow_deadlines() {
        let before = ActivitySnapshot {
            cpu_100ns: 10_000,
            io_bytes: 1_000,
        };
        assert!(
            !ActivitySnapshot {
                cpu_100ns: before.cpu_100ns + IDLE_CPU_THRESHOLD_100NS - 1,
                io_bytes: before.io_bytes + IDLE_IO_THRESHOLD_BYTES - 1,
            }
            .advanced_since(before)
        );
        assert!(
            ActivitySnapshot {
                cpu_100ns: before.cpu_100ns + IDLE_CPU_THRESHOLD_100NS,
                io_bytes: before.io_bytes,
            }
            .advanced_since(before)
        );
        assert!(
            ActivitySnapshot {
                cpu_100ns: before.cpu_100ns,
                io_bytes: before.io_bytes + IDLE_IO_THRESHOLD_BYTES,
            }
            .advanced_since(before)
        );
        assert_eq!(next_deadline(Instant::now(), Some(Duration::MAX)), None);
        assert_eq!(
            watchdog_poll_interval(Duration::from_secs(900)),
            Duration::from_secs(30)
        );
        assert_eq!(
            watchdog_poll_interval(Duration::from_secs(60)),
            Duration::from_secs(15)
        );
        assert_eq!(
            watchdog_poll_interval(Duration::from_secs(1)),
            Duration::from_millis(250)
        );
        assert_eq!(
            watchdog_poll_interval(Duration::from_millis(100)),
            Duration::from_millis(100)
        );
    }

    #[test]
    fn unicode_tail_is_bounded_on_character_boundaries() {
        let mut tail = String::new();
        tail_push(&mut tail, &"中文".repeat(3000));
        assert!(tail.len() <= MAX_TAIL_BYTES);
        assert!(tail.ends_with("中文"));
    }
}
