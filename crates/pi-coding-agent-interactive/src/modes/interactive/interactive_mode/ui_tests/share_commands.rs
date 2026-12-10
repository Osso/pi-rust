use super::*;

#[test]
fn share_export_failure_message_matches_frozen_gist_error_text() {
    assert_eq!(
        InteractiveMode::share_failure_message(&JsString::from("HTML export failed")),
        JsString::from("Failed to create gist: HTML export failed")
    );
}

#[tokio::test(flavor = "current_thread")]
async fn share_command_reports_missing_gist_id_with_failure_prefix() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let temp = tempfile::tempdir().unwrap();
            let gh = temp.path().join("gh");
            write_transfer_program(
                &gh,
                "#!/bin/sh\nif [ \"$1\" = auth ]; then exit 0; fi\nprintf 'https://gist.github.com/alice/\\n'\n",
            );
            let (mode, _, _, _temp) = build_mode_with_persisted_session().await;
            let _events = start(&mode).await;
            mode.session().session_manager().persist_for_recovery().unwrap();
            mode.handle_share_command_with_program(&js_path(&gh)).await;
            assert!(chat_text(&mode).contains("Failed to create gist: Failed to parse gist ID from gh output"));
        })
        .await;
}

fn observe_share_export_loader(mode_id: usize, loader_observations: &Mutex<Vec<bool>>) {
    with_mode(mode_id, |mode| {
        let frame = pi_tui::utils::strip_terminal_sequences(JsString::join(
            mode.editor_container.borrow_mut().render(80),
            "\n",
        ));
        let focus = mode.ui.get_focused_component().unwrap();
        let loader_focused = !Rc::ptr_eq(&focus, &mode.editor_handle.borrow());
        let visible = frame.contains("Creating gist...") && loader_focused;
        loader_observations.lock().unwrap().push(visible);
        if visible {
            focus.borrow_mut().handle_input(&"\x1b".into());
        }
    })
    .unwrap();
}

async fn share_export_probe_loader(
    mode_id: Arc<std::sync::atomic::AtomicUsize>,
    loader_observations: Arc<Mutex<Vec<bool>>>,
) -> Arc<StaticResourceLoader> {
    use crate::core::extensions::types::ToolDefinition;

    let runtime = crate::core::extensions::create_extension_runtime();
    let factory: crate::core::extensions::ExtensionFactory = Arc::new(move |api| {
        let mode_id = Arc::clone(&mode_id);
        let loader_observations = Arc::clone(&loader_observations);
        api.register_tool(ToolDefinition {
            name: "share_probe".into(),
            label: "share probe".into(),
            description: "Observe the editor during HTML export".into(),
            parameters: serde_json::json!({"type":"object"}),
            prompt_snippet: None,
            prompt_guidelines: None,
            approval_required: None,
            approval_kind: None,
            render_shell: None,
            prepare_arguments: None,
            prepare_execution: None,
            execution_mode: None,
            execute: Arc::new(|_, _, _, _, _| Box::pin(async { Err(HandlerError::new("render-only fixture")) })),
            render_call: Some(Arc::new(move |_, _, _| {
                observe_share_export_loader(mode_id.load(Ordering::SeqCst), &loader_observations);
                Ok(component(Text::new("export probe", 0, 0)))
            })),
            render_result: None,
        })
        .unwrap();
        Box::pin(async { Ok(()) })
    });
    let extension = crate::core::extensions::load_extension_from_factory(
        factory,
        &"/tmp".into(),
        Arc::new(crate::core::event_bus::EventBusController::new()),
        runtime.clone(),
        &"/tmp/share-probe".into(),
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
async fn share_command_displays_and_cancels_loader_during_export() {
    tokio::task::LocalSet::new()
            .run_until(async {
                let temp = tempfile::tempdir().unwrap();
                let gh = temp.path().join("gh");
                let uploaded = temp.path().join("uploaded");
                write_transfer_program(&gh, &format!("#!/bin/sh\nif [ \"$1\" = auth ]; then exit 0; fi\nprintf uploaded > {:?}\nprintf 'https://gist.github.com/alice/abc123\\n'\n", uploaded));
                let mode_id = Arc::new(std::sync::atomic::AtomicUsize::new(0));
                let loader_observations = Arc::new(Mutex::new(Vec::new()));
                let loader = share_export_probe_loader(mode_id.clone(), loader_observations.clone()).await;
                let (mode, _, _, _temp) = build_mode_with_extra_providers(
                    loader, None, SettingsManager::in_memory(Default::default(), SettingsManagerCreateOptions::default()),
                    Vec::new(), serde_json::Map::new(), true, TestModeSetup::default(),
                ).await;
                mode_id.store(mode.ui_id.get(), Ordering::SeqCst);
                let _events = start(&mode).await;
                let session = mode.session();
                let call = pi_ai::providers::faux::faux_tool_call("share_probe", JsObject::new(), Some("call".into()));
                let assistant = faux_assistant_message(vec![call], Default::default());
                session.session_manager().append_message(AgentMessage::Assistant(Box::new(assistant))).unwrap();
                session.session_manager().persist_for_recovery().unwrap();
                let program = js_path(&gh);
                let signal = pi_js_compat::abort::AbortSignal::abort(None);
                let error = crate::core::share_gist::upload_session_gist(&session, &program, Some(&signal)).await.unwrap_err();
                assert_eq!(error.message, "Share cancelled");
                assert!(loader_observations.lock().unwrap().is_empty(), "pre-aborted shares must not start HTML export");

                mode.handle_share_command_with_program(&program).await;
                assert_eq!(*loader_observations.lock().unwrap(), [true], "HTML export must see the focused Creating gist loader");
                assert!(!uploaded.exists(), "cancelling during export must skip gh gist create");
                assert!(chat_text(&mode).contains("Share cancelled"));
                assert!(Rc::ptr_eq(&mode.ui.get_focused_component().unwrap(), &mode.editor_handle.borrow()));
            })
            .await;
}

/// Runs in a child with a private TMPDIR, so share tests in other processes cannot
/// make the leaked-directory check race.
#[cfg(unix)]
#[test]
fn share_command_creates_a_gist_and_reports_the_viewer_url() {
    let sandbox = tempfile::tempdir().unwrap();
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "modes::interactive::interactive_mode::ui_tests::share_commands::share_command_viewer_url_child",
            "--ignored",
            "--nocapture",
        ])
        .env("PI_SHARE_URL_CHILD", "1")
        .env("TMPDIR", sandbox.path())
        .output()
        .unwrap();
    assert!(
        output.status.success() && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
        "stdout {}\nstderr {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let leaked: Vec<_> = std::fs::read_dir(sandbox.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("pi-share-"))
        .collect();
    assert!(leaked.is_empty(), "share temp directories remain: {leaked:?}");
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "child process probe"]
async fn share_command_viewer_url_child() {
    if std::env::var_os("PI_SHARE_URL_CHILD").is_none() {
        return;
    }
    let local = tokio::task::LocalSet::new();
    local
            .run_until(async {
                let temp = tempfile::tempdir().expect("temp dir");
                let gh = temp.path().join("gh");
                std::fs::write(
                    &gh,
                    "#!/bin/sh\nif [ \"$1\" = \"auth\" ]; then exit 0; fi\nif [ \"$1\" = \"gist\" ]; then printf 'https://gist.github.com/alice/abc123\\n'; exit 0; fi\nexit 1\n",
                )
                .expect("gh script");
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755))
                        .expect("gh executable");
                }

                let (mode, terminal, _faux, _temp) = build_mode_with_persisted_session().await;
                let mut events = start(&mode).await;
                pump(&mode, &mut events, &terminal, |output| output.contains("faux-1")).await;
                mode.session()
                    .prompt("share-me", PromptOptions::default())
                    .await
                    .expect("session message");

                mode.handle_share_command_with_program(&JsString::from(&gh.display().to_string()))
                    .await;

                let rendered = pi_tui::utils::strip_terminal_sequences(
                    JsString::join(mode.chat_container.borrow_mut().render(200), "\n"),
                );
                assert!(
                    rendered.contains("Share URL: https://pi.dev/session/#abc123"),
                    "{rendered:?}"
                );
                assert!(
                    rendered.contains("Gist: https://gist.github.com/alice/abc123"),
                    "{rendered:?}"
                );
            })
            .await;
}

#[cfg(unix)]
#[tokio::test(flavor = "current_thread")]
async fn concurrent_share_commands_keep_exports_separate() {
    const CHILD: &str = "PI_CONCURRENT_SHARE_CHILD";
    if std::env::var_os(CHILD).is_none() {
        assert_concurrent_share_parent(CHILD);
        return;
    }

    tokio::task::LocalSet::new()
        .run_until(async {
            init_dark_theme();
            let gh = JsString::from(std::env::var("PI_SHARE_GH").unwrap());
            let (first, first_terminal, _first_faux, _first_temp) = build_mode_with_persisted_session().await;
            let (second, second_terminal, _second_faux, _second_temp) = build_mode_with_persisted_session().await;
            let mut first_events = start(&first).await;
            let mut second_events = start(&second).await;
            pump(&first, &mut first_events, &first_terminal, |output| {
                output.contains("faux-1")
            })
            .await;
            pump(&second, &mut second_events, &second_terminal, |output| {
                output.contains("faux-1")
            })
            .await;
            for (mode, message) in [(&first, "share-session-a"), (&second, "share-session-b")] {
                let session = mode.session();
                let mut manager = session.session_manager();
                manager
                    .append_message(pi_agent_core::agent::types::AgentMessage::User(
                        pi_ai::types::UserMessage {
                            role: pi_ai::types::UserRole::default(),
                            content: pi_ai::types::UserContent::Text(message.into()),
                            timestamp: 0.0,
                            input_source: None,
                            provider_native: None,
                        },
                    ))
                    .unwrap();
                manager.persist_for_recovery().unwrap();
                let (context, identities) = manager.build_session_context_with_identities();
                session
                    .agent()
                    .set_messages_with_identities(context.messages, identities)
                    .unwrap();
            }

            tokio::join!(
                first.handle_share_command_with_program(&gh),
                second.handle_share_command_with_program(&gh),
            );
            first.stop().unwrap();
            second.stop().unwrap();
        })
        .await;
}

#[cfg(unix)]
fn assert_concurrent_share_parent(child_env: &str) {
    let sandbox = tempfile::tempdir().unwrap();
    let gh = sandbox.path().join("gh");
    let uploads = sandbox.path().join("uploads.jsonl");
    std::fs::write(
            &gh,
            "#!/usr/bin/env python3\nimport base64, json, os, sys, time\nif sys.argv[1:3] == ['auth', 'status']:\n    raise SystemExit(0)\ntime.sleep(0.3)\npath = sys.argv[4]\ntry:\n    with open(path, encoding='utf-8') as source:\n        html = source.read()\n    encoded = html.split('<script id=\\\"session-data\\\" type=\\\"application/json\\\">', 1)[1].split('</script>', 1)[0]\n    data = base64.b64decode(encoded).decode('utf-8')\n    record = {'path': path, 'length': len(html), 'markers': [marker for marker in ('share-session-a', 'share-session-b') if marker in data]}\nexcept OSError as error:\n    record = {'path': path, 'error': str(error)}\nwith open(os.environ['PI_SHARE_UPLOADS'], 'a', encoding='utf-8') as output:\n    output.write(json.dumps(record) + '\\n')\nprint('https://gist.github.com/alice/id')\n",
        )
        .unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o700)).unwrap();
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "modes::interactive::interactive_mode::ui_tests::share_commands::concurrent_share_commands_keep_exports_separate",
            "--nocapture",
        ])
        .env(child_env, "1")
        .env("TMPDIR", sandbox.path())
        .env("PI_SHARE_GH", &gh)
        .env("PI_SHARE_UPLOADS", &uploads)
        .output()
        .unwrap();
    assert!(
        child.status.success(),
        "child stdout: {}\\nchild stderr: {}",
        String::from_utf8_lossy(&child.stdout),
        String::from_utf8_lossy(&child.stderr)
    );
    let uploaded: Vec<serde_json::Value> = std::fs::read_to_string(&uploads)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_separate_share_exports(&uploaded);
    let mut leftovers: Vec<_> = std::fs::read_dir(sandbox.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    leftovers.sort();
    assert_eq!(leftovers, ["gh", "uploads.jsonl"]);
}

#[cfg(unix)]
fn assert_separate_share_exports(uploaded: &[serde_json::Value]) {
    let mut paths: Vec<_> = uploaded
        .iter()
        .map(|record| record["path"].as_str().unwrap().to_owned())
        .collect();
    paths.sort();
    assert_eq!(paths.len(), 2, "{uploaded:?}");
    assert_ne!(paths[0], paths[1], "each share uses its own export path: {uploaded:?}");
    assert!(
        uploaded.iter().all(|record| {
            record["length"].as_u64().is_some_and(|length| length > 0) && record.get("error").is_none()
        }),
        "{uploaded:?}"
    );
    let mut markers: Vec<Vec<String>> = uploaded
        .iter()
        .map(|record| serde_json::from_value(record["markers"].clone()).unwrap())
        .collect();
    markers.sort();
    assert_eq!(
        markers,
        vec![vec!["share-session-a".to_owned()], vec!["share-session-b".to_owned()]],
        "each gist must read its own session export: {uploaded:?}"
    );
}
