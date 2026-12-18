use super::*;

#[tokio::test(flavor = "current_thread")]
async fn initial_render_adds_interactive_user_messages_to_editor_history() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            let user = |text: &str, input_source| {
                AgentMessage::User(pi_ai::types::UserMessage {
                    role: pi_ai::types::UserRole::Tag,
                    content: pi_ai::types::UserContent::Text(text.into()),
                    input_source,
                    provider_native: None,
                    timestamp: 1.0,
                })
            };
            {
                let session = mode.session();
                let mut manager = session.session_manager();
                manager.append_message(user("typed prompt", None)).expect("typed");
                manager
                    .append_message(user("extension prompt", Some(pi_ai::types::InputSource::Extension)))
                    .expect("extension");
                manager
                    .append_message(user(
                        "<skill name=\"demo\" location=\"/skills/demo/SKILL.md\">\nbody\n</skill>",
                        None,
                    ))
                    .expect("skill");
            }
            mode.render_initial_messages();
            let history = mode.default_editor.borrow().get_history();
            assert!(history.iter().any(|entry| entry == "typed prompt"), "{history:?}");
            assert!(!history.iter().any(|entry| entry == "extension prompt"), "{history:?}");
            assert!(!history.iter().any(|entry| entry.starts_with("<skill")), "{history:?}");
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn render_session_entries_renders_persisted_custom_entries() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode_with_custom_entry_renderer().await;
            let _events = start(&mode).await;
            mode.render_session_entries(&[SessionEntry::Known(KnownSessionEntry::Custom(custom_entry(
                "persisted entry",
            )))]);
            let chat = chat_text(&mode);
            assert!(chat.contains("persisted entry"), "{chat:?}");
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn message_end_ignores_removed_cache_notice_setting() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            let settings = crate::core::settings_manager::Settings::from_iter([(
                "showCacheMissNotices".into(),
                JsValue::Bool(true),
            )]);
            mode.session().settings_manager().apply_overrides(&settings);
            let previous = faux_assistant_message(
                "previous",
                pi_ai::providers::faux::FauxAssistantMessageOptions {
                    timestamp: Some(0.0),
                    ..Default::default()
                },
            );
            let mut previous = previous;
            previous.provider = "test-provider".to_owned();
            previous.model = "test-model".to_owned();
            previous.usage.cache_write = 100_000.0;
            previous.usage.cost.cache_write = 0.375;
            previous.usage.cost.total = 0.375;
            mode.session()
                .session_manager()
                .append_message(AgentMessage::Assistant(Box::new(previous)))
                .expect("previous assistant");

            let mut current = faux_assistant_message(
                "current",
                pi_ai::providers::faux::FauxAssistantMessageOptions {
                    timestamp: Some(600_000.0),
                    ..Default::default()
                },
            );
            current.provider = "test-provider".to_owned();
            current.model = "test-model".to_owned();
            current.usage.cache_write = 110_000.0;
            current.usage.cost.cache_write = 0.4125;
            current.usage.cost.total = 0.4125;
            mode.handle_event(AgentSessionEvent::Agent(AgentEvent::MessageStart {
                message: AgentMessage::Assistant(Box::new(current.clone())),
            }));
            mode.handle_event(AgentSessionEvent::Agent(AgentEvent::MessageEnd {
                message: AgentMessage::Assistant(Box::new(current)),
            }));
            let chat = chat_text(&mode);
            assert!(chat.contains("current"), "{chat:?}");
            assert!(
                !chat.contains("Cache miss"),
                "removed setting must not create old-only notices: {chat:?}"
            );
        })
        .await;
}

fn cache_drop_assistant(
    text: &str,
    timestamp: f64,
    cache_read: f64,
    host: Option<&str>,
) -> pi_ai::types::AssistantMessage {
    let mut message = faux_assistant_message(
        text,
        pi_ai::providers::faux::FauxAssistantMessageOptions {
            timestamp: Some(timestamp),
            ..Default::default()
        },
    );
    message.provider = "proxy".to_owned();
    message.model = "implement".to_owned();
    message.usage.cache_read = cache_read;
    message.upstream_provider = host.map(ToOwned::to_owned);
    message
}

#[tokio::test(flavor = "current_thread")]
async fn cache_drop_warning_shows_host_changed_reason_in_replayed_and_live_transcripts() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            let previous = cache_drop_assistant("previous", 1_000.0, 224_300.0, Some("Wafer"));
            let current = cache_drop_assistant("current", 2_000.0, 0.0, Some("DeepInfra"));
            mode.session()
                .session_manager()
                .append_message(AgentMessage::Assistant(Box::new(previous)))
                .expect("previous assistant");
            mode.session()
                .session_manager()
                .append_message(AgentMessage::Assistant(Box::new(current.clone())))
                .expect("current assistant");
            mode.rebuild_chat_from_messages();
            let replayed = chat_text(&mode);
            assert!(
                replayed.contains(
                    "Warning: Prompt cache reuse dropped from 224.3k to 0 tokens (host changed: Wafer → DeepInfra)."
                ),
                "{replayed:?}"
            );

            let (live_mode, _terminal, _faux, _temp) = build_mode().await;
            let _events = start(&live_mode).await;
            live_mode
                .session()
                .session_manager()
                .append_message(AgentMessage::Assistant(Box::new(cache_drop_assistant(
                    "previous",
                    1_000.0,
                    224_300.0,
                    Some("Wafer"),
                ))))
                .expect("previous assistant");
            live_mode.handle_event(AgentSessionEvent::Agent(AgentEvent::MessageStart {
                message: AgentMessage::Assistant(Box::new(cache_drop_assistant(
                    "streaming",
                    2_000.0,
                    0.0,
                    Some("DeepInfra"),
                ))),
            }));
            let live_current = cache_drop_assistant("live current", 2_000.0, 0.0, Some("DeepInfra"));
            live_mode.handle_event(AgentSessionEvent::Agent(AgentEvent::MessageEnd {
                message: AgentMessage::Assistant(Box::new(live_current)),
            }));
            let live = chat_text(&live_mode);
            assert!(
                live.contains(
                    "Warning: Prompt cache reuse dropped from 224.3k to 0 tokens (host changed: Wafer → DeepInfra)."
                ),
                "{live:?}"
            );
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn cache_drop_warning_omits_reason_when_hosts_match_or_are_unknown() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            for (previous_host, current_host) in [
                (Some("Wafer"), Some("Wafer")),
                (Some("Wafer"), None),
                (None, Some("DeepInfra")),
                (None, None),
            ] {
                let (mode, _terminal, _faux, _temp) = build_mode().await;
                let _events = start(&mode).await;
                mode.session()
                    .session_manager()
                    .append_message(AgentMessage::Assistant(Box::new(cache_drop_assistant(
                        "previous",
                        1_000.0,
                        224_300.0,
                        previous_host,
                    ))))
                    .expect("previous assistant");
                mode.session()
                    .session_manager()
                    .append_message(AgentMessage::Assistant(Box::new(cache_drop_assistant(
                        "current",
                        2_000.0,
                        0.0,
                        current_host,
                    ))))
                    .expect("current assistant");
                mode.rebuild_chat_from_messages();
                let chat = chat_text(&mode);
                assert!(
                    chat.contains("Warning: Prompt cache reuse dropped from 224.3k to 0 tokens."),
                    "{previous_host:?} -> {current_host:?}: {chat:?}"
                );
                assert!(
                    !chat.contains("host changed"),
                    "{previous_host:?} -> {current_host:?}: {chat:?}"
                );
            }
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn render_session_entries_excludes_marked_duplicate_assistant_turn() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            let mut first = faux_assistant_message("repeated answer", Default::default());
            first.timestamp = 1_000.0;
            let duplicate = first.clone();
            let first_message = AgentMessage::Assistant(Box::new(first));
            let duplicate_message = AgentMessage::Assistant(Box::new(duplicate));
            mode.session().session_manager().append_message(first_message).unwrap();
            mode.session()
                .session_manager()
                .append_message(duplicate_message.clone())
                .unwrap();

            mode.handle_event(AgentSessionEvent::Message(
                crate::core::agent_session::AgentMessageEvent {
                    event: AgentEvent::MessageEnd {
                        message: duplicate_message,
                    },
                    runtime_message_marker: Some(RuntimeMessageMarker::DuplicateTurnAssistant),
                },
            ));
            mode.chat_container.borrow_mut().clear();
            mode.rebuild_chat_from_messages();

            let chat = chat_text(&mode);
            assert_eq!(
                chat.to_utf8()
                    .expect("rendered chat fixture is valid UTF-8")
                    .matches("repeated answer")
                    .count(),
                1,
                "{chat:?}"
            );
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn render_session_entries_replays_tool_calls_and_results() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            let mut assistant = faux_assistant_message(
                pi_ai::providers::faux::FauxContent::Blocks(vec![pi_ai::providers::faux::faux_tool_call(
                    "bash",
                    JsObject::from_iter([("command".into(), JsValue::String("echo replayed".into()))]),
                    Some("call-1".to_owned()),
                )]),
                pi_ai::providers::faux::FauxAssistantMessageOptions::default(),
            );
            assistant.stop_reason = pi_ai::types::StopReason::ToolUse;
            let result = pi_ai::types::ToolResultMessage {
                role: pi_ai::types::ToolResultRole::Tag,
                tool_call_id: "call-1".to_owned(),
                tool_name: "bash".to_owned(),
                content: vec![pi_ai::types::TextOrImageContent::Text(pi_ai::types::TextContent::new(
                    "replayed tool output",
                ))],
                details: None,
                is_error: false,
                timestamp: 0.0,
            };
            let entries = vec![
                SessionEntry::Known(KnownSessionEntry::Message(
                    crate::core::session_manager::SessionMessageEntry {
                        mailbox_store_refs: None,
                        id: JsString::from("m1"),
                        parent_id: None,
                        timestamp: JsString::from("2026-06-27T00:00:00.000Z"),
                        message: Box::new(AgentMessage::Assistant(Box::new(assistant))),
                    },
                )),
                SessionEntry::Known(KnownSessionEntry::Message(
                    crate::core::session_manager::SessionMessageEntry {
                        mailbox_store_refs: None,
                        id: JsString::from("m2"),
                        parent_id: Some(JsString::from("m1")),
                        timestamp: JsString::from("2026-06-27T00:00:01.000Z"),
                        message: Box::new(AgentMessage::ToolResult(result)),
                    },
                )),
            ];
            mode.render_session_entries(&entries);
            let chat = chat_text(&mode);
            assert!(chat.contains("replayed tool output"), "{chat:?}");
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn text_only_partial_tool_result_requests_render_before_the_next_event() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            let args = JsValue::Object(JsObject::default());
            mode.handle_event(AgentSessionEvent::Agent(AgentEvent::ToolExecutionStart {
                tool_call_id: "partial-call".to_owned(),
                tool_name: "stream_text".to_owned(),
                args: args.clone(),
                started_at: mode.now_millis(),
            }));
            mode.handle_ui_requests().await;
            mode.ui.flush_pending().unwrap();
            terminal.borrow_mut().writes.clear();

            mode.handle_event(AgentSessionEvent::Agent(AgentEvent::ToolExecutionUpdate {
                tool_call_id: "partial-call".to_owned(),
                tool_name: "stream_text".to_owned(),
                args,
                partial_result: pi_agent_core::agent::types::AgentToolResult::text("fresh partial result"),
            }));
            mode.handle_ui_requests().await;
            mode.ui.flush_pending().unwrap();
            let output = terminal.borrow().output();
            assert!(output.contains("fresh partial result"), "{output:?}");
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn rebuilding_chat_preserves_live_tool_output_and_stops_timer_after_completion() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            let call_id = "call-live";
            let args = JsValue::Object(JsObject::from_iter([(
                "command".into(),
                JsValue::String("echo live".into()),
            )]));
            let clock = FakeClock::new(1_000_000.0);
            clock.install(&mode);
            let loader = mode.create_working_loader(mode.get_working_loader_indicator(WorkingLoaderView::Main));
            *mode.loading_animation.borrow_mut() = Some(Rc::clone(&loader));
            *mode.interaction.working_loader_view.borrow_mut() = Some(WorkingLoaderView::Main);
            mode.status_container.borrow_mut().add_child(loader);
            mode.ensure_tool_component("bash", call_id, args.clone());
            mode.handle_event(AgentSessionEvent::Agent(AgentEvent::ToolExecutionStart {
                tool_call_id: call_id.to_owned(),
                tool_name: "bash".to_owned(),
                args,
                started_at: clock.0.get(),
            }));
            let tool = mode
                .pending_tools
                .borrow()
                .get(&JsString::from(call_id))
                .cloned()
                .expect("live tool component");
            {
                let mut tool = tool.borrow_mut();
                tool.mark_execution_started(
                    1_000_000.0,
                    ToolExecutionStartOptions {
                        show_live_elapsed: true,
                    },
                );
                tool.update_result(
                    ToolExecutionResult {
                        content: vec![pi_ai::types::TextOrImageContent::Text(pi_ai::types::TextContent::new(
                            "partial live output",
                        ))],
                        details: None,
                        is_error: false,
                    },
                    true,
                    None,
                );
            }
            mode.set_tools_expanded(true).unwrap();

            let entries = live_tool_transcript_entries(call_id);

            mode.chat_container.borrow_mut().clear();
            mode.render_session_entries(&entries);
            let chat = chat_text(&mode);
            assert!(chat.contains("partial live output"), "{chat:?}");

            clock.advance(2_000.0);
            mode.poll_timers();
            let active_status = status_text(&mode);
            assert!(active_status.contains("Waiting for command... 2s"), "{active_status:?}");
            let finished_at = clock.0.get();
            mode.handle_event(AgentSessionEvent::Agent(AgentEvent::ToolExecutionEnd {
                tool_call_id: call_id.to_owned(),
                tool_name: "bash".to_owned(),
                result: pi_agent_core::agent::types::AgentToolResult::text("final live output"),
                is_error: false,
                started_at: 1_000_000.0,
                finished_at,
            }));

            let completed_chat = chat_text(&mode);
            assert!(completed_chat.contains("final live output"), "{completed_chat:?}");
            let completed_status = status_text(&mode);
            clock.advance(3_000.0);
            mode.poll_timers();
            assert_eq!(status_text(&mode), completed_status);
            mode.stop().unwrap();
        })
        .await;
}

fn live_tool_transcript_entries(call_id: &str) -> Vec<SessionEntry> {
    let mut assistant = faux_assistant_message(
        pi_ai::providers::faux::FauxContent::Blocks(vec![pi_ai::providers::faux::faux_tool_call(
            "bash",
            JsObject::from_iter([("command".into(), JsValue::String("echo live".into()))]),
            Some(call_id.to_owned()),
        )]),
        pi_ai::providers::faux::FauxAssistantMessageOptions::default(),
    );
    assistant.stop_reason = pi_ai::types::StopReason::ToolUse;
    vec![SessionEntry::Known(KnownSessionEntry::Message(
        crate::core::session_manager::SessionMessageEntry {
            mailbox_store_refs: None,
            id: JsString::from("m-live"),
            parent_id: None,
            timestamp: JsString::from("2026-06-27T00:00:00.000Z"),
            message: Box::new(AgentMessage::Assistant(Box::new(assistant))),
        },
    ))]
}

#[tokio::test(flavor = "current_thread")]
async fn startup_renders_the_project_trust_warning() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let settings = SettingsManager::in_memory(
                Default::default(),
                SettingsManagerCreateOptions {
                    project_trusted: Some(false),
                },
            );
            let (mode, _terminal, _faux, _temp) =
                build_mode_with_settings(StaticResourceLoader::new(), None, settings).await;
            let cwd = mode.cwd();
            std::fs::create_dir_all(
                Path::new(&encode_node_utf8(&cwd))
                    .join(encode_node_utf8(crate::config::config_dir_name()))
                    .join("skills"),
            )
            .expect("project resources");
            let _events = start(&mode).await;
            let chat = chat_text(&mode);
            assert!(chat.contains("This project is not trusted."), "{chat:?}");
            assert!(chat.contains("Use /trust to save a trust decision"), "{chat:?}");
        })
        .await;
}
