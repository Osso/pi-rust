//! Port of `packages/coding-agent/test/end-turn-tool.test.ts`.

use crate::shared_tool_context as tool_context;

use pi_agent_core::AgentMessage;
use pi_ai::types::{
    AssistantContent, AssistantMessage, TextContent, ThinkingContent, UserContent, UserMessage, UserRole,
};
use pi_coding_agent::core::extensions::ExtensionContext;
use pi_coding_agent::core::extensions::types::ContextTool;
use pi_coding_agent::core::tools::end_turn::{EndTurnTool, PROMPT_GUIDELINES, parameters};
use pi_js_compat::js_json;
use serde_json::json;

async fn context() -> ExtensionContext {
    let session = tool_context::in_memory_session("/repo", "session");
    tool_context::TestContextBuilder::new("/repo", session).build().await.1
}

async fn context_with_messages(messages: Vec<AgentMessage>) -> ExtensionContext {
    let session = tool_context::in_memory_session("/repo", "session");
    for message in messages {
        session.lock().unwrap().append_message(message).unwrap();
    }
    tool_context::TestContextBuilder::new("/repo", session).build().await.1
}

fn user_message(text: &str) -> AgentMessage {
    AgentMessage::User(UserMessage {
        role: UserRole::Tag,
        content: UserContent::Text(text.into()),
        input_source: None,
        provider_native: None,
        timestamp: 0.0,
    })
}

fn assistant_message(content: Vec<AssistantContent>) -> AgentMessage {
    let mut message = AssistantMessage::empty("faux", "faux", "faux-1", 0.0);
    message.content = content;
    AgentMessage::Assistant(Box::new(message))
}

#[test]
fn prompt_guideline_marks_thinking_as_private() {
    assert!(
        PROMPT_GUIDELINES
            .contains(&"Private thinking is never shown to the user; put any reply to the user in assistant text.")
    );
}

#[test]
fn schema_requires_a_reason() {
    assert_eq!(parameters()["required"], json!(["reason"]));
    assert_eq!(parameters()["properties"]["reason"]["type"], "string");
}

#[tokio::test]
async fn rejects_a_blank_reason() {
    let error = EndTurnTool::new()
        .execute(
            "end-blank".to_owned(),
            pi_js_compat::js_json!({ "reason": "  " }),
            None,
            None,
            Some(context().await),
            None,
        )
        .await
        .expect_err("blank reason must fail");
    assert_eq!(error.message, "end_turn reason must be a non-empty string");
}

#[tokio::test]
async fn terminates_with_its_required_reason() {
    let result = EndTurnTool::new()
        .execute(
            "end-valid".to_owned(),
            pi_js_compat::js_json!({ "reason": "Finished requested work" }),
            None,
            None,
            Some(context().await),
            None,
        )
        .await
        .expect("valid end_turn");

    assert_eq!(result.content.len(), 1);
    assert_eq!(
        js_json::to_value(&result.content).expect("content serializes"),
        pi_js_compat::js_json!([{ "type": "text", "text": "Turn ended: Finished requested work" }])
    );
    assert_eq!(
        result.details,
        Some(pi_js_compat::js_json!({ "reason": "Finished requested work" }))
    );
    assert_eq!(result.terminate, Some(true));
    assert_eq!(result.is_error, None);
}

#[tokio::test]
async fn rejects_thinking_only_end_turn_after_the_latest_user_prompt() {
    let context = context_with_messages(vec![
        user_message("First question"),
        assistant_message(vec![AssistantContent::Text(TextContent::new("Old answer"))]),
        user_message("Current question"),
        assistant_message(vec![AssistantContent::Thinking(ThinkingContent::new(
            "Private reasoning",
        ))]),
    ])
    .await;
    let error = EndTurnTool::new()
        .execute(
            "end-private".into(),
            pi_js_compat::js_json!({ "reason": "Done" }),
            None,
            None,
            Some(context),
            None,
        )
        .await
        .expect_err("private thinking must not count as a visible reply");
    assert_eq!(
        error.message,
        "Cannot end the main turn without a visible reply to the latest user prompt. Private thinking is never shown; write the reply as assistant text, then call end_turn again."
    );
}

/// A message as Claude sends it when the API returns its reply only as a summary in a signed thinking block.
fn narrated_message(summary: &str) -> AgentMessage {
    let mut narration = ThinkingContent::new(summary);
    narration.thinking_signature = Some("Eg0KC0IJbmFycmF0aW9u".to_owned());
    assistant_message(vec![AssistantContent::Thinking(narration)])
}

fn text_message(text: &str) -> AgentMessage {
    assistant_message(vec![AssistantContent::Text(TextContent::new(text))])
}

fn tool_result(tool_name: &str) -> AgentMessage {
    AgentMessage::ToolResult(
        js_json::from_value(&pi_js_compat::js_json!({
            "role": "toolResult", "toolCallId": "call", "toolName": tool_name,
            "content": [{ "type": "text", "text": "result" }], "isError": false, "timestamp": 0
        }))
        .unwrap(),
    )
}

async fn end_turn_after(messages: Vec<AgentMessage>) -> Result<(), String> {
    let context = context_with_messages(messages).await;
    EndTurnTool::new()
        .execute(
            "end".into(),
            pi_js_compat::js_json!({ "reason": "Answered" }),
            None,
            None,
            Some(context),
            None,
        )
        .await
        .map(|_| ())
        .map_err(|error| error.message.to_utf8().unwrap())
}

#[tokio::test]
async fn rejects_a_reply_that_arrived_only_as_a_narration_summary() {
    let rejected = Err(
        "Cannot end the main turn: your last reply arrived only as a summary in a thinking block, so the user does not get its full text. Write the complete reply as assistant text in a message without any tool call. That message ends the turn; do not call end_turn again."
            .to_owned(),
    );
    let narrated = || narrated_message("Boards cost 50 to 200 dollars; buy the small one.");
    assert_eq!(
        end_turn_after(vec![user_message("Question"), narrated()]).await,
        rejected
    );
    let after_search = vec![
        user_message("Question"),
        text_message("I will search for prices."),
        tool_result("web_search"),
        narrated(),
    ];
    assert_eq!(end_turn_after(after_search).await, rejected);
}

#[tokio::test]
async fn accepts_narration_next_to_a_text_reply() {
    let closing = || narrated_message("The question is answered.");
    let answer_then_narration = vec![
        user_message("Question"),
        tool_result("web_search"),
        text_message("Boards cost 50 to 200 dollars."),
        closing(),
    ];
    assert_eq!(end_turn_after(answer_then_narration).await, Ok(()));
    let retry = vec![
        user_message("Question"),
        closing(),
        tool_result("end_turn"),
        text_message("Boards cost 50 to 200 dollars."),
        tool_result("end_turn"),
        closing(),
    ];
    assert_eq!(end_turn_after(retry).await, Ok(()));
}

#[tokio::test]
async fn accepts_end_turn_without_a_user_prompt_in_the_branch() {
    let context = context_with_messages(vec![assistant_message(vec![AssistantContent::Text(TextContent::new(
        "Assistant-only history",
    ))])])
    .await;
    let result = EndTurnTool::new()
        .execute(
            "end-no-prompt".into(),
            pi_js_compat::js_json!({ "reason": "No prompt" }),
            None,
            None,
            Some(context),
            None,
        )
        .await
        .expect("a branch without a user prompt skips the visible-reply check");
    assert_eq!(result.terminate, Some(true));
}

#[tokio::test]
async fn accepts_textless_continuation_after_a_visible_reply() {
    let context = context_with_messages(vec![
        user_message("Question"),
        assistant_message(vec![AssistantContent::Text(TextContent::new("Visible answer"))]),
        assistant_message(Vec::new()),
    ])
    .await;
    let result = EndTurnTool::new()
        .execute(
            "end-continuation".into(),
            pi_js_compat::js_json!({ "reason": "Continuation complete" }),
            None,
            None,
            Some(context),
            None,
        )
        .await
        .expect("earlier public text in the current prompt turn is sufficient");
    assert_eq!(result.terminate, Some(true));
}
