use pi_coding_agent::core::session_export::export_session_to_jsonl;
use pi_coding_agent::core::session_manager::SessionManager;
use pi_js_compat::js_json::JsString;
use serde_json::{Value, json};

fn message(id: &str, parent_id: Option<&str>, role: &str, text: &str) -> Value {
    let content = if role == "user" {
        json!(text)
    } else {
        json!([{"type":"text","text":text}])
    };
    json!({
        "type":"message",
        "id":id,
        "parentId":parent_id,
        "timestamp":"2025-01-01T00:00:00Z",
        "message":{"role":role,"content":content,"timestamp":1}
    })
}

fn compacted_fixture() -> tempfile::TempDir {
    let temp = tempfile::tempdir().unwrap();
    let entries = [
        json!({"type":"session","version":3,"id":"session-1","timestamp":"2025-01-01T00:00:00Z","cwd":temp.path()}),
        message("old-user", None, "user", "Original request"),
        message("old-assistant", Some("old-user"), "assistant", "Original reply"),
        message("kept-1", Some("old-assistant"), "user", "kept"),
        json!({
            "type":"compaction",
            "id":"compaction-1",
            "parentId":"kept-1",
            "timestamp":"2025-01-01T00:00:01Z",
            "summary":"summary",
            "firstKeptEntryId":"kept-1",
            "tokensBefore":1000
        }),
        message("after-1", Some("compaction-1"), "user", "after"),
    ];
    let contents = entries
        .iter()
        .map(|entry| serde_json::to_string(entry).unwrap())
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    std::fs::write(temp.path().join("compacted.jsonl"), contents).unwrap();
    temp
}

fn open_fixture(temp: &tempfile::TempDir) -> SessionManager {
    SessionManager::open(
        &JsString::from(temp.path().join("compacted.jsonl").to_str().unwrap()),
        None,
        None,
    )
    .unwrap()
}

fn exported_entries(path: &std::path::Path) -> Vec<Value> {
    let contents = std::fs::read_to_string(path).unwrap();
    assert!(contents.ends_with('\n'));
    contents
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

#[test]
fn exports_reopened_compacted_branch_with_linear_parents() {
    let temp = compacted_fixture();
    let session = open_fixture(&temp);
    let output = temp.path().join("nested/out.jsonl");
    let exported = export_session_to_jsonl(&session, Some(&JsString::from(output.to_str().unwrap()))).unwrap();
    assert_eq!(exported.to_utf8_lossy(), output.to_str().unwrap());

    let records = exported_entries(&output);
    assert_eq!(records[0]["type"], "session");
    assert_eq!(records[0]["version"], 3);
    assert_eq!(records[0]["id"], "session-1");
    assert_eq!(records[0]["cwd"], temp.path().to_str().unwrap());
    assert!(records[0]["timestamp"].as_str().unwrap().ends_with('Z'));
    assert_eq!(
        records[1..]
            .iter()
            .map(|entry| json!([entry["id"], entry["parentId"]]))
            .collect::<Vec<_>>(),
        [
            json!(["old-user", null]),
            json!(["old-assistant", "old-user"]),
            json!(["kept-1", "old-assistant"]),
            json!(["compaction-1", "kept-1"]),
            json!(["after-1", "compaction-1"]),
        ]
    );
}

#[test]
fn export_preserves_a_message_whose_id_was_reused_by_a_compaction() {
    let temp = compacted_fixture();
    let source = temp.path().join("compacted.jsonl");
    let original = std::fs::read_to_string(&source)
        .unwrap()
        .replace("old-assistant", "1c8ecab3")
        .replace("compaction-1", "1c8ecab3");
    std::fs::write(&source, &original).unwrap();
    let session = open_fixture(&temp);
    let output = temp.path().join("export.jsonl");
    export_session_to_jsonl(&session, Some(&JsString::from(output.to_str().unwrap()))).unwrap();

    let records = exported_entries(&output);
    assert_eq!(records.len(), 6);
    assert_eq!(records[2]["message"]["content"][0]["text"], "Original reply");
    assert_ne!(records[2]["id"], records[4]["id"]);
    assert_eq!(records[4]["summary"], "summary");
    assert_eq!(records[4]["id"], "1c8ecab3");
    for pair in records[1..].windows(2) {
        assert_eq!(pair[1]["parentId"], pair[0]["id"]);
    }
    assert_eq!(std::fs::read_to_string(source).unwrap(), original);
}

#[test]
fn branching_from_the_older_duplicate_persists_a_resolvable_parent() {
    let temp = compacted_fixture();
    let source = temp.path().join("compacted.jsonl");
    let original = std::fs::read_to_string(&source)
        .unwrap()
        .replace("old-assistant", "after-1");
    std::fs::write(&source, original).unwrap();
    let mut session = open_fixture(&temp);
    session.read_history_entry(&"old-user".into()).unwrap().unwrap();
    let older = session
        .get_entry(&"kept-1".into())
        .unwrap()
        .parent_id()
        .unwrap()
        .clone();
    let valid = std::fs::read_to_string(&source).unwrap();
    let unreadable = format!("{valid}{{\"type\":");
    std::fs::write(&source, &unreadable).unwrap();
    assert!(
        session
            .branch_with_summary(Some(&older), &"new branch".into(), None, None)
            .is_err()
    );
    assert_eq!(std::fs::read_to_string(&source).unwrap(), unreadable);
    std::fs::write(&source, valid).unwrap();
    session
        .branch_with_summary(Some(&older), &"new branch".into(), None, None)
        .unwrap();

    let reopened = open_fixture(&temp);
    let branch = reopened.get_branch(None);
    assert_eq!(branch.len(), 3);
    assert_eq!(branch[1].id(), Some(&older));
    assert_eq!(branch[2].entry_type(), "branch_summary");
    assert_eq!(exported_entries(&source).len(), 7);
}

#[test]
fn default_export_path_is_resolved_against_the_session_cwd() {
    let temp = compacted_fixture();
    let session = open_fixture(&temp);
    let exported = export_session_to_jsonl(&session, None).unwrap();
    let exported_text = exported.to_utf8_lossy();
    let path = std::path::Path::new(exported_text.as_str());
    assert_eq!(path.parent(), Some(temp.path()));
    assert!(path.file_name().unwrap().to_string_lossy().starts_with("session-"));
    assert_eq!(path.extension(), Some(std::ffi::OsStr::new("jsonl")));
    assert!(path.exists());
}

#[test]
fn export_rejects_parent_cycles_without_writing_output() {
    let temp = tempfile::tempdir().unwrap();
    let input = temp.path().join("cycle.jsonl");
    let output = temp.path().join("out.jsonl");
    let entries = [
        json!({"type":"session","version":3,"id":"session-1","timestamp":"2025-01-01T00:00:00Z","cwd":temp.path()}),
        message("a", None, "user", "a"),
        message("b", Some("a"), "user", "b"),
    ];
    let write_entries = |entries: &[Value]| {
        std::fs::write(
            &input,
            entries
                .iter()
                .map(|entry| serde_json::to_string(entry).unwrap())
                .collect::<Vec<_>>()
                .join("\n")
                + "\n",
        )
        .unwrap();
    };
    write_entries(&entries);
    let session = SessionManager::open(&JsString::from(input.to_str().unwrap()), None, None).unwrap();
    let mut cycled = entries.to_vec();
    cycled[1]["parentId"] = json!("b");
    write_entries(&cycled);
    let error = export_session_to_jsonl(&session, Some(&JsString::from(output.to_str().unwrap()))).unwrap_err();
    assert_eq!(
        error.message().to_utf8_lossy(),
        "Session branch has a parent cycle at entry b"
    );
    assert!(!output.exists());
}

/// Exporting onto the open session file (directly or through a hard link) would truncate the
/// transcript to the active branch; the export must fail and leave the source untouched.
#[test]
fn export_refuses_to_overwrite_the_session_file() {
    let temp = compacted_fixture();
    let source = temp.path().join("compacted.jsonl");
    let linked = temp.path().join("linked.jsonl");
    std::fs::hard_link(&source, &linked).unwrap();
    let before = std::fs::read(&source).unwrap();
    let session = open_fixture(&temp);
    for target in [&source, &linked] {
        let error = export_session_to_jsonl(&session, Some(&JsString::from(target.to_str().unwrap()))).unwrap_err();
        assert_eq!(
            error.message().to_utf8_lossy(),
            format!("Cannot export to the session file itself: {}", target.display())
        );
        assert_eq!(std::fs::read(&source).unwrap(), before);
    }
}
