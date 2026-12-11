//! Agent construction, subscriptions, and run lifecycle.

use super::*;

#[tokio::test]
async fn preserves_streamed_partial_on_abort_without_duplicate_start() {
    let partial = text_assistant("already delivered");
    let partial_hook = partial.clone();
    let agent = Agent::new(AgentOptions {
        stream_fn: Some(Arc::new(move |_, _, _| {
            let partial = partial_hook.clone();
            Box::pin(async move {
                let (sender, stream) = create_assistant_message_event_stream();
                sender.push(AssistantMessageEvent::Start { partial });
                std::mem::forget(sender);
                Ok(stream)
            })
        })),
        ..Default::default()
    })
    .unwrap();
    let events = Arc::new(Mutex::new(Vec::new()));
    agent.subscribe(message_listener(Arc::clone(&events)));
    let abort_agent = agent.clone();
    agent.subscribe(Arc::new(move |event, _| {
        if matches!(
            event,
            AgentEvent::MessageStart {
                message: AgentMessage::Assistant(_)
            }
        ) {
            abort_agent.abort();
        }
        Box::pin(async { Ok(()) })
    }));
    agent.prompt("start").await.unwrap();
    let messages = agent.messages();
    let failure = messages.last().unwrap().as_assistant().unwrap();
    assert_eq!(failure.content, partial.content);
    assert_eq!(failure.stop_reason, StopReason::Aborted);
    let recorded_events = events.lock().unwrap();
    let aborted_message_end = recorded_events
        .iter()
        .position(|event| {
            matches!(
                event,
                AgentEvent::MessageEnd {
                    message: AgentMessage::Assistant(message),
                } if message.stop_reason == StopReason::Aborted
            )
        })
        .expect("aborted assistant message end");
    let model_request_end = recorded_events
        .iter()
        .position(|event| matches!(event, AgentEvent::ModelRequestEnd))
        .expect("model request end");
    assert!(aborted_message_end < model_request_end);
    let starts = recorded_events
        .iter()
        .filter(|event| {
            matches!(
                event,
                AgentEvent::MessageStart {
                    message: AgentMessage::Assistant(_)
                }
            )
        })
        .count();
    assert_eq!(starts, 1);
}

#[tokio::test]
async fn steering_after_response_end_does_not_abort_the_completed_request() {
    let requests = Arc::new(Mutex::new(Vec::<(pi_ai::types::Context, Option<AbortSignal>)>::new()));
    let requests_hook = Arc::clone(&requests);
    let request_count = Arc::new(AtomicUsize::new(0));
    let request_count_hook = Arc::clone(&request_count);
    let agent = Agent::new(AgentOptions {
        stream_fn: Some(Arc::new(move |_model, context, options: SimpleStreamOptions| {
            let request = request_count_hook.fetch_add(1, Ordering::SeqCst) + 1;
            requests_hook
                .lock()
                .unwrap()
                .push((context, options.stream.request.signal));
            Box::pin(async move {
                let (sender, stream) = create_assistant_message_event_stream();
                sender.push(AssistantMessageEvent::Done {
                    reason: pi_ai::types::DoneReason::Stop,
                    message: text_assistant(if request == 1 { "first answer" } else { "done" }),
                });
                Ok(stream)
            })
        })),
        ..Default::default()
    })
    .unwrap();
    let steer_agent = agent.clone();
    let request_count_listener = Arc::clone(&request_count);
    agent.subscribe(Arc::new(move |event, _| {
        if matches!(
            event,
            AgentEvent::MessageEnd {
                message: AgentMessage::Assistant(assistant),
            } if assistant.stop_reason == StopReason::Stop
                && request_count_listener.load(Ordering::SeqCst) == 1
        ) {
            steer_agent.steer(user_message("change course"));
        }
        Box::pin(async { Ok(()) })
    }));

    agent.prompt("hello").await.unwrap();

    let requests = requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    assert!(!requests[0].1.as_ref().unwrap().aborted());
    let second_messages = serde_json::to_value(&requests[1].0.messages).unwrap();
    assert_eq!(second_messages[2]["content"], "change course");
    let assistant_reasons: Vec<_> = agent
        .messages()
        .iter()
        .filter_map(AgentMessage::as_assistant)
        .map(|message| message.stop_reason)
        .collect();
    assert_eq!(assistant_reasons, vec![StopReason::Stop, StopReason::Stop]);
}

#[tokio::test]
async fn reset_clears_state_during_active_run_without_aborting_it() {
    let agent = Agent::new(AgentOptions {
        stream_fn: Some(scripted_stream_fn(vec![Script::message(text_assistant("ok"))])),
        ..Default::default()
    })
    .unwrap();
    let reset_agent = agent.clone();
    agent.subscribe(Arc::new(move |event, _| {
        if matches!(event, AgentEvent::ModelRequestStart) {
            reset_agent.follow_up(user_message("later"));
            reset_agent.reset();
            assert!(reset_agent.messages().is_empty());
            assert!(!reset_agent.is_streaming());
            assert!(!reset_agent.has_queued_messages());
            assert!(!reset_agent.signal().unwrap().aborted());
        }
        Box::pin(async { Ok(()) })
    }));
    agent.prompt("start").await.unwrap();
    assert_eq!(agent.messages().len(), 1);
}

#[tokio::test]
async fn defaults_to_compat_stream_without_registration() {
    let agent = Agent::new(AgentOptions::default()).expect("frozen constructor has a built-in default");
    agent.prompt("hello").await.unwrap();
    let messages = agent.messages();
    let failure = messages.last().unwrap().as_assistant().unwrap();
    assert_eq!(failure.stop_reason, StopReason::Error);
    assert!(
        failure
            .error_message
            .as_ref()
            .is_some_and(|message| message.contains("unknown"))
    );
}

#[tokio::test]
async fn subscriptions_use_live_set_iteration_and_deduplicate_listeners() {
    let agent = Agent::new(AgentOptions {
        stream_fn: Some(scripted_stream_fn(vec![Script::message(text_assistant("ok"))])),
        ..Default::default()
    })
    .unwrap();
    let removed = Arc::new(Mutex::new(None));
    let observed = Arc::new(Mutex::new(Vec::new()));
    let control = agent.clone();
    let removed_hook = removed.clone();
    let observed_hook = observed.clone();
    let first: AgentListener = Arc::new(move |event, _| {
        if matches!(event, AgentEvent::AgentStart) {
            control.unsubscribe(removed_hook.lock().unwrap().unwrap());
            let observed = observed_hook.clone();
            control.subscribe(Arc::new(move |event, _| {
                if matches!(event, AgentEvent::AgentStart) {
                    observed.lock().unwrap().push("added");
                }
                Box::pin(async { Ok(()) })
            }));
        }
        Box::pin(async { Ok(()) })
    });
    let id = agent.subscribe(first.clone());
    assert_eq!(agent.subscribe(first), id);
    let observed_hook = observed.clone();
    *removed.lock().unwrap() = Some(agent.subscribe(Arc::new(move |event, _| {
        if matches!(event, AgentEvent::AgentStart) {
            observed_hook.lock().unwrap().push("removed");
        }
        Box::pin(async { Ok(()) })
    })));
    agent.prompt("hello").await.unwrap();
    assert_eq!(*observed.lock().unwrap(), vec!["added"]);
}

/// The child run's stderr carries the frozen `console.error(label, error)` text (stack omitted).
#[test]
fn listener_errors_are_reported_on_stderr_like_console_error() {
    let output = std::process::Command::new(std::env::current_exe().expect("test executable"))
        .args([
            "--exact",
            "agent::part_1::listener_errors_do_not_interrupt_other_listeners_or_the_run",
            "--nocapture",
            "--test-threads=1",
        ])
        .output()
        .expect("child test run");
    assert!(output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("Agent event listener error (agent_start): Error: listener rejected\n"),
        "{stderr}"
    );
}

#[tokio::test]
async fn listener_errors_do_not_interrupt_other_listeners_or_the_run() {
    let agent = Agent::new(AgentOptions {
        stream_fn: Some(scripted_stream_fn(vec![Script::message(text_assistant("ok"))])),
        ..Default::default()
    })
    .unwrap();
    agent.subscribe(Arc::new(|_, _| {
        Box::pin(async { Err(pi_agent_core::AgentError::new("listener rejected")) })
    }));
    let events = Arc::new(Mutex::new(Vec::new()));
    agent.subscribe(message_listener(events.clone()));
    agent.prompt("hello").await.unwrap();
    assert!(matches!(
        events.lock().unwrap().last(),
        Some(AgentEvent::AgentEnd { .. })
    ));
    assert_eq!(agent.messages().len(), 2);
    assert!(agent.error_message().is_none());
}

#[tokio::test]
async fn prepare_next_turn_reads_replaced_hook_after_turn_listeners() {
    let prompts = Arc::new(Mutex::new(Vec::new()));
    let prompts_hook = prompts.clone();
    let responses = scripted_stream_fn(vec![
        Script::message(tool_use(vec![AssistantContent::ToolCall(tool_call(
            "call",
            "lookup",
            json!({}),
        ))])),
        Script::message(text_assistant("done")),
    ]);
    let agent = Agent::new(AgentOptions {
        initial_state: Some(pi_agent_core::AgentInitialState {
            tools: Some(vec![Arc::new(TestTool::no_args("lookup", || text_result("found")))]),
            ..Default::default()
        }),
        prepare_next_turn_with_context: Some(Arc::new(|_, _| Box::pin(async { Ok(None) }))),
        stream_fn: Some(Arc::new(move |model, context, options| {
            prompts_hook.lock().unwrap().push(context.system_prompt.clone());
            responses(model, context, options)
        })),
        ..Default::default()
    })
    .unwrap();
    let control = agent.clone();
    agent.subscribe(Arc::new(move |event, _| {
        if matches!(event, AgentEvent::TurnEnd { .. }) {
            control.set_prepare_next_turn_with_context(Some(Arc::new(|turn, _| {
                Box::pin(async move {
                    let mut context = turn.context;
                    context.system_prompt = "replaced hook".into();
                    Ok(Some(pi_agent_core::AgentLoopTurnUpdate {
                        context: Some(context),
                        model: None,
                        thinking_level: None,
                    }))
                })
            })));
        }
        Box::pin(async { Ok(()) })
    }));
    agent.prompt("hello").await.unwrap();
    assert_eq!(
        prompts.lock().unwrap()[1].as_ref(),
        Some(&JsString::from("replaced hook"))
    );
}

#[tokio::test]
async fn forwards_frozen_agent_callbacks_and_mutable_provider_configuration() {
    let observed = Arc::new(Mutex::new(Vec::new()));
    let observed_hook = observed.clone();
    let agent = Agent::new(AgentOptions {
        stream_fn: Some(scripted_stream_fn(Vec::new())),
        on_payload: Some(Arc::new(|payload, _| Box::pin(async move { Ok(Some(payload)) }))),
        on_response: Some(Arc::new(|_, _| Box::pin(async { Ok(()) }))),
        on_retry: Some(Arc::new(|_, _| Ok(()))),
        ..Default::default()
    })
    .unwrap();
    agent.set_transform_context(Some(Arc::new(|_, _| {
        Box::pin(async { Ok(vec![user_message("transformed")]) })
    })));
    agent.set_convert_to_llm(Arc::new(|messages| {
        Box::pin(async move {
            assert_eq!(messages[0], user_message("transformed"));
            Ok(vec![pi_ai::types::Message::User(user("converted"))])
        })
    }));
    agent.set_get_api_key(Some(Arc::new(|_| Box::pin(async { Some("new-key".into()) }))));
    agent.set_stream_fn(Arc::new(move |_, context, options| {
        observed_hook.lock().unwrap().push((
            context.messages,
            options.stream.request.api_key,
            options.stream.request.on_payload.is_some(),
            options.stream.request.on_response.is_some(),
            options.stream.on_retry.is_some(),
            options.thinking_budgets.and_then(|budgets| budgets.low),
            options.stream.request.max_retry_delay_ms,
        ));
        Box::pin(async {
            let (sender, stream) = create_assistant_message_event_stream();
            sender.push(AssistantMessageEvent::Done {
                reason: pi_ai::types::DoneReason::Stop,
                message: text_assistant("new stream"),
            });
            Ok(stream)
        })
    }));
    agent.prompt("hello").await.unwrap();
    agent.set_on_payload(None);
    agent.set_on_response(None);
    agent.set_on_retry(None);
    agent.set_get_api_key(None);
    agent.set_thinking_budgets(Some(pi_ai::types::ThinkingBudgets {
        low: Some(42.0),
        ..Default::default()
    }));
    agent.set_max_retry_delay_ms(Some(123.0));
    let prepared = Arc::new(AtomicBool::new(false));
    let prepared_hook = prepared.clone();
    agent.set_prepare_next_turn(Some(Arc::new(move |signal| {
        prepared_hook.store(signal.is_some(), Ordering::SeqCst);
        Box::pin(async { Ok(None) })
    })));
    agent.prompt("again").await.unwrap();
    assert!(prepared.load(Ordering::SeqCst));
    let observed = observed.lock().unwrap();
    assert_eq!(
        observed[0],
        (
            vec![pi_ai::types::Message::User(user("converted"))],
            Some("new-key".into()),
            true,
            true,
            true,
            None,
            None
        )
    );
    assert_eq!(
        observed[1],
        (
            vec![pi_ai::types::Message::User(user("converted"))],
            None,
            false,
            false,
            false,
            Some(42.0),
            Some(123.0)
        )
    );
}

#[tokio::test]
async fn empty_assistant_error_text_does_not_set_state_error() {
    let mut message = text_assistant("ok");
    message.error_message = Some(JsString::default());
    let agent = Agent::new(AgentOptions {
        stream_fn: Some(scripted_stream_fn(vec![Script::message(message)])),
        ..Default::default()
    })
    .unwrap();
    agent.prompt("hello").await.unwrap();
    assert_eq!(agent.error_message(), None);
}

#[tokio::test]
async fn creates_agent_with_default_state() {
    let agent = Agent::new(AgentOptions {
        stream_fn: Some(scripted_stream_fn(Vec::new())),
        ..Default::default()
    })
    .unwrap();
    assert_eq!(agent.system_prompt(), "");
    assert_eq!(agent.model().id, "unknown");
    assert_eq!(agent.thinking_level(), pi_agent_core::harness::ThinkingLevel::Off);
    assert!(agent.tools().is_empty());
    assert!(agent.messages().is_empty());
    assert!(!agent.is_streaming());
    assert!(!agent.is_model_request_active());
    assert!(agent.streaming_message().is_none());
    assert!(agent.pending_tool_calls().is_empty());
    assert!(agent.error_message().is_none());
}

#[tokio::test]
async fn creates_agent_with_custom_initial_state() {
    let agent = Agent::new(AgentOptions {
        stream_fn: Some(scripted_stream_fn(Vec::new())),
        initial_state: Some(pi_agent_core::agent::AgentInitialState {
            system_prompt: Some(JsString::from("You are a helpful assistant.")),
            model: Some(model()),
            thinking_level: Some(pi_agent_core::harness::ThinkingLevel::Low),
            ..Default::default()
        }),
        ..Default::default()
    })
    .unwrap();
    assert_eq!(agent.system_prompt(), "You are a helpful assistant.");
    assert_eq!(agent.model(), model());
    assert_eq!(agent.thinking_level(), pi_agent_core::harness::ThinkingLevel::Low);
}

#[tokio::test]
async fn subscribes_to_events_and_unsubscribes() {
    let agent = Agent::new(AgentOptions {
        stream_fn: Some(scripted_stream_fn(Vec::new())),
        ..Default::default()
    })
    .unwrap();
    let event_count = Arc::new(AtomicUsize::new(0));
    let event_count_hook = Arc::clone(&event_count);
    let subscription = agent.subscribe(Arc::new(move |_event, _signal| {
        let event_count_hook = Arc::clone(&event_count_hook);
        Box::pin(async move {
            event_count_hook.fetch_add(1, Ordering::SeqCst);
            Ok(())
        })
    }));
    assert_eq!(event_count.load(Ordering::SeqCst), 0);
    agent.set_system_prompt("Test prompt");
    assert_eq!(event_count.load(Ordering::SeqCst), 0);
    assert_eq!(agent.system_prompt(), "Test prompt");
    agent.unsubscribe(subscription);
    agent.set_system_prompt("Another prompt");
    assert_eq!(event_count.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn emits_full_lifecycle_events_for_run_failures() {
    let agent = Agent::new(AgentOptions {
        stream_fn: Some(scripted_stream_fn(Vec::new())),
        convert_to_llm: Some(Arc::new(|_messages| {
            Box::pin(async { Err(pi_agent_core::agent::AgentError::new("provider exploded")) })
        })),
        ..Default::default()
    })
    .unwrap();
    let events = Arc::new(Mutex::new(Vec::new()));
    agent.subscribe(message_listener(Arc::clone(&events)));
    agent.prompt("hello").await.unwrap();
    assert_eq!(
        event_types(&events.lock().unwrap()),
        vec![
            "agent_start",
            "turn_start",
            "message_start",
            "message_end",
            "model_request_start",
            "model_request_end",
            "message_start",
            "message_end",
            "turn_end",
            "agent_end",
        ]
    );
    let messages = agent.messages();
    let last = messages.last().unwrap();
    let assistant = last.as_assistant().expect("assistant failure message");
    assert_eq!(assistant.stop_reason, StopReason::Error);
    assert_eq!(
        assistant.error_message.as_ref(),
        Some(&JsString::from("provider exploded"))
    );
    assert_eq!(
        agent.error_message().as_ref(),
        Some(&JsString::from("provider exploded"))
    );
}

/// A stream acquisition rejection becomes the run's assistant error at Agent's own catch, and the
/// run state is cleared so the next prompt runs normally.
#[tokio::test]
async fn stream_acquisition_failure_ends_the_run_and_the_next_prompt_succeeds() {
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_hook = Arc::clone(&calls);
    let agent = Agent::new(AgentOptions {
        stream_fn: Some(Arc::new(move |_model, _context, _options| {
            let call = calls_hook.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move {
                if call == 0 {
                    return Err(pi_agent_core::agent::AgentError::new("acquisition refused"));
                }
                let (sender, stream) = create_assistant_message_event_stream();
                sender.push(AssistantMessageEvent::Done {
                    reason: pi_ai::types::DoneReason::Stop,
                    message: text_assistant("recovered"),
                });
                Ok(stream)
            })
        })),
        ..Default::default()
    })
    .unwrap();
    let events = Arc::new(Mutex::new(Vec::new()));
    agent.subscribe(message_listener(Arc::clone(&events)));

    agent.prompt("first").await.unwrap();
    assert!(!agent.is_streaming());
    let failed = agent
        .messages()
        .last()
        .unwrap()
        .as_assistant()
        .cloned()
        .expect("assistant error");
    assert_eq!(failed.stop_reason, StopReason::Error);
    assert_eq!(failed.error_message, Some(JsString::from("acquisition refused")));
    assert_eq!(agent.error_message(), Some(JsString::from("acquisition refused")));
    assert_eq!(event_types(&events.lock().unwrap()).last().copied(), Some("agent_end"));

    agent.prompt("second").await.unwrap();
    assert!(!agent.is_streaming());
    assert_eq!(agent.error_message(), None);
    let recovered = agent
        .messages()
        .last()
        .unwrap()
        .as_assistant()
        .cloned()
        .expect("assistant reply");
    assert_eq!(recovered.stop_reason, StopReason::Stop);
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn awaits_async_subscribers_before_prompt_resolves() {
    let agent = Agent::new(AgentOptions {
        stream_fn: Some(scripted_stream_fn(vec![Script::message(text_assistant("ok"))])),
        ..Default::default()
    })
    .unwrap();
    let barrier = Arc::new(tokio::sync::Notify::new());
    let listener_entered = Arc::new(tokio::sync::Notify::new());
    let listener_finished = Arc::new(AtomicBool::new(false));
    let barrier_hook = Arc::clone(&barrier);
    let entered_hook = Arc::clone(&listener_entered);
    let listener_finished_hook = Arc::clone(&listener_finished);
    agent.subscribe(Arc::new(move |event, _signal| {
        let barrier_hook = Arc::clone(&barrier_hook);
        let entered_hook = Arc::clone(&entered_hook);
        let listener_finished_hook = Arc::clone(&listener_finished_hook);
        let is_agent_end = matches!(event, AgentEvent::AgentEnd { .. });
        Box::pin(async move {
            if is_agent_end {
                entered_hook.notify_one();
                barrier_hook.notified().await;
                listener_finished_hook.store(true, Ordering::SeqCst);
            }
            Ok(())
        })
    }));
    let prompt_resolved = Arc::new(AtomicBool::new(false));
    let prompt_resolved_hook = Arc::clone(&prompt_resolved);
    let agent_clone = agent.clone();
    let prompt = tokio::spawn(async move {
        agent_clone.prompt("hello").await.unwrap();
        prompt_resolved_hook.store(true, Ordering::SeqCst);
    });
    listener_entered.notified().await;
    assert!(!prompt_resolved.load(Ordering::SeqCst));
    assert!(!listener_finished.load(Ordering::SeqCst));
    assert!(agent.is_streaming());
    barrier.notify_one();
    prompt.await.unwrap();
    assert!(listener_finished.load(Ordering::SeqCst));
    assert!(prompt_resolved.load(Ordering::SeqCst));
    assert!(!agent.is_streaming());
}
