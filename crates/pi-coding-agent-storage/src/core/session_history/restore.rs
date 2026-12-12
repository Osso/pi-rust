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
    next_id: Result<Option<JsString>, SessionManagerError>,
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
                next_id: Ok(Some(parent.clone())),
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
        let next_id = self.next_id.as_mut().map_err(|cause| cause.clone())?;
        if next_id.is_none() {
            return Ok(None);
        }
        let keep = EntryFilter::CustomType(kind.clone());
        // A failed refill lost part of a line. No other reader can advance this scan.
        self.transcript
            .next_ancestor(next_id, &keep, Some(&mut self.offsets))
            .inspect_err(|cause| self.next_id = Err(cause.clone()))
            .map(|next| next.map(|(entry, _)| entry))
    }
}

#[test]
fn shared_restore_reports_a_truncated_scan_to_each_reader() {
    use std::io::Write;

    let mut file = tempfile::NamedTempFile::new().unwrap();
    let path = JsString::from(file.path().to_str().unwrap());
    writeln!(
        file,
        r#"{{"type":"custom","id":"old","customType":"old","data":"{}"}}"#,
        "x".repeat(96 * 1024)
    )
    .unwrap();
    writeln!(
        file,
        r#"{{"type":"custom","id":"last","parentId":"old","customType":"last","data":1}}"#
    )
    .unwrap();
    let history = RestoreHistory::default();
    let parent = JsString::from("last");
    let lookup = |kind: &str| history.entry(&path, &parent, &kind.into(), 0);
    assert!(lookup("last").unwrap().is_some());
    file.as_file().set_len(1).unwrap();
    let failure = lookup("old").unwrap_err();
    assert_eq!(lookup("another").unwrap_err(), failure);
}
