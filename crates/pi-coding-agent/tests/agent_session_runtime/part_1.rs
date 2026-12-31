use super::*;

#[test]
fn desktop_notification_provider_reads_the_live_runtime_session() {
    let directory = tempfile::tempdir().expect("probe directory");
    let bin = directory.path().join("bin");
    std::fs::create_dir(&bin).expect("probe bin directory");
    executable_script::write_executable_script(
        &bin.join("notify-send"),
        "#!/bin/sh\nprintf '%s\\n' \"$5\" >> \"$PI_NOTIFY_LOG\"\nprintf '42\\n'\n",
    );
    let log = directory.path().join("notify.log");
    let env = [
        ("PATH", std::ffi::OsString::from(bin.to_string_lossy().into_owned())),
        (
            "PI_NOTIFY_LOG",
            std::ffi::OsString::from(log.to_string_lossy().into_owned()),
        ),
    ];
    env_probe::run_probe("runtime_notification_provider_probe_child", &env);
}

#[tokio::test]
async fn before_run_rejection_keeps_raw_utf16_value_outside_command_error_catch() {
    use pi_js_compat::abort::AbortReason;
    for command in [false, true] {
        let harness = build_harness_with_dynamic_tools(false, false, true).await;
        let raw = pi_js_compat::js_json!({"reason":JsString::from_utf16(vec![0xd800,65,0xdc00]),"attempt":7});
        let reason = AbortReason::Value(raw);
        let thrown = reason.clone();
        let mut handlers = inactive_recovery_handlers();
        handlers.before_run = Arc::new(move || {
            let thrown = thrown.clone();
            Box::pin(async move { Err(pi_ai::request::CallbackError::from_rejection(thrown)) })
        });
        let session = harness.runtime.session();
        session.set_working_directory_recovery_handlers(handlers);
        let error = if command {
            session
                .prompt("/register-hello", PromptOptions::default())
                .await
                .unwrap_err()
        } else {
            session.continue_run().await.unwrap_err()
        };
        let error = pi_ai::request::CallbackError::from(error);
        assert_eq!(error.thrown_value(), reason);
        assert!(!session.get_all_tools().iter().any(|tool| tool.name == "hello"));
    }
}

#[test]
fn session_error_callback_source_retains_native_brand_and_properties() {
    use pi_js_compat::abort::AbortReason;
    let native = pi_js_compat::node_error::NativeNodeError::new("RangeError", JsString::from_utf16(vec![0xd800]))
        .with_property("code", JsValue::String("ERECOVER".into()))
        .with_property("details", pi_js_compat::js_json!({"attempt":7}));
    for reason in [AbortReason::Error(native.clone()), AbortReason::DomException(native)] {
        let wrapped = pi_coding_agent::core::agent_session::AgentSessionError::from(
            pi_ai::request::CallbackError::from_rejection(reason.clone()),
        );
        assert_eq!(pi_ai::request::CallbackError::from(wrapped).thrown_value(), reason);
    }
}

#[tokio::test]
async fn continue_recovery_can_replace_its_callbacks_and_reenter_the_start_lock() {
    let harness = build_harness(false, false).await;
    let session = harness.runtime.session();
    session.agent().set_messages(Vec::new());
    let inside = session.clone();
    let mut handlers = inactive_recovery_handlers();
    handlers.before_run = Arc::new(move || {
        let inside = inside.clone();
        Box::pin(async move {
            inside.set_working_directory_recovery_handlers(inactive_recovery_handlers());
            inside
                .continue_run()
                .await
                .map_err(pi_ai::request::CallbackError::from)?;
            Ok(Some(inside))
        })
    });
    session.set_working_directory_recovery_handlers(handlers);
    tokio::time::timeout(std::time::Duration::from_secs(5), session.continue_run())
        .await
        .unwrap()
        .unwrap();
    assert!(session.messages().is_empty());
}

#[tokio::test]
async fn reload_rejects_while_a_response_is_streaming() {
    let harness = build_harness(false, false).await;
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let signal_started = entered.clone();
    let wait_for_release = release.clone();
    harness
        .faux
        .set_responses(vec![pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(
            move |_, _, _, _| {
                let signal_started = signal_started.clone();
                let wait_for_release = wait_for_release.clone();
                Box::pin(async move {
                    signal_started.notify_one();
                    wait_for_release.notified().await;
                    Ok(pi_ai::providers::faux::faux_assistant_message(
                        "completed",
                        Default::default(),
                    ))
                })
            },
        ))]);

    let session = harness.runtime.session();
    let agent = session.agent().clone();
    let running = tokio::spawn(async move { agent.prompt("in flight").await });
    tokio::time::timeout(RELOAD_OPERATION_START_TIMEOUT, entered.notified())
        .await
        .expect("provider response must start");

    let reload = tokio::time::timeout(RELOAD_GUARD_TIMEOUT, harness.runtime.reload(None)).await;
    let still_streaming = session.is_streaming();
    release.notify_one();
    let turn = running.await.expect("prompt task");

    let reload = reload.expect("reload should reject without waiting for the response");
    let error = reload.expect_err("runtime reload must reject while a response is streaming");
    assert_eq!(
        error.message,
        JsString::from("Wait for the current response to finish before reloading.")
    );
    assert!(still_streaming);
    assert!(turn.is_ok());
}

#[tokio::test]
async fn reload_rejects_while_compaction_is_running() {
    let harness = build_harness(false, false).await;
    let session = harness.runtime.session();
    let settings = pi_js_compat::js_json::parse_lossless(r#"{"compaction":{"keepRecentMessages":1}}"#).unwrap();
    session
        .settings_manager()
        .apply_overrides(settings.as_object().expect("settings object"));
    harness.faux.set_responses(vec![
        pi_ai::providers::faux::faux_assistant_message("first", Default::default()).into(),
        pi_ai::providers::faux::faux_assistant_message("second", Default::default()).into(),
    ]);
    session.prompt("first", PromptOptions::default()).await.unwrap();
    session.prompt("second", PromptOptions::default()).await.unwrap();

    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let signal_started = entered.clone();
    let wait_for_release = release.clone();
    harness.faux.set_responses(vec![
        pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(move |_, _, _, _| {
            let signal_started = signal_started.clone();
            let wait_for_release = wait_for_release.clone();
            Box::pin(async move {
                signal_started.notify_one();
                wait_for_release.notified().await;
                Ok(pi_ai::providers::faux::faux_assistant_message(
                    "summary",
                    Default::default(),
                ))
            })
        })),
        pi_ai::providers::faux::faux_assistant_message("prefix summary", Default::default()).into(),
    ]);

    let compacting_session = session.clone();
    let compacting = tokio::spawn(async move { compacting_session.compact(None).await });
    tokio::time::timeout(RELOAD_OPERATION_START_TIMEOUT, entered.notified())
        .await
        .expect("compaction summary request must start");
    assert!(session.is_compacting());

    let reload = tokio::time::timeout(RELOAD_GUARD_TIMEOUT, harness.runtime.reload(None)).await;
    let still_compacting = session.is_compacting();
    release.notify_one();
    let result = compacting.await.expect("compaction task");

    let reload = reload.expect("reload should reject without waiting for compaction");
    let error = reload.expect_err("runtime reload must reject during compaction");
    assert_eq!(
        error.message,
        JsString::from("Wait for compaction to finish before reloading.")
    );
    assert!(still_compacting);
    assert!(
        result.is_ok(),
        "manual compaction failed: {:?}",
        result
            .as_ref()
            .err()
            .map(pi_coding_agent::core::agent_session::AgentSessionError::message)
    );
}

#[tokio::test]
async fn prepared_relocation_keeps_the_transcript_in_place_until_activation() {
    let harness = build_harness(false, false).await;
    let session = harness.runtime.session();
    session
        .session_manager()
        .persist_for_recovery()
        .expect("persist session before relocation");
    let original_session_file = harness.runtime.session().session_file().expect("session file");
    let original_path = encode_node_utf8(&original_session_file);
    assert!(std::path::Path::new(&original_path).exists());
    let original_cwd = harness.runtime.cwd().to_owned();
    let target = harness._temp.path().join("relocated-after-batch");
    std::fs::create_dir(&target).expect("target directory");
    let target_cwd = JsString::from(target.to_str().expect("target path"));

    harness
        .runtime
        .prepare_tool_result_relocation(&target_cwd)
        .await
        .expect("prepare relocation");

    assert_eq!(harness.runtime.cwd(), original_cwd);
    assert!(
        std::path::Path::new(&original_path).exists(),
        "the current transcript must stay at its original path until the tool batch completes"
    );

    harness
        .runtime
        .activate_tool_result_relocation()
        .await
        .expect("activate relocation");

    assert_eq!(harness.runtime.cwd(), target_cwd);
    let session = harness.runtime.session();
    assert_eq!(*session.cwd(), target_cwd);
    let (session_manager_cwd, has_cwd_note) = {
        let session_manager = session.session_manager();
        let has_cwd_note = session_manager.get_entries().iter().any(|entry| {
            matches!(
                entry,
                pi_coding_agent::core::session_manager::SessionEntry::Known(
                    pi_coding_agent::core::session_manager::KnownSessionEntry::CustomMessage(custom)
                ) if custom.custom_type == "cwd_changed"
            )
        });
        (session_manager.get_cwd().to_owned(), has_cwd_note)
    };
    assert_eq!(session_manager_cwd, target_cwd);
    assert!(has_cwd_note, "activation appends a cwd_changed entry");
    let active_session_file = session.session_file().expect("active session file");
    assert!(exists_sync(&active_session_file));
}

#[tokio::test]
async fn relocation_preserves_queued_steering_and_follow_up_messages() {
    let harness = build_harness(false, false).await;
    let steering = AgentMessage::User(pi_ai::types::UserMessage {
        role: pi_ai::types::UserRole::Tag,
        content: pi_ai::types::UserContent::Text(JsString::from("steer after relocation")),
        input_source: None,
        provider_native: None,
        timestamp: 1.0,
    });
    let follow_up = AgentMessage::User(pi_ai::types::UserMessage {
        role: pi_ai::types::UserRole::Tag,
        content: pi_ai::types::UserContent::Text(JsString::from("follow up after relocation")),
        input_source: None,
        provider_native: None,
        timestamp: 2.0,
    });
    let outgoing_agent = harness.runtime.session().agent().clone();
    outgoing_agent.steer(steering.clone());
    outgoing_agent.follow_up(follow_up.clone());

    let target = harness._temp.path().join("relocated-with-queued-input");
    std::fs::create_dir(&target).expect("target directory");
    harness
        .runtime
        .relocate(&JsString::from(target.to_str().expect("target path")), None)
        .await
        .expect("relocate");

    let replacement_agent = harness.runtime.session().agent().clone();
    assert_eq!(replacement_agent.clear_steering_queue(), vec![steering]);
    assert_eq!(replacement_agent.clear_follow_up_queue(), vec![follow_up]);
}

#[tokio::test]
async fn a_queue_cleared_after_relocation_does_not_return_at_the_next_start() {
    let harness = build_harness(false, false).await;
    harness
        .runtime
        .session()
        .follow_up("Wait for the turn.", None)
        .await
        .unwrap();
    let target = harness._temp.path().join("relocated-with-cleared-queue");
    std::fs::create_dir(&target).unwrap();
    harness
        .runtime
        .relocate(&JsString::from(target.to_str().unwrap()), None)
        .await
        .unwrap();
    let session = harness.runtime.session();
    assert_eq!(session.pending_message_count(), 1);

    let (_, follow_ups) = session.clear_queue();

    assert_eq!(follow_ups, vec![JsString::from("Wait for the turn.")]);
    session.take_opened_session_work();
    assert_eq!(session.pending_message_count(), 0);
}

#[tokio::test]
async fn relocated_follow_up_is_sent_once_after_the_relocated_turn() {
    let harness = build_harness_with_runtime_observer(
        false,
        false,
        false,
        None,
        false,
        vec!["change_working_directory".to_owned()],
    )
    .await;
    let target_cwd = harness._temp.path().join("next-project");
    std::fs::create_dir(&target_cwd).expect("target directory");
    let initial_prompt = "Move to the next project";
    let follow_up = "Review the follow-up marker 7421";
    let tool_arguments_value = JsValue::from(json!({
        "path": target_cwd.display().to_string(),
    }));
    let tool_arguments = pi_js_compat::js_json::from_value::<pi_js_compat::js_json::JsObject>(&tool_arguments_value)
        .expect("relocation arguments");
    let relocated_end_turn_arguments = pi_js_compat::js_json::JsObject::from([(
        "reason".into(),
        JsValue::String(JsString::from("Relocated turn complete")),
    )]);
    let follow_up_end_turn_arguments = pi_js_compat::js_json::JsObject::from([(
        "reason".into(),
        JsValue::String(JsString::from("Follow-up complete")),
    )]);
    let request_started = Arc::new(tokio::sync::Notify::new());
    let release_request = Arc::new(tokio::sync::Notify::new());
    let observed_contexts = Arc::new(Mutex::new(Vec::<Vec<Message>>::new()));

    install_relocated_follow_up_responses(
        &harness,
        &request_started,
        &release_request,
        &observed_contexts,
        &tool_arguments,
        relocated_end_turn_arguments,
        follow_up_end_turn_arguments,
    );

    let session = harness.runtime.session();
    let prompt_session = session.clone();
    let prompt_task =
        tokio::spawn(async move { prompt_session.prompt(initial_prompt, PromptOptions::default()).await });
    tokio::time::timeout(std::time::Duration::from_secs(5), request_started.notified())
        .await
        .expect("initial request starts");
    session
        .follow_up(follow_up, Some(&[]))
        .await
        .expect("follow-up queues during the initial request");
    release_request.notify_one();
    let expected_cwd = JsString::from(target_cwd.display().to_string());
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while harness.runtime.cwd() != expected_cwd {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("runtime relocates to the target cwd");
    assert_eq!(harness.runtime.cwd(), expected_cwd);
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while observed_contexts.lock().unwrap().len() < 3 {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("relocated turn and follow-up provider requests start");
    tokio::time::timeout(std::time::Duration::from_secs(5), prompt_task)
        .await
        .expect("relocated turn and follow-up finish")
        .expect("prompt task joins")
        .expect("prompt succeeds");

    let observed_contexts = observed_contexts.lock().unwrap();
    assert_eq!(observed_contexts.len(), 3, "initial, relocated, and follow-up requests");
    let user_text_count = |messages: &[Message], text: &str| {
        messages
            .iter()
            .filter(|message| match message {
                Message::User(user) => match &user.content {
                    UserContent::Text(content) => content == text,
                    UserContent::Blocks(blocks) => blocks
                        .iter()
                        .any(|block| matches!(block, TextOrImageContent::Text(content) if content.text == text)),
                },
                Message::Assistant(_) | Message::ToolResult(_) => false,
            })
            .count()
    };
    assert_eq!(user_text_count(&observed_contexts[0], initial_prompt), 1);
    assert_eq!(user_text_count(&observed_contexts[0], follow_up), 0);
    assert_eq!(user_text_count(&observed_contexts[1], follow_up), 0);
    assert_eq!(
        user_text_count(&observed_contexts[2], follow_up),
        1,
        "follow-up must appear once in the last provider request: {observed_contexts:#?}"
    );
    assert_eq!(harness.faux.state().lock().unwrap().call_count, 3);
    assert_eq!(harness.faux.get_pending_response_count(), 0);
}

#[tokio::test]
async fn new_session_emits_before_switch_and_shutdown_and_runs_with_session() {
    let harness = build_harness(false, false).await;
    let called = Arc::new(AtomicBool::new(false));
    let callback_called = Arc::clone(&called);
    let result = harness
        .runtime
        .new_session(NewSessionOptions {
            parent_session: None,
            setup: None,
            with_session: Some(Arc::new(move |context| {
                let callback_called = Arc::clone(&callback_called);
                Box::pin(async move {
                    callback_called.store(true, Ordering::SeqCst);
                    assert!(
                        (context.send_message)(
                            pi_coding_agent::core::extensions::types::CustomMessagePayload {
                                custom_type: JsString::from("note"),
                                content: pi_coding_agent::core::extensions::types::CustomMessageContent::Text(
                                    JsString::from("hello"),
                                ),
                                display: true,
                                details: None,
                            },
                            Some(pi_coding_agent::core::extensions::types::SendMessageOptions {
                                trigger_turn: None,
                                deliver_as: Some(pi_coding_agent::core::extensions::types::MessageDelivery::NextTurn,),
                            }),
                        )
                        .await
                        .is_ok()
                    );
                    Ok(())
                })
            })),
        })
        .await
        .expect("new session");
    assert!(!result.cancelled);
    assert!(called.load(Ordering::SeqCst));
    let logs = harness.logs.lock().unwrap().clone();
    assert!(logs.contains(&"before_switch:new".to_owned()), "logs: {logs:?}");
    assert!(logs.contains(&"shutdown:new".to_owned()), "logs: {logs:?}");
}

#[tokio::test]
async fn new_session_invalidates_the_outgoing_extension_context() {
    let harness = build_harness(false, false).await;
    harness
        .runtime
        .new_session(NewSessionOptions::default())
        .await
        .expect("new session");
    let context = harness
        .extension_context
        .lock()
        .unwrap()
        .clone()
        .expect("session_before_switch captured the outgoing context");
    let error = context.cwd().expect_err("outgoing context is stale");
    assert_eq!(
        error.message,
        "This extension ctx is stale after session replacement or reload. Do not use a captured pi or command ctx after ctx.newSession(), ctx.fork(), ctx.switchSession(), or ctx.reload(). For newSession, fork, and switchSession, move post-replacement work into withSession and use the ctx passed to withSession. For reload, do not use the old ctx after await ctx.reload()."
    );
}

#[tokio::test]
async fn new_session_cleans_up_the_outgoing_session_resources() {
    let harness = build_harness(false, false).await;
    let outgoing_session_id = harness.runtime.session().session_id();
    let cleaned: Arc<Mutex<Vec<Option<JsString>>>> = Arc::new(Mutex::new(Vec::new()));
    let cleanup_log = Arc::clone(&cleaned);
    let registration = pi_ai::session_resources::register_session_resource_cleanup(Box::new(move |session_id| {
        cleanup_log.lock().unwrap().push(session_id.cloned());
        Ok(())
    }));

    harness
        .runtime
        .new_session(NewSessionOptions::default())
        .await
        .expect("new session");
    registration.unregister();

    let cleaned = cleaned.lock().unwrap().clone();
    assert!(
        cleaned.contains(&Some(outgoing_session_id.clone())),
        "outgoing {} not cleaned: {cleaned:?}",
        encode_node_utf8(&outgoing_session_id)
    );
}

#[tokio::test]
async fn cancelled_before_fork_returns_selected_user_text() {
    let harness = build_harness(false, true).await;
    harness.faux.set_responses(vec![
        pi_ai::providers::faux::faux_assistant_message("done", Default::default()).into(),
    ]);
    let session = harness.runtime.session();
    session
        .prompt("fork this user prompt", PromptOptions::default())
        .await
        .expect("prompt");
    let user_message = session
        .get_user_messages_for_forking()
        .into_iter()
        .next()
        .expect("user message");
    let session_file = session.session_file();

    let result = harness
        .runtime
        .fork(&user_message.entry_id, ForkPosition::Before, None)
        .await
        .expect("cancelled fork");

    assert!(result.cancelled);
    assert_eq!(result.selected_text, Some(user_message.text));
    assert_eq!(harness.runtime.session().session_file(), session_file);
}

#[tokio::test]
async fn fork_preserves_the_session_sandbox_override() {
    use pi_coding_agent::core::permissions::presets::{SandboxProfileName, SandboxProfileScope};

    pi_coding_agent::modes::interactive::theme::init_theme(Some(&"dark".into()), false).unwrap();
    for (position, first_entry) in [
        (ForkPosition::Before, true),
        (ForkPosition::Before, false),
        (ForkPosition::At, false),
    ] {
        for profile in [Some(SandboxProfileName::ReadOnly), None] {
            let harness = build_harness(false, false).await;
            harness.faux.set_responses(vec![
                faux_assistant_message("first", Default::default()).into(),
                faux_assistant_message("second", Default::default()).into(),
            ]);
            let session = harness.runtime.session();
            session.prompt("first prompt", PromptOptions::default()).await.unwrap();
            session.prompt("second prompt", PromptOptions::default()).await.unwrap();
            session
                .set_sandbox_profile(profile, SandboxProfileScope::Session)
                .unwrap();
            let expected = session.settings_manager().get_explicit_sandbox_profile();
            let source_id = session.session_manager().get_session_id().clone();
            let entry_id = if first_entry {
                session
                    .get_user_messages_for_forking()
                    .first()
                    .unwrap()
                    .entry_id
                    .clone()
            } else if position == ForkPosition::Before {
                session.get_user_messages_for_forking().last().unwrap().entry_id.clone()
            } else {
                session.session_manager().get_leaf_id().unwrap().clone()
            };
            harness.runtime.fork(&entry_id, position, None).await.unwrap();
            let fork = harness.runtime.session();
            assert_ne!(fork.session_manager().get_session_id(), &source_id);
            assert_eq!(
                fork.settings_manager().get_explicit_sandbox_profile(),
                expected,
                "position {position:?}, first entry {first_entry}"
            );
            assert_eq!(fork.settings_manager().get_session_sandbox_profile(), profile);
        }
    }
}
