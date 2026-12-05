use crate::shared_oracle as oracle;
use pi_coding_agent::config::get_user_state_root;
use pi_coding_agent::core::session_control_db::{get_control_db_path, read_session_metadata};
use pi_coding_agent::core::session_manager::{SessionManager, SetMetadataControlDbPathOptions};
use pi_js_compat::js_json::JsString;
use serde_json::{Value, json};
use std::fs;

const TIMESTAMP: &str = "2025-01-01T00:00:00.000Z";
const SUMMARIZED_BYTES: u64 = 8 * 1024 * 1024;
const SESSION_ID: &str = "indexed-restore";
const INDEXED_NAME: &str = "Indexed session name";

#[derive(Clone, Copy)]
enum Database {
    Explicit,
    Default,
}

struct RestoreFixture {
    _root: tempfile::TempDir,
    dir: String,
    file: String,
    db: JsString,
    header_cwd: String,
    indexed_cwd: String,
    preceding_cwd: String,
    source: oracle::TsOracle,
}

impl RestoreFixture {
    fn new(database: Database) -> Self {
        let root = tempfile::tempdir().unwrap();
        let path = |name: &str| root.path().join(name).to_str().unwrap().to_owned();
        let db = match database {
            Database::Explicit => path("explicit.sqlite").into(),
            Database::Default => get_control_db_path(get_user_state_root().unwrap()),
        };
        let source = oracle::TsOracle::spawn(
            "indexed-restore-oracle.mts",
            "packages/coding-agent/src/core/session-manager.ts",
        );
        Self {
            dir: path("sessions"),
            file: path("sessions/restore.jsonl"),
            db,
            header_cwd: path("header"),
            indexed_cwd: path("indexed"),
            preceding_cwd: path("preceding"),
            source,
            _root: root,
        }
    }

    fn header(&self, version: u8) -> String {
        json!({"type":"session","version":version,"id":SESSION_ID,"timestamp":TIMESTAMP,"cwd":self.header_cwd})
            .to_string()
    }

    fn cwd_change(&self, parent: &str) -> String {
        json!({"type":"custom_message","id":"cwd-change","parentId":parent,"timestamp":TIMESTAMP,
            "customType":"cwd_changed","content":"Working directory changed.","display":true,
            "details":{"previousCwd":self.header_cwd,"cwd":self.preceding_cwd}})
        .to_string()
    }

    fn compacted(&self, preceding_cwd: bool) -> Vec<String> {
        let mut records = vec![self.header(3)];
        let parent = if preceding_cwd {
            records.push(message_entry("root", None, "old"));
            records.push(self.cwd_change("root"));
            Some("cwd-change")
        } else {
            None
        };
        records.extend([
            message_entry("old-1", parent, "<summarized>"),
            // Retained records must still round-trip losslessly at the new cutoff.
            r#"{"type":"message","id":"kept-1","parentId":"old-1","timestamp":"2025-01-01T00:00:00.000Z","message":{"role":"user","content":"kept\ud800","timestamp":1},"extra":{"\ud800":"\udfff"}}"#.into(),
            json!({"type":"compaction","id":"compaction-1","parentId":"kept-1","timestamp":TIMESTAMP,
                "summary":"summary","firstKeptEntryId":"kept-1","tokensBefore":1000}).to_string(),
            message_entry("after-1", Some("compaction-1"), "after"),
        ]);
        records
    }

    fn legacy(&self) -> Vec<String> {
        vec![
            self.header(2),
            message_entry("old-1", None, "old"),
            self.cwd_change("old-1"),
            message_entry("new-1", Some("cwd-change"), "new"),
        ]
    }

    // Seed the actual source-written JSONL and SQLite row, or a real DB without this row.
    fn seed(&mut self, records: Vec<String>, summarized_bytes: u64, indexed_count: Option<i64>) -> u64 {
        let metadata = indexed_count.map(|count| {
            json!({"sessionPath":self.file,"id":SESSION_ID,"cwd":self.indexed_cwd,"name":INDEXED_NAME,
                "createdAt":TIMESTAMP,"modifiedAt":TIMESTAMP,"messageCount":count,"firstMessage":"old"})
        });
        let bytes = self
            .source
            .request(&json!({"op":"seed","file":self.file,"records":records,
            "summarizedBytes":summarized_bytes,"controlDbPath":self.db,"metadata":metadata}));
        bytes.as_u64().unwrap()
    }

    fn request(&self, op: &str, cwd: &str, with_db: bool) -> Value {
        let mut request = json!({"op":op,"file":self.file,"dir":self.dir,"cwd":cwd});
        if with_db {
            request["controlDbPath"] = json!(self.db);
        }
        request
    }

    fn open_native(&self, request: &Value) -> SessionManager {
        let file = JsString::from(self.file.as_str());
        let dir = JsString::from(self.dir.as_str());
        let db = request["controlDbPath"].as_str().map(JsString::from);
        let cwd_override = request["cwdOverride"].as_str().map(JsString::from);
        match request["op"].as_str().unwrap() {
            "open" => SessionManager::open_with_control_db(&file, Some(&dir), cwd_override.as_ref(), db.as_ref()),
            "readonly" => SessionManager::open_read_only_with_control_db(&file, Some(&dir), db.as_ref()),
            "continue" => SessionManager::continue_recent(&request["cwd"].as_str().unwrap().into(), Some(&dir)),
            op => panic!("Unexpected restore operation: {op}"),
        }
        .unwrap()
    }

    fn assert_roundtrip_metadata(&mut self) -> Value {
        let native = read_session_metadata(&self.db, self.file.as_str()).unwrap();
        let stored = self
            .source
            .request(&json!({"op":"metadata","file":self.file,"controlDbPath":self.db}));
        assert_eq!(serde_json::to_value(native).unwrap(), stored);
        stored
    }
}

fn message_entry(id: &str, parent: Option<&str>, content: &str) -> String {
    json!({"type":"message","id":id,"parentId":parent,"timestamp":TIMESTAMP,
        "message":{"role":"user","content":content,"timestamp":1}})
    .to_string()
}

fn snapshot(manager: &SessionManager) -> Value {
    let entries: Vec<_> = manager
        .get_entries()
        .iter()
        .map(|entry| serde_json::to_string(entry).unwrap())
        .collect();
    json!({"file":manager.get_session_file(),"cwd":manager.get_cwd(),
        "controlDbPath":manager.get_metadata_control_db_path(),"name":manager.get_session_name(),
        "persisted":manager.is_persisted(),"header":serde_json::to_string(manager.get_header().unwrap()).unwrap(),
        "entries":entries})
}

fn entry_ids(manager: &SessionManager) -> Vec<JsString> {
    manager
        .get_entries()
        .iter()
        .map(|entry| entry.id().unwrap().clone())
        .collect()
}

// Linux's per-thread rchar counter includes all actual read/pread return bytes,
// even when the data came from the page cache. DB reads count towards the bound too.
fn bytes_read() -> u64 {
    fs::read_to_string("/proc/thread-self/io")
        .unwrap()
        .lines()
        .find_map(|line| line.strip_prefix("rchar: "))
        .unwrap()
        .parse()
        .unwrap()
}

fn measured_open(fixture: &RestoreFixture, request: &Value) -> (SessionManager, u64) {
    let before = bytes_read();
    let manager = fixture.open_native(request);
    (manager, bytes_read() - before)
}

fn assert_reads(file_bytes: u64, native_bytes: u64, source: &Value, bounded: bool) {
    let source_bytes = source["bytesRead"].as_u64().unwrap();
    println!("transcript={file_bytes} native={native_bytes} source={source_bytes} bounded={bounded}");
    for (implementation, bytes) in [("TS", source_bytes), ("Rust", native_bytes)] {
        assert!(bytes > 0, "{implementation}: no read evidence");
        if bounded {
            assert!(
                bytes < file_bytes / 2,
                "{implementation}: read {bytes} of {file_bytes} bytes"
            );
        } else {
            assert!(
                bytes >= file_bytes / 2,
                "{implementation}: skipped the prefix without indexed cwd"
            );
        }
    }
}

#[test]
fn indexed_writable_open_stops_at_the_first_kept_entry_and_appends_losslessly() {
    let mut fixture = RestoreFixture::new(Database::Explicit);
    let size = fixture.seed(fixture.compacted(false), SUMMARIZED_BYTES, Some(3));
    let request = fixture.request("open", &fixture.header_cwd, true);
    let expected = fixture.source.request(&request);
    let (mut manager, bytes) = measured_open(&fixture, &request);
    assert_reads(size, bytes, &expected, true);
    assert_eq!(snapshot(&manager), expected["state"]);
    assert_eq!(manager.get_cwd(), &fixture.indexed_cwd);
    assert_eq!(entry_ids(&manager), ["kept-1", "compaction-1", "after-1"]);
    let initial = fixture.assert_roundtrip_metadata();
    assert_eq!(initial["messageCount"], 3);
    assert_eq!(initial["name"], INDEXED_NAME);

    let original = fs::read(&fixture.file).unwrap();
    let mut override_request = request.clone();
    override_request["cwdOverride"] = json!(fixture.preceding_cwd);
    let expected_override = fixture.source.request(&override_request);
    let (overridden, override_bytes) = measured_open(&fixture, &override_request);
    assert_reads(size, override_bytes, &expected_override, true);
    assert_eq!(snapshot(&overridden), expected_override["state"]);
    assert_eq!(overridden.get_cwd(), &fixture.preceding_cwd);
    assert_eq!(fixture.assert_roundtrip_metadata(), initial);

    let message =
        serde_json::from_str(r#"{"role":"user","content":"native\udfff","timestamp":1735689604000}"#).unwrap();
    let appended = manager.append_message(message).unwrap();
    assert_eq!(manager.get_leaf_id(), Some(&appended));
    assert!(fs::read(&fixture.file).unwrap().starts_with(&original));
    let reopened = fixture.source.request(&request);
    assert_eq!(snapshot(&manager), reopened["state"]);
    let stored = fixture.assert_roundtrip_metadata();
    assert_eq!(stored["cwd"], fixture.indexed_cwd);
    assert_eq!(stored["messageCount"], 4);
    assert_eq!(stored["firstMessage"], "old");
}

#[test]
fn continue_recent_forwards_the_database_and_uses_indexed_cwd_before_scanning() {
    let mut fixture = RestoreFixture::new(Database::Default);
    let size = fixture.seed(fixture.compacted(true), SUMMARIZED_BYTES, Some(4));
    let request = fixture.request("continue", &fixture.indexed_cwd, true);
    let expected = fixture.source.request(&request);
    let (manager, bytes) = measured_open(&fixture, &request);
    assert_eq!(manager.get_metadata_control_db_path(), Some(&fixture.db));
    assert_eq!(manager.get_cwd(), &fixture.indexed_cwd);
    assert_eq!(snapshot(&manager), expected["state"]);
    assert_reads(size, bytes, &expected, true);
    assert_eq!(entry_ids(&manager), ["kept-1", "compaction-1", "after-1"]);
}

#[test]
fn indexed_read_only_open_stops_at_the_cutoff_without_attaching_or_rewriting() {
    let mut fixture = RestoreFixture::new(Database::Explicit);
    let size = fixture.seed(fixture.compacted(true), SUMMARIZED_BYTES, Some(4));
    let original = fs::read(&fixture.file).unwrap();
    let initial = fixture.assert_roundtrip_metadata();
    let request = fixture.request("readonly", &fixture.header_cwd, true);
    let expected = fixture.source.request(&request);
    let (manager, bytes) = measured_open(&fixture, &request);
    assert_reads(size, bytes, &expected, true);
    assert_eq!(snapshot(&manager), expected["state"]);
    assert_eq!(manager.get_cwd(), &fixture.indexed_cwd);
    assert_eq!(entry_ids(&manager), ["kept-1", "compaction-1", "after-1"]);
    assert_eq!(manager.get_metadata_control_db_path(), None);
    assert_eq!(manager.get_session_name(), None);
    assert!(!manager.is_persisted());
    assert_eq!(fs::read(&fixture.file).unwrap(), original);
    assert_eq!(fixture.assert_roundtrip_metadata(), initial);
}

#[test]
fn missing_index_row_or_no_database_still_reads_the_preceding_cwd_or_header() {
    for preceding in [false, true] {
        for indexed in [false, true] {
            let mut fixture = RestoreFixture::new(Database::Explicit);
            let count = if preceding { 4 } else { 3 };
            let size = fixture.seed(fixture.compacted(preceding), SUMMARIZED_BYTES, indexed.then_some(count));
            // A present row must not affect an open without a supplied DB.
            for op in ["open", "readonly"] {
                let request = fixture.request(op, &fixture.header_cwd, !indexed);
                let expected = fixture.source.request(&request);
                let (manager, bytes) = measured_open(&fixture, &request);
                let cwd = if preceding {
                    &fixture.preceding_cwd
                } else {
                    &fixture.header_cwd
                };
                assert_eq!(manager.get_cwd(), cwd);
                assert_eq!(entry_ids(&manager), ["kept-1", "compaction-1", "after-1"]);
                assert_eq!(snapshot(&manager), expected["state"]);
                assert_reads(size, bytes, &expected, false);
            }
        }
    }
}

#[test]
fn sliced_open_without_an_index_row_counts_the_whole_transcript_into_metadata() {
    // The seed pads the summarized message with `x`, so it starts the first message without a preceding root.
    for (preceding, count, first) in [(false, 3, "xxxx"), (true, 4, "old")] {
        let mut fixture = RestoreFixture::new(Database::Explicit);
        fixture.seed(fixture.compacted(preceding), SUMMARIZED_BYTES, None);
        let mut manager = fixture.open_native(&fixture.request("open", &fixture.header_cwd, true));
        assert_eq!(entry_ids(&manager), ["kept-1", "compaction-1", "after-1"]);
        let options = SetMetadataControlDbPathOptions {
            index_message_text: None,
            cwd_override: None,
        };
        manager
            .set_metadata_control_db_path(Some(&fixture.db), options)
            .unwrap();
        let stored = read_session_metadata(&fixture.db, fixture.file.as_str())
            .unwrap()
            .unwrap();
        assert_eq!(stored.message_count, count);
        assert!(stored.first_message.starts_with(first), "preceding={preceding}");
    }
}

#[test]
fn continue_recent_without_an_index_row_keeps_fallback_and_binds_new_sessions() {
    let mut fixture = RestoreFixture::new(Database::Default);
    let size = fixture.seed(fixture.compacted(true), SUMMARIZED_BYTES, None);
    let request = fixture.request("continue", &fixture.header_cwd, true);
    let expected = fixture.source.request(&request);
    let (manager, bytes) = measured_open(&fixture, &request);
    assert_eq!(manager.get_cwd(), &fixture.preceding_cwd);
    assert_eq!(manager.get_metadata_control_db_path(), Some(&fixture.db));
    assert_eq!(snapshot(&manager), expected["state"]);
    assert_reads(size, bytes, &expected, false);

    let request = fixture.request("continue", &fixture.indexed_cwd, true);
    let expected = fixture.source.request(&request)["state"].clone();
    let manager = fixture.open_native(&request);
    assert_ne!(manager.get_session_id(), SESSION_ID);
    assert_eq!(manager.get_metadata_control_db_path(), Some(&fixture.db));
    assert_eq!(manager.get_cwd(), &fixture.indexed_cwd);
    assert_eq!(manager.get_session_dir(), &fixture.dir);
    assert!(!pi_js_compat::node_fs::exists_sync(manager.get_session_file().unwrap()));
    let state = snapshot(&manager);
    for field in ["cwd", "controlDbPath", "name", "persisted", "entries"] {
        assert_eq!(state[field], expected[field], "new-session field {field}");
    }
}

#[test]
fn legacy_v2_read_only_restore_prefers_indexed_cwd_but_does_not_migrate_on_disk() {
    for indexed in [false, true] {
        let mut fixture = RestoreFixture::new(Database::Explicit);
        fixture.seed(fixture.legacy(), 0, indexed.then_some(2));
        let original = fs::read(&fixture.file).unwrap();
        let initial = fixture.assert_roundtrip_metadata();
        for with_db in [false, true] {
            let request = fixture.request("readonly", &fixture.header_cwd, with_db);
            let expected = fixture.source.request(&request);
            let manager = fixture.open_native(&request);
            let cwd = if indexed && with_db {
                &fixture.indexed_cwd
            } else {
                &fixture.header_cwd
            };
            assert_eq!(manager.get_cwd(), cwd);
            assert_eq!(manager.get_header().unwrap().version(), Some(3.0));
            assert_eq!(entry_ids(&manager), ["old-1", "cwd-change", "new-1"]);
            assert_eq!(snapshot(&manager), expected["state"]);
            assert_eq!(fs::read(&fixture.file).unwrap(), original);
            assert_eq!(fixture.assert_roundtrip_metadata(), initial);
        }
    }
}

#[test]
fn legacy_v2_writable_restore_uses_indexed_or_header_cwd_and_preserves_migration_bytes() {
    for indexed in [false, true] {
        let mut fixture = RestoreFixture::new(Database::Explicit);
        fixture.seed(fixture.legacy(), 0, indexed.then_some(2));
        let original = fs::read(&fixture.file).unwrap();
        let initial = fixture.assert_roundtrip_metadata();
        for with_db in [false, true] {
            fs::write(&fixture.file, &original).unwrap();
            let request = fixture.request("open", &fixture.header_cwd, with_db);
            let expected = fixture.source.request(&request);
            let migrated = fs::read(&fixture.file).unwrap();
            assert_ne!(original, migrated);
            fs::write(&fixture.file, &original).unwrap();
            let manager = fixture.open_native(&request);
            let expected_cwd = if indexed && with_db {
                &fixture.indexed_cwd
            } else {
                &fixture.header_cwd
            };
            assert_eq!(manager.get_cwd(), expected_cwd);
            assert_eq!(entry_ids(&manager), ["old-1", "cwd-change", "new-1"]);
            assert_eq!(snapshot(&manager), expected["state"]);
            assert_eq!(fs::read(&fixture.file).unwrap(), migrated);
            assert_eq!(fixture.source.request(&request)["state"], expected["state"]);
            assert_eq!(fixture.assert_roundtrip_metadata(), initial);
        }
    }
}

/// Compacted transcript whose only cwd change sits behind lines the cutoff scan must classify exactly.
fn write_cwd_scan_fixture(path: &std::path::Path, malformed_ancestor_gap: bool) {
    let message = |id: &str, parent: Option<&str>| message_entry(id, parent, "text");
    let mut lines = vec![
        json!({"type":"session","version":3,"id":SESSION_ID,"timestamp":TIMESTAMP,"cwd":"/header"}).to_string(),
        json!({"type":"custom_message","id":"cwd","parentId":null,"timestamp":TIMESTAMP,"customType":"cwd_changed",
            "content":"c","display":true,"details":{"previousCwd":"/header","cwd":"/preceding"}})
        .to_string(),
        message("mid\"q", Some("cwd")),
    ];
    if malformed_ancestor_gap {
        lines.push("{broken".to_owned());
    }
    lines.extend([
        // Read positionally, this array would send the chain to a missing parent and lose the cwd.
        r#"["message","mid\"q","missing"]"#.to_owned(),
        message("inactive", None),
        message("kept", Some("mid\"q")),
        json!({"type":"compaction","id":"compaction","parentId":"kept","timestamp":TIMESTAMP,
            "summary":"s","firstKeptEntryId":"kept","tokensBefore":1})
        .to_string(),
        message("leaf", Some("compaction")),
        String::new(),
    ]);
    fs::write(path, lines.join("\n")).unwrap();
}

#[test]
fn unindexed_open_follows_ancestors_past_the_cutoff_to_the_preceding_cwd() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("cwd.jsonl");
    write_cwd_scan_fixture(&path, false);
    let manager = SessionManager::open_read_only(&JsString::from(path.to_str().unwrap()), None).unwrap();
    assert_eq!(manager.get_cwd(), "/preceding");
    assert_eq!(entry_ids(&manager), ["kept", "compaction", "leaf"]);

    write_cwd_scan_fixture(&path, true);
    let file = JsString::from(path.to_str().unwrap());
    let Err(error) = SessionManager::open_read_only(&file, None) else {
        panic!("a malformed ancestor before the cwd change must fail the open");
    };
    assert_eq!(
        error.message(),
        &(JsString::from("Session file contains malformed JSONL entry: ") + &file)
    );
}
