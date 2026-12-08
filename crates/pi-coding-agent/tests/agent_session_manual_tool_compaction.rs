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
    let first_prompt_capture = Arc::clone(prompt_capture);
    let second_prompt_capture = Arc::clone(prompt_capture);
    fixture.faux.set_responses(vec![
        pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(move |context, _, _, _| {
            first_prompt_capture
                .lock()
                .unwrap()
                .push(context.system_prompt.as_ref().map(encode_node_utf8).unwrap_or_default());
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
            second_prompt_capture
                .lock()
                .unwrap()
                .push(context.system_prompt.as_ref().map(encode_node_utf8).unwrap_or_default());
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
    prompt: tokio::task::JoinHandle<Result<(), pi_coding_agent::core::agent_session::AgentSessionError>>,
    compacted: Result<(), String>,
}

/// Starts a turn whose `hold` tool waits for release, then requests manual compaction.
async fn compact_during_hold_tool(cancel_compaction: bool, seed_history: bool) -> HoldToolCompaction {
    let probe = HoldToolProbe {
        started: Arc::new(tokio::sync::Notify::new()),
        release: Arc::new(tokio::sync::Notify::new()),
        signal: Arc::new(Mutex::new(None)),
    };
    let (started, release, signal) = (
        Arc::clone(&probe.started),
        Arc::clone(&probe.release),
        Arc::clone(&probe.signal),
    );
    let factory: ExtensionFactory = Arc::new(move |api| {
        register_hold_tool(api, &started, &release, &signal);
        api.on_compaction(move |_event: CompactionEvent, _ctx: ExtensionContext| {
            Box::pin(async move {
                Ok(Some(CompactionEventResult {
                    cancel: Some(cancel_compaction),
                    compaction: None,
                }))
            }) as pi_ai::request::BoxFuture<'static, Result<Option<CompactionEventResult>, HandlerError>>
        })
        .unwrap();
        Box::pin(async { Ok(()) })
    });
    // Seeded history leaves older messages to summarize; the default keep window covers a fresh turn.
    let compaction = if seed_history {
        json!({"enabled":false,"keepRecentMessages":1})
    } else {
        json!({"enabled":false})
    };
    let fixture =
        fixture_with_timeout_extension_settings(factory, json!({"retry":{"enabled":false},"compaction":compaction}))
            .await;
    fixture.session.set_active_tools_by_name(&["hold".into()]).unwrap();
    if seed_history {
        seed_manual_tool_compaction_history(&fixture);
    }
    let events = Arc::new(Mutex::new(Vec::new()));
    let capture = Arc::clone(&events);
    fixture.session.subscribe(Arc::new(move |event| {
        let name = match event {
            AgentSessionEvent::Agent(pi_agent_core::agent::types::AgentEvent::ToolExecutionEnd { .. }) => {
                "tool_execution_end"
            }
            AgentSessionEvent::CompactionEnd(_) => "compaction_end",
            AgentSessionEvent::AgentEnd(_) => "agent_end",
            _ => return,
        };
        capture.lock().unwrap().push(name);
    }));
    install_manual_tool_compaction_responses(&fixture, &Arc::new(Mutex::new(Vec::new())));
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
        prompt,
        compacted,
    }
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
    } = compact_during_hold_tool(false, false).await;
    assert_eq!(compacted, Err("Nothing to compact (session too small)".to_owned()));
    let signal = probe.signal.lock().unwrap().clone().expect("tool signal");
    assert!(
        !signal.aborted(),
        "an impossible compaction must not abort the running tool"
    );
    probe.release.notify_one();
    tokio::time::timeout(std::time::Duration::from_secs(5), prompt)
        .await
        .expect("turn settled")
        .unwrap()
        .unwrap();
    assert_eq!(
        *events.lock().unwrap(),
        vec!["compaction_end", "tool_execution_end", "agent_end"]
    );
    assert_eq!(fixture.faux.state().lock().unwrap().call_count, 2);
    assert_eq!(
        persisted_roles(&fixture),
        vec!["user", "assistant", "toolResult", "assistant"]
    );
    fixture.session.dispose();
}

#[tokio::test]
async fn failed_manual_compaction_ends_and_persists_the_aborted_turn() {
    let HoldToolCompaction {
        fixture,
        probe,
        events,
        prompt,
        compacted,
    } = compact_during_hold_tool(true, true).await;
    assert_eq!(compacted, Err("Compaction cancelled".to_owned()));
    tokio::time::timeout(std::time::Duration::from_secs(5), prompt)
        .await
        .expect("aborted turn settled")
        .unwrap()
        .unwrap();
    let signal = probe.signal.lock().unwrap().clone().expect("tool signal");
    assert!(signal.aborted());
    assert_eq!(
        *events.lock().unwrap(),
        vec!["compaction_end", "tool_execution_end", "agent_end"]
    );
    assert_eq!(fixture.faux.state().lock().unwrap().call_count, 1);
    let roles = persisted_roles(&fixture);
    assert_eq!(
        roles[roles.len() - 4..],
        ["user", "assistant", "toolResult", "assistant"]
    );
    let entries = serde_json::to_value(fixture.session.session_manager().get_entries()).unwrap();
    let last = entries.as_array().unwrap().last().unwrap();
    assert_eq!(last["message"]["stopReason"], "aborted");
    fixture.session.dispose();
}
