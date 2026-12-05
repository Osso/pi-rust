use crate::shared_oracle as oracle;
pub(super) use oracle::TsOracle;

use pi_coding_agent::core::session_history::{
    read_session_custom_history_reverse, read_session_file_history_reverse, read_session_history_reverse,
};
use pi_coding_agent::core::session_manager::{KnownSessionEntry, SessionManager};
use pi_js_compat::js_json::JsString;
use serde_json::{Value, json};

fn call(ts: &mut oracle::TsOracle, mut request: Value) -> Value {
    request["id"] = json!(1);
    let response = ts.request(&request);
    assert_eq!(response["ok"], true, "{response}");
    response["output"].clone()
}

#[test]
fn file_history_reads_only_the_persisted_leaf_ancestry_in_plain_and_archived_files() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_str().unwrap();
    let mut ts = oracle::TsOracle::spawn("session-storage-oracle.ts", "packages/coding-agent/src/core");
    for archived in [false, true] {
        let created = call(&mut ts, json!({"op":"create", "dir":dir, "cwd":dir, "compacted":true}));
        let path = created["path"].as_str().unwrap();
        let mut bytes = std::fs::read(path).unwrap();
        bytes.extend_from_slice(b"{broken\n\n{partial");
        std::fs::write(path, &bytes).unwrap();
        let read_path = if archived {
            call(&mut ts, json!({"op":"fileArchive","path":path}))
                .as_str()
                .unwrap()
                .to_owned()
        } else {
            path.to_owned()
        };
        let expected = call(&mut ts, json!({"op":"fileHistory","path":read_path}));
        let actual = read_session_file_history_reverse(JsString::from(read_path))
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(serde_json::to_value(actual).unwrap(), expected);
        assert_eq!(expected.as_array().unwrap().len(), 4);
        assert_eq!(expected[0]["message"]["content"], json!("newest"));
        assert_eq!(expected[1]["type"], json!("compaction"));
        assert_eq!(expected[2]["message"]["content"], json!("kept"));
        assert_eq!(expected[3]["message"]["content"], json!("hello 😀漢字"));
    }
}

#[test]
fn missing_compacted_transcript_preserves_frozen_open_error() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_str().unwrap();
    let mut ts = oracle::TsOracle::spawn("session-storage-oracle.ts", "packages/coding-agent/src/core");
    let created = call(&mut ts, json!({"op":"create", "dir":dir, "cwd":dir, "compacted":true}));
    let path = created["path"].as_str().unwrap();
    let manager = SessionManager::open_read_only(&JsString::from(path), None).unwrap();
    let peer = ts.request(&json!({"id":1,"op":"historyAfterRemove","path":path}));
    assert_eq!(peer["ok"], false, "{peer}");
    let mut history = read_session_history_reverse(manager.get_branch(None), manager.get_session_file().cloned());
    for _ in 0..3 {
        assert!(history.next().unwrap().is_ok());
    }
    let error = history.next().unwrap().unwrap_err();
    let expected = peer["error"].as_str().unwrap().strip_prefix("Error: ").unwrap();
    assert_eq!(error.message(), expected);
    assert!(history.next().is_none(), "a failed history iterator is exhausted");
}

#[test]
fn corrupted_archive_history_preserves_frozen_decoder_error_and_cleanup() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_str().unwrap();
    let mut ts = oracle::TsOracle::spawn("session-storage-oracle.ts", "packages/coding-agent/src/core");
    let created = call(&mut ts, json!({"op":"create", "dir":dir, "cwd":dir, "compacted":true}));
    let archive = call(&mut ts, json!({"op":"fileArchive","path":created["path"]}));
    let path = archive.as_str().unwrap();
    let manager = SessionManager::open_read_only(&JsString::from(path), None).unwrap();
    let peer = ts.request(&json!({"id":1,"op":"historyAfterRewrite","path":path,"contents":"not a zstd archive"}));
    assert_eq!(peer["ok"], false, "{peer}");
    let mut history = read_session_history_reverse(manager.get_branch(None), manager.get_session_file().cloned());
    for _ in 0..3 {
        assert!(history.next().unwrap().is_ok());
    }
    let error = history.next().unwrap().unwrap_err();
    let expected = peer["error"].as_str().unwrap().strip_prefix("Error: ").unwrap();
    assert_eq!(error.message(), expected);
    let native = std::error::Error::source(&error)
        .expect("history must preserve the original decoder Error")
        .downcast_ref::<pi_js_compat::node_error::NativeNodeError>()
        .unwrap();
    let value = native.value().to_serde().unwrap();
    for property in ["name", "code", "errno"] {
        assert_eq!(value[property], peer["details"][property], "{property}");
    }
    assert!(history.next().is_none());
    assert_eq!(std::fs::read(path).unwrap(), b"not a zstd archive");
    assert!(!std::path::Path::new(created["path"].as_str().unwrap()).exists());
}

#[test]
fn reverse_history_ignores_malformed_inactive_and_missing_ancestors() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_str().unwrap();
    let mut ts = oracle::TsOracle::spawn("session-storage-oracle.ts", "packages/coding-agent/src/core");
    for archived in [false, true] {
        for missing_ancestor in [false, true] {
            let created = call(&mut ts, json!({"op":"create", "dir":dir, "cwd":dir, "compacted":true}));
            let path = created["path"].as_str().unwrap();
            let mut lines = std::fs::read_to_string(path)
                .unwrap()
                .lines()
                .map(str::to_owned)
                .collect::<Vec<_>>();
            if missing_ancestor {
                let mut ancestor: Value = serde_json::from_str(&lines[1]).unwrap();
                ancestor["id"] = json!("not-the-retained-parent");
                lines[1] = serde_json::to_string(&ancestor).unwrap();
            }
            // A malformed complete line and an unterminated malformed tail must
            // not hide an older active ancestor or install inactive messages.
            let manager = SessionManager::open_read_only(&JsString::from(path), None).unwrap();
            let expected = call(
                &mut ts,
                json!({"op":"historyAfterRewrite","path":path,
                "contents":lines.join("\n") + "\n{broken\n\n{partial", "archive":archived}),
            );
            let actual = read_session_history_reverse(manager.get_branch(None), manager.get_session_file().cloned())
                .collect::<Result<Vec<_>, _>>()
                .unwrap();
            assert_eq!(serde_json::to_value(actual).unwrap(), expected);
            assert_eq!(expected.as_array().unwrap().len(), if missing_ancestor { 3 } else { 4 });
        }
    }
}

#[test]
fn empty_parent_does_not_open_removed_transcript() {
    // Frozen session-history.ts:75-76 stops on !parentId before opening a file.
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_str().unwrap();
    let mut ts = oracle::TsOracle::spawn("session-storage-oracle.ts", "packages/coding-agent/src/core");
    let created = call(&mut ts, json!({"op":"create", "dir":dir, "cwd":dir, "compacted":true}));
    let path = created["path"].as_str().unwrap();
    let mut records: Vec<Value> = std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    // The retained compaction accepts a missing ancestor; the first kept parent
    // remains an empty string, which the history generator treats as a stop.
    records[2]["parentId"] = json!("");
    let bytes = records
        .iter()
        .map(|r| serde_json::to_string(r).unwrap())
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    std::fs::write(path, &bytes).unwrap();
    let native = SessionManager::open_read_only(&JsString::from(path), None).unwrap();
    let expected = call(&mut ts, json!({"op":"historyAfterRemove", "path":path}));
    assert!(!std::path::Path::new(path).exists());
    let actual = read_session_history_reverse(native.get_branch(None), native.get_session_file().cloned())
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(serde_json::to_value(actual).unwrap(), expected);
    assert_eq!(expected.as_array().unwrap().len(), 3);
}

/// Chain lines that exercise the skeleton fast path and every full-parse fallback.
fn write_edge_case_history(path: &std::path::Path) {
    let entry = |id: &str, parent: Option<&str>, kind: &str| {
        let mut value = json!({"type":"message","id":id,"parentId":parent,"timestamp":"2025-01-01T00:00:00.000Z",
            "message":{"role":"user","content":kind,"timestamp":1}});
        if let Some(custom_type) = kind.strip_prefix("custom:") {
            value = json!({"type":"custom","id":id,"parentId":parent,"timestamp":"2025-01-01T00:00:00.000Z",
                "customType":custom_type,"data":{"from":id}});
        }
        value.to_string()
    };
    let mut lines = vec![
        json!({"type":"session","version":3,"id":"s","timestamp":"2025-01-01T00:00:00.000Z","cwd":"/"}).to_string(),
        entry("root\"q", None, "custom:wanted"),
        // Raw invalid UTF-8 inside an ancestor forces the lossless parse.
        entry("bad-utf8", Some("root\"q"), "custom:wanted").replace("\"from\"", "\"BYTE\""),
        entry("other", Some("bad-utf8"), "custom:other"),
        // A duplicate chain field is rejected by serde; JSON.parse keeps the last value.
        r#"{"type":"custom","id":"dup","parentId":"nowhere","parentId":"other","timestamp":"t","customType":"wanted","data":1}"#.to_owned(),
        // An escaped customType and a lone-surrogate field still decide exactly.
        r#"{"type":"custom","id":"escaped","parentId":"dup","timestamp":"t","customType":"w\u0061nted","x":"\ud800"}"#.to_owned(),
        entry("decoy", None, "\"escaped\" custom:wanted mention"),
        // An array is not an entry; read positionally it would redirect the chain to `other`.
        r#"["custom","escaped","other","wanted"]"#.to_owned(),
        // The compaction keeps only `kept`..`leaf` in memory, so older ancestors come from the file walk.
        entry("kept", Some("escaped"), "kept"),
        json!({"type":"compaction","id":"compaction","parentId":"kept","timestamp":"2025-01-01T00:00:00.000Z",
            "summary":"s","firstKeptEntryId":"kept","tokensBefore":1}).to_string(),
        entry("leaf", Some("compaction"), "leaf"),
    ];
    lines.push(String::new());
    let mut bytes = lines.join("\n").into_bytes();
    let marker = bytes.windows(4).position(|window| window == b"BYTE").unwrap();
    bytes.splice(marker..marker + 4, [0xff, b'k']);
    std::fs::write(path, bytes).unwrap();
}

#[test]
fn file_history_finds_escaped_ids_and_non_utf8_ancestors_past_decoy_mentions() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("history.jsonl");
    write_edge_case_history(&path);
    let ids = read_session_file_history_reverse(JsString::from(path.to_str().unwrap()))
        .map(|entry| entry.unwrap().id().unwrap().clone())
        .collect::<Vec<_>>();
    let expected = [
        "leaf",
        "compaction",
        "kept",
        "escaped",
        "dup",
        "other",
        "bad-utf8",
        "root\"q",
    ];
    assert_eq!(ids, expected.map(JsString::from));
}

#[test]
fn custom_history_yields_exactly_the_matching_ancestors_of_the_full_walk() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("history.jsonl");
    write_edge_case_history(&path);
    let file = JsString::from(path.to_str().unwrap());
    let manager = SessionManager::open_read_only(&file, None).unwrap();
    assert_eq!(
        manager.get_branch(None).len(),
        3,
        "older ancestors must come from the transcript walk"
    );
    let full = read_session_history_reverse(manager.get_branch(None), manager.get_session_file().cloned())
        .map(Result::unwrap)
        .filter(|entry| {
            matches!(entry.known().as_deref(), Some(KnownSessionEntry::Custom(custom)) if custom.custom_type == "wanted")
        })
        .collect::<Vec<_>>();
    let custom =
        read_session_custom_history_reverse(manager.get_branch(None), manager.get_session_file().cloned(), "wanted")
            .map(Result::unwrap)
            .collect::<Vec<_>>();
    assert_eq!(custom, full);
    let ids = custom
        .iter()
        .map(|entry| entry.id().unwrap().clone())
        .collect::<Vec<_>>();
    assert_eq!(ids, ["escaped", "dup", "bad-utf8", "root\"q"].map(JsString::from));
}
