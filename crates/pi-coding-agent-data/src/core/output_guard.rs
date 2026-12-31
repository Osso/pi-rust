//! Raw stdout writer and takeover flag (`core/output-guard.ts`).
//!
//! Approved deviation (user decision 2026-10-18): the port keeps the writer,
//! backpressure, and the takeover flag, but does not redirect file descriptor 1.
//! Stray stdout writes are prevented statically by `#![deny(clippy::print_stdout)]`
//! at the crate root instead of being intercepted at runtime.

use std::io::{StdoutLock, Write};
use std::sync::OnceLock;
use std::sync::mpsc::Sender;
use std::time::Duration;

use tokio::sync::{oneshot, watch};

const RAW_STDOUT_RETRY_DELAY: Duration = Duration::from_millis(10);
const RAW_STDOUT_MAX_CHUNK_LENGTH: usize = 1024;

struct WriteJob {
    text: String,
    done: Option<oneshot::Sender<()>>,
}

struct RawStdout {
    sender: Sender<WriteJob>,
    pending: watch::Sender<usize>,
}

fn raw_stdout() -> &'static RawStdout {
    static WRITER: OnceLock<RawStdout> = OnceLock::new();
    WRITER.get_or_init(start_raw_stdout_writer)
}

fn start_raw_stdout_writer() -> RawStdout {
    let (sender, receiver) = std::sync::mpsc::channel::<WriteJob>();
    let (pending, _pending_rx) = watch::channel(0_usize);
    let writer_pending = pending.clone();
    std::thread::spawn(move || write_queued_jobs(receiver, writer_pending));
    RawStdout { sender, pending }
}

fn write_queued_jobs(receiver: std::sync::mpsc::Receiver<WriteJob>, pending: watch::Sender<usize>) {
    while let Ok(job) = receiver.recv() {
        write_text(&job.text);
        pending.send_modify(|count| *count = count.saturating_sub(1));
        if let Some(done) = job.done {
            let _ = done.send(());
        }
    }
}

pub fn take_over_stdout() {
    set_stdout_taken_over(true);
}

pub fn restore_stdout() {
    set_stdout_taken_over(false);
}

pub use pi_coding_agent_base::console::is_stdout_taken_over;
use pi_coding_agent_base::console::set_stdout_taken_over;

/// Queue `text` for raw stdout delivery. Nothing else reaches stdout inside one `text`, and a
/// process that holds the stdout lock for exec cannot cut it.
pub fn write_raw_stdout(text: &str) {
    if text.is_empty() {
        return;
    }
    let writer = raw_stdout();
    writer.pending.send_modify(|count| *count += 1);
    let _ = writer.sender.send(WriteJob {
        text: text.to_owned(),
        done: None,
    });
}

/// Wait until every queued text has been written.
pub async fn wait_for_raw_stdout_backpressure() {
    let mut pending = raw_stdout().pending.subscribe();
    let _ = pending.wait_for(|count| *count == 0).await;
}

/// Wait for the queue, then force a flush.
pub async fn flush_raw_stdout() {
    wait_for_raw_stdout_backpressure().await;
    let (done, finished) = oneshot::channel();
    let writer = raw_stdout();
    writer.pending.send_modify(|count| *count += 1);
    let _ = writer.sender.send(WriteJob {
        text: String::new(),
        done: Some(done),
    });
    let _ = finished.await;
}

/// Split on newlines, capping each chunk at 1024 UTF-16 code units like the source.
fn split_raw_stdout_text(text: &str) -> Vec<String> {
    let mut chunks = Vec::new();
    for line in text.split_inclusive('\n') {
        let mut start = 0;
        let mut units = 0;
        for (offset, ch) in line.char_indices() {
            if units + ch.len_utf16() > RAW_STDOUT_MAX_CHUNK_LENGTH {
                chunks.push(line[start..offset].to_owned());
                start = offset;
                units = 0;
            }
            units += ch.len_utf16();
        }
        chunks.push(line[start..].to_owned());
    }
    chunks
}

/// Holds the stdout lock from the first to the last chunk.
fn write_text(text: &str) {
    let mut stdout = std::io::stdout().lock();
    for chunk in split_raw_stdout_text(text) {
        write_chunk_with_retry(&mut stdout, &chunk);
    }
}

/// `ENOBUFS`, `EAGAIN`, and `EWOULDBLOCK` are retried; anything else exits like
/// the source's `process.exit(1)`.
fn write_chunk_with_retry(stdout: &mut StdoutLock<'_>, chunk: &str) {
    let bytes = chunk.as_bytes();
    loop {
        let result = stdout.write_all(bytes).and_then(|()| stdout.flush());
        match result {
            Ok(()) => return,
            Err(error) if is_retryable(&error) => std::thread::sleep(RAW_STDOUT_RETRY_DELAY),
            Err(_) => std::process::exit(1),
        }
    }
}

fn is_retryable(error: &std::io::Error) -> bool {
    if error.kind() == std::io::ErrorKind::WouldBlock {
        return true;
    }
    matches!(error.raw_os_error(), Some(11 | 105))
}

#[cfg(test)]
mod tests {
    use super::split_raw_stdout_text;

    #[test]
    fn splits_complete_lines_as_separate_chunks() {
        assert_eq!(
            split_raw_stdout_text("one\ntwo\nthree"),
            vec!["one\n".to_owned(), "two\n".to_owned(), "three".to_owned()]
        );
    }

    #[test]
    fn splits_long_lines_at_1024_units() {
        let text = format!("{}\n", "a".repeat(2050));
        let chunks = split_raw_stdout_text(&text);
        assert_eq!(chunks.len(), 3);
        assert_eq!(chunks[0], "a".repeat(1024));
        assert_eq!(chunks[1], "a".repeat(1024));
        assert_eq!(chunks[2], format!("{}\n", "a".repeat(2)));
    }

    #[test]
    fn prefers_a_newline_inside_the_chunk_window() {
        let text = format!("{}\nrest", "a".repeat(1000));
        assert_eq!(
            split_raw_stdout_text(&text),
            vec![format!("{}\n", "a".repeat(1000)), "rest".to_owned()]
        );
    }

    #[test]
    fn keeps_surrogate_pairs_together_at_the_utf16_boundary() {
        let text = format!("{}😀Z\n", "a".repeat(1023));
        let chunks = split_raw_stdout_text(&text);
        assert_eq!(chunks.len(), 2);
        assert_eq!(chunks[0], "a".repeat(1023));
        assert_eq!(chunks[1], "😀Z\n");
        assert_eq!(chunks.concat(), text);
    }

    #[test]
    fn empty_text_has_no_chunks() {
        assert!(split_raw_stdout_text("").is_empty());
    }
}
