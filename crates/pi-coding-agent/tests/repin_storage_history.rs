use pi_coding_agent::core::readonly_session_manager::create_readonly_session_manager;
use pi_coding_agent::core::session_history::{
    RestoreHistory, read_session_custom_history_reverse, read_session_file_history_reverse,
    read_session_history_reverse,
};
use pi_coding_agent::core::session_manager::{KnownSessionEntry, SessionManager};
use pi_js_compat::js_json::{JsString, JsValue};
use serde_json::json;
use std::sync::{Arc, Mutex};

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
        // A repeated timestamp must not turn a different custom type into a match.
        r#"{"type":"custom","id":"other","parentId":"bad-utf8","timestamp":3,"timestamp":"t","customType":"other","data":1}"#.to_owned(),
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

#[test]
fn custom_entry_data_reverse_shares_one_restore_scope_across_types() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("history.jsonl");
    write_edge_case_history(&path);
    let file = JsString::from(path.to_str().unwrap());
    let manager = SessionManager::open_read_only(&file, None).unwrap();
    let scope = Arc::new(RestoreHistory::default());
    let view =
        create_readonly_session_manager(Arc::new(Mutex::new(manager))).with_restore_history(Arc::downgrade(&scope));

    // Exhaust the walk before reading either saved type.
    assert!(view.custom_entry_data_reverse("absent").next().is_none());
    let wanted = view
        .custom_entry_data_reverse("wanted")
        .map(Result::unwrap)
        .collect::<Vec<_>>();
    assert_eq!(wanted.len(), 4, "wanted data: {wanted:?}");
    assert_eq!(wanted[0], None, "escaped carries no data field");
    assert_eq!(wanted[1], Some(JsValue::Number(1.0)), "dup data");
    let bad_utf8 = wanted[2].as_ref().unwrap();
    let bad_utf8_key = bad_utf8.as_object().unwrap().keys().next().unwrap();
    assert_eq!(bad_utf8_key.to_utf8_lossy(), "\u{fffd}k", "bad-utf8 data key");
    assert_eq!(
        wanted[3],
        Some(JsValue::from(json!({"from": "root\"q"}))),
        "escaped-id ancestor data"
    );

    let other = view
        .custom_entry_data_reverse("other")
        .map(Result::unwrap)
        .collect::<Vec<_>>();
    assert_eq!(other, [Some(JsValue::Number(1.0))], "other data");
}

#[test]
fn retained_view_after_restore_scope_drop_surfaces_missing_file_error() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("history.jsonl");
    write_edge_case_history(&path);
    let file = JsString::from(path.to_str().unwrap());
    let manager = SessionManager::open_read_only(&file, None).unwrap();
    let scope = Arc::new(RestoreHistory::default());
    let view =
        create_readonly_session_manager(Arc::new(Mutex::new(manager))).with_restore_history(Arc::downgrade(&scope));
    let mut wanted = view.custom_entry_data_reverse("wanted");
    assert_eq!(wanted.next().unwrap().unwrap(), None);
    assert_eq!(
        view.custom_entry_data_reverse("other").next().unwrap().unwrap(),
        Some(JsValue::Number(1.0))
    );
    assert_eq!(wanted.next().unwrap().unwrap(), Some(JsValue::Number(1.0)));
    // Keeping an existing iterator must not extend sharing to new lookups.
    drop(scope);
    std::fs::remove_file(&path).unwrap();
    let results = view.custom_entry_data_reverse("wanted").collect::<Vec<_>>();
    assert_eq!(results.len(), 1, "retained view results: {results:?}");
    let message = results[0].as_ref().unwrap_err().message().to_utf8_lossy();
    drop(wanted);
    assert!(
        message.contains("ENOENT") || message.to_lowercase().contains("no such file"),
        "missing file must surface, got: {message}"
    );
}

#[test]
fn multi_chunk_custom_history_keeps_exact_data_and_offsets_across_interleaved_lookups() {
    // Each payload crosses several refills, with distinct bytes on either side.
    let big_oldest = format!("old:{}:{}", "abc".repeat(30_000), "xyz".repeat(25_000));
    let big_newest = format!("new:{}:{}", "123".repeat(25_000), "456".repeat(30_000));

    let custom = |id: &str, parent: Option<&str>, custom_type: &str, data: String| {
        json!({"type":"custom","id":id,"parentId":parent,"timestamp":"2025-01-01T00:00:00.000Z",
            "customType":custom_type,"data":data})
        .to_string()
    };
    let message = |id: &str, parent: &str| {
        json!({"type":"message","id":id,"parentId":parent,"timestamp":"2025-01-01T00:00:00.000Z",
            "message":{"role":"user","content":id,"timestamp":1}})
        .to_string()
    };
    let lines = [
        json!({"type":"session","version":3,"id":"s","timestamp":"2025-01-01T00:00:00.000Z","cwd":"/"}).to_string(),
        custom("big-oldest", None, "big", big_oldest.clone()),
        custom(
            "other-oldest",
            Some("big-oldest"),
            "other",
            "other-oldest-distinct".to_owned(),
        ),
        custom("big-newest", Some("other-oldest"), "big", big_newest.clone()),
        custom(
            "other-newest",
            Some("big-newest"),
            "other",
            "other-newest-distinct".to_owned(),
        ),
        message("kept", "other-newest"),
        json!({"type":"compaction","id":"compaction","parentId":"kept","timestamp":"2025-01-01T00:00:00.000Z",
            "summary":"s","firstKeptEntryId":"kept","tokensBefore":1})
        .to_string(),
        message("leaf", "compaction"),
    ];
    let bytes = lines.join("\r\n");

    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("history.jsonl");
    std::fs::write(&path, bytes).unwrap();
    let file = JsString::from(path.to_str().unwrap());
    let manager = SessionManager::open_read_only(&file, None).unwrap();
    assert_eq!(
        manager.get_branch(None).len(),
        3,
        "custom ancestors must come from the file walk"
    );
    let scope = Arc::new(RestoreHistory::default());
    let view =
        create_readonly_session_manager(Arc::new(Mutex::new(manager))).with_restore_history(Arc::downgrade(&scope));

    let expected = |payload: &str| Some(JsValue::String(JsString::from(payload)));
    let mut big = view.custom_entry_data_reverse("big");
    assert_eq!(
        big.next().unwrap().unwrap(),
        expected(&big_newest),
        "newest big payload"
    );

    let mut other = view.custom_entry_data_reverse("other");
    assert_eq!(
        other.next().unwrap().unwrap(),
        expected("other-newest-distinct"),
        "cached other offset"
    );

    // A fresh lookup re-reads the cached multi-chunk range, seeking away between refills.
    assert_eq!(
        view.custom_entry_data_reverse("big").next().unwrap().unwrap(),
        expected(&big_newest),
        "cached big range"
    );

    assert_eq!(
        other.next().unwrap().unwrap(),
        expected("other-oldest-distinct"),
        "other scan resumes after the seek"
    );
    assert!(other.next().is_none());
    assert_eq!(
        big.next().unwrap().unwrap(),
        expected(&big_oldest),
        "retained big scan resumes after both seeks"
    );
    assert!(big.next().is_none());
}

#[test]
fn retained_iterator_ignores_history_appended_after_it_started() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("history.jsonl");
    write_edge_case_history(&path);
    let mut manager = SessionManager::open_read_only(&path.to_str().unwrap().into(), None).unwrap();
    manager
        .append_custom_entry(&"wanted".into(), Some(JsValue::Null))
        .unwrap();
    manager
        .append_custom_entry(&"other".into(), Some(JsValue::Bool(false)))
        .unwrap();
    let session = Arc::new(Mutex::new(manager));
    let view = create_readonly_session_manager(Arc::clone(&session));
    let retained = view.custom_entry_data_reverse("wanted");
    session
        .try_lock()
        .unwrap()
        .append_custom_entry(&"wanted".into(), Some(JsValue::Bool(true)))
        .unwrap();

    let original = retained.collect::<Result<Vec<_>, _>>().unwrap();
    assert_eq!(original.len(), 5);
    assert_eq!(original[0], Some(JsValue::Null));
    assert_eq!(original[1], None, "file-backed ancestor has no data field");
    let updated = view
        .custom_entry_data_reverse("wanted")
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(updated[0], Some(JsValue::Bool(true)));
    assert_eq!(updated[1..], original);
}
