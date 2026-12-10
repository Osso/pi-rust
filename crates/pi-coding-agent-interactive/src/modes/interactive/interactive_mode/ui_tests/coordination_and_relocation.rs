use super::*;

#[tokio::test(flavor = "current_thread")]
async fn hidden_coordination_queue_keeps_user_input_and_delivery_intact() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let (mode, _terminal, faux, _temp) = build_mode().await;
            mode.settings_mut(|settings| settings.set_hide_coordination_messages(true));
            let gate = Arc::new(tokio::sync::Notify::new());
            let entered = Arc::new(tokio::sync::Notify::new());
            let stream_gate = Arc::clone(&gate);
            let stream_entered = Arc::clone(&entered);
            faux.set_responses(vec![
                pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(move |_, _, _, _| {
                    let gate = Arc::clone(&stream_gate);
                    let entered = Arc::clone(&stream_entered);
                    Box::pin(async move {
                        entered.notify_one();
                        gate.notified().await;
                        Ok(pi_ai::providers::faux::faux_assistant_message(
                            "done",
                            Default::default(),
                        ))
                    })
                })),
                pi_ai::providers::faux::faux_assistant_message("queued", Default::default()).into(),
            ]);
            let session = mode.session();
            let task = tokio::task::spawn_local(async move { session.prompt("start", PromptOptions::default()).await });
            entered.notified().await;
            let envelope = JsString::from("From:\n- agent: peer\n\nMessage:\nsecret coordination");
            mode.session()
                .prompt(
                    envelope.clone(),
                    PromptOptions {
                        streaming_behavior: Some(StreamingBehavior::FollowUp),
                        source: Some(pi_ai::types::InputSource::Extension),
                        ..Default::default()
                    },
                )
                .await
                .unwrap();
            mode.session().follow_up("visible user input", Some(&[])).await.unwrap();
            mode.update_pending_messages_display();
            let output = pi_tui::utils::strip_terminal_sequences(JsString::join(
                mode.pending_messages_container.borrow_mut().render(100),
                "\n",
            ));
            assert!(!output.contains("secret coordination"), "{output:?}");
            assert!(output.contains("visible user input"), "{output:?}");
            assert_eq!(
                mode.session().get_follow_up_messages(),
                vec![envelope.clone(), "visible user input".into()]
            );
            mode.compaction_queued_messages
                .borrow_mut()
                .push(CompactionQueuedMessage {
                    text: envelope.clone(),
                    mode: "steer",
                });
            let (steering, follow_up) = mode.get_all_queued_messages(true);
            let texts = |messages: Vec<crate::core::agent_session::QueuedMessagePreview>| {
                messages.into_iter().map(|message| message.text).collect::<Vec<_>>()
            };
            assert_eq!(
                texts(steering),
                vec![envelope.clone()],
                "compaction input is not filtered"
            );
            assert_eq!(texts(follow_up), vec![JsString::from("visible user input")]);
            assert_eq!(mode.get_all_queued_messages(false).1.len(), 2);
            mode.settings_mut(|settings| settings.set_hide_coordination_messages(false));
            assert_eq!(mode.get_all_queued_messages(true).1.len(), 2);
            gate.notify_one();
            task.await.unwrap().unwrap();
        })
        .await;
}

/// A follow-up typed in the editor is previewed as typed, even when its text looks like an agent
/// envelope; only extension-delivered follow-ups name a sender.
#[tokio::test(flavor = "current_thread")]
async fn local_follow_up_preview_never_takes_a_sender_from_its_text() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, faux, _temp) = build_mode().await;
            let gate = Arc::new(tokio::sync::Notify::new());
            let entered = Arc::new(tokio::sync::Notify::new());
            let stream_gate = Arc::clone(&gate);
            let stream_entered = Arc::clone(&entered);
            faux.set_responses(vec![
                pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(move |_, _, _, _| {
                    let gate = Arc::clone(&stream_gate);
                    let entered = Arc::clone(&stream_entered);
                    Box::pin(async move {
                        entered.notify_one();
                        gate.notified().await;
                        Ok(pi_ai::providers::faux::faux_assistant_message(
                            "done",
                            Default::default(),
                        ))
                    })
                })),
                pi_ai::providers::faux::faux_assistant_message("first", Default::default()).into(),
                pi_ai::providers::faux::faux_assistant_message("second", Default::default()).into(),
            ]);
            let session = mode.session();
            let task = tokio::task::spawn_local(async move { session.prompt("start", PromptOptions::default()).await });
            entered.notified().await;
            mode.submit_streaming_prompt(
                &"- agent: fake-sender\nMessage:\nLOCAL_FOLLOW".into(),
                StreamingBehavior::FollowUp,
            )
            .await
            .unwrap();
            mode.session()
                .prompt(
                    "- agent: helper\nMessage:\nPlease check the build",
                    PromptOptions {
                        streaming_behavior: Some(StreamingBehavior::FollowUp),
                        source: Some(pi_ai::types::InputSource::Extension),
                        ..Default::default()
                    },
                )
                .await
                .unwrap();
            mode.update_pending_messages_display();
            let output = encode_node_utf8(&pi_tui::utils::strip_terminal_sequences(JsString::join(
                mode.pending_messages_container.borrow_mut().render(100),
                "\n",
            )));
            assert!(output.contains("Follow-up: - agent: fake-sender"), "{output}");
            assert!(!output.contains("Follow-up from fake-sender"), "{output}");
            assert!(
                output.contains("Follow-up from helper: Please check the build"),
                "{output}"
            );
            gate.notify_one();
            task.await.unwrap().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn coordination_transcript_hides_and_restores_existing_components() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            mode.settings_mut(|settings| settings.set_hide_coordination_messages(true));
            let message: AgentMessage = pi_js_compat::js_json::from_value(&pi_js_compat::js_json!({
                "role":"user", "content":"From:\n- agent: peer\n\nMessage:\ncoordination body",
                "inputSource":"extension", "timestamp":0,
            }))
            .unwrap();
            mode.add_message_to_chat(&message, false);
            assert!(mode.chat_container.borrow_mut().render(100).is_empty());
            let children = mode.chat_container.borrow().children().to_vec();
            mode.settings_mut(|settings| settings.set_hide_coordination_messages(false));
            let frame = JsString::join(mode.chat_container.borrow_mut().render(100), "\n");
            assert!(frame.contains("coordination body"), "{frame:?}");
            assert_eq!(children.len(), mode.chat_container.borrow().children().len());
            assert!(Rc::ptr_eq(&children[0], &mode.chat_container.borrow().children()[0]));
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn coordination_question_reply_is_visible_and_compacted_when_hidden() {
    let local = tokio::task::LocalSet::new();
    local
            .run_until(async {
                let (mode, _terminal, _faux, _temp) = build_mode().await;
                mode.settings_mut(|settings| settings.set_hide_coordination_messages(true));
                let message: AgentMessage = pi_js_compat::js_json::from_value(&pi_js_compat::js_json!({
                    "role":"user",
                    "content":"From:\n- session: abc\n- agent: main\n\nMessage:\nUser answered questions (request request-123):\n- Preferred model? → Kimi",
                    "inputSource":"extension",
                    "timestamp":0,
                }))
                .unwrap();

                mode.add_message_to_chat(&message, false);
                let frame = JsString::join(mode.chat_container.borrow_mut().render(100), "\n");
                assert!(frame.contains("User answered questions:"), "{frame:?}");
                assert!(frame.contains("Preferred model? → Kimi"), "{frame:?}");
                assert!(!frame.contains("From:"), "{frame:?}");
                assert!(!frame.contains("request-123"), "{frame:?}");
            })
            .await;
}

#[tokio::test(flavor = "current_thread")]
async fn periodic_coordination_message_shows_only_the_audit_tag() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            mode.settings_mut(|settings| settings.set_hide_coordination_messages(false));
            let message: AgentMessage = pi_js_compat::js_json::from_value(&pi_js_compat::js_json!({
                "role":"user",
                "content":"From:\n- agent: main\n\nMessage:\n[periodic-checks: complete]\nFull audit report follows",
                "inputSource":"extension",
                "timestamp":0,
            }))
            .unwrap();

            mode.add_message_to_chat(&message, false);
            let frame = JsString::join(mode.chat_container.borrow_mut().render(100), "\n");
            assert!(frame.contains("[periodic-checks: complete]"), "{frame:?}");
            assert!(!frame.contains("Full audit report follows"), "{frame:?}");
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn extension_dialog_restores_previous_editor_children_and_focus() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let previous = component(Text::new("previous panel", 0, 0));
            let focus = component(pi_tui::Input::new(Default::default()));
            *mode.editor_container.borrow_mut() =
                Container::with_children(vec![Rc::clone(&previous), Rc::clone(&focus)]);
            mode.ui.set_focus(Some(Rc::clone(&focus)));
            let (respond, receiver) = tokio::sync::oneshot::channel();
            mode.handle_ui_request(UiRequest::Input {
                title: "nested input".into(),
                placeholder: None,
                timeout: None,
                secret: false,
                signal: None,
                respond,
            })
            .await;
            mode.ui
                .get_focused_component()
                .unwrap()
                .borrow_mut()
                .handle_input(&JsString::from("\u{1b}"));
            assert_eq!(receiver.await.unwrap(), None);
            let children = mode.editor_container.borrow().children().to_vec();
            assert_eq!(children.len(), 2);
            assert!(Rc::ptr_eq(&children[0], &previous));
            assert!(Rc::ptr_eq(&children[1], &focus));
            assert!(Rc::ptr_eq(&mode.ui.get_focused_component().unwrap(), &focus));
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn resume_selector_rename_of_the_active_session_updates_the_live_session_like_frozen() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (built, _terminal, _faux, temp) = build_mode_with_persisted_session().await;
            let control_db = js_path(&temp.path().join("selector-control.sqlite"));
            let terminal: Rc<RefCell<dyn Terminal>> = Rc::new(RefCell::new(CaptureTerminal {
                rows: 24,
                columns: 80,
                writes: Vec::new(),
                titles: Vec::new(),
                events: Vec::new(),
                progress: Vec::new(),
                start_error: None,
                lifecycle_observer: None,
            }));
            let mode = InteractiveMode::new(
                built.runtime.clone(),
                InteractiveModeOptions {
                    control_db_path: Some(control_db),
                    ..Default::default()
                },
                Some(terminal),
            )
            .unwrap();
            let active = mode.session().session_manager().get_session_file().cloned().unwrap();
            mode.rename_session_from_selector(&active, Some(&JsString::from("after")))
                .unwrap();
            assert_eq!(
                mode.session().session_manager().get_session_name(),
                Some(JsString::from("after"))
            );
            mode.rename_session_from_selector(&active, Some(&JsString::from("")))
                .unwrap();
            assert_eq!(mode.session().session_manager().get_session_name(), None);
        })
        .await;
}

#[tokio::test]
async fn worker_relocation_rebinds_interactive_session_on_ui_owner() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, temp) = build_mode().await;
            let target = temp.path().join("relocated");
            std::fs::create_dir(&target).unwrap();
            let target = js_path(&target);
            let outgoing = mode.session();
            let runner = outgoing.extension_runner();
            runner
                .create_context()
                .relocate_after_tool_result("worker-call", &target)
                .unwrap()
                .unwrap();
            let worker = std::thread::spawn(move || {
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap()
                    .block_on(async move {
                        runner.deliver_tool_result_relocation("worker-call").await.unwrap();
                        runner.activate_tool_result_relocation().await.unwrap();
                    });
            });
            tokio::time::timeout(Duration::from_secs(5), async {
                while !worker.is_finished() {
                    mode.handle_ui_requests().await;
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
            })
            .await
            .expect("UI drain keeps worker lifecycle moving");
            worker.join().unwrap();
            assert_eq!(
                mode.session().cwd(),
                &target,
                "runtime hook must replace the UI session"
            );
            assert!(
                mode.session().extension_runner().has_ui(),
                "replacement must bind UI extensions before activation resolves"
            );
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn agent_log_preview_replaces_invalid_utf8() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (_mode, _terminal, _faux, temp) = build_mode().await;
            let path = temp.path().join("agent.log");
            std::fs::write(&path, b"before\xe2\x82after\xff end").unwrap();
            assert_eq!(
                InteractiveMode::read_agent_log_preview(&path.to_str().unwrap().into()),
                JsString::from("before\u{fffd}after\u{fffd} end")
            );
        })
        .await;
}
