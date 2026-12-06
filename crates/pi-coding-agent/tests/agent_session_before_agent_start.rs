use super::*;
use pi_ai::providers::faux::FauxResponseStep;
use pi_ai::types::{UserContent, UserMessage, UserRole};
use pi_coding_agent::core::extensions::ExtensionApi;
use pi_coding_agent::core::extensions::types::{
    AgentEndEvent, BeforeAgentStartEvent, BeforeAgentStartEventResult, CustomMessageContent, CustomMessagePayload,
    ExtensionContext, HandlerError, LoadExtensionsResult,
};
use pi_js_compat::js_json::{JsString, encode_node_utf8};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use tempfile::TempDir;

#[derive(Debug)]
struct CapturedRequest {
    system_prompt: String,
    messages: String,
}

fn end_turn_response() -> pi_ai::types::AssistantMessage {
    faux_assistant_message(
        vec![
            pi_ai::providers::faux::faux_text("Done."),
            end_turn_tool_call("before-agent-start-test"),
        ],
        FauxAssistantMessageOptions {
            stop_reason: Some(pi_ai::types::StopReason::ToolUse),
            ..Default::default()
        },
    )
}

fn record_provider_request(captured: Arc<Mutex<Vec<CapturedRequest>>>) -> FauxResponseStep {
    record_provider_request_with_notify(captured, None)
}

fn record_provider_request_with_notify(
    captured: Arc<Mutex<Vec<CapturedRequest>>>,
    request_started: Option<Arc<tokio::sync::Notify>>,
) -> FauxResponseStep {
    FauxResponseStep::Factory(Arc::new(move |context, _, _, _| {
        let system_prompt = context.system_prompt.as_ref().map(encode_node_utf8).unwrap_or_default();
        let messages = serde_json::to_string(&context.messages).expect("serialize provider messages");
        captured.lock().unwrap().push(CapturedRequest {
            system_prompt,
            messages,
        });
        if let Some(request_started) = &request_started {
            request_started.notify_one();
        }
        Box::pin(async { Ok(end_turn_response()) })
    }))
}

fn register_system_prompt_marker(api: &ExtensionApi, runs: Arc<AtomicUsize>, prompts: Arc<Mutex<Vec<JsString>>>) {
    api.on_before_agent_start(move |event: BeforeAgentStartEvent, _context: ExtensionContext| {
        let runs = Arc::clone(&runs);
        let prompts = Arc::clone(&prompts);
        Box::pin(async move {
            prompts.lock().unwrap().push(event.prompt.clone());
            let run = runs.fetch_add(1, Ordering::SeqCst) + 1;
            let system_prompt = pi_js_compat::js_format!("{}\n\nEXTENSION-BLOCK-{}", event.system_prompt, run);
            Ok(Some(BeforeAgentStartEventResult {
                message: None,
                system_prompt: Some(system_prompt),
            }))
        }) as pi_ai::request::BoxFuture<'static, Result<Option<BeforeAgentStartEventResult>, HandlerError>>
    })
    .expect("register before_agent_start");
}

fn assert_hook_prompts(captured: &Mutex<Vec<JsString>>, expected: &[&str]) {
    let prompts = captured.lock().unwrap();
    let actual = prompts.iter().map(encode_node_utf8).collect::<Vec<_>>();
    let expected = expected.iter().map(|prompt| (*prompt).to_owned()).collect::<Vec<_>>();
    assert_eq!(actual, expected);
}

fn assert_prompt_markers(captured: &[CapturedRequest], expected: &[&str]) {
    assert_eq!(captured.len(), expected.len());
    for (request, marker) in captured.iter().zip(expected) {
        assert!(
            request.system_prompt.contains(marker),
            "expected system prompt to contain {marker:?}, got {:?}",
            request.system_prompt
        );
    }
}

async fn fixture_with_before_agent_start(
    settings: pi_coding_agent::core::settings_manager::Settings,
    setup: impl FnOnce(&ExtensionApi) + Send + 'static,
) -> (TempDir, Fixture) {
    let cwd_dir = tempfile::tempdir().expect("extension cwd");
    let cwd = cwd_dir.path().to_string_lossy().into_owned();
    let runtime = extension_support::runtime();
    let extension_path = cwd_dir.path().join("before-agent-start.rs").display().to_string();
    let extension = extension_support::extension(&runtime, &cwd, &extension_path, setup).await;
    let extensions = LoadExtensionsResult {
        extensions: vec![extension],
        errors: Vec::new(),
        runtime,
    };
    let fixture = fixture_with_multi_agent(
        settings,
        Vec::new(),
        None,
        Some(vec!["end_turn".to_owned()]),
        FixtureOverrides {
            cwd: Some(JsString::from(cwd)),
            extensions: Some(extensions),
            ..Default::default()
        },
    )
    .await;
    fixture.session.agent().set_convert_to_llm(Arc::new(|messages| {
        Box::pin(async move { pi_agent_core::harness::messages::convert_to_llm(&messages) })
    }));
    (cwd_dir, fixture)
}

#[tokio::test]
async fn before_agent_start_keeps_one_hook_cycle_across_session_retry() {
    let settings = serde_json::from_value(json!({
        "retry": {"enabled": true, "maxRetries": 1, "baseDelayMs": 0, "provider": {"maxRetries": 0}}
    }))
    .unwrap();
    let hook_prompts = Arc::new(Mutex::new(Vec::new()));
    let extension_prompts = Arc::clone(&hook_prompts);
    let (_cwd_dir, fixture) = fixture_with_before_agent_start(settings, move |api| {
        register_system_prompt_marker(api, Arc::new(AtomicUsize::new(0)), extension_prompts);
    })
    .await;
    let failure = faux_assistant_message(
        "",
        FauxAssistantMessageOptions {
            stop_reason: Some(pi_ai::types::StopReason::Error),
            error_message: Some("upstream_error: upstream SSE stream failed".into()),
            ..Default::default()
        },
    );
    let captured = Arc::new(Mutex::new(Vec::new()));
    fixture
        .faux
        .set_responses(vec![failure.into(), record_provider_request(Arc::clone(&captured))]);
    fixture
        .session
        .prompt("retry once", PromptOptions::default())
        .await
        .unwrap();
    assert_eq!(fixture.faux.state().lock().unwrap().call_count, 2);
    assert_hook_prompts(&hook_prompts, &["retry once"]);
    assert_prompt_markers(&captured.lock().unwrap(), &["EXTENSION-BLOCK-1"]);
    fixture.session.dispose();
}

#[tokio::test]
async fn before_agent_start_applies_fresh_additions_to_custom_message_turns() {
    let runs = Arc::new(AtomicUsize::new(0));
    let extension_runs = Arc::clone(&runs);
    let hook_prompts = Arc::new(Mutex::new(Vec::new()));
    let extension_prompts = Arc::clone(&hook_prompts);
    let (_cwd_dir, fixture) = fixture_with_before_agent_start(Default::default(), move |api| {
        register_system_prompt_marker(api, extension_runs, extension_prompts);
    })
    .await;
    let captured = Arc::new(Mutex::new(Vec::new()));
    fixture.faux.set_responses(vec![
        record_provider_request(Arc::clone(&captured)),
        record_provider_request(Arc::clone(&captured)),
        record_provider_request(Arc::clone(&captured)),
    ]);

    fixture
        .session
        .send_custom_message(
            &JsString::from("note"),
            CustomMessageContent::Text("first".into()),
            true,
            None,
            Some(true),
            None,
        )
        .await
        .expect("first custom-message turn");
    fixture
        .session
        .prompt("hello", PromptOptions::default())
        .await
        .expect("ordinary prompt");
    fixture
        .session
        .send_custom_message(
            &JsString::from("note"),
            CustomMessageContent::Text("second".into()),
            true,
            None,
            Some(true),
            None,
        )
        .await
        .expect("second custom-message turn");

    assert_hook_prompts(&hook_prompts, &["", "hello", ""]);
    assert_prompt_markers(
        &captured.lock().unwrap(),
        &["EXTENSION-BLOCK-1", "EXTENSION-BLOCK-2", "EXTENSION-BLOCK-3"],
    );
    fixture.session.dispose();
}

#[tokio::test]
async fn before_agent_start_applies_fresh_additions_to_continue_and_idle_steer() {
    let runs = Arc::new(AtomicUsize::new(0));
    let extension_runs = Arc::clone(&runs);
    let hook_prompts = Arc::new(Mutex::new(Vec::new()));
    let extension_prompts = Arc::clone(&hook_prompts);
    let (_cwd_dir, fixture) = fixture_with_before_agent_start(Default::default(), move |api| {
        register_system_prompt_marker(api, extension_runs, extension_prompts);
    })
    .await;
    let captured = Arc::new(Mutex::new(Vec::new()));
    let idle_request_started = Arc::new(tokio::sync::Notify::new());
    fixture.faux.set_responses(vec![
        record_provider_request(Arc::clone(&captured)),
        record_provider_request_with_notify(Arc::clone(&captured), Some(Arc::clone(&idle_request_started))),
    ]);
    fixture.session.agent().append_message(AgentMessage::User(UserMessage {
        role: UserRole::Tag,
        content: UserContent::Text("restored request".into()),
        input_source: None,
        provider_native: None,
        timestamp: 1.0,
    }));

    fixture.session.continue_run().await.expect("continue restored request");
    fixture
        .session
        .steer("steer while idle", Some(&[]))
        .await
        .expect("start idle steering run");
    tokio::time::timeout(std::time::Duration::from_secs(5), idle_request_started.notified())
        .await
        .expect("idle steering provider request starts");
    fixture.session.agent().wait_for_idle().await;

    assert_hook_prompts(&hook_prompts, &["", ""]);
    assert_prompt_markers(&captured.lock().unwrap(), &["EXTENSION-BLOCK-1", "EXTENSION-BLOCK-2"]);
    fixture.session.dispose();
}

#[tokio::test]
async fn before_agent_start_message_joins_one_at_a_time_idle_steering_request() {
    let settings = pi_js_compat::js_json::from_value(&pi_js_compat::js_json!({
        "steeringMode": "one-at-a-time"
    }))
    .expect("one-at-a-time settings");
    let hook_prompts = Arc::new(Mutex::new(Vec::<JsString>::new()));
    let extension_hook_prompts = Arc::clone(&hook_prompts);
    let (_cwd_dir, fixture) = fixture_with_before_agent_start(settings, move |api| {
        api.on_before_agent_start(move |event: BeforeAgentStartEvent, _context: ExtensionContext| {
            let hook_prompts = Arc::clone(&extension_hook_prompts);
            Box::pin(async move {
                hook_prompts.lock().unwrap().push(event.prompt.clone());
                let result = if event.prompt.is_empty() {
                    Some(BeforeAgentStartEventResult {
                        message: Some(CustomMessagePayload {
                            custom_type: "context".into(),
                            content: CustomMessageContent::Text("Context for the steered request".into()),
                            display: false,
                            details: None,
                        }),
                        system_prompt: None,
                    })
                } else {
                    None
                };
                Ok(result)
            })
                as pi_ai::request::BoxFuture<'static, Result<Option<BeforeAgentStartEventResult>, HandlerError>>
        })
        .expect("register before_agent_start");
    })
    .await;
    let captured = Arc::new(Mutex::new(Vec::new()));
    let idle_request_started = Arc::new(tokio::sync::Notify::new());
    fixture.faux.set_responses(vec![
        record_provider_request(Arc::clone(&captured)),
        record_provider_request_with_notify(Arc::clone(&captured), Some(Arc::clone(&idle_request_started))),
    ]);

    fixture
        .session
        .prompt("First request", PromptOptions::default())
        .await
        .expect("first request");
    fixture
        .session
        .steer("Steer while idle", Some(&[]))
        .await
        .expect("idle steering run");
    tokio::time::timeout(std::time::Duration::from_secs(5), idle_request_started.notified())
        .await
        .expect("idle steering provider request starts");
    fixture.session.agent().wait_for_idle().await;

    let captured = captured.lock().unwrap();
    assert_hook_prompts(&hook_prompts, &["First request", ""]);
    assert_eq!(captured.len(), 2);
    assert!(
        captured[1].messages.contains("Steer while idle"),
        "steering request did not contain its user message: {}",
        captured[1].messages
    );
    assert!(
        captured[1].messages.contains("Context for the steered request"),
        "steered request omitted hook context: {}",
        captured[1].messages
    );
    drop(captured);
    fixture.session.dispose();
}

#[tokio::test]
async fn before_agent_start_applies_fresh_additions_to_agent_end_follow_up() {
    let runs = Arc::new(AtomicUsize::new(0));
    let extension_runs = Arc::clone(&runs);
    let hook_prompts = Arc::new(Mutex::new(Vec::new()));
    let extension_prompts = Arc::clone(&hook_prompts);
    let session_cell = Arc::new(Mutex::new(None::<AgentSession>));
    let extension_session_cell = Arc::clone(&session_cell);
    let queued = Arc::new(AtomicBool::new(false));
    let extension_queued = Arc::clone(&queued);
    let (_cwd_dir, fixture) = fixture_with_before_agent_start(Default::default(), move |api| {
        register_system_prompt_marker(api, extension_runs, extension_prompts);
        api.on_agent_end(move |_event: AgentEndEvent, _context: ExtensionContext| {
            let session_cell = Arc::clone(&extension_session_cell);
            let queued = Arc::clone(&extension_queued);
            Box::pin(async move {
                if !queued.swap(true, Ordering::SeqCst) {
                    let session = session_cell.lock().unwrap().clone().expect("session initialized");
                    session
                        .follow_up("Queued correction", Some(&[]))
                        .await
                        .map_err(|error| HandlerError::new(error.message().clone()))?;
                }
                Ok(None)
            }) as pi_ai::request::BoxFuture<'static, Result<Option<()>, HandlerError>>
        })
        .expect("register agent_end");
    })
    .await;
    *session_cell.lock().unwrap() = Some(fixture.session.clone());
    let captured = Arc::new(Mutex::new(Vec::new()));
    fixture.faux.set_responses(vec![
        record_provider_request(Arc::clone(&captured)),
        record_provider_request(Arc::clone(&captured)),
    ]);

    fixture
        .session
        .prompt("First request", PromptOptions::default())
        .await
        .expect("initial turn and queued follow-up");
    fixture.session.agent().wait_for_idle().await;

    assert_hook_prompts(&hook_prompts, &["First request", ""]);
    assert_prompt_markers(&captured.lock().unwrap(), &["EXTENSION-BLOCK-1", "EXTENSION-BLOCK-2"]);
    fixture.session.dispose();
}
