//! Frozen search-only session history traversal, including compacted ancestors.
use super::session_manager::{SessionEntry, SessionManagerError};
use super::session_transcript::{create_session_transcript_read_stream, read_session_transcript_path};
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom};

use pi_js_compat::js_json::{JsString, encode_node_utf8};
const READ_BUFFER_SIZE: usize = 64 * 1024;
fn error(cause: impl std::fmt::Display) -> SessionManagerError {
    SessionManagerError::new(cause.to_string())
}

struct ReverseEntries {
    file: File,
    position: u64,
    pending: Vec<u8>,
    directory: Option<tempfile::TempDir>,
}
impl ReverseEntries {
    fn open(path: &JsString) -> Result<Self, SessionManagerError> {
        let source = read_session_transcript_path(path);
        let (file, directory) = if source.ends_with(".jsonl.zst") {
            let directory = tempfile::Builder::new()
                .prefix("pi-history-")
                .tempdir()
                .map_err(error)?;
            let plain = directory.path().join("transcript.jsonl");
            let mut output = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&plain)
                .map_err(error)?;
            super::session_transcript_spool::copy_spool_bytes(
                &source,
                &mut create_session_transcript_read_stream(&source).map_err(SessionManagerError::from)?,
                &mut output,
            )
            .map_err(SessionManagerError::from)?;
            (File::open(plain).map_err(error)?, Some(directory))
        } else {
            (open_history_file(&source)?, None)
        };
        let position = file.metadata().map_err(error)?.len();
        Ok(Self {
            file,
            position,
            pending: Vec::new(),
            directory,
        })
    }
    /// Next parsed entry, newest first. With `id`, lines that cannot hold that id are skipped unparsed.
    fn next_entry(&mut self, id: Option<&JsString>) -> Result<Option<SessionEntry>, SessionManagerError> {
        let needle = id.and_then(plain_json_string);
        loop {
            if let Some(index) = self.pending.iter().rposition(|b| *b == b'\n') {
                let line = self.pending.split_off(index + 1);
                self.pending.pop();
                if needle.as_deref().is_some_and(|needle| !may_contain(&line, needle)) {
                    continue;
                }
                if let Some(entry) = parse_entry(&line) {
                    return Ok(Some(entry));
                }
                continue;
            }
            if self.position == 0 {
                let line = std::mem::take(&mut self.pending);
                let entry = parse_entry(&line);
                if entry.is_none()
                    && let Some(directory) = self.directory.take()
                {
                    directory.close().map_err(error)?;
                }
                return Ok(entry);
            }
            let size = (READ_BUFFER_SIZE as u64).min(self.position) as usize;
            self.position -= size as u64;
            self.file.seek(SeekFrom::Start(self.position)).map_err(error)?;
            let mut buffer = vec![0; size];
            let read = self.file.read(&mut buffer).map_err(error)?;
            buffer.truncate(read);
            buffer.append(&mut self.pending);
            self.pending = buffer;
        }
    }
}
/// The quoted JSON form of `id` when it needs no escaping, as session writers emit ids.
fn plain_json_string(id: &JsString) -> Option<String> {
    let id = String::from_utf16(id.units()).ok()?;
    let plain = id.chars().all(|c| c >= ' ' && c != '"' && c != '\\');
    plain.then(|| format!("\"{id}\""))
}

/// False only when `line` is valid UTF-8 without `needle`; full parsing decides everything else.
fn may_contain(line: &[u8], needle: &str) -> bool {
    std::str::from_utf8(line).map_or(true, |line| line.contains(needle))
}

fn open_history_file(path: &JsString) -> Result<File, SessionManagerError> {
    File::open(encode_node_utf8(path)).map_err(|cause| {
        let record = pi_js_compat::node_fs::node_fs_error_record(&cause, "open", path);
        SessionManagerError::from(Box::new(pi_js_compat::node_error::NativeNodeError::from(record)))
    })
}

fn parse_entry(line: &[u8]) -> Option<SessionEntry> {
    match super::session_manager::parse_session_file_entry(String::from_utf8_lossy(line).as_ref()).ok()? {
        super::session_manager::FileEntry::Header(_) => None,
        super::session_manager::FileEntry::Entry(entry) => Some(entry),
        // TS yields the raw non-record value, but its only consumer skips it: it has no `id`.
        super::session_manager::FileEntry::Json(_) => None,
    }
}

pub struct SessionHistoryReverse {
    branch: std::iter::Rev<std::vec::IntoIter<SessionEntry>>,
    parent: Option<JsString>,
    path: Option<JsString>,
    transcript: Option<ReverseEntries>,
    done: bool,
}
impl Iterator for SessionHistoryReverse {
    type Item = Result<SessionEntry, SessionManagerError>;
    fn next(&mut self) -> Option<Self::Item> {
        if let Some(entry) = self.branch.next() {
            return Some(Ok(entry));
        }
        if self.done || self.parent.is_none() || self.path.is_none() {
            self.done = true;
            if let Some(mut transcript) = self.transcript.take()
                && let Some(directory) = transcript.directory.take()
                && let Err(cause) = directory.close()
            {
                return Some(Err(error(cause)));
            }
            return None;
        }
        let result = self.next_ancestor();
        match result {
            Ok(Some(entry)) => Some(Ok(entry)),
            Ok(None) => {
                self.done = true;
                self.transcript = None;
                None
            }
            Err(cause) => {
                self.done = true;
                self.transcript = None;
                Some(Err(cause))
            }
        }
    }
}
impl SessionHistoryReverse {
    fn next_ancestor(&mut self) -> Result<Option<SessionEntry>, SessionManagerError> {
        if self.transcript.is_none() {
            self.transcript = Some(ReverseEntries::open(self.path.as_ref().expect("checked path"))?);
        }
        let transcript = self.transcript.as_mut().expect("opened transcript");
        while let Some(entry) = transcript.next_entry(self.parent.as_ref())? {
            if entry.id() != self.parent.as_ref() {
                continue;
            }
            self.parent = entry.parent_id().filter(|id| !id.is_empty()).cloned();
            return Ok(Some(entry));
        }
        Ok(None)
    }
}
pub struct SessionFileHistoryReverse {
    path: JsString,
    transcript: Option<ReverseEntries>,
    expected_id: Option<JsString>,
    done: bool,
}

impl Iterator for SessionFileHistoryReverse {
    type Item = Result<SessionEntry, SessionManagerError>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.done {
            return None;
        }
        if self.transcript.is_none() {
            match ReverseEntries::open(&self.path) {
                Ok(transcript) => self.transcript = Some(transcript),
                Err(cause) => {
                    self.done = true;
                    return Some(Err(cause));
                }
            }
        }
        let transcript = self.transcript.as_mut().expect("opened transcript");
        while let Some(entry) = transcript.next_entry(self.expected_id.as_ref()).transpose() {
            let entry = match entry {
                Ok(entry) => entry,
                Err(cause) => {
                    self.done = true;
                    self.transcript = None;
                    return Some(Err(cause));
                }
            };
            if let Some(expected) = self.expected_id.as_ref()
                && entry.id() != Some(expected)
            {
                continue;
            }
            let parent_id = entry.parent_id().filter(|id| !id.is_empty()).cloned();
            self.expected_id = parent_id;
            if self.expected_id.is_none() {
                self.done = true;
                self.transcript = None;
            }
            return Some(Ok(entry));
        }
        self.done = true;
        self.transcript = None;
        None
    }
}

/// Search-only traversal of another runtime's persisted active branch, newest first.
pub fn read_session_file_history_reverse(path: JsString) -> SessionFileHistoryReverse {
    SessionFileHistoryReverse {
        path,
        transcript: None,
        expected_id: None,
        done: false,
    }
}

/// Lazy newest-first traversal. Never installs historical entries into model context.
pub fn read_session_history_reverse(
    branch: Vec<SessionEntry>,
    session_file: Option<JsString>,
) -> SessionHistoryReverse {
    let parent = branch
        .first()
        .and_then(|e| e.parent_id())
        .filter(|id| !id.is_empty())
        .cloned();
    SessionHistoryReverse {
        branch: branch.into_iter().rev(),
        parent,
        path: session_file.filter(|path| !path.is_empty()),
        transcript: None,
        done: false,
    }
}
