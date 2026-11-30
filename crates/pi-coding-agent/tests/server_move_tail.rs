use std::path::PathBuf;

use pi_coding_agent::cli::server_move_tail::{OlderHistory, find_compaction_tail, write_compaction_tail};
use pi_js_compat::js_json::JsString;
use serde_json::{Value, json};

fn transcript_entry(value: Value) -> String {
    value.to_string()
}

#[test]
fn compaction_tail_keeps_current_branch_and_links_it_to_older_history() {
    let directory = tempfile::tempdir().expect("temporary transcript directory");
    let transcript_path = directory.path().join("source.jsonl");
    let output_path = directory.path().join("tail.jsonl");
    let entries = [
        json!({"type":"session","version":3,"id":"session-1","timestamp":"2026-11-30T12:00:00.000Z","cwd":"/tmp/project"}),
        json!({"type":"message","id":"e1","parentId":null,"message":{"role":"user","content":[{"type":"text","text":"old question"}]}}),
        json!({"type":"message","id":"e2","parentId":"e1","message":{"role":"assistant","content":[{"type":"text","text":"old answer"}]}}),
        json!({"type":"message","id":"e3","parentId":"e2","message":{"role":"user","content":[{"type":"text","text":"kept question"}]}}),
        json!({"type":"message","id":"e4","parentId":"e3","message":{"role":"assistant","content":[{"type":"text","text":"kept answer"}]}}),
        json!({"type":"compaction","id":"e5","parentId":"e4","summary":"summary","firstKeptEntryId":"e3"}),
        json!({"type":"message","id":"e6","parentId":"e5","message":{"role":"user","content":[{"type":"text","text":"new question"}]}}),
        json!({"type":"message","id":"e7","parentId":"e6","message":{"role":"assistant","content":[{"type":"text","text":"new answer"}]}}),
    ];
    let text = entries.into_iter().map(transcript_entry).collect::<Vec<_>>().join("\n") + "\n";
    std::fs::write(&transcript_path, text).expect("write source transcript");

    let source_path: JsString = transcript_path.display().to_string().into();
    let tail = find_compaction_tail(&source_path)
        .expect("scan current transcript branch")
        .expect("compaction exists");
    assert_eq!(
        tail.entry_ids,
        ["e3", "e4", "e5", "e6", "e7"].into_iter().map(JsString::from).collect()
    );
    assert_eq!(tail.first_entry_id, "e3");

    let history = OlderHistory {
        host_id: "source-host".into(),
        session_id: "session-1".into(),
        session_path: "/sessions/session-1.jsonl.zst".into(),
    };
    write_compaction_tail(
        &source_path,
        &tail,
        &history,
        &JsString::from(output_path.display().to_string()),
    )
    .expect("write compacted transcript");
    let output = std::fs::read_to_string(output_path).expect("read new transcript");
    let entries = output
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).expect("valid transcript JSON"))
        .collect::<Vec<_>>();
    assert_eq!(entries[0]["id"], "session-1");
    assert_eq!(entries[1]["type"], "custom");
    assert_eq!(entries[1]["customType"], "older_history");
    assert_eq!(entries[1]["parentId"], Value::Null);
    assert_eq!(entries[1]["data"]["hostId"], "source-host");
    assert_eq!(entries[1]["data"]["sessionPath"], "/sessions/session-1.jsonl.zst");
    assert_eq!(entries[2]["id"], "e3");
    assert_eq!(entries[2]["parentId"], entries[1]["id"]);
    let root_id = entries[1]["id"].as_str().expect("older-history id");
    let ids = entries
        .iter()
        .map(|entry| {
            entry
                .get("id")
                .and_then(Value::as_str)
                .or_else(|| entry.get("type").and_then(Value::as_str))
                .expect("entry id or type")
        })
        .collect::<Vec<_>>();
    assert_eq!(ids, vec!["session-1", root_id, "e3", "e4", "e5", "e6", "e7"]);
}

#[test]
fn compaction_tail_is_absent_when_the_current_branch_has_no_compaction() {
    let directory = tempfile::tempdir().expect("temporary transcript directory");
    let path = directory.path().join("plain.jsonl");
    std::fs::write(
        &path,
        "{\"type\":\"session\",\"id\":\"session-2\"}\n{\"type\":\"message\",\"id\":\"e1\",\"parentId\":null}\n",
    )
    .expect("write uncompacted transcript");
    assert!(
        find_compaction_tail(&path_text(path))
            .expect("scan uncompacted transcript")
            .is_none()
    );
}

fn path_text(path: PathBuf) -> JsString {
    path.display().to_string().into()
}
