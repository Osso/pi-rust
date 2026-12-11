//! Agent loop turn continuation and termination.

use super::*;

#[tokio::test]
async fn uses_prepare_next_turn_snapshot_before_continuing() {
    let mut tool = echo_tool_with_mode(None);
    tool.parameters = serde_json::json!({"type": "object", "properties": {"value": {"type": "string"}}});
    let prepared = Arc::new(AtomicBool::new(false));
    let prepared_hook = Arc::clone(&prepared);
    let mut cfg = config();
    cfg.prepare_next_turn = Some(Arc::new(move |turn_context| {
        let prepared_hook = Arc::clone(&prepared_hook);
        Box::pin(async move {
            if prepared_hook.swap(true, Ordering::SeqCst) {
                return Ok(None);
            }
            Ok(Some(pi_agent_core::agent::AgentLoopTurnUpdate {
                context: Some(AgentContext {
                    system_prompt: JsString::from("second prompt"),
                    messages: turn_context.context.messages.clone(),
                    tools: turn_context.context.tools.clone(),
                }),
                model: None,
                thinking_level: None,
            }))
        })
    }));
    let system_prompts = Arc::new(Mutex::new(Vec::<Option<JsString>>::new()));
    let system_prompts_hook = Arc::clone(&system_prompts);
    let stream_fn: pi_agent_core::agent::StreamFn = {
        let calls = Arc::new(AtomicUsize::new(0));
        Arc::new(move |_model, request_context, _options| {
            let call = calls.fetch_add(1, Ordering::SeqCst);
            system_prompts_hook.lock().unwrap().push(request_context.system_prompt);
            Box::pin(async move {
                let (sender, stream) = create_assistant_message_event_stream();
                if call == 0 {
                    sender.push(AssistantMessageEvent::Done {
                        reason: pi_ai::types::DoneReason::ToolUse,
                        message: tool_use(vec![AssistantContent::ToolCall(tool_call(
                            "tool-1",
                            "echo",
                            json!({"value": "hello"}),
                        ))]),
                    });
                } else {
                    sender.push(AssistantMessageEvent::Done {
                        reason: pi_ai::types::DoneReason::Stop,
                        message: text_assistant("done"),
                    });
                }
                Ok(stream)
            })
        })
    };
    let mut base = context(Vec::new(), vec![Arc::new(tool)]);
    base.system_prompt = JsString::from("first prompt");
    let stream = agent_loop(
        vec![agent_message(user("echo something"))],
        base,
        cfg,
        None,
        Some(stream_fn),
    );
    collect_events(stream).await.1.unwrap();
    let prompts = system_prompts.lock().unwrap();
    assert_eq!(prompts.len(), 2);
    assert_eq!(prompts[1].as_ref(), Some(&JsString::from("second prompt")));
}

#[tokio::test]
async fn stops_after_current_turn_when_should_stop_after_turn_returns_true() {
    let executed = Arc::new(Mutex::new(Vec::<String>::new()));
    let executed_hook = Arc::clone(&executed);
    let mut tool = echo_tool_with_mode(None);
    tool.execute = {
        let executed_hook = Arc::clone(&executed_hook);
        Arc::new(move |_id, params, _signal, _on_update| {
            let value = fixture_string(&params["value"]);
            let executed_hook = Arc::clone(&executed_hook);
            Box::pin(async move {
                executed_hook.lock().unwrap().push(value.clone());
                Ok(text_result(format!("echoed: {value}")))
            })
        })
    };
    let steering_polls = Arc::new(AtomicUsize::new(0));
    let follow_up_polls = Arc::new(AtomicUsize::new(0));
    let callback_tool_result_ids = Arc::new(Mutex::new(Vec::<String>::new()));
    let callback_context_roles = Arc::new(Mutex::new(Vec::<JsString>::new()));
    let mut cfg = config();
    register_stop_test_queue_polls(&mut cfg, &steering_polls, &follow_up_polls);
    cfg.should_stop_after_turn = {
        let callback_tool_result_ids = Arc::clone(&callback_tool_result_ids);
        let callback_context_roles = Arc::clone(&callback_context_roles);
        Some(Arc::new(move |turn_context| {
            let callback_tool_result_ids = Arc::clone(&callback_tool_result_ids);
            let callback_context_roles = Arc::clone(&callback_context_roles);
            Box::pin(async move {
                assert_eq!(turn_context.message.stop_reason, StopReason::ToolUse);
                *callback_tool_result_ids.lock().unwrap() = turn_context
                    .tool_results
                    .iter()
                    .map(|result| result.tool_call_id.clone())
                    .collect();
                *callback_context_roles.lock().unwrap() = turn_context
                    .context
                    .messages
                    .iter()
                    .map(pi_agent_core::AgentMessage::role)
                    .collect();
                Ok(true)
            })
        }))
    };
    let llm_calls = Arc::new(AtomicUsize::new(0));
    let stream_fn = stop_test_stream(&llm_calls);
    let stream = agent_loop(
        vec![agent_message(user("echo something"))],
        context(Vec::new(), vec![Arc::new(tool)]),
        cfg,
        None,
        Some(stream_fn),
    );
    let (events, result) = collect_events(stream).await;
    let messages = result.unwrap();
    assert_eq!(llm_calls.load(Ordering::SeqCst), 1);
    assert_eq!(*executed.lock().unwrap(), vec!["hello".to_owned()]);
    assert_eq!(steering_polls.load(Ordering::SeqCst), 1);
    assert_eq!(follow_up_polls.load(Ordering::SeqCst), 0);
    assert_eq!(*callback_tool_result_ids.lock().unwrap(), vec!["tool-1".to_owned()]);
    assert_eq!(
        *callback_context_roles.lock().unwrap(),
        vec!["user".to_owned(), "assistant".to_owned(), "toolResult".to_owned()]
    );
    assert_eq!(
        messages
            .iter()
            .map(pi_agent_core::AgentMessage::role)
            .collect::<Vec<_>>(),
        vec!["user", "assistant", "toolResult"]
    );
    assert_eq!(
        event_types(&events),
        vec![
            "agent_start",
            "turn_start",
            "message_start",
            "message_end",
            "model_request_start",
            "message_start",
            "message_end",
            "model_request_end",
            "tool_execution_start",
            "tool_execution_end",
            "message_start",
            "message_end",
            "turn_end",
            "agent_end",
        ]
    );
}

#[tokio::test]
async fn continues_after_assistant_text_until_terminating_tool_result() {
    let end_tool = TestTool::no_args("end_turn", || AgentToolResult {
        terminate: Some(true),
        ..text_result("Ended: Finished requested work")
    });
    let second_request_messages = Arc::new(Mutex::new(None::<Vec<pi_ai::types::Message>>));
    let second_hook = Arc::clone(&second_request_messages);
    let stream_fn: pi_agent_core::agent::StreamFn = {
        let calls = Arc::new(AtomicUsize::new(0));
        Arc::new(move |_model, request_context, _options| {
            let call = calls.fetch_add(1, Ordering::SeqCst);
            if call == 1 {
                *second_hook.lock().unwrap() = Some(request_context.messages);
            }
            Box::pin(async move {
                let (sender, stream) = create_assistant_message_event_stream();
                let message = if call == 0 {
                    text_assistant("intermediate update")
                } else {
                    tool_use(vec![AssistantContent::ToolCall(tool_call(
                        "end-1",
                        "end_turn",
                        json!({}),
                    ))])
                };
                let reason = if call == 0 {
                    pi_ai::types::DoneReason::Stop
                } else {
                    pi_ai::types::DoneReason::ToolUse
                };
                sender.push(AssistantMessageEvent::Done { reason, message });
                Ok(stream)
            })
        })
    };
    let mut end_tool = end_tool;
    end_tool.parameters = serde_json::json!({"type": "object", "properties": {}});
    let stream = agent_loop(
        vec![agent_message(user("work"))],
        context(Vec::new(), vec![Arc::new(end_tool)]),
        config(),
        None,
        Some(stream_fn),
    );
    let (events, result) = collect_events(stream).await;
    let messages = result.unwrap();
    let instruction = "Your previous response was already delivered. Do not repeat it or infer a new user request. If the current request is fully handled, call `end_turn` with a concise reason; otherwise continue working on it.";
    let second = second_request_messages.lock().unwrap().clone().expect("second request");
    assert!(second.iter().any(|message| match message {
        pi_ai::types::Message::User(user) => matches!(&user.content, UserContent::Text(text) if text == instruction),
        _ => false,
    }));
    assert_eq!(
        messages
            .iter()
            .map(pi_agent_core::AgentMessage::role)
            .collect::<Vec<_>>(),
        vec!["user", "assistant", "assistant", "toolResult"]
    );
    assert!(!messages.iter().any(|message| match message {
        AgentMessage::User(user) => matches!(&user.content, UserContent::Text(text) if text == instruction),
        _ => false,
    }));
    assert!(!events.iter().any(|event| match event {
        AgentEvent::MessageStart {
            message: AgentMessage::User(user),
        } => matches!(&user.content, UserContent::Text(text) if text == instruction),
        _ => false,
    }));
}

#[tokio::test]
async fn stops_after_tool_batch_when_every_result_terminates() {
    let tool = TestTool::new("echo", |_id, params| AgentToolResult {
        terminate: Some(true),
        ..text_result(format!("echoed: {}", fixture_string(&params["value"])))
    });
    let calls = Arc::new(AtomicUsize::new(0));
    let stream_fn: pi_agent_core::agent::StreamFn = {
        let calls = Arc::clone(&calls);
        Arc::new(move |_model, _context, _options| {
            calls.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move {
                let (sender, stream) = create_assistant_message_event_stream();
                sender.push(AssistantMessageEvent::Done {
                    reason: pi_ai::types::DoneReason::ToolUse,
                    message: tool_use(vec![AssistantContent::ToolCall(tool_call(
                        "tool-1",
                        "echo",
                        json!({"value": "hello"}),
                    ))]),
                });
                Ok(stream)
            })
        })
    };
    let stream = agent_loop(
        vec![agent_message(user("echo something"))],
        context(Vec::new(), vec![Arc::new(tool)]),
        config(),
        None,
        Some(stream_fn),
    );
    let (events, result) = collect_events(stream).await;
    let messages = result.unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        messages
            .iter()
            .map(pi_agent_core::AgentMessage::role)
            .collect::<Vec<_>>(),
        vec!["user", "assistant", "toolResult"]
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, AgentEvent::TurnEnd { .. }))
            .count(),
        1
    );
}

#[tokio::test]
async fn continues_after_terminating_restored_call_when_batch_has_saved_results() {
    for saved_call_id in ["read-call", "end-call"] {
        let executed = Arc::new(Mutex::new(Vec::<String>::new()));
        let read_executed = Arc::clone(&executed);
        let mut read_tool = TestTool::new("read", move |id, _params| {
            read_executed.lock().unwrap().push(id);
            text_result("note content")
        });
        read_tool.parameters = serde_json::json!({"type": "object", "properties": {"path": {"type": "string"}}});

        let end_executed = Arc::clone(&executed);
        let mut end_tool = TestTool::new("end_turn", move |id, params| {
            end_executed.lock().unwrap().push(id);
            AgentToolResult {
                terminate: Some(true),
                ..text_result(fixture_string(&params["reason"]))
            }
        });
        end_tool.parameters = serde_json::json!({"type": "object", "properties": {"reason": {"type": "string"}}});

        let saved_tool_name = if saved_call_id == "read-call" {
            "read"
        } else {
            "end_turn"
        };
        let saved_result = pi_ai::types::ToolResultMessage {
            role: pi_ai::types::ToolResultRole::Tag,
            tool_call_id: saved_call_id.to_owned(),
            tool_name: saved_tool_name.to_owned(),
            content: vec![TextOrImageContent::Text(TextContent::new("saved result"))],
            details: None,
            is_error: false,
            timestamp: 1000.0,
        };
        let restored = tool_use(vec![
            AssistantContent::ToolCall(tool_call("read-call", "read", json!({"path": "note.txt"}))),
            AssistantContent::ToolCall(tool_call(
                "end-call",
                "end_turn",
                json!({"reason": "The request is complete"}),
            )),
        ]);
        let model_requests = Arc::new(AtomicUsize::new(0));
        let model_requests_hook = Arc::clone(&model_requests);
        let stream_fn: pi_agent_core::agent::StreamFn = Arc::new(move |_model, _context, _options| {
            model_requests_hook.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move {
                let (sender, stream) = create_assistant_message_event_stream();
                sender.push(AssistantMessageEvent::Done {
                    reason: pi_ai::types::DoneReason::ToolUse,
                    message: tool_use(vec![AssistantContent::ToolCall(tool_call(
                        "follow-up-end-call",
                        "end_turn",
                        json!({"reason": "All work is complete"}),
                    ))]),
                });
                Ok(stream)
            })
        });
        let stream = agent_loop_continue(
            context(
                vec![
                    agent_message(user("Finish the task")),
                    restored.into(),
                    saved_result.into(),
                ],
                vec![Arc::new(read_tool), Arc::new(end_tool)],
            ),
            config(),
            None,
            Some(stream_fn),
        )
        .unwrap();
        let (_, result) = collect_events(stream).await;
        let messages = result.unwrap();

        let pending_call_id = if saved_call_id == "read-call" {
            "end-call"
        } else {
            "read-call"
        };
        assert_eq!(model_requests.load(Ordering::SeqCst), 1);
        assert_eq!(*executed.lock().unwrap(), vec![pending_call_id, "follow-up-end-call"]);
        assert_eq!(
            messages
                .iter()
                .map(pi_agent_core::AgentMessage::role)
                .collect::<Vec<_>>(),
            vec!["toolResult", "assistant", "toolResult"]
        );
    }
}

#[tokio::test]
async fn continues_after_blocked_tool_call_without_termination_hint() {
    let executed = Arc::new(AtomicBool::new(false));
    let executed_hook = Arc::clone(&executed);
    let mut tool = TestTool::new("echo", move |_id, _params| {
        executed_hook.store(true, Ordering::SeqCst);
        text_result("should not execute")
    });
    tool.parameters = serde_json::json!({"type": "object", "properties": {"value": {"type": "string"}}});
    let mut cfg = config();
    cfg.before_tool_call = Some(Arc::new(|_ctx, _signal| {
        Box::pin(async move {
            Ok(Some(BeforeToolCallResult {
                block: Some(true),
                reason: Some("Blocked by policy".to_owned().into()),
            }))
        })
    }));
    let calls = Arc::new(AtomicUsize::new(0));
    let stream_fn: pi_agent_core::agent::StreamFn = {
        let calls = Arc::clone(&calls);
        Arc::new(move |_model, _context, _options| {
            let call = calls.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move {
                let (sender, stream) = create_assistant_message_event_stream();
                let message = if call == 0 {
                    tool_use(vec![AssistantContent::ToolCall(tool_call(
                        "tool-1",
                        "echo",
                        json!({"value": "hello"}),
                    ))])
                } else {
                    text_assistant("should not run")
                };
                let reason = if call == 0 {
                    pi_ai::types::DoneReason::ToolUse
                } else {
                    pi_ai::types::DoneReason::Stop
                };
                sender.push(AssistantMessageEvent::Done { reason, message });
                Ok(stream)
            })
        })
    };
    let stream = agent_loop(
        vec![agent_message(user("echo something"))],
        context(Vec::new(), vec![Arc::new(tool)]),
        cfg,
        None,
        Some(stream_fn),
    );
    let (_, result) = collect_events(stream).await;
    let messages = result.unwrap();
    let tool_result = messages
        .iter()
        .find_map(|message| message.as_tool_result())
        .expect("tool result");
    assert!(!executed.load(Ordering::SeqCst));
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert!(tool_result.is_error);
    assert_eq!(
        tool_result.content,
        vec![TextOrImageContent::Text(TextContent::new("Blocked by policy"))]
    );
}

#[tokio::test]
async fn continues_after_mixed_batch_with_one_terminating_blocked_call() {
    let executed = Arc::new(Mutex::new(Vec::<String>::new()));
    let executed_hook = Arc::clone(&executed);
    let mut tool = TestTool::new("echo", move |_id, params| {
        let value = fixture_string(&params["value"]);
        executed_hook.lock().unwrap().push(value.clone());
        text_result(format!("echoed: {value}"))
    });
    tool.parameters = serde_json::json!({"type": "object", "properties": {"value": {"type": "string"}}});
    let mut cfg = config();
    cfg.before_tool_call = Some(Arc::new(|ctx, _signal| {
        Box::pin(async move {
            let args = ctx.args_snapshot();
            if args["value"] == json!("first") {
                Ok(Some(BeforeToolCallResult {
                    block: Some(true),
                    reason: Some("Blocked first".to_owned().into()),
                }))
            } else {
                Ok(None)
            }
        })
    }));
    let calls = Arc::new(AtomicUsize::new(0));
    let stream_fn: pi_agent_core::agent::StreamFn = {
        let calls = Arc::clone(&calls);
        Arc::new(move |_model, _context, _options| {
            let call = calls.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move {
                let (sender, stream) = create_assistant_message_event_stream();
                let message = if call == 0 {
                    tool_use(vec![
                        AssistantContent::ToolCall(tool_call("tool-1", "echo", json!({"value": "first"}))),
                        AssistantContent::ToolCall(tool_call("tool-2", "echo", json!({"value": "second"}))),
                    ])
                } else {
                    text_assistant("done")
                };
                let reason = if call == 0 {
                    pi_ai::types::DoneReason::ToolUse
                } else {
                    pi_ai::types::DoneReason::Stop
                };
                sender.push(AssistantMessageEvent::Done { reason, message });
                Ok(stream)
            })
        })
    };
    let stream = agent_loop(
        vec![agent_message(user("echo both"))],
        context(Vec::new(), vec![Arc::new(tool)]),
        cfg,
        None,
        Some(stream_fn),
    );
    collect_events(stream).await.1.unwrap();
    assert_eq!(*executed.lock().unwrap(), vec!["second".to_owned()]);
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn continues_after_parallel_tool_calls_when_not_all_results_terminate() {
    let mut tool = TestTool::new("echo", |_id, params| AgentToolResult {
        terminate: Some(params["value"] == json!("first")),
        ..text_result(format!("echoed: {}", fixture_string(&params["value"])))
    });
    tool.parameters = serde_json::json!({"type": "object", "properties": {"value": {"type": "string"}}});
    let calls = Arc::new(AtomicUsize::new(0));
    let stream_fn: pi_agent_core::agent::StreamFn = {
        let calls = Arc::clone(&calls);
        Arc::new(move |_model, _context, _options| {
            let call = calls.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move {
                let (sender, stream) = create_assistant_message_event_stream();
                let message = if call == 0 {
                    tool_use(vec![
                        AssistantContent::ToolCall(tool_call("tool-1", "echo", json!({"value": "first"}))),
                        AssistantContent::ToolCall(tool_call("tool-2", "echo", json!({"value": "second"}))),
                    ])
                } else {
                    text_assistant("done")
                };
                let reason = if call == 0 {
                    pi_ai::types::DoneReason::ToolUse
                } else {
                    pi_ai::types::DoneReason::Stop
                };
                sender.push(AssistantMessageEvent::Done { reason, message });
                Ok(stream)
            })
        })
    };
    let stream = agent_loop(
        vec![agent_message(user("echo both"))],
        context(Vec::new(), vec![Arc::new(tool)]),
        config(),
        None,
        Some(stream_fn),
    );
    let (_, result) = collect_events(stream).await;
    let messages = result.unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert_eq!(
        messages
            .iter()
            .map(pi_agent_core::AgentMessage::role)
            .collect::<Vec<_>>(),
        vec!["user", "assistant", "toolResult", "toolResult", "assistant"]
    );
}

#[tokio::test]
async fn after_tool_call_can_mark_batch_as_terminating() {
    let tool = TestTool::new("echo", |_id, _params| text_result("echoed"));
    let mut cfg = config();
    cfg.after_tool_call = Some(Arc::new(|_ctx, _signal| {
        Box::pin(async move {
            Ok(Some(AfterToolCallResult {
                terminate: Some(true),
                ..Default::default()
            }))
        })
    }));
    let calls = Arc::new(AtomicUsize::new(0));
    let stream_fn: pi_agent_core::agent::StreamFn = {
        let calls = Arc::clone(&calls);
        Arc::new(move |_model, _context, _options| {
            calls.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move {
                let (sender, stream) = create_assistant_message_event_stream();
                sender.push(AssistantMessageEvent::Done {
                    reason: pi_ai::types::DoneReason::ToolUse,
                    message: tool_use(vec![AssistantContent::ToolCall(tool_call(
                        "tool-1",
                        "echo",
                        json!({"value": "hello"}),
                    ))]),
                });
                Ok(stream)
            })
        })
    };
    let stream = agent_loop(
        vec![agent_message(user("echo something"))],
        context(Vec::new(), vec![Arc::new(tool)]),
        cfg,
        None,
        Some(stream_fn),
    );
    collect_events(stream).await.1.unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn after_tool_call_can_replace_details_with_null() {
    let tool = TestTool::new("echo", |_id, _params| text_result("echoed"));
    let mut config = config();
    config.after_tool_call = Some(Arc::new(|_context, _signal| {
        Box::pin(async {
            Ok(Some(AfterToolCallResult {
                details: Some(JsValue::Null),
                ..Default::default()
            }))
        })
    }));
    let stream = agent_loop(
        vec![agent_message(user("echo something"))],
        context(Vec::new(), vec![Arc::new(tool)]),
        config,
        None,
        Some(scripted_stream_fn(vec![Script::message(tool_use(vec![
            AssistantContent::ToolCall(tool_call("tool-1", "echo", json!({"value": "hello"}))),
        ]))])),
    );
    let (_, result) = collect_events(stream).await;
    let messages = result.unwrap();
    let AgentMessage::ToolResult(tool_result) = &messages[2] else {
        panic!("tool result must be included in the message batch");
    };
    assert_eq!(tool_result.details, Some(JsValue::Null));
}
