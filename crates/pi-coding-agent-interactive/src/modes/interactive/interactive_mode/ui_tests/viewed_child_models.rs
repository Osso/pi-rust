use super::*;

#[tokio::test(flavor = "current_thread")]
async fn selected_live_child_view_replays_and_streams_finished_tool_results() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let store = Arc::new(MultiAgentStore::new(Default::default()));
            let child_files = tempfile::tempdir().expect("child files");
            let child_cwd = js_path(child_files.path());
            let child_sessions = js_path(&child_files.path().join("sessions"));
            std::fs::create_dir_all(encode_node_utf8(&child_sessions)).expect("child session dir");
            let mut child_manager = SessionManager::create(&child_cwd, Some(&child_sessions), None).unwrap();
            let mut assistant = AssistantMessage::empty("faux", "faux", "faux-1", 1.0);
            assistant.content = vec![
                pi_ai::types::AssistantContent::ToolCall(pi_ai::types::ToolCall::new(
                    "call-1",
                    "read",
                    JsObject::default(),
                )),
                pi_ai::types::AssistantContent::ToolCall(pi_ai::types::ToolCall::new(
                    "call-2",
                    "read",
                    JsObject::default(),
                )),
            ];
            child_manager
                .append_message(AgentMessage::Assistant(Box::new(assistant)))
                .unwrap();
            child_manager.persist_for_recovery().unwrap();
            let transcript_path = child_manager.get_session_file().cloned().expect("child transcript");
            let child_id = spawn_agent(&store, "live child", None, Some(&transcript_path), None);

            let live_session = Arc::new(FakeLiveChildAgentSession::default());
            live_session
                .finished
                .lock()
                .unwrap()
                .push(completed_child_tool_event("call-1", "first live result"));
            let runtime_handles = crate::bundled_extensions::agents_core::runtime::MultiAgentRuntimeHandles::default();
            runtime_handles
                .sessions
                .lock()
                .unwrap()
                .insert(child_id.clone(), live_session.clone());
            let setup = TestModeSetup {
                multi_agent_store: Some(store),
                multi_agent_runtime_handles: Some(runtime_handles),
                ..Default::default()
            };
            let (mode, _terminal, _faux, _parent_files) = build_mode_with_extra_providers(
                StaticResourceLoader::new(),
                None,
                SettingsManager::in_memory(Default::default(), SettingsManagerCreateOptions::default()),
                Vec::new(),
                serde_json::Map::new(),
                false,
                setup,
            )
            .await;

            mode.tool_output_expanded.set(true);
            assert!(mode.select_agent_view(&child_id).unwrap());
            assert_eq!(mode.pending_tools.borrow().len(), 1);
            assert!(mode.pending_tools.borrow().contains_key(&JsString::from("call-2")));
            assert_eq!(live_session.listener_count(), 1);
            assert!(chat_text(&mode).contains("first live result"));

            live_session.emit(completed_child_tool_event("call-2", "second live result"));
            mode.poll_child_view_events();
            assert!(mode.pending_tools.borrow().is_empty());
            let rendered = chat_text(&mode);
            assert!(rendered.contains("first live result"));
            assert!(rendered.contains("second live result"));

            assert!(mode.select_agent_view(&"main".into()).unwrap());
            assert_eq!(live_session.listener_count(), 0);
            mode.stop().unwrap();
        })
        .await;
}

#[cfg(target_os = "linux")]
#[path = "../../../../../../pi-coding-agent/tests/support/peak_memory.rs"]
mod peak_memory;

#[cfg(target_os = "linux")]
#[tokio::test(flavor = "current_thread")]
async fn viewed_child_footer_skips_non_context_payloads() {
    if peak_memory::run_isolated() {
        return;
    }
    tokio::task::LocalSet::new()
        .run_until(async {
            let store = Arc::new(MultiAgentStore::new(Default::default()));
            let child_id = spawn_agent(
                &store,
                "child",
                None,
                None,
                Some(crate::core::multi_agent_store::AgentModel {
                    provider_id: "faux".into(),
                    model_id: "faux-1".into(),
                    thinking_level: None,
                }),
            );
            let (mode, _terminal, _faux, _temp) = build_mode_with_store(store).await;
            let mut manager = SessionManager::in_memory(Some(mode.session().cwd()), None).unwrap();
            for _ in 0..2 {
                manager
                    .append_custom_entry(
                        &"metadata".into(),
                        Some(JsValue::String("x".repeat(4 * 1_048_576).into())),
                    )
                    .unwrap();
            }
            *mode.child_view.borrow_mut() = Some(ChildAgentView {
                transcript_path: None,
                agent_id: child_id,
                live_session: None,
                live_event_subscription: None,
                session_manager: Some(Arc::new(Mutex::new(manager))),
                watcher: None,
                watch_path: None,
                reload_deadline: None,
                watch_retry_deadline: None,
                reload_retries: 0,
            });
            let growth = peak_memory::measure_growth_kib();
            let footer = mode.build_selected_agent_footer_override().unwrap().unwrap();
            assert_eq!(footer.context_usage.as_ref().unwrap().tokens, Some(0.0));
            mode.footer.borrow_mut().set_session_override(footer);
            let rows = mode.footer.borrow_mut().render_checked(200).unwrap();
            let peak = growth();
            assert!(!rows.is_empty());
            mode.stop().unwrap();
            eprintln!("child footer peak growth: {peak} KiB");
            assert!(peak < 8192);
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn viewed_child_footer_refreshes_after_store_model_update() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let store = Arc::new(MultiAgentStore::new(Default::default()));
            let child_id = spawn_agent(
                &store,
                "child",
                None,
                None,
                Some(crate::core::multi_agent_store::AgentModel {
                    provider_id: "faux".into(),
                    model_id: "faux-1".into(),
                    thinking_level: Some("off".into()),
                }),
            );
            let (mode, _terminal, _faux, _temp) = build_mode_with_store(Arc::clone(&store)).await;
            let manager = SessionManager::in_memory(Some(mode.session().cwd()), None).unwrap();
            *mode.child_view.borrow_mut() = Some(ChildAgentView {
                transcript_path: None,
                agent_id: child_id.clone(),
                live_session: None,
                live_event_subscription: None,
                session_manager: Some(Arc::new(Mutex::new(manager))),
                watcher: None,
                watch_path: None,
                reload_deadline: None,
                watch_retry_deadline: None,
                reload_retries: 0,
            });
            store.select_agent_view(&child_id).unwrap();
            mode.subscribe_to_multi_agent_store();
            mode.refresh_selected_agent_footer_override().unwrap();
            let render =
                || pi_tui::utils::strip_terminal_sequences(JsString::join(mode.footer.borrow_mut().render(200), "\n"));
            assert!(render().contains("effort off"));
            let mut changed = store.get_agent(&child_id).unwrap();
            changed.model.as_mut().unwrap().thinking_level = Some("high".into());
            changed.revision += 1;
            store.publish_lifecycle_coordinator_snapshot(&changed).unwrap();
            mode.poll_multi_agent_updates();
            assert!(render().contains("effort high"));
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn viewed_child_footer_ignores_pre_compaction_usage_until_a_new_reply() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let store = Arc::new(MultiAgentStore::new(Default::default()));
            let temp = tempfile::tempdir().expect("child files");
            let cwd = js_path(temp.path());
            let session_dir = js_path(&temp.path().join("sessions"));
            std::fs::create_dir_all(encode_node_utf8(&session_dir)).expect("child session dir");
            let mut manager = SessionManager::create(&cwd, Some(&session_dir), None).unwrap();
            let mut retained_assistant = AssistantMessage::empty("faux", "faux", "faux-1", 1.0);
            retained_assistant.content = vec![pi_ai::types::AssistantContent::Text(pi_ai::types::TextContent::new(
                "retained before compaction",
            ))];
            retained_assistant.usage.input = 1_000.0;
            let retained_id = manager
                .append_message(AgentMessage::Assistant(Box::new(retained_assistant)))
                .unwrap();
            manager
                .append_compaction(&"summary".into(), &retained_id, 1_000.0, Default::default())
                .unwrap();
            manager
                .append_message(AgentMessage::User(pi_ai::types::UserMessage {
                    role: pi_ai::types::UserRole::Tag,
                    content: pi_ai::types::UserContent::Text("after compaction".into()),
                    input_source: None,
                    provider_native: None,
                    timestamp: 2.0,
                }))
                .unwrap();
            let manager = Arc::new(std::sync::Mutex::new(manager));
            let child_id = spawn_agent(
                &store,
                "compacted child",
                None,
                None,
                Some(crate::core::multi_agent_store::AgentModel {
                    provider_id: "faux".into(),
                    model_id: "faux-1".into(),
                    thinking_level: None,
                }),
            );
            let (mode, _terminal, _faux, _temp) = build_mode_with_store(store).await;
            *mode.child_view.borrow_mut() = Some(ChildAgentView {
                transcript_path: None,
                agent_id: child_id,
                live_session: None,
                live_event_subscription: None,
                session_manager: Some(Arc::clone(&manager)),
                watcher: None,
                watch_path: None,
                reload_deadline: None,
                watch_retry_deadline: None,
                reload_retries: 0,
            });

            let (branch, messages) = {
                let manager = manager.lock().unwrap();
                (manager.get_branch(None), manager.build_session_context().messages)
            };
            let estimated_tokens: f64 = messages.iter().map(crate::core::compaction::estimate_tokens).sum();
            let stale_usage_tokens = crate::core::compaction::estimate_context_tokens(&messages).tokens;
            assert_ne!(estimated_tokens, stale_usage_tokens);
            assert_eq!(
                crate::core::agent_session::estimate_branch_context_tokens(&branch, &messages),
                estimated_tokens
            );
            let footer = mode.build_selected_agent_footer_override().unwrap().unwrap();
            assert_eq!(footer.context_usage.unwrap().tokens, Some(estimated_tokens));

            let mut fresh_assistant = AssistantMessage::empty("faux", "faux", "faux-1", 3.0);
            fresh_assistant.content = vec![pi_ai::types::AssistantContent::Text(pi_ai::types::TextContent::new(
                "reply after compaction",
            ))];
            fresh_assistant.usage.input = 250.0;
            manager
                .lock()
                .unwrap()
                .append_message(AgentMessage::Assistant(Box::new(fresh_assistant)))
                .unwrap();
            let (branch, messages) = {
                let manager = manager.lock().unwrap();
                (manager.get_branch(None), manager.build_session_context().messages)
            };
            let fresh_usage_tokens = crate::core::compaction::estimate_context_tokens(&messages).tokens;
            assert_eq!(
                crate::core::agent_session::estimate_branch_context_tokens(&branch, &messages),
                fresh_usage_tokens
            );
            let footer = mode.build_selected_agent_footer_override().unwrap().unwrap();
            assert_eq!(footer.context_usage.unwrap().tokens, Some(fresh_usage_tokens));

            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn thinking_cycle_mutates_the_viewed_child_not_main() {
    use crate::bundled_extensions::agents_core::session_factories::AgentSessionMutationTarget;
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            let (child_mode, _child_terminal, _child_faux, _child_temp) = build_mode_with_persisted_session().await;
            let child_session = child_mode.session();
            child_session
                .set_thinking_level(pi_agent_core::harness::types::ThinkingLevel::Off)
                .unwrap();
            let main_level = mode.session().thinking_level();
            let child_target = Arc::new(AgentSessionMutationTarget::new(child_session.clone()));
            bind_interactive_mode_session_mutation_target_resolver(
                &mode,
                Arc::new(move || Ok(Some(ResolvedMutationTarget::Interactive(child_target.clone())))),
            );
            *mode.child_view.borrow_mut() = Some(ChildAgentView {
                transcript_path: None,
                agent_id: "child".into(),
                live_session: None,
                live_event_subscription: None,
                session_manager: Some(child_session.session_manager_handle()),
                watcher: None,
                watch_path: None,
                reload_deadline: None,
                watch_retry_deadline: None,
                reload_retries: 0,
            });

            mode.cycle_thinking_level();

            assert_eq!(mode.session().thinking_level(), main_level);
            assert_eq!(
                child_session.thinking_level(),
                pi_agent_core::harness::types::ThinkingLevel::Minimal
            );
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn gap_interactive_model_candidate_target_errors_preserve_identity() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            *mode.child_view.borrow_mut() = Some(ChildAgentView {
                transcript_path: None,
                agent_id: "child".into(),
                live_session: None,
                live_event_subscription: None,
                session_manager: None,
                watcher: None,
                watch_path: None,
                reload_deadline: None,
                watch_retry_deadline: None,
                reload_retries: 0,
            });
            let mut failure = CallbackError::new("candidate target unavailable");
            failure.name = "TypeError".into();
            failure.code = Some("ETARGET".to_owned());
            let source = failure.clone();
            bind_interactive_mode_session_mutation_target_resolver(&mode, Arc::new(move || Err(source.clone().into())));
            let error = mode.get_model_candidates().unwrap_err();
            assert_eq!(error.message, "candidate target unavailable");
            assert_eq!(error.name, "TypeError");
            assert_eq!(error.code.as_deref(), Some("ETARGET"));
            assert!(error.original.is_some());
            let command_error = mode.handle_model_command(Some("faux-2".into())).await.unwrap_err();
            assert_eq!(command_error.message, failure.message);
            assert_eq!(command_error.code, failure.code);
            mode.child_view.borrow_mut().take();
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn gap_interactive_model_selector_resolves_current_target_on_enter() {
    use crate::bundled_extensions::agents_core::session_factories::AgentSessionMutationTarget;
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            let (child_mode, _child_terminal, _child_faux, _child_temp) = build_mode_with_persisted_session().await;
            let child_session = child_mode.session();
            let original_child_model = child_session.model().id;
            let child_target = Arc::new(AgentSessionMutationTarget::new(child_session.clone()));
            bind_interactive_mode_session_mutation_target_resolver(
                &mode,
                Arc::new(move || Ok(Some(ResolvedMutationTarget::Interactive(child_target.clone())))),
            );
            *mode.child_view.borrow_mut() = Some(ChildAgentView {
                transcript_path: None,
                agent_id: "child".into(),
                live_session: None,
                live_event_subscription: None,
                session_manager: Some(child_session.session_manager_handle()),
                watcher: None,
                watch_path: None,
                reload_deadline: None,
                watch_retry_deadline: None,
                reload_retries: 0,
            });
            mode.show_model_selector(Some(&"faux-2".into())).unwrap();
            tokio::time::timeout(Duration::from_secs(2), async {
                loop {
                    let frame = pi_tui::utils::strip_terminal_sequences(JsString::join(
                        mode.editor_container.borrow_mut().render(100),
                        "\n",
                    ));
                    if frame.contains("→ faux-2 [faux]") {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
            .await
            .expect("child selector shows selected model");
            mode.child_view.borrow_mut().take();
            terminal.borrow_mut().send_input("\r");
            mode.ui.process_events();
            tokio::time::timeout(Duration::from_secs(2), async {
                while mode.session().model().id != "faux-2" {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
            .await
            .expect("selection mutates current main session");
            assert_eq!(child_session.model().id, original_child_model);
            assert_eq!(mode.session().model().id, "faux-2");
            mode.stop().unwrap();
        })
        .await;
}

/// Returns as soon as `text` appears; the limit only bounds a failing wait, and stays generous
/// because `cargo test` runs every UI test of this lib in parallel threads.
pub(super) async fn wait_for_terminal_text(terminal: &RefCell<CaptureTerminal>, text: &str) -> bool {
    tokio::time::timeout(Duration::from_secs(10), async {
        while !terminal.borrow().output().contains(text) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .is_ok()
}

#[tokio::test(flavor = "current_thread")]
async fn batched_keys_after_settings_submit_move_the_selector() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, terminal, _faux, _temp) = build_mode().await;
            mode.settings_mut(|settings| settings.set_quiet_startup(true));
            let run = tokio::task::spawn_local(Rc::clone(&mode).run());
            assert!(wait_for_terminal_text(&terminal, "faux-1").await, "startup");

            terminal.borrow_mut().send_read(b"/settings\r\x1b[B");
            assert!(wait_for_terminal_text(&terminal, "Auto-compact").await, "settings menu");
            let lines = mode.editor_container.borrow_mut().render(80);
            let screen = pi_tui::utils::strip_terminal_sequences(JsString::join(&lines, "\n"));
            let expected_selection = if pi_tui::terminal_image::get_capabilities().images.is_some() {
                "→ Show images"
            } else {
                "→ Auto-resize images"
            };

            mode.shutdown_requested.set(true);
            tokio::time::timeout(Duration::from_secs(5), run)
                .await
                .expect("interactive shutdown")
                .expect("interactive task")
                .expect("interactive result");
            assert!(
                screen.contains(expected_selection),
                "selected settings row: {}",
                screen.to_utf8_lossy()
            );
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn batched_keys_after_provider_selection_reach_the_api_key_prompt() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, terminal, _faux, _temp) = build_mode().await;
            mode.settings_mut(|settings| settings.set_quiet_startup(true));
            let run = tokio::task::spawn_local(Rc::clone(&mode).run());
            assert!(wait_for_terminal_text(&terminal, "faux-1").await, "startup");

            terminal.borrow_mut().send_read(b"/login\r");
            assert!(wait_for_terminal_text(&terminal, "Select authentication method").await);
            terminal.borrow_mut().send_read(b"\x1b[B\r");
            assert!(wait_for_terminal_text(&terminal, "Select provider to configure").await);
            terminal.borrow_mut().send_read(b"faux");
            assert!(wait_for_terminal_text(&terminal, "→ faux").await);

            terminal.borrow_mut().send_read(b"\ra");
            assert!(wait_for_terminal_text(&terminal, "Enter API key:").await);
            let lines = mode.editor_container.borrow_mut().render(80);
            let screen = pi_tui::utils::strip_terminal_sequences(JsString::join(&lines, "\n"));
            let editor_text = mode.editor().borrow().get_text().unwrap();
            // Never submit the API key prompt; the input below is just a fixture character.
            terminal.borrow_mut().send_input("\x1b");
            mode.shutdown_requested.set(true);
            tokio::time::timeout(Duration::from_secs(5), run)
                .await
                .expect("interactive shutdown")
                .expect("interactive task")
                .expect("interactive result");
            // The API key prompt masks typed text (Supervisor answer, 2026-12-07).
            assert!(
                screen.contains("> •") && !screen.contains("> a"),
                "API key prompt: {}; main editor: {}",
                screen.to_utf8_lossy(),
                editor_text.to_utf8_lossy()
            );
            assert_eq!(editor_text, JsString::default(), "main editor must stay empty");
        })
        .await;
}
