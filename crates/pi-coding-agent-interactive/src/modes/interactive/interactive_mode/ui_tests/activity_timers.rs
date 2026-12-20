use super::*;

#[tokio::test(flavor = "current_thread")]
async fn silent_user_bash_updates_its_elapsed_time_label() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            let bash = component(BashExecutionComponent::new(
                "sleep 10",
                Rc::new(|| {}),
                false,
                BashExecutionOptions { show_elapsed: None },
            ));
            mode.chat_container.borrow_mut().add_child(Rc::clone(&bash));
            mode.active_bash_components.borrow_mut().push(bash);
            assert!(chat_text(&mode).contains("Running..."), "{:?}", chat_text(&mode));

            std::thread::sleep(Duration::from_millis(1_100));
            mode.poll_timers();
            let chat = chat_text(&mode);
            assert!(chat.contains("Running 1s..."), "{chat:?}");
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn armin_animation_changes_the_rendered_art_from_mode_timer() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, terminal, _faux, _temp) = build_mode().await;
            terminal.borrow_mut().rows = 60;
            let _events = start(&mode).await;
            mode.handle_armin_says_hi();
            mode.ui.flush_pending().unwrap();
            let initial = chat_text(&mode);
            assert!(initial.contains("ARMIN SAYS HI"));
            terminal.borrow_mut().writes.clear();

            // Allow even the random rain effect's initially offscreen drops to enter the grid.
            for _ in 0..40 {
                tokio::time::sleep(Duration::from_millis(34)).await;
                mode.poll_timers();
                mode.ui.flush_pending().unwrap();
                if chat_text(&mode) != initial {
                    break;
                }
            }
            assert_ne!(chat_text(&mode), initial, "the displayed art must animate");
            assert!(
                !terminal.borrow().output().is_empty(),
                "animation must request a render"
            );
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn thinking_and_tool_waiting_timers_update_the_working_loader() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            let clock = FakeClock::new(1_000_000.0);
            clock.install(&mode);
            let loader = mode.create_working_loader(mode.get_working_loader_indicator(WorkingLoaderView::Main));
            *mode.loading_animation.borrow_mut() = Some(Rc::clone(&loader));
            *mode.interaction.working_loader_view.borrow_mut() = Some(WorkingLoaderView::Main);
            mode.status_container.borrow_mut().add_child(loader);

            mode.handle_event(AgentSessionEvent::Agent(AgentEvent::ModelRequestStart));
            let status = status_text(&mode);
            assert!(status.contains("Thinking... 0s"), "{status:?}");

            clock.advance(2_000.0);
            mode.poll_timers();
            let status = status_text(&mode);
            assert!(status.contains("Thinking... 2s"), "{status:?}");

            mode.handle_event(AgentSessionEvent::Agent(AgentEvent::ModelRequestEnd));
            clock.advance(2_000.0);
            mode.poll_timers();
            let status = status_text(&mode);
            assert!(status.contains("Thinking... 2s"), "timer must stop: {status:?}");

            mode.handle_event(AgentSessionEvent::Agent(AgentEvent::ToolExecutionStart {
                tool_call_id: "bash-1".to_owned(),
                tool_name: "bash".to_owned(),
                args: JsValue::from(serde_json::json!({"command": "sleep 10"})),
                started_at: clock.0.get(),
            }));
            let status = status_text(&mode);
            assert!(status.contains("Waiting for command..."), "{status:?}");
            mode.pending_tools.borrow_mut().clear();
            clock.advance(2_000.0);
            mode.poll_timers();
            let status = status_text(&mode);
            assert!(status.contains("Waiting for command... 2s"), "{status:?}");
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn hidden_main_tool_wait_timer_updates_after_returning_from_child_view() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let store = test_store();
            let child_id = spawn_agent(&store, "Child", Some(1), None, None);
            let (mode, terminal, faux, _temp) = build_mode_with_store(store).await;
            let mut events = start(&mode).await;

            let entered = Arc::new(tokio::sync::Notify::new());
            let release = Arc::new(tokio::sync::Notify::new());
            let response_entered = Arc::clone(&entered);
            let response_release = Arc::clone(&release);
            faux.set_responses(vec![pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(
                move |_, _, _, _| {
                    let entered = Arc::clone(&response_entered);
                    let release = Arc::clone(&response_release);
                    Box::pin(async move {
                        entered.notify_one();
                        release.notified().await;
                        Ok(faux_assistant_message("Finished", Default::default()))
                    })
                },
            ))]);

            let session = mode.session();
            let initial =
                tokio::task::spawn_local(async move { session.prompt("start", PromptOptions::default()).await });
            tokio::time::timeout(Duration::from_secs(5), entered.notified())
                .await
                .expect("main response should start");
            pump(&mode, &mut events, &terminal, |_| mode.session().is_streaming()).await;

            let clock = FakeClock::new(1_000_000.0);
            clock.install(&mode);
            assert!(mode.select_agent_view(&child_id).unwrap());
            mode.handle_event(AgentSessionEvent::Agent(AgentEvent::ToolExecutionStart {
                tool_call_id: "main-tool-1".into(),
                tool_name: "bash".into(),
                args: JsValue::from(serde_json::json!({"command": "sleep 10"})),
                started_at: clock.0.get(),
            }));

            clock.advance(2_000.0);
            mode.poll_timers();
            assert!(mode.select_agent_view(&"main".into()).unwrap());
            let status = status_text(&mode);
            assert!(status.contains("Waiting for command... 2s"), "{status:?}");

            release.notify_one();
            pump(&mode, &mut events, &terminal, |output| output.contains("Finished")).await;
            tokio::time::timeout(Duration::from_secs(5), initial)
                .await
                .expect("main response should settle")
                .expect("prompt task")
                .expect("prompt result");
            mode.stop().unwrap();
        })
        .await;
}

#[cfg(target_os = "linux")]
#[tokio::test(flavor = "current_thread")]
async fn turn_notifications_reload_preferences_on_final_agent_end() {
    use pi_ai::types::StopReason;
    if std::env::var_os("PI_TURN_NOTIFICATION_PROBE").is_none() {
        let temp = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink("/bin/true", temp.path().join("notify-send")).unwrap();
        let test = std::thread::current().name().unwrap().to_owned();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &test, "--nocapture"])
            .env("PI_TURN_NOTIFICATION_PROBE", "1")
            .env("HOME", temp.path())
            .env_remove("XDG_CONFIG_HOME")
            .env("PATH", temp.path())
            .output()
            .unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
        return;
    }
    let dir = std::path::PathBuf::from(std::env::var_os("HOME").unwrap()).join(".config/pi-desktop");
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("notifications.json");
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            let sent = |reason, will_retry| {
                let mut assistant = faux_assistant_message("done", Default::default());
                assistant.stop_reason = reason;
                mode.handle_event(AgentSessionEvent::AgentEnd(crate::core::agent_session::AgentEndEvent {
                    event_type: "agent_end",
                    messages: vec![AgentMessage::Assistant(Box::new(assistant))],
                    will_retry,
                    session_continuation: None,
                }));
                mode.interaction
                    .response_complete_notification
                    .borrow_mut()
                    .take()
                    .is_some()
            };
            assert!(!sent(StopReason::Error, true));
            assert!(sent(StopReason::Stop, false));
            std::fs::write(&file, r#"{"completed":false}"#).unwrap();
            assert!(!sent(StopReason::Stop, false));
            assert!(!sent(StopReason::Aborted, false));
            assert!(sent(StopReason::Error, false));
            std::fs::write(&file, r#"{"errors":false,"questions":false}"#).unwrap();
            assert!(sent(StopReason::Stop, false));
            assert!(!sent(StopReason::Error, false));
            std::fs::write(&file, r#"{"enabled":false}"#).unwrap();
            assert!(!sent(StopReason::Stop, false));
            assert!(!sent(StopReason::Error, false));
            mode.stop().unwrap();
        })
        .await;
}

struct RecordingNotificationHandle(Arc<std::sync::atomic::AtomicBool>);

impl crate::core::desktop_notification::DesktopNotificationHandle for RecordingNotificationHandle {
    fn close(&self) -> Result<(), CallbackError> {
        self.0.store(true, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    }
}

#[tokio::test(flavor = "current_thread")]
async fn hidden_main_event_prepass_updates_notification_and_streaming_status() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let store = test_store();
            let child_id = spawn_agent(&store, "Child", Some(1), None, None);
            let (mode, terminal, faux, _temp) = build_mode_with_store(store).await;
            let mut events = start(&mode).await;
            let clock = FakeClock::new(1_000_000.0);
            clock.install(&mode);

            let entered = Arc::new(tokio::sync::Notify::new());
            let release = Arc::new(tokio::sync::Notify::new());
            let response_entered = Arc::clone(&entered);
            let response_release = Arc::clone(&release);
            faux.set_responses(vec![pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(
                move |_, _, _, _| {
                    let entered = Arc::clone(&response_entered);
                    let release = Arc::clone(&response_release);
                    Box::pin(async move {
                        entered.notify_one();
                        release.notified().await;
                        Ok(faux_assistant_message("Finished", Default::default()))
                    })
                },
            ))]);

            let session = mode.session();
            let initial =
                tokio::task::spawn_local(async move { session.prompt("start", PromptOptions::default()).await });
            tokio::time::timeout(Duration::from_secs(5), entered.notified())
                .await
                .expect("main response should start");
            pump(&mode, &mut events, &terminal, |_| mode.session().is_streaming()).await;

            assert!(mode.select_agent_view(&child_id).unwrap());
            let notification_closed = Arc::new(std::sync::atomic::AtomicBool::new(false));
            *mode.interaction.response_complete_notification.borrow_mut() =
                Some(Box::new(RecordingNotificationHandle(Arc::clone(&notification_closed))));
            mode.handle_event(AgentSessionEvent::Agent(AgentEvent::AgentStart));
            assert!(
                notification_closed.load(std::sync::atomic::Ordering::SeqCst),
                "a hidden main-session start must close the completion notification"
            );

            mode.handle_event(AgentSessionEvent::Agent(AgentEvent::ModelRequestStart));
            clock.advance(2_000.0);
            let partial = faux_assistant_message(faux_text("visible"), Default::default());
            mode.handle_event(AgentSessionEvent::Agent(AgentEvent::MessageUpdate {
                message: AgentMessage::Assistant(Box::new(partial.clone())),
                assistant_message_event: Box::new(pi_ai::types::AssistantMessageEvent::TextDelta {
                    content_index: 0,
                    delta: "visible".into(),
                    partial,
                }),
            }));

            clock.advance(2_000.0);
            mode.poll_timers();
            assert!(mode.select_agent_view(&"main".into()).unwrap());
            let status = status_text(&mode);
            assert!(status.contains("Streaming..."), "{status:?}");
            assert!(!status.contains("Thinking..."), "{status:?}");

            release.notify_one();
            pump(&mode, &mut events, &terminal, |output| output.contains("Finished")).await;
            tokio::time::timeout(Duration::from_secs(5), initial)
                .await
                .expect("main response should settle")
                .expect("prompt task")
                .expect("prompt result");
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn persisted_bash_output_uses_the_current_expansion_setting() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            mode.set_tools_expanded(true).unwrap();

            let output = (1..=40)
                .map(|line| format!("line-{line}"))
                .collect::<Vec<_>>()
                .join("\n");
            let entry = pi_js_compat::js_json!({
                "role": "bashExecution",
                "command": "echo saved",
                "output": output,
                "exitCode": 0.0
            });
            mode.add_custom_message_to_chat(entry.as_object().expect("bash execution object"));

            let chat = chat_text(&mode);
            assert!(
                chat.contains("line-1"),
                "expanded output should include its first line: {chat:?}"
            );
            assert!(
                chat.contains("line-40"),
                "expanded output should include its last line: {chat:?}"
            );

            mode.chat_container.borrow_mut().clear();
            mode.set_tools_expanded(false).unwrap();
            mode.add_custom_message_to_chat(entry.as_object().expect("bash execution object"));
            let chat = chat_text(&mode);
            assert!(
                !chat.contains("line-1"),
                "collapsed output hides its first line: {chat:?}"
            );
            assert!(
                chat.contains("line-40"),
                "collapsed output keeps its last line: {chat:?}"
            );
            assert!(
                chat.contains("to expand"),
                "collapsed output shows the expansion hint: {chat:?}"
            );
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn tool_output_shortcut_toggles_mounted_skill_and_summary_messages() {
    use crate::core::messages::{create_branch_summary_message, create_compaction_summary_message};

    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            let timestamp = "2026-11-30T00:00:00.000Z";
            let messages = [
                AgentMessage::User(pi_ai::types::UserMessage {
                    role: pi_ai::types::UserRole::Tag,
                    content: pi_ai::types::UserContent::Text(
                        "<skill name=\"demo\" location=\"/skills/demo/SKILL.md\">\nSkill body marker\n</skill>".into(),
                    ),
                    input_source: None,
                    provider_native: None,
                    timestamp: 1.0,
                }),
                create_compaction_summary_message("Compaction body marker", 2000.0, timestamp, &Default::default()),
                create_branch_summary_message("Branch body marker", &"branch-from".into(), timestamp),
            ];
            for message in &messages {
                mode.add_message_to_chat(message, false);
            }

            let bodies = ["Skill body marker", "Compaction body marker", "Branch body marker"];
            let collapsed = encode_node_utf8(&chat_text(&mode));
            for label in ["[skill]", "[compaction]", "[branch]"] {
                assert!(collapsed.contains(label), "{collapsed}");
            }
            assert!(collapsed.contains("to expand"), "{collapsed}");
            assert_eq!(bodies.map(|body| collapsed.contains(body)), [false; 3], "{collapsed}");

            terminal.borrow_mut().send_input("\x0f");
            mode.ui.process_events();
            let expanded = encode_node_utf8(&chat_text(&mode));
            assert_eq!(bodies.map(|body| expanded.contains(body)), [true; 3], "{expanded}");
            assert!(!expanded.contains("to expand"), "{expanded}");

            terminal.borrow_mut().send_input("\x0f");
            mode.ui.process_events();
            assert_eq!(encode_node_utf8(&chat_text(&mode)), collapsed);
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn abort_during_auto_retry_shows_retry_count_in_chat() {
    use pi_ai::providers::faux::{FauxAssistantMessageOptions, FauxResponseStep};

    tokio::task::LocalSet::new()
        .run_until(async {
            let settings = SettingsManager::in_memory(
                serde_json::from_value(serde_json::json!({
                    "retry": {"enabled": true, "maxRetries": 1, "baseDelayMs": 0},
                    "compaction": {"enabled": false}
                }))
                .unwrap(),
                SettingsManagerCreateOptions::default(),
            );
            let (mode, terminal, faux, _temp) =
                build_mode_with_settings(StaticResourceLoader::new(), None, settings).await;
            let mut events = start(&mode).await;
            let retry_started = Arc::new(tokio::sync::Notify::new());
            let started = Arc::clone(&retry_started);
            faux.set_responses(vec![
                faux_assistant_message(
                    "",
                    FauxAssistantMessageOptions {
                        stop_reason: Some(pi_ai::types::StopReason::Error),
                        error_message: Some("overloaded_error: server overloaded".into()),
                        ..Default::default()
                    },
                )
                .into(),
                FauxResponseStep::Factory(Arc::new(move |_, options, _, _| {
                    let started = Arc::clone(&started);
                    Box::pin(async move {
                        let signal = options.unwrap().stream.request.signal.unwrap();
                        started.notify_one();
                        signal.wait().await;
                        Ok(faux_assistant_message(
                            "",
                            FauxAssistantMessageOptions {
                                stop_reason: Some(pi_ai::types::StopReason::Aborted),
                                ..Default::default()
                            },
                        ))
                    })
                })),
            ]);
            let session = mode.session();
            let prompt =
                tokio::task::spawn_local(async move { session.prompt("retry me", PromptOptions::default()).await });
            tokio::time::timeout(Duration::from_secs(5), retry_started.notified())
                .await
                .expect("retry provider request starts");
            while let Ok(event) = events.try_recv() {
                mode.handle_session_event(event);
            }
            assert_eq!(mode.session().retry_attempt(), 1);
            assert!(mode.session().is_streaming());

            terminal.borrow_mut().send_input("\x1b");
            mode.ui.process_events();
            // The session can finish handling the abort before the UI task wakes to consume its events.
            tokio::time::timeout(Duration::from_secs(5), prompt)
                .await
                .expect("aborted retry finishes")
                .unwrap()
                .unwrap();
            assert_eq!(mode.session().retry_attempt(), 0);
            while let Ok(event) = events.try_recv() {
                mode.handle_session_event(event);
            }

            let chat = encode_node_utf8(&chat_text(&mode));
            assert!(
                chat.lines().any(|line| line.trim() == "Aborted after 1 retry attempt"),
                "{chat}"
            );
            assert!(!chat.contains("Operation aborted"), "{chat}");
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn retry_loader_counts_down_and_reports_final_failure() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            mode.set_working_indicator(Some(WorkingIndicatorOptions {
                frames: Some(vec![JsString::from("CUSTOM")]),
                interval_ms: Some(80.0),
            }));
            mode.handle_event(AgentSessionEvent::AutoRetryStart(
                crate::core::agent_session::AutoRetryStartEvent {
                    event_type: "auto_retry_start",
                    attempt: 1,
                    max_attempts: 3,
                    delay_ms: 3_000.0,
                    error_message: "boom".into(),
                },
            ));
            let status = status_text(&mode);
            assert!(
                status.contains("Retrying (1/3) in 3s... (escape to cancel)"),
                "{status:?}"
            );
            assert!(
                !status.contains("CUSTOM"),
                "retry loader must keep its hidden indicator: {status:?}"
            );

            tokio::time::sleep(Duration::from_millis(1_100)).await;
            mode.poll_timers();
            let status = status_text(&mode);
            assert!(
                status.contains("Retrying (1/3) in 2s... (escape to cancel)"),
                "{status:?}"
            );

            mode.handle_event(AgentSessionEvent::AutoRetryEnd(
                crate::core::agent_session::AutoRetryEndEvent {
                    event_type: "auto_retry_end",
                    success: false,
                    attempt: 3,
                    final_error: None,
                },
            ));
            let status = status_text(&mode);
            assert!(!status.contains("Retrying ("), "{status:?}");
            let chat = chat_text(&mode);
            assert!(
                chat.contains("Retry failed after 3 attempts: Unknown error"),
                "{chat:?}"
            );
        })
        .await;
}
