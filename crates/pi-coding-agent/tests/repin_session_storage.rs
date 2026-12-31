use pi_coding_agent::core::session_control_db::{
    WritableSessionMetadata, read_session_metadata, write_session_metadata,
};
use pi_coding_agent::core::session_manager::{SessionInfo, SessionManager};
use pi_js_compat::js_json::JsString;
use serde_json::{Value, json};

fn session_info_values(sessions: Vec<SessionInfo>) -> Vec<Value> {
    sessions
        .into_iter()
        .map(|session| {
            json!({
                "path":session.path,
                "id":session.id,
                "cwd":session.cwd,
                "messageCount":session.message_count,
                "firstMessage":session.first_message,
            })
        })
        .collect()
}

fn transcript_temporaries() -> std::collections::BTreeSet<std::path::PathBuf> {
    std::fs::read_dir(std::env::temp_dir())
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().starts_with("pi-transcript-"))
        .map(|e| e.path())
        .collect()
}

#[test]
fn storage_thread_90second_timeout_cleans_spool() {
    use pi_coding_agent::core::session_transcript_spool::with_seekable_session_transcript;
    let tmp = tempfile::tempdir().unwrap();
    let fifo = tmp.path().join("blocked.jsonl.zst");
    assert!(
        std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap()
            .success()
    );
    let before = transcript_temporaries();
    let start = std::time::Instant::now();
    let result = with_seekable_session_transcript(&fifo.to_str().unwrap().into(), |_| Ok(()));
    assert_eq!(
        result.unwrap_err().to_string(),
        format!("Timed out decompressing session transcript: {}", fifo.display())
    );
    assert!(start.elapsed() >= std::time::Duration::from_secs(90));
    assert!(start.elapsed() < std::time::Duration::from_secs(100));
    assert!(transcript_temporaries().is_subset(&before));
    // Release the injected blocked open; no test-owned syscall remains blocked.
    drop(std::fs::OpenOptions::new().write(true).open(&fifo).unwrap());
}

#[cfg(target_os = "linux")]
#[test]
fn cold_root_backfill_skips_indexed_transcript_bodies() {
    use pi_coding_agent::core::session_control_db::is_session_root_indexed;

    fn bytes_read() -> u64 {
        std::fs::read_to_string("/proc/thread-self/io")
            .unwrap()
            .lines()
            .find_map(|line| line.strip_prefix("rchar: "))
            .unwrap()
            .parse()
            .unwrap()
    }

    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("sessions");
    std::fs::create_dir(&dir).unwrap();
    let cwd = JsString::from(dir.to_str().unwrap());
    let db = JsString::from(tmp.path().join("control.sqlite").to_str().unwrap());
    let timestamp = "2026-01-01T00:00:00.000Z";
    let write_transcript = |id: &str, text: &str| {
        let path = dir.join(format!("{id}.jsonl"));
        let header = json!({"type":"session","version":3,"id":id,"timestamp":timestamp,"cwd":cwd});
        let message = json!({"type":"message","id":"user","parentId":null,"timestamp":timestamp,
            "message":{"role":"user","content":text,"timestamp":1767225600000_i64}});
        std::fs::write(&path, format!("{header}\n{message}\n")).unwrap();
        JsString::from(path.to_str().unwrap())
    };
    let large_body = "a".repeat(8 * 1024 * 1024);
    let large_path = write_transcript("a-indexed", &large_body);
    let missing_path = write_transcript("b-missing", "import me");
    let racing_path = write_transcript("c-racing", "stale transcript");
    let subagent_path = write_transcript("d-subagent", "hidden child");
    let archived_path = write_transcript("e-archived", "archived session");
    let indexed_metadata = |path: &JsString, id: &str| -> WritableSessionMetadata {
        serde_json::from_value(json!({
            "sessionPath":path,"id":id,"cwd":cwd,"name":"Authoritative name",
            "createdAt":timestamp,"modifiedAt":"2026-01-02T00:00:00.000Z",
            "messageCount":42,"firstMessage":"indexed text"
        }))
        .unwrap()
    };
    let existing = indexed_metadata(&large_path, "a-indexed");
    let mut subagent = indexed_metadata(&subagent_path, "d-subagent");
    subagent.is_subagent = Some(true);
    let mut archived = indexed_metadata(&archived_path, "e-archived");
    archived.archived_at = Some(timestamp.into());
    for metadata in [&existing, &subagent, &archived] {
        write_session_metadata(&db, metadata).unwrap();
    }
    let existing_row = read_session_metadata(&db, &large_path).unwrap().unwrap();
    let archived_row = read_session_metadata(&db, &archived_path).unwrap().unwrap();
    let subagent_row = read_session_metadata(&db, &subagent_path).unwrap().unwrap();
    let racing = indexed_metadata(&racing_path, "c-racing");
    let mut progress = Vec::new();
    let mut racing_row = None;
    let before = bytes_read();
    let listed = SessionManager::list(
        &cwd,
        Some(&cwd),
        Some(&mut |loaded, total| {
            progress.push((loaded, total));
            assert!(!is_session_root_indexed(&db, &cwd).unwrap());
            if loaded == 2 {
                write_session_metadata(&db, &racing).unwrap();
                racing_row = read_session_metadata(&db, &racing_path).unwrap();
            }
        }),
        Some(&db),
    )
    .unwrap();
    let read_bytes = bytes_read() - before;
    println!(
        "cold root read {read_bytes} bytes with {}-byte indexed body",
        large_body.len()
    );
    assert!(
        read_bytes < (large_body.len() / 2) as u64,
        "read indexed transcript: {read_bytes} bytes"
    );
    assert_eq!(progress, [(1, 5), (2, 5), (3, 5), (4, 5), (5, 5)]);
    assert_eq!(listed.len(), 3);
    assert_eq!(listed.last().unwrap().path, missing_path);
    assert_eq!(listed.last().unwrap().first_message, "import me");
    assert_eq!(listed.last().unwrap().message_count, 1);
    assert_eq!(read_session_metadata(&db, &large_path).unwrap(), Some(existing_row));
    assert_eq!(read_session_metadata(&db, &subagent_path).unwrap(), Some(subagent_row));
    assert_eq!(read_session_metadata(&db, &archived_path).unwrap(), Some(archived_row));
    assert_eq!(read_session_metadata(&db, &racing_path).unwrap(), racing_row);
    assert!(is_session_root_indexed(&db, &cwd).unwrap());
    let imported = read_session_metadata(&db, &missing_path).unwrap().unwrap();
    assert_eq!(imported.first_message, "import me");
    assert_eq!(imported.message_count, 1);
    let archived_list = SessionManager::list_archived(Some(&cwd), Some(&db)).unwrap();
    assert_eq!(archived_list.len(), 1);
    assert_eq!(archived_list[0].path, archived_path);
    let listed_again = SessionManager::list_all(
        Some(&cwd),
        Some(&mut |_, _| panic!("already indexed root should not report scan progress")),
        Some(&db),
    )
    .unwrap();
    assert_eq!(session_info_values(listed_again), session_info_values(listed));
}

#[path = "support/extensions.rs"]
pub mod shared_extensions;
#[path = "support/tool_context.rs"]
pub mod shared_tool_context;
