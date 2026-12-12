use pi_coding_agent::core::session_history::{
    read_session_custom_history_reverse, read_session_file_history_reverse, read_session_history_reverse,
};
use pi_coding_agent::core::session_manager::{KnownSessionEntry, SessionManager};
use pi_js_compat::js_json::JsString;
use serde_json::json;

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
