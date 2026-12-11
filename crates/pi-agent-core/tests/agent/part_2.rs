//! Agent subscribers, tool updates, queues, and continue.

use super::*;

#[tokio::test]
async fn wait_for_idle_waits_for_async_subscribers() {
    let agent = Agent::new(AgentOptions {
        stream_fn: Some(scripted_stream_fn(vec![Script::message(text_assistant("ok"))])),
        ..Default::default()
    })
    .unwrap();
    let barrier = Arc::new(tokio::sync::Notify::new());
    let listener_entered = Arc::new(tokio::sync::Notify::new());
    let barrier_hook = Arc::clone(&barrier);
    let entered_hook = Arc::clone(&listener_entered);
    agent.subscribe(Arc::new(move |event, _signal| {
        let barrier_hook = Arc::clone(&barrier_hook);
        let entered_hook = Arc::clone(&entered_hook);
        let should_wait = matches!(
            &event,
            AgentEvent::MessageEnd { message } if message.as_assistant().is_some()
        );
        Box::pin(async move {
            if should_wait {
                entered_hook.notify_one();
                barrier_hook.notified().await;
            }
            Ok(())
        })
    }));
    let agent_clone = agent.clone();
    let prompt = tokio::spawn(async move { agent_clone.prompt("hello").await.unwrap() });
    listener_entered.notified().await;
    let idle = agent.wait_for_idle();
    tokio::pin!(idle);
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(50), &mut idle)
            .await
            .is_err(),
        "wait_for_idle resolved while a subscriber was still pending"
    );
    assert!(agent.is_streaming());
    barrier.notify_one();
    idle.await;
    assert!(!agent.is_streaming());
    prompt.await.unwrap();
}

#[tokio::test]
async fn passes_active_abort_signal_to_subscribers() {
    let received_signal = Arc::new(Mutex::new(None::<pi_js_compat::abort::AbortSignal>));
    let received_signal_hook = Arc::clone(&received_signal);
    let stream_fn: pi_agent_core::agent::StreamFn = Arc::new(|_model, _context, options| {
        let signal = options.stream.request.signal;
        Box::pin(async move {
            let (sender, stream) = create_assistant_message_event_stream();
            sender.push(AssistantMessageEvent::Start {
                partial: AssistantMessage::empty("openai-responses", "openai", "mock", 1000.0),
            });
            tokio::spawn(async move {
                loop {
                    if signal.as_ref().is_some_and(pi_js_compat::abort::AbortSignal::aborted) {
                        sender.push(AssistantMessageEvent::Error {
                            reason: pi_ai::types::ErrorReason::Aborted,
                            error: text_assistant("Aborted"),
                        });
                        break;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                }
            });
            Ok(stream)
        })
    });
    let agent = Agent::new(AgentOptions {
        stream_fn: Some(stream_fn),
        ..Default::default()
    })
    .unwrap();
    agent.subscribe(Arc::new(move |event, signal| {
        let received_signal_hook = Arc::clone(&received_signal_hook);
        let is_start = matches!(event, AgentEvent::AgentStart);
        Box::pin(async move {
            if is_start {
                *received_signal_hook.lock().unwrap() = Some(signal);
            }
            Ok(())
        })
    }));
    let agent_clone = agent.clone();
    let prompt = tokio::spawn(async move { agent_clone.prompt("hello").await.unwrap() });
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    let signal = received_signal.lock().unwrap().clone().expect("signal");
    assert!(!signal.aborted());
    agent.abort();
    prompt.await.unwrap();
    assert!(signal.aborted());
}

#[tokio::test]
async fn aborts_active_model_request_when_steering_is_queued() {
    let request_signal = Arc::new(Mutex::new(None::<pi_js_compat::abort::AbortSignal>));
    let request_signal_hook = Arc::clone(&request_signal);
    let request_started = Arc::new(tokio::sync::Notify::new());
    let request_started_hook = Arc::clone(&request_started);
    let stream_fn: pi_agent_core::agent::StreamFn = Arc::new(move |_model, _context, options| {
        let signal = options.stream.request.signal;
        *request_signal_hook.lock().unwrap() = signal.clone();
        request_started_hook.notify_one();
        Box::pin(async move {
            let (sender, stream) = create_assistant_message_event_stream();
            sender.push(AssistantMessageEvent::Start {
                partial: AssistantMessage::empty("openai-responses", "openai", "mock", 1000.0),
            });
            tokio::spawn(async move {
                loop {
                    if signal.as_ref().is_some_and(pi_js_compat::abort::AbortSignal::aborted) {
                        sender.push(AssistantMessageEvent::Error {
                            reason: pi_ai::types::ErrorReason::Aborted,
                            error: text_assistant("Aborted"),
                        });
                        break;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                }
            });
            Ok(stream)
        })
    });
    let agent = Agent::new(AgentOptions {
        stream_fn: Some(stream_fn),
        ..Default::default()
    })
    .unwrap();
    let agent_clone = agent.clone();
    let prompt = tokio::spawn(async move { agent_clone.prompt("hello").await.unwrap() });
    request_started.notified().await;
    agent.steer(user_block_message("change course"));
    let signal = request_signal.lock().unwrap().clone().expect("request signal");
    assert!(signal.aborted());
    prompt.await.unwrap();
}

#[tokio::test]
async fn ignores_tool_updates_after_execution_settles() {
    let delayed_update = Arc::new(Mutex::new(None::<pi_agent_core::agent::AgentToolUpdateCallback>));
    let delayed_update_hook = Arc::clone(&delayed_update);
    let mut tool = TestTool::new("settled_tool", |_id, _params| text_result("done"));
    tool.parameters = json!({"type": "object", "properties": {}});
    tool.execute = Arc::new(move |_id, _params, _signal, on_update| {
        *delayed_update_hook.lock().unwrap() = Some(on_update);
        Box::pin(async { Ok(text_result("done")) })
    });
    let agent = Agent::new(AgentOptions {
        initial_state: Some(pi_agent_core::agent::AgentInitialState {
            tools: Some(vec![Arc::new(tool)]),
            ..Default::default()
        }),
        stream_fn: Some(scripted_stream_fn(vec![
            Script::message(tool_use(vec![AssistantContent::ToolCall(tool_call(
                "call-1",
                "settled_tool",
                json!({}),
            ))])),
            Script::message(text_assistant("done")),
        ])),
        ..Default::default()
    })
    .unwrap();
    let events = Arc::new(Mutex::new(Vec::new()));
    agent.subscribe(message_listener(Arc::clone(&events)));
    agent.prompt("run tool").await.unwrap();
    let before = events.lock().unwrap().len();
    let update = delayed_update.lock().unwrap().clone().expect("update callback");
    update(text_result("late")).expect("tool update");
    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    assert_eq!(events.lock().unwrap().len(), before);
    assert_eq!(
        events
            .lock()
            .unwrap()
            .iter()
            .filter(|event| matches!(event, AgentEvent::ToolExecutionUpdate { .. }))
            .count(),
        0
    );
}

#[tokio::test]
async fn ignores_settled_parallel_tool_update_while_another_tool_runs() {
    let settled_tool_update = Arc::new(Mutex::new(None::<pi_agent_core::agent::AgentToolUpdateCallback>));
    let settled_hook = Arc::clone(&settled_tool_update);
    let release_slow = Arc::new(tokio::sync::Notify::new());
    let slow_started = Arc::new(AtomicBool::new(false));
    let slow_started_hook = Arc::clone(&slow_started);
    let release_slow_hook = Arc::clone(&release_slow);

    let mut settled_tool = TestTool::new("settled_tool", |_id, _params| text_result("done"));
    settled_tool.parameters = json!({"type": "object", "properties": {}});
    settled_tool.execute = Arc::new(move |_id, _params, _signal, on_update| {
        *settled_hook.lock().unwrap() = Some(on_update);
        Box::pin(async {
            Ok(AgentToolResult {
                terminate: Some(true),
                ..text_result("done")
            })
        })
    });
    let mut slow_tool = TestTool::new("slow_tool", |_id, _params| text_result("done"));
    slow_tool.parameters = json!({"type": "object", "properties": {}});
    slow_tool.execute = Arc::new(move |_id, _params, _signal, _on_update| {
        let slow_started_hook = Arc::clone(&slow_started_hook);
        let release_slow_hook = Arc::clone(&release_slow_hook);
        Box::pin(async move {
            slow_started_hook.store(true, Ordering::SeqCst);
            release_slow_hook.notified().await;
            Ok(AgentToolResult {
                terminate: Some(true),
                ..text_result("done")
            })
        })
    });
    let agent = Agent::new(AgentOptions {
        initial_state: Some(pi_agent_core::agent::AgentInitialState {
            tools: Some(vec![Arc::new(settled_tool), Arc::new(slow_tool)]),
            ..Default::default()
        }),
        stream_fn: Some(scripted_stream_fn(vec![Script::message(tool_use(vec![
            AssistantContent::ToolCall(tool_call("call-1", "settled_tool", json!({}))),
            AssistantContent::ToolCall(tool_call("call-2", "slow_tool", json!({}))),
        ]))])),
        ..Default::default()
    })
    .unwrap();
    let events = Arc::new(Mutex::new(Vec::new()));
    let events_hook = Arc::clone(&events);
    agent.subscribe(Arc::new(move |event, _signal| {
        let events_hook = Arc::clone(&events_hook);
        Box::pin(async move {
            events_hook.lock().unwrap().push(event);
            Ok(())
        })
    }));
    let agent_clone = agent.clone();
    let prompt = tokio::spawn(async move { agent_clone.prompt("run tools").await.unwrap() });
    while !slow_started.load(Ordering::SeqCst) {
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    let update = settled_tool_update.lock().unwrap().clone().expect("update callback");
    let before = events.lock().unwrap().len();
    update(text_result("late")).expect("tool update");
    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    assert_eq!(events.lock().unwrap().len(), before);
    release_slow.notify_one();
    prompt.await.unwrap();
    assert_eq!(
        events
            .lock()
            .unwrap()
            .iter()
            .filter(|event| matches!(event, AgentEvent::ToolExecutionUpdate { .. }))
            .count(),
        0
    );
}

#[tokio::test]
async fn updates_state_with_mutators() {
    let agent = Agent::new(AgentOptions {
        stream_fn: Some(scripted_stream_fn(Vec::new())),
        ..Default::default()
    })
    .unwrap();
    agent.set_system_prompt("Custom prompt");
    assert_eq!(agent.system_prompt(), "Custom prompt");
    agent.set_model(model());
    assert_eq!(agent.model(), model());
    agent.set_thinking_level(pi_agent_core::harness::ThinkingLevel::High);
    assert_eq!(agent.thinking_level(), pi_agent_core::harness::ThinkingLevel::High);
    agent.set_thinking_level(pi_agent_core::harness::ThinkingLevel::Max);
    assert_eq!(agent.thinking_level(), pi_agent_core::harness::ThinkingLevel::Max);
    let tools: Vec<Arc<dyn AgentTool>> = vec![Arc::new(TestTool::no_args("test", || text_result("ok")))];
    agent.set_tools(tools.clone());
    assert_eq!(agent.tools().len(), tools.len());
    let messages = vec![user_message("Hello")];
    agent.set_messages(messages.clone());
    assert_eq!(agent.messages(), messages);
    agent.set_messages(Vec::new());
    assert!(agent.messages().is_empty());
}

#[tokio::test]
async fn supports_steering_and_follow_up_queues() {
    let agent = Agent::new(AgentOptions {
        stream_fn: Some(scripted_stream_fn(Vec::new())),
        ..Default::default()
    })
    .unwrap();
    agent.steer(user_message("Steering message"));
    agent.follow_up(user_message("Follow-up message"));
    assert!(!agent.messages().iter().any(|message| matches!(
        message,
        AgentMessage::User(user) if matches!(&user.content, UserContent::Text(text) if text == "Steering message")
    )));
    assert!(agent.has_queued_messages());
    agent.clear_all_queues();
    assert!(!agent.has_queued_messages());
}

#[tokio::test]
async fn abort_is_a_noop_without_an_active_run() {
    let agent = Agent::new(AgentOptions {
        stream_fn: Some(scripted_stream_fn(Vec::new())),
        ..Default::default()
    })
    .unwrap();
    agent.abort();
}

#[tokio::test]
async fn reset_during_pending_response_keeps_run_reserved_and_completes() {
    let release_response = Arc::new(tokio::sync::Notify::new());
    let release_hook = Arc::clone(&release_response);
    let response_pending = Arc::new(tokio::sync::Notify::new());
    let pending_hook = Arc::clone(&response_pending);
    let stream_fn: pi_agent_core::agent::StreamFn = Arc::new(move |_model, _context, _options| {
        let release_hook = Arc::clone(&release_hook);
        let pending_hook = Arc::clone(&pending_hook);
        Box::pin(async move {
            pending_hook.notify_one();
            let (sender, stream) = create_assistant_message_event_stream();
            sender.push(AssistantMessageEvent::Start {
                partial: AssistantMessage::empty("openai-responses", "openai", "mock", 1000.0),
            });
            tokio::spawn(async move {
                release_hook.notified().await;
                sender.push(AssistantMessageEvent::Done {
                    reason: pi_ai::types::DoneReason::Stop,
                    message: text_assistant("Done"),
                });
            });
            Ok(stream)
        })
    });
    let agent = Agent::new(AgentOptions {
        stream_fn: Some(stream_fn),
        ..Default::default()
    })
    .unwrap();
    let agent_clone = agent.clone();
    let prompt = tokio::spawn(async move { agent_clone.prompt("Hello").await.unwrap() });
    // `is_streaming` turns on before the prompt is appended; wait for the model request.
    response_pending.notified().await;
    assert!(agent.is_streaming());
    assert_eq!(
        agent
            .messages()
            .iter()
            .map(pi_agent_core::AgentMessage::role)
            .collect::<Vec<_>>(),
        vec!["user"]
    );
    agent.reset();
    assert!(!agent.is_streaming());
    assert!(agent.signal().is_some());
    assert!(agent.messages().is_empty());
    release_response.notify_one();
    prompt.await.unwrap();
    assert!(!agent.is_streaming());
    assert_eq!(
        agent
            .messages()
            .iter()
            .map(pi_agent_core::AgentMessage::role)
            .collect::<Vec<_>>(),
        vec!["assistant"]
    );
}

#[tokio::test]
async fn rejects_prompt_while_streaming() {
    let agent = aborting_agent().await;
    let agent_clone = agent.clone();
    let first_prompt = tokio::spawn(async move { agent_clone.prompt("First message").await });
    while !agent.is_streaming() {
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    let error = agent.prompt("Second message").await.unwrap_err();
    assert_eq!(
        error.to_string(),
        "Agent is already processing a prompt. Use steer() or followUp() to queue messages, or wait for completion."
    );
    agent.abort();
    first_prompt.await.unwrap().unwrap();
}

#[tokio::test]
async fn rejects_continue_while_streaming() {
    let agent = aborting_agent().await;
    let agent_clone = agent.clone();
    let first_prompt = tokio::spawn(async move { agent_clone.prompt("First message").await });
    while !agent.is_streaming() {
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    let error = agent.continue_run(ContinueOptions::default()).await.unwrap_err();
    assert_eq!(
        error.to_string(),
        "Agent is already processing. Wait for completion before continuing."
    );
    agent.abort();
    first_prompt.await.unwrap().unwrap();
}

#[tokio::test]
async fn continue_processes_queued_follow_up_after_assistant_turn() {
    let agent = Agent::new(AgentOptions {
        stream_fn: Some(scripted_stream_fn(vec![Script::message(text_assistant("Processed"))])),
        ..Default::default()
    })
    .unwrap();
    agent.set_messages(vec![
        user_block_message("Initial"),
        AgentMessage::Assistant(Box::new(text_assistant("Initial response"))),
    ]);
    agent.follow_up(user_block_message("Queued follow-up"));
    agent.continue_run(ContinueOptions::default()).await.unwrap();
    let has_follow_up = agent.messages().iter().any(|message| match message {
        AgentMessage::User(user) => match &user.content {
            UserContent::Text(text) => text == "Queued follow-up",
            UserContent::Blocks(blocks) => blocks.iter().any(|block| {
                matches!(
                    block,
                    pi_ai::types::TextOrImageContent::Text(text) if text.text == "Queued follow-up"
                )
            }),
        },
        _ => false,
    });
    assert!(has_follow_up);
    assert_eq!(agent.messages().last().unwrap().role(), "assistant");
}

#[tokio::test]
async fn continue_keeps_one_at_a_time_steering_from_assistant_tail() {
    let response_count = Arc::new(AtomicUsize::new(0));
    let response_count_hook = Arc::clone(&response_count);
    let stream_fn: pi_agent_core::agent::StreamFn = Arc::new(move |_model, _context, _options| {
        let count = response_count_hook.fetch_add(1, Ordering::SeqCst) + 1;
        Box::pin(async move {
            let (sender, stream) = create_assistant_message_event_stream();
            sender.push(AssistantMessageEvent::Done {
                reason: pi_ai::types::DoneReason::Stop,
                message: text_assistant(&format!("Processed {count}")),
            });
            Ok(stream)
        })
    });
    let agent = Agent::new(AgentOptions {
        stream_fn: Some(stream_fn),
        ..Default::default()
    })
    .unwrap();
    agent.set_messages(vec![
        user_block_message("Initial"),
        AgentMessage::Assistant(Box::new(text_assistant("Initial response"))),
    ]);
    agent.steer(user_block_message("Steering 1"));
    agent.steer(user_block_message("Steering 2"));
    agent.continue_run(ContinueOptions::default()).await.unwrap();
    let messages = agent.messages();
    let recent: Vec<JsString> = messages
        .iter()
        .rev()
        .take(4)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .map(pi_agent_core::AgentMessage::role)
        .collect();
    assert_eq!(recent, vec!["user", "assistant", "user", "assistant"]);
    assert_eq!(response_count.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn keeps_legacy_prepare_next_turn_signal_callback_behavior() {
    let tool = TestTool::no_args("noop", || text_result("ok"));
    let request_count = Arc::new(AtomicUsize::new(0));
    let request_count_hook = Arc::clone(&request_count);
    let saw_signal = Arc::new(AtomicBool::new(false));
    let saw_signal_hook = Arc::clone(&saw_signal);
    let agent = Agent::new(AgentOptions {
        initial_state: Some(pi_agent_core::agent::AgentInitialState {
            tools: Some(vec![Arc::new(tool)]),
            ..Default::default()
        }),
        prepare_next_turn: Some(Arc::new(move |signal| {
            saw_signal_hook.store(signal.is_some(), Ordering::SeqCst);
            Box::pin(async { Ok(None) })
        })),
        stream_fn: Some({
            let request_count_hook = Arc::clone(&request_count_hook);
            Arc::new(move |_model, _context, _options| {
                let call = request_count_hook.fetch_add(1, Ordering::SeqCst);
                Box::pin(async move {
                    let (sender, stream) = create_assistant_message_event_stream();
                    let message = if call == 0 {
                        tool_use(vec![AssistantContent::ToolCall(tool_call("tool-1", "noop", json!({})))])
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
        }),
        ..Default::default()
    })
    .unwrap();
    agent.prompt("start").await.unwrap();
    assert_eq!(request_count.load(Ordering::SeqCst), 2);
    assert!(saw_signal.load(Ordering::SeqCst));
}
