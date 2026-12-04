use crate::shared_oracle as oracle;

use pi_coding_agent::core::session_tool_output::{ToolResultSessionMigrationReport, migrate_tool_result_session_files};
use serde_json::{Value, json};
use std::time::{Duration, SystemTime};

fn report_value(report: ToolResultSessionMigrationReport) -> Value {
    json!({"scannedFiles":report.scanned_files,"changedFiles":report.changed_files,
        "truncatedMessages":report.truncated_messages,"skippedMalformedFiles":report.skipped_malformed_files,
        "skippedNonSessionFiles":report.skipped_non_session_files,"skippedErrorFiles":report.skipped_error_files,
        "backupPaths":report.backup_paths,"errors":report.errors})
}

#[test]
fn minimal_tool_primitive_identities_throw_frozen_buffer_errors() {
    use pi_coding_agent::core::session_manager::{SessionEntry, UnknownSessionEntry};
    use pi_coding_agent::core::session_tool_output::truncate_tool_result_for_persistence;
    use pi_js_compat::js_json::JsValue;
    // Frozen session-tool-output.ts:196-205 passes toolCallId to Buffer.from
    // only after all capped entry candidates remain oversized.
    let mut ts = oracle::TsOracle::spawn("storage-tool-output-oracle.mts", "packages/coding-agent/src/core");
    let mut mismatches = Vec::new();
    for key in ["toolCallId", "toolName"] {
        for invalid in [
            None,
            Some(Value::Null),
            Some(json!(true)),
            Some(json!(7)),
            Some(json!(10000)),
            Some(json!(1e12)),
        ] {
            let mut value = json!({"type":"message","id":"raw","parentId":null,"timestamp":"fixture",
                "oversizedEnvelope":"x".repeat(1_100_000),
                "message":{"role":"toolResult","toolCallId":"fixture","toolName":"fixture",
                "content":[],"isError":false,"timestamp":1}});
            if let Some(invalid) = invalid {
                value["message"][key] = invalid;
            } else {
                value["message"].as_object_mut().unwrap().remove(key);
            }
            let entry = SessionEntry::Unknown(UnknownSessionEntry(JsValue::from(&value).as_object().unwrap().clone()));
            let expected = ts.request(&json!({"id":1,"op":"truncate","dir":"unused","entry":value}));
            assert_eq!(expected["output"]["ok"], false, "frozen must throw at this boundary");
            let error = truncate_tool_result_for_persistence(&entry).unwrap_err();
            let actual = json!({"ok":false,"error":error.value().to_serde().unwrap()});
            if actual != expected["output"] {
                mismatches.push(format!("{key}: {actual} != {}", expected["output"]));
            }
        }
    }
    assert!(mismatches.is_empty(), "{}", mismatches.join("\n"));
}

#[test]
fn nullish_tool_message_preserves_frozen_property_access_errors() {
    use pi_coding_agent::core::session_manager::{SessionEntry, UnknownSessionEntry};
    use pi_coding_agent::core::session_tool_output::truncate_tool_result_for_persistence;
    use pi_js_compat::js_json::JsValue;
    // Frozen session-tool-output.ts:56-57 reads message.role before content.
    let mut ts = oracle::TsOracle::spawn("storage-tool-output-oracle.mts", "packages/coding-agent/src/core");
    let mut mismatches = Vec::new();
    for message in [None, Some(Value::Null)] {
        let mut value = json!({"type":"message","id":"raw","parentId":null,"timestamp":"fixture"});
        if let Some(message) = message {
            value["message"] = message;
        }
        let expected = ts.request(&json!({"id":1,"op":"truncate","entry":value}));
        assert_eq!(expected["output"]["ok"], false);
        let entry = SessionEntry::Unknown(UnknownSessionEntry(JsValue::from(&value).as_object().unwrap().clone()));
        let actual = match truncate_tool_result_for_persistence(&entry) {
            Ok(_) => json!({"ok":true}),
            Err(error) => json!({"ok":false,"error":error.value().to_serde().unwrap()}),
        };
        if actual != expected["output"] {
            mismatches.push(format!("{actual} != {}", expected["output"]));
        }
    }
    assert!(mismatches.is_empty(), "{}", mismatches.join("\n"));
}

#[test]
fn buffer_like_tool_identity_is_explicit_approved_gap_not_silent_omission() {
    use pi_coding_agent::core::session_manager::{SessionEntry, UnknownSessionEntry};
    use pi_coding_agent::core::session_tool_output::truncate_tool_result_for_persistence;
    use pi_js_compat::js_json::JsValue;
    // Parent ruling2026-10-25: no single native String conversion; reject explicitly.
    let value = json!({"type":"message","id":"raw","parentId":null,"timestamp":"fixture",
        "oversizedEnvelope":"x".repeat(1_100_000),
        "message":{"role":"toolResult","toolCallId":[65,66],"toolName":"fixture",
        "content":[],"isError":false,"timestamp":1}});
    let mut ts = oracle::TsOracle::spawn("storage-tool-output-oracle.mts", "packages/coding-agent/src/core");
    let expected = ts.request(&json!({"id":1,"op":"truncate","entry":value}));
    assert_eq!(expected["output"]["ok"], true);
    assert_eq!(expected["output"]["entry"]["message"]["toolCallId"], json!([65, 66]));
    let entry = SessionEntry::Unknown(UnknownSessionEntry(JsValue::from(&value).as_object().unwrap().clone()));
    let error = truncate_tool_result_for_persistence(&entry).unwrap_err();
    assert_eq!(
        error.message,
        "Non-string Buffer-like tool identity is not supported at the persistence fallback"
    );
}

#[test]
fn null_record_serializer_and_migration_throw_before_writing() {
    use pi_coding_agent::core::session_manager::parse_session_entries;
    use pi_coding_agent::core::session_tool_output::serialize_session_entry_for_persistence;
    // Frozen session-tool-output.ts:217-219,355-357 access entry.type directly.
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("null-record.jsonl");
    let original = "{\"type\":\"session\",\"id\":\"fixture\"}\nnull\n";
    std::fs::write(&path, original).unwrap();
    let mut ts = oracle::TsOracle::spawn("storage-tool-output-oracle.mts", "packages/coding-agent/src/core");
    let expected = ts.request(&json!({"id":1,"op":"serialize","entry":null}));
    assert_eq!(expected["output"]["ok"], false);
    let actual = match serialize_session_entry_for_persistence(&parse_session_entries("null").remove(0)) {
        Ok(line) => json!({"ok":true,"line":line}),
        Err(error) => json!({"ok":false,"error":error.value().to_serde().unwrap()}),
    };
    let source_report = ts.request(&json!({"id":2,"op":"migrate","dir":tmp.path()}));
    assert_eq!(source_report["output"]["skippedErrorFiles"], 1);
    let report =
        migrate_tool_result_session_files(&tmp.path().to_str().unwrap().into(), || Ok(1792584000000.0)).unwrap();
    let expected_pair = json!([expected["output"], source_report["output"]]);
    let actual_pair = json!([actual, report_value(report)]);
    assert_eq!(actual_pair, expected_pair);
    assert_eq!(std::fs::read_to_string(path).unwrap(), original);
}

const ENTRY_LIMIT: usize = 1024 * 1024;
const TRUNCATION_MARKER: &str = "\n[tool output truncated at 1 MiB]";

fn base_tool_entry() -> Value {
    json!({"type":"message","id":"raw","parentId":null,"timestamp":"fixture",
        "extra":{"2":2,"1":1},"message":{"role":"toolResult","toolCallId":"fixture","toolName":"fixture",
        "content":[{"type":"text","text":"small"}],"isError":false,"timestamp":1}})
}

fn compare_frozen_wire(ts: &mut oracle::TsOracle, name: &str, value: &Value) -> (String, bool) {
    use pi_coding_agent::core::session_manager::{SessionEntry, UnknownSessionEntry};
    use pi_coding_agent::core::session_tool_output::truncate_tool_result_for_persistence;
    use pi_js_compat::js_json::JsValue;
    let entry = SessionEntry::Unknown(UnknownSessionEntry(JsValue::from(value).into_object().unwrap()));
    let expected = ts.request(&json!({"id":1,"op":"truncateWire","entry":value}));
    assert_eq!(expected["output"]["ok"], true, "{name}: {expected}");
    let (native, changed) = truncate_tool_result_for_persistence(&entry).unwrap();
    let wire = serde_json::to_string(&native).unwrap();
    assert_eq!(changed, expected["output"]["changed"], "{name}");
    assert_eq!(wire, expected["output"]["wire"].as_str().unwrap(), "{name}");
    (wire, changed)
}

#[test]
fn truncation_candidates_match_frozen_wire_and_changed_detection() {
    let base = base_tool_entry();
    let mut fixtures = vec![("small", base.clone())];
    for (name, content) in [
        (
            "multiblock-cap",
            json!([{"type":"text","text":"漢😀".repeat(200000),"extra":"keep"},{"type":"text","text":"tail"},{"type":"image","data":"small"}]),
        ),
        ("json-byte-cap", json!([{"type":"text","text":"\"\n\\".repeat(200000)}])),
        (
            "nontext-serialized-cap",
            json!([{"type":"image","data":"x".repeat(1_100_000)}]),
        ),
        (
            "nontext-and-text",
            json!([{"type":"other","data":"x".repeat(1_100_000)},{"type":"text","text":"retained text"}]),
        ),
    ] {
        let mut value = base.clone();
        value["message"]["content"] = content;
        fixtures.push((name, value));
    }
    let mut details = base.clone();
    details["message"]["details"] = json!("x".repeat(1_100_000));
    fixtures.push(("drop-details", details));
    let mut details_before_text = base.clone();
    details_before_text["message"]["details"] = json!({"diff":"d".repeat(1_040_000)});
    details_before_text["message"]["content"] = json!([{"type":"text","text":"x".repeat(10_000)}]);
    fixtures.push(("drop-details-before-truncating-text", details_before_text));
    let mut minimal = base.clone();
    minimal["oversizedEnvelope"] = json!("x".repeat(1_100_000));
    minimal["message"]["toolCallId"] = json!("😀".repeat(100));
    minimal["message"]["toolName"] = json!("漢".repeat(100));
    fixtures.push(("minimal", minimal));
    let mut ts = oracle::TsOracle::spawn("storage-tool-output-oracle.mts", "packages/coding-agent/src/core");
    for (name, value) in fixtures {
        compare_frozen_wire(&mut ts, name, &value);
    }

    let sized_entry = |target_bytes, with_null_details| {
        let mut value = base.clone();
        if with_null_details {
            value["message"]["details"] = Value::Null;
        }
        value["message"]["content"][0]["text"] = json!("");
        let envelope_bytes = serde_json::to_vec(&value).unwrap().len();
        value["message"]["content"][0]["text"] = json!("x".repeat(target_bytes - envelope_bytes));
        assert_eq!(serde_json::to_vec(&value).unwrap().len(), target_bytes);
        value
    };

    let exact = sized_entry(ENTRY_LIMIT, true);
    let (wire, changed) = compare_frozen_wire(&mut ts, "exact-entry-limit", &exact);
    assert!(!changed, "an entry at the limit must stay unchanged");
    let persisted: Value = serde_json::from_str(&wire).unwrap();
    assert!(
        persisted == exact,
        "an entry at the limit must retain null details and all text"
    );

    let over_with_details = sized_entry(ENTRY_LIMIT + 1, true);
    let (wire, changed) = compare_frozen_wire(&mut ts, "one-byte-over-with-null-details", &over_with_details);
    assert!(changed, "an entry one byte over must drop null details");
    let persisted: Value = serde_json::from_str(&wire).unwrap();
    assert!(persisted["message"].get("details").is_none());
    assert!(
        persisted["message"]["content"] == over_with_details["message"]["content"],
        "dropping null details must retain all text"
    );

    let over_without_details = sized_entry(ENTRY_LIMIT + 1, false);
    let (wire, changed) = compare_frozen_wire(&mut ts, "one-byte-over-without-details", &over_without_details);
    assert!(changed, "an entry one byte over without details must truncate text");
    assert_eq!(wire.len(), ENTRY_LIMIT);
    let persisted: Value = serde_json::from_str(&wire).unwrap();
    let text = persisted["message"]["content"][0]["text"].as_str().unwrap();
    assert!(text.ends_with(TRUNCATION_MARKER));
}

#[test]
fn entry_only_limit_preserves_interleaved_nontext_blocks() {
    let mut ts = oracle::TsOracle::spawn("storage-tool-output-oracle.mts", "packages/coding-agent/src/core");
    let mut entry_only = base_tool_entry();
    let first_text = "short 漢\n\"quoted\"";
    let long_chunk = "😀\\path\n";
    let long_text = long_chunk.repeat(1024);
    let nontext = [
        json!({"type":"image","data":"first"}),
        json!({"type":"other","data":"middle"}),
        json!({"type":"image","data":"last"}),
    ];
    let content = json!([
        nontext[0], {"type":"text","text":first_text}, nontext[1],
        {"type":"text","text":long_text}, nontext[2]
    ]);
    assert!(serde_json::to_vec(&content).unwrap().len() < ENTRY_LIMIT);
    entry_only["message"]["content"] = content;
    entry_only["oversizedEnvelope"] = json!("x".repeat(ENTRY_LIMIT - 4096));
    assert!(serde_json::to_vec(&entry_only).unwrap().len() > ENTRY_LIMIT);

    let (wire, changed) = compare_frozen_wire(&mut ts, "entry-only-interleaved-content", &entry_only);
    assert!(changed);
    assert!(wire.len() <= ENTRY_LIMIT);
    let persisted: Value = serde_json::from_str(&wire).unwrap();
    let blocks = persisted["message"]["content"].as_array().unwrap();
    let (text_block, retained_nontext) = blocks.split_last().unwrap();
    assert_eq!(retained_nontext, &nontext);
    assert_eq!(text_block["type"], "text");
    let text = text_block["text"].as_str().unwrap();
    let prefix = text.strip_suffix(TRUNCATION_MARKER).unwrap();
    let joined = format!("{first_text}\n{long_text}");
    assert!(prefix.starts_with(&format!("{first_text}\n{long_chunk}")));
    assert!(joined.starts_with(prefix) && prefix.len() < joined.len());
}

#[test]
fn throwing_clock_and_invalid_date_are_caught_for_each_migration_file() {
    use pi_js_compat::callback_error::CallbackError;
    use pi_js_compat::node_error::{NativeErrorClass, NativeNodeError};
    let tmp = tempfile::tempdir().unwrap();
    let mut ts = oracle::TsOracle::spawn("storage-tool-output-oracle.mts", "packages/coding-agent/src/core");
    let created = ts.request(&json!({"id":1,"op":"create","dir":tmp.path(),"text":"x".repeat(1_100_000)}));
    let path = created["output"]["path"].as_str().unwrap();
    std::fs::copy(path, tmp.path().join("second.jsonl")).unwrap();
    let original = std::fs::read(path).unwrap();
    for case in ["error", "null", "invalid-date"] {
        let mut request = json!({"id":2,"op":"migrate","dir":tmp.path()});
        match case {
            "error" => request["throwError"] = json!(true),
            "null" => request["throwValue"] = Value::Null,
            _ => request["invalidDate"] = json!(true),
        }
        let expected = ts.request(&request);
        assert_eq!(expected["output"]["skippedErrorFiles"], 2);
        let actual = migrate_tool_result_session_files(&tmp.path().to_str().unwrap().into(), || match case {
            "error" => Err(CallbackError::from(NativeNodeError::from_constructor(
                NativeErrorClass::TypeError,
                "clock callback failed",
            ))),
            "null" => Err(CallbackError::from_rejection(pi_js_compat::abort::AbortReason::Value(
                pi_js_compat::js_json::JsValue::Null,
            ))),
            _ => Ok(f64::NAN),
        })
        .unwrap();
        assert_eq!(report_value(actual), expected["output"], "{case}");
        assert_eq!(std::fs::read(path).unwrap(), original);
    }
}

#[test]
fn migration_reports_follow_frozen_directory_entry_order() {
    // Frozen session-tool-output.ts:215-238 iterates readdirSync entries in returned order.
    let tmp = tempfile::tempdir().unwrap();
    for name in ["z.jsonl", "é.jsonl", "a.jsonl", "漢.jsonl"] {
        std::fs::write(tmp.path().join(name), b"{malformed").unwrap();
    }
    let mut ts = oracle::TsOracle::spawn("storage-tool-output-oracle.mts", "packages/coding-agent/src/core");
    let expected = ts.request(&json!({"id":1,"op":"migrate","dir":tmp.path()}));
    assert_eq!(expected["ok"], true);
    let actual =
        migrate_tool_result_session_files(&tmp.path().to_str().unwrap().into(), || Ok(1792584000000.0)).unwrap();
    assert_eq!(report_value(actual), expected["output"]);
    assert_eq!(expected["output"]["skippedMalformedFiles"], 4);
}

#[test]
fn migration_detects_changes_between_negative_epoch_timestamps() {
    // Frozen session-tool-output.ts:322-326 compares Node mtimeMs, including negative values.
    let tmp = tempfile::tempdir().unwrap();
    let mut ts = oracle::TsOracle::spawn("storage-tool-output-oracle.mts", "packages/coding-agent/src/core");
    let created = ts.request(&json!({"id":1,"op":"create","dir":tmp.path(),"text":"x".repeat(1_100_000)}));
    assert_eq!(created["ok"], true);
    let path = created["output"]["path"].as_str().unwrap();
    let original = std::fs::read(path).unwrap();
    let file = std::fs::File::options().write(true).open(path).unwrap();
    file.set_modified(SystemTime::UNIX_EPOCH - Duration::from_secs(2))
        .unwrap();
    let expected = ts.request(&json!({"id":2,"op":"migrate","dir":tmp.path(),"path":path,"advanceMtime":-1}));
    assert_eq!(expected["output"]["skippedErrorFiles"], 1);
    assert_eq!(expected["output"]["changedFiles"], 0);
    assert_eq!(std::fs::read(path).unwrap(), original);
    file.set_modified(SystemTime::UNIX_EPOCH - Duration::from_secs(2))
        .unwrap();
    let actual = migrate_tool_result_session_files(&tmp.path().to_str().unwrap().into(), || {
        file.set_modified(SystemTime::UNIX_EPOCH - Duration::from_secs(1))
            .unwrap();
        Ok(1792584000000.0)
    })
    .unwrap();
    assert_eq!(report_value(actual), expected["output"]);
    assert_eq!(std::fs::read(path).unwrap(), original);
}
