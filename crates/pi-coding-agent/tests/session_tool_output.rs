use pi_js_compat::js_json as json;
use pi_js_compat::js_json::{self, JsString, JsValue, encode_node_utf8};
use std::fs;
use std::path::{Path, PathBuf};

use pi_agent_core::agent::AgentMessage;
use pi_ai::types::{
    AssistantContent, AssistantMessage, AssistantRole, StopReason, TextContent, TextOrImageContent, ToolResultMessage,
    ToolResultRole, Usage,
};
use pi_coding_agent::core::session_manager::{KnownSessionEntry, SessionEntry, SessionManager, SessionMessageEntry};
use pi_coding_agent::core::session_tool_output::{
    MAX_PERSISTED_TOOL_RESULT_CONTENT_BYTES, TOOL_RESULT_TRUNCATION_MARKER, migrate_tool_result_session_files,
    truncate_tool_result_for_persistence,
};

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "pi-rust-{name}-{}",
        pi_ai::utils::random_uuid::random_uuid().unwrap()
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn tool_result(text: &str) -> AgentMessage {
    AgentMessage::ToolResult(ToolResultMessage {
        role: ToolResultRole::Tag,
        tool_call_id: "call-1".to_owned(),
        tool_name: "bash".to_owned(),
        content: vec![TextOrImageContent::Text(TextContent::new(text))],
        details: None,
        is_error: false,
        timestamp: 1.0,
    })
}

fn tool_result_entry(text: &str) -> SessionEntry {
    SessionEntry::Known(KnownSessionEntry::Message(SessionMessageEntry {
        mailbox_store_refs: None,
        id: "tool-1".to_owned().into(),
        parent_id: None,
        timestamp: "2025-01-01T00:00:00.000Z".to_owned().into(),
        message: Box::new(tool_result(text)),
    }))
}

fn text_from_tool_result(entry: &SessionEntry) -> JsString {
    let message = entry.as_message().unwrap();
    match message.message.as_ref() {
        AgentMessage::ToolResult(result) => match &result.content[0] {
            TextOrImageContent::Text(text) => text.text.clone(),
            TextOrImageContent::Image(_) => panic!("expected text tool result"),
        },
        other => panic!("expected tool result, got {other:?}"),
    }
}

fn assistant_message(text: &str) -> AgentMessage {
    AgentMessage::Assistant(Box::new(AssistantMessage {
        role: AssistantRole::Tag,
        content: vec![AssistantContent::Text(TextContent::new(text))],
        api: "anthropic-messages".to_owned(),
        provider: "anthropic".to_owned(),
        model: "test".to_owned(),
        response_model: None,
        response_id: None,
        upstream_provider: None,
        request_prefix_hash: None,
        request_hashes: None,
        image_generation_result: None,
        diagnostics: None,
        usage: Usage::default(),
        stop_reason: StopReason::Stop,
        error_message: None,
        retry_after_ms: None,
        timestamp: 1.0,
    }))
}

fn write_session(path: &Path, message: AgentMessage) {
    let assistant =
        pi_coding_agent::core::session_manager::SessionEntry::Known(KnownSessionEntry::Message(SessionMessageEntry {
            mailbox_store_refs: None,
            id: "assistant-1".to_owned().into(),
            parent_id: None,
            timestamp: "2025-01-01T00:00:00.000Z".to_owned().into(),
            message: Box::new(assistant_message("assistant")),
        }));
    let tool =
        pi_coding_agent::core::session_manager::SessionEntry::Known(KnownSessionEntry::Message(SessionMessageEntry {
            mailbox_store_refs: None,
            id: "tool-1".to_owned().into(),
            parent_id: Some("assistant-1".to_owned().into()),
            timestamp: "2025-01-01T00:00:00.000Z".to_owned().into(),
            message: Box::new(message),
        }));
    let header = pi_coding_agent::core::session_manager::SessionHeader::new(
        "session-1".into(),
        "2025-01-01T00:00:00.000Z".into(),
        Some("/tmp".into()),
        None,
    );
    let lines = [
        pi_coding_agent::core::session_manager::FileEntry::Header(header),
        pi_coding_agent::core::session_manager::FileEntry::Entry(assistant),
        pi_coding_agent::core::session_manager::FileEntry::Entry(tool),
    ]
    .iter()
    .map(|entry| serde_json::to_string(entry).unwrap())
    .collect::<Vec<_>>()
    .join("\n");
    fs::write(path, format!("{lines}\n")).unwrap();
}

#[test]
fn caps_single_line_tool_result_on_disk_without_changing_the_runtime_entry() {
    let dir = temp_dir("tool-output-cap");
    let mut session = SessionManager::create(
        &JsString::from(&dir.to_str().expect("utf-8 test path").to_owned()),
        Some(&JsString::from(&dir.to_str().expect("utf-8 test path").to_owned())),
        None,
    )
    .unwrap();
    let original = "x".repeat(MAX_PERSISTED_TOOL_RESULT_CONTENT_BYTES + 100);
    session.append_message(assistant_message("assistant")).unwrap();
    let entry_id = session.append_message(tool_result(&original)).unwrap();
    let file = session.get_session_file().unwrap().to_owned();
    let content = fs::read_to_string(encode_node_utf8(&file)).unwrap();
    let lines: Vec<&str> = content.lines().collect();
    let persisted_index = lines
        .iter()
        .position(|line| {
            js_json::parse_lossless(*line).ok().is_some_and(|entry| {
                entry["type"] == json!("message") && entry["message"]["role"] == json!("toolResult")
            })
        })
        .unwrap();
    let persisted: JsValue = js_json::parse_lossless(lines[persisted_index]).unwrap();
    let persisted_text = persisted["message"]["content"][0]["text"].as_string().unwrap();
    assert!(encode_node_utf8(persisted_text).len() <= MAX_PERSISTED_TOOL_RESULT_CONTENT_BYTES);
    assert!(lines[persisted_index].len() <= MAX_PERSISTED_TOOL_RESULT_CONTENT_BYTES);
    assert!(persisted_text.contains(TOOL_RESULT_TRUNCATION_MARKER));

    let runtime = session.get_entry(&entry_id).unwrap();
    assert_eq!(text_from_tool_result(runtime), original);
}

#[test]
fn drops_large_details_before_truncating_text_that_fits_after_resume() {
    let dir = temp_dir("tool-output-details");
    let dir = JsString::from(dir.to_str().expect("utf-8 test path"));
    let original = "x".repeat(10_000);
    let mut message = tool_result(&original);
    let AgentMessage::ToolResult(result) = &mut message else {
        unreachable!()
    };
    result.details = Some(js_json::parse_lossless(format!(r#"{{"diff":"{}"}}"#, "d".repeat(1_040_000))).unwrap());

    let mut session = SessionManager::create(&dir, Some(&dir), None).unwrap();
    session.append_message(assistant_message("assistant")).unwrap();
    let entry_id = session.append_message(message).unwrap();
    let file = session.get_session_file().unwrap().to_owned();
    let lines = fs::read_to_string(encode_node_utf8(&file)).unwrap();
    let persisted = lines
        .lines()
        .filter_map(|line| js_json::parse_lossless(line).ok())
        .find(|entry| entry["type"] == json!("message") && entry["message"]["role"] == json!("toolResult"))
        .unwrap();
    assert_eq!(persisted["message"]["content"][0]["text"], json!(original));
    assert!(persisted["message"].get("details").is_none());

    let runtime = session.get_entry(&entry_id).unwrap();
    assert_eq!(text_from_tool_result(runtime), original);
    let runtime_message = runtime.as_message().unwrap();
    let AgentMessage::ToolResult(runtime_message) = runtime_message.message.as_ref() else {
        unreachable!()
    };
    assert!(runtime_message.details.is_some());

    let reopened = SessionManager::open(&file, Some(&dir), Some(&dir)).unwrap();
    let reloaded = reopened
        .get_entries()
        .into_iter()
        .find(|entry| {
            entry
                .as_message()
                .is_some_and(|message| matches!(message.message.as_ref(), AgentMessage::ToolResult(_)))
        })
        .unwrap();
    assert_eq!(text_from_tool_result(&reloaded), original);
}

#[test]
fn persisted_details_use_javascript_key_order_and_numbers() {
    let mut message = tool_result("ok");
    let AgentMessage::ToolResult(result) = &mut message else {
        unreachable!()
    };
    result.details = Some(js_json::parse_lossless(r#"{"2":2.0,"1":1.0,"x":3.0}"#).unwrap());
    let entry = SessionEntry::Known(KnownSessionEntry::Message(SessionMessageEntry {
        mailbox_store_refs: None,
        id: "tool-1".into(),
        parent_id: None,
        timestamp: "2025-01-01T00:00:00.000Z".into(),
        message: Box::new(message),
    }));
    let line = pi_coding_agent::core::session_tool_output::serialize_session_entry(&entry).unwrap();
    assert!(line.contains(r#""details":{"1":1,"2":2,"x":3}"#), "{line}");
}

#[test]
fn truncates_multibyte_utf8_at_a_valid_boundary() {
    let entry = tool_result_entry(&"😀漢字".repeat(MAX_PERSISTED_TOOL_RESULT_CONTENT_BYTES));
    let (persisted, changed) = truncate_tool_result_for_persistence(&entry).unwrap();
    assert!(changed);
    let text = text_from_tool_result(&persisted);
    assert!(encode_node_utf8(&text).len() <= MAX_PERSISTED_TOOL_RESULT_CONTENT_BYTES);
    assert!(text.contains(TOOL_RESULT_TRUNCATION_MARKER));
    assert!(!text.contains('\u{fffd}'));
}

#[test]
fn does_not_emit_replacement_character_at_multibyte_boundary() {
    let entry = tool_result_entry(&"😀".repeat(MAX_PERSISTED_TOOL_RESULT_CONTENT_BYTES));
    let (persisted, _) = truncate_tool_result_for_persistence(&entry).unwrap();
    let text = text_from_tool_result(&persisted);
    assert!(!text.contains('\u{fffd}'));
}

#[test]
fn persisted_tool_identities_keep_raw_units_only_when_the_full_value_fits() {
    use pi_coding_agent::core::session_manager::UnknownSessionEntry;
    use pi_coding_agent::core::session_tool_output::serialize_session_entry;

    // The envelope forces the minimal-message branch, where both identities have a 128-byte cap.
    let long_id = format!(r"\ud800{}😀", "a".repeat(124));
    let raw = format!(
        r#"{{"type":"message","padding":"{}","message":{{"role":"toolResult","toolCallId":"{long_id}","toolName":"\udfff","content":[]}}}}"#,
        "p".repeat(MAX_PERSISTED_TOOL_RESULT_CONTENT_BYTES)
    );
    let object = js_json::parse_lossless(raw).unwrap().into_object().unwrap();
    let entry = SessionEntry::Unknown(UnknownSessionEntry(object));
    let saved = js_json::parse_lossless(serialize_session_entry(&entry).unwrap()).unwrap();
    assert_eq!(saved["message"]["toolName"].as_string().unwrap().units(), &[0xdfff]);
    assert_eq!(
        saved["message"]["toolCallId"].as_string().unwrap(),
        &JsString::from(format!("�{}", "a".repeat(124)))
    );
}

#[test]
fn returns_unchanged_small_tool_results() {
    let entry = tool_result_entry("small output");
    let (persisted, changed) = truncate_tool_result_for_persistence(&entry).unwrap();
    assert!(!changed);
    assert_eq!(persisted, entry);
}

#[test]
fn migrates_oversized_sessions_atomically_and_idempotently() {
    let agent_dir = temp_dir("tool-output-migration");
    let session_dir = agent_dir.join("sessions").join("project");
    let session_path = session_dir.join("session.jsonl");
    fs::create_dir_all(&session_dir).unwrap();
    write_session(
        &session_path,
        tool_result(&"y".repeat(MAX_PERSISTED_TOOL_RESULT_CONTENT_BYTES + 1)),
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&session_path, fs::Permissions::from_mode(0o600)).unwrap();
    }
    let malformed_path = agent_dir.join("broken.jsonl");
    fs::write(&malformed_path, "not json\n").unwrap();
    let non_session_path = agent_dir.join("other.jsonl");
    fs::write(&non_session_path, "{\"type\":\"event\"}\n").unwrap();

    let original = fs::read(&session_path).unwrap();
    let first = migrate_tool_result_session_files(&agent_dir.to_str().expect("utf-8 test path").into(), || {
        Ok(1_700_000_000_000.0)
    })
    .unwrap();
    assert_eq!(first.changed_files, 1);
    assert_eq!(first.truncated_messages, 1);
    assert_eq!(first.skipped_malformed_files, 1);
    assert_eq!(first.skipped_non_session_files, 1);
    let backups: Vec<String> = fs::read_dir(&session_dir)
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name().to_str().expect("utf-8 test path").to_owned())
        .filter(|name| name.contains(".tool-output-backup-"))
        .collect();
    assert_eq!(backups.len(), 1);
    assert_eq!(fs::read(encode_node_utf8(&first.backup_paths[0])).unwrap(), original);

    let content = fs::read_to_string(&session_path).unwrap();
    let migrated: JsValue = js_json::parse_lossless(content.lines().nth(2).unwrap()).unwrap();
    let migrated_text = migrated["message"]["content"][0]["text"].as_string().unwrap();
    assert!(encode_node_utf8(migrated_text).len() <= MAX_PERSISTED_TOOL_RESULT_CONTENT_BYTES);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(fs::metadata(&session_path).unwrap().permissions().mode() & 0o777, 0o600);
    }

    let second = migrate_tool_result_session_files(&agent_dir.to_str().expect("utf-8 test path").into(), || {
        Ok(1_700_000_000_000.0)
    })
    .unwrap();
    assert_eq!(second.changed_files, 0);
    assert_eq!(second.truncated_messages, 0);
    let backups_after: Vec<String> = fs::read_dir(&session_dir)
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name().to_str().expect("utf-8 test path").to_owned())
        .filter(|name| name.contains(".tool-output-backup-"))
        .collect();
    assert_eq!(backups_after.len(), 1);
    assert!(session_path.exists());
}

#[test]
fn skips_a_session_that_changes_during_migration() {
    let agent_dir = temp_dir("tool-output-changed");
    let session_dir = agent_dir.join("sessions").join("project");
    let session_path = session_dir.join("session.jsonl");
    fs::create_dir_all(&session_dir).unwrap();
    write_session(
        &session_path,
        tool_result(&"z".repeat(MAX_PERSISTED_TOOL_RESULT_CONTENT_BYTES + 1)),
    );

    let report = migrate_tool_result_session_files(&agent_dir.to_str().expect("utf-8 test path").into(), || {
        let mut content = fs::read_to_string(&session_path).unwrap();
        content.push('\n');
        fs::write(&session_path, content).unwrap();
        Ok(1_700_000_000_000.0)
    })
    .unwrap();

    assert_eq!(report.changed_files, 0);
    assert_eq!(report.skipped_error_files, 1);
    assert!(
        report.errors[0]
            .to_utf8()
            .unwrap()
            .contains("session changed while scanning")
    );
}

#[test]
fn migration_detects_negative_epoch_timestamp_change() {
    use std::time::{Duration, SystemTime};
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("session.jsonl");
    write_session(&path, tool_result(&"x".repeat(1_100_000)));
    let original = fs::read(&path).unwrap();
    let file = fs::File::options().write(true).open(&path).unwrap();
    file.set_modified(SystemTime::UNIX_EPOCH - Duration::from_secs(2))
        .unwrap();
    let report = migrate_tool_result_session_files(&temp.path().to_str().unwrap().into(), || {
        file.set_modified(SystemTime::UNIX_EPOCH - Duration::from_secs(1))
            .unwrap();
        Ok(1792584000000.0)
    })
    .unwrap();
    assert_eq!(report.changed_files, 0);
    assert_eq!(report.skipped_error_files, 1);
    assert_eq!(
        report.errors,
        vec![JsString::from(format!(
            "{}: session changed while scanning; rerun after it is idle",
            path.display()
        ))]
    );
    assert!(report.backup_paths.is_empty());
    assert_eq!(fs::read(&path).unwrap(), original);
}

#[test]
fn migration_reports_clock_failures_per_file_in_order() {
    use pi_js_compat::abort::AbortReason;
    use pi_js_compat::callback_error::CallbackError;
    use pi_js_compat::node_error::{NativeErrorClass, NativeNodeError};
    let temp = tempfile::tempdir().unwrap();
    let names = ["a.jsonl", "z.jsonl"];
    for name in names.into_iter().rev() {
        write_session(&temp.path().join(name), tool_result(&"x".repeat(1_100_000)));
    }
    let original = fs::read(temp.path().join(names[0])).unwrap();
    for (case, message) in [(0, "clock callback failed"), (1, "null"), (2, "Invalid time value")] {
        let report = migrate_tool_result_session_files(&temp.path().to_str().unwrap().into(), || match case {
            0 => Err(CallbackError::from(NativeNodeError::from_constructor(
                NativeErrorClass::TypeError,
                "clock callback failed",
            ))),
            1 => Err(CallbackError::from_rejection(AbortReason::Value(JsValue::Null))),
            _ => Ok(f64::NAN),
        })
        .unwrap();
        assert_eq!(
            (report.scanned_files, report.changed_files, report.skipped_error_files),
            (2, 0, 2)
        );
        let errors = names.map(|name| JsString::from(format!("{}: {message}", temp.path().join(name).display())));
        assert_eq!(report.errors, errors);
        assert!(report.backup_paths.is_empty());
        for name in names {
            assert_eq!(fs::read(temp.path().join(name)).unwrap(), original);
        }
    }
}

#[test]
fn migration_propagates_unstringifiable_clock_rejection() {
    use pi_js_compat::abort::AbortReason;
    use pi_js_compat::callback_error::CallbackError;
    use pi_js_compat::node_error::NativeErrorClass;
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("session.jsonl");
    write_session(&path, tool_result(&"x".repeat(1_100_000)));
    let original = fs::read(&path).unwrap();
    let error = migrate_tool_result_session_files(&temp.path().to_str().unwrap().into(), || {
        Err(CallbackError::from_rejection(AbortReason::Value(
            json!({"toString":null,"valueOf":null}),
        )))
    })
    .unwrap_err();
    let AbortReason::Error(error) = error.thrown_value() else {
        panic!("expected Error")
    };
    assert_eq!(error.constructor_class(), NativeErrorClass::TypeError);
    assert_eq!(error.message, "Cannot convert object to primitive value");
    assert_eq!(fs::read(&path).unwrap(), original);
    assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 1);
}

#[test]
fn migration_reports_malformed_and_raw_entry_errors_in_order() {
    let temp = tempfile::tempdir().unwrap();
    let malformed = temp.path().join("a.jsonl");
    let invalid = temp.path().join("z.jsonl");
    let original = "{\"type\":\"session\",\"id\":\"fixture\"}\nnull\n";
    fs::write(&invalid, original).unwrap();
    fs::write(&malformed, "not json\n").unwrap();
    let report =
        migrate_tool_result_session_files(&temp.path().to_str().unwrap().into(), || Ok(1792584000000.0)).unwrap();
    assert_eq!(
        (
            report.scanned_files,
            report.changed_files,
            report.skipped_malformed_files,
            report.skipped_error_files
        ),
        (2, 0, 1, 1)
    );
    assert_eq!(
        report.errors,
        vec![
            JsString::from(format!("{}: malformed JSONL", malformed.display())),
            JsString::from(format!(
                "{}: Cannot read properties of null (reading 'type')",
                invalid.display()
            ))
        ]
    );
    assert_eq!(fs::read_to_string(&invalid).unwrap(), original);
    assert_eq!(fs::read_to_string(&malformed).unwrap(), "not json\n");
    assert!(report.backup_paths.is_empty());
}

#[test]
fn raw_tool_output_rejects_null_messages_and_invalid_identities() {
    use pi_coding_agent::core::session_manager::{UnknownSessionEntry, parse_session_entries};
    use pi_coding_agent::core::session_tool_output::serialize_session_entry_for_persistence;
    use pi_js_compat::node_error::NativeErrorClass;
    for (value, expected) in [
        (json!({"type":"message"}), "undefined"),
        (json!({"type":"message","message":null}), "null"),
    ] {
        let entry = SessionEntry::Unknown(UnknownSessionEntry(value.into_object().unwrap()));
        let error = truncate_tool_result_for_persistence(&entry).unwrap_err();
        assert_eq!(error.constructor_class(), NativeErrorClass::TypeError);
        assert_eq!(
            error.message,
            format!("Cannot read properties of {expected} (reading 'role')")
        );
    }
    let error = serialize_session_entry_for_persistence(&parse_session_entries("null").remove(0)).unwrap_err();
    assert_eq!(error.constructor_class(), NativeErrorClass::TypeError);
    assert_eq!(error.message, "Cannot read properties of null (reading 'type')");
    let original = json!({"type":"message","oversizedEnvelope":"x".repeat(1_100_000),"message":{"role":"toolResult","toolCallId":"fixture","toolName":"fixture","content":[]}});
    for key in ["toolCallId", "toolName"] {
        for (value, expected) in [
            (None, "undefined"),
            (Some(JsValue::Null), "null"),
            (Some(json!(true)), "type boolean (true)"),
            (Some(json!(7)), "type number (7)"),
        ] {
            let mut entry = original.clone();
            let message = entry
                .as_object_mut()
                .unwrap()
                .get_mut("message")
                .unwrap()
                .as_object_mut()
                .unwrap();
            if let Some(value) = value {
                message.insert(key.into(), value);
            } else {
                message.shift_remove(key);
            }
            let error = truncate_tool_result_for_persistence(&SessionEntry::Unknown(UnknownSessionEntry(
                entry.into_object().unwrap(),
            )))
            .unwrap_err();
            assert_eq!(error.constructor_class(), NativeErrorClass::TypeError);
            assert_eq!(error.value()["code"], json!("ERR_INVALID_ARG_TYPE"));
            assert_eq!(
                error.message,
                format!(
                    "The first argument must be of type string or an instance of Buffer, ArrayBuffer, or Array or an Array-like Object. Received {expected}"
                )
            );
        }
    }
}
