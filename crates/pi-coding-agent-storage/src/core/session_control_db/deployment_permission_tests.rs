use super::{
    EmptyMainSessionCandidate, SessionCapability, WritableSessionMetadata, list_deployment_permissions,
    list_session_capability, read_deployment_permission, relocate_and_archive_session, relocate_and_unarchive_session,
    remove_deleted_sessions_control_data, remove_empty_sessions_control_data, remove_session_metadata,
    write_deployment_permission, write_project_capability, write_session_metadata,
};
use pi_js_compat::js_json::JsString;
use rusqlite::Connection;

fn temp_db() -> (tempfile::TempDir, JsString) {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("control.sqlite").to_str().unwrap().into();
    (dir, db)
}

#[test]
fn deployment_permission_is_empty_when_opening_an_existing_database() {
    let (_dir, db) = temp_db();
    let path = "/managed/project/session.jsonl".into();
    let id = "saved-session".into();
    write_project_capability(&db, SessionCapability::ServerControl, &path, &id, true).unwrap();
    let connection = Connection::open(db.to_utf8().unwrap()).unwrap();
    connection
        .execute_batch("DROP TABLE IF EXISTS session_deployment_permissions")
        .unwrap();
    drop(connection);

    assert!(list_deployment_permissions(&db).unwrap().is_empty());
    assert!(!read_deployment_permission(&db, &path, &id, "project").unwrap());
    let flags = list_session_capability(&db, SessionCapability::ServerControl).unwrap();
    assert_eq!(flags.len(), 1);
    assert_eq!(flags[0].session_path, path);
}

#[test]
fn deployment_permission_reads_writes_and_disables_only_the_exact_tuple() {
    let (_dir, db) = temp_db();
    let path = "/managed/project/session.jsonl".into();
    let alias = "/managed/project/session.jsonl.zst".into();
    let id = "saved-session".into();
    let other_id = "other-session".into();
    let read = |path, id, project| read_deployment_permission(&db, path, id, project).unwrap();
    let write = |path, id, project, enabled| write_deployment_permission(&db, path, id, project, enabled).unwrap();

    write(&path, &id, "project", true);
    write(&path, &id, "project", true);
    assert!(read(&path, &id, "project"));
    assert!(!read(&alias, &id, "project"));
    assert!(!read(&path, &other_id, "project"));
    assert!(!read(&path, &id, "Project"));

    let listed = list_deployment_permissions(&db).unwrap();
    let [row] = listed.as_slice() else {
        panic!("expected one enabled row, got {listed:?}");
    };
    assert_eq!(row.session_path, path);
    assert_eq!(row.session_id, id);
    assert!(!row.updated_at.is_empty());

    write(&path, &other_id, "project", true);
    write(&path, &id, "other-project", true);
    write(&path, &id, "project", false);
    assert!(!read(&path, &id, "project"));
    assert!(read(&path, &other_id, "project"));
    assert!(read(&path, &id, "other-project"));
    assert_eq!(list_deployment_permissions(&db).unwrap().len(), 2);
}

#[test]
fn deployment_permission_does_not_alias_invalid_utf16_to_a_valid_identity() {
    let (_dir, db) = temp_db();
    let path = "/managed/project/\u{fffd}.jsonl".into();
    let id: JsString = "\u{fffd}".into();
    write_deployment_permission(&db, &path, &id, "project", true).unwrap();
    let invalid_id = JsString::from_utf16(vec![0xd800]);
    let invalid_path = JsString::from("/managed/project/") + invalid_id.clone() + ".jsonl";
    assert!(read_deployment_permission(&db, &invalid_path, &id, "project").is_err());
    assert!(write_deployment_permission(&db, &path, &invalid_id, "project", false).is_err());
    assert!(read_deployment_permission(&db, &path, &id, "project").unwrap());
}

#[test]
fn deployment_permission_does_not_reach_a_subagent() {
    let (_dir, db) = temp_db();
    let parent: JsString = "/managed/project/session.jsonl".into();
    let child = WritableSessionMetadata {
        session_path: "/managed/project/subagent.jsonl".into(),
        id: "child".into(),
        cwd: "/managed/project".into(),
        name: None,
        parent_session_path: Some(parent.clone()),
        archived_at: None,
        is_archived: None,
        is_subagent: Some(true),
        subagent_name: None,
        model_provider: None,
        model_id: None,
        thinking_level: None,
        created_at: "2026-12-19T00:00:00.000Z".into(),
        modified_at: "2026-12-19T00:00:00.000Z".into(),
        message_count: 0,
        first_message: JsString::default(),
    };
    write_session_metadata(&db, &child).unwrap();
    write_deployment_permission(&db, &parent, &"parent".into(), "project", true).unwrap();
    assert!(!read_deployment_permission(&db, &child.session_path, &child.id, "project").unwrap());
}

#[test]
fn deployment_permission_does_not_follow_a_move_or_return_on_rename_back() {
    let (_dir, db) = temp_db();
    let path: JsString = "/managed/project/session.jsonl".into();
    let archived: JsString = "/managed/project/session.jsonl.zst".into();
    let target: JsString = "/managed/other-project/session.jsonl".into();
    let id = "saved-session".into();
    write_deployment_permission(&db, &path, &id, "project", true).unwrap();

    relocate_and_archive_session(&db, &path, &archived).unwrap();
    write_deployment_permission(&db, &target, &id, "other-project", true).unwrap();
    relocate_and_unarchive_session(&db, &archived, &target).unwrap();
    assert!(!read_deployment_permission(&db, &target, &id, "other-project").unwrap());
    assert!(list_deployment_permissions(&db).unwrap().is_empty());

    relocate_and_archive_session(&db, &target, &archived).unwrap();
    relocate_and_unarchive_session(&db, &archived, &path).unwrap();
    assert!(!read_deployment_permission(&db, &path, &id, "project").unwrap());
}

#[test]
fn deployment_permission_cleanup_removes_only_the_affected_paths() {
    let (_dir, db) = temp_db();
    let deleted: JsString = "/managed/project/deleted.jsonl".into();
    let empty: JsString = "/managed/project/empty.jsonl".into();
    let missing: JsString = "/managed/project/missing.jsonl".into();
    let retained: JsString = "/managed/project/retained.jsonl".into();
    for (path, id) in [
        (&deleted, "deleted"),
        (&empty, "empty"),
        (&missing, "missing"),
        (&retained, "retained"),
    ] {
        write_deployment_permission(&db, path, &id.into(), "project", true).unwrap();
    }

    remove_deleted_sessions_control_data(&db, &[deleted]).unwrap();
    remove_empty_sessions_control_data(
        &db,
        &[EmptyMainSessionCandidate {
            id: "empty".into(),
            session_path: empty,
        }],
    )
    .unwrap();
    remove_session_metadata(&db, &missing).unwrap();

    let listed = list_deployment_permissions(&db).unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].session_path, retained);
}
