use super::*;
use pi_ai::types::{AssistantMessage, ToolCall};
use serde_json::json;

#[test]
fn tool_call_starts_keep_first_slot_last_duplicate_timestamp_and_null_for_invalid() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("session.jsonl");
    let entry = |id: &str, parent: Option<&str>, timestamp: &str, call: &str| {
        let mut message = AssistantMessage::empty("faux", "faux", "test", 1.0);
        message
            .content
            .push(AssistantContent::ToolCall(ToolCall::new(call, "read", JsObject::new())));
        json!({"type":"message", "id":id, "parentId":parent, "timestamp":timestamp, "message":message}).to_string()
    };
    let result = |id: &str, parent: &str, call: &str| {
        json!({"type":"message", "id":id, "parentId":parent, "timestamp":"2025-01-01T00:00:06Z", "message":{
            "role":"toolResult", "toolCallId":call, "toolName":"read", "content":[], "isError":false, "timestamp":1.0
        }})
        .to_string()
    };
    let lines = [
        json!({"type":"session","version":3,"id":"starts","timestamp":"2025-01-01T00:00:00Z","cwd":dir.path()})
            .to_string(),
        entry("first", None, "2025-01-01T00:00:05Z", "repeat"),
        result("first-result", "first", "repeat"),
        entry("middle", Some("first-result"), "invalid-timestamp", "invalid"),
        result("middle-result", "middle", "invalid"),
        entry("last", Some("middle-result"), "2025-01-01T00:00:04Z", "repeat"),
        result("last-result", "last", "repeat"),
    ];
    std::fs::write(&path, lines.join("\n")).unwrap();
    let manager = SessionManager::open_read_only(&path.to_str().unwrap().into(), None).unwrap();
    let starts = tool_call_starts(&manager, &[]);
    assert_eq!(
        js_json::stringify_object_lossless(&starts),
        r#"{"repeat":1735689604000,"invalid":null}"#
    );
}
