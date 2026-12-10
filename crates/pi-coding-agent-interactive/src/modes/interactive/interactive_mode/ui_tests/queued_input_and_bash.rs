use super::*;

#[tokio::test(flavor = "current_thread")]
async fn prepared_user_message_renders_at_submit_and_is_reused() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            let message = AgentMessage::User(pi_ai::types::UserMessage {
                role: pi_ai::types::UserRole::Tag,
                content: pi_ai::types::UserContent::Text("prepared-bubble-marker".into()),
                input_source: None,
                provider_native: None,
                timestamp: 1.0,
            });

            prepared_user_message_callback()(&message);

            let prepared: Vec<ComponentRef> = {
                let entries = mode.provisional_user_messages.borrow();
                assert_eq!(entries.len(), 1, "submit renders one provisional bubble");
                entries[0].1.clone()
            };
            let chat = mode.chat_container.borrow().children().to_vec();
            assert!(
                prepared
                    .iter()
                    .all(|component| chat.iter().any(|child| Rc::ptr_eq(child, component)))
            );

            assert!(mode.consume_prepared_user_message(&message));
            assert!(mode.provisional_user_messages.borrow().is_empty());
            assert!(!mode.consume_prepared_user_message(&message));
            let chat = mode.chat_container.borrow().children().to_vec();
            assert!(
                prepared
                    .iter()
                    .all(|component| chat.iter().any(|child| Rc::ptr_eq(child, component))),
                "message_start reuses the submit-time components"
            );
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn interrupt_keeps_queued_images_until_session_repackages_input() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            let entered = Arc::new(tokio::sync::Notify::new());
            let captured = Arc::new(Mutex::new(Vec::new()));
            let first_entered = Arc::clone(&entered);
            let second_captured = Arc::clone(&captured);
            faux.set_responses(vec![
                pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(move |_, options, _, _| {
                    let entered = Arc::clone(&first_entered);
                    Box::pin(async move {
                        let signal = options
                            .expect("initial request options")
                            .stream
                            .request
                            .signal
                            .expect("initial request abort signal");
                        entered.notify_one();
                        signal.wait().await;
                        Ok(faux_assistant_message(
                            "aborted response",
                            pi_ai::providers::faux::FauxAssistantMessageOptions {
                                stop_reason: Some(pi_ai::types::StopReason::Aborted),
                                ..Default::default()
                            },
                        ))
                    })
                })),
                pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(move |context, _, _, _| {
                    let captured = Arc::clone(&second_captured);
                    Box::pin(async move {
                        let user_content = context
                            .messages
                            .iter()
                            .rev()
                            .find_map(|message| match message {
                                pi_ai::types::Message::User(user) => Some(user.content.clone()),
                                _ => None,
                            })
                            .expect("replacement user message");
                        captured.lock().unwrap().push(user_content);
                        Ok(faux_assistant_message("replacement response", Default::default()))
                    })
                })),
            ]);

            let session = mode.session();
            let initial =
                tokio::task::spawn_local(
                    async move { session.prompt("initial request", PromptOptions::default()).await },
                );
            tokio::time::timeout(Duration::from_secs(5), entered.notified())
                .await
                .expect("initial provider request starts");
            let image = pi_ai::types::ImageContent::new("AQID", "image/png");
            mode.session()
                .follow_up("", Some(std::slice::from_ref(&image)))
                .await
                .unwrap();

            mode.cancel_streaming_and_submit_queued_messages().await.unwrap();
            initial.await.unwrap().unwrap();

            assert_eq!(
                *captured.lock().unwrap(),
                vec![pi_ai::types::UserContent::Blocks(vec![
                    pi_ai::types::TextOrImageContent::Text(pi_ai::types::TextContent::new("")),
                    pi_ai::types::TextOrImageContent::Image(image),
                ])]
            );
            assert_eq!(mode.session().pending_message_count(), 0);
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn failed_user_bash_extension_is_reported_without_local_execution() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let extension_runtime = crate::core::extensions::create_extension_runtime();
            let factory: crate::core::extensions::ExtensionFactory = Arc::new(|api| {
                api.on_user_bash(
                    |_: crate::core::extensions::types::UserBashEvent,
                     _: crate::core::extensions::types::ExtensionContext| {
                        Box::pin(async {
                            Err(HandlerError::with_stack(
                                "fixture routing failure",
                                "Error: fixture routing failure\n    at user_bash\n    at extension",
                            ))
                        })
                            as BoxFuture<
                                'static,
                                Result<Option<crate::core::extensions::types::UserBashEventResult>, HandlerError>,
                            >
                    },
                )
                .unwrap();
                Box::pin(async { Ok(()) })
            });
            let extension_path: JsString = "/tmp/failing-user-bash".into();
            let extension = crate::core::extensions::load_extension_from_factory(
                factory,
                &"/tmp".into(),
                Arc::new(crate::core::event_bus::EventBusController::new()),
                extension_runtime.clone(),
                &extension_path,
            )
            .await
            .unwrap();
            let loader = Arc::new(StaticResourceLoader {
                extensions: Some(crate::core::extensions::LoadExtensionsResult {
                    extensions: vec![extension],
                    errors: Vec::new(),
                    runtime: extension_runtime,
                }),
                ..Default::default()
            });
            let (mode, _terminal, _faux, temp) = build_mode_with_loader(loader, None).await;
            let _events = start(&mode).await;
            mode.bind_extensions().await.unwrap();
            let marker = temp.path().join("user-bash-must-not-run");
            mode.handle_bash_command(format!("touch {}", marker.display()).into(), false)
                .await;
            mode.handle_ui_requests().await;

            let displayed = chat_text(&mode);
            assert!(displayed.contains("Extension \"/tmp/failing-user-bash\" error: fixture routing failure"));
            assert!(displayed.contains("  at user_bash"));
            assert!(displayed.contains("  at extension"));
            assert!(
                !displayed.contains("Error: fixture routing failure"),
                "stack first line is already shown"
            );
            assert!(!marker.exists(), "failed extension routing must not execute local Bash");
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn live_user_bash_respects_tool_output_expansion() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;

            let command: JsString =
                "printf '\\106\\111\\122\\123\\124\\n'; for i in {1..24}; do printf 'line-%s\\n' \"$i\"; done".into();
            mode.handle_bash_command(command.clone(), false).await;
            assert!(!chat_text(&mode).contains("FIRST"));

            mode.tool_output_expanded.set(true);
            mode.handle_bash_command(command, false).await;
            assert!(chat_text(&mode).contains("FIRST"));
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn tool_output_expansion_includes_pending_messages() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let expandable = component(ExpandableText::new(
                || JsString::from("collapsed pending output"),
                || JsString::from("expanded pending output"),
                false,
                0,
                0,
            ));
            mode.pending_messages_container
                .borrow_mut()
                .add_child(Rc::clone(&expandable));

            mode.set_tools_expanded(true).unwrap();
            let expanded = JsString::join(mode.pending_messages_container.borrow_mut().render(80), "\n");
            assert!(expanded.contains("expanded pending output"), "{expanded:?}");

            mode.set_tools_expanded(false).unwrap();
            let collapsed = JsString::join(mode.pending_messages_container.borrow_mut().render(80), "\n");
            assert!(collapsed.contains("collapsed pending output"), "{collapsed:?}");
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn terminal_input_handler_panics_are_reported_without_stopping_the_tui() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            let (respond, receiver) = std::sync::mpsc::channel();
            mode.handle_ui_request(UiRequest::AddTerminalInput {
                handler: Arc::new(|_| panic!("terminal callback failed")),
                respond,
            })
            .await;
            let listener_id = receiver.recv().expect("registered listener");

            terminal.borrow_mut().send_input("x");
            mode.ui.process_events();
            let chat = chat_text(&mode);
            assert!(
                chat.contains("Extension terminal input handler failed: terminal callback failed"),
                "{chat:?}"
            );

            mode.handle_ui_request(UiRequest::RemoveTerminalInput(listener_id))
                .await;
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn disabling_terminal_progress_clears_the_active_indicator() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let settings = stop_settings(serde_json::json!({
                "terminal": {"showTerminalProgress": true}
            }));
            let (mode, terminal, _temp) = build_mode_for_stop(settings).await;
            let _events = start(&mode).await;
            mode.handle_event(AgentSessionEvent::Agent(AgentEvent::AgentStart));
            assert_eq!(terminal.borrow().progress.last(), Some(&true));

            mode.show_settings_selector();
            let settings_component = mode.editor_container.borrow().children()[0].clone();
            settings_component
                .borrow_mut()
                .handle_input(&JsString::from("Terminal progress"));
            let selected = settings_component
                .borrow_mut()
                .render(120)
                .iter()
                .map(pi_tui::utils::strip_terminal_sequences)
                .find(|line| line.starts_with("→"));
            assert!(
                selected.as_ref().is_some_and(|line| line.contains("Terminal progress")),
                "terminal-progress setting is selected: {selected:?}"
            );
            settings_component.borrow_mut().handle_input(&JsString::from("\r"));

            assert!(
                !mode.settings(
                    pi_coding_agent_core::core::settings_manager::SettingsManager::get_show_terminal_progress
                )
            );
            assert_eq!(terminal.borrow().progress.last(), Some(&false));
            mode.stop().unwrap();
        })
        .await;
}
