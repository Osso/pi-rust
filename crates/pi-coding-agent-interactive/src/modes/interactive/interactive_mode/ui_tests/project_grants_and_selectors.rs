use super::*;

type GrantCalls = Arc<Mutex<Vec<(JsString, Value)>>>;

fn network_grant_fixture_response() -> Value {
    let destination = serde_json::json!({"kind":"host","host":"example.org"});
    serde_json::json!({"status":"ok","rules":[{"id":3,"destination":destination,"port":443,"protocol":"tcp"}]})
}

fn grant_fixture_response(fields: &Value, network_available: bool) -> Value {
    use serde_json::json;
    match (fields["source"].as_str(), fields["action"].as_str()) {
        (Some("broker"), Some("list")) => {
            json!({"status":"ok","grants":[{"scope":"mysql:prod","label":"Production","grantedAt":22}]})
        }
        (Some("network"), Some("list")) if network_available => network_grant_fixture_response(),
        (Some("network"), Some("list")) => json!({"status":"unavailable"}),
        (Some("broker"), Some("revoke")) => json!({"status":"ok","scopes":["mysql:prod"]}),
        (Some("network"), Some("revoke")) => json!({"status":"ok","removed":1}),
        _ => panic!("unexpected grant request {fields}"),
    }
}

async fn build_grants_mode(
    network_available: bool,
) -> (
    Rc<InteractiveMode>,
    Rc<RefCell<CaptureTerminal>>,
    tempfile::TempDir,
    GrantCalls,
) {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let observed = Arc::clone(&calls);
    let provider: crate::bundled_extensions::session_grants::GrantProvider = Arc::new(move |session, fields| {
        observed.lock().unwrap().push((session, fields.clone()));
        Box::pin(async move { Ok(grant_fixture_response(&fields, network_available)) })
    });
    let runtime = crate::core::extensions::create_extension_runtime();
    let factory: crate::core::extensions::ExtensionFactory = Arc::new(move |api| {
        let result = crate::bundled_extensions::session_grants::register_with_provider(api, Arc::clone(&provider));
        Box::pin(async move { result })
    });
    let extension = crate::core::extensions::load_extension_from_factory(
        factory,
        &"/tmp".into(),
        Arc::new(crate::core::event_bus::EventBusController::new()),
        runtime.clone(),
        &"/tmp/grants-extension".into(),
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
    let (mode, terminal, _faux, temp) = build_mode_with_loader(loader, None).await;
    (mode, terminal, temp, calls)
}

async fn exercise_grants_command(network_available: bool, navigation: &[&str], expected: Vec<Value>) {
    let (mode, terminal, _temp, calls) = build_grants_mode(network_available).await;
    let mut events = start(&mode).await;
    terminal.borrow_mut().send_input("/grants");
    mode.ui.process_events();
    terminal.borrow_mut().send_input("\r");
    mode.ui.process_events();
    let network_text = if network_available {
        "Revoke all grants"
    } else {
        "Network: not available"
    };
    let output = pump(&mode, &mut events, &terminal, |output| output.contains(network_text)).await;
    assert!(output.contains("Broker: mysql:prod (Production)"), "{output:?}");
    assert!(output.contains(network_text), "{output:?}");
    if network_available {
        assert!(output.contains("Network #3:"), "{output:?}");
    }
    for key in navigation {
        terminal.borrow_mut().send_input(key);
        mode.ui.process_events();
    }
    terminal.borrow_mut().send_input("\r");
    mode.ui.process_events();
    let output = pump(&mode, &mut events, &terminal, |output| {
        output.contains("Session grants revoked") && calls.lock().unwrap().len() == expected.len()
    })
    .await;
    assert!(output.contains("Session grants revoked"), "{output:?}");
    let calls = calls.lock().unwrap();
    assert_eq!(
        calls.iter().map(|(_, fields)| fields.clone()).collect::<Vec<_>>(),
        expected
    );
    assert!(
        calls
            .iter()
            .all(|(session, _)| session == mode.session().session_manager().get_session_id())
    );
}

#[tokio::test(flavor = "current_thread")]
async fn grants_command_lists_sources_and_revokes_selected_scope() {
    use serde_json::json;
    tokio::task::LocalSet::new()
        .run_until(exercise_grants_command(
            false,
            &[],
            vec![
                json!({"action":"list","source":"broker"}),
                json!({"action":"list","source":"network"}),
                json!({"action":"revoke","source":"broker","scope":"mysql:prod"}),
            ],
        ))
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn grants_command_revokes_all_sources() {
    use serde_json::json;
    let down = "\u{1b}[B";
    tokio::task::LocalSet::new()
        .run_until(exercise_grants_command(
            true,
            &[down, down, down, down],
            vec![
                json!({"action":"list","source":"broker"}),
                json!({"action":"list","source":"network"}),
                json!({"action":"revoke","source":"broker"}),
                json!({"action":"revoke","source":"network"}),
            ],
        ))
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn sandbox_selector_closes_when_project_save_is_rejected() {
    tokio::task::LocalSet::new()
        .run_until(async {
            init_dark_theme();
            let agent_dir = tempfile::tempdir().expect("agent dir");
            let cwd = tempfile::tempdir().expect("cwd");
            let settings = SettingsManager::create(
                &js_path(cwd.path()),
                Some(&js_path(agent_dir.path())),
                SettingsManagerCreateOptions {
                    project_trusted: Some(false),
                },
            )
            .expect("settings manager");
            let (mode, terminal, _faux, _temp) = build_mode_with_settings(
                StaticResourceLoader::new() as Arc<dyn crate::core::resource_loader::ResourceLoader>,
                None,
                settings,
            )
            .await;
            let mut events = start(&mode).await;
            pump(&mode, &mut events, &terminal, |output| output.contains("faux-1")).await;

            mode.show_sandbox_selector();
            pump(&mode, &mut events, &terminal, |output| {
                output.contains("Sandbox profiles")
            })
            .await;
            terminal.borrow_mut().send_input("\t");
            mode.ui.process_events();
            terminal.borrow_mut().send_input("\r");
            mode.ui.process_events();
            let output = pump(&mode, &mut events, &terminal, |output| {
                output.contains("Project is not trusted; refusing to write project settings")
            })
            .await;

            assert!(output.contains("Project is not trusted; refusing to write project settings"));
            let editor = JsString::join(mode.editor_container.borrow_mut().render(100), "\n");
            assert!(!editor.contains("Sandbox profiles"), "{editor:?}");
            assert!(!chat_text(&mode).contains("Saved sandbox profile"));
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn sandbox_selector_saves_profile_and_updates_bwrap_status() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            init_dark_theme();
            let agent_dir = tempfile::tempdir().expect("agent dir");
            let cwd = tempfile::tempdir().expect("cwd");
            let settings = SettingsManager::create(
                &js_path(cwd.path()),
                Some(&js_path(agent_dir.path())),
                SettingsManagerCreateOptions::default(),
            )
            .expect("settings manager");
            let (mode, terminal, _faux, _temp) = build_mode_with_settings(
                StaticResourceLoader::new() as Arc<dyn crate::core::resource_loader::ResourceLoader>,
                None,
                settings,
            )
            .await;
            let mut events = start(&mode).await;
            pump(&mode, &mut events, &terminal, |output| output.contains("faux-1")).await;

            mode.show_sandbox_selector();
            pump(&mode, &mut events, &terminal, |output| {
                output.contains("Sandbox profiles")
            })
            .await;
            terminal.borrow_mut().send_input("\u{1b}[B");
            mode.ui.process_events();
            terminal.borrow_mut().send_input("\r");
            mode.ui.process_events();
            let output = pump(&mode, &mut events, &terminal, |output| {
                output.contains("Saved sandbox profile full-access to global scope.")
            })
            .await;
            assert!(output.contains("Saved sandbox profile full-access to global scope."));

            let value = settings_file(&mode, agent_dir.path());
            assert_eq!(value.get("sandboxProfile"), Some(&serde_json::json!("full-access")));
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn approval_selector_closes_when_project_save_is_rejected() {
    tokio::task::LocalSet::new()
        .run_until(async {
            init_dark_theme();
            let agent_dir = tempfile::tempdir().expect("agent dir");
            let cwd = tempfile::tempdir().expect("cwd");
            let settings = SettingsManager::create(
                &js_path(cwd.path()),
                Some(&js_path(agent_dir.path())),
                SettingsManagerCreateOptions {
                    project_trusted: Some(false),
                },
            )
            .expect("settings manager");
            let (mode, terminal, _faux, _temp) = build_mode_with_settings(
                StaticResourceLoader::new() as Arc<dyn crate::core::resource_loader::ResourceLoader>,
                None,
                settings,
            )
            .await;
            let mut events = start(&mode).await;
            pump(&mode, &mut events, &terminal, |output| output.contains("faux-1")).await;

            mode.show_approval_selector();
            pump(&mode, &mut events, &terminal, |output| {
                output.contains("Approval presets")
            })
            .await;
            terminal.borrow_mut().send_input("\t");
            mode.ui.process_events();
            terminal.borrow_mut().send_input("\r");
            mode.ui.process_events();
            let output = pump(&mode, &mut events, &terminal, |output| {
                output.contains("Project is not trusted; refusing to write project settings")
            })
            .await;

            assert!(output.contains("Project is not trusted; refusing to write project settings"));
            let editor = JsString::join(mode.editor_container.borrow_mut().render(100), "\n");
            assert!(!editor.contains("Approval presets"), "{editor:?}");
            assert!(!chat_text(&mode).contains("Saved approval preset"));
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn approval_selector_saves_preset_and_reports_status() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            init_dark_theme();
            let agent_dir = tempfile::tempdir().expect("agent dir");
            let cwd = tempfile::tempdir().expect("cwd");
            let settings = SettingsManager::create(
                &js_path(cwd.path()),
                Some(&js_path(agent_dir.path())),
                SettingsManagerCreateOptions::default(),
            )
            .expect("settings manager");
            let (mode, terminal, _faux, _temp) = build_mode_with_settings(
                StaticResourceLoader::new() as Arc<dyn crate::core::resource_loader::ResourceLoader>,
                None,
                settings,
            )
            .await;
            let mut events = start(&mode).await;
            pump(&mode, &mut events, &terminal, |output| output.contains("faux-1")).await;

            mode.show_approval_selector();
            pump(&mode, &mut events, &terminal, |output| {
                output.contains("Approval presets")
            })
            .await;
            terminal.borrow_mut().send_input("\u{1b}[A");
            mode.ui.process_events();
            terminal.borrow_mut().send_input("\r");
            mode.ui.process_events();
            let output = pump(&mode, &mut events, &terminal, |output| {
                output.contains("Saved approval preset to global settings.")
            })
            .await;
            assert!(output.contains("Saved approval preset to global settings."));
            assert!(!output.contains("Restart pi"), "{output:?}");
            // The running session applies the saved preset at once.
            assert_eq!(
                mode.settings(SettingsManager::get_approval_policy),
                crate::core::permissions::policy::ApprovalPolicy::Never
            );

            let value = settings_file(&mode, agent_dir.path());
            assert_eq!(value.get("approvalPreset"), Some(&serde_json::json!("never-ask-deny")));
        })
        .await;
}
