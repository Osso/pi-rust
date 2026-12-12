//! Search pages use the same branch and open transcript as their match count.

use super::*;

/// A position returned by the scan, valid only for its page reader.
#[derive(Clone, Copy)]
pub struct HistoryPosition(Location);

#[derive(Clone, Copy)]
enum Location {
    Branch(usize),
    File(FileRange),
}

pub struct HistoryPageReader<'a> {
    branch: &'a [SessionEntry],
    transcript: Option<ReverseEntries>,
    keep: EntryFilter,
}

impl HistorySession {
    /// Visit every in-bounds ancestor in reverse order without retaining the decoded transcript.
    pub fn scan_reverse(
        &self,
        since: Option<f64>,
        until: Option<f64>,
        mut visit: impl FnMut(HistoryPosition, &SessionEntry),
    ) -> Result<HistoryPageReader<'_>, SessionManagerError> {
        let keep = EntryFilter::time_bounds(since, until);
        let (branch, path, mut parent) = match self {
            Self::Current { branch, path } => (branch.as_slice(), path, preceding_parent(branch)),
            Self::Parent { path } => (&[][..], path, None),
        };
        for (index, entry) in branch.iter().enumerate().rev() {
            if keep.accepts_entry(entry) {
                visit(HistoryPosition(Location::Branch(index)), entry);
            }
        }
        let mut transcript = None;
        if matches!(self, Self::Parent { .. }) || (parent.is_some() && !path.is_empty()) {
            let mut reader = ReverseEntries::open(path)?;
            while let Some((entry, range)) = reader.next_ancestor(&mut parent, &keep, None)? {
                visit(HistoryPosition(Location::File(range)), &entry);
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

impl HistoryPageReader<'_> {
    pub fn read(&mut self, position: HistoryPosition) -> Result<Option<SessionEntry>, SessionManagerError> {
        match position.0 {
            Location::Branch(index) => Ok(self.branch.get(index).cloned()),
            Location::File(range) => {
                let Some(reader) = self.transcript.as_mut() else {
                    return Ok(None);
                };
                match reader.read_range(range) {
                    Ok(entry) => Ok(entry.filter(|entry| self.keep.accepts_entry(entry))),
                    Err(cause) if cause.kind() == std::io::ErrorKind::UnexpectedEof => Ok(None),
                    Err(cause) => Err(error(cause)),
                }
            }
        }
    }
}
