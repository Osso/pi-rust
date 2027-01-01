use super::*;

const LEGACY_TRANSCRIPT: &str = concat!(
    r#"{"type":"session","version":3,"id":"legacy","cwd":"/","timestamp":"2025-01-01T00:00:00Z"}"#,
    "\n",
    r#"{"type":"message","id":"root","parentId":null,"message":{"role":"user","content":"prompt","timestamp":1}}"#,
    "\n",
    r#"{"type":"message","id":"aa","parentId":"root","message":{"role":"assistant","content":[{"type":"text","text":"reply"}],"timestamp":2},"extension":{"\ud800":"\udfff"}}"#,
    "\n",
    r#"{"type":"message","id":"bb","parentId":"aa","message":{"role":"toolResult","toolCallId":"call","toolName":"read","content":[{"type":"text","text":"first output"}],"isError":false,"timestamp":3}}"#,
    "\n",
    r#"{"type":"compaction","id":"first-summary","parentId":"bb","firstKeptEntryId":"bb","summary":"first","tokensBefore":10}"#,
    "\n",
    r#"{"type":"label","id":"label","parentId":"first-summary","targetId":"aa","label":"old reply","timestamp":"2025-01-01T00:00:00Z"}"#,
    "\n",
    r#"{"type":"branch_summary","id":"~pi-legacy-1:aa","parentId":"label","fromId":"bb","summary":"branch"}"#,
    "\n",
    r#"{"type":"compaction","id":"aa","parentId":"~pi-legacy-1:aa","firstKeptEntryId":"aa","summary":"second","tokensBefore":20}"#,
    "\n",
    r#"{"type":"message","id":"bb","parentId":"aa","message":{"role":"toolResult","toolCallId":"call2","toolName":"read","content":[{"type":"text","text":"second output"}],"isError":false,"timestamp":4}}"#,
    "\n",
);

fn write_transcript(contents: &str) -> (tempfile::TempDir, JsString) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("legacy.jsonl");
    fs::write(&path, contents).unwrap();
    (dir, path.to_str().unwrap().into())
}

fn entry_ids(entries: &[SessionEntry]) -> Vec<JsString> {
    entries.iter().map(|entry| entry.id().unwrap().clone()).collect()
}

#[test]
fn legacy_duplicate_ids_reopen_expand_and_append_without_rewriting() {
    let (_dir, path) = write_transcript(LEGACY_TRANSCRIPT);
    let full: Vec<_> = load_entries_from_file(&path)
        .unwrap()
        .into_iter()
        .filter_map(|record| match record {
            FileEntry::Entry(entry) => Some(entry),
            _ => None,
        })
        .collect();
    let old_assistant = full[1].id().unwrap();
    let old_tool_result = full[2].id().unwrap();
    assert_ne!(old_assistant, "aa");
    assert_ne!(old_tool_result, "bb");
    assert_ne!(old_assistant, full[5].id().unwrap());
    assert_eq!(full[6].id().unwrap(), "aa");
    assert_eq!(full[7].id().unwrap(), "bb");
    for pair in full.windows(2) {
        assert_eq!(pair[1].parent_id(), pair[0].id());
    }
    assert_eq!(full[3].object()["firstKeptEntryId"].as_string(), Some(old_tool_result));
    assert_eq!(full[4].object()["targetId"].as_string(), Some(old_assistant));
    assert_eq!(full[5].object()["fromId"].as_string(), Some(old_tool_result));
    assert_eq!(full[6].object()["firstKeptEntryId"].as_string(), Some(old_assistant));
    let extension = pi_js_compat::js_json::parse_lossless(r#"{"\ud800":"\udfff"}"#).unwrap();
    assert_eq!(full[1].object().get("extension"), Some(&extension));

    let mut session = SessionManager::open(&path, None, None).unwrap();
    assert_eq!(session.get_entries(), full[1..]);
    assert_eq!(session.get_label(old_assistant).unwrap(), "old reply");
    let mut context_ids = vec!["aa".into()];
    context_ids.extend(entry_ids(&full[1..6]));
    context_ids.push("bb".into());
    assert_eq!(entry_ids(&session.build_context_entries()), context_ids);
    assert_eq!(fs::read(encode_node_utf8(&path)).unwrap(), LEGACY_TRANSCRIPT.as_bytes());

    let appended = session.append_thinking_level_change(&"high".into()).unwrap();
    let bytes = fs::read(encode_node_utf8(&path)).unwrap();
    assert!(bytes.starts_with(LEGACY_TRANSCRIPT.as_bytes()));
    let mut reopened = SessionManager::open(&path, None, None).unwrap();
    assert_eq!(reopened.get_leaf_id(), Some(&appended));
    assert_eq!(reopened.get_leaf_entry().unwrap().parent_id().unwrap(), "bb");
    assert_eq!(reopened.get_entries()[..7], full[1..]);
    assert!(reopened.read_history_entry(&"root".into()).unwrap().is_some());
    assert_eq!(reopened.get_branch(None)[..8], full);
    assert_eq!(fs::read(encode_node_utf8(&path)).unwrap(), bytes);
}

#[cfg(unix)]
#[test]
fn delayed_legacy_branch_write_persists_its_recovered_parent() {
    use std::os::unix::fs::PermissionsExt;
    let (dir, path) = write_transcript(LEGACY_TRANSCRIPT);
    let mut session = SessionManager::open(&path, None, None).unwrap();
    let parent = session.get_entries()[0].id().unwrap().clone();
    session.branch(&parent).unwrap();
    let permissions = fs::metadata(dir.path()).unwrap().permissions();
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o500)).unwrap();
    let child = session
        .keeping_unsaved_entries(|session| session.append_thinking_level_change(&"high".into()))
        .unwrap();
    fs::set_permissions(dir.path(), permissions).unwrap();
    assert!(session.has_unsaved_entries());
    session.save_unsaved_entries().unwrap();
    let reopened = SessionManager::open(&path, None, None).unwrap();
    assert_eq!(reopened.get_leaf_id(), Some(&child));
    assert_eq!(reopened.get_leaf_entry().unwrap().parent_id(), Some(&parent));
    assert!(reopened.get_entry(&parent).is_some());
}

#[test]
fn legacy_duplicate_at_slice_cutoff_does_not_link_forward() {
    let contents = LEGACY_TRANSCRIPT
        .replace(
            r#""firstKeptEntryId":"bb","summary":"first""#,
            r#""firstKeptEntryId":"aa","summary":"first""#,
        )
        .replace(
            r#""firstKeptEntryId":"aa","summary":"second""#,
            r#""firstKeptEntryId":"bb","summary":"second""#,
        );
    let (_dir, path) = write_transcript(&contents);
    let mut session = SessionManager::open(&path, None, None).unwrap();
    let sliced = session.get_entries();
    assert_eq!(sliced.len(), 6);
    let oldest = &sliced[0];
    let omitted_parent = oldest.parent_id().unwrap();
    assert!(session.get_entry(omitted_parent).is_none());
    assert_eq!(session.get_branch(None), sliced);
    assert_eq!(fs::read(encode_node_utf8(&path)).unwrap(), contents.as_bytes());

    let oldest_id = oldest.id().unwrap();
    let expanded = session.read_history_entry(oldest_id).unwrap().unwrap();
    assert_ne!(expanded.parent_id(), Some(omitted_parent));
    assert_eq!(session.get_branch(None).len(), 8);

    // Edit from a fresh slice that contains the earlier compaction but not its first kept entry.
    let mut reopened = SessionManager::open(&path, None, None).unwrap();
    reopened
        .update_compaction_summary(&"first-summary".into(), &"edited earlier".into())
        .unwrap();
    reopened
        .update_compaction_summary(&"aa".into(), &"edited".into())
        .unwrap();
    let final_session = SessionManager::open(&path, None, None).unwrap();
    let summary = final_session.get_entry(&"aa".into()).unwrap().object();
    assert_eq!(summary.get("summary").and_then(JsValue::as_string).unwrap(), "edited");
    assert_eq!(
        summary.get("firstKeptEntryId").and_then(JsValue::as_string),
        Some(oldest_id)
    );
    let full = load_entries_from_file(&path).unwrap();
    assert_eq!(full.len(), 9);
    let old_assistant = full[2].entry().unwrap();
    let earlier_summary = full[4].entry().unwrap().object();
    assert_eq!(
        earlier_summary.get("summary").and_then(JsValue::as_string).unwrap(),
        "edited earlier"
    );
    assert_eq!(
        earlier_summary.get("firstKeptEntryId").and_then(JsValue::as_string),
        old_assistant.id()
    );
    for pair in full[1..].windows(2) {
        assert_eq!(pair[1].entry().unwrap().parent_id(), pair[0].entry().unwrap().id());
    }
}
