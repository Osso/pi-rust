const STARTUP_CONTROL_ERROR: &str = "Error: Cannot submit control message without a control DB path";
const STARTUP_MIGRATION_WARNING: &str = "Warning: Migrated credentials to auth.json: openai";
const STARTUP_FALLBACK_WARNING: &str = "Warning: Using fixture fallback model";

fn startup_notice_options() -> InteractiveModeOptions {
    // The missing DB path makes the start of control-message processing visible
    // without submitting a model request.
    InteractiveModeOptions {
        migrated_providers: vec!["openai".into()],
        model_fallback_message: Some("Using fixture fallback model".into()),
        control_message: Some(crate::core::session_control_db::IncomingControlMessage {
            id: 1,
            content: "Startup control message".into(),
        }),
        ..Default::default()
    }
}

async fn start_mode_through_notices(
    mode: &Rc<InteractiveMode>,
    terminal: &RefCell<CaptureTerminal>,
) -> tokio::task::JoinHandle<Result<(), CallbackError>> {
    let run = tokio::task::spawn_local(Rc::clone(mode).run());
    assert!(
        wait_for_terminal_text(terminal, STARTUP_CONTROL_ERROR).await,
        "startup output: {:?}",
        terminal.borrow().output()
    );
    run
}

async fn stop_startup_notice_mode(mode: &InteractiveMode, run: tokio::task::JoinHandle<Result<(), CallbackError>>) {
    mode.shutdown_requested.set(true);
    tokio::time::timeout(Duration::from_secs(5), run)
        .await
        .expect("interactive shutdown")
        .expect("interactive task")
        .expect("interactive result");
}

#[tokio::test(flavor = "current_thread")]
async fn native_audit_startup_anthropic_subscription_warning_precedes_control_message() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let credentials = serde_json::json!({
                "anthropic": {"type":"oauth", "access":"fixture", "refresh":"fixture", "expires":0}
            });
            let (mode, terminal, _faux, _temp) = build_mode_with_extra_providers(
                StaticResourceLoader::new(),
                None,
                SettingsManager::in_memory(Default::default(), SettingsManagerCreateOptions::default()),
                vec![pi_ai::providers::anthropic::anthropic_provider()],
                credentials.as_object().unwrap().clone(),
                false,
                TestModeSetup {
                    interactive_options: startup_notice_options(),
                    ..Default::default()
                },
            )
            .await;
            let model = mode
                .session()
                .model_registry()
                .get_all()
                .into_iter()
                .find(|model| model.provider == "anthropic")
                .expect("Anthropic model");
            mode.session().agent().set_model(model);

            let run = start_mode_through_notices(&mode, &terminal).await;
            let chat = chat_text(&mode);
            stop_startup_notice_mode(&mode, run).await;
            let fallback = chat.find(STARTUP_FALLBACK_WARNING).expect("fallback warning");
            let warning = chat
                .find("Warning: Anthropic subscription auth is active.")
                .unwrap_or_else(|| panic!("missing Anthropic warning: {chat:?}"));
            let control = chat.find(STARTUP_CONTROL_ERROR).expect("control-message error");
            assert!(fallback < warning && warning < control, "{chat:?}");
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn native_audit_startup_models_file_error_precedes_keybindings_error() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let agent_dir = tempfile::tempdir().unwrap();
            let models_path = agent_dir.path().join("models.json");
            std::fs::write(&models_path, "{").unwrap();
            std::fs::write(agent_dir.path().join("keybindings.json"), "{").unwrap();
            let credentials = serde_json::json!({"faux":{"type":"api_key","key":"faux-key"}});
            let storage = AuthStorage::in_memory(credentials.as_object().unwrap().clone());
            let registry = ModelRegistry::create(storage, Some(js_path(&models_path))).unwrap();
            let (mode, terminal, _faux, _temp) = build_mode_with_extra_providers(
                StaticResourceLoader::new(),
                None,
                SettingsManager::in_memory(Default::default(), SettingsManagerCreateOptions::default()),
                Vec::new(),
                serde_json::Map::new(),
                false,
                TestModeSetup {
                    interactive_options: startup_notice_options(),
                    model_registry: Some(registry),
                    cwd: Some(agent_dir.path().display().to_string()),
                    ..Default::default()
                },
            )
            .await;

            let run = start_mode_through_notices(&mode, &terminal).await;
            let chat = chat_text(&mode);
            stop_startup_notice_mode(&mode, run).await;
            let migration = chat.find(STARTUP_MIGRATION_WARNING).expect("migration warning");
            let models_error = chat
                .find("Error: models.json error: Failed to parse models.json:")
                .unwrap_or_else(|| panic!("missing models.json error: {chat:?}"));
            assert!(chat.contains(js_format!("File: {}", js_path(&models_path))), "{chat:?}");
            let keybindings_error = chat.find("Error: keybindings.json error:").expect("keybindings error");
            assert!(migration < models_error && models_error < keybindings_error, "{chat:?}");
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn native_audit_keybindings_file_errors_show_on_startup_and_reload() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let agent_dir = tempfile::tempdir().unwrap();
            let keybindings_path = agent_dir.path().join("keybindings.json");
            std::fs::write(&keybindings_path, r#"{ "app.model.select": "ctrl+y", }"#).unwrap();
            let setup = TestModeSetup {
                interactive_options: startup_notice_options(),
                cwd: Some(agent_dir.path().display().to_string()),
                ..Default::default()
            };
            let (mode, terminal, _, _mode_temp) = build_mode_with_extra_providers(
                StaticResourceLoader::new(),
                None,
                SettingsManager::in_memory(Default::default(), SettingsManagerCreateOptions::default()),
                Vec::new(),
                serde_json::Map::new(),
                false,
                setup,
            )
            .await;
            assert!(mode.keybindings.get_error().is_some());
            assert!(
                !mode
                    .keybindings
                    .get_keys("app.model.select")
                    .contains(&JsString::from("ctrl+y"))
            );
            let render_chat = || {
                let messages: Vec<_> = mode
                    .chat_container
                    .borrow_mut()
                    .render(120)
                    .into_iter()
                    .map(|line| pi_tui::utils::strip_terminal_sequences(&line).trim())
                    .filter(|line| !line.is_empty())
                    .collect();
                JsString::join(messages, " ")
            };

            let user: AgentMessage = pi_js_compat::js_json::from_value(
                &pi_js_compat::js_json!({"role":"user","content":"Restored startup history","timestamp":1}),
            )
            .unwrap();
            let assistant = faux_assistant_message("Restored answer", Default::default()).into();
            let messages = vec![user, assistant];
            for message in &messages {
                mode.session()
                    .session_manager()
                    .append_message(message.clone())
                    .unwrap();
            }
            mode.session().agent().set_messages(messages);

            let run = start_mode_through_notices(&mode, &terminal).await;
            let startup = render_chat();
            assert!(startup.contains("keybindings.json error:"), "{startup:?}");
            assert!(startup.contains("using default keybindings"), "{startup:?}");

            mode.chat_container.borrow_mut().clear();
            mode.handle_reload_command().await;
            let reload_error = render_chat();
            assert!(reload_error.contains("keybindings.json error:"), "{reload_error:?}");
            assert!(reload_error.contains("using default keybindings"), "{reload_error:?}");
            assert!(
                !mode
                    .keybindings
                    .get_keys("app.model.select")
                    .contains(&JsString::from("ctrl+y"))
            );

            std::fs::write(&keybindings_path, r#"{ "app.model.select": "ctrl+y" }"#).unwrap();
            mode.chat_container.borrow_mut().clear();
            mode.handle_reload_command().await;
            assert_eq!(mode.keybindings.get_error(), None);
            assert_eq!(mode.keybindings.get_keys("app.model.select"), vec!["ctrl+y"]);
            let recovered = render_chat();
            assert!(!recovered.contains("keybindings.json error:"), "{recovered:?}");
            stop_startup_notice_mode(&mode, run).await;

            let history = startup.find("Restored startup history").expect("restored history");
            let migration = startup.find(STARTUP_MIGRATION_WARNING).expect("migration warning");
            let keybindings_error = startup
                .find("Error: keybindings.json error:")
                .expect("keybindings error");
            let fallback = startup.find(STARTUP_FALLBACK_WARNING).expect("fallback warning");
            assert!(
                history < migration && migration < keybindings_error && keybindings_error < fallback,
                "{startup:?}"
            );
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn native_audit_manual_compaction_has_single_event_display_authority() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _, _, _temp) = build_mode().await;
            let mut model = mode.session().model();
            model.provider = "unconfigured-audit".to_owned();
            mode.session().agent().set_model(model);
            let loader = mode.create_working_loader(mode.get_working_loader_indicator(WorkingLoaderView::Main));
            *mode.loading_animation.borrow_mut() = Some(Rc::clone(&loader));
            mode.status_container.borrow_mut().add_child(loader);
            mode.handle_compact_command(None).await;
            assert!(mode.chat_container.borrow_mut().render(120).is_empty());
            assert!(mode.status_container.borrow_mut().render(120).is_empty());
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn native_audit_global_interrupt_cancels_review_without_editor_callback() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, terminal, _, _temp) = build_mode().await;
            mode.init().await.unwrap();
            mode.default_editor.borrow_mut().on_escape = None;
            let cancelled = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let seen = Arc::clone(&cancelled);
            let _registration = mode
                .session()
                .register_supervisor_review_cancellation(Arc::new(move || {
                    seen.store(true, std::sync::atomic::Ordering::SeqCst);
                }));
            terminal.borrow_mut().send_input("\u{1b}");
            mode.ui.process_events();
            assert!(cancelled.load(std::sync::atomic::Ordering::SeqCst));
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn native_audit_escape_preserves_plain_input_and_cancels_edits() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _, _, _temp) = build_mode().await;
            mode.editor().borrow_mut().set_text(&"Unsent question".into()).unwrap();
            mode.handle_editor_escape().unwrap();
            assert_eq!(mode.editor().borrow().get_text().unwrap(), "Unsent question");
            mode.editor().borrow_mut().set_text(&"!echo pending".into()).unwrap();
            mode.is_bash_mode.set(true);
            mode.handle_editor_escape().unwrap();
            assert!(mode.editor().borrow().get_text().unwrap().is_empty());
            assert!(!mode.is_bash_mode.get());
            *mode.pending_compaction_summary_edit_id.borrow_mut() = Some("entry-edit".into());
            mode.editor().borrow_mut().set_text(&"Revised summary".into()).unwrap();
            mode.handle_editor_escape().unwrap();
            assert!(mode.editor().borrow().get_text().unwrap().is_empty());
            let chat = JsString::join(mode.chat_container.borrow_mut().render(100), "\n");
            assert!(chat.contains("Compaction summary edit cancelled"));
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn native_audit_bash_input_refreshes_editor_border() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _, _, _temp) = build_mode().await;
            mode.bind_callbacks();
            let border = || {
                mode.default_editor
                    .borrow_mut()
                    .render(80)
                    .into_iter()
                    .find(|line| line.contains("─"))
                    .unwrap()
            };
            let ordinary = border();
            mode.editor().borrow_mut().set_text(&"!echo pending".into()).unwrap();
            mode.drain_actions().await;
            assert_ne!(border(), ordinary);
            mode.editor().borrow_mut().set_text(&"Ordinary input".into()).unwrap();
            mode.drain_actions().await;
            assert_eq!(border(), ordinary);
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn native_audit_interrupt_submits_combined_queued_input() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _, faux, _temp) = build_mode().await;
            faux.set_responses(vec![completed_fixture_response("finished")]);
            mode.session().follow_up("Queued follow-up", Some(&[])).await.unwrap();
            mode.compaction_queued_messages
                .borrow_mut()
                .push(CompactionQueuedMessage {
                    text: "Queued steering".into(),
                    mode: "steer",
                });
            mode.editor().borrow_mut().set_text(&"Current question".into()).unwrap();
            mode.cancel_streaming_and_submit_queued_messages().await.unwrap();
            assert!(mode.editor().borrow().get_text().unwrap().is_empty());
            let users = mode
                .session()
                .agent()
                .state()
                .messages
                .iter()
                .filter(|message| matches!(message, AgentMessage::User(_)))
                .map(InteractiveMode::get_user_message_text)
                .collect::<Vec<_>>();
            assert_eq!(
                users,
                vec![JsString::from(
                    "Queued follow-up\n\nQueued steering\n\nCurrent question"
                )]
            );
            assert!(mode.get_all_queued_messages(false).0.is_empty());
            assert!(mode.get_all_queued_messages(false).1.is_empty());
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn native_audit_compaction_flush_delivers_after_a_rejected_command() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _, faux, _temp) = build_mode().await;
            faux.set_responses(vec![completed_fixture_response("follow-up answered")]);
            mode.compaction_queued_messages.borrow_mut().extend([
                CompactionQueuedMessage {
                    text: "/does-not-exist hello".into(),
                    mode: "steer",
                },
                CompactionQueuedMessage {
                    text: "Review the change".into(),
                    mode: "followUp",
                },
            ]);

            mode.flush_compaction_queue(false).await;
            mode.session().agent().wait_for_idle().await;

            let chat = JsString::join(mode.chat_container.borrow_mut().render(120), "\n");
            assert!(chat.contains("Unknown slash command: /does-not-exist"), "{chat:?}");
            assert!(
                mode.session()
                    .agent()
                    .state()
                    .messages
                    .iter()
                    .filter(|message| matches!(message, AgentMessage::User(_)))
                    .map(InteractiveMode::get_user_message_text)
                    .any(|text| text == "Review the change"),
                "the valid queued prompt must be submitted after the rejected command"
            );
            assert!(mode.compaction_queued_messages.borrow().is_empty());
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn compaction_queue_delivery_preserves_absent_images_in_input_hooks() {
    use crate::core::extensions::types::{InputEvent, InputEventResult};
    use crate::core::extensions::{
        ExtensionFactory, LoadExtensionsResult, create_extension_runtime, load_extension_from_factory,
    };

    let inputs = Arc::new(Mutex::new(Vec::new()));
    let captured = Arc::clone(&inputs);
    let factory: ExtensionFactory = Arc::new(move |api| {
        let captured = Arc::clone(&captured);
        let registered = api.on_input(move |event: InputEvent, _| {
            captured.lock().unwrap().push((event.text, event.images.is_none()));
            Box::pin(async { Ok(Some(InputEventResult::Handled)) })
                as BoxFuture<'static, Result<Option<InputEventResult>, HandlerError>>
        });
        Box::pin(async move { registered.map_err(HandlerError::new) })
    });
    let runtime = create_extension_runtime();
    let extension = load_extension_from_factory(
        factory,
        &"/tmp".into(),
        Arc::new(crate::core::event_bus::EventBusController::new()),
        runtime.clone(),
        &"<compaction-input>".into(),
    )
    .await
    .unwrap();
    let loader = Arc::new(StaticResourceLoader {
        extensions: Some(LoadExtensionsResult {
            extensions: vec![extension],
            errors: Vec::new(),
            runtime,
        }),
        ..Default::default()
    });
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _, _, _temp) = build_mode_with_loader(loader, None).await;
            let _events = start_ui(&mode).await;
            mode.queue_compaction_message(&"Review the diff".into(), "steer")
                .unwrap();
            mode.queue_compaction_message(&"Update the summary".into(), "followUp")
                .unwrap();
            mode.flush_compaction_queue(true).await;

            assert_eq!(
                *inputs.lock().unwrap(),
                vec![("Review the diff".into(), true), ("Update the summary".into(), true)],
                "both text-only compaction deliveries must omit images"
            );
            assert_eq!(mode.session().pending_message_count(), 0);
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn native_audit_compaction_flush_reports_prompt_rejected_before_acceptance() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _, _, _temp) = build_mode().await;
            let mut model = mode.session().model();
            model.provider = "unconfigured-audit".to_owned();
            mode.session().agent().set_model(model);
            mode.compaction_queued_messages
                .borrow_mut()
                .push(CompactionQueuedMessage {
                    text: "Queued unauthenticated prompt".into(),
                    mode: "followUp",
                });
            mode.flush_compaction_queue(false).await;
            let pending = JsString::join(mode.pending_messages_container.borrow_mut().render(120), "\n");
            let chat = JsString::join(mode.chat_container.borrow_mut().render(120), "\n");
            assert!(!pending.contains("Queued unauthenticated prompt"), "{pending:?}");
            assert!(mode.compaction_queued_messages.borrow().is_empty());
            assert!(
                chat.contains("Failed to send queued message: No API key found for unconfigured-audit"),
                "{chat:?}"
            );
        })
        .await;
}
