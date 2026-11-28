use std::io;
use std::mem;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use pi_js_compat::callback_error::CallbackError;
use serde::Serialize;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::task::JoinHandle;

const READ_CHUNK_BYTES: usize = 64 * 1024;

/// Serializes one compact JSON value followed by exactly one line feed.
pub fn serialize_json_line<T>(value: &T) -> Result<String, serde_json::Error>
where
    T: Serialize + ?Sized,
{
    let mut line = serde_json::to_string(value)?;
    line.push('\n');
    Ok(line)
}

pub use pi_coding_agent_base::jsonl::JsonlLineDecoder;

/// Background LF-only JSONL reader returned by [`attach_jsonl_line_reader`].
pub struct JsonlLineReader {
    detached: Arc<AtomicBool>,
    task: JoinHandle<io::Result<()>>,
}

impl JsonlLineReader {
    /// Removes delivery like Node's data/end listeners without destroying the live pipe.
    pub fn detach(&self) {
        self.detached.store(true, Ordering::SeqCst);
    }

    /// Waits for stream end; detach disables delivery but still drains the live pipe.
    pub async fn finished(self) -> io::Result<()> {
        match self.task.await {
            Ok(result) => result,
            Err(error) if error.is_cancelled() => Ok(()),
            Err(error) => std::panic::resume_unwind(error.into_panic()),
        }
    }
}

/// Reads LF-delimited records from `stream` on a Tokio task and passes each one to `on_line`.
///
/// Unlike line readers that also split on U+2028/U+2029, framing is strict JSONL.
pub fn attach_jsonl_line_reader<R, F>(stream: R, on_line: F) -> JsonlLineReader
where
    R: AsyncRead + Unpin + Send + 'static,
    F: FnMut(String) -> Result<(), CallbackError> + Send + 'static,
{
    attach_jsonl_line_reader_with_end(stream, on_line, || {})
}

pub(super) fn attach_jsonl_line_reader_with_end<R, F, E>(stream: R, on_line: F, on_end: E) -> JsonlLineReader
where
    R: AsyncRead + Unpin + Send + 'static,
    F: FnMut(String) -> Result<(), CallbackError> + Send + 'static,
    E: FnOnce() + Send + 'static,
{
    let detached = Arc::new(AtomicBool::new(false));
    let task = tokio::spawn(read_lines(stream, on_line, on_end, Arc::clone(&detached)));
    JsonlLineReader { detached, task }
}

async fn read_lines<R, F, E>(mut stream: R, mut on_line: F, on_end: E, detached: Arc<AtomicBool>) -> io::Result<()>
where
    R: AsyncRead + Unpin,
    F: FnMut(String) -> Result<(), CallbackError>,
    E: FnOnce(),
{
    let mut decoder = JsonlLineDecoder::new();
    let mut chunk = vec![0; READ_CHUNK_BYTES];
    loop {
        let length = stream.read(&mut chunk).await.unwrap_or_else(|error| {
            crate::utils::uncaught::throw_native_uncaught(
                pi_js_compat::node_fs::node_stream_error_record(&error, "read").into(),
            )
        });
        if detached.load(Ordering::SeqCst) {
            if length == 0 {
                return Ok(());
            }
            continue;
        }
        let lines = if length == 0 {
            mem::take(&mut decoder).end()
        } else {
            decoder.push_bytes(&chunk[..length])
        };
        for line in lines {
            on_line(line).unwrap_or_else(|error| crate::utils::uncaught::throw_callback_uncaught(error));
        }
        if length == 0 {
            on_end();
            return Ok(());
        }
    }
}
