use super::{
    EmptyMainSessionCandidate, ReleasePermission, SessionCapability, WritableSessionMetadata, list_session_capability,
    relocate_and_archive_session, relocate_and_unarchive_session, remove_deleted_sessions_control_data,
    remove_empty_sessions_control_data, remove_session_metadata, write_project_capability, write_session_metadata,
};
use pi_js_compat::js_json::JsString;
use rusqlite::Connection;

const INVALID_UTF16_SURROGATE: u16 = 0xd800;

fn temp_db() -> (tempfile::TempDir, JsString) {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("control.sqlite").to_str().unwrap().into();
    (dir, db)
}

#[test]
fn journal_access_table_is_additive_and_empty() {
    let (_dir, db) = temp_db();
    let path: JsString = "/managed/project/session.jsonl".into();
    let id: JsString = "saved-session".into();
    ReleasePermission::Deployments
        .write(&db, &path, &id, "project", true)
        .unwrap();

    let connection = Connection::open(db.to_utf8().unwrap()).unwrap();
    connection
        .execute_batch("DROP TABLE IF EXISTS session_journal_access")
        .unwrap();
    drop(connection);

    assert!(ReleasePermission::Journal.list(&db).unwrap().is_empty());
    assert!(!ReleasePermission::Journal.read(&db, &path, &id, "project").unwrap());
    let connection = Connection::open(db.to_utf8().unwrap()).unwrap();
    let table_exists: bool = connection
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'session_journal_access')",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(table_exists, "journal access table was not added");
    let journal_rows: i64 = connection
        .query_row("SELECT COUNT(*) FROM session_journal_access", [], |row| row.get(0))
        .unwrap();
    assert_eq!(journal_rows, 0);
    assert!(ReleasePermission::Deployments.read(&db, &path, &id, "project").unwrap());
    assert_eq!(ReleasePermission::Deployments.list(&db).unwrap().len(), 1);
}

#[test]
fn release_permissions_are_empty_when_opening_an_existing_database() {
    let (_dir, db) = temp_db();
    let path: JsString = "/managed/project/session.jsonl".into();
    let id: JsString = "saved-session".into();
    write_project_capability(&db, SessionCapability::ServerControl, &path, &id, true).unwrap();
    let connection = Connection::open(db.to_utf8().unwrap()).unwrap();
    connection
        .execute_batch(
            "DROP TABLE IF EXISTS session_deployment_permissions;
             DROP TABLE IF EXISTS session_journal_access",
        )
        .unwrap();
    drop(connection);

    for permission in ReleasePermission::ALL {
        assert!(permission.list(&db).unwrap().is_empty());
        assert!(!permission.read(&db, &path, &id, "project").unwrap());
    }
    let flags = list_session_capability(&db, SessionCapability::ServerControl).unwrap();
    assert_eq!(flags.len(), 1);
    assert_eq!(flags[0].session_path, path);
}

#[test]
fn release_permissions_read_write_and_disable_only_the_exact_tuple() {
    for permission in ReleasePermission::ALL {
        let (_dir, db) = temp_db();
        let path: JsString = "/managed/project/session.jsonl".into();
        let alias: JsString = "/managed/project/session.jsonl.zst".into();
        let id: JsString = "saved-session".into();
        let other_id: JsString = "other-session".into();
        let read = |path: &JsString, id: &JsString, project: &str| permission.read(&db, path, id, project).unwrap();
        let write = |path: &JsString, id: &JsString, project: &str, enabled: bool| {
            permission.write(&db, path, id, project, enabled).unwrap();
        };

        write(&path, &id, "project", true);
        write(&path, &id, "project", true);
        assert!(read(&path, &id, "project"));
        assert!(!read(&alias, &id, "project"));
        assert!(!read(&path, &other_id, "project"));
        assert!(!read(&path, &id, "Project"));

        let listed = permission.list(&db).unwrap();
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
        assert_eq!(permission.list(&db).unwrap().len(), 2);
    }
}

#[test]
fn deployment_and_journal_permissions_are_independent() {
    let (_dir, db) = temp_db();
    let path: JsString = "/managed/project/session.jsonl".into();
    let id: JsString = "saved-session".into();

    ReleasePermission::Deployments
        .write(&db, &path, &id, "project", true)
        .unwrap();
    assert!(!ReleasePermission::Journal.read(&db, &path, &id, "project").unwrap());
    ReleasePermission::Journal
        .write(&db, &path, &id, "project", true)
        .unwrap();
    assert!(ReleasePermission::Deployments.read(&db, &path, &id, "project").unwrap());
    assert!(ReleasePermission::Journal.read(&db, &path, &id, "project").unwrap());

    ReleasePermission::Deployments
        .write(&db, &path, &id, "project", false)
        .unwrap();
    assert!(!ReleasePermission::Deployments.read(&db, &path, &id, "project").unwrap());
    assert!(ReleasePermission::Journal.read(&db, &path, &id, "project").unwrap());
    assert!(ReleasePermission::Deployments.list(&db).unwrap().is_empty());
    assert_eq!(ReleasePermission::Journal.list(&db).unwrap().len(), 1);

    ReleasePermission::Deployments
        .write(&db, &path, &id, "project", true)
        .unwrap();
    ReleasePermission::Journal
        .write(&db, &path, &id, "project", false)
        .unwrap();
    assert!(ReleasePermission::Deployments.read(&db, &path, &id, "project").unwrap());
    assert!(!ReleasePermission::Journal.read(&db, &path, &id, "project").unwrap());
}

#[test]
fn release_permissions_do_not_alias_invalid_utf16_to_a_valid_identity() {
    for permission in ReleasePermission::ALL {
        let (_dir, db) = temp_db();
        let path: JsString = "/managed/project/\u{fffd}.jsonl".into();
        let id: JsString = "\u{fffd}".into();
        permission.write(&db, &path, &id, "project", true).unwrap();
        let invalid_id = JsString::from_utf16(vec![INVALID_UTF16_SURROGATE]);
        let invalid_path = JsString::from("/managed/project/") + invalid_id.clone() + ".jsonl";
        assert!(permission.read(&db, &invalid_path, &id, "project").is_err());
        assert!(permission.write(&db, &path, &invalid_id, "project", false).is_err());
        assert!(permission.read(&db, &path, &id, "project").unwrap());
    }
}

#[test]
fn release_permissions_do_not_reach_a_subagent() {
    let (_dir, db) = temp_db();
    let parent: JsString = "/managed/project/session.jsonl".into();
    let parent_id: JsString = "parent".into();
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
    for permission in ReleasePermission::ALL {
        permission.write(&db, &parent, &parent_id, "project", true).unwrap();
        assert!(!permission.read(&db, &child.session_path, &child.id, "project").unwrap());
    }
}

#[test]
fn release_permissions_do_not_follow_a_move_or_return_on_rename_back() {
    for permission in ReleasePermission::ALL {
        let (_dir, db) = temp_db();
        let path: JsString = "/managed/project/session.jsonl".into();
        let archived: JsString = "/managed/project/session.jsonl.zst".into();
        let target: JsString = "/managed/other-project/session.jsonl".into();
        let id: JsString = "saved-session".into();
        permission.write(&db, &path, &id, "project", true).unwrap();

        relocate_and_archive_session(&db, &path, &archived).unwrap();
        permission.write(&db, &target, &id, "other-project", true).unwrap();
        relocate_and_unarchive_session(&db, &archived, &target).unwrap();
        assert!(!permission.read(&db, &target, &id, "other-project").unwrap());
        assert!(permission.list(&db).unwrap().is_empty());

        relocate_and_archive_session(&db, &target, &archived).unwrap();
        relocate_and_unarchive_session(&db, &archived, &path).unwrap();
        assert!(!permission.read(&db, &path, &id, "project").unwrap());
    }
}

#[test]
fn release_permission_cleanup_removes_only_the_affected_paths() {
    for permission in ReleasePermission::ALL {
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
            permission.write(&db, path, &id.into(), "project", true).unwrap();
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

        let listed = permission.list(&db).unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].session_path, retained);
    }
}
