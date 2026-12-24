//! One lazy walk of compacted ancestors for the custom-state readers of a session start.
//!
//! Compacted records never change, so a long walk is saved in the control database. The next
//! start walks only the records that were compacted since then.

use super::super::session_control_db::{read_session_history_walk, write_session_history_walk};
use super::*;
use std::collections::HashMap;
use std::sync::Mutex;

/// A walk over fewer bytes is repeated at each start instead of saved.
const MIN_SAVED_BYTES: u64 = 8 * 1024 * 1024;

/// Views hold a weak reference to the emission's scope. An iterator can retain the
/// scan without keeping the scope alive for subsequent lookups.
#[derive(Clone, Default)]
pub struct RestoreHistory {
    control_db_path: Option<JsString>,
    scan: Arc<Mutex<Option<RestoreScan>>>,
}

/// Record byte ranges, not payloads. Each type's ranges are in newest-first order.
type CustomOffsets = HashMap<String, Vec<FileRange>>;

struct RestoreScan {
    path: JsString,
    parent: JsString,
    next_id: Result<Option<JsString>, SessionManagerError>,
    transcript: ReverseEntries,
    /// The visited records: from `newest` back to the record that starts at `oldest_start`.
    newest: Option<WalkedRecord>,
    oldest_start: u64,
    offsets: CustomOffsets,
    saved: Option<SavedWalk>,
    unsaved_bytes: u64,
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct WalkedRecord {
    id: String,
    start: u64,
}

/// Valid only while the record `newest` is still at its position: a rewrite of older records moves it.
#[derive(serde::Serialize, serde::Deserialize)]
struct SavedWalk {
    newest: WalkedRecord,
    oldest_start: u64,
    /// Parent of the oldest visited record, or `None` at the root.
    next_id: Option<String>,
    offsets: CustomOffsets,
}

impl RestoreHistory {
    pub(crate) fn new(control_db_path: Option<JsString>) -> Self {
        Self {
            control_db_path: control_db_path.filter(|path| !path.is_empty()),
            scan: Arc::default(),
        }
    }

    pub(super) fn entry(
        &self,
        path: &JsString,
        parent: &JsString,
        kind: &JsString,
        index: usize,
    ) -> Result<Option<SessionEntry>, SessionManagerError> {
        let mut slot = self.scan.lock().expect("restore history lock");
        if slot
            .as_ref()
            .is_none_or(|scan| scan.path != *path || scan.parent != *parent)
        {
            *slot = Some(RestoreScan {
                path: path.clone(),
                parent: parent.clone(),
                next_id: Ok(Some(parent.clone())),
                transcript: ReverseEntries::open(path)?,
                newest: None,
                oldest_start: 0,
                offsets: HashMap::new(),
                saved: self.read_saved_walk(path),
                unsaved_bytes: 0,
            });
        }
        let scan = slot.as_mut().expect("initialized restore scan");
        scan.entry(&kind.to_utf8_lossy(), index)
    }

    /// Without a readable saved walk, the scan reads the transcript.
    fn read_saved_walk(&self, path: &JsString) -> Option<SavedWalk> {
        let db = self.control_db_path.as_ref()?;
        let saved = read_session_history_walk(db, path)
            .map_err(|error| error.to_string())
            .and_then(|walk| {
                walk.map(|walk| serde_json::from_str(&walk).map_err(|error| error.to_string()))
                    .transpose()
            });
        saved.unwrap_or_else(|error| {
            eprintln!(
                "Cannot read the saved history walk of {}: {error}",
                path.to_utf8_lossy()
            );
            None
        })
    }

    /// Saves a long walk for the next start of the session.
    pub fn save(&self) {
        let slot = self.scan.lock().expect("restore history lock");
        let Some((db, scan)) = self.control_db_path.as_ref().zip(slot.as_ref()) else {
            return;
        };
        let Some(walk) = scan.walk_to_save() else { return };
        let written = serde_json::to_string(&walk)
            .map_err(|error| error.to_string())
            .and_then(|walk| write_session_history_walk(db, &scan.path, &walk).map_err(|error| error.to_string()));
        if let Err(error) = written {
            eprintln!("Cannot save the history walk of {}: {error}", scan.path.to_utf8_lossy());
        }
    }
}

impl RestoreScan {
    fn entry(&mut self, kind: &str, index: usize) -> Result<Option<SessionEntry>, SessionManagerError> {
        loop {
            if let Some(&range) = self.offsets.get(kind).and_then(|entries| entries.get(index)) {
                return self.transcript.read_range(range).map_err(error);
            }
            let Some(next_id) = self.next_id.as_ref().map_err(Clone::clone)? else {
                return Ok(None);
            };
            // A failed refill lost part of a line. No other reader can advance this scan.
            let next = self
                .transcript
                .next_link(next_id)
                .inspect_err(|cause| self.next_id = Err(cause.clone()))?;
            let Some((link, range)) = next else {
                return Ok(None);
            };
            self.visit(link, range);
        }
    }

    fn visit(&mut self, link: ChainLink, range: FileRange) {
        let record = WalkedRecord {
            id: link.id.unwrap_or_default().to_utf8_lossy(),
            start: range.start,
        };
        let is_saved = |saved: &mut SavedWalk| saved.newest.start == record.start && saved.newest.id == record.id;
        if let Some(saved) = self.saved.take_if(is_saved) {
            self.newest.get_or_insert(record);
            self.continue_from(saved);
            return;
        }
        if self.newest.is_none() {
            self.oldest_start = range.start + range.len as u64;
            self.newest = Some(record);
        }
        self.unsaved_bytes += self.oldest_start - range.start;
        self.oldest_start = range.start;
        self.next_id = Ok(link.parent_id);
        if let Some(kind) = link.custom_type {
            self.offsets.entry(kind.to_utf8_lossy()).or_default().push(range);
        }
    }

    fn continue_from(&mut self, saved: SavedWalk) {
        for (kind, ranges) in saved.offsets {
            self.offsets.entry(kind).or_default().extend(ranges);
        }
        self.next_id = Ok(saved.next_id.map(JsString::from));
        self.oldest_start = saved.oldest_start;
        self.transcript.continue_before(saved.oldest_start);
    }

    fn walk_to_save(&self) -> Option<SavedWalk> {
        if self.unsaved_bytes < MIN_SAVED_BYTES {
            return None;
        }
        let next_id = self.next_id.as_ref().ok()?;
        let saved_id = next_id.as_ref().map(JsString::to_utf8_lossy);
        // A lone surrogate does not survive the conversion, so the chain could not continue.
        if saved_id.as_deref().map(JsString::from) != *next_id {
            return None;
        }
        Some(SavedWalk {
            newest: self.newest.clone()?,
            oldest_start: self.oldest_start,
            next_id: saved_id,
            offsets: self.offsets.clone(),
        })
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
