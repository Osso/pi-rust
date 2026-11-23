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
