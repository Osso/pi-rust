//! Agent option forwarding and steering at block boundaries.

use super::*;

#[tokio::test]
async fn pending_tool_calls_preserve_insertion_order() {
    let barrier = Arc::new(tokio::sync::Barrier::new(2));
    let blocking_tool = |name: &str| {
        let barrier = Arc::clone(&barrier);
        TestTool {
            name: name.to_owned(),
            label: name.to_owned(),
            description: format!("{name} tool"),
            parameters: json!({"type": "object", "properties": {}}),
            execution_mode: None,
            prepare_arguments: None,
            prepare_execution: None,
            execute: Arc::new(move |_id, _params, _signal, _on_update| {
                let barrier = Arc::clone(&barrier);
                Box::pin(async move {
                    barrier.wait().await;
                    Ok(text_result("ok"))
                })
            }),
        }
    };
    let agent = Agent::new(AgentOptions {
        initial_state: Some(pi_agent_core::agent::AgentInitialState {
            tools: Some(vec![Arc::new(blocking_tool("noop"))]),
            ..Default::default()
        }),
        stream_fn: Some(scripted_stream_fn(vec![
            Script::message(tool_use(vec![
                AssistantContent::ToolCall(tool_call("call-b", "noop", json!({}))),
                AssistantContent::ToolCall(tool_call("call-a", "noop", json!({}))),
            ])),
            Script::message(text_assistant("done")),
        ])),
        ..Default::default()
    })
    .unwrap();
    let observed = Arc::new(Mutex::new(Vec::<Vec<String>>::new()));
    let observed_hook = Arc::clone(&observed);
    let agent_hook = agent.clone();
    agent.subscribe(Arc::new(move |event, _signal| {
        if matches!(event, AgentEvent::ToolExecutionStart { .. }) {
            observed_hook
                .lock()
                .unwrap()
                .push(agent_hook.pending_tool_calls().iter().cloned().collect());
        }
        Box::pin(async { Ok(()) })
    }));
    agent.prompt("start").await.unwrap();
    assert_eq!(
        *observed.lock().unwrap(),
        vec![
            vec!["call-b".to_owned()],
            vec!["call-b".to_owned(), "call-a".to_owned()]
        ]
    );
}

#[tokio::test]
async fn forwards_should_stop_after_turn_through_agent_options() {
    let tool = TestTool::no_args("noop", || text_result("tool complete"));
    let request_count = Arc::new(AtomicUsize::new(0));
    let request_count_hook = Arc::clone(&request_count);
    let callback_roles = Arc::new(Mutex::new(Vec::<JsString>::new()));
    let callback_roles_hook = Arc::clone(&callback_roles);
    let agent = Agent::new(AgentOptions {
        initial_state: Some(pi_agent_core::agent::AgentInitialState {
            tools: Some(vec![Arc::new(tool)]),
            ..Default::default()
        }),
        should_stop_after_turn: Some(Arc::new(move |context| {
            *callback_roles_hook.lock().unwrap() = context
                .context
                .messages
                .iter()
                .map(pi_agent_core::AgentMessage::role)
                .collect();
            Box::pin(async { Ok(true) })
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
        }),
        ..Default::default()
    })
    .unwrap();
    agent.prompt("start").await.unwrap();
    assert_eq!(request_count.load(Ordering::SeqCst), 1);
    assert_eq!(
        *callback_roles.lock().unwrap(),
        vec!["user".to_owned(), "assistant".to_owned(), "toolResult".to_owned()]
    );
}

#[tokio::test]
async fn forwards_session_id_to_stream_function_options() {
    let received = Arc::new(Mutex::new(Vec::<Option<JsString>>::new()));
    let received_hook = Arc::clone(&received);
    let agent = Agent::new(AgentOptions {
        session_id: Some(JsString::from("session-abc")),
        stream_fn: Some(Arc::new(move |_model, _context, options: SimpleStreamOptions| {
            received_hook.lock().unwrap().push(options.stream.session_id);
            Box::pin(async move {
                let (sender, stream) = create_assistant_message_event_stream();
                sender.push(AssistantMessageEvent::Done {
                    reason: pi_ai::types::DoneReason::Stop,
                    message: text_assistant("ok"),
                });
                Ok(stream)
            })
        })),
        ..Default::default()
    })
    .unwrap();
    agent.prompt("hello").await.unwrap();
    assert_eq!(
        received.lock().unwrap().last().cloned().flatten().as_ref(),
        Some(&JsString::from("session-abc"))
    );
    agent.set_session_id(Some(JsString::from("session-def")));
    assert_eq!(agent.session_id().as_ref(), Some(&JsString::from("session-def")));
    agent.prompt("hello again").await.unwrap();
    assert_eq!(
        received.lock().unwrap().last().cloned().flatten().as_ref(),
        Some(&JsString::from("session-def"))
    );
}

#[tokio::test]
async fn prompt_accepts_agent_messages_and_batches() {
    let agent = Agent::new(AgentOptions {
        stream_fn: Some(scripted_stream_fn(vec![
            Script::message(text_assistant("one")),
            Script::message(text_assistant("two")),
        ])),
        ..Default::default()
    })
    .unwrap();
    agent
        .prompt(PromptInput::Message(Box::new(user_message("single"))))
        .await
        .unwrap();
    agent
        .prompt(PromptInput::Messages(vec![user_message("a"), user_message("b")]))
        .await
        .unwrap();
    let messages = agent.messages();
    let roles: Vec<JsString> = messages.iter().map(pi_agent_core::AgentMessage::role).collect();
    assert_eq!(roles, vec!["user", "assistant", "user", "user", "assistant"]);
}

#[tokio::test(start_paused = true)]
async fn thinking_rates_follow_provider_block_times_and_reasoning_usage() {
    use pi_ai::types::{DoneReason, ThinkingContent};
    use tokio::time::{Duration, advance};

    for (blocks, live, final_usage) in [(1, None, Some(12.0)), (2, Some(12.0), Some(12.0)), (1, None, None)] {
        let agent = Agent::new(AgentOptions {
            stream_fn: Some(Arc::new(move |_, _, _| {
                Box::pin(async move {
                    let (sender, stream) = create_assistant_message_event_stream();
                    let mut message = assistant(vec![], StopReason::Stop);
                    sender.push(AssistantMessageEvent::Start {
                        partial: message.clone(),
                    });
                    for (content_index, text) in ["a", "bcd"].into_iter().take(blocks).enumerate() {
                        message
                            .content
                            .push(AssistantContent::Thinking(ThinkingContent::new(text)));
                        sender.push(AssistantMessageEvent::ThinkingStart {
                            content_index,
                            partial: message.clone(),
                        });
                        advance(Duration::from_millis([2, 3][content_index])).await;
                        message.usage.reasoning = live;
                        sender.push(AssistantMessageEvent::ThinkingEnd {
                            content_index,
                            content: text.into(),
                            partial: message.clone(),
                        });
                        advance(Duration::from_secs(5)).await;
                    }
                    message.usage.reasoning = final_usage;
                    sender.push(AssistantMessageEvent::Done {
                        reason: DoneReason::Stop,
                        message,
                    });
                    Ok(stream)
                })
            })),
            ..Default::default()
        })
        .unwrap();
        let events = Arc::new(Mutex::new(Vec::new()));
        agent.subscribe(message_listener(events.clone()));
        agent.prompt("hello").await.unwrap();
        let events = events.lock().unwrap();
        let updates: Vec<_> = events
            .iter()
            .filter_map(|event| match event {
                AgentEvent::MessageUpdate {
                    message: AgentMessage::Assistant(message),
                    assistant_message_event,
                } => {
                    let AssistantMessageEvent::ThinkingEnd { partial, .. } = assistant_message_event.as_ref() else {
                        return None;
                    };
                    assert_eq!(message.content, partial.content);
                    Some(json!(message.content))
                }
                _ => None,
            })
            .collect();
        let ended = events
            .iter()
            .find_map(|event| match event {
                AgentEvent::MessageEnd {
                    message: AgentMessage::Assistant(message),
                } => Some(json!(message.content)),
                _ => None,
            })
            .unwrap();
        assert_eq!(updates.len(), blocks);
        if live.is_none() {
            assert_eq!(updates[0], json!([{"type":"thinking","thinking":"a"}]));
        } else {
            assert_eq!(updates[1], ended);
        }
        match (blocks, final_usage) {
            (_, None) => assert_eq!(ended, updates[0]),
            (1, _) => assert_eq!(
                ended,
                json!([{"type":"thinking","thinking":"a","tokensPerSecond":6000.0,"tokensPerSecondEstimated":false}])
            ),
            _ => assert_eq!(
                ended,
                json!([
                    {"type":"thinking","thinking":"a","tokensPerSecond":1500.0,"tokensPerSecondEstimated":true},
                    {"type":"thinking","thinking":"bcd","tokensPerSecond":3000.0,"tokensPerSecondEstimated":true}
                ])
            ),
        }
    }
}

#[tokio::test]
async fn steering_waits_for_a_thinking_block_and_replays_its_completed_content() {
    use pi_ai::types::ThinkingContent;
    use tokio::sync::{Notify, oneshot};

    let requests = Arc::new(Mutex::new(Vec::<(pi_ai::types::Context, Option<AbortSignal>)>::new()));
    let requests_hook = Arc::clone(&requests);
    let release_thinking = Arc::new(Notify::new());
    let release_hook = Arc::clone(&release_thinking);
    let (started_tx, started_rx) = oneshot::channel();
    let started_hook = Arc::new(Mutex::new(Some(started_tx)));
    let agent = Agent::new(AgentOptions {
        stream_fn: Some(Arc::new(move |_model, context, options: SimpleStreamOptions| {
            let call = {
                let mut requests = requests_hook.lock().unwrap();
                requests.push((context, options.stream.request.signal));
                requests.len()
            };
            let release_thinking = Arc::clone(&release_hook);
            let started_hook = Arc::clone(&started_hook);
            Box::pin(async move {
                let (sender, stream) = create_assistant_message_event_stream();
                if call == 1 {
                    tokio::spawn(async move {
                        sender.push(AssistantMessageEvent::Start {
                            partial: assistant(Vec::new(), StopReason::Stop),
                        });
                        let open = assistant(
                            vec![AssistantContent::Thinking(ThinkingContent::new("Plan A"))],
                            StopReason::Stop,
                        );
                        sender.push(AssistantMessageEvent::ThinkingStart {
                            content_index: 0,
                            partial: open.clone(),
                        });
                        sender.push(AssistantMessageEvent::ThinkingDelta {
                            content_index: 0,
                            delta: "Plan A".into(),
                            partial: open,
                        });
                        if let Some(started) = started_hook.lock().unwrap().take() {
                            let _ = started.send(());
                        }
                        release_thinking.notified().await;
                        let mut signed = ThinkingContent::new("Plan A");
                        signed.thinking_signature = Some("sig-a".to_owned());
                        let closed = assistant(vec![AssistantContent::Thinking(signed)], StopReason::Stop);
                        sender.push(AssistantMessageEvent::ThinkingEnd {
                            content_index: 0,
                            content: "Plan A".into(),
                            partial: closed.clone(),
                        });
                        sender.push(AssistantMessageEvent::TextStart {
                            content_index: 1,
                            partial: closed,
                        });
                    });
                } else {
                    sender.push(AssistantMessageEvent::Done {
                        reason: pi_ai::types::DoneReason::Stop,
                        message: text_assistant("done"),
                    });
                }
                Ok(stream)
            })
        })),
        ..Default::default()
    })
    .unwrap();

    let prompt_agent = agent.clone();
    let prompt = tokio::spawn(async move { prompt_agent.prompt("hello").await });
    started_rx.await.unwrap();
    let first_signal = requests.lock().unwrap()[0].1.clone().unwrap();
    agent.steer(user_message("change course"));
    assert!(!first_signal.aborted());

    release_thinking.notify_one();
    prompt.await.unwrap().unwrap();

    assert!(first_signal.aborted());
    let requests = requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    let pi_ai::types::Message::Assistant(interrupted) = &requests[1].0.messages[1] else {
        panic!("second request must include the interrupted assistant message");
    };
    assert_eq!(interrupted.stop_reason, StopReason::Stop);
    let mut signed = ThinkingContent::new("Plan A");
    signed.thinking_signature = Some("sig-a".to_owned());
    assert_eq!(
        interrupted.content,
        vec![
            AssistantContent::Thinking(signed),
            AssistantContent::Text(TextContent::new("(Interrupted by a steering message.)")),
        ]
    );
    assert!(matches!(requests[1].0.messages[2], pi_ai::types::Message::User(_)));
}

#[tokio::test]
async fn steering_waits_for_a_text_block_and_replays_its_completed_content() {
    use tokio::sync::{Notify, oneshot};

    let requests = Arc::new(Mutex::new(Vec::<(pi_ai::types::Context, Option<AbortSignal>)>::new()));
    let requests_hook = Arc::clone(&requests);
    let release_text = Arc::new(Notify::new());
    let release_hook = Arc::clone(&release_text);
    let (started_tx, started_rx) = oneshot::channel();
    let started_hook = Arc::new(Mutex::new(Some(started_tx)));
    let agent = Agent::new(AgentOptions {
        stream_fn: Some(Arc::new(move |_model, context, options: SimpleStreamOptions| {
            let call = {
                let mut requests = requests_hook.lock().unwrap();
                requests.push((context, options.stream.request.signal));
                requests.len()
            };
            let release_text = Arc::clone(&release_hook);
            let started_hook = Arc::clone(&started_hook);
            Box::pin(async move {
                let (sender, stream) = create_assistant_message_event_stream();
                if call == 1 {
                    tokio::spawn(async move {
                        sender.push(AssistantMessageEvent::Start {
                            partial: assistant(Vec::new(), StopReason::Stop),
                        });
                        let open = assistant(
                            vec![AssistantContent::Text(TextContent::new("Writing"))],
                            StopReason::Stop,
                        );
                        sender.push(AssistantMessageEvent::TextStart {
                            content_index: 0,
                            partial: open.clone(),
                        });
                        sender.push(AssistantMessageEvent::TextDelta {
                            content_index: 0,
                            delta: "Writing".into(),
                            partial: open,
                        });
                        if let Some(started) = started_hook.lock().unwrap().take() {
                            let _ = started.send(());
                        }
                        release_text.notified().await;
                        let closed = assistant(
                            vec![AssistantContent::Text(TextContent::new("Writing the answer"))],
                            StopReason::Stop,
                        );
                        sender.push(AssistantMessageEvent::TextEnd {
                            content_index: 0,
                            content: "Writing the answer".into(),
                            partial: closed.clone(),
                        });
                        sender.push(AssistantMessageEvent::TextStart {
                            content_index: 1,
                            partial: closed,
                        });
                    });
                } else {
                    sender.push(AssistantMessageEvent::Done {
                        reason: pi_ai::types::DoneReason::Stop,
                        message: text_assistant("done"),
                    });
                }
                Ok(stream)
            })
        })),
        ..Default::default()
    })
    .unwrap();

    let prompt_agent = agent.clone();
    let prompt = tokio::spawn(async move { prompt_agent.prompt("hello").await });
    started_rx.await.unwrap();
    let first_signal = requests.lock().unwrap()[0].1.clone().unwrap();
    agent.steer(user_message("change course"));
    assert!(!first_signal.aborted());

    release_text.notify_one();
    prompt.await.unwrap().unwrap();

    assert!(first_signal.aborted());
    let requests = requests.lock().unwrap();
    let pi_ai::types::Message::Assistant(interrupted) = &requests[1].0.messages[1] else {
        panic!("second request must include the interrupted assistant message");
    };
    assert_eq!(
        interrupted.content,
        vec![
            AssistantContent::Text(TextContent::new("Writing the answer")),
            AssistantContent::Text(TextContent::new("(Interrupted by a steering message.)")),
        ]
    );
    assert_eq!(interrupted.stop_reason, StopReason::Stop);
}

/// QA round 28: steering removed from the queue while its text block is still open no longer
/// interrupts the response; it finishes normally with one request.
#[tokio::test]
async fn cleared_steering_does_not_interrupt_the_open_block() {
    use tokio::sync::{Notify, oneshot};

    let requests = Arc::new(Mutex::new(Vec::<Option<AbortSignal>>::new()));
    let requests_hook = Arc::clone(&requests);
    let release_text = Arc::new(Notify::new());
    let release_hook = Arc::clone(&release_text);
    let (started_tx, started_rx) = oneshot::channel();
    let started_hook = Arc::new(Mutex::new(Some(started_tx)));
    let agent = Agent::new(AgentOptions {
        stream_fn: Some(Arc::new(move |_model, _context, options: SimpleStreamOptions| {
            requests_hook.lock().unwrap().push(options.stream.request.signal);
            let release_text = Arc::clone(&release_hook);
            let started_hook = Arc::clone(&started_hook);
            Box::pin(async move {
                let (sender, stream) = create_assistant_message_event_stream();
                tokio::spawn(async move {
                    sender.push(AssistantMessageEvent::Start {
                        partial: assistant(Vec::new(), StopReason::Stop),
                    });
                    let open = assistant(
                        vec![AssistantContent::Text(TextContent::new("Writing"))],
                        StopReason::Stop,
                    );
                    sender.push(AssistantMessageEvent::TextStart {
                        content_index: 0,
                        partial: open.clone(),
                    });
                    sender.push(AssistantMessageEvent::TextDelta {
                        content_index: 0,
                        delta: "Writing".into(),
                        partial: open,
                    });
                    if let Some(started) = started_hook.lock().unwrap().take() {
                        let _ = started.send(());
                    }
                    release_text.notified().await;
                    let closed = assistant(
                        vec![AssistantContent::Text(TextContent::new("Writing the answer"))],
                        StopReason::Stop,
                    );
                    sender.push(AssistantMessageEvent::TextEnd {
                        content_index: 0,
                        content: "Writing the answer".into(),
                        partial: closed.clone(),
                    });
                    sender.push(AssistantMessageEvent::Done {
                        reason: pi_ai::types::DoneReason::Stop,
                        message: closed,
                    });
                });
                Ok(stream)
            })
        })),
        ..Default::default()
    })
    .unwrap();

    let prompt_agent = agent.clone();
    let prompt = tokio::spawn(async move { prompt_agent.prompt("hello").await });
    started_rx.await.unwrap();
    agent.steer(user_message("change course"));
    assert_eq!(agent.clear_steering_queue().len(), 1);

    release_text.notify_one();
    prompt.await.unwrap().unwrap();

    let requests = requests.lock().unwrap();
    assert_eq!(requests.len(), 1, "no second request after the steering was removed");
    assert!(!requests[0].as_ref().unwrap().aborted());
    assert_eq!(
        agent.messages().last().unwrap().as_assistant().unwrap().content,
        vec![AssistantContent::Text(TextContent::new("Writing the answer"))]
    );
}

#[tokio::test]
async fn abort_after_a_tool_batch_starts_a_paired_failure_turn() {
    let tool_started = Arc::new(tokio::sync::Notify::new());
    let tool_started_hook = Arc::clone(&tool_started);
    let release_tool = Arc::new(tokio::sync::Notify::new());
    let release_tool_hook = Arc::clone(&release_tool);
    let mut tool = TestTool::no_args("wait_tool", || text_result("unexpected"));
    tool.execute = Arc::new(move |_id, _params, _signal, _on_update| {
        let tool_started = Arc::clone(&tool_started_hook);
        let release_tool = Arc::clone(&release_tool_hook);
        Box::pin(async move {
            tool_started.notify_one();
            release_tool.notified().await;
            Ok(text_result("late result"))
        })
    });
    let agent = Agent::new(AgentOptions {
        initial_state: Some(pi_agent_core::agent::AgentInitialState {
            tools: Some(vec![Arc::new(tool)]),
            ..Default::default()
        }),
        stream_fn: Some(scripted_stream_fn(vec![Script::message(tool_use(vec![
            AssistantContent::ToolCall(tool_call("running", "wait_tool", json!({}))),
        ]))])),
        ..Default::default()
    })
    .unwrap();
    let turn_events = Arc::new(Mutex::new(Vec::<&'static str>::new()));
    let observed_turns = Arc::clone(&turn_events);
    agent.subscribe(Arc::new(move |event, _| {
        match event {
            AgentEvent::TurnStart => observed_turns.lock().unwrap().push("turn_start"),
            AgentEvent::TurnEnd { .. } => observed_turns.lock().unwrap().push("turn_end"),
            _ => {}
        }
        Box::pin(async { Ok(()) })
    }));

    let run_agent = agent.clone();
    let prompt = tokio::spawn(async move { run_agent.prompt("run tool").await });
    tool_started.notified().await;
    agent.abort();
    prompt.await.unwrap().unwrap();
    release_tool.notify_one();

    assert_eq!(
        *turn_events.lock().unwrap(),
        vec!["turn_start", "turn_end", "turn_start", "turn_end"]
    );
    assert_eq!(
        agent.messages().last().unwrap().as_assistant().unwrap().stop_reason,
        StopReason::Aborted
    );
}

/// Streams one request that stays open, optionally with a started tool call, until its abort signal fires.
fn abort_waiting_stream(
    tool_call_active: bool,
    request_signal: &Arc<Mutex<Option<AbortSignal>>>,
    request_signal_ready: &Arc<tokio::sync::Notify>,
) -> pi_agent_core::agent::StreamFn {
    let request_signal = Arc::clone(request_signal);
    let request_signal_ready = Arc::clone(request_signal_ready);
    Arc::new(move |_model, _context, options: SimpleStreamOptions| {
        let signal = options.stream.request.signal.unwrap();
        *request_signal.lock().unwrap() = Some(signal.clone());
        request_signal_ready.notify_one();
        Box::pin(async move {
            let (sender, stream) = create_assistant_message_event_stream();
            tokio::spawn(async move {
                sender.push(AssistantMessageEvent::Start {
                    partial: assistant(Vec::new(), StopReason::Stop),
                });
                if tool_call_active {
                    let message = tool_use(vec![AssistantContent::ToolCall(tool_call("call-1", "noop", json!({})))]);
                    sender.push(AssistantMessageEvent::ToolCallStart {
                        content_index: 0,
                        partial: message,
                    });
                }
                signal.wait().await;
                let mut error = if tool_call_active {
                    tool_use(vec![AssistantContent::ToolCall(tool_call("call-1", "noop", json!({})))])
                } else {
                    assistant(Vec::new(), StopReason::Stop)
                };
                error.stop_reason = StopReason::Aborted;
                sender.push(AssistantMessageEvent::Error {
                    reason: pi_ai::types::ErrorReason::Aborted,
                    error,
                });
            });
            Ok(stream)
        })
    })
}

fn is_tool_call_start_update(event: &AgentEvent) -> bool {
    matches!(
        event,
        AgentEvent::MessageUpdate {
            assistant_message_event,
            ..
        } if matches!(assistant_message_event.as_ref(), AssistantMessageEvent::ToolCallStart { .. })
    )
}

/// Wakes `request_started` on each model request and `tool_call_started` on each tool-call start update.
fn notify_request_and_tool_call_starts(
    agent: &Agent,
    request_started: &Arc<tokio::sync::Notify>,
    tool_call_started: &Arc<tokio::sync::Notify>,
) {
    let request_started = Arc::clone(request_started);
    let tool_call_started = Arc::clone(tool_call_started);
    agent.subscribe(Arc::new(move |event, _| {
        if matches!(event, AgentEvent::ModelRequestStart) {
            request_started.notify_one();
        }
        if is_tool_call_start_update(&event) {
            tool_call_started.notify_one();
        }
        Box::pin(async { Ok(()) })
    }));
}

async fn assert_steering_aborts_request(tool_call_active: bool) {
    use tokio::sync::Notify;

    let request_signal = Arc::new(Mutex::new(None::<AbortSignal>));
    let request_signal_ready = Arc::new(Notify::new());
    let request_started = Arc::new(Notify::new());
    let tool_call_started = Arc::new(Notify::new());
    let tool_executions = Arc::new(AtomicUsize::new(0));
    let tool_executions_hook = Arc::clone(&tool_executions);
    let tool = TestTool::no_args("noop", move || {
        tool_executions_hook.fetch_add(1, Ordering::SeqCst);
        text_result("unexpected")
    });
    let agent = Agent::new(AgentOptions {
        initial_state: Some(pi_agent_core::agent::AgentInitialState {
            tools: Some(vec![Arc::new(tool)]),
            ..Default::default()
        }),
        stream_fn: Some(abort_waiting_stream(
            tool_call_active,
            &request_signal,
            &request_signal_ready,
        )),
        ..Default::default()
    })
    .unwrap();
    notify_request_and_tool_call_starts(&agent, &request_started, &tool_call_started);
    let request_agent = agent.clone();
    let prompt = tokio::spawn(async move { request_agent.prompt("start").await });
    if tool_call_active {
        tool_call_started.notified().await;
    } else {
        request_started.notified().await;
    }
    request_signal_ready.notified().await;

    let signal = request_signal.lock().unwrap().clone().unwrap();
    agent.steer(user_message("change course"));
    assert!(signal.aborted());
    prompt.await.unwrap().unwrap();

    assert_eq!(tool_executions.load(Ordering::SeqCst), 0);
    assert_eq!(
        agent.messages().last().unwrap().as_assistant().unwrap().stop_reason,
        StopReason::Aborted
    );
}

#[tokio::test]
async fn steering_aborts_before_a_block_and_during_a_tool_call() {
    for tool_call_active in [false, true] {
        assert_steering_aborts_request(tool_call_active).await;
    }
}
