use super::*;
use pi_coding_agent::core::extensions::types::{
    BeforeAgentStartEvent, BeforeAgentStartEventResult, CompactionEvent, CompactionEventResult, ExtensionContext,
};
use pi_coding_agent::core::extensions::{ExtensionFactory, HandlerError};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

#[tokio::test]
async fn manual_compaction_during_tool_execution_resumes_and_reports_retry_like_frozen() {
    let started = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let signal = Arc::new(Mutex::new(None));
    let saved_retry = Arc::new(Mutex::new(Vec::new()));
    let saved_capture = Arc::clone(&saved_retry);
    let request_prompts = Arc::new(Mutex::new(Vec::<String>::new()));
    let prompt_capture = Arc::clone(&request_prompts);
    let marker_count = Arc::new(AtomicUsize::new(0));
    let marker_capture = Arc::clone(&marker_count);
    let hook_prompts = Arc::new(Mutex::new(Vec::<JsString>::new()));
    let hook_prompt_capture = Arc::clone(&hook_prompts);
    let (tool_started, tool_release, tool_signal) = (Arc::clone(&started), Arc::clone(&release), Arc::clone(&signal));
    let factory = manual_compaction_hold_tool_factory(
        marker_capture,
        hook_prompt_capture,
        saved_capture,
        tool_started,
        tool_release,
        tool_signal,
    );
    let fixture = fixture_with_timeout_extension_settings(
        factory,
        json!({"retry":{"enabled":false},"compaction":{"enabled":false,"keepRecentMessages":1}}),
    )
    .await;
    fixture.session.set_active_tools_by_name(&["hold".into()]).unwrap();
    seed_manual_tool_compaction_history(&fixture);
    let end_flags = Arc::new(Mutex::new(Vec::new()));
    let capture = Arc::clone(&end_flags);
    fixture.session.subscribe(Arc::new(move |event| {
        if let AgentSessionEvent::CompactionEnd(end) = event {
            capture.lock().unwrap().push(end.will_retry);
        }
    }));
    install_manual_tool_compaction_responses(&fixture, &prompt_capture);
    let session = fixture.session.clone();
    let prompt = tokio::spawn(async move { session.prompt("start tool", Default::default()).await });
    tokio::time::timeout(std::time::Duration::from_secs(5), started.notified())
        .await
        .expect("tool started");
    assert!(!fixture.session.agent().pending_tool_calls().is_empty());
    let session = fixture.session.clone();
    let compact = tokio::spawn(async move { session.compact(None).await });
    let abort = signal.lock().unwrap().clone().expect("tool signal");
    tokio::time::timeout(std::time::Duration::from_secs(5), abort.wait())
        .await
        .expect("compaction aborted the running tool");
    release.notify_one();
    tokio::time::timeout(std::time::Duration::from_secs(5), compact)
        .await
        .expect("compact settled")
        .unwrap()
        .unwrap();
    prompt.await.unwrap().unwrap();
    let final_text = fixture
        .session
        .messages()
        .iter()
        .rev()
        .find_map(|message| match message {
            AgentMessage::Assistant(message) => Some(
                message
                    .content
                    .iter()
                    .filter_map(|block| match block {
                        pi_ai::types::AssistantContent::Text(text) => Some(text.text.clone()),
                        _ => None,
                    })
                    .collect::<Vec<_>>(),
            ),
            _ => None,
        })
        .map(|parts| JsString::join(parts, ""))
        .unwrap_or_default();
    let actual = json!({"savedRetry":saved_retry.lock().unwrap().clone(),"retry":end_flags.lock().unwrap().clone(),"calls":fixture.faux.state().lock().unwrap().call_count,"finalText":final_text});
    let system_prompts = request_prompts.lock().unwrap().clone();
    let hook_prompts = hook_prompts.lock().unwrap().clone();
    fixture.session.dispose();
    assert_eq!(hook_prompts, vec![JsString::from("start tool"), JsString::default()]);
    assert_eq!(system_prompts.len(), 2);
    assert!(system_prompts[0].contains("EXTENSION-BLOCK-1"));
    assert!(system_prompts[1].contains("EXTENSION-BLOCK-2"));
    // Matches the frozen manual-compaction race test, which retains one recent message.
    let expected = json!({"savedRetry":[true],"retry":[true],"calls":2,"finalText":"resumed"});
    assert_eq!(actual, expected);
}

fn manual_compaction_hold_tool_factory(
    marker_capture: Arc<AtomicUsize>,
    hook_prompt_capture: Arc<Mutex<Vec<JsString>>>,
    saved_capture: Arc<Mutex<Vec<bool>>>,
    tool_started: Arc<tokio::sync::Notify>,
    tool_release: Arc<tokio::sync::Notify>,
    tool_signal: Arc<Mutex<Option<pi_js_compat::abort::AbortSignal>>>,
) -> ExtensionFactory {
    Arc::new(move |api| {
        let marker_capture = Arc::clone(&marker_capture);
        let hook_prompt_capture = Arc::clone(&hook_prompt_capture);
        api.on_before_agent_start(move |event: BeforeAgentStartEvent, _ctx: ExtensionContext| {
            let marker_capture = Arc::clone(&marker_capture);
            let hook_prompt_capture = Arc::clone(&hook_prompt_capture);
            Box::pin(async move {
                hook_prompt_capture.lock().unwrap().push(event.prompt.clone());
                let marker = marker_capture.fetch_add(1, Ordering::SeqCst) + 1;
                let system_prompt = pi_js_compat::js_format!("{}\n\nEXTENSION-BLOCK-{}", event.system_prompt, marker);
                Ok(Some(BeforeAgentStartEventResult {
                    message: None,
                    system_prompt: Some(system_prompt),
                }))
            })
                as pi_ai::request::BoxFuture<'static, Result<Option<BeforeAgentStartEventResult>, HandlerError>>
        })
        .unwrap();
        let saved_capture = Arc::clone(&saved_capture);
        api.on_session_compact(
            move |event: pi_coding_agent::core::extensions::types::SessionCompactEvent, _ctx: ExtensionContext| {
                saved_capture.lock().unwrap().push(event.will_retry);
                Box::pin(async { Ok(None) }) as pi_ai::request::BoxFuture<'static, Result<Option<()>, HandlerError>>
            },
        )
        .unwrap();
        register_hold_tool(api, &tool_started, &tool_release, &tool_signal);
        api.on_compaction(|event:CompactionEvent,_ctx:ExtensionContext| Box::pin(async move {
            Ok(Some(CompactionEventResult {cancel:None,compaction:Some(serde_json::from_value(json!({
                "summary":"saved summary","firstKeptEntryId":event.preparation.first_kept_entry_id,"tokensBefore":event.preparation.tokens_before,
            })).unwrap())}))
        }) as pi_ai::request::BoxFuture<'static,Result<Option<CompactionEventResult>,HandlerError>>).unwrap();
        Box::pin(async { Ok(()) })
    })
}

fn register_hold_tool(
    api: &pi_coding_agent::core::extensions::ExtensionApi,
    started: &Arc<tokio::sync::Notify>,
    release: &Arc<tokio::sync::Notify>,
    signal: &Arc<Mutex<Option<pi_js_compat::abort::AbortSignal>>>,
) {
    let (started, release, signal) = (Arc::clone(started), Arc::clone(release), Arc::clone(signal));
    api.register_tool(pi_coding_agent::core::extensions::types::ToolDefinition {
        name: "hold".into(),
        label: "Hold".into(),
        description: "Hold until explicitly released".into(),
        prompt_snippet: None,
        prompt_guidelines: None,
        approval_required: None,
        approval_kind: None,
        parameters: json!({"type":"object","properties":{}}),
        render_shell: None,
        prepare_arguments: None,
        prepare_execution: None,
        execution_mode: None,
        execute: Arc::new(move |_, _, abort, _, _| {
            let (started, release, signal) = (Arc::clone(&started), Arc::clone(&release), Arc::clone(&signal));
            Box::pin(async move {
                *signal.lock().unwrap() = abort;
                started.notify_one();
                release.notified().await;
                Ok(pi_agent_core::AgentToolResult {
                    content: Vec::new(),
                    details: None,
                    is_error: None,
                    terminate: None,
                })
            })
        }),
        render_call: None,
        render_result: None,
    })
    .unwrap();
}

fn seed_manual_tool_compaction_history(fixture: &Fixture) {
    let mut manager = fixture.session.session_manager();
    for i in 0..4 {
        manager
            .append_message(
                serde_json::from_value(json!({"role":"user","content":format!("history {i}"),"timestamp":i*2}))
                    .unwrap(),
            )
            .unwrap();
        manager
            .append_message(AgentMessage::Assistant(Box::new(faux_assistant_message(
                format!("history answer {i}"),
                Default::default(),
            ))))
            .unwrap();
    }
    let (context, ids) = manager.build_session_context_with_identities();
    fixture
        .session
        .agent()
        .set_messages_with_identities(context.messages, ids)
        .unwrap();
}

fn install_manual_tool_compaction_responses(fixture: &Fixture, prompt_capture: &Arc<Mutex<Vec<String>>>) {
    let prompt_capture = Arc::clone(prompt_capture);
    install_hold_then_resume_responses(
        fixture,
        Arc::new(move |context: &Context| {
            let prompt = context.system_prompt.as_ref().map(encode_node_utf8).unwrap_or_default();
            prompt_capture.lock().unwrap().push(prompt);
        }),
    );
}

type RequestRecorder = Arc<dyn Fn(&Context) + Send + Sync>;

/// Replies with a `hold` tool call, then with `resumed`; `record` sees each request.
fn install_hold_then_resume_responses(fixture: &Fixture, record: RequestRecorder) {
    let resume_record = Arc::clone(&record);
    fixture.faux.set_responses(vec![
        pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(move |context, _, _, _| {
            record(&context);
            Box::pin(async {
                Ok(faux_assistant_message(
                    vec![pi_ai::providers::faux::faux_tool_call(
                        "hold",
                        pi_js_compat::js_json::JsObject::new(),
                        Some("hold-call".into()),
                    )],
                    FauxAssistantMessageOptions {
                        stop_reason: Some(pi_ai::types::StopReason::ToolUse),
                        ..Default::default()
                    },
                ))
            })
        })),
        pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(move |context, _, _, _| {
            resume_record(&context);
            Box::pin(async { Ok(faux_assistant_message("resumed", Default::default())) })
        })),
    ]);
}

struct HoldToolProbe {
    started: Arc<tokio::sync::Notify>,
    release: Arc<tokio::sync::Notify>,
    signal: Arc<Mutex<Option<pi_js_compat::abort::AbortSignal>>>,
}

struct HoldToolCompaction {
    fixture: Fixture,
    probe: HoldToolProbe,
    events: Arc<Mutex<Vec<&'static str>>>,
    requests: Arc<Mutex<Vec<Context>>>,
    prompt: tokio::task::JoinHandle<Result<(), pi_coding_agent::core::agent_session::AgentSessionError>>,
    compacted: Result<(), String>,
}

/// Lifecycle events of a turn whose running tool a manual compaction interrupts or waits for.
const INTERRUPTED_TOOL_TURN: [&str; 5] = [
    "agent_start",
    "tool_execution_start",
    "compaction_end",
    "tool_execution_end",
    "agent_end",
];

/// Extension with the `hold` tool and a `compaction` hook that cancels or supplies a summary.
fn hold_tool_compaction_factory(probe: &HoldToolProbe, cancel_compaction: bool) -> ExtensionFactory {
    let (started, release, signal) = (
        Arc::clone(&probe.started),
        Arc::clone(&probe.release),
        Arc::clone(&probe.signal),
    );
    Arc::new(move |api| {
        register_hold_tool(api, &started, &release, &signal);
        api.on_compaction(move |event: CompactionEvent, _ctx: ExtensionContext| {
            let compaction = (!cancel_compaction).then(|| {
                let preparation = &event.preparation;
                let summary = json!({"summary":"saved summary","firstKeptEntryId":preparation.first_kept_entry_id,
                    "tokensBefore":preparation.tokens_before});
                serde_json::from_value(summary).unwrap()
            });
            let cancel = Some(cancel_compaction);
            Box::pin(async move { Ok(Some(CompactionEventResult { cancel, compaction })) })
                as pi_ai::request::BoxFuture<'static, Result<Option<CompactionEventResult>, HandlerError>>
        })
        .unwrap();
        Box::pin(async { Ok(()) })
    })
}

/// Seeded history leaves older messages to summarize; the default keep window covers a fresh turn.
async fn hold_tool_fixture(factory: ExtensionFactory, seed_history: bool) -> Fixture {
    let compaction = if seed_history {
        json!({"enabled":false,"keepRecentMessages":1})
    } else {
        json!({"enabled":false})
    };
    let settings = json!({"retry":{"enabled":false},"compaction":compaction});
    let fixture = fixture_with_timeout_extension_settings(factory, settings).await;
    fixture.session.set_active_tools_by_name(&["hold".into()]).unwrap();
    if seed_history {
        seed_manual_tool_compaction_history(&fixture);
    }
    // Send compaction summaries to the model as the SDK session does.
    fixture.session.agent().set_convert_to_llm(Arc::new(|messages| {
        Box::pin(async move { pi_coding_agent::convert_to_llm(&messages) })
    }));
    fixture
}

/// Records the names of the turn, tool, compaction-end and settled events the session emits.
fn record_lifecycle_events(fixture: &Fixture) -> Arc<Mutex<Vec<&'static str>>> {
    let events = Arc::new(Mutex::new(Vec::new()));
    let capture = Arc::clone(&events);
    fixture.session.subscribe(Arc::new(move |event| {
        use pi_agent_core::agent::types::AgentEvent;
        let name = match event {
            AgentSessionEvent::Agent(AgentEvent::AgentStart) => "agent_start",
            AgentSessionEvent::Agent(AgentEvent::ToolExecutionStart { .. }) => "tool_execution_start",
            AgentSessionEvent::Agent(AgentEvent::ToolExecutionEnd { .. }) => "tool_execution_end",
            AgentSessionEvent::CompactionEnd(_) => "compaction_end",
            AgentSessionEvent::AgentEnd(_) => "agent_end",
            AgentSessionEvent::AgentSettled(settled) if settled.aborted => "agent_settled_aborted",
            AgentSessionEvent::AgentSettled(_) => "agent_settled",
            _ => return,
        };
        capture.lock().unwrap().push(name);
    }));
    events
}

/// Installs the `hold`-then-`resumed` replies and records each provider request.
fn record_hold_then_resume_requests(fixture: &Fixture) -> Arc<Mutex<Vec<Context>>> {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let capture = Arc::clone(&requests);
    install_hold_then_resume_responses(
        fixture,
        Arc::new(move |context: &Context| capture.lock().unwrap().push(context.clone())),
    );
    requests
}

/// Starts a turn whose `hold` tool waits for release, then requests manual compaction.
async fn compact_during_hold_tool(cancel_compaction: bool, seed_history: bool) -> HoldToolCompaction {
    let probe = HoldToolProbe {
        started: Arc::new(tokio::sync::Notify::new()),
        release: Arc::new(tokio::sync::Notify::new()),
        signal: Arc::new(Mutex::new(None)),
    };
    let fixture = hold_tool_fixture(hold_tool_compaction_factory(&probe, cancel_compaction), seed_history).await;
    let events = record_lifecycle_events(&fixture);
    let requests = record_hold_then_resume_requests(&fixture);
    let session = fixture.session.clone();
    let prompt = tokio::spawn(async move { session.prompt("start tool", Default::default()).await });
    tokio::time::timeout(std::time::Duration::from_secs(5), probe.started.notified())
        .await
        .expect("tool started");
    let compacted = tokio::time::timeout(std::time::Duration::from_secs(5), fixture.session.compact(None))
        .await
        .expect("compact settled")
        .map(|_| ())
        .map_err(|error| error.message().to_utf8_lossy());
    HoldToolCompaction {
        fixture,
        probe,
        events,
        requests,
        prompt,
        compacted,
    }
}

async fn settle_turn(
    prompt: tokio::task::JoinHandle<Result<(), pi_coding_agent::core::agent_session::AgentSessionError>>,
) {
    tokio::time::timeout(std::time::Duration::from_secs(5), prompt)
        .await
        .expect("turn settled")
        .unwrap()
        .unwrap();
}

fn persisted_roles(fixture: &Fixture) -> Vec<String> {
    let entries = fixture.session.session_manager().get_entries();
    serde_json::to_value(&entries)
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|entry| entry["message"]["role"].as_str().map(str::to_owned))
        .collect()
}

#[tokio::test]
async fn manual_compaction_with_nothing_to_compact_leaves_the_running_turn_alone() {
    let HoldToolCompaction {
        fixture,
        probe,
        events,
        prompt,
        compacted,
        ..
    } = compact_during_hold_tool(false, false).await;
    assert_eq!(compacted, Err("Nothing to compact (session too small)".to_owned()));
    let signal = probe.signal.lock().unwrap().clone().expect("tool signal");
    assert!(
        !signal.aborted(),
        "an impossible compaction must not abort the running tool"
    );
    probe.release.notify_one();
    settle_turn(prompt).await;
    assert_eq!(
        *events.lock().unwrap(),
        [&INTERRUPTED_TOOL_TURN[..], &["agent_settled"]].concat()
    );
    assert_eq!(fixture.faux.state().lock().unwrap().call_count, 2);
    assert_eq!(
        persisted_roles(&fixture),
        vec!["user", "assistant", "toolResult", "assistant"]
    );
    fixture.session.dispose();
}

#[tokio::test]
async fn cancelling_manual_compaction_while_the_tool_stops_prevents_a_resumed_turn() {
    let probe = HoldToolProbe {
        started: Arc::new(tokio::sync::Notify::new()),
        release: Arc::new(tokio::sync::Notify::new()),
        signal: Arc::new(Mutex::new(None)),
    };
    let fixture = hold_tool_fixture(hold_tool_compaction_factory(&probe, false), true).await;
    let events = record_lifecycle_events(&fixture);
    let requests = record_hold_then_resume_requests(&fixture);
    let session = fixture.session.clone();
    let prompt = tokio::spawn(async move { session.prompt("start tool", Default::default()).await });
    let deadline = std::time::Duration::from_secs(5);
    tokio::time::timeout(deadline, probe.started.notified()).await.unwrap();
    let session = &fixture.session;
    let mut compact = Box::pin(session.compact(None));
    assert!(futures_util::poll!(&mut compact).is_pending());
    assert!(probe.signal.lock().unwrap().as_ref().unwrap().aborted());
    session.abort_compaction();
    let result = tokio::time::timeout(deadline, compact)
        .await
        .expect("compaction stopped");
    settle_turn(prompt).await;
    assert_eq!(result.unwrap_err().message().to_utf8_lossy(), "Compaction cancelled");
    assert_eq!(
        requests.lock().unwrap().len(),
        1,
        "must not resume the interrupted turn"
    );
    assert_eq!(events.lock().unwrap().last(), Some(&"agent_settled_aborted"));
    session.dispose();
}

/// The summary is complete, but an extension still handles the end of the interrupted turn.
#[tokio::test]
async fn a_stop_between_manual_compaction_and_the_resumed_turn_prevents_that_turn() {
    let probe = HoldToolProbe {
        started: Arc::new(tokio::sync::Notify::new()),
        release: Arc::new(tokio::sync::Notify::new()),
        signal: Arc::new(Mutex::new(None)),
    };
    let ending = Arc::new(tokio::sync::Notify::new());
    let end_handled = Arc::new(tokio::sync::Notify::new());
    let compaction = hold_tool_compaction_factory(&probe, false);
    let (handler_ending, handler_release) = (Arc::clone(&ending), Arc::clone(&end_handled));
    let factory: ExtensionFactory = Arc::new(move |api| {
        let (ending, release) = (Arc::clone(&handler_ending), Arc::clone(&handler_release));
        api.on_agent_end(
            move |_: pi_coding_agent::core::extensions::AgentEndEvent, _: ExtensionContext| {
                let (ending, release) = (Arc::clone(&ending), Arc::clone(&release));
                Box::pin(async move {
                    ending.notify_one();
                    release.notified().await;
                    Ok(None)
                }) as pi_ai::request::BoxFuture<'static, Result<Option<()>, HandlerError>>
            },
        )
        .unwrap();
        compaction(api)
    });
    let fixture = hold_tool_fixture(factory, true).await;
    let requests = record_hold_then_resume_requests(&fixture);
    let session = fixture.session.clone();
    let prompt = tokio::spawn(async move { session.prompt("start tool", Default::default()).await });
    let deadline = std::time::Duration::from_secs(5);
    tokio::time::timeout(deadline, probe.started.notified()).await.unwrap();
    let session = fixture.session.clone();
    let compact = tokio::spawn(async move { session.compact(None).await.map(|_| ()) });
    tokio::time::timeout(deadline, ending.notified()).await.unwrap();

    fixture.session.interrupt_turn().await.unwrap();
    end_handled.notify_one();

    let compacted = tokio::time::timeout(deadline, compact).await.expect("compaction ended");
    assert!(compacted.unwrap().is_ok(), "the finished summary stays");
    settle_turn(prompt).await;
    assert_eq!(requests.lock().unwrap().len(), 1, "must not resume the stopped turn");
    let entries = serde_json::to_value(fixture.session.session_manager().get_entries()).unwrap();
    assert_eq!(
        entries.as_array().unwrap().last().unwrap()["customType"],
        "turn_stopped"
    );
    fixture.session.dispose();
}

/// The first compaction returns while the second one, which interrupted its resumed turn, still runs.
#[tokio::test]
async fn a_stop_during_a_second_manual_compaction_of_the_same_turn_stops_that_turn() {
    let probe = HoldToolProbe {
        started: Arc::new(tokio::sync::Notify::new()),
        release: Arc::new(tokio::sync::Notify::new()),
        signal: Arc::new(Mutex::new(None)),
    };
    let second_started = Arc::new(tokio::sync::Notify::new());
    let second_release = Arc::new(tokio::sync::Notify::new());
    let compactions = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let compaction = hold_tool_compaction_factory(&probe, false);
    let (hook_started, hook_release) = (Arc::clone(&second_started), Arc::clone(&second_release));
    let factory: ExtensionFactory = Arc::new(move |api| {
        let (started, release) = (Arc::clone(&hook_started), Arc::clone(&hook_release));
        let compactions = Arc::clone(&compactions);
        api.on_compaction(move |_: CompactionEvent, _: ExtensionContext| {
            let (started, release) = (Arc::clone(&started), Arc::clone(&release));
            let second = compactions.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 1;
            Box::pin(async move {
                if second {
                    started.notify_one();
                    release.notified().await;
                }
                Ok(None)
            }) as pi_ai::request::BoxFuture<'static, Result<Option<CompactionEventResult>, HandlerError>>
        })
        .unwrap();
        compaction(api)
    });
    let fixture = hold_tool_fixture(factory, true).await;
    let mut responses = vec![hold_tool_response(), hold_tool_response()];
    responses.push(faux_assistant_message("resumed", Default::default()).into());
    fixture.faux.set_responses(responses);
    let deadline = std::time::Duration::from_secs(5);
    let session = fixture.session.clone();
    let prompt = tokio::spawn(async move { session.prompt("start tool", Default::default()).await });
    tokio::time::timeout(deadline, probe.started.notified()).await.unwrap();
    let session = fixture.session.clone();
    let first = tokio::spawn(async move { session.compact(None).await.map(|_| ()) });
    tokio::time::timeout(deadline, probe.started.notified())
        .await
        .expect("the turn resumed");
    let session = fixture.session.clone();
    let second = tokio::spawn(async move { session.compact(None).await.map(|_| ()) });
    tokio::time::timeout(deadline, second_started.notified()).await.unwrap();
    let _ = tokio::time::timeout(deadline, first)
        .await
        .expect("the first compaction returned");

    fixture.session.interrupt_turn().await.unwrap();
    second_release.notify_one();

    let stopped = tokio::time::timeout(deadline, second)
        .await
        .expect("the second compaction ended");
    assert_eq!(
        stopped.unwrap().unwrap_err().message().to_utf8_lossy(),
        "Compaction cancelled"
    );
    settle_turn(prompt).await;
    assert_eq!(
        fixture.faux.state().lock().unwrap().call_count,
        2,
        "must not resume the stopped turn"
    );
    let entries = serde_json::to_value(fixture.session.session_manager().get_entries()).unwrap();
    assert_eq!(
        entries.as_array().unwrap().last().unwrap()["customType"],
        "turn_stopped"
    );
    fixture.session.dispose();
}

fn hold_tool_response() -> pi_ai::providers::faux::FauxResponseStep {
    let call = pi_ai::providers::faux::faux_tool_call(
        "hold",
        pi_js_compat::js_json::JsObject::new(),
        Some("hold-call".into()),
    );
    let options = FauxAssistantMessageOptions {
        stop_reason: Some(pi_ai::types::StopReason::ToolUse),
        ..Default::default()
    };
    faux_assistant_message(vec![call], options).into()
}

#[tokio::test]
async fn idle_wait_follows_the_interrupted_turn_into_manual_compaction() {
    let probe = HoldToolProbe {
        started: Arc::new(tokio::sync::Notify::new()),
        release: Arc::new(tokio::sync::Notify::new()),
        signal: Arc::new(Mutex::new(None)),
    };
    let factory = hold_tool_compaction_factory(&probe, true);
    let compacting = Arc::new(tokio::sync::Notify::new());
    let started = Arc::clone(&compacting);
    let fixture = hold_tool_fixture(
        Arc::new(move |api| {
            let started = Arc::clone(&started);
            api.on_compaction(move |_: CompactionEvent, _: ExtensionContext| {
                started.notify_one();
                Box::pin(async {
                    tokio::task::yield_now().await;
                    Ok(None)
                })
                    as pi_ai::request::BoxFuture<'static, Result<Option<CompactionEventResult>, HandlerError>>
            })
            .unwrap();
            factory(api)
        }),
        true,
    )
    .await;
    let events = record_lifecycle_events(&fixture);
    install_hold_then_resume_responses(&fixture, Arc::new(|_| {}));
    let session = fixture.session.clone();
    let prompt = tokio::spawn(async move { session.prompt("start tool", Default::default()).await });
    tokio::time::timeout(std::time::Duration::from_secs(5), probe.started.notified())
        .await
        .unwrap();
    let session = &fixture.session;
    let mut compact = Box::pin(session.compact(None));
    let mut idle = Box::pin(session.wait_for_idle());
    // Stop polling compaction after the interrupted turn has ended, before replaying its events.
    tokio::select! {
        biased;
        () = compacting.notified() => {},
        _ = &mut compact => panic!("compaction finished before the observer ran"),
        _ = tokio::time::sleep(std::time::Duration::from_secs(5)) => panic!("compaction hook did not start"),
    }
    // The prompt also drains mail under the turn-start lock held by compaction.
    // Wait for just its dispatch to end, not that later drain.
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while session.has_active_dispatch() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("interrupted dispatch ended");
    assert!(
        futures_util::poll!(&mut idle).is_pending(),
        "idle before the public settlement"
    );
    assert!(compact.await.is_err());
    settle_turn(prompt).await;
    tokio::time::timeout(std::time::Duration::from_secs(5), idle)
        .await
        .unwrap();
    assert_eq!(events.lock().unwrap().last(), Some(&"agent_settled_aborted"));
    session.dispose();
}

#[tokio::test]
async fn failed_manual_compaction_ends_and_persists_the_aborted_turn() {
    let HoldToolCompaction {
        fixture,
        probe,
        events,
        prompt,
        compacted,
        ..
    } = compact_during_hold_tool(true, true).await;
    assert_eq!(compacted, Err("Compaction cancelled".to_owned()));
    settle_turn(prompt).await;
    let signal = probe.signal.lock().unwrap().clone().expect("tool signal");
    assert!(signal.aborted());
    // The interrupted dispatch settles once, after its replayed `agent_end` (QA r144 EEA F1).
    let expected_events = [&INTERRUPTED_TOOL_TURN[..], &["agent_settled_aborted"]].concat();
    assert_eq!(*events.lock().unwrap(), expected_events);
    assert_eq!(fixture.faux.state().lock().unwrap().call_count, 1);
    let roles = persisted_roles(&fixture);
    assert_eq!(
        roles[roles.len() - 4..],
        ["user", "assistant", "toolResult", "assistant"]
    );
    let entries = serde_json::to_value(fixture.session.session_manager().get_entries()).unwrap();
    let [.., aborted, stopped] = entries.as_array().unwrap().as_slice() else {
        panic!("{entries}");
    };
    assert_eq!(aborted["message"]["stopReason"], "aborted");
    assert_eq!(stopped["customType"], "turn_stopped");
    fixture.session.dispose();
}

#[tokio::test]
async fn manual_compaction_during_a_running_tool_ends_the_tool_and_keeps_live_and_saved_history_equal() {
    let HoldToolCompaction {
        fixture,
        probe,
        events,
        requests,
        prompt,
        compacted,
    } = compact_during_hold_tool(false, true).await;
    assert_eq!(compacted, Ok(()));
    settle_turn(prompt).await;
    assert!(probe.signal.lock().unwrap().clone().expect("tool signal").aborted());
    let mut expected_events = INTERRUPTED_TOOL_TURN.to_vec();
    // One `agent_settled`, after the resumed turn; none for the interrupted turn (QA r144 EEA F1).
    expected_events.extend(["agent_start", "agent_end", "agent_settled"]);
    assert_eq!(*events.lock().unwrap(), expected_events);
    let live_request = requests.lock().unwrap()[1].messages.clone();
    let live_tail = serde_json::to_value(live_request.last().unwrap()).unwrap();
    assert_eq!(
        (&live_tail["role"], &live_tail["toolCallId"]),
        (&json!("toolResult"), &json!("hold-call"))
    );
    assert_eq!(
        model_view(&fixture, &live_request),
        model_view(&fixture, &reopened_request(&fixture))
    );
    fixture.session.dispose();
}

/// The provider messages that a session reopened from the saved entries sends before the resumed reply.
fn reopened_request(fixture: &Fixture) -> Vec<pi_ai::types::Message> {
    let mut reopened = fixture.session.session_manager().build_session_context().messages;
    reopened.pop();
    pi_coding_agent::convert_to_llm(&reopened).unwrap()
}

/// What the model receives for `messages` after provider-side normalization.
fn model_view(fixture: &Fixture, messages: &[pi_ai::types::Message]) -> serde_json::Value {
    let model = fixture.session.agent().model();
    serde_json::to_value(pi_ai::api::transform_messages::transform_messages(
        messages, &model, 0.0,
    ))
    .unwrap()
}
