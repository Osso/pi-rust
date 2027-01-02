//! Agent loop tool execution order and parallelism.

use super::*;

#[tokio::test]
async fn prepare_execution_errors_abort_the_run() {
    let mut tool = TestTool::new("echo", |_id, _params| text_result("ok"));
    tool.parameters = serde_json::json!({"type": "object", "properties": {"value": {"type": "string"}}});
    tool.prepare_execution = Some(Arc::new(|_id, _signal| {
        Box::pin(async { Err(pi_agent_core::agent::ToolError::new("prepareExecution exploded")) })
    }));
    let stream = agent_loop(
        vec![agent_message(user("echo"))],
        context(Vec::new(), vec![Arc::new(tool)]),
        config(),
        None,
        Some(scripted_stream_fn(vec![Script::message(tool_use(vec![
            AssistantContent::ToolCall(tool_call("tool-1", "echo", json!({"value": "x"}))),
        ]))])),
    );
    let (_, failure) = collect_events_allowing_failure(stream).await;
    assert_eq!(failure.as_ref(), Some(&JsString::from("prepareExecution exploded")));
}

// Keep the burst on one worker so the original task scheduling is reproducible.
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn burst_tool_updates_enter_sink_in_producer_order_before_end() {
    let mut tool = TestTool::no_args("report", || text_result("done"));
    tool.execute = Arc::new(|_id, _args, _signal, on_update| {
        Box::pin(async move {
            for phase in ["phase 1", "phase 2", "phase 3"] {
                on_update(text_result(phase))?;
            }
            Ok(text_result("done"))
        })
    });

    let observed = Arc::new(Mutex::new(Vec::<JsString>::new()));
    let sink: AgentEventSink = {
        let observed = Arc::clone(&observed);
        let release_first = Arc::new(tokio::sync::Notify::new());
        Arc::new(move |event| {
            let observed = Arc::clone(&observed);
            let release_first = Arc::clone(&release_first);
            Box::pin(async move {
                match event {
                    AgentEvent::ToolExecutionUpdate { partial_result, .. } => {
                        let [TextOrImageContent::Text(text)] = partial_result.content.as_slice() else {
                            panic!("expected one text progress item");
                        };
                        observed.lock().unwrap().push(text.text.clone());
                        if text.text == "phase 1" {
                            release_first.notified().await;
                            observed.lock().unwrap().push("phase 1 settled".into());
                        } else if text.text == "phase 3" {
                            release_first.notify_one();
                        }
                    }
                    AgentEvent::ToolExecutionEnd { .. } => observed.lock().unwrap().push("end".into()),
                    _ => {}
                }
                Ok(())
            })
        })
    };
    let mut cfg = config();
    cfg.tool_execution = ToolExecutionMode::Sequential;
    let run = run_agent_loop(
        vec![agent_message(user("report progress"))],
        context(Vec::new(), vec![Arc::new(tool)]),
        cfg,
        sink,
        None,
        Some(scripted_stream_fn(vec![
            Script::message(tool_use(vec![AssistantContent::ToolCall(tool_call(
                "tool-1",
                "report",
                json!({}),
            ))])),
            Script::message(text_assistant("done")),
        ])),
    );
    tokio::time::timeout(std::time::Duration::from_secs(5), run)
        .await
        .expect("later updates must enter the sink while the first is pending")
        .unwrap();

    assert_eq!(
        *observed.lock().unwrap(),
        ["phase 1", "phase 2", "phase 3", "phase 1 settled", "end"].map(JsString::from)
    );
}

#[tokio::test]
async fn persists_prepared_agent_id_and_passes_it_to_execution() {
    let executed_agent_ids = Arc::new(Mutex::new(Vec::<String>::new()));
    let executed_hook = Arc::clone(&executed_agent_ids);
    let preparation_calls = Arc::new(AtomicUsize::new(0));
    let preparation_hook = Arc::clone(&preparation_calls);
    let mut tool = TestTool::new("echo", |_id, params| text_result(fixture_string(&params["value"])));
    tool.parameters = serde_json::json!({"type": "object", "properties": {"value": {"type": "string"}}});
    tool.prepare_execution = Some(Arc::new(move |_id, _signal| {
        preparation_hook.fetch_add(1, Ordering::SeqCst);
        Box::pin(async {
            Ok(Some(ToolCallExecution {
                agent_id: "known-agent".to_owned(),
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
    let mut cfg = config();
    cfg.model = model();
    let stream = agent_loop(
        vec![agent_message(user("echo"))],
        context(Vec::new(), vec![Arc::new(tool)]),
        cfg,
        None,
        Some(scripted_stream_fn(vec![
            Script::message(tool_use(vec![AssistantContent::ToolCall(tool_call(
                "provider-call",
                "echo",
                json!({"value": "hello"}),
            ))])),
            Script::message(text_assistant("done")),
        ])),
    );
    let (events, result) = collect_events(stream).await;
    let messages = result.unwrap();
    assert!(preparation_calls.load(Ordering::SeqCst) >= 1);
    let persisted = messages
        .iter()
        .filter_map(|message| message.as_assistant())
        .flat_map(|message| message.content.iter())
        .find_map(|content| match content {
            AssistantContent::ToolCall(call) => call.execution.clone(),
            _ => None,
        })
        .expect("persisted execution");
    assert_eq!(persisted.agent_id, "known-agent");
    assert!(events.iter().any(|event| matches!(
        event,
        AgentEvent::MessageEnd { message } if message.as_assistant().is_some_and(|assistant| assistant
            .content
            .iter()
            .any(|content| matches!(content, AssistantContent::ToolCall(call) if call.execution.is_some())))
    )));
}

#[tokio::test]
async fn emits_tool_execution_end_and_results_in_completion_order() {
    let first_resolved = Arc::new(AtomicBool::new(false));
    let parallel_observed = Arc::new(AtomicBool::new(false));
    let release_first = Arc::new(tokio::sync::Notify::new());
    let mut tool = TestTool::new("echo", |_id, _params| text_result("unused"));
    tool.parameters = serde_json::json!({"type": "object", "properties": {"value": {"type": "string"}}});
    tool.execute = {
        let first_resolved = Arc::clone(&first_resolved);
        let parallel_observed = Arc::clone(&parallel_observed);
        let release_first = Arc::clone(&release_first);
        Arc::new(move |_id, params, _signal, _on_update| {
            let value = fixture_string(&params["value"]);
            let first_resolved = Arc::clone(&first_resolved);
            let parallel_observed = Arc::clone(&parallel_observed);
            let release_first = Arc::clone(&release_first);
            Box::pin(async move {
                if value == "first" {
                    release_first.notified().await;
                    first_resolved.store(true, Ordering::SeqCst);
                }
                if value == "second" && !first_resolved.load(Ordering::SeqCst) {
                    parallel_observed.store(true, Ordering::SeqCst);
                }
                Ok(text_result(format!("echoed: {value}")))
            })
        })
    };
    let release = Arc::clone(&release_first);
    let stream_fn: pi_agent_core::agent::StreamFn = {
        let scripts = Arc::new(Mutex::new(0));
        Arc::new(move |_model, _context, _options| {
            let mut call = scripts.lock().unwrap();
            *call += 1;
            let is_first = *call == 1;
            let release = Arc::clone(&release);
            Box::pin(async move {
                let (sender, stream) = create_assistant_message_event_stream();
                if is_first {
                    sender.push(AssistantMessageEvent::Done {
                        reason: pi_ai::types::DoneReason::ToolUse,
                        message: tool_use(vec![
                            AssistantContent::ToolCall(tool_call("tool-1", "echo", json!({"value": "first"}))),
                            AssistantContent::ToolCall(tool_call("tool-2", "echo", json!({"value": "second"}))),
                        ]),
                    });
                    tokio::spawn(async move {
                        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                        release.notify_one();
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
    let stream = agent_loop(
        vec![agent_message(user("echo both"))],
        context(Vec::new(), vec![Arc::new(tool)]),
        config(),
        None,
        Some(stream_fn),
    );
    let (events, _) = collect_events(stream).await;
    let tool_events: Vec<String> = events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::ToolExecutionEnd { tool_call_id, .. } => Some(format!("end:{}", tool_call_id.as_str())),
            AgentEvent::MessageEnd { message } => message
                .as_tool_result()
                .map(|result| format!("result:{}", result.tool_call_id.as_str())),
            _ => None,
        })
        .collect();
    let turn_ids: Vec<&str> = events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::TurnEnd { tool_results, .. } => Some(tool_results),
            _ => None,
        })
        .flatten()
        .map(|result| result.tool_call_id.as_str())
        .collect();
    assert!(parallel_observed.load(Ordering::SeqCst));
    // tool-2's result is emitted (and persisted) before tool-1 finishes.
    assert_eq!(
        tool_events,
        vec!["end:tool-2", "result:tool-2", "end:tool-1", "result:tool-1"]
    );
    assert_eq!(turn_ids, vec!["tool-2", "tool-1"]);
}

fn recording_echo_tool(executed: &Arc<Mutex<Vec<String>>>) -> TestTool {
    let executed = Arc::clone(executed);
    let mut tool = TestTool::new("echo", move |_id, params| {
        let value = fixture_string(&params["value"]);
        executed.lock().unwrap().push(value.clone());
        text_result(format!("ok:{value}"))
    });
    tool.parameters = serde_json::json!({"type": "object", "properties": {"value": {"type": "string"}}});
    tool
}

/// Steering returns `interrupt` on the second poll only.
fn steer_interrupt_on_second_poll(cfg: &mut AgentLoopConfig) {
    let polls = Arc::new(AtomicUsize::new(0));
    cfg.get_steering_messages = Some(Arc::new(move || {
        let polls = Arc::clone(&polls);
        Box::pin(async move {
            let poll = polls.fetch_add(1, Ordering::SeqCst);
            if poll == 1 {
                Ok(vec![agent_message(user("interrupt"))])
            } else {
                Ok(Vec::new())
            }
        })
    }));
}

fn has_user_text(messages: &[pi_ai::types::Message], expected: &str) -> bool {
    messages.iter().any(|message| match message {
        pi_ai::types::Message::User(user) => matches!(&user.content, UserContent::Text(text) if text == expected),
        _ => false,
    })
}

/// First call requests two echo tool calls; later calls finish and record whether `interrupt` reached the model.
fn two_echo_calls_stream(saw_interrupt: &Arc<AtomicBool>) -> pi_agent_core::agent::StreamFn {
    let saw_interrupt = Arc::clone(saw_interrupt);
    let calls = Arc::new(AtomicUsize::new(0));
    Arc::new(move |_model, request_context, _options| {
        let call = calls.fetch_add(1, Ordering::SeqCst);
        if call > 0 && has_user_text(&request_context.messages, "interrupt") {
            saw_interrupt.store(true, Ordering::SeqCst);
        }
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
}

/// Label each started tool result as `tool:<id>` and each started text user message by its text.
fn message_start_labels(events: &[AgentEvent]) -> Vec<JsString> {
    events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::MessageStart { message } => message_label(message),
            _ => None,
        })
        .collect()
}

fn message_label(message: &AgentMessage) -> Option<JsString> {
    match message {
        AgentMessage::ToolResult(result) => Some(format!("tool:{}", result.tool_call_id).into()),
        AgentMessage::User(user) => match &user.content {
            UserContent::Text(text) => Some(text.clone()),
            UserContent::Blocks(_) => None,
        },
        _ => None,
    }
}

#[tokio::test]
async fn injects_queued_messages_after_all_tool_calls_complete() {
    let executed = Arc::new(Mutex::new(Vec::<String>::new()));
    let saw_interrupt = Arc::new(AtomicBool::new(false));
    let tool = recording_echo_tool(&executed);
    let mut cfg = config();
    steer_interrupt_on_second_poll(&mut cfg);
    let stream = agent_loop(
        vec![agent_message(user("echo both"))],
        context(Vec::new(), vec![Arc::new(tool)]),
        cfg,
        None,
        Some(two_echo_calls_stream(&saw_interrupt)),
    );
    let (events, _) = collect_events(stream).await;
    assert_eq!(*executed.lock().unwrap(), vec!["first".to_owned(), "second".to_owned()]);
    let sequence = message_start_labels(&events);
    let interrupt_index = sequence.iter().position(|item| item == "interrupt").expect("interrupt");
    assert!(sequence.iter().position(|item| item == "tool:tool-1").unwrap() < interrupt_index);
    assert!(sequence.iter().position(|item| item == "tool:tool-2").unwrap() < interrupt_index);
    assert!(saw_interrupt.load(Ordering::SeqCst));
}

#[tokio::test]
async fn forces_sequential_when_tool_declares_sequential_mode() {
    let mut tool = echo_tool_with_mode(Some(ToolExecutionMode::Sequential));
    let first_resolved = Arc::new(AtomicBool::new(false));
    let parallel_observed = Arc::new(AtomicBool::new(false));
    let release_first = Arc::new(tokio::sync::Notify::new());
    tool.execute = {
        let first_resolved = Arc::clone(&first_resolved);
        let parallel_observed = Arc::clone(&parallel_observed);
        let release_first = Arc::clone(&release_first);
        Arc::new(move |_id, params, _signal, _on_update| {
            let value = fixture_string(&params["value"]);
            let first_resolved = Arc::clone(&first_resolved);
            let parallel_observed = Arc::clone(&parallel_observed);
            let release_first = Arc::clone(&release_first);
            Box::pin(async move {
                if value == "first" {
                    release_first.notified().await;
                    first_resolved.store(true, Ordering::SeqCst);
                }
                if value == "second" && !first_resolved.load(Ordering::SeqCst) {
                    parallel_observed.store(true, Ordering::SeqCst);
                }
                Ok(text_result(format!("slow: {value}")))
            })
        })
    };
    let release = Arc::clone(&release_first);
    let stream_fn: pi_agent_core::agent::StreamFn = {
        let calls = Arc::new(AtomicUsize::new(0));
        Arc::new(move |_model, _context, _options| {
            let call = calls.fetch_add(1, Ordering::SeqCst);
            let release = Arc::clone(&release);
            Box::pin(async move {
                let (sender, stream) = create_assistant_message_event_stream();
                if call == 0 {
                    sender.push(AssistantMessageEvent::Done {
                        reason: pi_ai::types::DoneReason::ToolUse,
                        message: tool_use(vec![
                            AssistantContent::ToolCall(tool_call("tool-1", "echo", json!({"value": "first"}))),
                            AssistantContent::ToolCall(tool_call("tool-2", "echo", json!({"value": "second"}))),
                        ]),
                    });
                    tokio::spawn(async move {
                        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                        release.notify_one();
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
    let stream = agent_loop(
        vec![agent_message(user("run both"))],
        context(Vec::new(), vec![Arc::new(tool)]),
        config(),
        None,
        Some(stream_fn),
    );
    let (events, _) = collect_events(stream).await;
    assert!(!parallel_observed.load(Ordering::SeqCst));
    let result_ids: Vec<&str> = events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::MessageEnd { message } => message.as_tool_result().map(|result| result.tool_call_id.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(result_ids, vec!["tool-1", "tool-2"]);
}

#[tokio::test]
async fn forces_sequential_when_one_of_multiple_tools_is_sequential() {
    let execution_order = Arc::new(Mutex::new(Vec::<String>::new()));
    let release_slow = Arc::new(tokio::sync::Notify::new());
    let mut slow = echo_tool_with_mode(Some(ToolExecutionMode::Sequential));
    slow.name = "slow".to_owned();
    slow.execute = {
        let execution_order = Arc::clone(&execution_order);
        let release_slow = Arc::clone(&release_slow);
        Arc::new(move |_id, params, _signal, _on_update| {
            let value = fixture_string(&params["value"]);
            let execution_order = Arc::clone(&execution_order);
            let release_slow = Arc::clone(&release_slow);
            Box::pin(async move {
                execution_order.lock().unwrap().push(format!("slow:{value}"));
                if value == "a" {
                    release_slow.notified().await;
                }
                Ok(text_result(format!("slow: {value}")))
            })
        })
    };
    let mut fast = echo_tool_with_mode(None);
    fast.name = "fast".to_owned();
    fast.execute = {
        let execution_order = Arc::clone(&execution_order);
        Arc::new(move |_id, params, _signal, _on_update| {
            let value = fixture_string(&params["value"]);
            let execution_order = Arc::clone(&execution_order);
            Box::pin(async move {
                execution_order.lock().unwrap().push(format!("fast:{value}"));
                Ok(text_result(format!("fast: {value}")))
            })
        })
    };
    let release = Arc::clone(&release_slow);
    let stream_fn: pi_agent_core::agent::StreamFn = {
        let calls = Arc::new(AtomicUsize::new(0));
        Arc::new(move |_model, _context, _options| {
            let call = calls.fetch_add(1, Ordering::SeqCst);
            let release = Arc::clone(&release);
            Box::pin(async move {
                let (sender, stream) = create_assistant_message_event_stream();
                if call == 0 {
                    sender.push(AssistantMessageEvent::Done {
                        reason: pi_ai::types::DoneReason::ToolUse,
                        message: tool_use(vec![
                            AssistantContent::ToolCall(tool_call("tool-1", "slow", json!({"value": "a"}))),
                            AssistantContent::ToolCall(tool_call("tool-2", "fast", json!({"value": "b"}))),
                        ]),
                    });
                    tokio::spawn(async move {
                        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                        release.notify_one();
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
    let stream = agent_loop(
        vec![agent_message(user("run both"))],
        context(Vec::new(), vec![Arc::new(slow), Arc::new(fast)]),
        config(),
        None,
        Some(stream_fn),
    );
    collect_events(stream).await.1.unwrap();
    assert_eq!(
        execution_order.lock().unwrap().first().map(String::as_str),
        Some("slow:a")
    );
    assert!(execution_order.lock().unwrap().iter().any(|entry| entry == "fast:b"));
}

/// `wait_agent` beside `pyrun_eval` found no job yet and returned at once.
#[tokio::test]
async fn an_after_batch_tool_starts_when_its_siblings_have_finished() {
    let events = Arc::new(Mutex::new(Vec::<&str>::new()));
    let work_barrier = Arc::new(tokio::sync::Barrier::new(2));
    let mut wait = echo_tool_with_mode(Some(ToolExecutionMode::AfterBatch));
    wait.name = "wait".to_owned();
    wait.execute = {
        let events = Arc::clone(&events);
        Arc::new(move |_id, _params, _signal, _on_update| {
            events.lock().unwrap().push("wait");
            Box::pin(async { Ok(text_result("waited".to_owned())) })
        })
    };
    let mut work = echo_tool_with_mode(None);
    work.name = "work".to_owned();
    work.execute = {
        let events = Arc::clone(&events);
        Arc::new(move |_id, _params, _signal, _on_update| {
            let events = Arc::clone(&events);
            let work_barrier = Arc::clone(&work_barrier);
            Box::pin(async move {
                // Both work calls must run at the same time to pass.
                work_barrier.wait().await;
                events.lock().unwrap().push("work");
                Ok(text_result("worked".to_owned()))
            })
        })
    };
    let calls = Arc::new(AtomicUsize::new(0));
    let stream_fn: pi_agent_core::agent::StreamFn = Arc::new(move |_model, _context, _options| {
        let first = calls.fetch_add(1, Ordering::SeqCst) == 0;
        Box::pin(async move {
            let (sender, stream) = create_assistant_message_event_stream();
            let call = |id: &str, name: &str| AssistantContent::ToolCall(tool_call(id, name, json!({"value": id})));
            let (reason, message) = if first {
                let batch = vec![call("tool-1", "wait"), call("tool-2", "work"), call("tool-3", "work")];
                (pi_ai::types::DoneReason::ToolUse, tool_use(batch))
            } else {
                (pi_ai::types::DoneReason::Stop, text_assistant("done"))
            };
            sender.push(AssistantMessageEvent::Done { reason, message });
            Ok(stream)
        })
    });
    let stream = agent_loop(
        vec![agent_message(user("work, then wait"))],
        context(Vec::new(), vec![Arc::new(wait), Arc::new(work)]),
        config(),
        None,
        Some(stream_fn),
    );
    let run = tokio::time::timeout(std::time::Duration::from_secs(5), collect_events(stream));
    run.await.expect("the work calls run in parallel").1.unwrap();
    assert_eq!(*events.lock().unwrap(), ["work", "work", "wait"]);
}

/// An `edit` beside the test run that checks it: the run started before the file was changed.
#[tokio::test]
async fn a_before_later_tool_ends_before_the_later_calls_start() {
    let events = Arc::new(Mutex::new(Vec::<String>::new()));
    let recording = |name: &str, mode, delay: u64| {
        let mut tool = echo_tool_with_mode(mode);
        tool.name = name.to_owned();
        let (events, name) = (Arc::clone(&events), name.to_owned());
        tool.execute = Arc::new(move |_id, _params, _signal, _on_update| {
            let (events, name) = (Arc::clone(&events), name.clone());
            events.lock().unwrap().push(format!("{name} starts"));
            Box::pin(async move {
                tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
                events.lock().unwrap().push(format!("{name} ends"));
                if name == "edit" {
                    return Err(pi_agent_core::agent::ToolError::new("no match"));
                }
                Ok(text_result(name))
            })
        });
        Arc::new(tool)
    };
    let tools: Vec<Arc<dyn pi_agent_core::agent::AgentTool>> = vec![
        recording("long", None, 300),
        recording("edit", Some(ToolExecutionMode::BeforeLater), 50),
        recording("check", None, 0),
    ];
    let calls = Arc::new(AtomicUsize::new(0));
    let stream_fn: pi_agent_core::agent::StreamFn = Arc::new(move |_model, _context, _options| {
        let first = calls.fetch_add(1, Ordering::SeqCst) == 0;
        Box::pin(async move {
            let (sender, stream) = create_assistant_message_event_stream();
            let call = |name: &str| AssistantContent::ToolCall(tool_call(name, name, json!({"value": name})));
            let (reason, message) = if first {
                let batch = vec![call("long"), call("edit"), call("check")];
                (pi_ai::types::DoneReason::ToolUse, tool_use(batch))
            } else {
                (pi_ai::types::DoneReason::Stop, text_assistant("done"))
            };
            sender.push(AssistantMessageEvent::Done { reason, message });
            Ok(stream)
        })
    });
    let prompt = vec![agent_message(user("edit, then check"))];
    let stream = agent_loop(prompt, context(Vec::new(), tools), config(), None, Some(stream_fn));
    collect_events(stream).await.1.unwrap();
    assert_eq!(
        *events.lock().unwrap(),
        [
            "long starts",
            "edit starts",
            "edit ends",
            "check starts",
            "check ends",
            "long ends"
        ]
    );
}

#[tokio::test]
async fn allows_parallel_execution_when_all_tools_declare_parallel() {
    let first_resolved = Arc::new(AtomicBool::new(false));
    let parallel_observed = Arc::new(AtomicBool::new(false));
    let release_first = Arc::new(tokio::sync::Notify::new());
    let mut tool = echo_tool_with_mode(Some(ToolExecutionMode::Parallel));
    tool.execute = {
        let first_resolved = Arc::clone(&first_resolved);
        let parallel_observed = Arc::clone(&parallel_observed);
        let release_first = Arc::clone(&release_first);
        Arc::new(move |_id, params, _signal, _on_update| {
            let value = fixture_string(&params["value"]);
            let first_resolved = Arc::clone(&first_resolved);
            let parallel_observed = Arc::clone(&parallel_observed);
            let release_first = Arc::clone(&release_first);
            Box::pin(async move {
                if value == "first" {
                    release_first.notified().await;
                    first_resolved.store(true, Ordering::SeqCst);
                }
                if value == "second" && !first_resolved.load(Ordering::SeqCst) {
                    parallel_observed.store(true, Ordering::SeqCst);
                }
                Ok(text_result(format!("echoed: {value}")))
            })
        })
    };
    let release = Arc::clone(&release_first);
    let stream_fn: pi_agent_core::agent::StreamFn = {
        let calls = Arc::new(AtomicUsize::new(0));
        Arc::new(move |_model, _context, _options| {
            let call = calls.fetch_add(1, Ordering::SeqCst);
            let release = Arc::clone(&release);
            Box::pin(async move {
                let (sender, stream) = create_assistant_message_event_stream();
                if call == 0 {
                    sender.push(AssistantMessageEvent::Done {
                        reason: pi_ai::types::DoneReason::ToolUse,
                        message: tool_use(vec![
                            AssistantContent::ToolCall(tool_call("tool-1", "echo", json!({"value": "first"}))),
                            AssistantContent::ToolCall(tool_call("tool-2", "echo", json!({"value": "second"}))),
                        ]),
                    });
                    tokio::spawn(async move {
                        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                        release.notify_one();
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
    let stream = agent_loop(
        vec![agent_message(user("echo both"))],
        context(Vec::new(), vec![Arc::new(tool)]),
        config(),
        None,
        Some(stream_fn),
    );
    collect_events(stream).await.1.unwrap();
    assert!(parallel_observed.load(Ordering::SeqCst));
}

#[tokio::test]
async fn parallel_after_tool_call_hooks_get_isolated_owned_snapshots() {
    let barrier = Arc::new(tokio::sync::Barrier::new(2));
    let mut cfg = config();
    cfg.after_tool_call = Some(Arc::new(move |mut hook, _| {
        let barrier = Arc::clone(&barrier);
        Box::pin(async move {
            assert_eq!(hook.context.system_prompt, JsString::default());
            assert_eq!(hook.assistant_message.content.len(), 2);
            let value = fixture_string(&hook.args["value"]);
            hook.context.system_prompt = JsString::from(value.clone());
            hook.assistant_message.content.clear();
            barrier.wait().await;
            let marker = hook.context.system_prompt.to_utf8().unwrap();
            Ok(Some(AfterToolCallResult {
                details: Some(json!({"value": marker})),
                terminate: Some(true),
                ..Default::default()
            }))
        })
    }));
    let calls = [("tool-1", "a"), ("tool-2", "b")]
        .into_iter()
        .map(|(id, value)| AssistantContent::ToolCall(tool_call(id, "echo", json!({"value": value}))))
        .collect();
    let stream_fn = scripted_stream_fn(vec![Script::message(tool_use(calls))]);
    let tool = echo_tool_with_mode(Some(ToolExecutionMode::Parallel));
    let stream = agent_loop(
        vec![agent_message(user("run both"))],
        context(Vec::new(), vec![Arc::new(tool)]),
        cfg,
        None,
        Some(stream_fn),
    );
    let (_, result) = tokio::time::timeout(std::time::Duration::from_secs(10), collect_events(stream))
        .await
        .expect("parallel after_tool_call hooks did not both run");
    let messages = result.unwrap();

    let mut outcomes = messages
        .iter()
        .filter_map(|message| match message {
            AgentMessage::ToolResult(result) => Some((
                result.tool_call_id.clone(),
                tool_result_text(result).to_utf8().unwrap(),
                result.details.clone(),
            )),
            _ => None,
        })
        .collect::<Vec<_>>();
    outcomes.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(
        outcomes,
        vec![
            ("tool-1".to_owned(), "echoed: a".to_owned(), Some(json!({"value": "a"}))),
            ("tool-2".to_owned(), "echoed: b".to_owned(), Some(json!({"value": "b"}))),
        ]
    );
}
