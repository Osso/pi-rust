use super::*;

#[tokio::test(start_paused = true)]
async fn restriction_timeout_and_abort_restore_tools_and_reset_for_a_new_human_retry() {
    for (operative, timeout) in [(false, false), (false, true), (true, false), (true, true)] {
        let requests = Arc::new(AtomicUsize::new(0));
        let count = requests.clone();
        let fixture = fixture_with_restriction_requester(
            Arc::new(move |_| {
                count.fetch_add(1, Ordering::SeqCst);
                Box::pin(async { Ok(restriction_advisory_reply()) })
            }),
            Some(1000.0),
        )
        .await;
        let retry_starts = Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = retry_starts.clone();
        let retry_ends = Arc::new(AtomicUsize::new(0));
        let endings = retry_ends.clone();
        fixture.session.subscribe(Arc::new(move |event| match event {
            AgentSessionEvent::AutoRetryStart(event) => sink.lock().unwrap().push(event.error_message.clone()),
            AgentSessionEvent::AutoRetryEnd(_) => {
                endings.fetch_add(1, Ordering::SeqCst);
            }
            _ => {}
        }));
        let mut responses = vec![restriction_response().into()];
        if operative {
            responses.push(restriction_allowed_validation().into());
        }
        responses.push(pending_response());
        responses.push(faux_assistant_message("Never replayed", Default::default()).into());
        fixture.faux.set_responses(responses);
        let session = fixture.session.clone();
        let task = tokio::spawn(async move { session.prompt(RESTRICTION_ORIGINAL, Default::default()).await });
        let calls = if operative { 3 } else { 2 };
        wait_for_faux_calls(&fixture, calls).await;
        assert_eq!(
            fixture.session.get_active_tool_names(),
            if operative { vec!["echo".to_owned()] } else { vec![] }
        );
        if timeout {
            tokio::time::advance(std::time::Duration::from_millis(1000)).await;
        } else {
            fixture.session.abort().await.unwrap();
        }
        let result = task.await.unwrap();
        if timeout {
            assert_eq!(
                result.unwrap_err().message(),
                "Main session thinking phase exceeded 20 minutes"
            );
        } else {
            result.unwrap();
        }
        assert_eq!(fixture.faux.state().lock().unwrap().call_count, calls);
        assert_eq!(fixture.faux.get_pending_response_count(), 1);
        assert_eq!(fixture.session.get_active_tool_names(), vec!["echo".to_owned()]);
        assert!(retry_starts.lock().unwrap().is_empty());
        assert_eq!(retry_ends.load(Ordering::SeqCst), 0);
        fixture.faux.set_responses(vec![
            faux_assistant_message(
                "",
                FauxAssistantMessageOptions {
                    stop_reason: Some(pi_ai::StopReason::Error),
                    error_message: Some("overloaded_error".into()),
                    ..Default::default()
                },
            )
            .into(),
            faux_assistant_message("Fresh request done", Default::default()).into(),
        ]);
        fixture
            .session
            .prompt("Explain filename extensions", Default::default())
            .await
            .unwrap();
        assert_eq!(fixture.faux.state().lock().unwrap().call_count, calls + 2);
        assert_eq!(requests.load(Ordering::SeqCst), 1);
        assert_eq!(*retry_starts.lock().unwrap(), vec![JsString::from("overloaded_error")]);
        fixture.session.dispose();
    }
}

#[tokio::test]
async fn restriction_discards_late_validation_without_overwriting_new_tool_selection() {
    for change in ["abort", "toolsEmpty", "toolsSame", "messages", "model", "reserve"] {
        let fixture = fixture_with_restriction_requester(
            Arc::new(|_| Box::pin(async { Ok(restriction_advisory_reply()) })),
            None,
        )
        .await;
        let entered = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        let started = entered.clone();
        let released = release.clone();
        fixture.faux.set_responses(vec![
            restriction_response().into(),
            pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(move |context, _options, _state, _model| {
                assert!(
                    context.tools.unwrap_or_default().is_empty(),
                    "validation must remain tool-free"
                );
                let started = started.clone();
                let released = released.clone();
                Box::pin(async move {
                    started.notify_one();
                    released.notified().await;
                    Ok(restriction_allowed_validation())
                })
            })),
            faux_assistant_message("Must stay queued", Default::default()).into(),
        ]);
        let session = fixture.session.clone();
        let task = tokio::spawn(async move { session.prompt(RESTRICTION_ORIGINAL, Default::default()).await });
        entered.notified().await;
        assert!(fixture.session.get_active_tool_names().is_empty());
        let mut reservation = None;
        match change {
            "abort" => {
                fixture.session.abort().await.unwrap();
            }
            "toolsEmpty" => fixture.session.set_active_tools_by_name(&[]).unwrap(),
            "toolsSame" => fixture.session.set_active_tools_by_name(&["echo".to_owned()]).unwrap(),
            "messages" => fixture.session.agent().set_messages(fixture.session.messages()),
            "model" => fixture.session.agent().set_model(fixture.session.agent().model()),
            "reserve" => {
                reservation = Some(fixture.session.reserve_external_user_input());
            }
            _ => unreachable!(),
        }
        release.notify_one();
        task.await.unwrap().unwrap();
        assert_eq!(fixture.faux.state().lock().unwrap().call_count, 2, "{change}");
        assert_eq!(fixture.faux.get_pending_response_count(), 1, "{change}");
        assert_eq!(
            fixture.session.get_active_tool_names(),
            if change == "toolsEmpty" {
                vec![]
            } else {
                vec!["echo".to_owned()]
            },
            "{change}"
        );
        drop(reservation);
        fixture.session.dispose();
    }
}

#[tokio::test]
async fn disposed_sdk_session_is_released_after_its_last_handle_drops() {
    let temp_dir = tempfile::tempdir().expect("temp dir");
    let faux = faux_provider(RegisterFauxProviderOptions::default());
    let cwd = JsString::from(temp_dir.path().display().to_string());
    let settings_manager = Arc::new(std::sync::Mutex::new(SettingsManager::in_memory(
        serde_json::from_value(json!({})).unwrap(),
        SettingsManagerCreateOptions::default(),
    )));
    let settings_probe = Arc::downgrade(&settings_manager);
    let session =
        pi_coding_agent::core::sdk::create_agent_session(pi_coding_agent::core::sdk::CreateAgentSessionOptions {
            no_supervisor: Some(true),
            cwd: Some(cwd.clone()),
            agent_dir: Some(cwd),
            model: Some(faux.get_model(None).expect("faux model")),
            thinking_level: Some(ThinkingLevel::Off),
            resource_loader: Some(pi_coding_agent::core::resource_loader::StaticResourceLoader::new()),
            session_manager: Some(SessionManager::in_memory(None, None).expect("in-memory session")),
            settings_manager: Some(settings_manager),
            control_db_path: Some(JsString::from(temp_dir.path().join("control.db").display().to_string())),
            ..Default::default()
        })
        .await
        .expect("SDK session")
        .session;

    session.dispose();
    drop(session);
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;

    assert!(
        settings_probe.upgrade().is_none(),
        "the disposed session (and its settings) must not be kept alive by its own agent"
    );
}
