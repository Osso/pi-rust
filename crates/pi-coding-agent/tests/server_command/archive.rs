//! Archived session listing, filtering, and unarchive.

use super::*;

pub(super) const ARCHIVE_DATE: &str = "2026-11-27T12:00:00.000Z";

pub(super) enum ArchiveRow {
    Main,
    Empty,
    Child,
}

pub(super) struct ArchiveFixture {
    pub(super) _environment: EnvironmentGuard,
    pub(super) root: tempfile::TempDir,
    pub(super) db: JsString,
}

impl ArchiveFixture {
    pub(super) fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let agent = root.path().join("agent");
        std::fs::create_dir(&agent).unwrap();
        let environment = EnvironmentGuard::new(&[
            (
                pi_coding_agent::config::env_state_dir(),
                root.path().display().to_string(),
            ),
            (pi_coding_agent::config::env_agent_dir(), agent.display().to_string()),
        ]);
        let db = get_control_db_path(root.path().display().to_string());
        Self {
            _environment: environment,
            root,
            db,
        }
    }

    pub(super) fn write_session(&self, file: &str, id: &str, row: ArchiveRow) -> JsString {
        let path = self.root.path().join("sessions").join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let empty = matches!(row, ArchiveRow::Empty);
        let header = json!({"type":"session","version":3,"id":id,"timestamp":ARCHIVE_DATE,"cwd":self.root.path()});
        let mut text = format!("{header}\n");
        if !empty {
            let timestamp = pi_js_compat::date::date_parse_millis(ARCHIVE_DATE).unwrap();
            let entry = json!({"type":"message","id":"first","parentId":null,"timestamp":ARCHIVE_DATE,
                "message":{"role":"user","content":"Fixture prompt","timestamp":timestamp}});
            text.push_str(&format!("{entry}\n"));
        }
        std::fs::write(&path, text).unwrap();
        let path: JsString = path.display().to_string().into();
        let metadata: WritableSessionMetadata = serde_json::from_value(json!({
            "sessionPath":path,"id":id,"cwd":self.root.path(),"name":"Saved notes",
            "createdAt":ARCHIVE_DATE,"modifiedAt":ARCHIVE_DATE,"messageCount":u64::from(!empty),
            "firstMessage":if empty { "" } else { "Fixture prompt" },
            "isSubagent":matches!(row, ArchiveRow::Child)
        }))
        .unwrap();
        write_session_metadata(&self.db, &metadata).unwrap();
        path
    }

    pub(super) fn write_archive(&self, file: &str, id: &str, row: ArchiveRow) -> JsString {
        let path = self.write_session(file, id, row);
        pi_coding_agent::core::session_archive_storage::archive_persisted_session(&self.db, &path).unwrap()
    }

    pub(super) fn set_archive_order(&self, path: &JsString, modified: &str, updated: &str) {
        let connection = rusqlite::Connection::open(self.db.to_utf8_lossy()).unwrap();
        connection
            .execute(
                "UPDATE session_metadata SET modified_at = ?1, updated_at = ?2 WHERE session_path = ?3",
                rusqlite::params![modified, updated, path.to_utf8_lossy()],
            )
            .unwrap();
    }
}

pub(super) async fn archive_response(frame: Value) -> Value {
    let result: Value = serde_json::from_str(&run_command(frame, None).await).unwrap();
    result["responses"][0].clone()
}

pub(super) async fn archive_list() -> Vec<Value> {
    let response = archive_response(json!({"id":"archives","type":"list_archived_sessions"})).await;
    assert_eq!(response["success"], true, "{response}");
    response["data"]["sessions"].as_array().unwrap().clone()
}

pub(super) async fn assert_unarchive_error(id: Value, code: &str, message: &str) {
    let response = archive_response(json!({"id":"restore","type":"unarchive_session","sessionId":id})).await;
    assert_eq!(
        response,
        json!({"type":"response","id":"restore","command":"unarchive_session","success":false,"error":{"code":code,"message":message}})
    );
}

#[tokio::test]
async fn native_gap_archive_summary_shape() {
    let _lock = SERVER_ENVIRONMENT_LOCK.lock().await;
    let fixture = ArchiveFixture::new();
    let path = fixture.write_archive("notes.jsonl", "notes", ArchiveRow::Main);
    assert_eq!(
        archive_list().await,
        vec![json!({
            "sessionId":"notes","name":"Saved notes","cwd":fixture.root.path(),
            "firstMessage":"Fixture prompt","status":"ended","checkStatus":"never",
            "eligibleToReceive":false,"agentGeneration":0,"lastActiveAt":ARCHIVE_DATE,
            "owner":"external","attachment":"none","sessionPath":path
        })]
    );
}

#[tokio::test]
async fn native_gap_archive_filters_list_and_restore() {
    let _lock = SERVER_ENVIRONMENT_LOCK.lock().await;
    let fixture = ArchiveFixture::new();
    fixture.write_archive("valid.jsonl", "valid", ArchiveRow::Main);
    let excluded = [
        ("empty.jsonl", "empty", ArchiveRow::Empty),
        ("supervisor.jsonl", "supervisor", ArchiveRow::Main),
        ("architect-sessions/job.jsonl", "resident-path", ArchiveRow::Main),
        ("child.jsonl", "child", ArchiveRow::Child),
    ];
    for (file, id, row) in excluded {
        let archived = fixture.write_archive(file, id, row);
        assert_unarchive_error(json!(id), "not_found", "No archived session has this ID").await;
        assert!(std::path::Path::new(&archived.to_utf8_lossy()).is_file());
    }
    let rows = archive_list().await;
    assert_eq!(
        rows.iter()
            .map(|row| row["sessionId"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["valid"]
    );
}

#[tokio::test]
async fn native_gap_archive_visibility_and_order() {
    let _lock = SERVER_ENVIRONMENT_LOCK.lock().await;
    let fixture = ArchiveFixture::new();
    fixture.write_session("visible.jsonl", "visible", ArchiveRow::Main);
    fixture.write_archive("visible-archive.jsonl", "visible", ArchiveRow::Main);
    fixture.write_session("empty-active.jsonl", "empty-active", ArchiveRow::Empty);
    let newest = fixture.write_archive("a-newest.jsonl", "empty-active", ArchiveRow::Main);
    let older = fixture.write_archive("z-older.jsonl", "empty-active", ArchiveRow::Main);
    let updated = fixture.write_archive("a-updated.jsonl", "updated", ArchiveRow::Main);
    let path_first = fixture.write_archive("z-tie.jsonl", "path-first", ArchiveRow::Main);
    let path_last = fixture.write_archive("b-tie.jsonl", "path-last", ArchiveRow::Main);
    fixture.set_archive_order(&newest, "2026-11-29T00:00:00.000Z", ARCHIVE_DATE);
    fixture.set_archive_order(&older, ARCHIVE_DATE, "2026-11-30T00:00:00.000Z");
    fixture.set_archive_order(&updated, ARCHIVE_DATE, "2026-11-28T00:00:00.000Z");
    for path in [&path_first, &path_last] {
        fixture.set_archive_order(path, ARCHIVE_DATE, ARCHIVE_DATE);
    }
    let rows = archive_list().await;
    assert_eq!(
        rows.iter().map(|row| row["sessionPath"].clone()).collect::<Vec<_>>(),
        [json!(newest), json!(updated), json!(path_first), json!(path_last)]
    );
    assert_unarchive_error(json!("visible"), "not_found", "No archived session has this ID").await;
}

#[tokio::test]
async fn native_gap_archive_cap_after_filtering_and_deduplication() {
    let _lock = SERVER_ENVIRONMENT_LOCK.lock().await;
    let fixture = ArchiveFixture::new();
    let last = fixture.write_archive("tail.jsonl", "tail", ArchiveRow::Main);
    fixture.set_archive_order(&last, "2026-11-01T00:00:00.000Z", ARCHIVE_DATE);
    // Metadata-only fixtures represent the already-indexed archives; the tail is a real compressed file.
    for i in 0..500 {
        let id = format!("saved-{i:03}");
        let metadata: WritableSessionMetadata = serde_json::from_value(json!({
            "sessionPath":fixture.root.path().join(format!("sessions/{id}.jsonl.zst")),
            "id":id,"cwd":fixture.root.path(),"createdAt":ARCHIVE_DATE,"modifiedAt":ARCHIVE_DATE,
            "messageCount":1,"firstMessage":"Fixture prompt","archivedAt":ARCHIVE_DATE
        }))
        .unwrap();
        write_session_metadata(&fixture.db, &metadata).unwrap();
    }
    let duplicate = fixture.write_archive("duplicate.jsonl", "saved-001", ArchiveRow::Main);
    let empty = fixture.write_archive("excluded.jsonl", "excluded", ArchiveRow::Empty);
    for path in [&duplicate, &empty] {
        fixture.set_archive_order(path, "2026-11-30T00:00:00.000Z", ARCHIVE_DATE);
    }
    let rows = archive_list().await;
    let mut ids = rows
        .iter()
        .map(|row| row["sessionId"].as_str().unwrap().to_owned())
        .collect::<Vec<_>>();
    ids.sort_unstable();
    assert_eq!(ids, (0..500).map(|i| format!("saved-{i:03}")).collect::<Vec<_>>());
    let response = archive_response(json!({"id":"restore","type":"unarchive_session","sessionId":"tail"})).await;
    assert_eq!(response["success"], true, "{response}");
    assert_eq!(response["data"]["session"]["sessionId"], "tail");
    assert!(fixture.root.path().join("sessions/tail.jsonl").is_file());
    assert!(!std::path::Path::new(&last.to_utf8_lossy()).exists());
}

#[tokio::test]
async fn native_gap_archive_disjoint_ids_do_not_retire_listeners() {
    use pi_coding_agent::core::session_control_db::read_runtime_mailbox_listener;
    let _lock = SERVER_ENVIRONMENT_LOCK.lock().await;
    let fixture = ArchiveFixture::new();
    let active = fixture.write_session("active.jsonl", "active", ArchiveRow::Main);
    fixture.write_archive("saved.jsonl", "saved", ArchiveRow::Main);
    // Excluded archive rows must not cause an active directory reconciliation either.
    fixture.write_archive("empty.jsonl", "active", ArchiveRow::Empty);
    fixture.write_archive("child.jsonl", "active", ArchiveRow::Child);
    let address = RuntimeMailboxAddress {
        session_id: "active".into(),
        agent_id: None,
    };
    register_runtime_mailbox_listener(
        &fixture.db,
        &address,
        i32::MAX as u32,
        Some(&active),
        Default::default(),
    )
    .unwrap();
    let before = read_runtime_mailbox_listener(&fixture.db, &address).unwrap().unwrap();
    assert_eq!(archive_list().await[0]["sessionId"], "saved");
    assert_unarchive_error(json!("active"), "not_found", "No archived session has this ID").await;
    assert_eq!(
        read_runtime_mailbox_listener(&fixture.db, &address)
            .unwrap()
            .unwrap()
            .pid,
        before.pid
    );
    let result = archive_response(json!({"id":"active","type":"list_sessions","includeEnded":true})).await;
    assert_eq!(result["success"], true);
    assert!(read_runtime_mailbox_listener(&fixture.db, &address).unwrap().is_none());
}

#[tokio::test]
async fn native_gap_unarchive_validates_id_and_reports_missing() {
    let _lock = SERVER_ENVIRONMENT_LOCK.lock().await;
    let fixture = ArchiveFixture::new();
    fixture.write_archive("saved.jsonl", "saved", ArchiveRow::Main);
    assert_unarchive_error(json!(42), "invalid_request", "sessionId must be a string").await;
    assert_unarchive_error(json!("missing"), "not_found", "No archived session has this ID").await;
    let response = archive_response(json!({"id":"restore","type":"unarchive_session"})).await;
    assert_eq!(
        response["error"],
        json!({"code":"invalid_request","message":"sessionId must be a string"})
    );
    assert_eq!(response["success"], false);
    assert_eq!(archive_list().await[0]["sessionId"], "saved");
}
