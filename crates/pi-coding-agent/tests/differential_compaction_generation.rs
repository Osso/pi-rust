//! Frozen injected-stream request/result contracts; no live provider access.
use super::differential_compaction::TsOracle;

use pi_agent_core::agent::{AgentMessage, StreamFn};
use pi_ai::types::{AssistantContent, AssistantMessage, Model, ProviderEnv, ProviderHeaders, StopReason, ToolCall};
use pi_coding_agent::core::compaction::branch_summarization::{GenerateBranchSummaryOptions, generate_branch_summary};
use pi_coding_agent::core::compaction::{
    CompactionPreparation, CompactionSummaryOptions, DEFAULT_COMPACTION_SETTINGS, GenerateSummaryOptions,
    MaterializeCompactionSummaryOptions, MaterializeCompactionSummaryResult, compact, create_file_ops,
    generate_summary, materialize_compaction_summary,
};
use pi_coding_agent::core::session_manager::SessionEntry;
use pi_js_compat::js_json::{JsObject, JsString, JsValue};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

fn model() -> Model {
    serde_json::from_value(json!({
        "id": "fixture", "name": "Fixture", "api": "faux", "provider": "faux",
        "baseUrl": "https://example.invalid", "reasoning": false, "input": ["text"],
        "cost": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0},
        "contextWindow": 100000, "maxTokens": 8192
    }))
    .expect("fixture model")
}
fn user() -> AgentMessage {
    user_with_text("Inspect src/lib.rs")
}
fn user_with_text(text: &str) -> AgentMessage {
    serde_json::from_value(json!({"role": "user", "content": text, "timestamp": 0})).unwrap()
}
fn read_tool_call() -> AgentMessage {
    let mut arguments = JsObject::new();
    arguments.insert(JsString::from("path"), JsValue::String(JsString::from("package.json")));
    let mut message = response("");
    message.content = vec![AssistantContent::ToolCall(ToolCall::new("read-1", "read", arguments))];
    AgentMessage::Assistant(Box::new(message))
}
fn message_entry(id: &str, parent_id: Option<&str>, message: AgentMessage) -> SessionEntry {
    serde_json::from_value(json!({
        "type": "message",
        "id": id,
        "parentId": parent_id,
        "timestamp": "2026-01-01T00:00:00.000Z",
        "message": message,
    }))
    .expect("session message entry")
}
fn entry() -> SessionEntry {
    serde_json::from_value(json!({"type": "message", "id": "history", "parentId": null,
        "timestamp": "2026-01-01T00:00:00.000Z", "message": user()}))
    .unwrap()
}
fn response(text: &str) -> AssistantMessage {
    let mut response = AssistantMessage::empty("faux", "faux", "fixture", 0.0);
    response.content = vec![pi_ai::types::AssistantContent::Text(pi_ai::types::TextContent::new(
        text,
    ))];
    response.usage.input = 10.0;
    response.usage.output = 3.0;
    response.usage.total_tokens = 13.0;
    response.stop_reason = StopReason::Stop;
    response
}
fn headers() -> ProviderHeaders {
    [("x-fixture".to_owned(), Some("yes".into()))].into()
}
fn env() -> ProviderEnv {
    [("FIXTURE_ENV".to_owned(), "value".into())].into()
}
fn stream(responses: Vec<AssistantMessage>, requests: Arc<Mutex<Vec<Value>>>) -> StreamFn {
    let responses = Arc::new(Mutex::new(VecDeque::from(responses)));
    Arc::new(move |model, context, options| {
        let mut context = serde_json::to_value(context).unwrap();
        for message in context["messages"].as_array_mut().expect("request messages") {
            message["timestamp"] = json!(0);
        }
        let mut captured_options = json!({
            "apiKey": options.stream.request.api_key,
            "headers": options.stream.request.headers,
            "env": options.stream.request.env,
            "maxTokens": options.stream.max_tokens.map(pi_js_compat::number::js_number_value),
            "cacheRetention": options.stream.cache_retention,
        });
        if let Some(session_id) = options.stream.session_id {
            captured_options["sessionId"] = json!(session_id);
        }
        requests
            .lock()
            .unwrap()
            .push(json!({"model": model, "context": context, "options": captured_options}));
        let message = responses.lock().unwrap().pop_front().expect("scripted response");
        Box::pin(async move {
            let (sender, stream) = pi_ai::utils::event_stream::create_assistant_message_event_stream();
            sender.push(pi_ai::types::AssistantMessageEvent::Done {
                reason: pi_ai::types::DoneReason::Stop,
                message,
            });
            Ok(stream)
        })
    })
}
fn outcome<T: Serialize, E: std::fmt::Display>(result: Result<T, E>) -> Value {
    match result {
        Ok(value) => json!({"ok": true, "value": value}),
        Err(error) => json!({"ok": false, "error": {"name": "Error", "message": error.to_string()}}),
    }
}
fn oracle() -> TsOracle {
    TsOracle::spawn("coding-agent-compaction-oracle.ts", "packages/coding-agent/src")
}
fn compare(oracle: &mut TsOracle, request: Value, result: Value, requests: &Arc<Mutex<Vec<Value>>>) {
    let expected = oracle.request(&request);
    assert_eq!(expected["ok"], true, "oracle: {expected}");
    let actual = json!({"result": result, "requests": *requests.lock().unwrap()});
    assert_eq!(actual, expected["output"], "request: {request}");
}

#[tokio::test]
async fn branch_generation_matches_frozen_result_and_instruction_truthiness() {
    let mut oracle = oracle();
    let model = model();
    for (instructions, replace, reason, text) in [
        (None, false, StopReason::Stop, "summary"),
        (Some(""), true, StopReason::Stop, "summary"),
        (Some(""), false, StopReason::Stop, "summary"),
        (Some("focus"), true, StopReason::Stop, "summary"),
        (Some("focus"), false, StopReason::Stop, "summary"),
        (None, false, StopReason::Stop, " \u{feff} "),
        (None, false, StopReason::Aborted, ""),
        (None, false, StopReason::Error, ""),
    ] {
        let entries = vec![entry()];
        let mut response = response(text);
        response.stop_reason = reason;
        let requests = Arc::new(Mutex::new(Vec::new()));
        let stream = stream(vec![response.clone()], requests.clone());
        let instructions = instructions.map(JsString::from);
        let result = generate_branch_summary(
            &entries,
            &GenerateBranchSummaryOptions {
                model: &model,
                api_key: Some("fixture-key".into()),
                headers: Some(headers()),
                env: Some(env()),
                session_id: Some("fixture-session".into()),
                signal: None,
                custom_instructions: instructions.as_ref(),
                replace_instructions: replace,
                reserve_tokens: Some(1000.0),
                stream_fn: Some(&stream),
            },
        )
        .await;
        compare(
            &mut oracle,
            json!({"id": 1, "module": "core/compaction/branch-summarization.ts", "operation": "generation", "kind": "branch",
            "entries": entries, "model": model, "responses": [response], "customInstructions": instructions,
            "replaceInstructions": replace, "sessionId": "fixture-session"}),
            outcome(result),
            &requests,
        );
    }
}

#[tokio::test]
async fn branch_generation_matches_frozen_no_content_file_lists() {
    let mut oracle = oracle();
    let mut model = model();
    model.context_window = 1_001.0;
    let entries = vec![
        message_entry("read", None, read_tool_call()),
        message_entry("large", Some("read"), user_with_text(&"x".repeat(16_000))),
    ];
    let requests = Arc::new(Mutex::new(Vec::new()));
    let stream = stream(Vec::new(), Arc::clone(&requests));
    let result = generate_branch_summary(
        &entries,
        &GenerateBranchSummaryOptions {
            model: &model,
            api_key: Some("fixture-key".into()),
            headers: Some(headers()),
            env: Some(env()),
            session_id: Some("fixture-session".into()),
            signal: None,
            custom_instructions: None,
            replace_instructions: false,
            reserve_tokens: Some(1_000.0),
            stream_fn: Some(&stream),
        },
    )
    .await;

    compare(
        &mut oracle,
        json!({"id": 1, "module": "core/compaction/branch-summarization.ts", "operation": "generation", "kind": "branch",
        "entries": entries, "model": model, "responses": [], "customInstructions": null,
        "replaceInstructions": false, "sessionId": "fixture-session"}),
        outcome(result),
        &requests,
    );
}

#[tokio::test]
async fn summary_generation_matches_frozen_guidance_focus_and_empty_errors() {
    let mut oracle = oracle();
    let model = model();
    for (custom, previous, text) in [
        (None, None, "summary"),
        (Some(" \u{feff} focus \n"), Some("prior"), "summary"),
        (Some(" \u{feff} "), Some(""), "summary"),
        (None, None, " \u{feff} "),
    ] {
        let messages = vec![user()];
        let response = response(text);
        let requests = Arc::new(Mutex::new(Vec::new()));
        let stream = stream(vec![response.clone()], requests.clone());
        let custom = custom.map(JsString::from);
        let previous = previous.map(JsString::from);
        let result = generate_summary(&GenerateSummaryOptions {
            current_messages: &messages,
            model: &model,
            reserve_tokens: 1000.0,
            api_key: Some("fixture-key".into()),
            headers: Some(headers()),
            env: Some(env()),
            session_id: Some("fixture-session".into()),
            signal: None,
            custom_instructions: custom.as_ref(),
            previous_summary: previous.as_ref(),
            thinking_level: None,
            stream_fn: Some(&stream),
        })
        .await;
        compare(
            &mut oracle,
            json!({"id": 1, "module": "core/compaction/compaction.ts", "operation": "generation", "kind": "summary",
            "messages": messages, "model": model, "responses": [response], "customInstructions": custom,
            "previousSummary": previous, "sessionId": "fixture-session"}),
            outcome(result),
            &requests,
        );
    }
}

#[tokio::test]
async fn materialization_matches_frozen_checkpoints_requests_and_outcomes() {
    let mut oracle = oracle();
    let model = model();
    for (checkpoint, reason, text) in [
        (true, StopReason::Stop, "summary"),
        (true, StopReason::Aborted, ""),
        (true, StopReason::Stop, " \u{feff} "),
        (false, StopReason::Stop, "summary"),
    ] {
        let mut entry = json!({"type": "compaction", "id": "checkpoint", "parentId": null,
            "timestamp": "2026-01-01T00:00:00.000Z", "summary": "checkpoint summary", "tokensBefore": 10000,
            "firstKeptEntryId": "kept"});
        if checkpoint {
            entry["providerNative"] =
                json!({"provider": "faux", "api": "faux", "format": "openai.responses.input", "value": []});
        }
        let entry: pi_coding_agent::core::session_manager::CompactionEntry = serde_json::from_value(entry).unwrap();
        let mut response = response(text);
        response.stop_reason = reason;
        let requests = Arc::new(Mutex::new(Vec::new()));
        let stream = stream(vec![response.clone()], requests.clone());
        let result = materialize_compaction_summary(
            &entry,
            &model,
            &MaterializeCompactionSummaryOptions {
                reserve_tokens: 1000.0,
                api_key: Some("fixture-key".into()),
                headers: Some(headers()),
                env: Some(env()),
                signal: None,
                stream_fn: Some(&stream),
                session_id: Some("fixture-session".into()),
            },
        )
        .await
        .map(|result| match result {
            MaterializeCompactionSummaryResult::Aborted => json!({"aborted": true}),
            MaterializeCompactionSummaryResult::Summary(summary) => json!({"aborted": false, "summary": summary}),
        });
        compare(
            &mut oracle,
            json!({"id": 1, "module": "core/compaction/compaction.ts", "operation": "generation", "kind": "materialize",
            "entry": entry, "model": model, "responses": [response], "sessionId": "fixture-session"}),
            outcome(result),
            &requests,
        );
    }
}

#[tokio::test]
async fn split_compaction_matches_frozen_request_and_result_shapes() {
    let mut oracle = oracle();
    let model = model();
    for (history, prefix, text) in [
        (true, true, "summary"),
        (false, true, "summary"),
        (true, false, "summary"),
        (true, true, " \u{feff} "),
    ] {
        let preparation = CompactionPreparation {
            first_kept_entry_id: "kept".into(),
            messages_to_summarize: if history { vec![user()] } else { Vec::new() },
            turn_prefix_messages: if prefix { vec![user()] } else { Vec::new() },
            is_split_turn: prefix,
            tokens_before: 10000.0,
            previous_summary: None,
            file_ops: create_file_ops(),
            settings: pi_coding_agent::core::compaction::CompactionSettings {
                reserve_tokens: 1000.0,
                ..DEFAULT_COMPACTION_SETTINGS
            },
        };
        let mut responses = Vec::new();
        if history {
            responses.push(response("history summary"));
        }
        if prefix {
            responses.push(response(text));
        }
        let requests = Arc::new(Mutex::new(Vec::new()));
        let stream = stream(responses.clone(), requests.clone());
        let instructions = JsString::from("  preserve pending questions  ");
        let result = compact(
            &preparation,
            &model,
            &CompactionSummaryOptions {
                model: &model,
                api_key: Some("fixture-key".into()),
                headers: Some(headers()),
                env: Some(env()),
                custom_instructions: Some(&instructions),
                signal: None,
                thinking_level: None,
                stream_fn: Some(&stream),
                session_id: Some("fixture-session".into()),
            },
        )
        .await
        .map(|mut result| {
            result.duration_ms = Some(0.0);
            result
        });
        compare(
            &mut oracle,
            json!({"id": 1, "module": "core/compaction/compaction.ts", "operation": "generation", "kind": "compact",
            "preparation": preparation, "model": model, "responses": responses, "customInstructions": instructions,
            "sessionId": "fixture-session"}),
            outcome(result),
            &requests,
        );
    }
}
