use crate::shared_oracle as oracle;
use oracle::TsOracle;

use pi_coding_agent::core::session_export::export_session_to_jsonl;
use pi_coding_agent::core::session_manager::{SessionManager, load_entries_from_file};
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
fn export_output_is_bidirectionally_readable_with_frozen_source() {
    let temp = compacted_fixture();
    let input = temp.path().join("compacted.jsonl");
    let source_output = temp.path().join("source.jsonl");
    let native_output = temp.path().join("native.jsonl");
    let mut ts = TsOracle::spawn("session-storage-oracle.ts", "packages/coding-agent/src/core");
    let source = ts.request(&json!({
        "id":1,
        "op":"export",
        "path":input,
        "cwd":temp.path(),
        "output":source_output
    }));
    assert_eq!(source["ok"], true, "{source}");
    assert_eq!(source["output"]["path"], source_output.to_str().unwrap());

    let session = open_fixture(&temp);
    let exported = export_session_to_jsonl(&session, Some(&JsString::from(native_output.to_str().unwrap()))).unwrap();
    assert_eq!(exported.to_utf8_lossy(), native_output.to_str().unwrap());

    let source_records = exported_entries(&source_output);
    let native_records = exported_entries(&native_output);
    for index in 0..source_records.len() {
        if index == 0 {
            let mut source_header = source_records[0].clone();
            let mut native_header = native_records[0].clone();
            assert!(source_header["timestamp"].as_str().unwrap().ends_with('Z'));
            assert!(native_header["timestamp"].as_str().unwrap().ends_with('Z'));
            source_header.as_object_mut().unwrap().remove("timestamp");
            native_header.as_object_mut().unwrap().remove("timestamp");
            assert_eq!(source_header, native_header);
        } else {
            assert_eq!(source_records[index], native_records[index]);
        }
    }

    let source_loaded = load_entries_from_file(&JsString::from(source_output.to_str().unwrap())).unwrap();
    assert_eq!(source_loaded.len(), 6);
    let source_reads_native = ts.request(&json!({"id":2,"op":"read","path":native_output}));
    assert_eq!(source_reads_native["ok"], true, "{source_reads_native}");
    assert_eq!(source_reads_native["output"]["history"].as_array().unwrap().len(), 5);
    assert_eq!(source_reads_native["output"]["header"]["id"], "session-1");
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
