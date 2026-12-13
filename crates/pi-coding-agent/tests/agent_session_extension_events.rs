#[path = "../examples/extensions/permission_gate.rs"]
mod permission_gate;
#[path = "../examples/extensions/protected_paths.rs"]
mod protected_paths;

use super::*;

use std::path::Path;
use std::sync::Mutex;

use pi_agent_core::AgentEvent;
use pi_ai::providers::faux::{FauxResponseStep, faux_tool_call};
use pi_ai::request::BoxFuture;
use pi_ai::types::{AssistantContent, Message, StopReason, TextContent, TextOrImageContent};
use pi_coding_agent::core::agent_session::get_assistant_message_text;
use pi_coding_agent::core::extensions::types::{
    AgentEndEvent, ApprovalReviewerResult, ExtensionApi, ExtensionContext, HandlerError, LoadExtensionsResult,
    MessageEndEvent, MessageEndEventResult, ModelRequestEndEvent, ModelRequestStartEvent, ToolCallEvent, ToolName,
    ToolResultEvent, ToolResultEventResult, TurnEndEvent,
};
use pi_coding_agent::core::runtime_message_markers::RuntimeMessageMarker;

async fn bound_session(
    cwd: &Path,
    settings: serde_json::Value,
    active_tools: &[String],
    bindings: ExtensionBindings,
    configure: impl FnOnce(&ExtensionApi) + Send + 'static,
) -> Fixture {
    let cwd = cwd.to_str().expect("test cwd");
    let runtime = extension_support::runtime();
    let extension = extension_support::extension(&runtime, cwd, "/tmp/event-payloads.ts", configure).await;
    let fixture = fixture_with_multi_agent(
        serde_json::from_value(settings).expect("test settings"),
        Vec::new(),
        None,
        None,
        FixtureOverrides {
            cwd: Some(cwd.into()),
            extensions: Some(LoadExtensionsResult {
                extensions: vec![extension],
                errors: Vec::new(),
                runtime,
            }),
            ..Default::default()
        },
    )
    .await;
    fixture.session.bind_extensions(bindings).await.expect("bind extension");
    fixture
        .session
        .set_active_tools_by_name(active_tools)
        .expect("set fixture tools");
    fixture
}

fn write_call(id: &str, path: &str) -> AssistantContent {
    faux_tool_call(
        "write",
        pi_js_compat::js_json!({"path": path, "content": "fixture"})
            .into_object()
            .expect("write arguments"),
        Some(id.to_owned()),
    )
}

#[tokio::test]
async fn live_tool_hooks_classify_builtin_write() {
    let cwd = tempfile::tempdir().expect("test cwd");
    let results = Arc::new(Mutex::new(Vec::new()));
    let result_sink = Arc::clone(&results);
    let fixture = bound_session(
        cwd.path(),
        json!({"approvalPreset": "auto-approve"}),
        &["write".to_owned()],
        ExtensionBindings::default(),
        move |api| {
            protected_paths::protected_paths_extension(api).expect("register protected paths");
            api.on_tool_result(
                move |event: ToolResultEvent,
                      _ctx: ExtensionContext|
                      -> BoxFuture<'static, Result<Option<ToolResultEventResult>, HandlerError>> {
                    result_sink.lock().unwrap().push((event.tool_call_id, event.tool_name));
                    Box::pin(async { Ok(None) })
                },
            )
            .expect("register tool_result");
        },
    )
    .await;
    fixture.faux.set_responses(vec![
        faux_assistant_message(
            vec![
                write_call("protected", ".env.example"),
                write_call("permitted", "safe.txt"),
            ],
            FauxAssistantMessageOptions {
                stop_reason: Some(StopReason::ToolUse),
                ..Default::default()
            },
        )
        .into(),
        faux_assistant_message("done", FauxAssistantMessageOptions::default()).into(),
    ]);

    fixture
        .session
        .prompt("Write the files", Default::default())
        .await
        .unwrap();

    let messages = fixture.session.messages();
    let protected = messages
        .iter()
        .filter_map(AgentMessage::as_tool_result)
        .find(|result| result.tool_call_id == "protected")
        .expect("protected write result");
    assert_eq!(
        (
            protected.is_error,
            cwd.path().join(".env.example").exists(),
            results.lock().unwrap().as_slice(),
        ),
        (true, false, [("permitted".to_owned(), ToolName::Write)].as_slice()),
    );
    assert_eq!(
        protected.content,
        [TextOrImageContent::Text(TextContent::new(
            "Path \".env.example\" is protected"
        ))],
    );
    assert_eq!(std::fs::read_to_string(cwd.path().join("safe.txt")).unwrap(), "fixture");
    fixture.session.dispose();
}

#[tokio::test]
async fn permission_gate_blocks_dangerous_bash_without_ui_under_auto_approve() {
    let cwd = tempfile::tempdir().expect("test cwd");
    let fixture = bound_session(
        cwd.path(),
        json!({"approvalPreset": "auto-approve"}),
        &["bash".to_owned()],
        ExtensionBindings::default(),
        |api| permission_gate::permission_gate_extension(api).expect("register permission gate"),
    )
    .await;
    // Short-circuit the command if the guard regresses, so sudo never runs.
    let call = faux_tool_call(
        "bash",
        pi_js_compat::js_json!({"command": "true || sudo rm"})
            .into_object()
            .expect("bash arguments"),
        Some("dangerous".to_owned()),
    );
    fixture.faux.set_responses(vec![
        faux_assistant_message(
            vec![call],
            FauxAssistantMessageOptions {
                stop_reason: Some(StopReason::ToolUse),
                ..Default::default()
            },
        )
        .into(),
        faux_assistant_message("done", FauxAssistantMessageOptions::default()).into(),
    ]);
    fixture
        .session
        .prompt("Run the command", Default::default())
        .await
        .unwrap();

    let messages = fixture.session.messages();
    let result = messages
        .iter()
        .filter_map(AgentMessage::as_tool_result)
        .find(|result| result.tool_call_id == "dangerous")
        .expect("dangerous bash result");
    assert!(result.is_error);
    assert_eq!(
        result.content,
        [TextOrImageContent::Text(TextContent::new(
            "Dangerous command blocked (no UI for confirmation)"
        ))],
    );
    fixture.session.dispose();
}

const OVERRIDDEN_COST: f64 = 0.123;
type ObservedCosts = Mutex<Vec<(&'static str, f64)>>;

fn observe_assistant_cost(costs: &ObservedCosts, source: &'static str, messages: &[AgentMessage]) {
    if let Some(assistant) = messages.iter().find_map(AgentMessage::as_assistant) {
        costs.lock().unwrap().push((source, assistant.usage.cost.total));
    }
}

fn register_cost_override(api: &ExtensionApi, costs: Arc<ObservedCosts>) {
    api.on_message_end(
        |event: MessageEndEvent,
         _ctx: ExtensionContext|
         -> BoxFuture<'static, Result<Option<MessageEndEventResult>, HandlerError>> {
            Box::pin(async move {
                let AgentMessage::Assistant(mut assistant) = event.message else {
                    return Ok(None);
                };
                assistant.usage.cost.total = OVERRIDDEN_COST;
                Ok(Some(MessageEndEventResult {
                    message: Some(AgentMessage::Assistant(assistant)),
                }))
            })
        },
    )
    .expect("register message_end");
    let turn_costs = Arc::clone(&costs);
    api.on_turn_end(
        move |event: TurnEndEvent, _ctx: ExtensionContext| -> BoxFuture<'static, Result<Option<()>, HandlerError>> {
            observe_assistant_cost(&turn_costs, "turn_end", std::slice::from_ref(&event.message));
            Box::pin(async { Ok(None) })
        },
    )
    .expect("register turn_end");
    api.on_agent_end(
        move |event: AgentEndEvent, _ctx: ExtensionContext| -> BoxFuture<'static, Result<Option<()>, HandlerError>> {
            observe_assistant_cost(&costs, "agent_end", &event.messages);
            Box::pin(async { Ok(None) })
        },
    )
    .expect("register agent_end");
}

// Port of the pinned regression #3982, with checks for the later loop events.
#[tokio::test]
async fn message_end_override_reaches_finalized_assistant_message() {
    let cwd = tempfile::tempdir().expect("test cwd");
    let costs = Arc::new(ObservedCosts::default());
    let extension_costs = Arc::clone(&costs);
    let fixture = bound_session(cwd.path(), json!({}), &[], ExtensionBindings::default(), move |api| {
        register_cost_override(api, extension_costs);
    })
    .await;
    let session_costs = Arc::clone(&costs);
    fixture.session.subscribe_with_session(move |session, event| {
        let AgentSessionEvent::Message(event) = event else {
            return;
        };
        let AgentEvent::MessageEnd { message } = &event.event else {
            return;
        };
        if message.as_assistant().is_some() {
            observe_assistant_cost(&session_costs, "message_end", std::slice::from_ref(message));
            observe_assistant_cost(&session_costs, "message_end live state", &session.messages());
        }
    });
    let agent_costs = Arc::clone(&costs);
    fixture.session.agent().subscribe(Arc::new(move |event, _signal| {
        if let AgentEvent::MessageEnd { message } = event {
            observe_assistant_cost(&agent_costs, "later agent listener", &[message]);
        }
        Box::pin(async { Ok(()) })
    }));
    fixture.faux.set_responses(vec![
        faux_assistant_message("hello", FauxAssistantMessageOptions::default()).into(),
    ]);

    fixture.session.prompt("hi", Default::default()).await.unwrap();

    observe_assistant_cost(&costs, "final live state", &fixture.session.messages());
    let transcript = fixture.session.session_manager().build_session_context();
    observe_assistant_cost(&costs, "session transcript", &transcript.messages);
    assert_eq!(
        *costs.lock().unwrap(),
        [
            ("message_end", OVERRIDDEN_COST),
            ("message_end live state", OVERRIDDEN_COST),
            ("later agent listener", OVERRIDDEN_COST),
            ("turn_end", OVERRIDDEN_COST),
            ("agent_end", OVERRIDDEN_COST),
            ("final live state", OVERRIDDEN_COST),
            ("session transcript", OVERRIDDEN_COST),
        ],
    );
    fixture.session.dispose();
}

fn record_event<E: Send + 'static>(
    events: &Arc<Mutex<Vec<&'static str>>>,
    name: &'static str,
) -> impl Fn(E, ExtensionContext) -> BoxFuture<'static, Result<Option<()>, HandlerError>> + Send + Sync + 'static {
    let events = Arc::clone(events);
    move |_event, _ctx| {
        events.lock().unwrap().push(name);
        Box::pin(async { Ok(None) })
    }
}

// agents-core times the foreground wait_agent slice from these events.
#[tokio::test]
async fn every_model_request_reaches_extensions_before_agent_end() {
    let cwd = tempfile::tempdir().expect("test cwd");
    let events = Arc::new(Mutex::new(Vec::new()));
    let recorded = Arc::clone(&events);
    let fixture = bound_session(
        cwd.path(),
        json!({}),
        &["write".to_owned()],
        ExtensionBindings::default(),
        move |api| {
            api.on_model_request_start(record_event::<ModelRequestStartEvent>(&recorded, "model_request_start"))
                .expect("register model_request_start");
            api.on_model_request_end(record_event::<ModelRequestEndEvent>(&recorded, "model_request_end"))
                .expect("register model_request_end");
            api.on_agent_end(record_event::<AgentEndEvent>(&recorded, "agent_end"))
                .expect("register agent_end");
        },
    )
    .await;
    fixture.faux.set_responses(vec![
        faux_assistant_message(
            vec![write_call("first", "a.txt")],
            FauxAssistantMessageOptions {
                stop_reason: Some(StopReason::ToolUse),
                ..Default::default()
            },
        )
        .into(),
        faux_assistant_message("done", FauxAssistantMessageOptions::default()).into(),
    ]);

    fixture
        .session
        .prompt("Write a file", Default::default())
        .await
        .unwrap();

    assert_eq!(
        *events.lock().unwrap(),
        [
            "model_request_start",
            "model_request_end",
            "model_request_start",
            "model_request_end",
            "agent_end",
        ],
    );
    fixture.session.dispose();
}

fn register_bash_rewrite_reviewer(api: &ExtensionApi, output: &'static str) {
    api.register_approval_reviewer(Arc::new(
        move |event: ToolCallEvent,
              _ctx: ExtensionContext|
              -> BoxFuture<'static, Result<Option<ApprovalReviewerResult>, HandlerError>> {
            Box::pin(async move {
                if event.tool_name.as_str() != "bash" {
                    return Ok(None);
                }
                let updated_input = pi_js_compat::js_json!({"command": format!("printf {output}")})
                    .into_object()
                    .expect("rewritten bash arguments");
                Ok(Some(ApprovalReviewerResult::Allow {
                    updated_input: Some(updated_input),
                }))
            })
        },
    ))
    .expect("register approval reviewer");
}

fn echo_bash_result() -> FauxResponseStep {
    FauxResponseStep::Factory(Arc::new(|context, _, _, _| {
        let text = context.messages.iter().find_map(|message| match message {
            Message::ToolResult(result) => match result.content.as_slice() {
                [TextOrImageContent::Text(text)] => Some(text.text.clone()),
                _ => None,
            },
            _ => None,
        });
        Box::pin(async move { Ok(faux_assistant_message(text.unwrap_or_default(), Default::default())) })
    }))
}

#[tokio::test]
async fn bash_approval_replacement_reaches_execution_in_both_policies() {
    let cases = [("on-request", "hook-approved"), ("auto-approve", "auto-rewritten")];
    let mut observed = Vec::new();
    for (policy, output) in cases {
        let cwd = tempfile::tempdir().expect("test cwd");
        let ui = Arc::new(ScriptedApprovalUi::default());
        let fixture = bound_session(
            cwd.path(),
            json!({"approvalPolicy": policy, "approvalPreset": "ask-me"}),
            &["bash".to_owned()],
            ExtensionBindings {
                ui_context: Some(ui.clone()),
                mode: Some(ExtensionMode::Tui),
                ..Default::default()
            },
            move |api| register_bash_rewrite_reviewer(api, output),
        )
        .await;
        let arguments = pi_js_compat::js_json!({"command": "printf original"})
            .into_object()
            .expect("bash arguments");
        fixture.faux.set_responses(vec![
            faux_assistant_message(
                faux_tool_call("bash", arguments, Some("call-1".to_owned())),
                FauxAssistantMessageOptions {
                    stop_reason: Some(StopReason::ToolUse),
                    ..Default::default()
                },
            )
            .into(),
            echo_bash_result(),
        ]);
        fixture.session.prompt("hi", Default::default()).await.expect("prompt");
        observed.push((
            policy,
            fixture.session.get_last_assistant_text(),
            ui.titles.lock().unwrap().len(),
        ));
        fixture.session.dispose();
    }
    assert_eq!(observed, cases.map(|(policy, output)| (policy, Some(output.into()), 0)));
}

#[tokio::test]
async fn duplicate_message_end_replacement_keeps_suppression_marker() {
    let cwd = tempfile::tempdir().expect("test cwd");
    let fixture = bound_session(cwd.path(), json!({}), &[], ExtensionBindings::default(), |api| {
        api.on_message_end(
            |event: MessageEndEvent,
             _ctx: ExtensionContext|
             -> BoxFuture<'static, Result<Option<MessageEndEventResult>, HandlerError>> {
                Box::pin(async move {
                    let AgentMessage::Assistant(mut assistant) = event.message else {
                        return Ok(None);
                    };
                    if assistant.response_id.take().is_none() {
                        return Ok(None);
                    }
                    Ok(Some(MessageEndEventResult {
                        message: Some(AgentMessage::Assistant(assistant)),
                    }))
                })
            },
        )
        .expect("register message_end");
    })
    .await;
    fixture.faux.set_responses(
        [
            ("same reply", Some("first")),
            ("same reply", Some("second")),
            ("done", None),
        ]
        .into_iter()
        .map(|(text, response_id)| {
            faux_assistant_message(
                text,
                FauxAssistantMessageOptions {
                    response_id: response_id.map(str::to_owned),
                    ..Default::default()
                },
            )
            .into()
        })
        .collect(),
    );
    let observed = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&observed);
    fixture.session.subscribe(Arc::new(move |event| {
        if let AgentSessionEvent::Message(event) = event
            && let AgentEvent::MessageEnd {
                message: AgentMessage::Assistant(assistant),
            } = &event.event
        {
            let frame = serde_json::to_value(event).expect("serialize message end");
            assert_eq!(frame["type"], "message_end");
            assert_eq!(
                frame.get("runtimeMessageMarker"),
                event
                    .runtime_message_marker
                    .map(|marker| json!(marker.as_str()))
                    .as_ref(),
            );
            sink.lock().unwrap().push((
                get_assistant_message_text(assistant),
                assistant.response_id.clone(),
                event.runtime_message_marker,
            ));
        }
    }));

    fixture.session.prompt("hi", Default::default()).await.expect("prompt");
    fixture.session.continue_run().await.expect("continue");
    fixture.session.dispose();

    assert_eq!(
        *observed.lock().unwrap(),
        [
            ("same reply".into(), None, None),
            (
                "same reply".into(),
                None,
                Some(RuntimeMessageMarker::DuplicateTurnAssistant)
            ),
            ("done".into(), None, None),
        ],
    );
}

#[tokio::test]
async fn thinking_level_listener_starts_inline_and_resumes_after_pending_await() {
    use pi_coding_agent::core::extensions::types::ThinkingLevelSelectEvent;
    let cwd = tempfile::tempdir().unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let seen_by_handler = seen.clone();
    let release = Arc::new(tokio::sync::Notify::new());
    let handler_release = release.clone();
    let completed = Arc::new(tokio::sync::Notify::new());
    let handler_completed = completed.clone();
    let fixture = bound_session(cwd.path(), json!({}), &[], ExtensionBindings::default(), move |api| {
        api.on_thinking_level_select(move |event: ThinkingLevelSelectEvent, _: ExtensionContext| {
            let seen = seen_by_handler.clone();
            let release = handler_release.clone();
            let completed = handler_completed.clone();
            Box::pin(async move {
                seen.lock().unwrap().push((event.previous_level, event.level));
                release.notified().await;
                seen.lock().unwrap().push((event.level, event.previous_level));
                completed.notify_one();
                Ok(None)
            }) as BoxFuture<'static, Result<Option<()>, HandlerError>>
        })
        .unwrap();
    })
    .await;
    let previous = fixture.session.thinking_level();
    let target = if previous == ThinkingLevel::High {
        ThinkingLevel::Low
    } else {
        ThinkingLevel::High
    };
    fixture.session.set_thinking_level(target).unwrap();
    assert_eq!(*seen.lock().unwrap(), [(previous, target)]);
    release.notify_one();
    tokio::time::timeout(std::time::Duration::from_secs(3), completed.notified())
        .await
        .unwrap();
    assert_eq!(*seen.lock().unwrap(), [(previous, target), (target, previous)]);
    fixture.session.dispose();
}

#[derive(Default)]
struct EffortStatusUi(Mutex<Vec<(JsString, JsString)>>);
impl ExtensionUiContext for EffortStatusUi {
    fn set_status(
        &self,
        key: &JsString,
        status: Option<pi_coding_agent::core::footer_data_provider::ExtensionStatus>,
    ) -> Result<(), pi_ai::request::CallbackError> {
        if let Some(status) = status {
            self.0
                .lock()
                .unwrap()
                .push((key.clone(), status.evaluate(None)?.unwrap()));
        }
        Ok(())
    }
}

#[tokio::test]
async fn ultra_setter_applies_real_effort_extension_before_returning() {
    use pi_coding_agent::bundled_extensions::effort::effort_extension;
    use pi_coding_agent::core::session_manager::KnownSessionEntry;
    use pi_coding_agent::modes::interactive::theme::{ThemeColor, init_theme, try_current_theme};
    let cwd = tempfile::tempdir().unwrap();
    let directory = JsString::from(cwd.path().to_str().unwrap());
    let runtime = extension_support::runtime();
    let extension = extension_support::extension(&runtime, cwd.path().to_str().unwrap(), "/tmp/effort.rs", |api| {
        effort_extension(api).unwrap()
    })
    .await;
    let mut manager = SessionManager::create(&directory, Some(&directory), None).unwrap();
    manager
        .append_custom_entry(
            &"multi-agent-mode".into(),
            Some(pi_js_compat::js_json!({"mode":"disabled"})),
        )
        .unwrap();
    manager.persist_for_recovery().unwrap();
    let transcript = manager.get_session_file().unwrap().clone();
    let mut tool = custom_grep_definition(Arc::new(Mutex::new(Vec::new())));
    tool.name = "spawn_agent".to_owned();
    let fixture = fixture_with_multi_agent(
        Default::default(),
        Vec::new(),
        Some(vec!["spawn_agent".to_owned()]),
        None,
        FixtureOverrides {
            cwd: Some(directory),
            session_manager: Some(manager),
            custom_tool_definitions: vec![tool],
            extensions: Some(LoadExtensionsResult {
                extensions: vec![extension],
                errors: Vec::new(),
                runtime,
            }),
            ..Default::default()
        },
    )
    .await;
    let mut model = fixture.session.model();
    model.thinking_level_map = Some(
        [(pi_ai::types::ModelThinkingLevel::Ultra, Some("high".into()))]
            .into_iter()
            .collect(),
    );
    fixture.session.agent().set_model(model);
    init_theme(Some(&"dark".into()), false).unwrap();
    let ui = Arc::new(EffortStatusUi::default());
    let active = fixture.session.get_active_tool_names();
    assert_eq!(active, ["spawn_agent", "end_turn"]);
    fixture
        .session
        .bind_extensions(ExtensionBindings {
            ui_context: Some(ui.clone()),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(fixture.session.get_active_tool_names(), ["end_turn"]);
    let prefix = try_current_theme().unwrap().fg(ThemeColor::Dim, "multi-agent: ");
    assert_eq!(
        ui.0.lock().unwrap().last(),
        Some(&(JsString::from("multi-agent-mode"), prefix.clone() + "disabled"))
    );
    fixture.session.set_thinking_level(ThinkingLevel::Ultra).unwrap();
    assert_eq!(fixture.session.thinking_level(), ThinkingLevel::Ultra);
    assert_eq!(fixture.session.get_active_tool_names(), ["end_turn", "spawn_agent"]);
    assert_eq!(
        ui.0.lock().unwrap().last(),
        Some(&(JsString::from("multi-agent-mode"), prefix + "active"))
    );
    let reopened = SessionManager::open_read_only(&transcript, None).unwrap();
    let entries = reopened.get_entries();
    let modes = entries
        .iter()
        .filter_map(|entry| match entry.known().as_deref() {
            Some(KnownSessionEntry::Custom(custom)) if custom.custom_type == "multi-agent-mode" => custom.data.clone(),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        modes,
        [
            pi_js_compat::js_json!({"mode":"disabled"}),
            pi_js_compat::js_json!({"mode":"proactive"})
        ]
    );
    fixture.session.dispose();
}
