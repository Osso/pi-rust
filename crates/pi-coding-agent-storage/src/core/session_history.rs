//! Frozen search-only session history traversal, including compacted ancestors.
use super::session_manager::{SessionEntry, SessionManagerError};
use super::session_transcript::{create_session_transcript_read_stream, read_session_transcript_path};
use std::borrow::Cow;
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

    /// Next ancestor with id `expected` (any entry when `None`) that `keep` accepts, newest first.
    /// Lines whose skeleton shows another id or a rejected kind are never fully parsed.
    fn next_ancestor(
        &mut self,
        expected: &mut Option<JsString>,
        keep: &EntryFilter,
    ) -> Result<Option<SessionEntry>, SessionManagerError> {
        while let Some(line) = self.next_line()? {
            let Some(link) = chain_link(&line) else {
                continue;
            };
            if expected
                .as_ref()
                .is_some_and(|expected| link.id.as_ref() != Some(expected))
            {
                continue;
            }
            *expected = link.parent_id.filter(|id| !id.is_empty());
            if keep.accepts(link.custom_type.as_ref())
                && let Some(entry) = parse_entry(&line)
            {
                return Ok(Some(entry));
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
}

impl EntryFilter {
    fn accepts(&self, custom_type: Option<&Option<JsString>>) -> bool {
        match self {
            Self::All => true,
            Self::CustomType(wanted) => custom_type.is_none_or(|found| found.as_ref() == Some(wanted)),
        }
    }

    fn accepts_entry(&self, entry: &SessionEntry) -> bool {
        match self {
            Self::All => true,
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

/// Parent-chain fields of one entry line. `custom_type` is `None` when unknown (full parse needed),
/// `Some(None)` when the line is not a `custom` entry.
struct ChainLink {
    id: Option<JsString>,
    parent_id: Option<JsString>,
    custom_type: Option<Option<JsString>>,
}

/// The fields `parse_entry` would expose, read without building the lossless value when possible.
#[derive(serde::Deserialize)]
struct LineSkeleton<'a> {
    #[serde(rename = "type", borrow, default)]
    entry_type: Option<Cow<'a, str>>,
    #[serde(borrow, default)]
    id: Option<Cow<'a, str>>,
    #[serde(rename = "parentId", borrow, default)]
    parent_id: Option<Cow<'a, str>>,
    #[serde(rename = "customType", borrow, default)]
    custom_type: Option<Cow<'a, str>>,
}

/// `None` for lines that are not entries. A line serde rejects (invalid UTF-8, duplicate or
/// non-string chain fields, lone surrogates, deep nesting) takes the full lossless parse instead.
fn chain_link(line: &[u8]) -> Option<ChainLink> {
    let Ok(skeleton) = serde_json::from_slice::<LineSkeleton<'_>>(line) else {
        let entry = parse_entry(line)?;
        return Some(ChainLink {
            id: entry.id().cloned(),
            parent_id: entry.parent_id().cloned(),
            custom_type: None,
        });
    };
    let entry_type = skeleton.entry_type.as_deref();
    if entry_type == Some("session") {
        return None;
    }
    let is_custom = entry_type == Some("custom");
    Some(ChainLink {
        id: skeleton.id.as_deref().map(JsString::from),
        parent_id: skeleton.parent_id.as_deref().map(JsString::from),
        custom_type: Some(
            skeleton
                .custom_type
                .as_deref()
                .filter(|_| is_custom)
                .map(JsString::from),
        ),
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
        // TS yields the raw non-record value, but its only consumer skips it: it has no `id`.
        super::session_manager::FileEntry::Json(_) => None,
    }
}

pub struct SessionHistoryReverse {
    branch: std::iter::Rev<std::vec::IntoIter<SessionEntry>>,
    parent: Option<JsString>,
    path: Option<JsString>,
    transcript: Option<ReverseEntries>,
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
    fn next_ancestor(&mut self) -> Result<Option<SessionEntry>, SessionManagerError> {
        if self.transcript.is_none() {
            self.transcript = Some(ReverseEntries::open(self.path.as_ref().expect("checked path"))?);
        }
        let transcript = self.transcript.as_mut().expect("opened transcript");
        transcript.next_ancestor(&mut self.parent, &self.keep)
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
        let result = transcript.next_ancestor(&mut self.expected_id, &EntryFilter::All);
        if !matches!(result, Ok(Some(_))) || self.expected_id.is_none() {
            self.done = true;
            self.transcript = None;
        }
        result.transpose()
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

fn history_reverse(
    branch: Vec<SessionEntry>,
    session_file: Option<JsString>,
    keep: EntryFilter,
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
        keep,
        done: false,
    }
}
