//! Agent loop events, abort handling, and tool call basics.

use super::*;

#[tokio::test]
async fn agent_populates_provider_context_with_sequential_tool_metadata() {
    let mut tool = TestTool::no_args("lookup", || panic!("tool should not execute"));
    tool.label = "Look up a file".into();
    tool.description = "Search the file index".into();
    tool.parameters = serde_json::json!({"type":"object","properties":{"name":{"type":"string"}}});
    tool.execution_mode = Some(ToolExecutionMode::Sequential);
    tool.prepare_arguments = Some(Arc::new(Ok));
    let captured = Arc::new(Mutex::new(Vec::new()));
    let observed = captured.clone();
    let stream_fn: pi_agent_core::agent::StreamFn = Arc::new(move |_, request_context, _| {
        observed
            .lock()
            .unwrap()
            .push(serde_json::to_string(&request_context.tools).unwrap());
        Box::pin(async {
            let (sender, stream) = create_assistant_message_event_stream();
            sender.push(AssistantMessageEvent::Done {
                reason: pi_ai::types::DoneReason::Stop,
                message: text_assistant("done"),
            });
            Ok(stream)
        })
    });
    let stream = agent_loop(
        vec![agent_message(user("find a file"))],
        context(Vec::new(), vec![Arc::new(tool)]),
        config(),
        None,
        Some(stream_fn),
    );
    collect_events(stream).await.1.unwrap();
    assert_eq!(
        *captured.lock().unwrap(),
        [
            r#"[{"name":"lookup","label":"Look up a file","description":"Search the file index","parameters":{"type":"object","properties":{"name":{"type":"string"}}},"executionMode":"sequential"}]"#
        ]
    );
}

#[tokio::test]
async fn does_not_resume_tools_from_failed_restored_assistants() {
    for reason in [StopReason::Error, StopReason::Aborted, StopReason::Length] {
        let mut restored = tool_use(vec![AssistantContent::ToolCall(tool_call(
            "pending",
            "lookup",
            json!({}),
        ))]);
        restored.stop_reason = reason;
        let tool = TestTool::no_args("lookup", || panic!("failed assistant tools must not execute"));
        let stream = agent_loop_continue(
            context(vec![restored.into()], vec![Arc::new(tool)]),
            config(),
            None,
            Some(scripted_stream_fn(vec![Script::message(text_assistant("recovered"))])),
        )
        .unwrap();
        let (events, result) = collect_events(stream).await;
        assert!(result.is_ok());
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, AgentEvent::ToolExecutionStart { .. }))
        );
    }
}

#[tokio::test]
async fn pre_aborted_run_does_not_poll_steering_messages() {
    let polls = Arc::new(AtomicUsize::new(0));
    let polls_hook = Arc::clone(&polls);
    let queued = agent_message(user("queued"));
    let mut cfg = config();
    cfg.get_steering_messages = Some(Arc::new(move || {
        polls_hook.fetch_add(1, Ordering::SeqCst);
        let queued = queued.clone();
        Box::pin(async move { Ok(vec![queued]) })
    }));
    let controller = AbortController::new();
    controller.abort(None);
    let stream = agent_loop(
        vec![agent_message(user("start"))],
        context(Vec::new(), Vec::new()),
        cfg,
        Some(controller.signal()),
        Some(scripted_stream_fn(vec![Script::message(text_assistant("unreachable"))])),
    );

    let (_, failure) = collect_events_allowing_failure(stream).await;

    assert_eq!(failure, Some("Agent run aborted".into()));
    assert_eq!(polls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn abort_during_turn_hooks_does_not_poll_queued_steering() {
    let controller = AbortController::new();
    let hook_controller = controller.clone();
    let mut cfg = config();
    cfg.prepare_next_turn = Some(Arc::new(move |_context| {
        hook_controller.abort(None);
        Box::pin(async { Ok(None) })
    }));
    let polls = Arc::new(AtomicUsize::new(0));
    let polls_hook = Arc::clone(&polls);
    let queued = agent_message(user("queued after hooks"));
    cfg.get_steering_messages = Some(Arc::new(move || {
        let poll = polls_hook.fetch_add(1, Ordering::SeqCst);
        let queued = queued.clone();
        Box::pin(async move { if poll == 0 { Ok(Vec::new()) } else { Ok(vec![queued]) } })
    }));
    let stream = agent_loop(
        vec![agent_message(user("start"))],
        context(Vec::new(), Vec::new()),
        cfg,
        Some(controller.signal()),
        Some(scripted_stream_fn(vec![Script::message(text_assistant(
            "first response",
        ))])),
    );

    let (_, failure) = collect_events_allowing_failure(stream).await;

    assert_eq!(failure, Some("Agent run aborted".into()));
    assert_eq!(polls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn emits_events_with_agent_message_types() {
    let stream = agent_loop(
        vec![agent_message(user("Hello"))],
        context(Vec::new(), Vec::new()),
        config(),
        None,
        Some(scripted_stream_fn(vec![Script::message(text_assistant("Hi there!"))])),
    );
    let (events, result) = collect_events(stream).await;
    let messages = result.unwrap();
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[0].role(), "user");
    assert_eq!(messages[1].role(), "assistant");
    let types = event_types(&events);
    for expected in [
        "agent_start",
        "turn_start",
        "message_start",
        "message_end",
        "turn_end",
        "agent_end",
    ] {
        assert!(types.contains(&expected), "missing {expected} in {types:?}");
    }
}

#[tokio::test]
async fn terminalizes_when_stream_acquisition_ignores_abort() {
    let (started_tx, started_rx) = tokio::sync::oneshot::channel();
    let started_tx = Arc::new(Mutex::new(Some(started_tx)));
    let stream_fn: pi_agent_core::agent::StreamFn = Arc::new(move |_model, _context, _options| {
        let started_tx = Arc::clone(&started_tx);
        Box::pin(async move {
            if let Some(sender) = started_tx.lock().unwrap().take() {
                let _ = sender.send(());
            }
            std::future::pending().await
        })
    });
    let controller_signal = pi_js_compat::abort::AbortController::new();
    let signal = controller_signal.signal();
    let stream = agent_loop(
        vec![agent_message(user("Hello"))],
        context(Vec::new(), Vec::new()),
        config(),
        Some(signal.clone()),
        Some(stream_fn),
    );
    started_rx.await.unwrap();
    controller_signal.abort(None);
    let error = stream.result().await.expect_err("stream must fail");
    assert_eq!(error.message(), "Agent run aborted");
}

#[tokio::test]
async fn terminalizes_when_stream_iteration_ignores_abort() {
    let (started_tx, started_rx) = tokio::sync::oneshot::channel();
    let started_tx = Arc::new(Mutex::new(Some(started_tx)));
    let stream_fn: pi_agent_core::agent::StreamFn = Arc::new(move |_model, _context, _options| {
        let started_tx = Arc::clone(&started_tx);
        Box::pin(async move {
            if let Some(sender) = started_tx.lock().unwrap().take() {
                let _ = sender.send(());
            }
            let (sender, stream) = create_assistant_message_event_stream();
            std::mem::forget(sender);
            Ok(stream)
        })
    });
    let controller_signal = pi_js_compat::abort::AbortController::new();
    let signal = controller_signal.signal();
    let stream = agent_loop(
        vec![agent_message(user("Hello"))],
        context(Vec::new(), Vec::new()),
        config(),
        Some(signal.clone()),
        Some(stream_fn),
    );
    started_rx.await.unwrap();
    controller_signal.abort(None);
    let error = stream.result().await.expect_err("stream must fail");
    assert_eq!(error.message(), "Agent run aborted");
}

#[tokio::test]
async fn resolves_naturally_exhausted_stream() {
    let response = text_assistant("done");
    let stream = agent_loop(
        vec![agent_message(user("Hello"))],
        context(Vec::new(), Vec::new()),
        config(),
        None,
        Some(scripted_stream_fn(vec![Script::message(response.clone())])),
    );
    let (_, result) = collect_events(stream).await;
    let messages = result.unwrap();
    assert_eq!(messages.len(), 2);
    let mut reply = messages[1].as_assistant().expect("assistant reply").clone();
    reply.request_prefix_hash = None;
    assert_eq!(reply, response);
}

#[tokio::test]
async fn preserves_next_rejection_without_cleanup() {
    let stream_fn: pi_agent_core::agent::StreamFn = Arc::new(|model, _context, _options| {
        Box::pin(async move {
            let (sender, stream) = create_assistant_message_event_stream();
            let _ = model;
            sender.fail(pi_ai::utils::event_stream::StreamFailure::new("next failed"));
            Ok(stream)
        })
    });
    let stream = agent_loop(
        vec![agent_message(user("Hello"))],
        context(Vec::new(), Vec::new()),
        config(),
        None,
        Some(stream_fn),
    );
    let error = stream.result().await.expect_err("stream must fail");
    assert_eq!(error.message(), "next failed");
}

#[tokio::test]
async fn handles_custom_message_types_via_convert_to_llm() {
    let notification = AgentMessage::Custom(
        json!({"role": "notification", "text": "This is a notification", "timestamp": 1000})
            .as_object()
            .cloned()
            .unwrap(),
    );
    let converted = Arc::new(Mutex::new(Vec::new()));
    let converted_hook = Arc::clone(&converted);
    let mut cfg = config();
    cfg.convert_to_llm = Arc::new(move |messages| {
        let converted_hook = Arc::clone(&converted_hook);
        Box::pin(async move {
            let messages: Vec<pi_ai::types::Message> = messages
                .into_iter()
                .filter_map(|message| match message {
                    AgentMessage::User(message) => Some(pi_ai::types::Message::User(message)),
                    AgentMessage::Assistant(message) => Some(pi_ai::types::Message::Assistant(message)),
                    AgentMessage::ToolResult(message) => Some(pi_ai::types::Message::ToolResult(message)),
                    AgentMessage::Custom(_) => None,
                })
                .collect();
            *converted_hook.lock().unwrap() = messages.clone();
            Ok(messages)
        })
    });
    let stream = agent_loop(
        vec![agent_message(user("Hello"))],
        context(vec![notification], Vec::new()),
        cfg,
        None,
        Some(scripted_stream_fn(vec![Script::message(text_assistant("Response"))])),
    );
    let (_, result) = collect_events(stream).await;
    result.unwrap();
    let converted = converted.lock().unwrap();
    assert_eq!(converted.len(), 1);
    assert!(matches!(converted[0], pi_ai::types::Message::User(_)));
}

#[tokio::test]
async fn applies_transform_context_before_convert_to_llm() {
    let mut cfg = config();
    let transformed_len = Arc::new(AtomicUsize::new(0));
    let converted_len = Arc::new(AtomicUsize::new(0));
    let transformed_hook = Arc::clone(&transformed_len);
    let converted_hook = Arc::clone(&converted_len);
    cfg.transform_context = Some(Arc::new(move |messages, _signal| {
        let transformed_hook = Arc::clone(&transformed_hook);
        Box::pin(async move {
            let pruned: Vec<AgentMessage> = messages
                .into_iter()
                .rev()
                .take(2)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect();
            transformed_hook.store(pruned.len(), Ordering::SeqCst);
            Ok(pruned)
        })
    }));
    cfg.convert_to_llm = Arc::new(move |messages| {
        let converted_hook = Arc::clone(&converted_hook);
        Box::pin(async move {
            converted_hook.store(messages.len(), Ordering::SeqCst);
            Ok(messages
                .into_iter()
                .filter_map(|message| match message {
                    AgentMessage::User(message) => Some(pi_ai::types::Message::User(message)),
                    AgentMessage::Assistant(message) => Some(pi_ai::types::Message::Assistant(message)),
                    AgentMessage::ToolResult(message) => Some(pi_ai::types::Message::ToolResult(message)),
                    AgentMessage::Custom(_) => None,
                })
                .collect())
        })
    });
    let existing = vec![
        agent_message(user("old message 1")),
        AgentMessage::Assistant(Box::new(text_assistant("old response 1"))),
        agent_message(user("old message 2")),
        AgentMessage::Assistant(Box::new(text_assistant("old response 2"))),
    ];
    let stream = agent_loop(
        vec![agent_message(user("new message"))],
        context(existing, Vec::new()),
        cfg,
        None,
        Some(scripted_stream_fn(vec![Script::message(text_assistant("Response"))])),
    );
    collect_events(stream).await.1.unwrap();
    assert_eq!(transformed_len.load(Ordering::SeqCst), 2);
    assert_eq!(converted_len.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn handles_tool_calls_and_results() {
    let executed = Arc::new(Mutex::new(Vec::<String>::new()));
    let executed_hook = Arc::clone(&executed);
    let started_at = Arc::new(Mutex::new(None::<f64>));
    let started_hook = Arc::clone(&started_at);
    let mut tool = TestTool::new("echo", move |_id, params| {
        let value = fixture_string(&params["value"]);
        executed_hook.lock().unwrap().push(value.clone());
        text_result(format!("echoed: {value}"))
    });
    tool.execute = {
        let started_hook = Arc::clone(&started_hook);
        let executed_hook = Arc::clone(&executed);
        Arc::new(move |_id, params, _signal, _on_update| {
            let value = fixture_string(&params["value"]);
            executed_hook.lock().unwrap().push(value.clone());
            let started_hook = Arc::clone(&started_hook);
            Box::pin(async move {
                *started_hook.lock().unwrap() = Some(42.0);
                Ok(text_result(format!("echoed: {value}")))
            })
        })
    };
    let stream = agent_loop(
        vec![agent_message(user("echo something"))],
        context(Vec::new(), vec![Arc::new(tool)]),
        config(),
        None,
        Some(scripted_stream_fn(vec![
            Script::message(tool_use(vec![AssistantContent::ToolCall(tool_call(
                "tool-1",
                "echo",
                json!({"value": "hello"}),
            ))])),
            Script::message(text_assistant("done")),
        ])),
    );
    let (events, result) = collect_events(stream).await;
    result.unwrap();
    assert_eq!(*executed.lock().unwrap(), vec!["hello".to_owned()]);
    let start = events
        .iter()
        .find_map(|event| match event {
            AgentEvent::ToolExecutionStart { started_at, .. } => Some(*started_at),
            _ => None,
        })
        .expect("tool_execution_start");
    let end = events
        .iter()
        .find_map(|event| match event {
            AgentEvent::ToolExecutionEnd {
                is_error,
                started_at: end_started,
                finished_at,
                ..
            } => Some((*is_error, *end_started, *finished_at)),
            _ => None,
        })
        .expect("tool_execution_end");
    assert!(!end.0);
    assert_eq!(end.1, start);
    assert!(end.2 >= end.1);
}

#[tokio::test]
async fn marks_returned_tool_results_with_is_error_as_failed() {
    let mut tool = TestTool::new("echo", |_id, params| {
        let value = fixture_string(&params["value"]);
        AgentToolResult {
            is_error: Some(true),
            ..text_result(format!("failed: {value}"))
        }
    });
    tool.parameters = serde_json::json!({"type": "object", "properties": {"value": {"type": "string"}}});
    let stream = agent_loop(
        vec![agent_message(user("echo something"))],
        context(Vec::new(), vec![Arc::new(tool)]),
        config(),
        None,
        Some(scripted_stream_fn(vec![
            Script::message(tool_use(vec![AssistantContent::ToolCall(tool_call(
                "tool-1",
                "echo",
                json!({"value": "boom"}),
            ))])),
            Script::message(text_assistant("done")),
        ])),
    );
    let (events, _) = collect_events(stream).await;
    let end = events
        .iter()
        .find_map(|event| match event {
            AgentEvent::ToolExecutionEnd { is_error, result, .. } => Some((*is_error, result.clone())),
            _ => None,
        })
        .expect("tool_execution_end");
    assert!(end.0);
    assert_eq!(
        end.1.content,
        vec![TextOrImageContent::Text(TextContent::new("failed: boom"))]
    );
}

#[tokio::test]
async fn executes_mutated_before_tool_call_args_without_revalidation() {
    let executed = Arc::new(Mutex::new(Vec::<JsValue>::new()));
    let executed_hook = Arc::clone(&executed);
    let mut tool = TestTool::new("echo", move |_id, params| {
        executed_hook.lock().unwrap().push(params);
        text_result("ok")
    });
    tool.parameters = serde_json::json!({"type": "object", "properties": {"value": {"type": "string"}}});
    let mut cfg = config();
    cfg.before_tool_call = Some(Arc::new(|ctx, _signal| {
        Box::pin(async move {
            ctx.set_args(json!({"value": 123}));
            Ok(None)
        })
    }));
    let stream = agent_loop(
        vec![agent_message(user("echo"))],
        context(Vec::new(), vec![Arc::new(tool)]),
        cfg,
        None,
        Some(scripted_stream_fn(vec![
            Script::message(tool_use(vec![AssistantContent::ToolCall(tool_call(
                "tool-1",
                "echo",
                json!({"value": "hello"}),
            ))])),
            Script::message(text_assistant("done")),
        ])),
    );
    let (events, _) = collect_events(stream).await;
    assert_eq!(*executed.lock().unwrap(), vec![json!({"value": 123})]);
    let start_args = events
        .iter()
        .find_map(|event| match event {
            AgentEvent::ToolExecutionStart { args, .. } => Some(args.clone()),
            _ => None,
        })
        .expect("tool_execution_start");
    assert_eq!(start_args, json!({"value": 123}));
}

#[tokio::test]
async fn prepares_tool_arguments_for_validation() {
    let executed = Arc::new(Mutex::new(Vec::<JsValue>::new()));
    let executed_hook = Arc::clone(&executed);
    let mut tool = TestTool::new("edit", move |_id, params| {
        executed_hook.lock().unwrap().push(params);
        text_result("edited")
    });
    tool.parameters = serde_json::json!({
        "type": "object",
        "properties": {
            "edits": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {"oldText": {"type": "string"}, "newText": {"type": "string"}},
                    "required": ["oldText", "newText"]
                }
            }
        },
        "required": ["edits"]
    });
    tool.prepare_arguments = Some(Arc::new(|args: JsValue| {
        let Some(object) = args.as_object() else {
            return Ok(args);
        };
        let (Some(old_text), Some(new_text)) = (
            object.get("oldText").and_then(JsValue::as_string),
            object.get("newText").and_then(JsValue::as_string),
        ) else {
            return Ok(args);
        };
        let mut edits = object
            .get("edits")
            .and_then(|value| value.as_array())
            .cloned()
            .unwrap_or_default();
        edits.push(json!({"oldText": old_text, "newText": new_text}));
        Ok(json!({"edits": edits}))
    }));
    let stream = agent_loop(
        vec![agent_message(user("edit something"))],
        context(Vec::new(), vec![Arc::new(tool)]),
        config(),
        None,
        Some(scripted_stream_fn(vec![
            Script::message(tool_use(vec![AssistantContent::ToolCall(tool_call(
                "tool-1",
                "edit",
                json!({"oldText": "before", "newText": "after"}),
            ))])),
            Script::message(text_assistant("done")),
        ])),
    );
    collect_events(stream).await.1.unwrap();
    assert_eq!(
        *executed.lock().unwrap(),
        vec![json!({"edits": [{"oldText": "before", "newText": "after"}]})]
    );
}

#[tokio::test]
async fn prepare_arguments_errors_become_error_tool_results_and_the_run_continues() {
    let executed = Arc::new(AtomicBool::new(false));
    let executed_hook = Arc::clone(&executed);
    let mut tool = TestTool::new("edit", move |_id, _params| {
        executed_hook.store(true, Ordering::SeqCst);
        text_result("edited")
    });
    tool.parameters = serde_json::json!({"type": "object"});
    tool.prepare_arguments = Some(Arc::new(|_args: JsValue| {
        Err(pi_agent_core::agent::ToolError::new("prepareArguments exploded"))
    }));
    let stream = agent_loop(
        vec![agent_message(user("edit something"))],
        context(Vec::new(), vec![Arc::new(tool)]),
        config(),
        None,
        Some(scripted_stream_fn(vec![
            Script::message(tool_use(vec![AssistantContent::ToolCall(tool_call(
                "tool-1",
                "edit",
                json!({"value": 1}),
            ))])),
            Script::message(text_assistant("done")),
        ])),
    );
    let (_, result) = collect_events(stream).await;
    let messages = result.unwrap();
    let tool_result = messages
        .iter()
        .find_map(|message| message.as_tool_result())
        .expect("tool result");
    assert!(!executed.load(Ordering::SeqCst));
    assert!(tool_result.is_error);
    assert_eq!(
        tool_result.content,
        vec![TextOrImageContent::Text(TextContent::new("prepareArguments exploded"))]
    );
    assert_eq!(messages.iter().filter_map(|message| message.as_assistant()).count(), 2);
}
