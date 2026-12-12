use pi_coding_agent::core::session_manager::SessionManager;
use pi_js_compat::js_json::JsString;
use serde_json::json;
use std::fs;

const TIMESTAMP: &str = "2025-01-01T00:00:00.000Z";
const SESSION_ID: &str = "indexed-restore";

fn message_entry(id: &str, parent: Option<&str>, content: &str) -> String {
    json!({"type":"message","id":id,"parentId":parent,"timestamp":TIMESTAMP,
        "message":{"role":"user","content":content,"timestamp":1}})
    .to_string()
}

fn entry_ids(manager: &SessionManager) -> Vec<JsString> {
    manager
        .get_entries()
        .iter()
        .map(|entry| entry.id().unwrap().clone())
        .collect()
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

#[test]
fn unindexed_restore_follows_huge_split_ancestor_to_preceding_cwd() {
    const ONE_MIB: usize = 1024 * 1024;
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("huge-ancestor.jsonl");

    write_cwd_scan_fixture(&path, false);
    let mut fixture = fs::read_to_string(&path).unwrap();
    fixture.push_str(r#"{"type":"message","id":"incomplete","parentId":"leaf""#);
    // The first message is the ancestor between the cutoff and cwd change.
    let (prefix, suffix) = fixture.split_once("\"text\"").unwrap();
    let head = "a".repeat(2 * ONE_MIB);
    let tail = "b".repeat(ONE_MIB - suffix.len() - 2);
    let file = format!("{prefix}\"{head}é{tail}\"{suffix}");
    let boundary = file.len() - ONE_MIB;
    assert_eq!(&file.as_bytes()[boundary - 1..boundary + 1], &[0xC3, 0xA9]);
    fs::write(&path, &file).unwrap();

    let manager = SessionManager::open_read_only(&JsString::from(path.to_str().unwrap()), None).unwrap();
    assert_eq!(manager.get_cwd(), "/preceding");
    assert_eq!(entry_ids(&manager), ["kept", "compaction", "leaf"]);
}
