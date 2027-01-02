//! Search pages use the same branch and open transcript as their match count.

use super::*;
use crate::core::session_manager::context_entry_refs;
use std::borrow::Cow;
use std::collections::HashSet;

/// A position returned by the scan, valid only for its page reader.
#[derive(Clone, Copy)]
pub struct HistoryPosition(Location);

#[derive(Clone, Copy)]
enum Location {
    Branch(usize),
    File(FileRange),
}

/// An entry of the reverse scan.
pub enum ScannedEntry<'a> {
    Decoded(&'a SessionEntry),
    /// The stored line cannot match, so its payload was not decoded.
    Skipped {
        id: Option<JsString>,
        entry_type: Option<JsString>,
    },
}

pub struct HistoryPageReader<'a> {
    branch: &'a [SessionEntry],
    transcript: Option<ReverseEntries>,
    keep: EntryFilter,
}

impl HistorySession {
    pub(crate) fn current_snapshot(session: &SessionManager) -> Option<(Self, HashSet<JsString>)> {
        let path = session.get_session_file().filter(|path| !path.is_empty())?.clone();
        let mut loaded: Vec<_> = session.branch_from_leaf(None).collect();
        loaded.reverse();
        let parent = loaded
            .first()
            .and_then(|entry| entry.parent_id())
            .filter(|id| !id.is_empty())
            .cloned();
        let branch = loaded
            .iter()
            .copied()
            .filter(|entry| entry.entry_type() != "custom")
            .cloned()
            .collect();
        let context_ids = context_entry_refs(loaded)
            .into_iter()
            .filter_map(|entry| entry.id().cloned())
            .collect();
        Some((Self::Current { branch, path, parent }, context_ids))
    }

    /// Visit every in-bounds ancestor in reverse order without retaining the decoded transcript.
    /// Keep scan state in `T`: a damaged copy can require a fresh scan from the beginning.
    pub fn scan_reverse<T: Default>(
        &self,
        since: Option<f64>,
        until: Option<f64>,
        may_match: impl Fn(&[u8]) -> bool,
        visit: impl Fn(&mut T, HistoryPosition, ScannedEntry<'_>),
    ) -> Result<(T, HistoryPageReader<'_>), SessionManagerError> {
        let keep = EntryFilter::time_bounds(since, until);
        let (branch, path, parent) = match self {
            Self::Current { branch, path, parent } => (branch.as_slice(), path, parent),
            Self::Parent { path } => (&[][..], path, &None),
        };
        let scan = SearchScan {
            branch,
            keep: &keep,
            may_match: &may_match,
            visit: &visit,
        };
        let (entries, transcript) = if matches!(self, Self::Parent { .. }) || (parent.is_some() && !path.is_empty()) {
            let mut reader = ReverseEntries::open(path)?;
            let entries = scan.read_file(path, &mut reader, parent)?;
            (entries, Some(reader))
        } else {
            (scan.read_branch(), None)
        };
        Ok((
            entries,
            HistoryPageReader {
                branch,
                transcript,
                keep,
            },
        ))
    }
}

type Visit<'a, T> = dyn Fn(&mut T, HistoryPosition, ScannedEntry<'_>) + 'a;

struct SearchScan<'a, T> {
    branch: &'a [SessionEntry],
    keep: &'a EntryFilter,
    may_match: &'a dyn Fn(&[u8]) -> bool,
    visit: &'a Visit<'a, T>,
}

impl<T: Default> SearchScan<'_, T> {
    fn read_branch(&self) -> T {
        let mut entries = T::default();
        for (index, entry) in self.branch.iter().enumerate().rev() {
            if self.keep.accepts_entry(entry) {
                (self.visit)(
                    &mut entries,
                    HistoryPosition(Location::Branch(index)),
                    ScannedEntry::Decoded(entry),
                );
            }
        }
        entries
    }

    fn read_file(
        &self,
        path: &JsString,
        reader: &mut ReverseEntries,
        parent: &Option<JsString>,
    ) -> Result<T, SessionManagerError> {
        #[cfg(unix)]
        if reader.directory.is_none() && reader.snapshot_end >= search_copy::MIN_BYTES {
            use search_copy::ScanError;
            let path = encode_node_utf8(path);
            let end = reader.snapshot_end;
            let result = search_copy::search(std::path::Path::new(&path), &mut reader.file, |copy, file| {
                self.read_copy(copy, file, end, parent.clone())
            });
            match result {
                Ok(entries) => return Ok(entries),
                Err(ScanError::Transcript(cause)) => return Err(cause),
                Err(ScanError::Copy(cause)) => eprintln!("Cannot use the history search copy for {path}: {cause}"),
            }
        }
        #[cfg(not(unix))]
        let _ = path;
        let mut entries = self.read_branch();
        let mut parent = parent.clone();
        while let Some(AncestorLine { link, range, line }) = reader.next_ancestor_line(&mut parent, self.keep)? {
            self.visit_line(&mut entries, link, range, &line);
            if parent.is_none() {
                break;
            }
        }
        Ok(entries)
    }

    fn visit_line(&self, entries: &mut T, link: ChainLink, range: FileRange, line: &[u8]) {
        if (self.may_match)(line) {
            if let Some(entry) = parse_entry(line) {
                (self.visit)(
                    entries,
                    HistoryPosition(Location::File(range)),
                    ScannedEntry::Decoded(&entry),
                );
            }
        } else {
            self.visit_skipped(entries, link, range);
        }
    }

    fn visit_skipped(&self, entries: &mut T, link: ChainLink, range: FileRange) {
        let ChainLink { id, entry_type, .. } = link;
        (self.visit)(
            entries,
            HistoryPosition(Location::File(range)),
            ScannedEntry::Skipped { id, entry_type },
        );
    }

    #[cfg(unix)]
    fn read_copy(
        &self,
        mut copy: search_copy::CopyScan<'_>,
        file: &mut File,
        end: u64,
        mut parent: Option<JsString>,
    ) -> Result<T, search_copy::ScanError<SessionManagerError>> {
        let mut entries = self.read_branch();
        let uncovered = copy.covered..end;
        if !uncovered.is_empty() && self.read_uncovered(file, uncovered, &mut entries, &mut parent)? {
            return Ok(entries);
        }
        while let Some((range, reduced)) = copy.frames.next_line()? {
            if range.start >= end {
                continue;
            }
            if self.visit_projected_line(file, range, reduced, end, &mut entries, &mut parent)? {
                break;
            }
        }
        Ok(entries)
    }

    #[cfg(unix)]
    fn read_uncovered(
        &self,
        file: &mut File,
        range: std::ops::Range<u64>,
        entries: &mut T,
        parent: &mut Option<JsString>,
    ) -> Result<bool, search_copy::ScanError<SessionManagerError>> {
        let mut lines = ReverseLines::between(range.start, range.end, READ_BUFFER_SIZE);
        while let Some((start, line)) = lines.read_line(file).map_err(transcript_read_error)? {
            if self.visit_original_line(entries, parent, FileRange { start, len: line.len() }, &line) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    #[cfg(unix)]
    fn visit_original_line(
        &self,
        entries: &mut T,
        parent: &mut Option<JsString>,
        range: FileRange,
        line: &[u8],
    ) -> bool {
        let Some(link) = advance_chain(line, parent, self.keep) else {
            return false;
        };
        if link.accepted {
            self.visit_line(entries, link, range, line);
        }
        parent.is_none()
    }

    #[cfg(unix)]
    fn visit_projected_line(
        &self,
        file: &mut File,
        mut range: FileRange,
        reduced: &[u8],
        end: u64,
        entries: &mut T,
        parent: &mut Option<JsString>,
    ) -> Result<bool, search_copy::ScanError<SessionManagerError>> {
        if end - range.start < range.len as u64 {
            // An append completed a record that was cut at the captured EOF.
            range.len = (end - range.start) as usize;
            let line = read_line_range(file, range).map_err(transcript_read_error)?;
            return Ok(self.visit_original_line(entries, parent, range, &line));
        }
        let Some(link) = advance_chain(reduced, parent, self.keep) else {
            return Ok(false);
        };
        if link.accepted {
            if (self.may_match)(reduced) {
                let line = read_line_range(file, range).map_err(transcript_read_error)?;
                self.visit_line(entries, link, range, &line);
            } else {
                self.visit_skipped(entries, link, range);
            }
        }
        Ok(parent.is_none())
    }
}

#[cfg(unix)]
fn transcript_read_error(cause: std::io::Error) -> search_copy::ScanError<SessionManagerError> {
    search_copy::ScanError::Transcript(error(cause))
}

#[cfg(all(test, unix))]
#[test]
fn search_copy_keeps_captured_eof_after_another_search_copies_a_completed_line() {
    use std::io::Write;
    let mut file = tempfile::NamedTempFile::new().unwrap();
    let padding = "p".repeat(search_copy::MIN_BYTES as usize);
    writeln!(
        file,
        r#"{{"type":"custom","id":"padding","customType":"fixture","data":"{padding}"}}"#
    )
    .unwrap();
    writeln!(
        file,
        r#"{{"type":"message","id":"before","parentId":null,"message":"before"}}"#
    )
    .unwrap();
    write!(
        file,
        r#"{{"type":"message","id":"after","parentId":"before","message":"after""#
    )
    .unwrap();
    let path = JsString::from(file.path().to_str().unwrap());
    let mut opened_early = ReverseEntries::open(&path).unwrap();
    writeln!(file, "}}").unwrap();
    let scan = SearchScan {
        branch: &[],
        keep: &EntryFilter::All,
        may_match: &|_| true,
        visit: &|ids: &mut Vec<JsString>, _, entry| {
            if let ScannedEntry::Decoded(entry) = entry {
                ids.push(entry.id().unwrap().clone());
            }
        },
    };
    let mut opened_later = ReverseEntries::open(&path).unwrap();
    assert_eq!(
        scan.read_file(&path, &mut opened_later, &None).unwrap(),
        ["after", "before"]
    );
    assert_eq!(scan.read_file(&path, &mut opened_early, &None).unwrap(), ["before"]);
}

impl<'a> HistoryPageReader<'a> {
    /// Borrow loaded entries from the snapshot. File entries own the decoded record.
    pub fn read(&mut self, position: HistoryPosition) -> Result<Option<Cow<'a, SessionEntry>>, SessionManagerError> {
        match position.0 {
            Location::Branch(index) => Ok(self.branch.get(index).map(Cow::Borrowed)),
            Location::File(range) => {
                let Some(reader) = self.transcript.as_mut() else {
                    return Ok(None);
                };
                match reader.read_range(range) {
                    Ok(entry) => Ok(entry.filter(|entry| self.keep.accepts_entry(entry)).map(Cow::Owned)),
                    Err(cause) if cause.kind() == std::io::ErrorKind::UnexpectedEof => Ok(None),
                    Err(cause) => Err(error(cause)),
                }
            }
        }
    }
}
