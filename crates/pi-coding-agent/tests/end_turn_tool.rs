//! Port of `packages/coding-agent/test/end-turn-tool.test.ts`.

use crate::shared_oracle as oracle;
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
    assert_eq!(
        PROMPT_GUIDELINES[2],
        "Private thinking is never shown to the user. When responding to the user, write the reply as assistant text before calling end_turn."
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
async fn context_abort_and_update_arguments_do_not_change_the_frozen_result() {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    let mut source = oracle::TsOracle::spawn(
        "coding-agent-end-turn-oracle.ts",
        "packages/coding-agent/src/core/tools/end-turn.ts",
    );
    let expected = source.request(&pi_js_compat::js_json!({"id": 2, "operation": "abort-independent"}));
    assert_eq!(expected["ok"], pi_js_compat::js_json!(true));
    assert_eq!(expected["output"]["updates"], pi_js_compat::js_json!([]));
    let updates = Arc::new(AtomicUsize::new(0));
    let counter = updates.clone();
    let callback: pi_agent_core::AgentToolUpdateCallback = Arc::new(move |_| {
        counter.fetch_add(1, Ordering::SeqCst);
        Err(pi_agent_core::ToolError::new("source must not invoke this callback"))
    });
    let result = EndTurnTool::new()
        .execute(
            "unused".into(),
            pi_js_compat::js_json!({"reason": " finished "}),
            Some(pi_js_compat::abort::AbortSignal::abort(None)),
            Some(callback),
            None,
            None,
        )
        .await
        .unwrap();
    assert_eq!(js_json::to_value(&result).unwrap(), expected["output"]["result"]);
    assert_eq!(updates.load(Ordering::SeqCst), 0);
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
        "Cannot end the main turn without a visible reply to the latest user prompt. Private thinking is never shown. When responding to the user, write the reply as assistant text before calling end_turn."
    );
}

#[tokio::test]
async fn accepts_signed_public_narration_after_the_latest_user_prompt() {
    let mut narration = ThinkingContent::new("Visible signed answer");
    narration.thinking_signature = Some("Eg0KC0IJbmFycmF0aW9u".to_owned());
    let context = context_with_messages(vec![
        user_message("Question"),
        assistant_message(vec![AssistantContent::Thinking(narration)]),
    ])
    .await;
    let result = EndTurnTool::new()
        .execute(
            "end-public".into(),
            pi_js_compat::js_json!({ "reason": "Answered" }),
            None,
            None,
            Some(context),
            None,
        )
        .await
        .expect("signed narration is public assistant text");
    assert_eq!(result.terminate, Some(true));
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

#[tokio::test]
async fn raw_reasons_match_the_frozen_end_turn_result_without_normalization() {
    let cases = js_json::parse_lossless(
        r#"[{"reason":" before-\ud800-after "},{"reason":"\udfff"},{"reason":"pair-\ud83d\ude00"}]"#,
    )
    .unwrap();
    let mut source = oracle::TsOracle::spawn(
        "coding-agent-end-turn-oracle.ts",
        "packages/coding-agent/src/core/tools/end-turn.ts",
    );
    let expected = source.request(&pi_js_compat::js_json!({"id": 1, "cases": cases}));
    assert_eq!(expected["ok"], pi_js_compat::js_json!(true));
    let cases = cases.as_array().unwrap();
    let results = expected["output"].as_array().unwrap();
    assert_eq!(cases.len(), results.len());
    for (params, expected) in cases.iter().zip(results) {
        let result = EndTurnTool::new()
            .execute(
                "raw-reason".into(),
                params.clone(),
                None,
                None,
                Some(context().await),
                None,
            )
            .await
            .expect("native reason must execute");
        assert_eq!(js_json::to_value(&result).unwrap(), *expected);
    }
}
