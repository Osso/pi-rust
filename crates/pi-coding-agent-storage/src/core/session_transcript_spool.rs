//! Frozen seekable transcript spool with bounded off-thread archive decoding.
use super::session_transcript::{
    create_session_transcript_read_stream, read_session_transcript_path, session_transcript_read_error,
};
use pi_js_compat::callback_error::CallbackError;
use pi_js_compat::js_json::{JsString, encode_node_utf8};
use pi_js_compat::node_error::NativeNodeError;
use pi_js_compat::node_fs::{node_file_write_error_record, node_fs_error_record, node_rm_recursive_error_record};
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Duration;

const SPOOL_TIMEOUT: Duration = Duration::from_secs(90);

/// Stops the worker's copy once a timed-out caller has given up (frozen `worker.terminate()`).
struct CancellableRead {
    inner: Box<dyn Read + Send>,
    cancelled: Arc<AtomicBool>,
}

impl Read for CancellableRead {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        if self.cancelled.load(Ordering::SeqCst) {
            return Err(std::io::Error::other("transcript spool cancelled"));
        }
        self.inner.read(buffer)
    }
}

fn spool_worker(source: &JsString, target: &JsString, cancelled: Arc<AtomicBool>) -> Result<(), Box<NativeNodeError>> {
    let mut input = CancellableRead {
        inner: create_session_transcript_read_stream(source)?,
        cancelled,
    };
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut output = options
        .open(encode_node_utf8(target))
        .map_err(|error| Box::new(NativeNodeError::from(node_fs_error_record(&error, "open", target))))?;
    copy_spool_bytes(source, &mut input, &mut output)
}

pub(super) fn copy_spool_bytes(
    source: &JsString,
    input: &mut dyn Read,
    output: &mut impl Write,
) -> Result<(), Box<NativeNodeError>> {
    let mut bytes = [0; 64 * 1024];
    loop {
        let size = input
            .read(&mut bytes)
            .map_err(|error| session_transcript_read_error(source, error))?;
        if size == 0 {
            return Ok(());
        }
        output
            .write_all(&bytes[..size])
            .map_err(|error| Box::new(NativeNodeError::from(node_file_write_error_record(&error))))?;
    }
}

fn spool_archived_transcript(source: &JsString, target: &JsString, timeout: Duration) -> Result<(), CallbackError> {
    let (sender, receiver) = mpsc::channel();
    let worker_source = source.clone();
    let worker_target = target.clone();
    let cancelled = Arc::new(AtomicBool::new(false));
    let worker_cancelled = Arc::clone(&cancelled);
    std::thread::spawn(move || {
        // A timed-out caller has no receiver; its cleanup still owns the spool directory.
        let _ = sender.send(spool_worker(&worker_source, &worker_target, worker_cancelled));
    });
    let received = receiver.recv_timeout(timeout);
    cancelled.store(true, Ordering::SeqCst);
    match received {
        Ok(Ok(())) => Ok(()),
        Ok(Err(error)) => Err(CallbackError::new(pi_js_compat::js_format!(
            "Cannot decompress session transcript {}: {}",
            source,
            error.string_value()
        ))),
        Err(mpsc::RecvTimeoutError::Timeout) => Err(CallbackError::new(
            JsString::from("Timed out decompressing session transcript: ") + source,
        )),
        Err(mpsc::RecvTimeoutError::Disconnected) => Err(CallbackError::new(pi_js_compat::js_format!(
            "Cannot decompress session transcript {}: undefined",
            source
        ))),
    }
}

pub fn with_seekable_session_transcript<T>(
    path: &JsString,
    read: impl FnOnce(&JsString) -> Result<T, CallbackError>,
) -> Result<T, CallbackError> {
    let source = read_session_transcript_path(path);
    if !source.ends_with(".jsonl.zst") {
        return read(&source);
    }
    let prefix = crate::utils::paths::node_join(pi_js_compat::node_os::tmpdir(), "pi-transcript-");
    read_archived_transcript(&source, &prefix, SPOOL_TIMEOUT, read)
}

fn read_archived_transcript<T>(
    source: &JsString,
    prefix: &JsString,
    timeout: Duration,
    read: impl FnOnce(&JsString) -> Result<T, CallbackError>,
) -> Result<T, CallbackError> {
    let directory = pi_js_compat::node_fs::mkdtemp(prefix).map_err(|error| CallbackError::from(*error))?;
    let plain = crate::utils::paths::node_join(directory.clone(), "transcript.jsonl");
    let result = spool_archived_transcript(source, &plain, timeout).and_then(|()| read(&plain));
    remove_spool_directory(&directory)?;
    result
}

fn remove_spool_directory(directory: &JsString) -> Result<(), CallbackError> {
    let encoded = encode_node_utf8(directory);
    let result = fs::symlink_metadata(&encoded).and_then(|metadata| {
        if metadata.is_dir() {
            fs::remove_dir_all(&encoded)
        } else {
            fs::remove_file(&encoded)
        }
    });
    match result {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(CallbackError::from(NativeNodeError::from(
            node_rm_recursive_error_record(&error, directory),
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::ErrorKind;

    /// A timed-out spool stops its worker: the worker closes the archive instead of draining it.
    #[test]
    fn timed_out_spool_stops_reading_the_archive() {
        let directory = tempfile::tempdir().unwrap();
        let archive = directory.path().join("session.jsonl.zst");
        let status = std::process::Command::new("mkfifo").arg(&archive).status().unwrap();
        assert!(status.success());
        let (start_writing, writer_gate) = mpsc::channel::<()>();
        let fifo = archive.clone();
        let writer = std::thread::spawn(move || {
            let file = std::fs::OpenOptions::new().write(true).open(fifo).unwrap();
            writer_gate.recv().unwrap();
            let mut encoder = zstd::Encoder::new(file, 1).unwrap();
            let mut chunk = vec![0_u8; 64 * 1024];
            for round in 0..1024_u32 {
                for (index, byte) in chunk.iter_mut().enumerate() {
                    *byte = (index as u32)
                        .wrapping_mul(2_654_435_761)
                        .wrapping_add(round)
                        .to_le_bytes()[1];
                }
                if let Err(error) = encoder.write_all(&chunk).and_then(|()| encoder.flush()) {
                    return Some(error.kind());
                }
            }
            encoder.finish().err().map(|error| error.kind())
        });
        let source = JsString::from(archive.to_str().unwrap());
        assert_eq!(SPOOL_TIMEOUT, Duration::from_secs(90));
        let prefix = JsString::from(directory.path().join("pi-transcript-").to_str().unwrap());
        let error = read_archived_transcript(&source, &prefix, Duration::from_millis(200), |_| -> Result<(), _> {
            panic!("a timed-out transcript must not reach the reader")
        })
        .unwrap_err();
        let remaining: Vec<_> = fs::read_dir(directory.path())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        assert_eq!(remaining, [archive]);
        assert_eq!(
            error.message,
            JsString::from("Timed out decompressing session transcript: ") + &source
        );
        start_writing.send(()).unwrap();
        assert_eq!(writer.join().unwrap(), Some(ErrorKind::BrokenPipe));
    }
}
