use std::io;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::{Child, Command};
use tokio::sync::mpsc;

pub use pi_js_compat::node_fs::{node_errno_name, node_error_code};
mod sync;
pub use sync::{SpawnSyncOptions, SpawnSyncResult, spawn_sync};

pub const EXIT_STDIO_GRACE_MS: u64 = 100;
const READ_BUFFER_BYTES: usize = 8192;

/// Identifies which child-process pipe produced one streaming chunk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcessStream {
    Stdout,
    Stderr,
}

/// Byte sink for native child-process streaming without a duplicate capture buffer.
pub type ProcessDataCallback =
    std::sync::Arc<dyn Fn(&[u8]) -> Result<(), pi_js_compat::callback_error::CallbackError> + Send + Sync>;

/// Byte sink for streaming consumers that must retain stdout/stderr identity.
pub type ProcessStreamDataCallback = std::sync::Arc<
    dyn Fn(ProcessStream, &[u8]) -> Result<(), pi_js_compat::callback_error::CallbackError> + Send + Sync,
>;

/// Read Node-style data chunks, repairing UTF-8 separately for each read.
pub async fn read_utf8_chunks(mut reader: impl AsyncRead + Unpin) -> io::Result<String> {
    let mut bytes = [0; READ_BUFFER_BYTES];
    let mut output = String::new();
    loop {
        let count = reader.read(&mut bytes).await?;
        if count == 0 {
            return Ok(output);
        }
        output.push_str(&String::from_utf8_lossy(&bytes[..count]));
    }
}

/// Send default SIGTERM using the live child handle, never a PID cached across reaping.
pub fn send_child_sigterm(child: &tokio::process::Child) -> io::Result<()> {
    let Some(pid) = child.id().and_then(|pid| rustix::process::Pid::from_raw(pid as i32)) else {
        return Ok(());
    };
    match rustix::process::kill_process(pid, rustix::process::Signal::TERM) {
        Ok(()) | Err(rustix::io::Errno::SRCH) => Ok(()),
        Err(error) => Err(error.into()),
    }
}

#[cfg(unix)]
const LINUX_SIGNAL_NAMES: [&str; 31] = [
    "SIGHUP",
    "SIGINT",
    "SIGQUIT",
    "SIGILL",
    "SIGTRAP",
    "SIGABRT",
    "SIGBUS",
    "SIGFPE",
    "SIGKILL",
    "SIGUSR1",
    "SIGSEGV",
    "SIGUSR2",
    "SIGPIPE",
    "SIGALRM",
    "SIGTERM",
    "SIGSTKFLT",
    "SIGCHLD",
    "SIGCONT",
    "SIGSTOP",
    "SIGTSTP",
    "SIGTTIN",
    "SIGTTOU",
    "SIGURG",
    "SIGXCPU",
    "SIGXFSZ",
    "SIGVTALRM",
    "SIGPROF",
    "SIGWINCH",
    "SIGIO",
    "SIGPWR",
    "SIGSYS",
];

/// Node's canonical Linux signal names; aliases use the actual exit spelling.
#[cfg(unix)]
pub fn signal_name(signal: i32) -> String {
    let name = signal
        .checked_sub(1)
        .and_then(|index| usize::try_from(index).ok())
        .and_then(|index| LINUX_SIGNAL_NAMES.get(index));
    name.map_or_else(|| format!("SIG{signal}"), |name| (*name).to_owned())
}

/// Name of the signal that terminated `status`, or `unknown` for platforms
/// without signal reporting.
#[cfg(unix)]
pub fn exit_signal_name(status: &std::process::ExitStatus) -> String {
    use std::os::unix::process::ExitStatusExt;

    status.signal().map_or_else(|| "unknown".to_owned(), signal_name)
}

/// Name of the signal that terminated `status`, or `unknown` for platforms
/// without signal reporting.
#[cfg(not(unix))]
pub fn exit_signal_name(_status: &std::process::ExitStatus) -> String {
    "unknown".to_owned()
}

/// Number for a canonical Node signal name, including Linux aliases.
#[cfg(unix)]
pub fn signal_number(name: &str) -> Option<i32> {
    LINUX_SIGNAL_NAMES
        .iter()
        .position(|signal| *signal == name)
        .map(|index| index as i32 + 1)
        .or(match name {
            "SIGIOT" => Some(6),
            "SIGPOLL" => Some(29),
            _ => None,
        })
}

/// Number for a canonical Node signal name, including Linux aliases.
#[cfg(not(unix))]
pub fn signal_number(_name: &str) -> Option<i32> {
    None
}

/// Exit status and process-exit timing plus the drained stdout/stderr.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessOutput {
    pub status: Option<i32>,
    pub signal: Option<i32>,
    pub process_exit_elapsed: Duration,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

/// Node standard-stream choices. A null stdio entry uses Node's pipe default.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ChildStdio {
    #[default]
    Null,
    Pipe,
    Ignore,
}

impl ChildStdio {
    fn is_piped(self) -> bool {
        matches!(self, Self::Null | Self::Pipe)
    }

    fn into_stdio(self) -> Stdio {
        match self {
            Self::Null | Self::Pipe => Stdio::piped(),
            Self::Ignore => Stdio::null(),
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct ChildStdioOptions {
    pub stdin: ChildStdio,
    pub stdout: ChildStdio,
    pub stderr: ChildStdio,
}

impl ChildStdioOptions {
    /// Existing capture consumers ignore stdin and capture both output streams.
    pub const CAPTURE: Self = Self {
        stdin: ChildStdio::Ignore,
        stdout: ChildStdio::Pipe,
        stderr: ChildStdio::Pipe,
    };
}

/// Spawn using the supplied Node standard-stream choices.
pub fn spawn_process(command: &str, args: &[&str], stdio: ChildStdioOptions) -> io::Result<Child> {
    build_child_process_command(command, args, stdio).spawn()
}

/// Spawn outside the caller's process group for detached clipboard writers.
pub(super) fn spawn_detached_process(command: &str, args: &[&str], stdio: ChildStdioOptions) -> io::Result<Child> {
    let mut command = build_child_process_command(command, args, stdio);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.as_std_mut().process_group(0);
    }
    command.spawn()
}

fn build_child_process_command(command: &str, args: &[&str], stdio: ChildStdioOptions) -> Command {
    let mut command = Command::new(command);
    command
        .args(args)
        .env_clear()
        .envs(pi_js_compat::process_env::vars())
        .stdin(stdio.stdin.into_stdio())
        .stdout(stdio.stdout.into_stdio())
        .stderr(stdio.stderr.into_stdio());
    command
}

/// Wait for a child process without hanging on inherited stdio handles.
///
/// After exit, the pipes are drained until they fall idle: the grace timer is
/// re-armed on every chunk, so an actively writing descendant keeps us reading
/// while a quiet inherited handle releases us after the grace elapses.
pub async fn wait_for_child_process(child: &mut Child) -> io::Result<ProcessOutput> {
    capture_child_process(child, None, None, rustix::process::Signal::KILL)
        .await
        .map(|capture| capture.output)
}

/// Wait for a child while setting `process_exited` as soon as its exit status arrives.
pub async fn wait_for_child_process_with_exit_flag(
    child: &mut Child,
    process_exited: Arc<AtomicBool>,
) -> io::Result<ProcessOutput> {
    capture_with_sink(
        child,
        None,
        None,
        rustix::process::Signal::KILL,
        OutputSink::Capture,
        None,
        Some(process_exited),
    )
    .await
    .map(|capture| capture.output)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureStop {
    StdoutLimit,
    StderrLimit,
    Aborted,
}

#[derive(Debug)]
pub struct CapturedProcessOutput {
    pub output: ProcessOutput,
    pub stopped: Option<CaptureStop>,
}

/// Shared capture authority; a configured cap applies independently to both streams.
/// Destroy captured pipes and send `kill_signal` on overflow/abort, retaining bounded bytes.
pub async fn capture_child_process(
    child: &mut Child,
    max_bytes: Option<usize>,
    signal: Option<&pi_js_compat::abort::AbortSignal>,
    kill_signal: rustix::process::Signal,
) -> io::Result<CapturedProcessOutput> {
    capture_with_sink(child, max_bytes, signal, kill_signal, OutputSink::Capture, None, None).await
}

/// Wait with the same post-exit idle grace while forwarding bytes without retaining
/// another output buffer. The callback is the required sink, not a test hook.
pub async fn wait_for_child_process_streaming(
    child: &mut Child,
    on_data: ProcessDataCallback,
    process_started_at: Instant,
) -> io::Result<ProcessOutput> {
    let on_stream_data: ProcessStreamDataCallback = Arc::new(move |_stream, bytes| on_data(bytes));
    wait_for_child_process_streaming_by_stream(child, on_stream_data, process_started_at).await
}

/// Wait and stream child output while preserving the originating pipe for each chunk.
pub async fn wait_for_child_process_streaming_by_stream(
    child: &mut Child,
    on_data: ProcessStreamDataCallback,
    process_started_at: Instant,
) -> io::Result<ProcessOutput> {
    capture_with_sink(
        child,
        None,
        None,
        rustix::process::Signal::KILL,
        OutputSink::Stream(on_data),
        Some(process_started_at),
        None,
    )
    .await
    .map(|capture| capture.output)
}

enum OutputSink {
    Capture,
    Stream(ProcessStreamDataCallback),
}

async fn capture_with_sink(
    child: &mut Child,
    max_bytes: Option<usize>,
    signal: Option<&pi_js_compat::abort::AbortSignal>,
    kill_signal: rustix::process::Signal,
    sink: OutputSink,
    process_started_at: Option<Instant>,
    process_exited: Option<Arc<AtomicBool>>,
) -> io::Result<CapturedProcessOutput> {
    let process_started_at = process_started_at.unwrap_or_else(Instant::now);
    let (mut receiver, stdout_task, stderr_task) = start_output_readers(child);
    let mut state = WaitState::new(
        stdout_task.is_none(),
        stderr_task.is_none(),
        max_bytes,
        sink,
        process_started_at,
        process_exited,
    );
    collect_child_events(child, &mut receiver, &mut state, signal).await;
    abort_reader(stdout_task).await;
    abort_reader(stderr_task).await;
    let stopped = if (state.stopped.is_some() || state.error.is_some()) && !state.exited {
        stop_child_process(child, &mut state, kill_signal).await
    } else {
        Ok(())
    };
    while let Ok(event) = receiver.try_recv() {
        state.record_event(Some(event));
    }
    stopped?;
    if let Some(error) = state.error {
        return Err(error);
    }
    Ok(CapturedProcessOutput {
        output: state.output,
        stopped: state.stopped,
    })
}

async fn collect_child_events(
    child: &mut Child,
    receiver: &mut mpsc::Receiver<StreamEvent>,
    state: &mut WaitState,
    signal: Option<&pi_js_compat::abort::AbortSignal>,
) {
    let wait = child.wait();
    tokio::pin!(wait);
    loop {
        if state.is_complete() || state.stopped.is_some() || state.error.is_some() {
            break;
        }
        let idle = sleep_until_deadline(state.deadline);
        tokio::select! {
            status = &mut wait, if !state.exited => match status {
                Ok(status) => state.record_exit(status), Err(error) => state.error = Some(error),
            },
            event = receiver.recv(), if !state.pipes_ended() => state.record_event(event),
            () = wait_for_abort(signal), if signal.is_some() => state.stopped = Some(CaptureStop::Aborted),
            () = idle, if state.deadline.is_some() => break,
        }
    }
}

async fn stop_child_process(
    child: &mut Child,
    state: &mut WaitState,
    kill_signal: rustix::process::Signal,
) -> io::Result<()> {
    let status = match child.try_wait()? {
        Some(status) => status,
        None => {
            if let Some(pid) = child.id().and_then(|pid| rustix::process::Pid::from_raw(pid as i32)) {
                match rustix::process::kill_process(pid, kill_signal) {
                    Ok(()) | Err(rustix::io::Errno::SRCH) => {}
                    Err(error) => return Err(error.into()),
                }
            }
            child.wait().await?
        }
    };
    state.record_exit(status);
    Ok(())
}

async fn wait_for_abort(signal: Option<&pi_js_compat::abort::AbortSignal>) {
    match signal {
        Some(signal) => {
            signal.wait().await;
        }
        None => std::future::pending().await,
    }
}

fn start_output_readers(
    child: &mut Child,
) -> (
    mpsc::Receiver<StreamEvent>,
    Option<tokio::task::JoinHandle<()>>,
    Option<tokio::task::JoinHandle<()>>,
) {
    let (sender, receiver) = mpsc::channel(64);
    let stdout_task = child
        .stdout
        .take()
        .map(|reader| tokio::spawn(read_stream(reader, ProcessStream::Stdout, sender.clone())));
    let stderr_task = child
        .stderr
        .take()
        .map(|reader| tokio::spawn(read_stream(reader, ProcessStream::Stderr, sender.clone())));
    drop(sender);
    (receiver, stdout_task, stderr_task)
}

async fn abort_reader(task: Option<tokio::task::JoinHandle<()>>) {
    if let Some(task) = task {
        task.abort();
        match task.await {
            Ok(()) => {}
            Err(error) if error.is_cancelled() => {}
            Err(error) => std::panic::resume_unwind(error.into_panic()),
        }
    }
}

async fn sleep_until_deadline(deadline: Option<Instant>) {
    if let Some(deadline) = deadline {
        tokio::time::sleep_until(tokio::time::Instant::from_std(deadline)).await;
    }
}

struct WaitState {
    output: ProcessOutput,
    exited: bool,
    stdout_ended: bool,
    stderr_ended: bool,
    deadline: Option<Instant>,
    max_bytes: Option<usize>,
    stopped: Option<CaptureStop>,
    error: Option<io::Error>,
    sink: OutputSink,
    process_started_at: Instant,
    process_exited: Option<Arc<AtomicBool>>,
}

impl WaitState {
    fn new(
        stdout_ended: bool,
        stderr_ended: bool,
        max_bytes: Option<usize>,
        sink: OutputSink,
        process_started_at: Instant,
        process_exited: Option<Arc<AtomicBool>>,
    ) -> Self {
        Self {
            output: ProcessOutput {
                status: None,
                signal: None,
                process_exit_elapsed: Duration::ZERO,
                stdout: Vec::new(),
                stderr: Vec::new(),
            },
            exited: false,
            stdout_ended,
            stderr_ended,
            deadline: None,
            max_bytes,
            stopped: None,
            error: None,
            sink,
            process_started_at,
            process_exited,
        }
    }

    fn is_complete(&self) -> bool {
        self.exited && self.pipes_ended()
    }

    fn record_exit(&mut self, status: std::process::ExitStatus) {
        self.output.status = status.code();
        self.output.signal = exit_signal_number(&status);
        self.output.process_exit_elapsed = self.process_started_at.elapsed();
        self.exited = true;
        if let Some(process_exited) = &self.process_exited {
            process_exited.store(true, Ordering::SeqCst);
        }
        if !self.pipes_ended() {
            self.arm_deadline();
        }
    }

    fn record_event(&mut self, event: Option<StreamEvent>) {
        match event {
            Some(StreamEvent::Data(stream, bytes)) => {
                let overflow = match &self.sink {
                    OutputSink::Capture => append(&mut self.output, stream, bytes, self.max_bytes),
                    OutputSink::Stream(on_data) => {
                        on_data(stream, &bytes)
                            .unwrap_or_else(|error| crate::utils::uncaught::throw_callback_uncaught(error));
                        false
                    }
                };
                if overflow && self.stopped.is_none() {
                    self.stopped = Some(match stream {
                        ProcessStream::Stdout => CaptureStop::StdoutLimit,
                        ProcessStream::Stderr => CaptureStop::StderrLimit,
                    });
                }
                if self.exited {
                    self.arm_deadline();
                }
            }
            Some(StreamEvent::Failed(error)) => match &self.sink {
                OutputSink::Capture => self.error = Some(error),
                OutputSink::Stream(_) => {
                    crate::utils::uncaught::throw_native_uncaught(pi_js_compat::node_error::NativeNodeError::from(
                        pi_js_compat::node_fs::node_stream_error_record(&error, "read"),
                    ));
                }
            },
            Some(StreamEvent::Ended(ProcessStream::Stdout)) => self.stdout_ended = true,
            Some(StreamEvent::Ended(ProcessStream::Stderr)) => self.stderr_ended = true,
            None => {
                self.stdout_ended = true;
                self.stderr_ended = true;
            }
        }
    }

    fn pipes_ended(&self) -> bool {
        self.stdout_ended && self.stderr_ended
    }

    fn arm_deadline(&mut self) {
        self.deadline = Some(Instant::now() + Duration::from_millis(EXIT_STDIO_GRACE_MS));
    }
}

enum StreamEvent {
    Data(ProcessStream, Vec<u8>),
    Ended(ProcessStream),
    Failed(io::Error),
}

async fn read_stream(mut reader: impl AsyncRead + Unpin, stream: ProcessStream, sender: mpsc::Sender<StreamEvent>) {
    let mut buffer = vec![0u8; READ_BUFFER_BYTES];
    loop {
        match reader.read(&mut buffer).await {
            Ok(0) => {
                let _ = sender.send(StreamEvent::Ended(stream)).await;
                return;
            }
            Ok(bytes_read) => {
                let chunk = buffer[..bytes_read].to_vec();
                if sender.send(StreamEvent::Data(stream, chunk)).await.is_err() {
                    return;
                }
            }
            Err(error) => {
                let _ = sender.send(StreamEvent::Failed(error)).await;
                return;
            }
        }
    }
}

#[cfg(unix)]
fn exit_signal_number(status: &std::process::ExitStatus) -> Option<i32> {
    use std::os::unix::process::ExitStatusExt;

    status.signal()
}

#[cfg(not(unix))]
fn exit_signal_number(_status: &std::process::ExitStatus) -> Option<i32> {
    None
}

fn append(output: &mut ProcessOutput, stream: ProcessStream, bytes: Vec<u8>, max_bytes: Option<usize>) -> bool {
    let output = match stream {
        ProcessStream::Stdout => &mut output.stdout,
        ProcessStream::Stderr => &mut output.stderr,
    };
    let remaining = max_bytes
        .map(|limit| limit.saturating_sub(output.len()))
        .unwrap_or(bytes.len());
    let count = remaining.min(bytes.len());
    output.extend_from_slice(&bytes[..count]);
    count < bytes.len()
}

/// Node error text for a failed `spawn`: `spawn <command> <ERRNO>`.
///
/// Node reports the `uv_err_name` code, not the OS description, so the errno name is looked up
/// from the shared libuv table instead of using `io::Error`'s display text.
pub fn node_spawn_error_message(
    prefix: &str,
    command: &pi_js_compat::js_json::JsString,
    error: &io::Error,
) -> pi_js_compat::js_json::JsString {
    match error.raw_os_error() {
        Some(_) => pi_js_compat::js_format!("{} {} {}", prefix, command, node_error_code(error)),
        None => error.to_string().into(),
    }
}
