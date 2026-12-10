use super::*;

pub(super) async fn build_mode_with_custom_entry_renderer() -> (
    Rc<InteractiveMode>,
    Rc<RefCell<CaptureTerminal>>,
    Arc<pi_ai::providers::faux::FauxProviderHandle>,
    tempfile::TempDir,
) {
    let runtime = crate::core::extensions::create_extension_runtime();
    let factory: crate::core::extensions::ExtensionFactory = Arc::new(|api| {
        api.register_entry_renderer(
            "test-entry",
            Arc::new(|entry, _options, _theme| {
                let message = entry
                    .data
                    .as_ref()
                    .and_then(|data| data.get("message"))
                    .and_then(JsValue::as_string)
                    .cloned()
                    .unwrap_or_default();
                Some(component(Text::new(
                    encode_node_utf8(&(JsString::from("[Custom]\n") + message)),
                    0,
                    0,
                )))
            }),
        )
        .expect("entry renderer");
        Box::pin(async { Ok(()) })
    });
    let extension = crate::core::extensions::load_extension_from_factory(
        factory,
        &JsString::from("/tmp"),
        Arc::new(crate::core::event_bus::EventBusController::new()),
        runtime.clone(),
        &JsString::from("/tmp/test-extension"),
    )
    .await
    .expect("extension");
    let loader = Arc::new(StaticResourceLoader {
        extensions: Some(crate::core::extensions::LoadExtensionsResult {
            extensions: vec![extension],
            errors: Vec::new(),
            runtime,
        }),
        ..Default::default()
    }) as Arc<dyn crate::core::resource_loader::ResourceLoader>;
    build_mode_with_loader(loader, None).await
}

async fn build_mode_with_custom_message_renderers() -> (
    Rc<InteractiveMode>,
    Rc<RefCell<CaptureTerminal>>,
    Arc<pi_ai::providers::faux::FauxProviderHandle>,
    tempfile::TempDir,
) {
    let runtime = crate::core::extensions::create_extension_runtime();
    let factory: crate::core::extensions::ExtensionFactory = Arc::new(|api| {
        api.register_message_renderer(
            JsString::from_utf16(vec![0xd800]),
            Arc::new(|message, _, _| {
                assert_eq!(message.custom_type.units(), &[0xd800]);
                Some(component(Text::new("surrogate-handler", 0, 0)))
            }),
        )
        .unwrap();
        api.register_message_renderer(
            "�",
            Arc::new(|message, _, _| {
                assert_eq!(message.custom_type.units(), &[0xfffd]);
                Some(component(Text::new("replacement-handler", 0, 0)))
            }),
        )
        .unwrap();
        api.register_message_renderer(
            "supervisor",
            Arc::new(|message, _, _| {
                Some(component(Text::new(
                    js_format!("Supervisor renderer: {}", message.custom_type),
                    0,
                    0,
                )))
            }),
        )
        .unwrap();
        Box::pin(async { Ok(()) })
    });
    let extension = crate::core::extensions::load_extension_from_factory(
        factory,
        &JsString::from("/tmp"),
        Arc::new(crate::core::event_bus::EventBusController::new()),
        runtime.clone(),
        &JsString::from("/tmp/raw-role-extension"),
    )
    .await
    .unwrap();
    let loader = Arc::new(StaticResourceLoader {
        extensions: Some(crate::core::extensions::LoadExtensionsResult {
            extensions: vec![extension],
            errors: vec![],
            runtime,
        }),
        ..Default::default()
    }) as Arc<dyn crate::core::resource_loader::ResourceLoader>;
    build_mode_with_loader(loader, None).await
}

async fn render_lossless_custom_type(custom_type: JsString) -> JsString {
    use crate::core::messages::{CustomMessageContent, create_custom_message};

    let (mode, _, _, _temp) = build_mode_with_custom_message_renderers().await;
    let _events = start(&mode).await;
    let message = create_custom_message(
        &custom_type,
        CustomMessageContent::Text("raw-role-content".into()),
        true,
        None,
        "2026-11-30T00:00:00.000Z",
    );
    mode.add_message_to_chat(&message, false);
    JsString::join(mode.chat_container.borrow_mut().render(80), "\n")
}

#[tokio::test(flavor = "current_thread")]
async fn lossless_surrogate_custom_type_selects_its_distinct_callback() {
    let output = tokio::task::LocalSet::new()
        .run_until(render_lossless_custom_type(JsString::from_utf16(vec![0xd800])))
        .await;
    assert!(output.contains("surrogate-handler"));
    assert!(!output.contains("replacement-handler"));
}

#[tokio::test(flavor = "current_thread")]
async fn lossless_replacement_custom_type_selects_its_distinct_callback() {
    let output = tokio::task::LocalSet::new()
        .run_until(render_lossless_custom_type("�".into()))
        .await;
    assert!(output.contains("replacement-handler"));
    assert!(!output.contains("surrogate-handler"));
}

#[tokio::test(flavor = "current_thread")]
async fn custom_message_renderers_and_default_labels_use_custom_type() {
    use crate::core::messages::{CustomMessageContent, create_custom_message};

    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _, _, _temp) = build_mode_with_custom_message_renderers().await;
            let _events = start(&mode).await;
            for (custom_type, content) in [("supervisor", "Hello"), ("unregistered", "Default message body")] {
                let message = create_custom_message(
                    &custom_type.into(),
                    CustomMessageContent::Text(content.into()),
                    true,
                    None,
                    "2026-11-30T00:00:00.000Z",
                );
                mode.add_message_to_chat(&message, false);
            }
            let chat = encode_node_utf8(&chat_text(&mode));
            assert!(chat.contains("Supervisor renderer: supervisor"), "{chat}");
            assert!(chat.contains("[unregistered]"), "{chat}");
            assert!(chat.contains("Default message body"), "{chat}");
            assert!(!chat.contains("[custom]"), "{chat}");
            mode.stop().unwrap();
        })
        .await;
}

/// QA r85: a message appended just before the transcript is rebuilt from session state (a cwd
/// recovery notice sent before the session relocates) must not be drawn again when its queued
/// event is handled after the rebuild.
#[tokio::test(flavor = "current_thread")]
async fn message_events_queued_before_a_transcript_rebuild_are_not_drawn_twice() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, terminal, _faux, _temp) = build_mode().await;
            let mut events = start(&mode).await;
            mode.session()
                .send_custom_message(
                    &"process_cwd_recovered".into(),
                    pi_agent_core::harness::messages::CustomMessageContent::Text("Recovered once.".into()),
                    true,
                    None,
                    Some(false),
                    None,
                )
                .await
                .unwrap();
            mode.render_current_session_state();
            pump(&mode, &mut events, &terminal, |_| true).await;
            let chat = encode_node_utf8(&chat_text(&mode));
            assert_eq!(chat.matches("Recovered once.").count(), 1, "{chat}");
            mode.stop().unwrap();
        })
        .await;
}

pub(super) fn custom_entry(message: &str) -> crate::core::session_manager::CustomEntry {
    crate::core::session_manager::CustomEntry {
        custom_type: JsString::from("test-entry"),
        data: Some(pi_js_compat::js_json!({"message": message})),
        id: JsString::from("entry-1"),
        parent_id: None,
        timestamp: JsString::from("2026-06-27T00:00:00.000Z"),
    }
}

#[tokio::test(flavor = "current_thread")]
async fn entry_appended_renders_registered_custom_entries() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode_with_custom_entry_renderer().await;
            let _events = start(&mode).await;
            let resources = JsString::join(mode.loaded_resources_container.borrow_mut().render(80), "\n");
            assert!(resources.contains("test-extension"), "{resources:?}");
            mode.handle_event(AgentSessionEvent::EntryAppended(
                crate::core::agent_session::EntryAppendedEvent {
                    event_type: "entry_appended",
                    entry: SessionEntry::Known(KnownSessionEntry::Custom(custom_entry("appended entry"))),
                },
            ));
            let chat = chat_text(&mode);
            assert!(chat.contains("appended entry"), "{chat:?}");
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn rendered_message_history_persistence_error_bubbles_before_later_work() {
    tokio::task::LocalSet::new().run_until(async {
            let (mode, _terminal, _faux, temp) = build_mode().await;
            let database = temp.path().join("failing-history.db");
            let editor = CustomEditor::new(
                Rc::new(InteractiveTuiHost(Rc::clone(&mode.ui))),
                crate::modes::interactive::theme::get_editor_theme(),
                KeybindingsManager::new(Default::default(), None),
                CustomEditorOptions {
                    prompt_history_control_db_path: Some(database.display().to_string().into()),
                    ..Default::default()
                },
            ).unwrap();
            let editor = Rc::new(RefCell::new(editor));
            *mode.editor.borrow_mut() = editor.clone();
            let connection = rusqlite::Connection::open(&database).unwrap();
            connection.execute_batch("CREATE TRIGGER deny_history BEFORE INSERT ON prompt_history BEGIN SELECT RAISE(ABORT, 'history-write-failed'); END;").unwrap();
            let message = AgentMessage::User(pi_ai::types::UserMessage {
                role: pi_ai::types::UserRole::Tag,
                content: pi_ai::types::UserContent::Text("persist me".into()),
                input_source: None,
                provider_native: None,
                timestamp: 1.0,
            });
            let result = crate::utils::uncaught::catch_panics(|| mode.add_message_to_chat(&message, true));
            assert!(result.is_err(), "frozen render aborts when inherited addToHistory throws");
            let error = result.unwrap_err();
            assert!(format_uncaught(error.as_ref()).contains("history-write-failed"));
            assert_eq!(editor.borrow().get_history(), vec![JsString::from("persist me")]);
            assert_eq!(connection.query_row("SELECT count(*) FROM prompt_history", [], |row| row.get::<_, i64>(0)).unwrap(), 0);
        }).await;
}

/// Slash input never steers the selected child.
#[tokio::test(flavor = "current_thread")]
async fn unknown_slash_command_is_not_steered_to_the_selected_agent() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let store = test_store();
            let id = spawn_agent(&store, "writer", Some(1), Some(&"/tmp/child.jsonl".into()), None);
            let mut child = store.get_agent(&id).unwrap();
            child.parent_id = Some("main".into());
            child.revision += 1;
            store.publish_lifecycle_coordinator_snapshot(&child).unwrap();
            let steered = Arc::new(Mutex::new(Vec::<String>::new()));
            let recorded = Arc::clone(&steered);
            let (mode, _terminal, _faux, _temp) = build_mode_with_extra_providers(
                StaticResourceLoader::new(),
                None,
                SettingsManager::in_memory(Default::default(), SettingsManagerCreateOptions::default()),
                Vec::new(),
                serde_json::Map::new(),
                false,
                TestModeSetup {
                    multi_agent_store: Some(store.clone()),
                    steer_multi_agent: Some(Arc::new(move |_, message, _| {
                        recorded.lock().unwrap().push(format!("{message:?}"));
                        Box::pin(async { Ok(()) })
                    })),
                    ..Default::default()
                },
            )
            .await;
            assert!(matches!(
                store.select_agent_view_with_status(&id),
                crate::core::multi_agent_store::AgentViewSelectionResult::Ok(_)
            ));
            mode.submit("/madeup".into()).await.unwrap();
            let input = take_test_user_input(&mode).await;
            mode.submit_main_loop_input(&input).await;
            assert!(steered.lock().unwrap().is_empty());
            assert!(
                chat_text(&mode).contains("Unknown slash command: /madeup"),
                "{:?}",
                chat_text(&mode)
            );
        })
        .await;
}

/// A rejected steer shows the coordinator error unchanged.
#[tokio::test(flavor = "current_thread")]
async fn rejected_child_steering_shows_the_coordinator_error() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let store = test_store();
            let id = spawn_agent(&store, "writer", Some(1), Some(&"/tmp/child.jsonl".into()), None);
            let mut child = store.get_agent(&id).unwrap();
            child.parent_id = Some("main".into());
            child.revision += 1;
            store.publish_lifecycle_coordinator_snapshot(&child).unwrap();
            let (mode, _terminal, _faux, _temp) = build_mode_with_extra_providers(
                StaticResourceLoader::new(),
                None,
                SettingsManager::in_memory(Default::default(), SettingsManagerCreateOptions::default()),
                Vec::new(),
                serde_json::Map::new(),
                false,
                TestModeSetup {
                    multi_agent_store: Some(store.clone()),
                    steer_multi_agent: Some(Arc::new(|agent_id, _, _| {
                        Box::pin(async move {
                            Err(JsString::from("Could not steer ") + &agent_id + ": runtime ownership unavailable")
                        })
                    })),
                    ..Default::default()
                },
            )
            .await;
            assert!(matches!(
                store.select_agent_view_with_status(&id),
                crate::core::multi_agent_store::AgentViewSelectionResult::Ok(_)
            ));
            mode.submit("check the config".into()).await.unwrap();
            let chat = chat_text(&mode);
            let expected = format!(
                "Error: Could not steer {}: runtime ownership unavailable",
                id.to_utf8_lossy()
            );
            assert!(chat.contains(&expected), "{chat:?}");
            assert!(!chat.contains("Could not steer writer"), "{chat:?}");
            assert_eq!(mode.editor().borrow().get_text().unwrap(), "check the config");
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn escape_cancellation_reports_the_returned_child_outcome() {
    tokio::task::LocalSet::new()
        .run_until(exercise_escape_cancellation_reports_the_returned_child_outcome())
        .await;
}

async fn exercise_escape_cancellation_reports_the_returned_child_outcome() {
    for (outcome, expected) in [
        (Ok(AgentLifecycle::Aborted), "Cancelled writer."),
        (Ok(AgentLifecycle::Cancelling), "Cancellation requested for writer."),
        (
            Err(JsString::from("mutation_rejected")),
            "Could not cancel writer: mutation_rejected",
        ),
    ] {
        let store = test_store();
        let id = spawn_agent(&store, "writer", Some(1), Some(&"/tmp/child.jsonl".into()), None);
        let mut child = store.get_agent(&id).unwrap();
        child.parent_id = Some("main".into());
        child.revision += 1;
        store.publish_lifecycle_coordinator_snapshot(&child).unwrap();
        let (mode, _terminal, _faux, _temp) = build_mode_with_extra_providers(
            StaticResourceLoader::new(),
            None,
            SettingsManager::in_memory(Default::default(), SettingsManagerCreateOptions::default()),
            Vec::new(),
            serde_json::Map::new(),
            false,
            TestModeSetup {
                multi_agent_store: Some(store.clone()),
                cancel_multi_agent: Some(Arc::new(move |_| {
                    let outcome = outcome.clone();
                    Box::pin(async move { Ok(outcome) })
                })),
                ..Default::default()
            },
        )
        .await;
        assert!(matches!(
            store.select_agent_view_with_status(&id),
            crate::core::multi_agent_store::AgentViewSelectionResult::Ok(_)
        ));
        assert!(mode.cancel_selected_agent_turn());
        for () in std::iter::repeat_n((), 20) {
            tokio::task::yield_now().await;
        }
        let shown = chat_text(&mode) + &status_text(&mode);
        assert!(shown.contains(expected), "{expected}: {shown:?}");
    }
}

#[tokio::test(flavor = "current_thread")]
async fn selected_agent_history_persistence_error_is_reported_and_restores_submitted_text() {
    tokio::task::LocalSet::new().run_until(async {
            let store = test_store();
            let id = spawn_agent(&store, "writer", Some(1), Some(&"/tmp/child.jsonl".into()), None);
            let mut child = store.get_agent(&id).unwrap();
            child.parent_id = Some("main".into());
            child.revision += 1;
            store.publish_lifecycle_coordinator_snapshot(&child).unwrap();
            let (mode, _terminal, _faux, temp) = build_mode_with_extra_providers(
                StaticResourceLoader::new(), None,
                SettingsManager::in_memory(Default::default(), SettingsManagerCreateOptions::default()),
                Vec::new(), serde_json::Map::new(), false,
                TestModeSetup {
                    multi_agent_store: Some(store.clone()),
                    steer_multi_agent: Some(Arc::new(|_, _, _| Box::pin(async { Ok(()) }))),
                    ..Default::default()
                },
            ).await;
            assert!(matches!(store.select_agent_view_with_status(&id), crate::core::multi_agent_store::AgentViewSelectionResult::Ok(_)));
            let database = temp.path().join("failing-steering-history.db");
            let editor = CustomEditor::new(
                Rc::new(InteractiveTuiHost(Rc::clone(&mode.ui))),
                crate::modes::interactive::theme::get_editor_theme(),
                KeybindingsManager::new(Default::default(), None),
                CustomEditorOptions {
                    prompt_history_control_db_path: Some(database.display().to_string().into()),
                    ..Default::default()
                },
            ).unwrap();
            let editor = Rc::new(RefCell::new(editor));
            *mode.editor.borrow_mut() = editor.clone();
            let connection = rusqlite::Connection::open(&database).unwrap();
            connection.execute_batch("CREATE TRIGGER deny_history BEFORE INSERT ON prompt_history BEGIN SELECT RAISE(ABORT, 'history-write-failed'); END;").unwrap();
            assert!(mode.submit_selected_agent_steering(&"persist me".into(), &" persist me ".into()).await.unwrap());
            assert_eq!(editor.borrow().get_text(), " persist me ");
            assert!(chat_text(&mode).contains("history-write-failed"));
            assert_eq!(editor.borrow().get_history(), vec![JsString::from("persist me")]);
            assert_eq!(connection.query_row("SELECT count(*) FROM prompt_history", [], |row| row.get::<_, i64>(0)).unwrap(), 0);
        }).await;
}
