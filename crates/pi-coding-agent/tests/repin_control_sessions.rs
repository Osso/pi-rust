//! Frozen TS creates real shared state; neither participant rewrites peer rows before reading.
use crate::shared_oracle as oracle;
use pi_coding_agent::core::session_control_db::*;
use pi_coding_agent::core::session_manager::SessionManager;
use pi_js_compat::js_json::JsString;
use pi_js_compat::js_json::JsValue as Value;
use pi_js_compat::{js_json, js_json as json};

fn call(ts: &mut oracle::TsOracle, name: &str, args: Value) -> Value {
    let response = ts.request(&json!({"id":1,"steps":[{"op":"call","args":[name,args]}]}));
    assert_eq!(response["output"][0]["ok"], json!(true), "{response:?}");
    response["output"][0]["value"].clone()
}
fn temp() -> (tempfile::TempDir, String) {
    let directory = tempfile::tempdir().unwrap();
    let db = directory
        .path()
        .join("control.sqlite")
        .to_str()
        .expect("UTF-8 test path")
        .to_owned();
    (directory, db)
}

fn metadata(path: &str) -> Value {
    json!({"sessionPath":path,"id":path,"cwd":"/fixture","createdAt":"2026-01-01T00:00:00.000Z","modifiedAt":"2026-01-01T00:00:00.000Z","messageCount":2,"firstMessage":"original","allMessagesText":"obsolete"})
}
#[test]
fn active_main_session_query_and_partial_index_match_both_initializers() {
    for source_first in [false, true] {
        let (_directory, db) = temp();
        let mut ts = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
        let now = pi_coding_agent::utils::iso_time::now_iso_string();
        let older = pi_coding_agent::utils::iso_time::format_iso_millis(
            pi_js_compat::date::date_parse_millis(&now).unwrap() - 1000,
        );
        let fixture = |id: &str, modified: &str, subagent: bool| {
            json!({
                "sessionPath":format!("/fixture/{id}.jsonl"),"id":id,"cwd":"/fixture","createdAt":older,
                "modifiedAt":modified,"messageCount":2,"firstMessage":id,"isSubagent":subagent,
            })
        };
        let first = fixture("older-main", &older, false);
        if source_first {
            call(&mut ts, "writeSessionMetadata", json!([db, first]));
        } else {
            write_session_metadata(&db, &js_json::from_value(&first).unwrap()).unwrap();
        }
        // Read the persisted schema before the other implementation initializes it.
        assert_main_index_shape(&db);
        let newer = fixture("newer-main", &now, false);
        if source_first {
            write_session_metadata(&db, &js_json::from_value(&newer).unwrap()).unwrap();
        } else {
            call(&mut ts, "writeSessionMetadata", json!([db, newer]));
        }
        for (id, subagent) in [("child", true), ("archived-main", false)] {
            let row = fixture(id, &now, subagent);
            call(&mut ts, "writeSessionMetadata", json!([db, row]));
        }
        call(
            &mut ts,
            "relocateAndArchiveSession",
            json!([db, "/fixture/archived-main.jsonl", "/fixture/archived-main.jsonl.zst"]),
        );
        let source = call(&mut ts, "listActiveMainSessionMetadata", json!([db]));
        let native = list_active_main_session_metadata(&db).unwrap();
        assert_eq!(js_json::to_value(&native).unwrap(), source);
        assert_eq!(
            native.iter().map(|row| row.id.clone()).collect::<Vec<_>>(),
            ["newer-main", "older-main"]
        );
        let broad = list_active_session_metadata(&db).unwrap();
        assert!(broad.iter().any(|row| row.id == "child"));
    }
}

fn assert_main_index_shape(db: &str) {
    let raw = rusqlite::Connection::open(db).unwrap();
    let partial: i64 = raw
        .query_row(
            "SELECT partial FROM pragma_index_list('session_metadata') WHERE name = 'session_metadata_main_idx'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(partial, 1);
    let column: String = raw
        .query_row(
            "SELECT name FROM pragma_index_info('session_metadata_main_idx')",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(column, "archived_at");
    let sql: String = raw
        .query_row(
            "SELECT sql FROM sqlite_master WHERE type = 'index' AND name = 'session_metadata_main_idx'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(
        sql.split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .ends_with("WHERE is_subagent = 0")
    );
}

#[test]
fn session_name_revisions_preserve_external_writes_and_reject_stale_updates() {
    let (_rust_directory, rust_db) = temp();
    let (_ts_directory, ts_db) = temp();
    let path = "/fixture/session.jsonl";
    let metadata_value = metadata(path);
    let metadata_input: WritableSessionMetadata = js_json::from_value(&metadata_value).unwrap();
    let mut ts = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");

    write_session_metadata(&rust_db, &metadata_input).unwrap();
    call(&mut ts, "writeSessionMetadata", json!([ts_db, metadata_value.clone()]));

    let rust_external =
        write_session_name(&rust_db, path, Some(&JsString::from("Picker-owned name")), Some(None)).unwrap();
    let ts_external = call(
        &mut ts,
        "writeSessionName",
        json!([ts_db, path, "Picker-owned name", null]),
    );
    assert_eq!(js_json::to_value(&rust_external).unwrap(), ts_external);
    assert_eq!(rust_external.revision, Some(1));

    write_session_metadata(&rust_db, &metadata_input).unwrap();
    call(&mut ts, "writeSessionMetadata", json!([ts_db, metadata_value.clone()]));
    assert_eq!(
        js_json::to_value(&read_session_name_state(&rust_db, path).unwrap()).unwrap(),
        call(&mut ts, "readSessionNameState", json!([ts_db, path]))
    );

    let rust_stale = write_session_name(
        &rust_db,
        path,
        Some(&JsString::from("Stale model name")),
        Some(Some(0.0)),
    )
    .unwrap();
    let ts_stale = call(&mut ts, "writeSessionName", json!([ts_db, path, "Stale model name", 0]));
    assert_eq!(js_json::to_value(&rust_stale).unwrap(), ts_stale);
    assert!(!rust_stale.written);
    assert_eq!(rust_stale.name.as_ref(), Some(&JsString::from("Picker-owned name")));

    let rust_update = write_session_name(
        &rust_db,
        path,
        Some(&JsString::from("Accepted model name")),
        Some(Some(1.0)),
    )
    .unwrap();
    let ts_update = call(
        &mut ts,
        "writeSessionName",
        json!([ts_db, path, "Accepted model name", 1]),
    );
    assert_eq!(js_json::to_value(&rust_update).unwrap(), ts_update);

    let rust_clear = write_session_name(&rust_db, path, None, Some(Some(2.0))).unwrap();
    let ts_clear = call(&mut ts, "writeSessionName", json!([ts_db, path, null, 2]));
    assert_eq!(js_json::to_value(&rust_clear).unwrap(), ts_clear);
    assert_eq!(rust_clear.name, None);
    assert!(rust_clear.has_stored_value);
    assert_eq!(rust_clear.revision, Some(3));
}

#[test]
fn revision_checked_session_names_cross_read_one_persisted_row_both_ways() {
    let (_directory, db) = temp();
    let path = "/fixture/session.jsonl";
    let metadata_input: WritableSessionMetadata = js_json::from_value(&metadata(path)).unwrap();
    write_session_metadata(&db, &metadata_input).unwrap();
    let mut ts = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");

    let source_write = call(
        &mut ts,
        "writeSessionName",
        json!([db, path, "Picker-owned name", null]),
    );
    assert_eq!(source_write["written"], json!(true));
    assert_eq!(source_write["revision"], json!(1));
    assert_eq!(
        read_session_name_state(&db, path).unwrap(),
        SessionNameState {
            name: Some("Picker-owned name".into()),
            has_stored_value: true,
        }
    );

    let native_stale =
        write_session_name(&db, path, Some(&JsString::from("Stale Rust name")), Some(Some(0.0))).unwrap();
    assert!(!native_stale.written);
    assert_eq!(
        call(&mut ts, "readSessionNameState", json!([db, path])),
        json!({"name":"Picker-owned name","hasStoredValue":true})
    );

    let native_write =
        write_session_name(&db, path, Some(&JsString::from("Rust-owned name")), Some(Some(1.0))).unwrap();
    assert!(native_write.written);
    assert_eq!(native_write.revision, Some(2));
    assert_eq!(
        call(&mut ts, "readSessionNameState", json!([db, path])),
        json!({"name":"Rust-owned name","hasStoredValue":true})
    );

    let source_stale = call(&mut ts, "writeSessionName", json!([db, path, "Stale source name", 1]));
    assert_eq!(
        source_stale,
        json!({"name":"Rust-owned name","hasStoredValue":true,"written":false,"revision":2})
    );
    assert_eq!(
        read_session_name_state(&db, path).unwrap().name,
        Some("Rust-owned name".into())
    );
}

#[test]
fn in_memory_session_name_rejects_revision_checked_writes_without_mutating_state() {
    let mut manager = SessionManager::in_memory(None, None).unwrap();
    let initial = manager
        .set_session_name(Some(&JsString::from("Initial name")), None)
        .unwrap();
    assert_eq!(initial.name, Some("Initial name".into()));
    assert!(initial.has_stored_value);
    assert!(initial.written);
    assert_eq!(initial.revision, None);

    let rejected = manager
        .set_session_name(Some(&JsString::from("Stale name")), Some(None))
        .unwrap();
    assert_eq!(rejected.name, Some("Initial name".into()));
    assert!(rejected.has_stored_value);
    assert!(!rejected.written);
    assert_eq!(rejected.revision, None);
    assert_eq!(manager.get_session_name(), Some("Initial name".into()));
}

#[test]
fn metadata_survives_both_initialization_orders_and_peer_reopen() {
    for ts_first in [true, false] {
        let tmp = tempfile::tempdir().unwrap();
        let db = tmp
            .path()
            .join("control.sqlite")
            .to_str()
            .expect("utf-8 test path")
            .to_owned();
        let path = "/fixture/session.jsonl";
        let mut ts = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
        if ts_first {
            call(&mut ts, "writeSessionMetadata", json!([db, metadata(path)]));
        } else {
            write_session_metadata(&db, &js_json::from_value(&metadata(path)).unwrap()).unwrap();
        }
        call(&mut ts, "readSessionMetadata", json!([db, path]));
        let row = read_session_metadata(&db, path)
            .expect("Rust reads TS initialized v15")
            .unwrap();
        assert_eq!(row.first_message, "original");
        write_session_name(&db, path, Some(&JsString::from("Rust name")), None).unwrap();
        assert_eq!(
            call(&mut ts, "readSessionNameState", json!([db, path])),
            json!({"name":"Rust name","hasStoredValue":true})
        );
        call(&mut ts, "writeSessionName", json!([db, path, null]));
        assert_eq!(
            read_session_name_state(&db, path).unwrap(),
            SessionNameState {
                name: None,
                has_stored_value: true
            }
        );
        let mut update = metadata(path);
        update["firstMessage"] = json!("Rust changed");
        write_session_metadata(&db, &js_json::from_value(&update).unwrap()).unwrap();
        assert_eq!(
            call(&mut ts, "readSessionMetadata", json!([db, path]))["firstMessage"],
            json!("Rust changed")
        );
        drop(ts);
        let mut reopened = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
        assert_eq!(
            call(&mut reopened, "readSessionMetadata", json!([db, path]))["firstMessage"],
            json!("Rust changed")
        );
    }
}
#[test]
fn descendants_and_atomic_archive_relocation_match_peer() {
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp
        .path()
        .join("control.sqlite")
        .to_str()
        .expect("utf-8 test path")
        .to_owned();
    let mut ts = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    for (path, parent) in [
        ("/fixture/root.jsonl", None),
        ("/fixture/child.jsonl.zst", Some("/fixture/root.jsonl.zst")),
        ("/fixture/grand.jsonl", Some("/fixture/child.jsonl")),
    ] {
        let mut m = metadata(path);
        m["parentSessionPath"] = json!(parent);
        m["isSubagent"] = json!(parent.is_some());
        call(&mut ts, "writeSessionMetadata", json!([db, m]));
    }
    let expected = call(
        &mut ts,
        "listDescendantSessionPaths",
        json!([db, "/fixture/root.jsonl"]),
    );
    assert_eq!(
        js_json::to_value(&list_descendant_session_paths(&db, "/fixture/root.jsonl").unwrap()).unwrap(),
        expected
    );
    assert_eq!(
        list_subagent_session_paths(&db, "/fixture/root.jsonl.zst").unwrap(),
        vec!["/fixture/child.jsonl.zst"]
    );
    relocate_and_archive_session(&db, "/fixture/root.jsonl", "/fixture/root.jsonl.zst").unwrap();
    assert!(call(&mut ts, "readSessionMetadata", json!([db, "/fixture/root.jsonl"])).is_null());
    assert_eq!(
        call(&mut ts, "readSessionMetadata", json!([db, "/fixture/root.jsonl.zst"]))["isArchived"],
        json!(true)
    );
    relocate_and_unarchive_session(&db, "/fixture/root.jsonl.zst", "/fixture/root.jsonl").unwrap();
    assert_eq!(
        call(&mut ts, "readSessionMetadata", json!([db, "/fixture/root.jsonl"]))["isArchived"],
        json!(false)
    );
    remove_sessions_metadata(&db, &["/fixture/child.jsonl.zst".into(), "/fixture/grand.jsonl".into()]).unwrap();
    assert_eq!(
        call(
            &mut ts,
            "listDescendantSessionPaths",
            json!([db, "/fixture/root.jsonl"])
        ),
        json!([])
    );
}
#[test]
fn source_relocation_archive_unarchive_and_delete_are_visible_to_native_readers() {
    use pi_coding_agent::core::permissions::presets::SandboxProfileName;

    let (_directory, db) = temp();
    let original_path = "/fixture/native.jsonl";
    let relocated_path = "/fixture/renamed.jsonl";
    let archived_path = "/fixture/renamed.jsonl.zst";
    let metadata_input: WritableSessionMetadata = js_json::from_value(&metadata(original_path)).unwrap();
    write_session_metadata(&db, &metadata_input).unwrap();
    write_session_name(&db, original_path, Some(&JsString::from("Native session name")), None).unwrap();
    write_session_sandbox_profile(&db, original_path, original_path, SandboxProfileName::ReadOnly).unwrap();

    let mut ts = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    call(
        &mut ts,
        "relocateSessionControlData",
        json!([db, original_path, relocated_path]),
    );
    assert!(read_session_metadata(&db, original_path).unwrap().is_none());
    let relocated = read_session_metadata(&db, relocated_path).unwrap().unwrap();
    assert_eq!(relocated.name, Some("Native session name".into()));
    assert_eq!(
        read_session_sandbox_profile(&db, relocated_path, original_path).unwrap(),
        Some(SandboxProfileName::ReadOnly)
    );

    call(
        &mut ts,
        "relocateAndArchiveSession",
        json!([db, relocated_path, archived_path]),
    );
    let archived = read_session_metadata(&db, archived_path).unwrap().unwrap();
    assert_eq!(archived.is_archived, Some(true));
    assert!(archived.archived_at.is_some());

    call(
        &mut ts,
        "relocateAndUnarchiveSession",
        json!([db, archived_path, relocated_path]),
    );
    let unarchived = read_session_metadata(&db, relocated_path).unwrap().unwrap();
    assert_eq!(unarchived.is_archived, Some(false));
    assert!(unarchived.archived_at.is_none());

    call(&mut ts, "removeSessionMetadata", json!([db, relocated_path]));
    assert!(read_session_metadata(&db, relocated_path).unwrap().is_none());
    assert!(
        read_session_sandbox_profile(&db, relocated_path, original_path)
            .unwrap()
            .is_none()
    );
}

#[test]
fn frozen_sandbox_profile_writes_are_readable_by_rust() {
    use pi_coding_agent::core::permissions::presets::SandboxProfileName;

    let (_directory, db) = temp();
    let path = "/fixture/sandbox.jsonl";
    let session_id = "sandbox-session";
    let now = "2026-10-21T00:00:00.000Z";
    let mut ts = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    call(
        &mut ts,
        "writeSessionMetadata",
        json!([db, {
            "sessionPath": path,
            "id": session_id,
            "cwd": "/fixture",
            "createdAt": now,
            "modifiedAt": now,
            "messageCount": 1,
            "firstMessage": "body"
        }]),
    );
    call(
        &mut ts,
        "writeSessionSandboxProfile",
        json!([db, path, session_id, "workspace-write"]),
    );

    assert_eq!(
        read_session_sandbox_profile(&db, path, session_id).unwrap(),
        Some(SandboxProfileName::WorkspaceWrite)
    );
}

#[test]
fn selecting_archive_candidates_does_not_mark_rows_archived() {
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp
        .path()
        .join("control.sqlite")
        .to_str()
        .expect("utf-8 test path")
        .to_owned();
    let mut ts = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    call(
        &mut ts,
        "writeSessionMetadata",
        json!([db, metadata("/fixture/s.jsonl")]),
    );
    assert_eq!(
        archive_sessions_older_than(&db, "2026-02-01T00:00:00.000Z").unwrap(),
        vec!["/fixture/s.jsonl"]
    );
    assert!(call(&mut ts, "readSessionMetadata", json!([db, "/fixture/s.jsonl"]))["archivedAt"].is_null());
}
