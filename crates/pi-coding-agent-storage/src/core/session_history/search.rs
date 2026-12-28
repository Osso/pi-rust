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
    /// A stored line that `may_match` rejects is not decoded: decoding takes most of the scan time.
    pub fn scan_reverse(
        &self,
        since: Option<f64>,
        until: Option<f64>,
        may_match: impl Fn(&[u8]) -> bool,
        mut visit: impl FnMut(HistoryPosition, ScannedEntry<'_>),
    ) -> Result<HistoryPageReader<'_>, SessionManagerError> {
        let keep = EntryFilter::time_bounds(since, until);
        let (branch, path, mut parent) = match self {
            Self::Current { branch, path, parent } => (branch.as_slice(), path, parent.clone()),
            Self::Parent { path } => (&[][..], path, None),
        };
        for (index, entry) in branch.iter().enumerate().rev() {
            if keep.accepts_entry(entry) {
                visit(HistoryPosition(Location::Branch(index)), ScannedEntry::Decoded(entry));
            }
        }
        let mut transcript = None;
        if matches!(self, Self::Parent { .. }) || (parent.is_some() && !path.is_empty()) {
            let mut reader = ReverseEntries::open(path)?;
            while let Some(AncestorLine { link, range, line }) = reader.next_ancestor_line(&mut parent, &keep)? {
                let position = HistoryPosition(Location::File(range));
                if !may_match(&line) {
                    let ChainLink { id, entry_type, .. } = link;
                    visit(position, ScannedEntry::Skipped { id, entry_type });
                } else if let Some(entry) = parse_entry(&line) {
                    visit(position, ScannedEntry::Decoded(&entry));
                }
                if parent.is_none() {
                    break;
                }
            }
            transcript = Some(reader);
        }
        Ok(HistoryPageReader {
            branch,
            transcript,
            keep,
        })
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
