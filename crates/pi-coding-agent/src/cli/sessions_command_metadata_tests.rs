use super::refresh_session_metadata;
use crate::core::session_control_db::{WritableSessionMetadata, read_session_metadata, write_session_metadata};
use crate::core::session_manager::SessionInfo;
use pi_js_compat::js_json::JsString;

#[test]
fn metadata_refresh_keeps_indexed_cwd_after_session_relocation() {
    let directory = tempfile::tempdir().expect("temporary directory");
    let session_path = JsString::from(directory.path().join("relocated.jsonl").display().to_string());
    let control_db_path = JsString::from(directory.path().join("control.sqlite").display().to_string());
    let indexed: WritableSessionMetadata = serde_json::from_value(serde_json::json!({
        "sessionPath": session_path,
        "id": "relocated",
        "cwd": "/project-b",
        "createdAt": "1970-01-01T00:00:00.000Z",
        "modifiedAt": "1970-01-01T00:00:00.001Z",
        "messageCount": 1,
        "firstMessage": "old transcript metadata"
    }))
    .expect("indexed metadata fixture");
    write_session_metadata(&control_db_path, &indexed).expect("write indexed metadata");

    let session = SessionInfo {
        path: session_path.clone(),
        id: "relocated".into(),
        cwd: "/project-a".into(),
        name: None,
        is_archived: Some(false),
        parent_session_path: None,
        created: 0.0,
        modified: 2.0,
        message_count: 2,
        first_message: "current transcript metadata".into(),
    };
    refresh_session_metadata(&control_db_path, &[session]).expect("refresh metadata");

    let refreshed = read_session_metadata(&control_db_path, &session_path)
        .expect("read refreshed metadata")
        .expect("metadata row remains");
    assert_eq!(refreshed.cwd, "/project-b");
    assert_eq!(refreshed.first_message, "current transcript metadata");
    assert_eq!(refreshed.message_count, 2);
}
