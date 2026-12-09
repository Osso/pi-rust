//! Port of `packages/coding-agent/test/search-current-session-history-tool.test.ts`.

use crate::shared_tool_context as tool_context;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use pi_agent_core::{AgentMessage, AgentToolResult, ToolError};
use pi_ai::types::{AssistantContent, AssistantMessage, TextContent};
use pi_coding_agent::core::extensions::types::ContextTool;
use pi_coding_agent::core::multi_agent_store::{MultiAgentStore, SessionPersistence};
use pi_coding_agent::core::session_manager::{CompactionAppendOptions, SessionManager, SharedSessionManager};
use pi_coding_agent::core::tools::search_current_session_history::SearchCurrentSessionHistoryTool;
use pi_js_compat::js_json::{JsString, JsValue as Value};
use pi_js_compat::{js_json, js_json as json};
use tempfile::TempDir;

fn manager_fixture() -> (TempDir, SessionManager) {
    let temp_dir = tempfile::tempdir().expect("temp dir");
    let manager = SessionManager::create(
        &JsString::from("/repo"),
        Some(&JsString::from(
            &temp_dir
                .path()
                .join("sessions")
                .to_str()
                .expect("utf-8 test path")
                .to_owned(),
        )),
        None,
    )
    .expect("session manager");
    (temp_dir, manager)
}

fn user_message(text: &str, timestamp: i64) -> AgentMessage {
    js_json::from_value(&json!({ "role": "user", "content": text, "timestamp": timestamp })).expect("user message")
}

fn assistant_message(text: &str, timestamp: i64) -> AgentMessage {
    let mut message = AssistantMessage::empty("openai-responses", "openai", "gpt-5.5", timestamp as f64);
    message.content.push(AssistantContent::Text(TextContent::new(text)));
    AgentMessage::Assistant(Box::new(message))
}

async fn search_result(manager: &SharedSessionManager, params: Value) -> Result<AgentToolResult, ToolError> {
    let context = tool_context::TestContextBuilder::new("/repo", Arc::clone(manager))
        .build()
        .await
        .1;
    SearchCurrentSessionHistoryTool::new()
        .execute("search-history".to_owned(), params, None, None, Some(context), None)
        .await
}

async fn search(manager: &SharedSessionManager, params: Value) -> AgentToolResult {
    search_result(manager, params).await.expect("search history")
}

fn details(result: &AgentToolResult) -> &Value {
    result.details.as_ref().expect("details")
}

fn timestamp(minute: usize) -> String {
    format!("2026-01-01T{:02}:{:02}:00.000Z", minute / 60, minute % 60)
}

fn timestamped_manager(path: &JsString, ids: &[JsString]) -> SharedSessionManager {
    let path_text = path.to_utf8().expect("session path");
    let timestamps: HashMap<String, String> = ids
        .iter()
        .enumerate()
        .map(|(minute, id)| (id.to_utf8().expect("entry id"), timestamp(minute)))
        .collect();
    let mut entries: Vec<serde_json::Value> = std::fs::read_to_string(&path_text)
        .expect("session transcript")
        .lines()
        .map(|line| serde_json::from_str(line).expect("session entry JSON"))
        .collect();
    for entry in &mut entries {
        if let Some(id) = entry.get("id").and_then(serde_json::Value::as_str)
            && let Some(timestamp) = timestamps.get(id)
        {
            entry["timestamp"] = serde_json::json!(timestamp);
        }
    }
    let contents = entries
        .iter()
        .map(|entry| serde_json::to_string(entry).expect("session entry JSON"))
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(&path_text, contents + "\n").expect("rewrite session timestamps");
    Arc::new(Mutex::new(
        SessionManager::open(path, None, None).expect("reopen timestamped session"),
    ))
}

fn timestamped_fixture(count: usize) -> (TempDir, SharedSessionManager, JsString) {
    let (temp_dir, mut manager) = manager_fixture();
    let ids = (0..count)
        .map(|index| {
            manager
                .append_message(user_message(&format!("needle {index}"), index as i64))
                .expect("append match")
        })
        .collect::<Vec<_>>();
    manager.persist_for_recovery().expect("persist session");
    let path = manager.get_session_file().cloned().expect("session path");
    drop(manager);
    let manager = timestamped_manager(&path, &ids);
    (temp_dir, manager, path)
}

struct ParentSessionTarget {
    session_path: JsString,
}

impl SessionPersistence for ParentSessionTarget {
    fn metadata_control_db_path(&self) -> Option<JsString> {
        Some("parent-control.db".into())
    }

    fn session_file(&self) -> Option<JsString> {
        Some(self.session_path.clone())
    }
}

async fn parent_context(
    session_path: Option<JsString>,
    agent_id: Option<&str>,
) -> pi_coding_agent::core::extensions::types::ExtensionContext {
    let store = Arc::new(MultiAgentStore::new(Default::default()));
    if let Some(session_path) = session_path {
        store.set_persistence_session_manager(Some(&ParentSessionTarget { session_path }));
    }
    let mut builder =
        tool_context::TestContextBuilder::new("/repo", tool_context::in_memory_session("/repo", "child-session"))
            .multi_agent_store(store);
    if let Some(agent_id) = agent_id {
        builder = builder.agent_id(agent_id);
    }
    builder.build().await.1
}

async fn search_parent(
    params: Value,
    context: pi_coding_agent::core::extensions::types::ExtensionContext,
) -> Result<AgentToolResult, ToolError> {
    let tool = pi_coding_agent::core::tools::search_current_session_history::create_search_parent_session_history_tool_definition();
    (tool.execute)("search-parent".to_owned(), params, None, None, Some(context))
        .await
        .map_err(|error| ToolError::new(error.message))
}

fn matched_contents(result: &AgentToolResult) -> Vec<String> {
    details(result)["entries"]
        .as_array()
        .expect("entries")
        .iter()
        .filter(|entry| entry["matched"].as_bool() == Some(true))
        .map(|entry| {
            entry["content"]
                .as_string()
                .expect("text content")
                .to_utf8()
                .expect("UTF-8 content")
        })
        .collect()
}

#[tokio::test]
async fn matches_user_and_assistant_messages() {
    let (_temp_dir, mut manager) = manager_fixture();
    manager
        .append_message(user_message("list-skills", 1))
        .expect("append user");
    manager
        .append_message(assistant_message(
            "Available skills include reddit and /tmp/pi-clipboard-image.png",
            2,
        ))
        .expect("append assistant");
    let manager = Arc::new(Mutex::new(manager));

    let user_match = search(&manager, json!({ "query": "list-skills" })).await;
    let assistant_match = search(&manager, json!({ "query": "reddit" })).await;

    assert_eq!(details(&user_match)["totalMatches"], json!(1));
    assert_eq!(details(&user_match)["entries"][0]["role"], json!("user"));
    assert_eq!(details(&user_match)["entries"][0]["content"], json!("list-skills"));
    assert_eq!(details(&user_match)["entries"][0]["matched"], json!(true));
    assert_eq!(details(&assistant_match)["totalMatches"], json!(1));
    assert_eq!(details(&assistant_match)["entries"][0]["role"], json!("assistant"));
}

const HOSTED_RESULT_TOKEN: &str = "SECRET-TOKEN-XYZ";

fn assert_hosted_history_summary(result: &AgentToolResult, matched: bool) {
    let entries = details(result)["entries"].as_array().expect("entries");
    let hosted = entries.last().expect("hosted entry");
    assert_eq!(hosted["role"], json!("assistant"));
    assert_eq!(hosted["matched"], json!(matched));
    let structured = js_json::stringify_lossless(details(result));
    let rendered = js_json::to_value(&result.content).expect("content");
    let rendered = rendered[0]["text"].as_string().expect("text");
    assert!(!structured.contains(HOSTED_RESULT_TOKEN), "opaque token in details");
    assert!(!rendered.contains(HOSTED_RESULT_TOKEN), "opaque token in visible text");
    assert_eq!(
        hosted["content"],
        json!([
            {"type":"text", "text":"[web_search \"garden hours\"]"},
            {"type":"text", "text":"[web_search: 1 result\nCity Garden Hours https://example.org/garden]"},
            {"type":"text", "text":"A garden answer"}
        ])
    );
    assert!(rendered.contains("City Garden Hours"));
    assert!(rendered.contains("https://example.org/garden"));
}

#[tokio::test]
async fn hosted_search_results_are_searchable_after_reopening_transcript() {
    let (_temp_dir, mut manager) = manager_fixture();
    manager.append_message(user_message("Find a garden", 1)).unwrap();
    let legacy = assistant_message("Previous answer", 2);
    manager.append_message(legacy.clone()).unwrap();
    let mut hosted = AssistantMessage::empty("anthropic-messages", "proxy", "claude-opus-5-5", 3.0);
    for raw in [
        json!({"type":"server_tool_use","id":"srvtoolu_1","name":"web_search","input":{"query":"garden hours"}}),
        json!({"type":"web_search_tool_result","tool_use_id":"srvtoolu_1","content":[
            {"type":"web_search_result","title":"City Garden Hours","url":"https://example.org/garden","encrypted_content":HOSTED_RESULT_TOKEN}]}),
    ] {
        hosted.content.push(AssistantContent::HostedTool(Box::new(
            pi_ai::types::HostedToolContent::new(raw),
        )));
    }
    hosted
        .content
        .push(AssistantContent::Text(TextContent::new("A garden answer")));
    let hosted = AgentMessage::Assistant(Box::new(hosted));
    manager.append_message(hosted.clone()).unwrap();
    let path = manager.get_session_file().cloned().unwrap();
    drop(manager);
    let transcript_path = path.to_utf8().unwrap();
    let original_bytes = std::fs::read(&transcript_path).unwrap();
    let manager = SessionManager::open(&path, None, None).unwrap();
    let context = manager.build_session_context();
    assert_eq!(context.messages[1], legacy);
    assert_eq!(context.messages[2], hosted);
    let manager = Arc::new(Mutex::new(manager));
    for query in ["garden hours", "CITY GARDEN HOURS", "https://example.org/garden"] {
        let result = search(&manager, json!({"query":query})).await;
        assert_eq!(details(&result)["totalMatches"], json!(1), "{query}");
        assert_hosted_history_summary(&result, true);
    }
    let result = search(&manager, json!({"query":"City Garden Hours", "context_entries":1})).await;
    assert_eq!(details(&result)["entries"].as_array().unwrap().len(), 2);
    assert_hosted_history_summary(&result, true);
    let result = search(&manager, json!({"query":"Previous answer", "context_entries":1})).await;
    assert_eq!(details(&result)["entries"].as_array().unwrap().len(), 3);
    assert_hosted_history_summary(&result, false);
    let result = search(&manager, json!({"query":HOSTED_RESULT_TOKEN})).await;
    assert_eq!(details(&result)["totalMatches"], json!(0));
    let transcript = manager.lock().unwrap().build_session_context();
    assert_eq!(transcript.messages[2], hosted);
    assert_eq!(std::fs::read(&transcript_path).unwrap(), original_bytes);
}

#[tokio::test]
async fn searches_full_active_branch_entries_hidden_by_compaction_and_includes_neighbors() {
    let (_temp_dir, mut manager) = manager_fixture();
    let first_id = manager
        .append_message(user_message("Original deployment used cobalt", 1))
        .expect("append first");
    let kept_id = manager
        .append_message(user_message("Neighbor before compaction", 2))
        .expect("append kept");
    manager
        .append_compaction(
            &JsString::from("Earlier deployment discussion"),
            &kept_id,
            1000.0,
            CompactionAppendOptions::default(),
        )
        .expect("append compaction");
    manager
        .append_message(user_message("Current follow-up", 3))
        .expect("append follow-up");
    let manager = Arc::new(Mutex::new(manager));

    let result = search(&manager, json!({ "query": "COBALT", "context_entries": 1 })).await;

    assert_eq!(details(&result)["totalMatches"], json!(1));
    let entries = details(&result)["entries"].as_array().expect("entries");
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0]["id"], json!(first_id));
    assert_eq!(entries[0]["matched"], json!(true));
    assert_eq!(entries[0]["compacted"], json!(true));
    assert_eq!(entries[0]["role"], json!("user"));
    assert_eq!(entries[1]["matched"], json!(false));
    assert_eq!(entries[1]["content"], json!("Neighbor before compaction"));
    assert_eq!(entries[1]["role"], json!("user"));
    let content = js_json::to_value(&&result.content).expect("content");
    assert!(
        content[0]["text"]
            .as_string()
            .expect("text")
            .contains("Original deployment used cobalt")
    );
}

#[tokio::test]
async fn context_tool_arguments_use_javascript_json_in_visible_text() {
    let (_temp_dir, mut manager) = manager_fixture();
    manager.append_message(user_message("needle", 1)).unwrap();
    let mut message = AssistantMessage::empty("openai-responses", "openai", "gpt", 2.0);
    message
        .content
        .push(AssistantContent::ToolCall(pi_ai::types::ToolCall::new(
            "call",
            "unknown",
            serde_json::from_str(r#"{"2":2.0,"1":1.0}"#).unwrap(),
        )));
    manager
        .append_message(AgentMessage::Assistant(Box::new(message)))
        .unwrap();
    let result = search(
        &Arc::new(Mutex::new(manager)),
        json!({"query":"needle", "context_entries":1}),
    )
    .await;
    let text = js_json::to_value(&result.content).unwrap();
    let text = text[0]["text"].as_string().unwrap();
    assert!(text.contains("\"1\": 1,"), "{text:?}");
    assert!(
        text.find("\"1\": 1,").unwrap() < text.find("\"2\": 2").unwrap(),
        "{text:?}"
    );
    // Check the argument value only: entry timestamps such as `…:52.095Z` also contain "2.0".
    assert!(!text.contains("\"2\": 2.0"), "{text:?}");
}

#[tokio::test]
async fn excludes_entries_from_inactive_branches() {
    let (_temp_dir, mut manager) = manager_fixture();
    let root_id = manager
        .append_message(user_message("shared root", 1))
        .expect("append root");
    manager
        .append_message(user_message("inactive branch secret", 2))
        .expect("append inactive");
    manager.branch(&root_id).expect("branch");
    manager
        .append_message(user_message("active branch", 3))
        .expect("append active");
    let manager = Arc::new(Mutex::new(manager));

    let result = search(&manager, json!({ "query": "inactive branch secret" })).await;

    assert_eq!(details(&result)["totalMatches"], json!(0));
    assert_eq!(details(&result)["entries"], json!([]));
    assert_eq!(
        js_json::to_value(&&result.content).expect("content"),
        json!([{ "type": "text", "text": "No matches found in current session history." }])
    );
}

#[tokio::test]
async fn matches_literal_multiline_and_escaped_characters_in_message_content() {
    let (_temp_dir, mut manager) = manager_fixture();
    let content = "alpha\nbeta says \"quoted\" at C:\\tmp";
    manager
        .append_message(user_message(content, 1))
        .expect("append message");
    let manager = Arc::new(Mutex::new(manager));

    let result = search(&manager, json!({ "query": content })).await;

    assert_eq!(details(&result)["totalMatches"], json!(1));
    assert_eq!(details(&result)["entries"][0]["content"], json!(content));
    assert_eq!(details(&result)["entries"][0]["matched"], json!(true));
}

#[tokio::test]
async fn paginates_matches_while_returning_full_matching_content() {
    let (_temp_dir, mut manager) = manager_fixture();
    manager
        .append_message(user_message("needle one", 1))
        .expect("append one");
    manager
        .append_message(user_message("needle two", 2))
        .expect("append two");
    let manager = Arc::new(Mutex::new(manager));

    let first_page = search(&manager, json!({ "query": "needle", "limit": 1 })).await;
    assert_eq!(details(&first_page)["totalMatches"], json!(2));
    assert_eq!(details(&first_page)["returnedMatches"], json!(1));
    assert_eq!(details(&first_page)["nextCursor"], json!("1"));
    assert_eq!(details(&first_page)["entries"][0]["content"], json!("needle one"));
    assert_eq!(details(&first_page)["entries"][0]["matched"], json!(true));

    let second_page = search(&manager, json!({ "query": "needle", "limit": 1, "cursor": "1" })).await;
    assert_eq!(details(&second_page)["totalMatches"], json!(2));
    assert_eq!(details(&second_page)["returnedMatches"], json!(1));
    assert!(details(&second_page).get("nextCursor").is_none());
    assert_eq!(details(&second_page)["entries"][0]["content"], json!("needle two"));
    assert_eq!(details(&second_page)["entries"][0]["matched"], json!(true));
}

#[tokio::test]
async fn requires_a_persisted_current_session() {
    let context = tool_context::TestContextBuilder::new("/repo", tool_context::in_memory_session("/repo", "session"))
        .build()
        .await
        .1;
    let error = SearchCurrentSessionHistoryTool::new()
        .execute(
            "search-history".to_owned(),
            json!(json!({ "query": "needle" })),
            None,
            None,
            Some(context),
            None,
        )
        .await
        .expect_err("unpersisted session must fail");
    assert_eq!(
        error.to_string(),
        "search_current_session_history requires a persisted current session"
    );
}

#[tokio::test]
async fn rejects_an_invalid_cursor() {
    let (_temp_dir, mut manager) = manager_fixture();
    manager
        .append_message(user_message("needle", 1))
        .expect("append message");
    let manager = Arc::new(Mutex::new(manager));
    let context = tool_context::TestContextBuilder::new("/repo", Arc::clone(&manager))
        .build()
        .await
        .1;
    let error = SearchCurrentSessionHistoryTool::new()
        .execute(
            "search-history".to_owned(),
            json!(json!({ "query": "needle", "cursor": "-1" })),
            None,
            None,
            Some(context),
            None,
        )
        .await
        .expect_err("invalid cursor must fail");
    assert_eq!(
        error.to_string(),
        "search_current_session_history cursor must be a non-negative integer cursor"
    );
}

#[tokio::test]
async fn applies_inclusive_date_bounds_and_keeps_unbounded_results_chronological() {
    let (_temp_dir, manager, _) = timestamped_fixture(6);
    let cases = [
        (json!({"query":"needle"}), vec![0, 1, 2, 3, 4, 5]),
        (json!({"query":"needle", "since":timestamp(3)}), vec![5, 4, 3]),
        (json!({"query":"needle", "until":timestamp(2)}), vec![2, 1, 0]),
        (
            json!({"query":"needle", "since":timestamp(2), "until":timestamp(4)}),
            vec![4, 3, 2],
        ),
        (
            json!({"query":"needle", "since":"2026-01-01T01:02:00+01:00", "until":"2025-12-31T19:04:00-05:00"}),
            vec![4, 3, 2],
        ),
    ];
    for (params, expected) in cases {
        let result = search(&manager, params).await;
        assert_eq!(details(&result)["totalMatches"], json!(expected.len()));
        assert_eq!(
            matched_contents(&result),
            expected
                .into_iter()
                .map(|index| format!("needle {index}"))
                .collect::<Vec<_>>()
        );
    }
}

#[tokio::test]
async fn caps_limits_and_scopes_newest_first_cursors_to_query_and_bounds() {
    let (_temp_dir, manager, _) = timestamped_fixture(75);
    let params = json!({"query":"needle", "since":timestamp(10), "until":timestamp(70)});
    let first = search(&manager, params.clone()).await;
    assert_eq!(details(&first)["totalMatches"], json!(61));
    assert_eq!(details(&first)["returnedMatches"], json!(20));
    assert_eq!(
        matched_contents(&first),
        (51..=70)
            .rev()
            .map(|index| format!("needle {index}"))
            .collect::<Vec<_>>()
    );

    let large = search(
        &manager,
        json!({"query":"needle", "since":timestamp(10), "until":timestamp(70), "limit":50}),
    )
    .await;
    let capped = search(
        &manager,
        json!({"query":"needle", "since":timestamp(10), "until":timestamp(70), "limit":100}),
    )
    .await;
    assert_eq!(details(&large)["returnedMatches"], json!(50));
    assert_eq!(details(&capped)["returnedMatches"], json!(50));
    assert_eq!(matched_contents(&capped), matched_contents(&large));

    let cursor = details(&large)["nextCursor"].clone();
    let last = search(
        &manager,
        json!({"query":"needle", "since":timestamp(10), "until":timestamp(70), "limit":50, "cursor":cursor}),
    )
    .await;
    assert_eq!(
        matched_contents(&last),
        (10..=20)
            .rev()
            .map(|index| format!("needle {index}"))
            .collect::<Vec<_>>()
    );
    assert!(details(&last).get("nextCursor").is_none());

    let equivalent = search(
        &manager,
        json!({"query":"needle", "since":"2026-01-01T01:10:00+01:00", "until":timestamp(70), "limit":50, "cursor":cursor}),
    )
    .await;
    assert_eq!(matched_contents(&equivalent), matched_contents(&last));

    let bounded_cursor = details(&large)["nextCursor"].clone();
    let mismatched_query = search_result(
        &manager,
        json!({"query":"different", "since":timestamp(10), "until":timestamp(70), "cursor":bounded_cursor.clone()}),
    )
    .await
    .expect_err("bounded cursor must reject a different query");
    assert_eq!(
        mismatched_query.to_string(),
        "search_current_session_history cursor does not match this query and date bounds"
    );
    assert!(
        search_result(&manager, json!({"query":"needle", "cursor":bounded_cursor.clone()}))
            .await
            .is_err()
    );
    assert!(
        search_result(
            &manager,
            json!({"query":"needle", "since":timestamp(10), "until":timestamp(70), "cursor":"1"})
        )
        .await
        .is_err()
    );
    assert!(
        search_result(
            &manager,
            json!({"query":"needle", "since":timestamp(11), "until":timestamp(70), "cursor":bounded_cursor})
        )
        .await
        .is_err()
    );

    let old_page = search(&manager, json!({"query":"needle", "limit":2, "cursor":"1"})).await;
    assert_eq!(matched_contents(&old_page), vec!["needle 1", "needle 2"]);
    assert_eq!(details(&old_page)["nextCursor"], json!("3"));
}

#[tokio::test]
async fn bounded_cursor_stays_on_the_next_older_matches_after_an_append() {
    let (_temp_dir, manager, _) = timestamped_fixture(3);
    let params = json!({"query":"needle", "since":timestamp(0), "limit":1});
    let first = search(&manager, params.clone()).await;
    assert_eq!(matched_contents(&first), vec!["needle 2"]);
    let cursor = details(&first)["nextCursor"].clone();
    manager
        .lock()
        .expect("session manager lock")
        .append_message(user_message("Continue searching for needle", 10))
        .expect("append new match");
    let second = search(
        &manager,
        json!({"query":"needle", "since":timestamp(0), "limit":1, "cursor":cursor}),
    )
    .await;
    assert_eq!(matched_contents(&second), vec!["needle 1"]);
}

#[tokio::test]
async fn neighboring_context_stays_inside_date_bounds() {
    let (_temp_dir, manager, _) = timestamped_fixture(6);
    let result = search(
        &manager,
        json!({"query":"needle 2", "since":timestamp(2), "until":timestamp(3), "context_entries":2}),
    )
    .await;
    assert_eq!(
        details(&result)["entries"]
            .as_array()
            .expect("entries")
            .iter()
            .map(|entry| entry["content"].as_string().expect("content").to_utf8().expect("UTF-8"))
            .collect::<Vec<_>>(),
        vec!["needle 3", "needle 2"]
    );
}

#[tokio::test]
async fn rejects_invalid_date_bounds_and_reversed_ranges() {
    let (_temp_dir, manager, _) = timestamped_fixture(3);
    for invalid in [
        "not-a-date",
        "2026-01-01",
        "2026-01-01T00:00:00",
        "2026-02-30T00:00:00Z",
        "2026-13-01T00:00:00Z",
    ] {
        assert!(
            search_result(&manager, json!({"query":"needle", "since":invalid}))
                .await
                .is_err()
        );
        assert!(
            search_result(&manager, json!({"query":"needle", "until":invalid}))
                .await
                .is_err()
        );
    }
    assert!(
        search_result(
            &manager,
            json!({"query":"needle", "since":timestamp(2), "until":timestamp(1)})
        )
        .await
        .is_err()
    );
    for limit in [json!(0), json!(1.5)] {
        assert!(
            search_result(&manager, json!({"query":"needle", "limit":limit}))
                .await
                .is_err()
        );
    }
}

#[tokio::test]
async fn parent_search_reads_persisted_history_and_omits_unknown_compaction_state() {
    let (_temp_dir, manager, path) = timestamped_fixture(6);
    let context = parent_context(Some(path.clone()), Some("child")).await;
    let bounded = search_parent(
        json!({"query":"needle", "since":timestamp(2), "until":timestamp(4), "limit":1}),
        context.clone(),
    )
    .await
    .expect("bounded parent search");
    assert_eq!(details(&bounded)["totalMatches"], json!(3));
    assert_eq!(matched_contents(&bounded), vec!["needle 4"]);
    assert!(details(&bounded)["entries"][0].get("compacted").is_none());
    let no_match = search_parent(json!({"query":"absent"}), context.clone())
        .await
        .expect("parent no-match search");
    let no_match_content = js_json::to_value(&no_match.content).expect("content");
    assert_eq!(
        no_match_content[0]["text"]
            .as_string()
            .expect("text")
            .to_utf8()
            .expect("UTF-8 text"),
        "No matches found in parent session history."
    );

    let params = json!({"query":"needle", "since":timestamp(0), "limit":1});
    let first = search_parent(params, context.clone()).await.expect("parent search");
    assert_eq!(matched_contents(&first), vec!["needle 5"]);
    let cursor = details(&first)["nextCursor"].clone();
    manager
        .lock()
        .expect("session manager lock")
        .append_message(user_message("Continue searching for needle", 10))
        .expect("append parent match");
    let second = search_parent(
        json!({"query":"needle", "since":timestamp(0), "limit":1, "cursor":cursor}),
        context,
    )
    .await
    .expect("parent continuation");
    assert_eq!(matched_contents(&second), vec!["needle 4"]);
}

#[tokio::test]
async fn parent_search_omits_abandoned_branch_entries() {
    let (_temp_dir, mut manager) = manager_fixture();
    let root = manager
        .append_message(user_message("needle root", 0))
        .expect("append root");
    manager
        .append_message(user_message("needle active one", 1))
        .expect("append active one");
    let leaf = manager
        .append_message(user_message("needle active two", 2))
        .expect("append active two");
    manager.branch(&root).expect("branch to root");
    manager
        .append_message(user_message("needle abandoned", 3))
        .expect("append abandoned entry");
    manager.branch(&leaf).expect("restore active leaf");
    manager
        .append_message(user_message("active branch end", 4))
        .expect("append active leaf");
    manager.persist_for_recovery().expect("persist parent");
    let path = manager.get_session_file().cloned().expect("parent path");
    let context = parent_context(Some(path), Some("child")).await;

    let active = search_parent(json!({"query":"needle"}), context.clone())
        .await
        .expect("search active parent branch");
    assert_eq!(details(&active)["totalMatches"], json!(3));
    assert_eq!(
        matched_contents(&active),
        vec!["needle root", "needle active one", "needle active two"]
    );
    let abandoned = search_parent(json!({"query":"needle abandoned"}), context)
        .await
        .expect("search abandoned parent branch");
    assert_eq!(details(&abandoned)["totalMatches"], json!(0));
}

const LARGE_PARENT_ENTRIES: usize = 2000;
const LARGE_PARENT_ENTRY_BYTES: usize = 64 * 1024;
const LARGE_PARENT_MATCH_EVERY: usize = 100;
/// The 128 MiB transcript must stream: peak growth stays well below the file size.
const LARGE_PARENT_MAX_PEAK_GROWTH_KIB: u64 = 64 * 1024;

/// Appends a long active branch to a persisted parent transcript without holding it in memory.
fn append_large_parent_branch(path: &JsString) {
    use std::io::Write;
    let path = path.to_utf8().expect("parent path");
    let transcript = std::fs::read_to_string(&path).expect("parent transcript");
    let last_line = transcript.lines().last().expect("parent entry");
    let last: serde_json::Value = serde_json::from_str(last_line).expect("parent entry JSON");
    let mut parent_id = last["id"].as_str().expect("parent entry id").to_owned();
    let mut file = std::io::BufWriter::new(
        std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .expect("open parent transcript"),
    );
    let padding = "hay ".repeat(LARGE_PARENT_ENTRY_BYTES / 4);
    for index in 0..LARGE_PARENT_ENTRIES {
        let word = if index % LARGE_PARENT_MATCH_EVERY == 0 {
            "needle"
        } else {
            "straw"
        };
        let id = format!("large{index:05}");
        let entry = serde_json::json!({
            "type": "message",
            "id": id,
            "parentId": parent_id,
            "timestamp": "2026-01-01T00:00:00.000Z",
            "message": {"role": "user", "content": format!("{word} {index} {padding}"), "timestamp": index},
        });
        serde_json::to_writer(&mut file, &entry).expect("write parent entry");
        file.write_all(b"\n").expect("write parent newline");
        parent_id = id;
    }
    file.flush().expect("flush parent transcript");
}

/// Resets and reads this process's peak resident set (Linux `clear_refs` value 5).
fn reset_peak_rss() {
    std::fs::write("/proc/self/clear_refs", "5").expect("reset peak RSS");
}

fn read_rss_kib(field: &str) -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").expect("process status");
    let line = status
        .lines()
        .find(|line| line.starts_with(field))
        .expect("memory field");
    line.split_whitespace()
        .nth(1)
        .expect("memory value")
        .parse()
        .expect("memory KiB")
}

#[tokio::test]
async fn parent_search_streams_a_large_transcript_without_loading_it() {
    let (_temp_dir, mut manager) = manager_fixture();
    manager
        .append_message(user_message("parent root", 0))
        .expect("append parent root");
    manager.persist_for_recovery().expect("persist parent");
    let path = manager.get_session_file().cloned().expect("parent path");
    drop(manager);
    append_large_parent_branch(&path);
    let context = parent_context(Some(path), Some("child")).await;
    reset_peak_rss();
    let baseline = read_rss_kib("VmRSS:");

    let result = search_parent(json!({"query":"NEEDLE", "limit": 2, "context_entries": 1}), context)
        .await
        .expect("search large parent");

    let peak_growth = read_rss_kib("VmHWM:").saturating_sub(baseline);
    assert!(
        peak_growth < LARGE_PARENT_MAX_PEAK_GROWTH_KIB,
        "parent search grew peak RSS by {peak_growth} KiB"
    );
    assert_eq!(
        details(&result)["totalMatches"],
        json!(LARGE_PARENT_ENTRIES / LARGE_PARENT_MATCH_EVERY)
    );
    let ids = details(&result)["entries"]
        .as_array()
        .expect("entries")
        .iter()
        .map(|entry| {
            (
                entry["id"].as_string().expect("id").to_utf8().expect("id"),
                entry["matched"].as_bool(),
            )
        })
        .collect::<Vec<_>>();
    // Oldest first: the root entry is large00000's context neighbor.
    let expected = [
        ("large00000", Some(true)),
        ("large00001", Some(false)),
        ("large00099", Some(false)),
        ("large00100", Some(true)),
        ("large00101", Some(false)),
    ]
    .map(|(id, matched)| (id.to_owned(), matched));
    assert_eq!(ids.len(), expected.len() + 1, "{ids:?}");
    assert_eq!(ids[0].1, Some(false));
    assert_eq!(ids[1..], expected);
}

#[tokio::test]
async fn parent_search_requires_child_identity_and_a_persisted_parent() {
    let (_temp_dir, _manager, path) = timestamped_fixture(2);
    let tool_params = json!({"query":"needle", "since":timestamp(0)});
    let no_child = parent_context(Some(path), None).await;
    assert_eq!(
        search_parent(tool_params.clone(), no_child)
            .await
            .unwrap_err()
            .to_string(),
        "search_parent_session_history is only available to child agents"
    );
    let no_parent = parent_context(None, Some("child")).await;
    assert_eq!(
        search_parent(tool_params, no_parent).await.unwrap_err().to_string(),
        "search_parent_session_history requires a persisted parent session"
    );
}
