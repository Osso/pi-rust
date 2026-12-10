use super::*;

#[tokio::test(flavor = "current_thread")]
async fn session_transition_stops_outgoing_working_loader() {
    tokio::task::LocalSet::new()
        .run_until(exercise_session_transition_stops_outgoing_working_loader())
        .await;
}

async fn exercise_session_transition_stops_outgoing_working_loader() {
    let mut observations = Vec::new();
    for resume in [false, true] {
        let switch_entered = Arc::new(tokio::sync::Notify::new());
        let switch_release = Arc::new(tokio::sync::Notify::new());
        let loader = held_session_switch_loader(switch_entered.clone(), switch_release.clone()).await;
        let (mode, terminal, faux, temp) = build_mode_with_loader(loader, None).await;
        let mut events = start(&mode).await;
        let model_entered = Arc::new(tokio::sync::Notify::new());
        let model_release = Arc::new(tokio::sync::Notify::new());
        faux.set_responses(vec![pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new({
            let entered = model_entered.clone();
            let release = model_release.clone();
            move |_, _, _, _| {
                let entered = entered.clone();
                let release = release.clone();
                Box::pin(async move {
                    entered.notify_one();
                    release.notified().await;
                    Ok(faux_assistant_message("outgoing response", Default::default()))
                })
            }
        }))]);
        let outgoing = mode.session();
        let outgoing_id = outgoing.session_id();
        let ctx = outgoing.extension_runner().create_command_context();
        let prompt =
            tokio::task::spawn_local(async move { outgoing.prompt("start working", PromptOptions::default()).await });
        tokio::time::timeout(Duration::from_secs(5), model_entered.notified())
            .await
            .unwrap();
        pump(&mode, &mut events, &terminal, |_| {
            status_text(&mode).contains("Thinking...")
        })
        .await;
        assert!(mode.session().is_streaming());
        let working_loader = mode.loading_animation.borrow().as_ref().unwrap().clone();
        assert_eq!(working_loader_state(&mode, &working_loader), (false, false, false));

        let transition = if resume {
            let target = write_resume_test_session(&mode.cwd(), &js_path(&temp.path().join("targets")), false);
            ctx.switch_session(target, None)
        } else {
            ctx.new_session(None)
        };
        let transition = tokio::task::spawn_local(transition);
        mode.handle_ui_requests().await;
        tokio::time::timeout(Duration::from_secs(5), switch_entered.notified())
            .await
            .unwrap();
        assert_eq!(mode.session().session_id(), outgoing_id);
        let before = working_loader_state(&mode, &working_loader);
        switch_release.notify_one();
        pump(&mode, &mut events, &terminal, |_| transition.is_finished()).await;
        assert!(!transition.await.unwrap().unwrap().cancelled);
        assert_ne!(mode.session().session_id(), outgoing_id);
        assert!(!mode.session().is_streaming());
        let after = working_loader_state(&mode, &working_loader);
        observations.push((if resume { "resume" } else { "new" }, before, after));

        model_release.notify_one();
        let _outgoing_result = tokio::time::timeout(Duration::from_secs(5), prompt)
            .await
            .unwrap()
            .unwrap();
        mode.stop().unwrap();
    }
    let cleared = (true, true, true);
    assert_eq!(
        observations,
        [("new", cleared, cleared), ("resume", cleared, cleared)],
        "status empty, loader stopped, reference cleared, before and after transition"
    );
}

fn working_loader_state(mode: &Rc<InteractiveMode>, loader: &ComponentRef) -> (bool, bool, bool) {
    let running = loader
        .borrow_mut()
        .as_any_mut()
        .unwrap()
        .downcast_ref::<Loader>()
        .unwrap()
        .is_running();
    (
        status_text(mode).trim().is_empty(),
        !running,
        mode.loading_animation.borrow().is_none(),
    )
}

async fn held_session_switch_loader(
    entered: Arc<tokio::sync::Notify>,
    release: Arc<tokio::sync::Notify>,
) -> Arc<StaticResourceLoader> {
    use crate::core::extensions::{ExtensionContext, SessionBeforeSwitchEvent, SessionBeforeSwitchResult};
    let runtime = crate::core::extensions::create_extension_runtime();
    let factory: crate::core::extensions::ExtensionFactory = Arc::new(move |api| {
        let entered = entered.clone();
        let release = release.clone();
        api.on_session_before_switch(
            move |_: SessionBeforeSwitchEvent,
                  _: ExtensionContext|
                  -> BoxFuture<'static, Result<Option<SessionBeforeSwitchResult>, HandlerError>> {
                let entered = entered.clone();
                let release = release.clone();
                Box::pin(async move {
                    entered.notify_one();
                    release.notified().await;
                    Ok(None)
                })
            },
        )
        .unwrap();
        Box::pin(async { Ok(()) })
    });
    let extension = crate::core::extensions::load_extension_from_factory(
        factory,
        &"/tmp".into(),
        Arc::new(crate::core::event_bus::EventBusController::new()),
        runtime.clone(),
        &"/tmp/held-session-switch".into(),
    )
    .await
    .unwrap();
    Arc::new(StaticResourceLoader {
        extensions: Some(crate::core::extensions::LoadExtensionsResult {
            extensions: vec![extension],
            errors: Vec::new(),
            runtime,
        }),
        ..Default::default()
    })
}

#[tokio::test(flavor = "current_thread")]
async fn resume_selector_switches_to_the_selected_session() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let (mode, terminal, _faux, _temp) = build_mode().await;
            let mut events = start(&mode).await;
            pump(&mode, &mut events, &terminal, |output| output.contains("faux-1")).await;

            let session = mode.session();
            let cwd = session.cwd().to_owned();
            let session_dir = tempfile::tempdir().expect("session dir").keep();
            let session_dir = session_dir.display().to_string();
            {
                let mut manager = session.session_manager();
                let control_db = manager.get_metadata_control_db_path().cloned();
                let mut replacement =
                    SessionManager::create(&cwd, Some(&JsString::from(&session_dir)), None).expect("persisted manager");
                replacement
                    .set_metadata_control_db_path(control_db.as_ref(), Default::default())
                    .expect("metadata binding");
                *manager = replacement;
            }
            let mut target =
                SessionManager::create(&cwd, Some(&JsString::from(&session_dir)), None).expect("target session");
            target
                .append_message(pi_agent_core::agent::types::AgentMessage::User(
                    pi_ai::types::UserMessage {
                        role: pi_ai::types::UserRole::Tag,
                        content: pi_ai::types::UserContent::Text("resume target prompt".into()),
                        input_source: None,
                        provider_native: None,
                        timestamp: 1.0,
                    },
                ))
                .expect("append message");
            target.persist_for_recovery().expect("persist target session");
            let target_id = target.get_session_id().to_owned();
            let target_file = target.get_session_file().expect("target file");
            assert!(exists_sync(target_file));

            terminal.borrow_mut().send_input("/resume");
            mode.ui.process_events();
            terminal.borrow_mut().send_input("\r");
            mode.ui.process_events();
            pump(&mode, &mut events, &terminal, |output| {
                output.contains("Resume Session")
            })
            .await;
            let mut ready = false;
            for _ in 0..200 {
                mode.ui.process_events();
                mode.ui.flush_pending().unwrap();
                mode.handle_ui_requests().await;
                ready = mode.active_session_selector.borrow().as_ref().is_some_and(|selector| {
                    selector
                        .try_lock()
                        .is_ok_and(|selector| selector.session_list().borrow().get_selected_session_path().is_some())
                });
                if ready {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            assert!(ready, "session selector must list the target session");

            let selector = mode.active_session_selector.borrow().clone();
            if let Some(selector) = selector {
                selector.lock().await.handle_input(&JsString::from("\r"));
            }
            let output = pump(&mode, &mut events, &terminal, |output| {
                output.contains("Resumed session")
            })
            .await;
            assert!(output.contains("Resumed session"));
            assert_eq!(mode.session().session_id(), target_id);
        })
        .await;
}

async fn default_footer_loader_with_held_resume_start(
    entered: Arc<tokio::sync::Notify>,
    release: Arc<tokio::sync::Notify>,
) -> Arc<StaticResourceLoader> {
    use crate::core::extensions::{
        ExtensionContext, ExtensionFactory, LoadExtensionsResult, SessionStartEvent, SessionStartReason,
        create_extension_runtime, load_extension_from_factory,
    };
    use pi_coding_agent_extensions::bundled_extensions::default_footer::default_footer_extension;

    let factory: ExtensionFactory = Arc::new(move |api| {
        let entered = entered.clone();
        let release = release.clone();
        let result = api.on_session_start(move |event: SessionStartEvent, _ctx: ExtensionContext| {
            let entered = entered.clone();
            let release = release.clone();
            Box::pin(async move {
                if event.reason == SessionStartReason::Resume {
                    entered.notify_one();
                    release.notified().await;
                }
                Ok(None)
            }) as BoxFuture<'static, Result<Option<()>, HandlerError>>
        });
        Box::pin(std::future::ready(
            result
                .map_err(HandlerError::new)
                .and_then(|()| default_footer_extension(api, &Default::default())),
        ))
    });
    let runtime = create_extension_runtime();
    let extension = load_extension_from_factory(
        factory,
        &"/tmp".into(),
        Arc::new(crate::core::event_bus::EventBusController::new()),
        runtime.clone(),
        &"<first-party:default-footer>".into(),
    )
    .await
    .unwrap();
    Arc::new(StaticResourceLoader {
        extensions: Some(LoadExtensionsResult {
            extensions: vec![extension],
            errors: Vec::new(),
            runtime,
        }),
        ..Default::default()
    })
}

fn write_resume_footer_target(cwd: &JsString, session_dir: &JsString) -> JsString {
    let mut target = SessionManager::create(cwd, Some(session_dir), None).unwrap();
    target
        .append_message(AgentMessage::User(pi_ai::types::UserMessage {
            role: pi_ai::types::UserRole::Tag,
            content: pi_ai::types::UserContent::Text("footer target request".into()),
            input_source: None,
            provider_native: None,
            timestamp: 1.0,
        }))
        .unwrap();
    let mut reply = faux_assistant_message("footer target reply", Default::default());
    reply.usage.input = 700.0;
    reply.usage.output = 100.0;
    reply.usage.total_tokens = 800.0;
    reply.usage.cost.total = 0.012;
    target.append_message(AgentMessage::Assistant(Box::new(reply))).unwrap();
    target.persist_for_recovery().unwrap();
    target.get_session_file().unwrap().clone()
}

#[tokio::test(flavor = "current_thread")]
async fn resume_never_renders_core_stats_between_default_footers() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let entered = Arc::new(tokio::sync::Notify::new());
            let release = Arc::new(tokio::sync::Notify::new());
            let loader = default_footer_loader_with_held_resume_start(entered.clone(), release.clone()).await;
            let (mode, terminal, _faux, temp) = build_mode_with_loader(loader, None).await;
            let _events = start_ui(&mode).await;
            mode.handle_ui_requests().await;
            mode.ui.flush_pending_renders().unwrap();
            let before_resume = terminal.borrow().output().to_utf8_lossy();
            assert!(
                before_resume.contains("ctx "),
                "initial default footer missing: {before_resume:?}"
            );

            let target = write_resume_footer_target(&mode.cwd(), &js_path(&temp.path().join("targets")));
            terminal.borrow_mut().writes.clear();
            let resume = tokio::task::spawn_local({
                let mode = mode.clone();
                async move { mode.handle_resume_session(&target, None).await.unwrap() }
            });
            tokio::time::timeout(Duration::from_secs(5), entered.notified())
                .await
                .expect("resumed session started binding extensions");
            mode.ui.flush_pending_renders().unwrap();
            assert!(terminal.borrow().output().contains("footer target reply"));

            release.notify_one();
            let result = tokio::time::timeout(Duration::from_secs(5), resume)
                .await
                .unwrap()
                .unwrap();
            assert!(!result.cancelled);
            mode.handle_ui_requests().await;
            mode.ui.flush_pending_renders().unwrap();
            let frames = terminal.borrow().output().to_utf8_lossy();
            assert!(
                frames.contains("cost $0.01 ctx"),
                "destination footer missing: {frames:?}"
            );
            assert!(
                !frames.contains("(auto)") && !frames.contains("↑700") && !frames.contains("↓100"),
                "terminal drew core footer stats during resume: {frames:?}"
            );

            terminal.borrow_mut().writes.clear();
            mode.ui_context().set_default_footer(None);
            mode.handle_ui_requests().await;
            mode.ui.flush_pending_renders().unwrap();
            let after_removal = terminal.borrow().output().to_utf8_lossy();
            assert!(
                after_removal.contains("↑700 ↓100") && after_removal.contains("(auto)"),
                "{after_removal:?}"
            );
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn login_options_exclude_removed_providers_without_removing_saved_credentials() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let session = mode.session();
            let registry = session.model_registry();
            let saved_key = pi_js_compat::js_json!({"type": "api_key", "key": "saved-fixture"});
            let saved_oauth = pi_js_compat::js_json!({
                "type": "oauth", "access": "saved-access", "refresh": "saved-refresh", "expires": 9999999999999_f64
            });
            let credentials = [
                ("amazon-bedrock", &saved_key, LoginAuthType::ApiKey),
                ("azure-openai-responses", &saved_key, LoginAuthType::ApiKey),
                ("github-copilot", &saved_oauth, LoginAuthType::Oauth),
                ("mistral", &saved_key, LoginAuthType::ApiKey),
            ];
            for (provider, credential, _) in credentials {
                registry.auth_storage().set(provider, credential.clone()).unwrap();
            }

            let login = get_login_provider_options(registry, None);
            assert!(login.iter().any(|option| option.id == "openai"));
            let logout = get_logout_provider_options(registry).unwrap();
            for (provider, credential, auth_type) in credentials {
                assert!(!login.iter().any(|option| option.id == provider), "{provider}");
                assert!(
                    logout
                        .iter()
                        .any(|option| option.id == provider && option.auth_type == auth_type),
                    "{provider}"
                );
                assert_eq!(registry.auth_storage().get(provider).as_ref(), Some(credential));
            }
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn logout_selector_removes_the_stored_api_key() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let (mode, terminal, _faux, _temp) = build_mode().await;
            let mut events = start(&mode).await;
            pump(&mode, &mut events, &terminal, |output| output.contains("faux-1")).await;

            terminal.borrow_mut().send_input("/logout");
            mode.ui.process_events();
            terminal.borrow_mut().send_input("\r");
            mode.ui.process_events();
            pump(&mode, &mut events, &terminal, |output| output.contains("faux")).await;

            terminal.borrow_mut().send_input("\r");
            mode.ui.process_events();
            let output = pump(&mode, &mut events, &terminal, |output| {
                output.contains("Removed stored API key for faux.")
            })
            .await;
            assert!(output.contains("Removed stored API key for faux."));
            assert!(!mode.session().auth_storage().has("faux"));
        })
        .await;
}
