use std::sync::Arc;

use pi_ai::models::{CreateModelsOptions, Models, MutableModels, create_models};
use pi_ai::providers::faux::{
    FauxAssistantMessageOptions, FauxModelDefinition, FauxProviderStateSnapshot, FauxResponseFactory, FauxResponseStep,
    FauxTokenSize, RegisterFauxProviderOptions, create_faux_core, faux_assistant_message, faux_provider, faux_text,
    faux_thinking, faux_tool_call,
};
use pi_ai::request::{CallbackError, SimpleStreamOptions, StreamOptions};
use pi_ai::types::{
    AssistantContent, AssistantMessage, AssistantMessageEvent, CacheRetention, Context, Message, Modality, StopReason,
    TextContent, TextOrImageContent, Tool, ToolCall, ToolResultMessage, ToolResultRole, UserContent, UserMessage,
    UserRole,
};
use serde_json::json;

#[test]
fn faux_convenience_content_and_model_name_keep_native_utf16() {
    use pi_js_compat::js_json::JsString;
    let text = JsString::from_utf16(vec![0xd800, 0x61]);
    let message = faux_assistant_message(text.clone(), Default::default());
    assert_eq!(message.content, vec![faux_text(text.clone())]);
    let core = create_faux_core(RegisterFauxProviderOptions {
        models: Some(vec![FauxModelDefinition {
            id: "raw".into(),
            name: Some(text.clone()),
            ..Default::default()
        }]),
        ..Default::default()
    });
    assert_eq!(core.get_model(None).unwrap().name, text);
}

fn context() -> Context {
    Context {
        system_prompt: None,
        messages: vec![Message::User(UserMessage {
            role: UserRole::Tag,
            content: UserContent::Text(("hi".to_owned()).into()),
            input_source: None,
            provider_native: None,
            timestamp: 1.0,
        })],
        tools: None,
    }
}

fn simple_options() -> SimpleStreamOptions {
    SimpleStreamOptions::default()
}

async fn collect(stream: &mut pi_ai::utils::event_stream::AssistantMessageEventStream) -> Vec<AssistantMessageEvent> {
    let mut events = Vec::new();
    while let Some(event) = stream.next().await {
        events.push(event.unwrap());
    }
    events
}

fn event_types(events: &[AssistantMessageEvent]) -> Vec<&'static str> {
    events
        .iter()
        .map(|event| match event {
            AssistantMessageEvent::Start { .. } => "start",
            AssistantMessageEvent::TextStart { .. } => "text_start",
            AssistantMessageEvent::TextDelta { .. } => "text_delta",
            AssistantMessageEvent::TextEnd { .. } => "text_end",
            AssistantMessageEvent::ThinkingStart { .. } => "thinking_start",
            AssistantMessageEvent::ThinkingDelta { .. } => "thinking_delta",
            AssistantMessageEvent::ThinkingEnd { .. } => "thinking_end",
            AssistantMessageEvent::ToolCallStart { .. } => "toolcall_start",
            AssistantMessageEvent::ToolCallDelta { .. } => "toolcall_delta",
            AssistantMessageEvent::ToolCallEnd { .. } => "toolcall_end",
            AssistantMessageEvent::Done { .. } => "done",
            AssistantMessageEvent::Error { .. } => "error",
        })
        .collect()
}

#[test]
fn faux_empty_model_list_and_empty_requested_id_use_default_model() {
    let core = create_faux_core(RegisterFauxProviderOptions {
        models: Some(vec![]),
        ..Default::default()
    });
    assert_eq!(core.models().len(), 1);
    assert_eq!(core.get_model(Some("")).unwrap().id, "faux-1");
}

#[tokio::test]
async fn faux_provider_registers_and_estimates_usage() {
    let faux = faux_provider(RegisterFauxProviderOptions::default());
    let models = create_models(CreateModelsOptions::default());
    models.set_provider(faux.provider.clone());
    faux.set_responses(vec![FauxResponseStep::message(faux_assistant_message(
        "hello world",
        FauxAssistantMessageOptions::default(),
    ))]);
    let model = faux.get_model(None).unwrap();
    let response = models
        .complete_simple(model, context(), simple_options())
        .await
        .unwrap();
    assert_eq!(
        response.content,
        vec![AssistantContent::Text(TextContent::new("hello world"))]
    );
    assert!(response.usage.input > 0.0);
    assert!(response.usage.output > 0.0);
    assert_eq!(
        response.usage.total_tokens,
        response.usage.input + response.usage.output
    );
    assert_eq!(faux.state().lock().unwrap().call_count, 1);
}

#[tokio::test]
async fn faux_provider_supports_thinking_text_and_tool_call_blocks() {
    let faux = faux_provider(RegisterFauxProviderOptions::default());
    let models = create_models(CreateModelsOptions::default());
    models.set_provider(faux.provider.clone());
    faux.set_responses(vec![FauxResponseStep::message(faux_assistant_message(
        vec![
            faux_thinking("think"),
            faux_tool_call(
                "echo",
                pi_js_compat::js_json::JsValue::from(serde_json::Value::Object(
                    json!({"text": "hi"}).as_object().unwrap().clone(),
                ))
                .as_object()
                .unwrap()
                .clone(),
                None,
            ),
            faux_text("done"),
        ],
        FauxAssistantMessageOptions {
            stop_reason: Some(StopReason::ToolUse),
            ..Default::default()
        },
    ))]);
    let response = models
        .complete_simple(faux.get_model(None).unwrap(), context(), simple_options())
        .await
        .unwrap();
    assert_eq!(response.content.len(), 3);
    assert_eq!(response.stop_reason, StopReason::ToolUse);
    assert!(matches!(response.content[0], AssistantContent::Thinking(_)));
    assert!(matches!(response.content[1], AssistantContent::ToolCall(_)));
    assert!(matches!(response.content[2], AssistantContent::Text(_)));
}

#[tokio::test]
async fn faux_provider_supports_multiple_models_and_model_aware_factories() {
    let faux = faux_provider(RegisterFauxProviderOptions {
        models: Some(vec![
            FauxModelDefinition {
                id: "faux-fast".to_owned(),
                name: Some("Faux Fast".into()),
                reasoning: Some(false),
                ..Default::default()
            },
            FauxModelDefinition {
                id: "faux-thinker".to_owned(),
                name: Some("Faux Thinker".into()),
                reasoning: Some(true),
                ..Default::default()
            },
        ]),
        ..Default::default()
    });
    let factory: FauxResponseFactory = Arc::new(|_context, _options, _state: FauxProviderStateSnapshot, model| {
        Box::pin(async move {
            Ok(faux_assistant_message(
                format!("{}:{}", model.id, model.reasoning),
                FauxAssistantMessageOptions::default(),
            ))
        })
    });
    faux.set_responses(vec![
        FauxResponseStep::Factory(Arc::clone(&factory)),
        FauxResponseStep::Factory(factory),
    ]);
    assert_eq!(
        faux.models.iter().map(|model| model.id.as_str()).collect::<Vec<_>>(),
        vec!["faux-fast", "faux-thinker"]
    );
    assert_eq!(faux.get_model(None).unwrap().id, "faux-fast");
    assert!(!faux.get_model(Some("faux-fast")).unwrap().reasoning);
    assert!(faux.get_model(Some("faux-thinker")).unwrap().reasoning);

    let models = create_models(CreateModelsOptions::default());
    models.set_provider(faux.provider.clone());
    let fast = models
        .complete_simple(faux.get_model(Some("faux-fast")).unwrap(), context(), simple_options())
        .await
        .unwrap();
    let thinker = models
        .complete_simple(
            faux.get_model(Some("faux-thinker")).unwrap(),
            context(),
            simple_options(),
        )
        .await
        .unwrap();
    assert_eq!(
        fast.content,
        vec![AssistantContent::Text(TextContent::new("faux-fast:false"))]
    );
    assert_eq!(
        thinker.content,
        vec![AssistantContent::Text(TextContent::new("faux-thinker:true"))]
    );
}

#[tokio::test]
async fn faux_provider_rewrites_api_provider_and_model() {
    let faux = faux_provider(RegisterFauxProviderOptions {
        api: Some("faux:test".to_owned()),
        provider: Some("faux-provider".to_owned()),
        models: Some(vec![FauxModelDefinition {
            id: "faux-model".to_owned(),
            ..Default::default()
        }]),
        ..Default::default()
    });
    faux.set_responses(vec![FauxResponseStep::message(faux_assistant_message(
        "hello",
        FauxAssistantMessageOptions::default(),
    ))]);
    let models = create_models(CreateModelsOptions::default());
    models.set_provider(faux.provider.clone());
    let response = models
        .complete_simple(faux.get_model(None).unwrap(), context(), simple_options())
        .await
        .unwrap();
    assert_eq!(response.api, "faux:test");
    assert_eq!(response.provider, "faux-provider");
    assert_eq!(response.model, "faux-model");
}

#[tokio::test]
async fn faux_provider_consumes_queued_responses_and_errors_when_exhausted() {
    let faux = faux_provider(RegisterFauxProviderOptions::default());
    let models = create_models(CreateModelsOptions::default());
    models.set_provider(faux.provider.clone());
    faux.set_responses(vec![
        FauxResponseStep::message(faux_assistant_message("first", FauxAssistantMessageOptions::default())),
        FauxResponseStep::message(faux_assistant_message("second", FauxAssistantMessageOptions::default())),
    ]);
    let model = faux.get_model(None).unwrap();
    let first = models
        .complete_simple(model.clone(), context(), simple_options())
        .await
        .unwrap();
    let second = models
        .complete_simple(model.clone(), context(), simple_options())
        .await
        .unwrap();
    let exhausted = models
        .complete_simple(model, context(), simple_options())
        .await
        .unwrap();
    assert_eq!(first.content, vec![AssistantContent::Text(TextContent::new("first"))]);
    assert_eq!(second.content, vec![AssistantContent::Text(TextContent::new("second"))]);
    assert_eq!(exhausted.stop_reason, StopReason::Error);
    assert_eq!(
        exhausted.error_message.as_ref(),
        Some(&pi_js_compat::js_json::JsString::from("No more faux responses queued"))
    );
    assert_eq!(faux.get_pending_response_count(), 0);
    assert_eq!(faux.state().lock().unwrap().call_count, 3);
}

#[tokio::test]
async fn faux_provider_can_replace_and_append_responses() {
    let faux = faux_provider(RegisterFauxProviderOptions::default());
    let models = create_models(CreateModelsOptions::default());
    models.set_provider(faux.provider.clone());
    let model = faux.get_model(None).unwrap();
    faux.set_responses(vec![FauxResponseStep::message(faux_assistant_message(
        "first",
        FauxAssistantMessageOptions::default(),
    ))]);
    assert_eq!(
        models
            .complete_simple(model.clone(), context(), simple_options())
            .await
            .unwrap()
            .content,
        vec![AssistantContent::Text(TextContent::new("first"))]
    );
    assert_eq!(faux.get_pending_response_count(), 0);

    faux.set_responses(vec![FauxResponseStep::message(faux_assistant_message(
        "second",
        FauxAssistantMessageOptions::default(),
    ))]);
    assert_eq!(faux.get_pending_response_count(), 1);
    assert_eq!(
        models
            .complete_simple(model.clone(), context(), simple_options())
            .await
            .unwrap()
            .content,
        vec![AssistantContent::Text(TextContent::new("second"))]
    );
    faux.append_responses(vec![
        FauxResponseStep::message(faux_assistant_message("third", FauxAssistantMessageOptions::default())),
        FauxResponseStep::message(faux_assistant_message("fourth", FauxAssistantMessageOptions::default())),
    ]);
    assert_eq!(faux.get_pending_response_count(), 2);
    assert_eq!(
        models
            .complete_simple(model.clone(), context(), simple_options())
            .await
            .unwrap()
            .content,
        vec![AssistantContent::Text(TextContent::new("third"))]
    );
    assert_eq!(
        models
            .complete_simple(model, context(), simple_options())
            .await
            .unwrap()
            .content,
        vec![AssistantContent::Text(TextContent::new("fourth"))]
    );
}

#[tokio::test]
async fn faux_provider_supports_async_factories_and_reports_factory_errors() {
    let faux = faux_provider(RegisterFauxProviderOptions::default());
    let models = create_models(CreateModelsOptions::default());
    models.set_provider(faux.provider.clone());
    let model = faux.get_model(None).unwrap();
    let factory: FauxResponseFactory = Arc::new(|context, _options, state: FauxProviderStateSnapshot, _model| {
        Box::pin(async move {
            Ok(faux_assistant_message(
                format!("{}:{}", context.messages.len(), state.call_count),
                FauxAssistantMessageOptions::default(),
            ))
        })
    });
    faux.set_responses(vec![FauxResponseStep::Factory(factory)]);
    let response = models
        .complete_simple(model.clone(), context(), simple_options())
        .await
        .unwrap();
    assert_eq!(response.content, vec![AssistantContent::Text(TextContent::new("1:1"))]);

    let throwing: FauxResponseFactory =
        Arc::new(|_context, _options, _state, _model| Box::pin(async { Err(CallbackError::new("boom")) }));
    faux.set_responses(vec![FauxResponseStep::Factory(throwing)]);
    let mut stream = models.stream_simple(model, context(), simple_options());
    let events = collect(&mut stream).await;
    assert_eq!(events.len(), 1);
    assert_eq!(event_types(&events), vec!["error"]);
    match &events[0] {
        AssistantMessageEvent::Error { error, .. } => {
            assert_eq!(error.stop_reason, StopReason::Error);
            assert_eq!(
                error.error_message.as_ref(),
                Some(&pi_js_compat::js_json::JsString::from("boom"))
            );
        }
        other => panic!("expected error, got {other:?}"),
    }
}

#[tokio::test]
async fn tool_metadata_and_lossless_description_reach_whole_tool_consumers() {
    use pi_ai::api::openai_responses_shared::convert_responses_tools;
    use pi_ai::utils::estimate::estimate_context_tokens;
    use pi_js_compat::js_json::{JsString, parse_lossless};
    let mut tool = Tool::new(
        "read",
        JsString::from_utf16(vec![104, 117, 109, 97, 110, 0xd800, 116, 101, 120, 116, 0xdfff]),
        json!({"type":"object"}),
    );
    let faux = faux_provider(RegisterFauxProviderOptions::default());
    for (label, execution_mode, wire, estimate, input) in [
        (
            None,
            None,
            r#"[{"name":"read","description":"human\ud800text\udfff","parameters":{"type":"object"}}]"#,
            25.0,
            23.0,
        ),
        (
            Some(JsString::from_utf16(vec![82, 101, 97, 100, 0xd800])),
            Some("sequential".into()),
            r#"[{"name":"read","label":"Read\ud800","description":"human\ud800text\udfff","parameters":{"type":"object"},"executionMode":"sequential"}]"#,
            39.0,
            36.0,
        ),
    ] {
        tool.label = label;
        tool.execution_mode = execution_mode;
        let context = Context {
            system_prompt: None,
            messages: vec![],
            tools: Some(vec![tool.clone()]),
        };
        assert_eq!(serde_json::to_string(&context.tools).unwrap(), wire);
        assert_eq!(serde_json::from_str::<Vec<Tool>>(wire).unwrap(), [tool.clone()]);
        assert_eq!(estimate_context_tokens(&context).tokens, estimate);
        faux.set_responses(vec![FauxResponseStep::message(faux_assistant_message(
            "done",
            Default::default(),
        ))]);
        let response = models_helper_complete(&faux, context).await;
        assert_eq!(response.usage.input, input);
        let mapped = convert_responses_tools(&[tool.clone()], None);
        assert_eq!(mapped[0], parse_lossless(r#"{"type":"function","name":"read","description":"human\ud800text\udfff","parameters":{"type":"object"},"strict":false}"#).unwrap());
    }
}

#[tokio::test]
async fn faux_provider_estimates_prompt_and_output_tokens_from_serialized_context() {
    let faux = faux_provider(RegisterFauxProviderOptions::default());
    faux.set_responses(vec![FauxResponseStep::message(faux_assistant_message(
        "done",
        FauxAssistantMessageOptions::default(),
    ))]);
    let tool = Tool::new(
        "echo",
        "Echo back text",
        json!({"type": "object", "properties": {"text": {"type": "string"}}}),
    );
    let prior = faux_assistant_message("prior", FauxAssistantMessageOptions::default());
    let context = Context {
        system_prompt: Some(("sys".to_owned()).into()),
        messages: vec![
            Message::User(UserMessage {
                role: UserRole::Tag,
                content: UserContent::Blocks(vec![
                    TextOrImageContent::Text(TextContent::new("hello")),
                    TextOrImageContent::Image(pi_ai::types::ImageContent::new("abcd", "image/png")),
                ]),
                input_source: None,
                provider_native: None,
                timestamp: 1.0,
            }),
            Message::Assistant(Box::new(prior)),
            Message::ToolResult(ToolResultMessage {
                role: ToolResultRole::Tag,
                tool_call_id: "tool-1".to_owned(),
                tool_name: "echo".to_owned(),
                content: vec![TextOrImageContent::Text(TextContent::new("tool out"))],
                details: None,
                is_error: false,
                timestamp: 2.0,
            }),
        ],
        tools: Some(vec![tool.clone()]),
    };
    let response = models_helper_complete(&faux, context).await;
    let prompt_text = [
        "system:sys".to_owned(),
        "user:hello\n[image:image/png:4]".to_owned(),
        "assistant:prior".to_owned(),
        "toolResult:echo\ntool out".to_owned(),
        format!("tools:{}", serde_json::to_string(&vec![tool]).unwrap()),
    ]
    .join("\n\n");
    let expected_prompt_tokens = (prompt_text.encode_utf16().count() as f64 / 4.0).ceil();
    let expected_output_tokens = (("done".encode_utf16().count()) as f64 / 4.0).ceil();
    assert_eq!(response.usage.input, expected_prompt_tokens);
    assert_eq!(response.usage.output, expected_output_tokens);
    assert_eq!(response.usage.cache_read, 0.0);
    assert_eq!(response.usage.cache_write, 0.0);
    assert_eq!(
        response.usage.total_tokens,
        expected_prompt_tokens + expected_output_tokens
    );
}

fn models_helper(faux: &pi_ai::providers::faux::FauxProviderHandle) -> pi_ai::models::ModelsCollection {
    let models = create_models(CreateModelsOptions::default());
    models.set_provider(faux.provider.clone());
    models
}

async fn models_helper_complete(
    faux: &pi_ai::providers::faux::FauxProviderHandle,
    context: Context,
) -> AssistantMessage {
    let models = models_helper(faux);
    models
        .complete_simple(faux.get_model(None).unwrap(), context, simple_options())
        .await
        .unwrap()
}

async fn abort_mid_stream(content: Vec<AssistantContent>, expected_delta: &str, forbidden_end: &str) {
    let faux = faux_provider(RegisterFauxProviderOptions {
        tokens_per_second: Some(100.0),
        token_size: Some(FauxTokenSize {
            min: Some(3.0),
            max: Some(3.0),
        }),
        ..Default::default()
    });
    let models = models_helper(&faux);
    faux.set_responses(vec![FauxResponseStep::message(faux_assistant_message(
        content,
        FauxAssistantMessageOptions {
            stop_reason: Some(StopReason::ToolUse),
            ..Default::default()
        },
    ))]);
    let signal_controller = pi_js_compat::abort::AbortController::new();
    let signal = signal_controller.signal();
    let mut stream = models.stream_simple(
        faux.get_model(None).unwrap(),
        context(),
        SimpleStreamOptions {
            stream: StreamOptions {
                request: pi_ai::request::ProviderRequestOptions {
                    signal: Some(signal.clone()),
                    ..Default::default()
                },
                ..Default::default()
            },
            ..Default::default()
        },
    );
    let mut types = Vec::new();
    let mut deltas = 0;
    while let Some(event) = stream.next().await {
        let event = event.unwrap();
        let kind = event_types(std::slice::from_ref(&event))[0];
        types.push(kind);
        if kind == expected_delta {
            deltas += 1;
            signal_controller.abort(None);
        }
    }
    assert_eq!(deltas, 1);
    assert!(types.contains(&expected_delta));
    assert!(types.contains(&"error"));
    assert!(!types.contains(&forbidden_end));
}

#[path = "faux_provider/streaming.rs"]
mod streaming;
