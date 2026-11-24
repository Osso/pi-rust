use super::repin_storage_history as oracle;
use pi_coding_agent::core::session_control_db::{
    WritableSessionMetadata, archive_session, archive_sessions_older_than, list_session_metadata,
    read_or_migrate_prompt_history, read_prompt_history, read_session_metadata, unarchive_session,
    write_session_metadata,
};
use pi_js_compat::js_json::{JsString, JsValue, from_value};
use serde_json::{Value, json};

fn source_call(source: &mut oracle::TsOracle, name: &str, args: Value) -> Value {
    let response = source.request(&json!({"id":1,"steps":[{"op":"call","args":[name,args]}]}));
    assert_eq!(response["ok"], true, "source call failed: {response}");
    response["output"][0]["value"].clone()
}

#[test]
fn prompt_migration_keeps_js_slice_limits_and_the_complete_persisted_history() {
    let root = tempfile::tempdir().unwrap();
    let mut source = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    let mut case = 0;
    for legacy in [
        vec![" first ", "second", "third", "fourth"],
        vec![" ", "\t", "\n", "\r"],
    ] {
        for limit in [-2, -1, 0, 1, 2, 6] {
            let source_db = root.path().join(format!("source{case}.sqlite"));
            let native_db = JsString::from(root.path().join(format!("native{case}.sqlite")).to_str().unwrap());
            case += 1;
            let expected = source.request(&json!({"id":1,"steps":[
                {"op":"call","args":["readOrMigratePromptHistory",[source_db,legacy,limit]]},
                {"op":"call","args":["readPromptHistory",[source_db,-1]]},
                {"op":"call","args":["readOrMigratePromptHistory",[source_db,legacy,limit]]}
            ]}));
            assert_eq!(expected["ok"], true, "{expected}");
            let native_legacy: Vec<JsString> = legacy.iter().map(|entry| JsString::from(*entry)).collect();
            let first = read_or_migrate_prompt_history(&native_db, &native_legacy, limit).unwrap();
            let stored = read_prompt_history(&native_db, -1).unwrap();
            let second = read_or_migrate_prompt_history(&native_db, &native_legacy, limit).unwrap();
            let actual = Value::Array(
                [first, stored, second]
                    .into_iter()
                    .map(|value| json!({"ok":true,"value":value}))
                    .collect(),
            );
            assert_eq!(
                JsValue::from(actual),
                JsValue::from(expected["output"].clone()),
                "limit {limit}, legacy {legacy:?}"
            );
        }
    }
}

#[test]
fn archive_candidates_use_utf16_tie_order_without_archiving_rows() {
    let root = tempfile::tempdir().unwrap();
    let source_db = root.path().join("source.sqlite");
    let native_db_path = root.path().join("native.sqlite").to_str().unwrap().to_owned();
    let native_db = JsString::from(native_db_path.as_str());
    let mut source = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    let mut steps = Vec::new();
    for (name, modified, archived, subagent) in [
        ("Ａ", "2020-02-01T00:00:00.000Z", None, false),
        ("𠮷野", "2020-02-01T00:00:00.000Z", None, false),
        ("early", "2020-01-01T00:00:00.000Z", None, false),
        ("cutoff", "2020-03-01T00:00:00.000Z", None, false),
        (
            "archived",
            "2020-01-01T00:00:00.000Z",
            Some("2020-02-01T00:00:00.000Z"),
            false,
        ),
        ("child", "2020-01-01T00:00:00.000Z", None, true),
    ] {
        let mut value = json!({"sessionPath":format!("/fixture/{name}.jsonl"),"id":name,"cwd":"/fixture","createdAt":"2020-01-01T00:00:00.000Z","modifiedAt":modified,"messageCount":1,"firstMessage":"hello","isSubagent":subagent});
        if let Some(archived) = archived {
            value["archivedAt"] = json!(archived);
        }
        let metadata: WritableSessionMetadata = from_value(&JsValue::from(value.clone())).unwrap();
        write_session_metadata(&native_db, &metadata).unwrap();
        steps.push(json!({"op":"call","args":["writeSessionMetadata",[source_db,value]]}));
    }
    steps.push(json!({"op":"archiveCandidates","args":[source_db,"2020-03-01T00:00:00.000Z"]}));
    let response = source.request(&json!({"id":1,"steps":steps}));
    assert_eq!(response["ok"], true, "{response}");
    let expected = &response["output"].as_array().unwrap().last().unwrap()["value"];
    assert_eq!(
        expected,
        &json!(["/fixture/early.jsonl", "/fixture/𠮷野.jsonl", "/fixture/Ａ.jsonl"])
    );
    let actual = archive_sessions_older_than(&native_db, "2020-03-01T00:00:00.000Z").unwrap();
    assert_eq!(JsValue::from(json!(actual)), JsValue::from(expected.clone()));

    let source_reads_rust = source.request(&json!({"id":2,"steps":[
        {"op":"archiveCandidates","args":[native_db_path,"2020-03-01T00:00:00.000Z"]}
    ]}));
    assert_eq!(source_reads_rust["ok"], true, "source read failed: {source_reads_rust}");
    assert_eq!(&source_reads_rust["output"][0]["value"], expected);
    let rust_reads_source =
        archive_sessions_older_than(JsString::from(source_db.to_str().unwrap()), "2020-03-01T00:00:00.000Z").unwrap();
    assert_eq!(JsValue::from(json!(rust_reads_source)), JsValue::from(expected.clone()));
    assert_eq!(
        list_session_metadata(&native_db)
            .unwrap()
            .into_iter()
            .filter(|row| row.is_archived == Some(true))
            .count(),
        1
    );
}

#[test]
fn archive_and_unarchive_metadata_cross_read_between_frozen_and_native() {
    let root = tempfile::tempdir().unwrap();
    let source_db = root.path().join("source.sqlite").to_str().unwrap().to_owned();
    let native_db_path = root.path().join("native.sqlite").to_str().unwrap().to_owned();
    let native_db = JsString::from(native_db_path.as_str());
    let source_path = "/fixture/source.jsonl";
    let native_path = "/fixture/native.jsonl";
    let source_metadata = json!({
        "sessionPath":source_path,
        "id":"source-session",
        "cwd":"/fixture",
        "createdAt":"2020-01-01T00:00:00.000Z",
        "modifiedAt":"2020-01-01T00:00:00.000Z",
        "messageCount":1,
        "firstMessage":"source"
    });
    let native_metadata = json!({
        "sessionPath":native_path,
        "id":"native-session",
        "cwd":"/fixture",
        "createdAt":"2020-01-01T00:00:00.000Z",
        "modifiedAt":"2020-01-01T00:00:00.000Z",
        "messageCount":1,
        "firstMessage":"native"
    });
    let native_input: WritableSessionMetadata = from_value(&JsValue::from(native_metadata)).unwrap();
    let mut source = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");

    source_call(
        &mut source,
        "writeSessionMetadata",
        json!([source_db.clone(), source_metadata]),
    );
    write_session_metadata(&native_db, &native_input).unwrap();

    archive_session(&source_db, source_path).unwrap();
    let source_after_native_archive = source_call(&mut source, "readSessionMetadata", json!([source_db, source_path]));
    assert_eq!(source_after_native_archive["isArchived"], true);
    assert_eq!(
        source_after_native_archive["archivedAt"],
        source_after_native_archive["updatedAt"]
    );

    source_call(&mut source, "unarchiveSession", json!([source_db, source_path]));
    let native_after_source_unarchive = read_session_metadata(&source_db, source_path).unwrap().unwrap();
    assert_eq!(native_after_source_unarchive.is_archived, Some(false));
    assert!(native_after_source_unarchive.archived_at.is_none());

    source_call(&mut source, "archiveSession", json!([native_db_path, native_path]));
    let native_after_source_archive = read_session_metadata(&native_db, native_path).unwrap().unwrap();
    assert_eq!(native_after_source_archive.is_archived, Some(true));
    assert_eq!(
        native_after_source_archive.archived_at.as_deref(),
        Some(native_after_source_archive.updated_at.as_str())
    );

    unarchive_session(&native_db, native_path).unwrap();
    let source_after_native_unarchive =
        source_call(&mut source, "readSessionMetadata", json!([native_db_path, native_path]));
    assert_eq!(source_after_native_unarchive["isArchived"], false);
    assert!(source_after_native_unarchive["archivedAt"].is_null());
}
