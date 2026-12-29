//! JSONL framing for `coding-agent/src/cli/server-wire.ts`.

use std::fmt;
use std::ops::ControlFlow;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use pi_js_compat::js_json::{JsString, JsValue, encode_node_utf8, parse_lossless, stringify_lossless};
use tokio::io::{AsyncWrite, AsyncWriteExt};
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};
use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::jsonl::JsonlLineDecoder;

/// Maximum encoded server frame size: 64 MiB.
pub const MAX_FRAME_BYTES: usize = 64 * 1_048_576;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerWireError {
    RuntimeDirectoryRequired,
    OutputBufferTooLarge,
    FrameTooLarge,
}

impl fmt::Display for ServerWireError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let message = match self {
            #[cfg(windows)]
            Self::RuntimeDirectoryRequired => "LOCALAPPDATA is required for pi server",
            #[cfg(target_os = "macos")]
            Self::RuntimeDirectoryRequired => "HOME or XDG_RUNTIME_DIR is required for pi server",
            #[cfg(all(unix, not(target_os = "macos")))]
            Self::RuntimeDirectoryRequired => "XDG_RUNTIME_DIR is required for pi server",
            Self::OutputBufferTooLarge => "Output buffer exceeds 64 MiB",
            Self::FrameTooLarge => "Frame exceeds 64 MiB",
        };
        formatter.write_str(message)
    }
}

impl std::error::Error for ServerWireError {}

/// Node `os.hostname()`, read per call and decoded from the original bytes.
pub fn local_hostname() -> JsString {
    pi_js_compat::node_fs::decode_node_path(gethostname::gethostname().as_os_str())
}

/// Resolves the server host ID from the override or the local hostname.
pub fn server_host_id() -> JsString {
    pi_js_compat::process_env::get_native("PI_SERVER_HOST_ID")
        .filter(|host_id| !host_id.is_empty())
        .unwrap_or_else(local_hostname)
}

/// Returns the default SSH connector command for a spoke or remote client.
pub fn default_hub_command(hub: &JsString) -> Vec<JsString> {
    vec![
        "ssh".into(),
        "-T".into(),
        "-o".into(),
        "BatchMode=yes".into(),
        "-o".into(),
        "ConnectTimeout=10".into(),
        hub.clone(),
        "~/.local/bin/pi".into(),
        "server".into(),
        "--link".into(),
    ]
}

/// macOS Terminal and launchd use the same private directory even without an XDG session.
#[cfg(any(target_os = "macos", test))]
fn macos_runtime_directory(configured: Option<JsString>, home: Option<JsString>) -> Option<JsString> {
    configured.or_else(|| {
        home.filter(|path| !path.is_empty())
            .map(|path| crate::utils::paths::node_join(path, ".local/state/pi-runtime"))
    })
}

#[test]
fn macos_terminal_and_launchd_share_a_runtime_directory() {
    let home = JsString::from("/Users/test");
    let launchd = JsString::from("/Users/test/.local/state/pi-runtime");
    assert_eq!(macos_runtime_directory(None, Some(home.clone())), Some(launchd.clone()));
    assert_eq!(macos_runtime_directory(Some(launchd.clone()), None), Some(launchd));
    assert_eq!(
        macos_runtime_directory(Some("/private/run".into()), Some(home)),
        Some("/private/run".into())
    );
    assert_eq!(macos_runtime_directory(None, Some("".into())), None);
}

/// Unix uses XDG_RUNTIME_DIR. Windows names the local pipe under LOCALAPPDATA.
pub fn socket_path() -> Result<PathBuf, ServerWireError> {
    let key = if cfg!(windows) {
        "LOCALAPPDATA"
    } else {
        "XDG_RUNTIME_DIR"
    };
    let configured = pi_js_compat::process_env::get_native(key).filter(|directory| !directory.is_empty());
    #[cfg(target_os = "macos")]
    let configured = macos_runtime_directory(configured, pi_js_compat::process_env::get_native("HOME"));
    let runtime_directory = configured.ok_or(ServerWireError::RuntimeDirectoryRequired)?;
    // `path.join` normalizes the runtime directory (`..`, repeated separators).
    let socket = crate::utils::paths::node_join(crate::utils::paths::node_join(runtime_directory, "pi"), "server.sock");
    Ok(PathBuf::from(encode_node_utf8(&socket)))
}

/// Returns the message carried by a native error.
pub fn error_message(error: &dyn std::error::Error) -> String {
    error.to_string()
}

#[derive(Debug, Clone, PartialEq)]
pub enum DecodedFrame {
    Object(JsValue),
    Invalid(JsString),
}

#[derive(Debug, Default)]
pub struct FrameDecoder {
    splitter: JsonlLineDecoder,
}

impl FrameDecoder {
    /// Delivers complete JSONL frames in order before checking the remaining tail's size.
    pub fn push(
        &mut self,
        chunk: &[u8],
        mut on_frame: impl FnMut(DecodedFrame) -> ControlFlow<()>,
    ) -> Result<ControlFlow<()>, ServerWireError> {
        for line in self.splitter.push_bytes(chunk) {
            if let Some(decoded) = decode_line(&line)?
                && on_frame(decoded).is_break()
            {
                return Ok(ControlFlow::Break(()));
            }
        }
        check_frame_size(self.splitter.pending_bytes())?;
        Ok(ControlFlow::Continue(()))
    }
}

fn check_frame_size(size: usize) -> Result<(), ServerWireError> {
    if size > MAX_FRAME_BYTES {
        return Err(ServerWireError::FrameTooLarge);
    }
    Ok(())
}

fn decode_line(line: &str) -> Result<Option<DecodedFrame>, ServerWireError> {
    if pi_js_compat::string::js_trim(line).is_empty() {
        return Ok(None);
    }
    check_frame_size(line.len())?;
    let decoded = match parse_lossless(line) {
        Ok(value @ JsValue::Object(_)) => DecodedFrame::Object(value),
        _ => DecodedFrame::Invalid(JsString::from(line)),
    };
    Ok(Some(decoded))
}

/// Frame object from literal keys, in insertion order.
pub fn frame_object(fields: impl IntoIterator<Item = (&'static str, JsValue)>) -> JsValue {
    JsValue::Object(
        fields
            .into_iter()
            .map(|(key, value)| (JsString::from(key), value))
            .collect(),
    )
}

/// Sets `key` on an object frame; non-object frames are left unchanged.
pub fn set_frame_field(frame: &mut JsValue, key: &str, value: JsValue) {
    if let Some(object) = frame.as_object_mut() {
        object.insert(JsString::from(key), value);
    }
}

/// Encodes one JSON object and its newline, retaining JSON string contents as UTF-16 escapes.
pub fn encode_frame(frame: &JsValue) -> Result<String, ServerWireError> {
    let line = stringify_lossless(frame);
    if line.len() + 1 > MAX_FRAME_BYTES {
        return Err(ServerWireError::OutputBufferTooLarge);
    }
    Ok(format!("{line}\n"))
}

/// Failure while writing queued JSONL frames to a socket or process pipe.
#[derive(Debug)]
pub enum FrameWriteFailure {
    Buffer(ServerWireError),
    Io(std::io::Error),
}

impl fmt::Display for FrameWriteFailure {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Buffer(error) => error.fmt(formatter),
            Self::Io(error) => error.fmt(formatter),
        }
    }
}

impl std::error::Error for FrameWriteFailure {}

enum QueuedFrame {
    Bytes(Vec<u8>),
    Finish,
}

/// Queues frames while enforcing the aggregate output-buffer cap.
#[derive(Clone)]
pub struct FrameWriteQueue {
    sender: UnboundedSender<QueuedFrame>,
    queued_bytes: Arc<AtomicUsize>,
    max_queued_bytes: usize,
    closed: Arc<AtomicBool>,
    failure: watch::Sender<Option<ServerWireError>>,
}

impl FrameWriteQueue {
    /// Starts a writer task with the production 64 MiB queue limit.
    pub fn spawn<W>(writer: W) -> (Self, JoinHandle<Result<(), FrameWriteFailure>>)
    where
        W: AsyncWrite + Unpin + Send + 'static,
    {
        Self::spawn_with_limit(writer, MAX_FRAME_BYTES)
    }

    fn spawn_with_limit<W>(mut writer: W, max_queued_bytes: usize) -> (Self, JoinHandle<Result<(), FrameWriteFailure>>)
    where
        W: AsyncWrite + Unpin + Send + 'static,
    {
        let (sender, mut receiver) = mpsc::unbounded_channel();
        let (failure, failure_receiver) = watch::channel(None);
        let queued_bytes = Arc::new(AtomicUsize::new(0));
        let closed = Arc::new(AtomicBool::new(false));
        let queue = Self {
            sender,
            queued_bytes: Arc::clone(&queued_bytes),
            max_queued_bytes,
            closed: Arc::clone(&closed),
            failure,
        };
        let task = tokio::spawn(async move {
            let result =
                write_queued_frames(&mut writer, &mut receiver, &queued_bytes, &closed, failure_receiver).await;
            closed.store(true, Ordering::Release);
            result
        });
        (queue, task)
    }

    /// Encodes and queues a frame, closing the stream when either output limit is reached.
    pub fn enqueue(&self, frame: &JsValue) -> Result<(), ServerWireError> {
        if self.closed.load(Ordering::Acquire) {
            return Ok(());
        }
        let line = match encode_frame(frame) {
            Ok(line) => line,
            Err(error) => {
                self.fail(error.clone());
                return Err(error);
            }
        };
        let bytes = line.into_bytes();
        let size = bytes.len();
        let reserved = self
            .queued_bytes
            .try_update(Ordering::AcqRel, Ordering::Acquire, |current| {
                current
                    .checked_add(size)
                    .filter(|queued| *queued <= self.max_queued_bytes)
            });
        if reserved.is_err() {
            let error = ServerWireError::OutputBufferTooLarge;
            self.fail(error.clone());
            return Err(error);
        }
        if self.sender.send(QueuedFrame::Bytes(bytes)).is_err() {
            self.queued_bytes.fetch_sub(size, Ordering::AcqRel);
            self.closed.store(true, Ordering::Release);
        }
        Ok(())
    }

    /// Drain queued frames, then close the writer even while clients retain sender clones.
    pub fn finish(&self) {
        if !self.closed.swap(true, Ordering::AcqRel) {
            let _ = self.sender.send(QueuedFrame::Finish);
        }
    }

    fn fail(&self, error: ServerWireError) {
        if !self.closed.swap(true, Ordering::AcqRel) {
            self.failure.send_replace(Some(error));
        }
    }
}

async fn write_queued_frames<W>(
    writer: &mut W,
    receiver: &mut UnboundedReceiver<QueuedFrame>,
    queued_bytes: &AtomicUsize,
    closed: &AtomicBool,
    mut failure: watch::Receiver<Option<ServerWireError>>,
) -> Result<(), FrameWriteFailure>
where
    W: AsyncWrite + Unpin,
{
    loop {
        if let Some(error) = failure.borrow().clone() {
            return Err(FrameWriteFailure::Buffer(error));
        }
        let frame = tokio::select! {
            changed = failure.changed() => {
                if changed.is_ok() && let Some(error) = failure.borrow().clone() {
                    return Err(FrameWriteFailure::Buffer(error));
                }
                continue;
            }
            frame = receiver.recv() => frame,
        };
        match frame {
            Some(QueuedFrame::Bytes(bytes)) => {
                write_frame_bytes(writer, &bytes, queued_bytes, closed, &mut failure).await?;
            }
            Some(QueuedFrame::Finish) | None => return Ok(()),
        }
    }
}

async fn write_frame_bytes<W: AsyncWrite + Unpin>(
    writer: &mut W,
    mut remaining: &[u8],
    queued_bytes: &AtomicUsize,
    closed: &AtomicBool,
    failure: &mut watch::Receiver<Option<ServerWireError>>,
) -> Result<(), FrameWriteFailure> {
    while !remaining.is_empty() {
        let count = match write_frame_chunk(writer, remaining, failure).await {
            Ok(count) => count,
            Err(error) => {
                if matches!(error, FrameWriteFailure::Io(_)) {
                    closed.store(true, Ordering::Release);
                }
                return Err(error);
            }
        };
        queued_bytes.fetch_sub(count, Ordering::AcqRel);
        remaining = &remaining[count..];
    }
    Ok(())
}

async fn write_frame_chunk<W: AsyncWrite + Unpin>(
    writer: &mut W,
    remaining: &[u8],
    failure: &mut watch::Receiver<Option<ServerWireError>>,
) -> Result<usize, FrameWriteFailure> {
    let write = writer.write(remaining);
    tokio::pin!(write);
    loop {
        tokio::select! {
            result = &mut write => {
                return match result {
                    Ok(0) => Err(FrameWriteFailure::Io(std::io::Error::from(std::io::ErrorKind::WriteZero))),
                    result => result.map_err(FrameWriteFailure::Io),
                };
            }
            changed = failure.changed() => {
                if changed.is_ok() && let Some(error) = failure.borrow().clone() {
                    return Err(FrameWriteFailure::Buffer(error));
                }
            }
        }
    }
}

#[cfg(test)]
mod frame_write_queue_tests {
    use std::io;
    use std::pin::Pin;
    use std::task::{Context, Poll};
    use std::time::Duration;

    use super::{FrameWriteFailure, FrameWriteQueue, ServerWireError, encode_frame};
    use pi_js_compat::js_json::JsValue;
    use tokio::io::AsyncWrite;

    struct BlockingWriter;

    impl AsyncWrite for BlockingWriter {
        fn poll_write(self: Pin<&mut Self>, _context: &mut Context<'_>, _buffer: &[u8]) -> Poll<io::Result<usize>> {
            Poll::Pending
        }

        fn poll_flush(self: Pin<&mut Self>, _context: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }

        fn poll_shutdown(self: Pin<&mut Self>, _context: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }
    }

    #[tokio::test]
    async fn finish_drains_queued_frames_and_closes_while_a_sender_is_retained() {
        use tokio::io::AsyncReadExt;

        let (mut reader, writer) = tokio::io::duplex(64);
        let (queue, task) = FrameWriteQueue::spawn(writer);
        let cached = queue.clone();
        let frame = JsValue::object([("type", JsValue::String("bye".into()))]);
        queue.enqueue(&frame).unwrap();
        queue.finish();
        drop(queue);
        let mut bytes = Vec::new();
        tokio::time::timeout(Duration::from_secs(1), reader.read_to_end(&mut bytes))
            .await
            .expect("peer receives EOF even with the cached sender")
            .unwrap();
        assert_eq!(bytes, encode_frame(&frame).unwrap().into_bytes());
        assert!(task.await.unwrap().is_ok());
        cached.enqueue(&frame).unwrap();
    }

    #[tokio::test]
    async fn aggregate_queue_limit_rejects_two_valid_frames_before_the_writer_drains() {
        let first = JsValue::object([("a", JsValue::Number(1.0))]);
        let second = JsValue::object([("b", JsValue::Number(1.0))]);
        assert_eq!(encode_frame(&first).expect("first frame is valid").len(), 8);
        assert_eq!(encode_frame(&second).expect("second frame is valid").len(), 8);

        let (queue, task) = FrameWriteQueue::spawn_with_limit(BlockingWriter, 8);
        queue.enqueue(&first).expect("first frame fits the queue");
        assert_eq!(queue.enqueue(&second), Err(ServerWireError::OutputBufferTooLarge));
        drop(queue);
        let result = tokio::time::timeout(Duration::from_secs(1), task)
            .await
            .expect("overflow closes a blocked writer promptly")
            .expect("writer task joins");
        assert!(matches!(
            result,
            Err(FrameWriteFailure::Buffer(ServerWireError::OutputBufferTooLarge))
        ));
    }
}
