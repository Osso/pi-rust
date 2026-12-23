use pi_js_compat::js_json::JsString;
use pi_js_compat::js_json::JsValue;
use pi_js_compat::js_json::encode_node_utf8;
use pi_js_compat::node_fs::exists_sync;
use std::fs;
use std::path::{Path, PathBuf};

use pi_agent_core::agent::AgentMessage;
use pi_ai::types::{
    AssistantContent, AssistantMessage, AssistantRole, StopReason, TextContent, TextOrImageContent, ToolResultMessage,
    ToolResultRole, Usage, UserContent, UserMessage, UserRole,
};
use pi_coding_agent::core::session_control_db::{
    WritableSessionMetadata, read_session_goal, read_session_metadata, read_session_name_state, write_session_metadata,
    write_session_name,
};
use pi_coding_agent::core::session_manager::{
    CURRENT_SESSION_VERSION, CustomEntry, FileEntry, ForkEntrySelection, KnownSessionEntry, LeafSelection,
    NewSessionOptions, SessionEntry, SessionManager, SessionMessageEntry, SessionTreeNode,
    SetMetadataControlDbPathOptions, assert_valid_session_id, build_context_entries, build_session_context,
    find_most_recent_session, get_default_session_dir, get_default_session_dir_path, load_entries_from_file,
    migrate_session_entries, parse_session_entries, read_session_header,
};

fn user_message(text: &str, timestamp: i64) -> AgentMessage {
    AgentMessage::User(UserMessage {
        role: UserRole::Tag,
        content: UserContent::Text(JsString::from(text.to_owned())),
        input_source: None,
        provider_native: None,
        timestamp: timestamp as f64,
    })
}

fn assistant_message(text: &str, timestamp: i64) -> AgentMessage {
    AgentMessage::Assistant(Box::new(AssistantMessage {
        role: AssistantRole::Tag,
        content: vec![AssistantContent::Text(TextContent::new(text))],
        api: "anthropic-messages".to_owned(),
        provider: "anthropic".to_owned(),
        model: "claude-test".to_owned(),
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
        timestamp: timestamp as f64,
    }))
}

fn tool_result_message(tool_call_id: &str, text: &str) -> AgentMessage {
    AgentMessage::ToolResult(ToolResultMessage {
        role: ToolResultRole::Tag,
        tool_call_id: tool_call_id.to_owned(),
        tool_name: "pyrun_eval".to_owned(),
        content: vec![TextOrImageContent::Text(TextContent::new(text))],
        details: None,
        is_error: false,
        timestamp: 1.0,
    })
}

fn message_entry(id: &str, parent_id: Option<&str>, message: AgentMessage) -> SessionEntry {
    SessionEntry::Known(KnownSessionEntry::Message(SessionMessageEntry {
        mailbox_store_refs: None,
        id: JsString::from(id.to_owned()),
        parent_id: parent_id.map(str::to_owned).map(JsString::from),
        timestamp: JsString::from("2025-01-01T00:00:00Z"),
        message: Box::new(message),
    }))
}

fn user_entry(id: &str, parent_id: Option<&str>, text: &str) -> SessionEntry {
    message_entry(id, parent_id, user_message(text, 1))
}

fn assistant_entry(id: &str, parent_id: Option<&str>, text: &str) -> SessionEntry {
    message_entry(id, parent_id, assistant_message(text, 1))
}

fn compaction_entry(id: &str, parent_id: Option<&str>, summary: &str, first_kept: &str) -> SessionEntry {
    SessionEntry::Known(KnownSessionEntry::Compaction(
        pi_coding_agent::core::session_manager::CompactionEntry {
            id: JsString::from(id.to_owned()),
            parent_id: parent_id.map(str::to_owned).map(JsString::from),
            timestamp: JsString::from("2025-01-01T00:00:00Z"),
            summary: JsString::from(summary.to_owned()),
            first_kept_entry_id: JsString::from(first_kept.to_owned()),
            tokens_before: 1000.0,
            extra: Default::default(),
            duration_ms: None,
            details: None,
            provider_native: None,
            from_hook: None,
            first_kept_entry_index: None,
        },
    ))
}

fn ids(entries: &[SessionEntry]) -> Vec<JsString> {
    entries
        .iter()
        .map(|entry| entry.id().cloned().unwrap_or_default())
        .collect()
}

fn tree_ids(nodes: &[SessionTreeNode]) -> Vec<JsString> {
    let mut result = Vec::new();
    for node in nodes {
        result.push(node.entry.id().cloned().unwrap_or_default());
        result.extend(tree_ids(&node.children));
    }
    result
}

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "pi-rust-{name}-{}",
        pi_ai::utils::random_uuid::random_uuid().unwrap()
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn write_jsonl(path: &Path, entries: &[serde_json::Value]) {
    let content = entries
        .iter()
        .map(|entry| serde_json::to_string(entry).unwrap())
        .collect::<Vec<_>>()
        .join("\n");
    fs::write(path, format!("{content}\n")).unwrap();
}

fn header_json(id: &str, cwd: &str) -> serde_json::Value {
    serde_json::json!({
        "type": "session",
        "version": 3,
        "id": id,
        "timestamp": "2025-01-01T00:00:00Z",
        "cwd": cwd,
    })
}

fn metadata_row(session_path: &str, id: &str, cwd: &str, name: Option<&str>) -> WritableSessionMetadata {
    WritableSessionMetadata {
        session_path: JsString::from(session_path.to_owned()),
        id: JsString::from(id.to_owned()),
        cwd: JsString::from(cwd.to_owned()),
        name: name.map(str::to_owned).map(JsString::from),
        parent_session_path: None,
        archived_at: None,
        is_archived: None,
        is_subagent: None,
        subagent_name: None,
        model_provider: None,
        model_id: None,
        thinking_level: None,
        created_at: JsString::from("2025-01-01T00:00:00.000Z"),
        modified_at: JsString::from("2025-01-01T00:00:03.000Z"),
        message_count: 0,
        first_message: JsString::from("(no messages)"),
    }
}

#[test]
fn empty_session_dir_and_database_options_preserve_constructor_and_listing_results() {
    let root = tempfile::tempdir().unwrap();
    let agent = root.path().join("agent");
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--ignored",
            "--exact",
            "session_manager::empty_session_options_probe",
            "--nocapture",
        ])
        .env(pi_coding_agent::config::env_agent_dir(), &agent)
        .env_remove(pi_coding_agent::config::env_session_dir())
        .env("PI_SESSION_TRUTHINESS_PROBE", root.path())
        .current_dir(root.path())
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
}

#[test]
#[ignore = "child probe for empty_session_dir_and_database_options_preserve_constructor_and_listing_results"]
fn empty_session_options_probe() {
    let Some(root) = std::env::var_os("PI_SESSION_TRUTHINESS_PROBE") else {
        return;
    };
    let root = PathBuf::from(root);
    let cwd = root.join("workdir");
    fs::create_dir(&cwd).unwrap();
    let cwd = JsString::from(cwd.to_str().unwrap());
    let root_path = JsString::from(root.to_str().unwrap());
    let default_dir =
        get_default_session_dir_path(&cwd, &JsString::from(root.join("agent").to_str().unwrap())).unwrap();
    let empty = JsString::default();
    assert!(
        SessionManager::list(&cwd, Some(&empty), None, Some(&empty))
            .unwrap()
            .is_empty()
    );
    assert!(!exists_sync(&default_dir));
    let created = SessionManager::create(
        &cwd,
        Some(&empty),
        Some(NewSessionOptions {
            id: Some("created-id".into()),
            ..Default::default()
        }),
    )
    .unwrap();
    assert_eq!(created.get_session_dir(), &default_dir);
    assert_eq!(created.get_session_id(), "created-id");
    let fixture = default_dir.clone() + "/fixture.jsonl";
    let source = root_path.clone() + "/source.jsonl";
    let header = format!(
        r#"{{"type":"session","version":3,"id":"fixture-id","timestamp":"2025-01-01T00:00:00.000Z","cwd":{}}}"#,
        serde_json::to_string(&cwd).unwrap()
    );
    let messages = concat!(
        r#"{"type":"message","id":"entry-one","parentId":null,"timestamp":"2025-01-01T00:00:01.000Z","message":{"role":"user","content":"history","timestamp":1}}"#,
        "\n",
        r#"{"type":"message","id":"entry-two","parentId":"entry-one","timestamp":"2025-01-01T00:00:02.000Z","message":{"role":"assistant","content":[],"api":"anthropic-messages","provider":"anthropic","model":"claude-test","usage":{"input":1,"output":0,"cacheRead":0,"cacheWrite":0,"totalTokens":1,"cost":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0,"total":0}},"stopReason":"stop","timestamp":2}}"#,
        "\n"
    );
    let seed = format!("{header}\n{messages}");
    fs::write(encode_node_utf8(&fixture), &seed).unwrap();
    assert!(SessionManager::list_all(Some(&empty), None, None).unwrap().is_empty());
    assert_eq!(
        find_most_recent_session(&default_dir, Some(&empty), None).unwrap(),
        Some(fixture)
    );
    fs::write(encode_node_utf8(&source), &seed).unwrap();
    let open = SessionManager::open(&source, Some(&empty), Some(&empty)).unwrap();
    assert_eq!(open.get_session_id(), "fixture-id");
    // Explicit empty cwd resolves to the child's current directory; absent cwd reads the header.
    assert_eq!(open.get_cwd(), &root_path);
    assert_eq!(open.get_session_dir(), &root_path);
    assert_eq!(open.get_leaf_id(), Some(&JsString::from("entry-two")));
    let stored = SessionManager::open(&source, Some(&empty), None).unwrap();
    assert_eq!(stored.get_cwd(), &cwd);
    let readonly = SessionManager::open_read_only(&source, Some(&empty)).unwrap();
    assert_eq!(readonly.get_session_id(), "fixture-id");
    assert_eq!(readonly.get_session_dir(), &empty);
    let ids = SessionManager::list(&cwd, Some(&empty), None, Some(&empty))
        .unwrap()
        .into_iter()
        .map(|s| s.id)
        .collect::<Vec<_>>();
    assert_eq!(ids, ["fixture-id"]);
    let explicit_dir_ids = SessionManager::list(&cwd, Some(&default_dir), None, Some(&empty))
        .unwrap()
        .into_iter()
        .map(|s| s.id)
        .collect::<Vec<_>>();
    assert_eq!(explicit_dir_ids, ["fixture-id"]);
    assert_eq!(
        SessionManager::continue_recent(&cwd, Some(&empty))
            .unwrap()
            .get_session_id(),
        "fixture-id"
    );
    assert!(
        SessionManager::list_archived(Some(&"file://not-local/forbidden".into()), Some(&empty))
            .unwrap()
            .is_empty()
    );
    assert_empty_session_fork_options(&source, &cwd, &default_dir, &root_path);
    let mut manager = SessionManager::in_memory(Some(&root_path), None).unwrap();
    manager.set_session_file(&source).unwrap();
    assert_eq!(manager.get_session_id(), "fixture-id");
    assert_eq!(manager.get_cwd(), &root_path);
    fs::write(encode_node_utf8(&source), format!("\n  \n{seed}")).unwrap();
    let leading_blanks = SessionManager::open(&source, Some(&empty), None).unwrap();
    assert_eq!(leading_blanks.get_cwd(), &root_path);
    assert_eq!(leading_blanks.get_leaf_id(), Some(&JsString::from("entry-two")));
}

fn assert_empty_session_fork_options(source: &JsString, cwd: &JsString, default_dir: &JsString, root: &JsString) {
    let empty = JsString::default();
    let fork = SessionManager::fork_from(
        source,
        cwd,
        Some(&empty),
        Some(NewSessionOptions {
            id: Some("fork-one".into()),
            ..Default::default()
        }),
        None,
    )
    .unwrap();
    assert_eq!(fork.get_session_dir(), default_dir);
    assert_eq!(fork.get_session_id(), "fork-one");
    assert_eq!(ids(&fork.get_entries()), ["entry-one", "entry-two"]);
    let custom = root.clone() + "/custom";
    let fork = SessionManager::fork_from(
        source,
        cwd,
        Some(&custom),
        Some(NewSessionOptions {
            id: Some("fork-two".into()),
            ..Default::default()
        }),
        Some(ForkEntrySelection::From(empty)),
    )
    .unwrap();
    assert_eq!(fork.get_session_dir(), &custom);
    assert_eq!(fork.get_session_id(), "fork-two");
    assert_eq!(ids(&fork.get_entries()), ["entry-one", "entry-two"]);
}

#[path = "session_manager/part_1.rs"]
mod part_1;

#[path = "session_manager/part_2.rs"]
mod part_2;

#[path = "session_manager/part_3.rs"]
mod part_3;

#[path = "session_manager/part_4.rs"]
mod part_4;

/// A session without messages has no file; its path still names it, unless the transcript was lost.
#[test]
fn opening_an_absent_file_keeps_the_id_of_a_session_without_messages() {
    let dir = tempfile::tempdir().unwrap();
    let path = |name: &str| JsString::from(dir.path().join(name).to_str().unwrap());
    let db = path("control.sqlite");
    let open = |file: &JsString| SessionManager::open_with_control_db(file, None, None, Some(&db)).unwrap();
    let empty = path("2026-12-23T12-17-00-000Z_empty-session.jsonl");
    let opened = open(&empty);
    assert_eq!(opened.get_session_id(), "empty-session");
    assert_eq!(opened.get_session_file(), Some(&empty));

    let lost = path("2026-12-23T12-17-00-000Z_lost-session.jsonl");
    let mut metadata = metadata_row(&lost.to_utf8_lossy(), "lost-session", "/tmp", None);
    metadata.message_count = 2;
    write_session_metadata(&db, &metadata).unwrap();
    assert_ne!(open(&lost).get_session_id(), "lost-session");
}
