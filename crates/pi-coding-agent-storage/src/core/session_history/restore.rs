//! One lazy walk of compacted ancestors for the custom-state readers of a session start.

use super::*;
use std::collections::HashMap;
use std::sync::Mutex;

/// Views hold a weak reference to the emission's scope. An iterator can retain the
/// scan without keeping the scope alive for subsequent lookups.
#[derive(Clone, Default)]
pub struct RestoreHistory(Arc<Mutex<Option<RestoreScan>>>);

/// Record byte ranges, not payloads. Each type's ranges are in newest-first order.
pub(super) type CustomOffsets = HashMap<JsString, Vec<FileRange>>;

struct RestoreScan {
    path: JsString,
    parent: JsString,
    next_id: Option<JsString>,
    transcript: ReverseEntries,
    offsets: CustomOffsets,
}

impl RestoreHistory {
    pub(super) fn entry(
        &self,
        path: &JsString,
        parent: &JsString,
        kind: &JsString,
        index: usize,
    ) -> Result<Option<SessionEntry>, SessionManagerError> {
        let mut slot = self.0.lock().expect("restore history lock");
        if slot
            .as_ref()
            .is_none_or(|scan| scan.path != *path || scan.parent != *parent)
        {
            *slot = Some(RestoreScan {
                path: path.clone(),
                parent: parent.clone(),
                next_id: Some(parent.clone()),
                transcript: ReverseEntries::open(path)?,
                offsets: HashMap::new(),
            });
        }
        let scan = slot.as_mut().expect("initialized restore scan");
        scan.entry(kind, index)
    }
}

impl RestoreScan {
    fn entry(&mut self, kind: &JsString, index: usize) -> Result<Option<SessionEntry>, SessionManagerError> {
        if let Some(&range) = self.offsets.get(kind).and_then(|entries| entries.get(index)) {
            return self.transcript.read_range(range).map_err(error);
        }
        if self.next_id.is_none() {
            return Ok(None);
        }
        let keep = EntryFilter::CustomType(kind.clone());
        let next = self
            .transcript
            .next_ancestor(&mut self.next_id, &keep, Some(&mut self.offsets))?;
        Ok(next.map(|(entry, _)| entry))
    }
}
