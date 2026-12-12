//! Agent loop continue, tool result caps, and failure boundaries.

use super::*;

#[tokio::test]
async fn continue_throws_when_context_has_no_messages() {
    let error = agent_loop_continue(context(Vec::new(), Vec::new()), config(), None, None)
        .err()
        .unwrap();
    assert_eq!(error.to_string(), "Cannot continue: no messages in context");
}

#[tokio::test]
async fn restarts_unfinished_tool_call_before_requesting_the_model() {
    let executed = Arc::new(Mutex::new(Vec::<String>::new()));
    let executed_hook = Arc::clone(&executed);
    let mut tool = TestTool::new("echo", move |_id, params| {
        let value = fixture_string(&params["value"]);
        executed_hook.lock().unwrap().push(value.clone());
        text_result(format!("echoed: {value}"))
    });
    tool.parameters = serde_json::json!({"type": "object", "properties": {"value": {"type": "string"}}});
    let unfinished = tool_use(vec![AssistantContent::ToolCall(tool_call(
        "tool-restored",
        "echo",
        json!({"value": "restored"}),
    ))]);
    let executed_before_model = Arc::new(Mutex::new(Vec::<String>::new()));
    let executed_before_model_hook = Arc::clone(&executed_before_model);
    let executed_hook = Arc::clone(&executed);
    let stream_fn: pi_agent_core::agent::StreamFn = Arc::new(move |_model, _context, _options| {
        *executed_before_model_hook.lock().unwrap() = executed_hook.lock().unwrap().clone();
        Box::pin(async move {
            let (sender, stream) = create_assistant_message_event_stream();
            sender.push(AssistantMessageEvent::Done {
                reason: pi_ai::types::DoneReason::Stop,
                message: text_assistant("Done"),
            });
            Ok(stream)
        })
    });
    let stream = agent_loop_continue(
        context(
            vec![
                agent_message(user("Echo this")),
                AgentMessage::Assistant(Box::new(unfinished)),
            ],
            vec![Arc::new(tool)],
        ),
        config(),
        None,
        Some(stream_fn),
    )
    .unwrap();
    let (events, result) = collect_events(stream).await;
    let messages = result.unwrap();
    assert_eq!(*executed_before_model.lock().unwrap(), vec!["restored".to_owned()]);
    assert_eq!(*executed.lock().unwrap(), vec!["restored".to_owned()]);
    assert_eq!(
        messages
            .iter()
            .map(pi_agent_core::AgentMessage::role)
            .collect::<Vec<_>>(),
        vec!["toolResult", "assistant"]
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, AgentEvent::ToolExecutionStart { .. }))
            .count(),
        1
    );
    let turns = events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::TurnStart => Some(("start", 0)),
            AgentEvent::TurnEnd { tool_results, .. } => Some(("end", tool_results.len())),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(turns, vec![("start", 0), ("end", 1), ("start", 0), ("end", 0)]);
}

#[tokio::test]
async fn reuses_persisted_agent_id_when_continuing_interrupted_tool_call() {
    let preparation_calls = Arc::new(AtomicUsize::new(0));
    let preparation_hook = Arc::clone(&preparation_calls);
    let executed_agent_ids = Arc::new(Mutex::new(Vec::<String>::new()));
    let executed_hook = Arc::clone(&executed_agent_ids);
    let mut tool = TestTool::new("echo", |_id, _params| text_result("ok"));
    tool.parameters = serde_json::json!({"type": "object", "properties": {"value": {"type": "string"}}});
    tool.prepare_execution = Some(Arc::new(move |_id, _signal| {
        preparation_hook.fetch_add(1, Ordering::SeqCst);
        Box::pin(async {
            Ok(Some(ToolCallExecution {
                agent_id: "new-agent".to_owned(),
            }))
        })
    }));
    tool.execute = Arc::new(move |_id, _params, _signal, _on_update| {
        let executed_hook = Arc::clone(&executed_hook);
        Box::pin(async move {
            executed_hook.lock().unwrap().push("known-agent".to_owned());
            Ok(text_result("ok"))
        })
    });
    let mut call = tool_call("provider-call", "echo", json!({"value": "restored"}));
    call.execution = Some(ToolCallExecution {
        agent_id: "known-agent".to_owned(),
    });
    let assistant = tool_use(vec![AssistantContent::ToolCall(call)]);
    let stream = agent_loop_continue(
        context(
            vec![
                agent_message(user("Echo this")),
                AgentMessage::Assistant(Box::new(assistant)),
            ],
            vec![Arc::new(tool)],
        ),
        config(),
        None,
        Some(scripted_stream_fn(vec![Script::message(text_assistant("Done"))])),
    )
    .unwrap();
    collect_events(stream).await.1.unwrap();
    assert_eq!(preparation_calls.load(Ordering::SeqCst), 0);
    assert_eq!(*executed_agent_ids.lock().unwrap(), vec!["known-agent".to_owned()]);
}

#[tokio::test]
async fn restarts_only_unfinished_tool_calls_when_earlier_result_exists() {
    let executed = Arc::new(Mutex::new(Vec::<String>::new()));
    let executed_hook = Arc::clone(&executed);
    let mut tool = TestTool::new("echo", move |_id, params| {
        let value = fixture_string(&params["value"]);
        executed_hook.lock().unwrap().push(value.clone());
        text_result(&value)
    });
    tool.parameters = serde_json::json!({"type": "object", "properties": {"value": {"type": "string"}}});
    let interrupted = tool_use(vec![
        AssistantContent::ToolCall(tool_call("tool-complete", "echo", json!({"value": "complete"}))),
        AssistantContent::ToolCall(tool_call("tool-pending", "echo", json!({"value": "pending"}))),
    ]);
    let existing_result = pi_ai::types::ToolResultMessage {
        role: pi_ai::types::ToolResultRole::Tag,
        tool_call_id: "tool-complete".to_owned(),
        tool_name: "echo".to_owned(),
        content: vec![TextOrImageContent::Text(TextContent::new("complete"))],
        details: None,
        is_error: false,
        timestamp: 1000.0,
    };
    let stream = agent_loop_continue(
        context(
            vec![
                agent_message(user("Echo twice")),
                AgentMessage::Assistant(Box::new(interrupted)),
                AgentMessage::ToolResult(existing_result),
            ],
            vec![Arc::new(tool)],
        ),
        config(),
        None,
        Some(scripted_stream_fn(vec![Script::message(text_assistant("Done"))])),
    )
    .unwrap();
    let (_, result) = collect_events(stream).await;
    let messages = result.unwrap();
    assert_eq!(*executed.lock().unwrap(), vec!["pending".to_owned()]);
    let tool_results: Vec<_> = messages.iter().filter_map(|message| message.as_tool_result()).collect();
    assert_eq!(tool_results.len(), 1);
    assert_eq!(tool_results[0].tool_call_id, "tool-pending");
}

#[tokio::test]
async fn continues_from_existing_context_without_user_message_events() {
    let stream = agent_loop_continue(
        context(vec![agent_message(user("Hello"))], Vec::new()),
        config(),
        None,
        Some(scripted_stream_fn(vec![Script::message(text_assistant("Response"))])),
    )
    .unwrap();
    let (events, result) = collect_events(stream).await;
    let messages = result.unwrap();
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].role(), "assistant");
    let message_end_events: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::MessageEnd { message } => Some(message.role()),
            _ => None,
        })
        .collect();
    assert_eq!(message_end_events, vec!["assistant"]);
}

#[tokio::test]
async fn allows_custom_message_types_as_last_message() {
    let custom = AgentMessage::Custom(
        json!({"role": "custom", "text": "Hook content", "timestamp": 1000})
            .as_object()
            .cloned()
            .unwrap(),
    );
    let mut cfg = config();
    cfg.convert_to_llm = Arc::new(|messages| {
        Box::pin(async move {
            Ok(messages
                .into_iter()
                .map(|message| match message {
                    AgentMessage::Custom(object) => pi_ai::types::Message::User(pi_ai::types::UserMessage {
                        role: pi_ai::types::UserRole::Tag,
                        content: UserContent::Text(
                            object
                                .get("text")
                                .and_then(JsValue::as_string)
                                .expect("custom text fixture")
                                .clone(),
                        ),
                        input_source: None,
                        provider_native: None,
                        timestamp: 1000.0,
                    }),
                    AgentMessage::User(message) => pi_ai::types::Message::User(message),
                    AgentMessage::Assistant(message) => pi_ai::types::Message::Assistant(message),
                    AgentMessage::ToolResult(message) => pi_ai::types::Message::ToolResult(message),
                })
                .collect())
        })
    });
    let stream = agent_loop_continue(
        context(vec![custom], Vec::new()),
        cfg,
        None,
        Some(scripted_stream_fn(vec![Script::message(text_assistant(
            "Response to custom message",
        ))])),
    )
    .unwrap();
    let (_, result) = collect_events(stream).await;
    result.unwrap();
}

#[test]
fn thinking_level_maps_onto_reasoning() {
    assert!(pi_agent_core::agent::reasoning_for(ThinkingLevel::Off).is_none());
    assert_eq!(
        pi_agent_core::agent::reasoning_for(ThinkingLevel::Low),
        Some(pi_ai::types::ThinkingLevel::Low)
    );
}

#[tokio::test]
async fn caps_tool_result_text_at_the_line_limit() {
    let lines: Vec<String> = (0..2011)
        .map(|index| char::from(b'a' + (index % 26) as u8).to_string())
        .collect();
    let result = tool_result_for(lines.join("\n"), None).await;
    let expected = format!("{TOOL_RESULT_CAP_PREFIX}{}", lines[1..].join("\n"));
    assert_eq!(tool_result_text(&result), expected);
    assert_eq!(result.details, None);
}

#[tokio::test]
async fn caps_tool_result_text_at_the_byte_limit() {
    let result = tool_result_for("a".repeat(20000), None).await;
    let expected = format!("{TOOL_RESULT_CAP_PREFIX}{}", "a".repeat(10629));
    assert_eq!(tool_result_text(&result), expected);
}

#[tokio::test]
async fn caps_tool_result_text_by_utf16_code_units() {
    let result = tool_result_for(format!("a{}", "😀".repeat(3000)), None).await;
    let mut expected = JsString::from(TOOL_RESULT_CAP_PREFIX);
    expected.push_unit(0xde00);
    expected.push_str("😀".repeat(2700));
    assert_eq!(tool_result_text(&result), expected);
}

#[test]
fn tool_result_cap_counts_unpaired_surrogates_and_final_empty_lines() {
    use pi_agent_core::is_tool_result_text_too_large;

    let mut at_byte_cap = JsString::from("x".repeat(11_261));
    at_byte_cap.push_unit(0xd800); // Node encodes the unpaired surrogate in three bytes.
    assert!(!is_tool_result_text_too_large(&at_byte_cap));
    at_byte_cap.push_str("x");
    assert!(is_tool_result_text_too_large(&at_byte_cap));

    assert!(!is_tool_result_text_too_large(&"\n".repeat(2_009).into()));
    assert!(is_tool_result_text_too_large(&"\n".repeat(2_010).into()));
}

#[tokio::test]
async fn caps_tool_result_details_with_a_capped_preview() {
    let medium_details = json!({"diff": "+".repeat(50_000)});
    let medium = tool_result_for("small".to_owned(), Some(medium_details.clone())).await;
    assert_eq!(medium.details, Some(medium_details));

    let large_details = json!({"diff": "+".repeat(2 * 1024 * 1024)});
    let result = tool_result_for("small".to_owned(), Some(large_details)).await;
    assert_eq!(tool_result_text(&result), "small");
    let details = result.details.expect("large details must be replaced");
    assert_eq!(details["truncated"], json!(true));
    assert_eq!(details["reason"], json!("tool result details exceeded storage cap"));
    assert_eq!(details["maxBytes"], json!(1024 * 1024));
    assert!(details.get("maxLines").is_none());
    let preview = details["preview"].as_string().expect("preview must be text");
    assert!(preview.starts_with(TOOL_RESULT_CAP_PREFIX));
    assert!(preview.ends_with("\"}"));
    assert!(preview.len() < 12 * 1024);
}

#[tokio::test]
async fn js_details_at_storage_boundary_are_not_truncated() {
    let details = serde_json::from_str::<JsValue>(r#"{"2":2.0,"1":1.0,"x":3.0}"#).unwrap();
    let mut details = details.as_object().unwrap().clone();
    // The lossless JSON representation is exactly one MiB at the storage boundary.
    details.insert("pad".into(), json!("x".repeat(1_048_576 - 28)));
    let details = JsValue::Object(details);
    assert_eq!(pi_js_compat::js_json::stringify_lossless(&details).len(), 1_048_576);
    let result = tool_result_for("small".into(), Some(details.clone())).await;
    assert_eq!(result.details, Some(details));
}

#[tokio::test]
async fn leaves_small_tool_results_unchanged() {
    let result = tool_result_for("small".to_owned(), Some(json!({"ok": true}))).await;
    assert_eq!(tool_result_text(&result), "small");
    assert_eq!(result.details, Some(json!({"ok": true})));
}

#[tokio::test]
async fn rejects_stream_acquisition_without_fabricating_an_assistant_message() {
    let failure = JsString::from_utf16(vec![0xd800, 0x21, 0xdfff]);
    let stream_fn: pi_agent_core::agent::StreamFn = Arc::new({
        let failure = failure.clone();
        move |_, _, _| {
            let failure = failure.clone();
            Box::pin(async move { Err(pi_agent_core::agent::AgentError::new(failure)) })
        }
    });
    let stream = agent_loop(
        vec![agent_message(user("prompt"))],
        context(Vec::new(), Vec::new()),
        config(),
        None,
        Some(stream_fn),
    );
    let (events, error) = collect_events_allowing_failure(stream).await;
    assert_eq!(error, Some(failure));
    assert!(!events.iter().any(|event| matches!(
        event,
        AgentEvent::MessageStart {
            message: AgentMessage::Assistant(_)
        } | AgentEvent::MessageEnd {
            message: AgentMessage::Assistant(_)
        } | AgentEvent::TurnEnd { .. }
            | AgentEvent::AgentEnd { .. }
    )));
}

#[tokio::test]
async fn continue_rejects_stream_acquisition_with_the_original_value() {
    let failure = JsString::from_utf16(vec![0xd800, 0x3f, 0xdfff]);
    let stream_fn: pi_agent_core::agent::StreamFn = Arc::new({
        let failure = failure.clone();
        move |_, _, _| {
            let failure = failure.clone();
            Box::pin(async move { Err(pi_agent_core::agent::AgentError::new(failure)) })
        }
    });
    let stream = agent_loop_continue(
        context(vec![agent_message(user("prompt"))], Vec::new()),
        config(),
        None,
        Some(stream_fn),
    )
    .unwrap();
    let (events, error) = collect_events_allowing_failure(stream).await;
    assert_eq!(error, Some(failure));
    assert!(!events.iter().any(|event| matches!(
        event,
        AgentEvent::MessageStart {
            message: AgentMessage::Assistant(_)
        } | AgentEvent::MessageEnd {
            message: AgentMessage::Assistant(_)
        } | AgentEvent::TurnEnd { .. }
            | AgentEvent::AgentEnd { .. }
    )));
}

#[tokio::test]
async fn rejects_steering_and_follow_up_queue_failures_at_the_poll_boundary() {
    for steering in [true, false] {
        let failure = JsString::from_utf16(vec![0xd800, 0x21, 0xdfff]);
        let hook: pi_agent_core::agent::MessageQueueHook = Arc::new({
            let failure = failure.clone();
            move || {
                let failure = failure.clone();
                Box::pin(async move { Err(pi_agent_core::agent::AgentError::new(failure)) })
            }
        });
        let mut config = config();
        if steering {
            config.get_steering_messages = Some(hook);
        } else {
            config.get_follow_up_messages = Some(hook);
        }
        let stream = agent_loop(
            vec![agent_message(user("prompt"))],
            context(Vec::new(), Vec::new()),
            config,
            None,
            Some(scripted_stream_fn(vec![Script::message(text_assistant("answer"))])),
        );
        let (events, error) = collect_events_allowing_failure(stream).await;
        assert_eq!(error, Some(failure));
        assert!(!event_types(&events).contains(&"agent_end"));
        let assistant_ends = events
            .iter()
            .filter(|event| {
                matches!(
                    event,
                    AgentEvent::MessageEnd {
                        message: AgentMessage::Assistant(_)
                    }
                )
            })
            .count();
        assert_eq!(assistant_ends, usize::from(!steering));
    }
}

#[tokio::test]
async fn an_abort_before_the_first_tool_poll_waits_for_required_confirmation() {
    let controller = pi_js_compat::abort::AbortController::new();
    let abort = controller.clone();
    let mut tool = TestTool::no_args("adopt", || text_result("unused"));
    tool.execute = Arc::new(move |_id, _params, _signal, _on_update| {
        abort.abort(None);
        Box::pin(async {
            pi_agent_core::agent::agent_loop::require_tool_abort_confirmation();
            tokio::task::yield_now().await;
            Ok(text_result("confirmed termination"))
        })
    });
    let call = AssistantContent::ToolCall(tool_call("job-1", "adopt", json!({})));
    let stream = agent_loop(
        vec![agent_message(user("resume job"))],
        context(Vec::new(), vec![Arc::new(tool)]),
        config(),
        Some(controller.signal()),
        Some(scripted_stream_fn(vec![Script::message(tool_use(vec![call]))])),
    );
    let (events, failure) = collect_events_allowing_failure(stream).await;
    assert_eq!(failure, Some(JsString::from("Agent run aborted")));
    assert_eq!(
        aborted_batch_result_texts(&events),
        vec![("job-1".to_owned(), "confirmed termination".to_owned())]
    );
}

#[tokio::test]
async fn aborted_tool_batches_emit_results_for_every_call() {
    use pi_js_compat::abort::AbortController;

    let sequential_controller = AbortController::new();
    let abort_sequential = sequential_controller.clone();
    let sequential_executed = Arc::new(Mutex::new(Vec::<String>::new()));
    let sequential_executed_hook = Arc::clone(&sequential_executed);
    let sequential_tool = TestTool::new("slow", move |_id, params| {
        sequential_executed_hook
            .lock()
            .unwrap()
            .push(params["value"].as_string().unwrap().to_utf8().unwrap());
        abort_sequential.abort(None);
        text_result("finished")
    });
    let mut sequential_config = config();
    sequential_config.tool_execution = ToolExecutionMode::Sequential;
    let calls = || {
        vec![
            AssistantContent::ToolCall(tool_call("tool-1", "slow", json!({"value": "first"}))),
            AssistantContent::ToolCall(tool_call("tool-2", "slow", json!({"value": "second"}))),
            AssistantContent::ToolCall(tool_call("tool-3", "slow", json!({"value": "third"}))),
        ]
    };
    let sequential_stream = agent_loop(
        vec![agent_message(user("run three"))],
        context(Vec::new(), vec![Arc::new(sequential_tool)]),
        sequential_config,
        Some(sequential_controller.signal()),
        Some(scripted_stream_fn(vec![Script::message(tool_use(calls()))])),
    );
    let (sequential_events, sequential_failure) = collect_events_allowing_failure(sequential_stream).await;
    assert_eq!(sequential_failure, Some(JsString::from("Agent run aborted")));
    assert_eq!(*sequential_executed.lock().unwrap(), vec!["first"]);
    assert_eq!(
        aborted_batch_result_texts(&sequential_events),
        vec![
            ("tool-1".to_owned(), "Agent run aborted".to_owned()),
            ("tool-2".to_owned(), "Operation aborted".to_owned()),
            ("tool-3".to_owned(), "Operation aborted".to_owned()),
        ]
    );
    assert_eq!(
        tool_event_ids(&sequential_events, true),
        vec!["tool-1", "tool-2", "tool-3"]
    );
    assert_eq!(
        tool_event_ids(&sequential_events, false),
        vec!["tool-1", "tool-2", "tool-3"]
    );

    let parallel_controller = AbortController::new();
    let abort_parallel = parallel_controller.clone();
    let parallel_executed = Arc::new(Mutex::new(Vec::<String>::new()));
    let parallel_executed_hook = Arc::clone(&parallel_executed);
    let parallel_tool = TestTool::new("slow", move |_id, params| {
        parallel_executed_hook
            .lock()
            .unwrap()
            .push(params["value"].as_string().unwrap().to_utf8().unwrap());
        text_result("finished")
    });
    let hook_calls = Arc::new(Mutex::new(Vec::<String>::new()));
    let hook_calls_hook = Arc::clone(&hook_calls);
    let mut parallel_config = config();
    parallel_config.before_tool_call = Some(Arc::new(move |context, _signal| {
        hook_calls_hook.lock().unwrap().push(context.tool_call.id.clone());
        if context.tool_call.id == "tool-2" {
            abort_parallel.abort(None);
        }
        Box::pin(async { Ok(None) })
    }));
    let parallel_stream = agent_loop(
        vec![agent_message(user("run three"))],
        context(Vec::new(), vec![Arc::new(parallel_tool)]),
        parallel_config,
        Some(parallel_controller.signal()),
        Some(scripted_stream_fn(vec![Script::message(tool_use(calls()))])),
    );
    let (parallel_events, parallel_failure) = collect_events_allowing_failure(parallel_stream).await;
    assert_eq!(parallel_failure, Some(JsString::from("Agent run aborted")));
    assert!(parallel_executed.lock().unwrap().is_empty());
    assert_eq!(*hook_calls.lock().unwrap(), vec!["tool-1", "tool-2"]);
    // Parallel results follow completion order: the immediate tool-2/tool-3 results precede
    // the started tool-1, which finishes when its execution observes the abort.
    assert_eq!(
        aborted_batch_result_texts(&parallel_events),
        vec![
            ("tool-2".to_owned(), "Operation aborted".to_owned()),
            ("tool-3".to_owned(), "Operation aborted".to_owned()),
            ("tool-1".to_owned(), "Operation aborted".to_owned()),
        ]
    );
    assert_eq!(
        tool_event_ids(&parallel_events, true),
        vec!["tool-1", "tool-2", "tool-3"]
    );
    let mut ended = tool_event_ids(&parallel_events, false);
    ended.sort();
    assert_eq!(ended, vec!["tool-1", "tool-2", "tool-3"]);
}

#[tokio::test]
async fn interrupt_hook_is_checked_only_at_block_boundaries() {
    let checks = Arc::new(AtomicUsize::new(0));
    let hook_checks = Arc::clone(&checks);
    let mut cfg = config();
    cfg.should_interrupt_after_block = Some(Arc::new(move || {
        hook_checks.fetch_add(1, Ordering::SeqCst);
        false
    }));
    let done = text_assistant("Hello world");
    let mut open = done.clone();
    open.content = vec![AssistantContent::Text(TextContent {
        r#type: Default::default(),
        text: "Hello".into(),
        text_signature: None,
        citations: None,
        index: None,
    })];
    let events = vec![
        AssistantMessageEvent::Start { partial: open.clone() },
        AssistantMessageEvent::TextStart {
            content_index: 0,
            partial: open.clone(),
        },
        AssistantMessageEvent::TextDelta {
            content_index: 0,
            delta: "Hello".into(),
            partial: open.clone(),
        },
        AssistantMessageEvent::TextDelta {
            content_index: 0,
            delta: " world".into(),
            partial: done.clone(),
        },
        AssistantMessageEvent::TextEnd {
            content_index: 0,
            content: "Hello world".into(),
            partial: done.clone(),
        },
        AssistantMessageEvent::Done {
            reason: pi_ai::types::DoneReason::Stop,
            message: done,
        },
    ];
    let stream = agent_loop(
        vec![agent_message(user("start"))],
        context(Vec::new(), Vec::new()),
        cfg,
        None,
        Some(scripted_stream_fn(vec![Script::Events(events)])),
    );

    let (_, result) = collect_events(stream).await;

    assert!(result.is_ok());
    assert_eq!(checks.load(Ordering::SeqCst), 1);
}
