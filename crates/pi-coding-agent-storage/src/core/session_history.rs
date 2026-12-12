//! Search-only session history traversal, including compacted ancestors.
use super::session_manager::{SessionEntry, SessionManagerError};
use super::session_transcript::{create_session_transcript_read_stream, read_session_transcript_path};
use std::fs::{File, OpenOptions};
use std::sync::Arc;

mod restore;
mod search;
use restore::CustomOffsets;
pub use restore::RestoreHistory;
pub use search::{HistoryPageReader, HistoryPosition};
use std::io::{Read, Seek, SeekFrom};

use pi_js_compat::js_json::{JsString, encode_node_utf8};
const READ_BUFFER_SIZE: usize = 64 * 1024;
fn error(cause: impl std::fmt::Display) -> SessionManagerError {
    SessionManagerError::new(cause.to_string())
}

#[derive(Clone, Copy)]
struct FileRange {
    start: u64,
    len: usize,
}

struct ReverseEntries {
    file: File,
    position: u64,
    pending: Vec<u8>,
    /// The first line was returned; the next call ends the scan.
    exhausted: bool,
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
            exhausted: false,
            directory,
        })
    }
    /// Next raw line, newest first; `None` after the first line, once the private spool is closed.
    fn next_line(&mut self) -> Result<Option<Vec<u8>>, SessionManagerError> {
        loop {
            if let Some(index) = self.pending.iter().rposition(|b| *b == b'\n') {
                let line = self.pending.split_off(index + 1);
                self.pending.pop();
                return Ok(Some(line));
            }
            if self.position == 0 {
                if self.exhausted {
                    if let Some(directory) = self.directory.take() {
                        directory.close().map_err(error)?;
                    }
                    return Ok(None);
                }
                self.exhausted = true;
                return Ok(Some(std::mem::take(&mut self.pending)));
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

    /// `next_line` removes the preceding newline, except for the first line of the file.
    fn line_start(&self) -> u64 {
        if self.exhausted {
            0
        } else {
            self.position + self.pending.len() as u64 + 1
        }
    }

    /// Refills seek independently, so page reads do not move the reverse scan's cursor.
    fn read_range(&mut self, range: FileRange) -> std::io::Result<Option<SessionEntry>> {
        let mut line = vec![0; range.len];
        self.file.seek(SeekFrom::Start(range.start))?;
        self.file.read_exact(&mut line)?;
        Ok(parse_entry(&line))
    }

    /// Next ancestor with id `expected` (any entry when `None`) that `keep` accepts, newest first.
    /// Follow the parent link even when a filter rejects this line. Timestamps can run backwards.
    fn next_ancestor(
        &mut self,
        expected: &mut Option<JsString>,
        keep: &EntryFilter,
        mut offsets: Option<&mut CustomOffsets>,
    ) -> Result<Option<(SessionEntry, FileRange)>, SessionManagerError> {
        while let Some(line) = self.next_line()? {
            let Some(link) = chain_link(&line, keep) else {
                continue;
            };
            if expected
                .as_ref()
                .is_some_and(|expected| link.id.as_ref() != Some(expected))
            {
                continue;
            }
            *expected = link.parent_id.filter(|id| !id.is_empty());
            let range = FileRange {
                start: self.line_start(),
                len: line.len(),
            };
            if let Some(index) = offsets.as_deref_mut()
                && let Some(kind) = link.custom_type
            {
                index.entry(kind).or_default().push(range);
            }
            if link.accepted
                && let Some(entry) = parse_entry(&line)
            {
                return Ok(Some((entry, range)));
            }
            if expected.is_none() {
                return Ok(None);
            }
        }
        Ok(None)
    }
}

/// Which ancestors a walk yields.
enum EntryFilter {
    All,
    /// `custom` entries with this `customType`, the only ones the state-restoring extensions read.
    CustomType(JsString),
    TimeRange {
        since: Option<f64>,
        until: Option<f64>,
    },
}

fn in_time_range(timestamp: Option<&JsString>, since: Option<f64>, until: Option<f64>) -> bool {
    let Some(timestamp) = timestamp else { return false };
    let time = pi_js_compat::date::date_parse_utf16(timestamp.units());
    time.is_finite() && since.is_none_or(|start| time >= start) && until.is_none_or(|end| time <= end)
}

impl EntryFilter {
    fn time_bounds(since: Option<f64>, until: Option<f64>) -> Self {
        if since.is_none() && until.is_none() {
            Self::All
        } else {
            Self::TimeRange { since, until }
        }
    }

    fn accepts_skeleton(&self, skeleton: &super::session_manager::EntrySkeleton<'_>) -> bool {
        match self {
            Self::All => true,
            Self::TimeRange { since, until } => {
                let timestamp = skeleton.timestamp.as_deref().map(JsString::from);
                in_time_range(timestamp.as_ref(), *since, *until)
            }
            Self::CustomType(wanted) => {
                skeleton.entry_type.as_deref() == Some("custom")
                    && skeleton.custom_type.as_deref().is_some_and(|found| wanted == found)
            }
        }
    }

    fn accepts_entry(&self, entry: &SessionEntry) -> bool {
        match self {
            Self::All => true,
            Self::TimeRange { since, until } => in_time_range(entry.timestamp(), *since, *until),
            Self::CustomType(wanted) => {
                entry.entry_type() == "custom"
                    && entry
                        .object()
                        .get("customType")
                        .and_then(pi_js_compat::js_json::JsValue::as_string)
                        == Some(wanted)
            }
        }
    }
}

/// An excluded entry still connects its child to its parent.
struct ChainLink {
    id: Option<JsString>,
    parent_id: Option<JsString>,
    accepted: bool,
    custom_type: Option<JsString>,
}

/// `None` for lines that are not entries. A line serde rejects (invalid UTF-8, duplicate or
/// non-string chain fields, lone surrogates, deep nesting) takes the full lossless parse instead.
fn chain_link(line: &[u8], keep: &EntryFilter) -> Option<ChainLink> {
    let Some(skeleton) = super::session_manager::parse_entry_skeleton(line) else {
        let entry = parse_entry(line)?;
        return Some(ChainLink {
            id: entry.id().cloned(),
            parent_id: entry.parent_id().cloned(),
            accepted: keep.accepts_entry(&entry),
            custom_type: if entry.entry_type() == "custom" {
                entry
                    .object()
                    .get("customType")
                    .and_then(pi_js_compat::js_json::JsValue::as_string)
                    .cloned()
            } else {
                None
            },
        });
    };
    if skeleton.entry_type.as_deref() == Some("session") {
        return None;
    }
    Some(ChainLink {
        id: skeleton.id.as_deref().map(JsString::from),
        parent_id: skeleton.parent_id.as_deref().map(JsString::from),
        accepted: keep.accepts_skeleton(&skeleton),
        custom_type: skeleton
            .custom_type
            .as_deref()
            .filter(|_| skeleton.entry_type.as_deref() == Some("custom"))
            .map(JsString::from),
    })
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
        // Skip non-record values because they have no `id`.
        super::session_manager::FileEntry::Json(_) => None,
    }
}

pub struct SessionHistoryReverse {
    branch: std::iter::Rev<std::vec::IntoIter<SessionEntry>>,
    parent: Option<JsString>,
    path: Option<JsString>,
    transcript: Option<ReverseEntries>,
    restore: Option<RestoreHistory>,
    custom_index: usize,
    keep: EntryFilter,
    done: bool,
}
impl Iterator for SessionHistoryReverse {
    type Item = Result<SessionEntry, SessionManagerError>;
    fn next(&mut self) -> Option<Self::Item> {
        if let Some(entry) = self.branch.by_ref().find(|entry| self.keep.accepts_entry(entry)) {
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
    pub(crate) fn with_restore_history(mut self, history: Option<Arc<RestoreHistory>>) -> Self {
        self.restore = history.as_deref().cloned();
        self
    }

    fn next_ancestor(&mut self) -> Result<Option<SessionEntry>, SessionManagerError> {
        let path = self.path.as_ref().expect("checked path");
        if let (Some(restore), EntryFilter::CustomType(kind)) = (&self.restore, &self.keep) {
            let parent = self.parent.as_ref().expect("checked parent");
            let entry = restore.entry(path, parent, kind, self.custom_index)?;
            self.custom_index += 1;
            return Ok(entry);
        }
        if self.transcript.is_none() {
            self.transcript = Some(ReverseEntries::open(path)?);
        }
        let transcript = self.transcript.as_mut().expect("opened transcript");
        Ok(transcript
            .next_ancestor(&mut self.parent, &self.keep, None)?
            .map(|(entry, _)| entry))
    }
}
pub struct SessionFileHistoryReverse {
    path: JsString,
    transcript: Option<ReverseEntries>,
    expected_id: Option<JsString>,
    keep: EntryFilter,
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
        let result = transcript.next_ancestor(&mut self.expected_id, &self.keep, None);
        if !matches!(result, Ok(Some(_))) || self.expected_id.is_none() {
            self.done = true;
            self.transcript = None;
        }
        result.transpose().map(|item| item.map(|(entry, _)| entry))
    }
}

/// Search-only traversal of another runtime's persisted active branch, newest first.
pub fn read_session_file_history_reverse(path: JsString) -> SessionFileHistoryReverse {
    SessionFileHistoryReverse {
        path,
        transcript: None,
        expected_id: None,
        keep: EntryFilter::All,
        done: false,
    }
}

/// Search the current branch and its compacted ancestors, or a parent's persisted branch.
pub enum HistorySession {
    Current { branch: Vec<SessionEntry>, path: JsString },
    Parent { path: JsString },
}

impl HistorySession {
    /// Inclusive millisecond bounds apply to both the in-memory branch and the file walk.
    pub fn entries_reverse(
        &self,
        since: Option<f64>,
        until: Option<f64>,
    ) -> Box<dyn Iterator<Item = Result<SessionEntry, SessionManagerError>>> {
        let keep = EntryFilter::time_bounds(since, until);
        match self {
            Self::Current { branch, path } => Box::new(history_reverse(branch.clone(), Some(path.clone()), keep)),
            Self::Parent { path } => Box::new(SessionFileHistoryReverse {
                keep,
                ..read_session_file_history_reverse(path.clone())
            }),
        }
    }
}

/// Lazy newest-first traversal. Never installs historical entries into model context.
pub fn read_session_history_reverse(
    branch: Vec<SessionEntry>,
    session_file: Option<JsString>,
) -> SessionHistoryReverse {
    history_reverse(branch, session_file, EntryFilter::All)
}

/// `read_session_history_reverse` limited to `custom` entries with `custom_type`, newest first.
/// Other ancestors are followed through their chain fields without a full parse.
pub fn read_session_custom_history_reverse(
    branch: Vec<SessionEntry>,
    session_file: Option<JsString>,
    custom_type: impl Into<JsString>,
) -> SessionHistoryReverse {
    history_reverse(branch, session_file, EntryFilter::CustomType(custom_type.into()))
}

fn preceding_parent(branch: &[SessionEntry]) -> Option<JsString> {
    branch
        .first()
        .and_then(SessionEntry::parent_id)
        .filter(|id| !id.is_empty())
        .cloned()
}

fn history_reverse(
    branch: Vec<SessionEntry>,
    session_file: Option<JsString>,
    keep: EntryFilter,
) -> SessionHistoryReverse {
    let parent = preceding_parent(&branch);
    SessionHistoryReverse {
        restore: None,
        custom_index: 0,
        branch: branch.into_iter().rev(),
        parent,
        path: session_file.filter(|path| !path.is_empty()),
        transcript: None,
        keep,
        done: false,
    }
}
