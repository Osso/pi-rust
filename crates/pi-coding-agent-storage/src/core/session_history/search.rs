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
        if reader.directory.is_none() && reader.file.metadata().map_err(error)?.len() >= search_copy::MIN_BYTES {
            use search_copy::ScanError;
            let path = encode_node_utf8(path);
            let result = search_copy::search(std::path::Path::new(&path), &mut reader.file, |copy, file| {
                self.read_copy(copy, file, parent.clone())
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
        mut parent: Option<JsString>,
    ) -> Result<T, search_copy::ScanError<SessionManagerError>> {
        use search_copy::ScanError;
        let mut entries = self.read_branch();
        let mut at_root = false;
        if copy.tail.len > 0 {
            let tail = read_line_range(file, copy.tail).map_err(|cause| ScanError::Transcript(error(cause)))?;
            if let Some(link) = advance_chain(&tail, &mut parent, self.keep) {
                at_root = parent.is_none();
                if link.accepted {
                    self.visit_line(&mut entries, link, copy.tail, &tail);
                }
            }
        }
        while let Some((range, reduced)) = copy.frames.next_line()? {
            // Still check older frames for damage after reaching the root.
            if at_root {
                continue;
            }
            let Some(link) = advance_chain(reduced, &mut parent, self.keep) else {
                continue;
            };
            at_root = parent.is_none();
            if !link.accepted {
                continue;
            }
            if (self.may_match)(reduced) {
                let line = read_line_range(file, range).map_err(|cause| ScanError::Transcript(error(cause)))?;
                self.visit_line(&mut entries, link, range, &line);
            } else {
                self.visit_skipped(&mut entries, link, range);
            }
        }
        Ok(entries)
    }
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
