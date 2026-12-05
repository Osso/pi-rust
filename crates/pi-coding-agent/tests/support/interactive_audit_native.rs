#[tokio::test(flavor = "current_thread")]
async fn native_audit_live_empty_assistant_error_completes_pending_tool_with_error() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _, _, _temp) = build_mode().await;
            mode.ensure_tool_component("read", "audit-pending", pi_js_compat::js_json!({"path":"fixture.txt"}));
            let view = mode
                .pending_tools
                .borrow()
                .get(&JsString::from("audit-pending"))
                .unwrap()
                .clone();
            let mut message = faux_assistant_message("", Default::default());
            message.stop_reason = pi_ai::types::StopReason::Error;
            message.error_message = Some(JsString::default());
            mode.handle_event(AgentSessionEvent::Agent(AgentEvent::MessageStart {
                message: message.clone().into(),
            }))
            .await;
            mode.handle_event(AgentSessionEvent::Agent(AgentEvent::MessageEnd {
                message: message.into(),
            }))
            .await;
            let output = JsString::join(view.borrow_mut().render(100), "\n");
            assert!(output.contains("Error"), "{output:?}");
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn native_audit_summary_edit_precedes_selected_child_steering() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let store = test_store();
            let child = spawn_agent(&store, "Child", Some(1), None, None);
            let (mode, _, _, _temp) = build_mode_with_store(Arc::clone(&store)).await;
            let user: AgentMessage = pi_js_compat::js_json::from_value(
                &pi_js_compat::js_json!({"role":"user","content":"Original context","timestamp":1000}),
            )
            .unwrap();
            let first = mode.session().session_manager().append_message(user).unwrap();
            let id = mode
                .session()
                .session_manager()
                .append_compaction(&"Old summary".into(), &first, 100.0, Default::default())
                .unwrap();
            *mode.pending_compaction_summary_edit_id.borrow_mut() = Some(id.clone());
            store.select_agent_view(&child);
            mode.submit("Rewritten summary".into()).await.unwrap();
            let entry = mode.session().session_manager().get_entry(&id).unwrap().clone();
            let Some(KnownSessionEntry::Compaction(compaction)) = entry.known().as_deref().cloned() else {
                panic!("expected compaction");
            };
            assert_eq!(compaction.summary, "Rewritten summary");
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn native_audit_prepared_user_transit_and_duplicate_guard_visibility() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _, _, _temp) = build_mode().await;
            let user: AgentMessage = pi_js_compat::js_json::from_value(
                &pi_js_compat::js_json!({"role":"user","content":"Prepared question","timestamp":1000}),
            )
            .unwrap();
            mode.render_prepared_user_message(&user);
            let pending = JsString::join(mode.chat_container.borrow_mut().render(100), "\n");
            assert!(pending.contains("⧗ sending…"), "{pending:?}");
            mode.handle_event(AgentSessionEvent::Agent(AgentEvent::MessageStart { message: user }))
                .await;
            let started = JsString::join(mode.chat_container.borrow_mut().render(100), "\n");
            assert!(!started.contains("⧗ sending…"));
            let guard: AgentMessage = pi_js_compat::js_json::from_value(
                &pi_js_compat::js_json!({"role":"user","content":"Internal turn guard","timestamp":2000}),
            )
            .unwrap();
            mode.handle_event(AgentSessionEvent::Message(
                crate::core::agent_session::AgentMessageEvent {
                    event: AgentEvent::MessageStart { message: guard },
                    runtime_message_marker: Some(
                        crate::core::runtime_message_markers::RuntimeMessageMarker::DuplicateTurnGuard,
                    ),
                },
            ))
            .await;
            assert_eq!(
                JsString::join(mode.chat_container.borrow_mut().render(100), "\n"),
                started
            );
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn native_audit_main_input_uses_trimmed_submission() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _, faux, _temp) = build_mode().await;
            faux.set_responses(vec![completed_fixture_response("done")]);
            mode.submit("  Main prompt  ".into()).await.unwrap();
            let input = take_test_user_input(&mode).await;
            mode.submit_main_loop_input(&input).await;
            let users = mode
                .session()
                .agent()
                .state()
                .messages
                .iter()
                .filter(|message| matches!(message, AgentMessage::User(_)))
                .map(InteractiveMode::get_user_message_text)
                .collect::<Vec<_>>();
            assert_eq!(users, vec![JsString::from("Main prompt")]);
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn native_audit_tree_filter_survives_summary_prompt_cancel() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _, _, _temp) = build_mode().await;
            mode.settings_mut(|settings| settings.set_tree_filter_mode(TreeFilterMode::Default));
            let target: AgentMessage = pi_js_compat::js_json::from_value(
                &pi_js_compat::js_json!({"role":"user","content":"Earlier entry","timestamp":1000}),
            )
            .unwrap();
            let target_id = mode.session().session_manager().append_message(target).unwrap();
            let leaf: AgentMessage = pi_js_compat::js_json::from_value(
                &pi_js_compat::js_json!({"role":"user","content":"Current entry","timestamp":2000}),
            )
            .unwrap();
            mode.session().session_manager().append_message(leaf).unwrap();

            mode.show_tree_selector(None, None);
            let tree = mode.editor_container.borrow().children()[0].clone();
            tree.borrow_mut().handle_input(&JsString::from("\u{15}"));
            tree.borrow_mut().handle_input(&JsString::from("\u{1b}[A"));
            tree.borrow_mut().handle_input(&JsString::from("\r"));
            tokio::task::yield_now().await;
            mode.handle_ui_requests().await;

            assert_eq!(mode.extension_editor_dialogs.borrow().len(), 1);
            let summary_prompt = mode.extension_editor_dialogs.borrow()[0].component.clone();
            summary_prompt.borrow_mut().handle_input(&JsString::from("\u{1b}"));
            tokio::task::yield_now().await;

            let reopened_tree = mode.editor_container.borrow().children()[0].clone();
            let rendered = JsString::join(reopened_tree.borrow_mut().render(100), "\n");
            assert!(rendered.contains("[user]"), "{rendered:?}; target={target_id:?}");
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn native_audit_startup_prompt_steers_into_a_running_turn() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _, faux, _temp) = build_mode().await;
            let entered = Arc::new(tokio::sync::Notify::new());
            let release = Arc::new(tokio::sync::Notify::new());
            let response_entered = Arc::clone(&entered);
            let response_release = Arc::clone(&release);
            faux.set_responses(vec![
                pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(move |_, _, _, _| {
                    let entered = Arc::clone(&response_entered);
                    let release = Arc::clone(&response_release);
                    Box::pin(async move {
                        entered.notify_one();
                        release.notified().await;
                        Ok(faux_assistant_message("Resumed response", Default::default()))
                    })
                })),
                faux_assistant_message("Startup follow-up", Default::default()).into(),
            ]);

            let session = mode.session();
            let in_flight =
                tokio::task::spawn_local(
                    async move { session.prompt("Resumed prompt", PromptOptions::default()).await },
                );
            entered.notified().await;
            mode.prompt_startup_message(&JsString::from("Startup prompt"), None)
                .await
                .unwrap();
            assert_eq!(mode.session().get_steering_messages(), vec!["Startup prompt"]);

            release.notify_one();
            in_flight.await.expect("resumed prompt task").unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn native_audit_session_rebind_refreshes_output_padding() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _, _, _temp) = build_mode().await;
            mode.update_output_padding(1);
            let message: AgentMessage = pi_js_compat::js_json::from_value(
                &pi_js_compat::js_json!({"role":"user","content":"Padding after rebind","timestamp":0}),
            )
            .unwrap();
            mode.session().session_manager().append_message(message).unwrap();
            mode.settings_mut(|settings| settings.set_output_pad(0));

            mode.rebind_current_session(true).await.unwrap();

            let line = mode
                .chat_container
                .borrow_mut()
                .render(80)
                .into_iter()
                .find(|line| line.contains("Padding after rebind"))
                .map(pi_tui::utils::strip_terminal_sequences)
                .unwrap();
            assert!(line.starts_with("Padding after rebind"), "{line:?}");
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn native_audit_mode_applies_output_padding_to_messages_and_errors() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _, _, _temp) = build_mode().await;
            let message: AgentMessage = pi_js_compat::js_json::from_value(
                &pi_js_compat::js_json!({"role":"user","content":"Padding contract","timestamp":0}),
            )
            .unwrap();
            mode.session().session_manager().append_message(message).unwrap();
            mode.update_output_padding(0);
            mode.show_error("boom");
            let lines = mode.chat_container.borrow_mut().render(60);
            let message = lines
                .iter()
                .find(|line| line.contains("Padding contract"))
                .map(pi_tui::utils::strip_terminal_sequences)
                .unwrap();
            let error = lines
                .iter()
                .find(|line| line.contains("Error: boom"))
                .map(pi_tui::utils::strip_terminal_sequences)
                .unwrap();

            assert!(message.starts_with("Padding contract"), "{message:?}");
            assert!(error.starts_with("Error: boom"), "{error:?}");
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn native_audit_submit_during_compaction_updates_editor_and_pending_preview() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let entered = Arc::new(tokio::sync::Notify::new());
            let release = Arc::new(tokio::sync::Notify::new());
            let runtime = crate::core::extensions::create_extension_runtime();
            let factory: crate::core::extensions::ExtensionFactory = Arc::new({
                let entered = Arc::clone(&entered);
                let release = Arc::clone(&release);
                move |api| {
                    let entered = Arc::clone(&entered);
                    let release = Arc::clone(&release);
                    api.on_session_compaction_source(
                        move |_: crate::core::extensions::SessionCompactionSourceEvent,
                              _: crate::core::extensions::ExtensionContext|
                              -> crate::core::extensions::BoxFuture<
                            'static,
                            Result<Option<crate::core::extensions::SessionCompactionSourceResult>, HandlerError>,
                        > {
                            let entered = Arc::clone(&entered);
                            let release = Arc::clone(&release);
                            Box::pin(async move {
                                entered.notify_one();
                                release.notified().await;
                                Ok(None)
                            })
                        },
                    )
                    .unwrap();
                    Box::pin(async { Ok(()) })
                }
            });
            let extension = crate::core::extensions::load_extension_from_factory(
                factory,
                &"/tmp".into(),
                Arc::new(crate::core::event_bus::EventBusController::new()),
                runtime.clone(),
                &"/tmp/audit-compaction".into(),
            )
            .await
            .unwrap();
            let loader = Arc::new(StaticResourceLoader {
                extensions: Some(crate::core::extensions::LoadExtensionsResult {
                    extensions: vec![extension],
                    errors: Vec::new(),
                    runtime,
                }),
                ..Default::default()
            });
            let (mode, _, _, _temp) = build_mode_with_loader(loader, None).await;
            let compact = tokio::task::spawn_local({
                let session = mode.session();
                async move { session.compact(None).await }
            });
            entered.notified().await;
            mode.editor()
                .borrow_mut()
                .set_text(&"Queued while compacting".into())
                .unwrap();
            mode.submit("Queued while compacting".into()).await.unwrap();
            let text = mode.editor().borrow().get_text().unwrap();
            let pending = JsString::join(mode.pending_messages_container.borrow_mut().render(100), "\n");
            release.notify_one();
            let _result = compact.await.unwrap();
            assert!(text.is_empty());
            assert!(pending.contains("Steering: Queued while compacting"), "{pending:?}");
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn native_audit_bash_renders_output_and_honors_interception() {
    tokio::task::LocalSet::new().run_until(async {
        use crate::core::extensions::types::{UserBashEvent,UserBashEventResult};
        let runtime=crate::core::extensions::create_extension_runtime();
        let factory:crate::core::extensions::ExtensionFactory=Arc::new(|api| {
            api.on_user_bash(|event:UserBashEvent,context:crate::core::extensions::ExtensionContext| -> crate::core::extensions::BoxFuture<'static,Result<Option<UserBashEventResult>,HandlerError>> {
                Box::pin(async move {
                    let manager = context.session_manager()?;
                    let cwd = tokio::task::spawn_blocking(move || manager.get_cwd()).await.map_err(|error|HandlerError::from(error.to_string()))?;
                    assert_eq!(cwd,event.cwd);
                    Ok((event.command == "intercept-audit").then(||UserBashEventResult {result:Some(pi_js_compat::js_json!({"output":"Intercepted output","exitCode":0,"cancelled":false,"truncated":false})),operations:None}))
                })
            }).unwrap();
            Box::pin(async {Ok(())})
        });
        let extension=crate::core::extensions::load_extension_from_factory(factory,&"/tmp".into(),Arc::new(crate::core::event_bus::EventBusController::new()),runtime.clone(),&"/tmp/audit-bash-extension".into()).await.unwrap();
        let loader=Arc::new(StaticResourceLoader {extensions:Some(crate::core::extensions::LoadExtensionsResult {extensions:vec![extension],errors:Vec::new(),runtime}),..Default::default()});
        let (mode,_,_,_temp)=build_mode_with_loader(loader,None).await;
        mode.init().await.unwrap();
        tokio::time::timeout(Duration::from_secs(2),mode.handle_bash_command("printf native-audit-output".into(),false)).await.expect("bash interception can read the current session");
        let chat=JsString::join(mode.chat_container.borrow_mut().render(120),"\n");
        assert!(chat.split('\n').any(|line|pi_tui::utils::strip_terminal_sequences(&line).trim() == "native-audit-output"),"{chat:?}");
        mode.handle_bash_command("intercept-audit".into(),false).await;
        let chat=JsString::join(mode.chat_container.borrow_mut().render(120),"\n");
        assert!(chat.contains("Intercepted output"),"{chat:?}");
        assert!(mode.pending_messages_container.borrow().children().is_empty());
        mode.stop().unwrap();
    }).await;
}

#[tokio::test(flavor = "current_thread")]
async fn native_audit_user_bash_failures_are_reported_without_local_fallback() {
    tokio::task::LocalSet::new().run_until(async {
        let runtime = crate::core::extensions::create_extension_runtime();
        let temp = tempfile::tempdir().unwrap();
        let handler_error_file = temp.path().join("handler-error-fallback");
        let invalid_result_file = temp.path().join("invalid-result-fallback");
        let empty_result_file = temp.path().join("empty-result-fallback");
        let missing_exit_code_file = temp.path().join("missing-exit-code-fallback");
        let handler_error_command =
            JsString::from(format!("printf fallback > '{}'", handler_error_file.display()));
        let invalid_result_command =
            JsString::from(format!("printf fallback > '{}'", invalid_result_file.display()));
        let empty_result_command =
            JsString::from(format!("printf fallback > '{}'", empty_result_file.display()));
        let missing_exit_code_command =
            JsString::from(format!("printf fallback > '{}'", missing_exit_code_file.display()));

        let factory = bash_rejection_fixture(&handler_error_command, &invalid_result_command, &empty_result_command, &missing_exit_code_command);
        let extension = crate::core::extensions::load_extension_from_factory(
            factory,
            &"/tmp".into(),
            Arc::new(crate::core::event_bus::EventBusController::new()),
            runtime.clone(),
            &"<audit:user-bash-errors>".into(),
        )
        .await
        .unwrap();
        let loader = Arc::new(StaticResourceLoader {
            extensions: Some(crate::core::extensions::LoadExtensionsResult {
                extensions: vec![extension],
                errors: Vec::new(),
                runtime,
            }),
            ..Default::default()
        });
        let (mode, _, _, _mode_temp) = build_mode_with_loader(loader, None).await;
        mode.init().await.unwrap();

        let errors = Arc::new(std::sync::Mutex::new(Vec::<(JsString, JsString)>::new()));
        let error_sink = Arc::clone(&errors);
        let _error_subscription = mode.session().extension_runner().on_error(Arc::new(move |error| {
            error_sink
                .lock()
                .unwrap()
                .push((error.event.clone(), error.error.clone()));
        }));

        mode.handle_bash_command(handler_error_command.clone(), false).await;
        mode.handle_bash_command(invalid_result_command.clone(), false).await;
        mode.handle_bash_command(empty_result_command.clone(), false).await;
        mode.handle_bash_command(missing_exit_code_command.clone(), false).await;

        assert!(!handler_error_file.exists());
        assert!(!invalid_result_file.exists());
        assert!(!empty_result_file.exists());
        assert!(!missing_exit_code_file.exists());
        assert_eq!(
            *errors.lock().unwrap(),
            vec![
                ("user_bash".into(), "routing failed".into()),
                (
                    "user_bash".into(),
                    "Invalid user_bash handler result: return undefined for local execution or exactly one valid { operations } or { result } object".into(),
                ),
                (
                    "user_bash".into(),
                    "Invalid user_bash handler result: return undefined for local execution or exactly one valid { operations } or { result } object".into(),
                ),
            ],
        );
        let chat = JsString::join(mode.chat_container.borrow_mut().render(120), "\n");
        assert!(chat.contains("handled without exit code"), "{chat:?}");
        mode.stop().unwrap();
    })
    .await;
}

fn bash_rejection_fixture(
    handler_error_command: &JsString,
    invalid_result_command: &JsString,
    empty_result_command: &JsString,
    missing_exit_code_command: &JsString,
) -> crate::core::extensions::ExtensionFactory {
    use crate::core::extensions::types::{UserBashEvent, UserBashEventResult};
    let handler_error_for_factory = handler_error_command.clone();
    let invalid_result_for_factory = invalid_result_command.clone();
    let empty_result_for_factory = empty_result_command.clone();
    let missing_exit_code_for_factory = missing_exit_code_command.clone();
    let factory: crate::core::extensions::ExtensionFactory = Arc::new(move |api| {
        let handler_error_command = handler_error_for_factory.clone();
        let invalid_result_command = invalid_result_for_factory.clone();
        let empty_result_command = empty_result_for_factory.clone();
        let missing_exit_code_command = missing_exit_code_for_factory.clone();
        api
            .on_user_bash(
                move |event: UserBashEvent,
                      _context: crate::core::extensions::ExtensionContext|
                      -> crate::core::extensions::BoxFuture<
                    'static,
                    Result<Option<UserBashEventResult>, HandlerError>,
                > {
                    let handler_error_command = handler_error_command.clone();
                    let invalid_result_command = invalid_result_command.clone();
                    let empty_result_command = empty_result_command.clone();
                    let missing_exit_code_command = missing_exit_code_command.clone();
                    Box::pin(async move {
                        if event.command == handler_error_command {
                            return Err(HandlerError::new("routing failed"));
                        }
                        if event.command == invalid_result_command {
                            return Ok(Some(UserBashEventResult {
                                operations: None,
                                result: Some(pi_js_compat::js_json!({
                                    "output": "invalid result",
                                    "exitCode": null,
                                    "cancelled": false,
                                    "truncated": false,
                                })),
                            }));
                        }
                        if event.command == empty_result_command {
                            return Ok(Some(UserBashEventResult::default()));
                        }
                        if event.command == missing_exit_code_command {
                            return Ok(Some(UserBashEventResult {
                                operations: None,
                                result: Some(pi_js_compat::js_json!({
                                    "output": "handled without exit code",
                                    "cancelled": false,
                                    "truncated": false,
                                    "fullOutputPath": "/tmp/user-bash-result.log",
                                })),
                            }));
                        }
                        Ok(None)
                    })
                },
            )
            .unwrap();
        Box::pin(async { Ok(()) })
    });
    factory
}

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
            mode.queue_compaction_message("Review the diff".into(), "steer")
                .unwrap();
            mode.queue_compaction_message("Update the summary".into(), "followUp")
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
