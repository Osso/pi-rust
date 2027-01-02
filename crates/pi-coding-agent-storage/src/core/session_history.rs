//! Search-only session history traversal, including compacted ancestors.
use super::reverse_lines::ReverseLines;
use super::session_control_db::MAILBOX_MESSAGE_RETENTION_MS;
use super::session_manager::{SessionEntry, SessionManager, SessionManagerError};
use super::session_transcript::{create_session_transcript_read_stream, read_session_transcript_path};
use std::fs::{File, OpenOptions};
use std::sync::Arc;

#[cfg(all(test, target_os = "linux"))]
mod memory_tests;
mod queued;
mod restore;
mod search;
#[cfg(unix)]
mod search_copy;
mod search_copy_path;
pub use queued::{QUEUED_MESSAGE_ENTRY, QUEUED_MESSAGES_CLEARED_ENTRY, read_undelivered_messages};
pub use restore::RestoreHistory;
pub use search::{HistoryPageReader, HistoryPosition, ScannedEntry};
pub use search_copy_path::{is_search_copy_path, lock_and_remove_search_copy};
use std::io::{Read, Seek, SeekFrom};

use pi_js_compat::js_json::{JsString, encode_node_utf8};
const READ_BUFFER_SIZE: usize = 64 * 1024;
fn error(cause: impl std::fmt::Display) -> SessionManagerError {
    SessionManagerError::new(cause.to_string())
}

#[derive(Clone, Copy, serde::Serialize, serde::Deserialize)]
struct FileRange {
    start: u64,
    len: usize,
}

struct ReverseEntries {
    file: File,
    lines: ReverseLines,
    #[cfg(unix)]
    snapshot_end: u64,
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
        let end = file.metadata().map_err(error)?.len();
        let lines = ReverseLines::new(end, READ_BUFFER_SIZE);
        Ok(Self {
            file,
            lines,
            #[cfg(unix)]
            snapshot_end: end,
            directory,
        })
    }

    /// Refills seek independently, so page reads do not move the reverse scan's cursor.
    fn read_range(&mut self, range: FileRange) -> std::io::Result<Option<SessionEntry>> {
        read_line_range(&mut self.file, range).map(|line| parse_entry(&line))
    }

    /// Next ancestor with id `expected` (any entry when `None`) that `keep` accepts, newest first.
    fn next_ancestor(
        &mut self,
        expected: &mut Option<JsString>,
        keep: &EntryFilter,
    ) -> Result<Option<(SessionEntry, FileRange)>, SessionManagerError> {
        while let Some(ancestor) = self.next_ancestor_line(expected, keep)? {
            if let Some(entry) = parse_entry(&ancestor.line) {
                return Ok(Some((entry, ancestor.range)));
            }
            if expected.is_none() {
                return Ok(None);
            }
        }
        Ok(None)
    }

    /// As `next_ancestor`, without decoding the payload.
    /// Follow the parent link even when a filter rejects this line. Timestamps can run backwards.
    fn next_ancestor_line(
        &mut self,
        expected: &mut Option<JsString>,
        keep: &EntryFilter,
    ) -> Result<Option<AncestorLine>, SessionManagerError> {
        while let Some((start, line)) = self.lines.read_line(&mut self.file).map_err(error)? {
            let Some(link) = advance_chain(&line, expected, keep) else {
                continue;
            };
            if link.accepted {
                let range = FileRange { start, len: line.len() };
                let line = line.into_owned();
                return Ok(Some(AncestorLine { link, range, line }));
            }
            if expected.is_none() {
                return Ok(None);
            }
        }
        self.close_directory()?;
        Ok(None)
    }

    /// The ancestor with id `expected` and its position, without its payload.
    fn next_link(&mut self, expected: &JsString) -> Result<Option<(ChainLink, FileRange)>, SessionManagerError> {
        while let Some((start, line)) = self.lines.read_line(&mut self.file).map_err(error)? {
            let link = chain_link(&line, &EntryFilter::All).filter(|link| link.follows(Some(expected)));
            if let Some(link) = link {
                return Ok(Some((link, FileRange { start, len: line.len() })));
            }
        }
        self.close_directory()?;
        Ok(None)
    }

    /// Continues the scan with the line that ends before `end`.
    fn continue_before(&mut self, end: u64) {
        self.lines = ReverseLines::new(end, READ_BUFFER_SIZE);
    }

    fn close_directory(&mut self) -> Result<(), SessionManagerError> {
        match self.directory.take() {
            Some(directory) => directory.close().map_err(error),
            None => Ok(()),
        }
    }
}

fn read_line_range(file: &mut File, range: FileRange) -> std::io::Result<Vec<u8>> {
    let mut line = vec![0; range.len];
    file.seek(SeekFrom::Start(range.start))?;
    file.read_exact(&mut line)?;
    Ok(line)
}

/// Question delivery belongs to the session, not a branch. Scan all branches in a
/// sliced session without loading unrelated messages into memory or model context.
/// Stop at the first entry too old to reopen a question: replies and withdrawals follow their question.
pub(super) fn read_question_entries(path: &JsString) -> Result<Vec<SessionEntry>, SessionManagerError> {
    let now = pi_js_compat::date::js_now_millis();
    let mut source = ReverseEntries::open(path)?;
    let mut entries = Vec::new();
    while let Some((_, line)) = source.lines.read_line(&mut source.file).map_err(error)? {
        // Leave unusual encodings to the lossless parser, as for `chain_link`.
        let record = serde_json::from_slice::<QuestionRecord>(&line).ok();
        if record.as_ref().is_some_and(|record| record.is_expired(now)) {
            break;
        }
        if record.is_none_or(QuestionRecord::may_record_question)
            && let Some(entry) = parse_entry(&line)
        {
            entries.push(entry);
        }
    }
    entries.reverse();
    Ok(entries)
}

/// The fields that tell whether an entry queues or settles a question.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct QuestionRecord {
    timestamp: Option<String>,
    mailbox_store_refs: Option<serde::de::IgnoredAny>,
    custom_type: Option<String>,
    message: Option<QuestionMessage>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct QuestionMessage {
    role: Option<String>,
    tool_name: Option<String>,
}

impl QuestionRecord {
    /// An entry without a readable timestamp does not end the scan.
    fn is_expired(&self, now: f64) -> bool {
        self.timestamp
            .as_deref()
            .is_some_and(|timestamp| is_older_than_retention(timestamp, now))
    }

    fn may_record_question(self) -> bool {
        self.mailbox_store_refs.is_some()
            || self.custom_type.as_deref()
                == Some(super::runtime_mailbox_transcript::RUNTIME_MAILBOX_ACCEPTANCE_CUSTOM_TYPE)
            || matches!(
                self.message.and_then(|message| message.tool_name).as_deref(),
                Some("ask_questions" | "manage_questions")
            )
    }
}

fn is_older_than_retention(timestamp: &str, now: f64) -> bool {
    pi_js_compat::date::date_parse_millis(timestamp)
        .is_some_and(|written_at| now - written_at as f64 >= MAILBOX_MESSAGE_RETENTION_MS as f64)
}

/// Forks copy entry IDs even if the parent later changes branches or compacts.
pub(crate) fn contains_entry_id(path: &JsString, id: &JsString) -> Result<bool, SessionManagerError> {
    let mut source = ReverseEntries::open(path)?;
    while let Some((_, line)) = source.lines.read_line(&mut source.file).map_err(error)? {
        if chain_link(&line, &EntryFilter::All).is_some_and(|link| link.id.as_ref() == Some(id)) {
            return Ok(true);
        }
    }
    Ok(false)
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
            Self::CustomType(wanted) => entry.custom_type() == Some(wanted),
        }
    }
}

/// An excluded entry still connects its child to its parent.
struct ChainLink {
    id: Option<JsString>,
    entry_type: Option<JsString>,
    parent_id: Option<JsString>,
    accepted: bool,
    custom_type: Option<JsString>,
}

struct AncestorLine {
    link: ChainLink,
    range: FileRange,
    line: Vec<u8>,
}

impl ChainLink {
    fn follows(&self, expected: Option<&JsString>) -> bool {
        expected.is_none_or(|expected| self.id.as_ref() == Some(expected))
    }
}

/// Follow a link even when its time bound excludes the record.
fn advance_chain(line: &[u8], expected: &mut Option<JsString>, keep: &EntryFilter) -> Option<ChainLink> {
    let mut link = chain_link(line, keep).filter(|link| link.follows(expected.as_ref()))?;
    *expected = link.parent_id.take();
    Some(link)
}

/// `None` for lines that are not entries. A line serde rejects (invalid UTF-8, duplicate or
/// non-string chain fields, lone surrogates, deep nesting) takes the full lossless parse instead.
fn chain_link(line: &[u8], keep: &EntryFilter) -> Option<ChainLink> {
    let Some(skeleton) = super::session_manager::parse_entry_skeleton(line) else {
        let entry = parse_entry(line)?;
        return Some(ChainLink {
            id: entry.id().cloned(),
            entry_type: Some(entry.entry_type()),
            parent_id: entry.parent_id().filter(|id| !id.is_empty()).cloned(),
            accepted: keep.accepts_entry(&entry),
            custom_type: entry.custom_type().cloned(),
        });
    };
    if skeleton.entry_type.as_deref() == Some("session") {
        return None;
    }
    Some(ChainLink {
        id: skeleton.id.as_deref().map(JsString::from),
        entry_type: skeleton.entry_type.as_deref().map(JsString::from),
        parent_id: skeleton
            .parent_id
            .as_deref()
            .filter(|id| !id.is_empty())
            .map(JsString::from),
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
    pub(crate) fn custom_snapshot(session: &SessionManager, custom_type: &str) -> Self {
        let keep = EntryFilter::CustomType(custom_type.into());
        let mut oldest = None;
        let mut branch = Vec::new();
        for entry in session.branch_from_leaf(None) {
            oldest = Some(entry);
            if keep.accepts_entry(entry) {
                branch.push(entry.clone());
            }
        }
        // Resume before the entire loaded branch, not before the oldest matching record.
        branch.reverse();
        let parent = oldest
            .and_then(SessionEntry::parent_id)
            .filter(|id| !id.is_empty())
            .cloned();
        history_from_snapshot(branch, session.get_session_file().cloned(), parent, keep)
    }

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
            .next_ancestor(&mut self.parent, &self.keep)?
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
        let result = transcript.next_ancestor(&mut self.expected_id, &self.keep);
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
    Current {
        branch: Vec<SessionEntry>,
        path: JsString,
        /// Parent of the oldest loaded record, before omitting non-searchable records.
        parent: Option<JsString>,
    },
    Parent {
        path: JsString,
    },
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
            Self::Current { branch, path, parent } => Box::new(history_from_snapshot(
                branch.clone(),
                Some(path.clone()),
                parent.clone(),
                keep,
            )),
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
    history_from_snapshot(branch, session_file, parent, keep)
}

fn history_from_snapshot(
    branch: Vec<SessionEntry>,
    session_file: Option<JsString>,
    parent: Option<JsString>,
    keep: EntryFilter,
) -> SessionHistoryReverse {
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
