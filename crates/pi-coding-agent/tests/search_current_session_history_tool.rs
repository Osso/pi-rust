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

#[cfg(target_os = "linux")]
fn read_rchar() -> u64 {
    let io = std::fs::read_to_string("/proc/self/io").expect("process io");
    let line = io.lines().find(|line| line.starts_with("rchar:")).expect("rchar field");
    line.split_whitespace()
        .nth(1)
        .expect("rchar value")
        .parse()
        .expect("rchar bytes")
}

#[cfg(target_os = "linux")]
fn write_compacted_history(path: &std::path::Path) {
    // Each block is small on disk but expensive to decode into a full JSON object.
    let blocks = r#"{"type":"text","text":"needle excluded"},"#.repeat(50_000);
    let transcript = r#"{"type":"session","version":3,"id":"history","cwd":"/repo","timestamp":"2026-01-01T00:00:00Z"}
{"type":"message","id":"root","parentId":null,"timestamp":"2026-01-01T00:02:00Z","message":{"role":"user","content":"needle hidden","timestamp":1}}
{"type":"message","id":"old","parentId":"root","timestamp":"2026-01-01T00:00:00Z","message":{"role":"user","content":[BLOCKS],"timestamp":2}}
{"type":"message","id":"kept","parentId":"old","timestamp":"2026-01-01T00:01:00Z","message":{"role":"user","content":"needle kept","timestamp":3}}
{"type":"compaction","id":"summary","parentId":"kept","timestamp":"2026-01-01T00:03:00Z","summary":"earlier","firstKeptEntryId":"kept","tokensBefore":1000}
"#;
    std::fs::write(path, transcript.replace("BLOCKS", blocks.trim_end_matches(','))).unwrap();
}

#[cfg(target_os = "linux")]
fn run_peak_probe(marker: &str) -> bool {
    // The peak RSS counter is process-wide. Do not measure the rest of suite_session_1.
    const PROBE: &str = "PI_BOUNDED_HISTORY_PEAK";
    if std::env::var_os(PROBE).is_some() {
        return true;
    }
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([std::thread::current().name().unwrap(), "--exact", "--nocapture"])
        .env(PROBE, "1")
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&child.stderr);
    assert!(child.status.success() && stderr.contains(marker), "{stderr}");
    eprint!("{stderr}");
    false
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn bounded_search_skips_large_excluded_ancestors() {
    if !run_peak_probe("bounded history peak:") {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("history.jsonl");
    write_compacted_history(&path);
    let history_size = std::fs::metadata(&path).unwrap().len();
    let manager = SessionManager::open(&path.to_str().unwrap().into(), None, None).unwrap();
    assert_eq!(manager.get_branch(None).len(), 2, "older ancestors must be file-backed");
    let manager = Arc::new(Mutex::new(manager));
    let params = json!({"query":"needle", "since":timestamp(1), "until":timestamp(2)});
    reset_peak_rss();
    let baseline = read_rss_kib("VmRSS:");
    let rchar_before = read_rchar();
    let result = search(&manager, params).await;
    let growth = read_rss_kib("VmHWM:").saturating_sub(baseline);
    let rchar_growth = read_rchar().saturating_sub(rchar_before);
    assert_eq!(matched_contents(&result), ["needle kept", "needle hidden"]);
    assert_eq!(details(&result)["entries"][0]["compacted"], json!(false));
    assert_eq!(details(&result)["entries"][1]["compacted"], json!(true));
    assert!(growth < 32 * 1024, "excluded ancestor grew peak RSS by {growth} KiB");
    let rchar_limit = history_size + 1024 * 1024;
    assert!(
        rchar_growth <= rchar_limit,
        "search read {rchar_growth} bytes (limit {rchar_limit}: {history_size} byte history + 1 MiB)"
    );
    eprintln!("bounded history peak: +{growth} KiB, rchar +{rchar_growth} bytes");
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn peak_search_skips_retained_custom_entries() {
    const RETAINED_CUSTOM_ENTRIES: usize = 32;
    const RETAINED_CUSTOM_NUMBERS: usize = 8192;
    const RETAINED_CUSTOM_MAX_PEAK_GROWTH_KIB: u64 = 8 * 1024;
    if !run_peak_probe("retained custom peak:") {
        return;
    }
    let (_temp_dir, mut manager) = manager_fixture();
    let hidden_id = manager
        .append_message(user_message("needle hidden", 1))
        .expect("append hidden match");
    let custom_data = || Value::Array(vec![Value::Number(1.0); RETAINED_CUSTOM_NUMBERS]);
    let first_custom_id = manager
        .append_custom_entry(&JsString::from("peak-probe"), Some(custom_data()))
        .expect("append first custom entry");
    for _ in 1..RETAINED_CUSTOM_ENTRIES {
        manager
            .append_custom_entry(&JsString::from("peak-probe"), Some(custom_data()))
            .expect("append custom entry");
    }
    let neighbor_id = manager
        .append_custom_message_entry(
            &"peak-probe".into(),
            pi_agent_core::harness::messages::CustomMessageContent::Text("neighbor tail".into()),
            true,
            None,
        )
        .expect("append neighbor");
    manager
        .append_compaction(
            &JsString::from("Earlier discussion"),
            &first_custom_id,
            1000.0,
            CompactionAppendOptions::default(),
        )
        .expect("append compaction");
    manager
        .append_message(user_message("tail after compaction", 3))
        .expect("append tail");
    manager.persist_for_recovery().expect("persist session");
    let path = manager.get_session_file().cloned().expect("session path");
    drop(manager);
    let manager = SessionManager::open(&path, None, None).expect("reopen session");
    assert_eq!(manager.branch_from_leaf(None).count(), RETAINED_CUSTOM_ENTRIES + 3);
    assert_eq!(
        manager.branch_from_leaf(None).last().unwrap().id(),
        Some(&first_custom_id)
    );
    let manager = Arc::new(Mutex::new(manager));
    // Build the tool context before measuring so one-time registry setup is not search peak.
    let context = tool_context::TestContextBuilder::new("/repo", Arc::clone(&manager))
        .build()
        .await
        .1;
    reset_peak_rss();
    let baseline = read_rss_kib("VmRSS:");
    let result = SearchCurrentSessionHistoryTool::new()
        .execute(
            "search-history".to_owned(),
            json!({"query": "needle", "context_entries": 1}),
            None,
            None,
            Some(context),
            None,
        )
        .await
        .expect("search history");
    let growth = read_rss_kib("VmHWM:").saturating_sub(baseline);
    assert_eq!(matched_contents(&result), ["needle hidden"]);
    let entries = details(&result)["entries"].as_array().expect("entries");
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0]["id"], json!(hidden_id));
    assert_eq!(entries[0]["matched"], json!(true));
    assert_eq!(entries[0]["compacted"], json!(true));
    assert_eq!(entries[1]["id"], json!(neighbor_id));
    assert_eq!(entries[1]["matched"], json!(false));
    assert_eq!(entries[1]["compacted"], json!(false));
    assert_eq!(entries[1]["content"], json!("neighbor tail"));
    assert_eq!(entries[1]["role"], json!("custom"));
    assert!(
        growth < RETAINED_CUSTOM_MAX_PEAK_GROWTH_KIB,
        "retained custom entries grew peak RSS by {growth} KiB"
    );
    eprintln!("retained custom peak: +{growth} KiB");
}

#[tokio::test]
async fn matched_and_neighboring_entries_omit_image_blocks() {
    const IMAGE_DATA: &str = "c3ludGhldGljIGltYWdlIGJ5dGVz";
    const IMAGE_TEXT: &str = "Read image file [image/png]";
    let (_temp_dir, mut manager) = manager_fixture();
    manager
        .append_message(user_message("Inspect the screenshot", 1))
        .unwrap();
    let mut assistant = AssistantMessage::empty("openai-responses", "openai", "gpt", 2.0);
    assistant
        .content
        .push(AssistantContent::ToolCall(pi_ai::types::ToolCall::new(
            "call",
            "read",
            serde_json::from_str(r#"{"path":"screenshot.png"}"#).unwrap(),
        )));
    manager
        .append_message(AgentMessage::Assistant(Box::new(assistant)))
        .unwrap();
    let mixed = json!({
        "role": "toolResult", "toolCallId": "call", "toolName": "read", "isError": false, "timestamp": 3,
        "content": [
            {"type": "text", "text": IMAGE_TEXT},
            {"type": "image", "data": IMAGE_DATA, "mimeType": "image/png"}
        ]
    });
    manager.append_message(js_json::from_value(&mixed).unwrap()).unwrap();
    let path = manager.get_session_file().cloned().expect("session path");
    let transcript_path = path.to_utf8().expect("UTF-8 session path");
    let original_bytes = std::fs::read(&transcript_path).expect("read transcript");
    let manager = Arc::new(Mutex::new(manager));
    let parent = parent_context(Some(path), Some("child")).await;

    for (query, matched) in [(IMAGE_TEXT, true), ("screenshot.png", false)] {
        let params = json!({"query": query, "context_entries": 1});
        let current_result = search(&manager, params.clone()).await;
        let parent_result = search_parent(params, parent.clone())
            .await
            .expect("search parent history");
        for (source, result) in [("current", current_result), ("parent", parent_result)] {
            let entry = details(&result)["entries"].as_array().unwrap().last().unwrap();
            assert_eq!(details(&result)["totalMatches"], json!(1), "{source}: {query}");
            assert_eq!(entry["role"], json!("toolResult"), "{source}: {query}");
            assert_eq!(entry["matched"], json!(matched), "{source}: {query}");
            assert_eq!(
                entry["content"],
                json!([{"type": "text", "text": IMAGE_TEXT}]),
                "{source}: {query}"
            );
            let visible = js_json::to_value(&result.content).unwrap();
            let visible = visible[0]["text"].as_string().unwrap();
            assert!(visible.contains(IMAGE_TEXT), "{source}: {query}");
            assert!(!visible.contains(IMAGE_DATA), "{source}: {query}");
        }
    }
    let image_query = search(&manager, json!({"query": IMAGE_DATA})).await;
    assert_eq!(details(&image_query)["totalMatches"], json!(0));
    assert_eq!(std::fs::read(&transcript_path).unwrap(), original_bytes);
}

#[path = "search_current_session_history_tool/part_1.rs"]
mod part_1;
