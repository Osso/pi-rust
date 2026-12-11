use super::*;

#[tokio::test(flavor = "current_thread")]
async fn new_command_confirms_the_new_session_like_frozen() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            mode.submit(JsString::from("/new")).await.unwrap();
            let chat =
                crate::utils::ansi::strip_ansi(&JsString::join(mode.chat_container.borrow_mut().render(80), "\n"));
            assert!(chat.contains("\u{2713} New session started"), "{chat:?}");
            assert_eq!(mode.editor().borrow().get_text().unwrap(), "");
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn new_command_keeps_output_rendered_by_the_session_rebind() {
    tokio::task::LocalSet::new()
        .run_until(exercise_new_command_keeps_output_rendered_by_the_session_rebind())
        .await;
}

fn append_new_session_fixture_output(mode_id: usize) {
    with_mode(mode_id, |mode| {
        mode.chat_container
            .borrow_mut()
            .add_child(component(Text::new("extension new-session message", 0, 0)));
    })
    .expect("session_start runs on live UI owner");
}

async fn exercise_new_command_keeps_output_rendered_by_the_session_rebind() {
    let mode_id = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let loader = new_session_output_loader(mode_id.clone()).await;
    let (mode, _terminal, _faux, _temp) = build_mode_with_loader(loader, None).await;
    mode_id.store(mode.ui_id.get(), Ordering::SeqCst);
    let _events = start(&mode).await;
    mode.submit(JsString::from("/new")).await.unwrap();
    let chat = crate::utils::ansi::strip_ansi(&JsString::join(mode.chat_container.borrow_mut().render(80), "\n"));
    // Append the clear notice only after the rebind renders the new session.
    assert!(chat.contains("extension new-session message"), "{chat:?}");
    assert!(chat.contains("\u{2713} New session started"), "{chat:?}");
    mode.stop().unwrap();
}

async fn new_session_output_loader(mode_id: Arc<std::sync::atomic::AtomicUsize>) -> Arc<StaticResourceLoader> {
    let factory: crate::core::extensions::ExtensionFactory = Arc::new(move |api| {
        let mode_id = mode_id.clone();
        api.on_session_start(
            move |event: crate::core::extensions::SessionStartEvent,
                  _: crate::core::extensions::ExtensionContext|
                  -> crate::core::extensions::BoxFuture<'static, Result<Option<()>, HandlerError>> {
                if event.reason == crate::core::extensions::SessionStartReason::New {
                    append_new_session_fixture_output(mode_id.load(Ordering::SeqCst));
                }
                Box::pin(async { Ok(None) })
            },
        )
        .unwrap();
        Box::pin(async { Ok(()) })
    });
    single_extension_loader(factory, "/tmp/new-session-output").await
}

#[tokio::test(flavor = "current_thread")]
async fn compact_keeps_a_draft_typed_while_compaction_runs_like_frozen() {
    tokio::task::LocalSet::new()
        .run_until(exercise_compact_keeps_a_draft_typed_while_compaction_runs_like_frozen())
        .await;
}

async fn exercise_compact_keeps_a_draft_typed_while_compaction_runs_like_frozen() {
    let gate = NotifyGate::new();
    let loader = held_compaction_loader(gate.clone()).await;
    let (mode, _terminal, _faux, _temp) = build_mode_with_loader(loader, None).await;

    mode.editor()
        .borrow_mut()
        .set_text(&JsString::from("/compact"))
        .unwrap();
    let submit_mode = Rc::clone(&mode);
    let submission = tokio::task::spawn_local(async move { submit_mode.submit(JsString::from("/compact")).await });
    gate.wait_entered().await;
    mode.editor()
        .borrow_mut()
        .set_text(&JsString::from("investigate the next step"))
        .unwrap();
    gate.release.notify_one();
    tokio::time::timeout(Duration::from_secs(10), submission)
        .await
        .expect("compaction submit should finish")
        .expect("submit task")
        .unwrap();

    assert_eq!(mode.editor().borrow().get_text().unwrap(), "investigate the next step");
}

async fn held_compaction_loader(gate: NotifyGate) -> Arc<StaticResourceLoader> {
    use crate::core::extensions::{SessionCompactionSourceEvent, SessionCompactionSourceResult};
    let factory: crate::core::extensions::ExtensionFactory = Arc::new(move |api| {
        let gate = gate.clone();
        api.on_session_compaction_source(
            move |_: SessionCompactionSourceEvent,
                  _: crate::core::extensions::ExtensionContext|
                  -> crate::core::extensions::BoxFuture<
                'static,
                Result<Option<SessionCompactionSourceResult>, HandlerError>,
            > {
                let gate = gate.clone();
                Box::pin(async move {
                    gate.hold().await;
                    Ok(None)
                })
            },
        )
        .unwrap();
        Box::pin(async { Ok(()) })
    });
    single_extension_loader(factory, "/tmp/held-compaction").await
}

#[tokio::test(flavor = "current_thread")]
async fn builtin_command_separators_normalize_before_dispatch_and_keep_history_raw() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let _events = start_ui(&mode).await;

            mode.submit(JsString::from("/name\nRelease notes")).await.unwrap();
            assert_eq!(
                mode.session().session_manager().get_session_name(),
                Some(JsString::from("Release notes"))
            );
            assert_eq!(
                mode.default_editor.borrow().get_history(),
                vec![JsString::from("/name\nRelease notes")]
            );

            mode.submit(JsString::from("/name\tPatch notes")).await.unwrap();
            assert_eq!(
                mode.session().session_manager().get_session_name(),
                Some(JsString::from("Patch notes"))
            );
            assert_eq!(
                mode.default_editor.borrow().get_history(),
                vec![
                    JsString::from("/name\tPatch notes"),
                    JsString::from("/name\nRelease notes"),
                ]
            );

            mode.submit(JsString::from("/example\targs")).await.unwrap();
            assert_eq!(take_test_user_inputs(&mode), vec![JsString::from("/example\targs")]);
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn renders_startup_screen_and_prompt_submission() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let (mode, terminal, _faux, _temp) = build_mode().await;
            let mut events = start(&mode).await;
            let output = pump(&mode, &mut events, &terminal, |output| output.contains("faux-1")).await;
            assert!(output.contains("faux-1"));

            terminal.borrow_mut().send_input("hi");
            mode.ui.process_events();
            assert_eq!(mode.editor().borrow().get_text().unwrap(), "hi");
            terminal.borrow_mut().send_input("\r");
            mode.ui.process_events();
            assert!(
                !mode.actions.borrow().is_empty(),
                "submit action must be queued after Enter"
            );
            let output = pump(&mode, &mut events, &terminal, |output| {
                output.contains("hello from faux")
            })
            .await;
            assert!(
                !mode.session().messages().is_empty(),
                "session must contain the prompt and response"
            );
            assert!(output.contains("hello from faux"));
            assert!(output.contains("hi"));
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn loaded_resources_show_context_rules_and_skills() {
    tokio::task::LocalSet::new()
        .run_until(exercise_loaded_resources_show_context_rules_and_skills())
        .await;
}

async fn exercise_loaded_resources_show_context_rules_and_skills() {
    let (mode, _terminal, _faux, _temp) = build_mode_with_loader(context_rules_and_skill_loader(), None).await;
    let _events = start(&mode).await;
    mode.show_loaded_resources(false, false).unwrap();
    let rendered = pi_tui::utils::strip_terminal_sequences(JsString::join(
        mode.loaded_resources_container.borrow_mut().render(220),
        "\n",
    ));
    for expected in [
        "[Context]",
        "AGENTS.md",
        "[User Rules]",
        "01-identity.md",
        "[Skills]",
        "commit",
    ] {
        assert!(rendered.contains(expected), "{rendered:?}");
    }
}

fn context_rules_and_skill_loader() -> Arc<dyn crate::core::resource_loader::ResourceLoader> {
    Arc::new(StaticResourceLoader {
        skills: crate::core::resource_loader::LoadedSkills {
            skills: vec![commit_skill()],
            diagnostics: Vec::new(),
        },
        agents_files: crate::core::resource_loader::LoadedAgentsFiles {
            agents_files: vec![crate::core::system_prompt::ContextFile {
                path: JsString::from("/tmp/project/AGENTS.md"),
                content: JsString::default(),
            }],
        },
        rules_files: crate::core::resource_loader::LoadedRulesFiles {
            rules_files: vec![crate::core::resource_loader::RuleFile {
                path: JsString::from("/tmp/rules/01-identity.md"),
                content: JsString::default(),
            }],
        },
        ..StaticResourceLoader::default()
    })
}

fn commit_skill() -> crate::core::skills::Skill {
    crate::core::skills::Skill {
        name: JsString::from("commit"),
        description: JsString::from("commit work"),
        file_path: JsString::from("/tmp/skill/SKILL.md"),
        base_dir: JsString::from("/tmp/skill"),
        source_info: crate::core::source_info::SourceInfo {
            path: JsString::from("/tmp/skill/SKILL.md"),
            source: JsString::from("local"),
            scope: crate::core::source_info::SourceScope::Project,
            origin: crate::core::source_info::SourceOrigin::TopLevel,
            base_dir: Some(JsString::from("/tmp/skill")),
        },
        disable_model_invocation: false,
    }
}

#[tokio::test(flavor = "current_thread")]
async fn bash_mode_executes_and_renders_command_output() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let (mode, terminal, _faux, _temp) = build_mode().await;
            let mut events = start(&mode).await;
            terminal.borrow_mut().send_input("!printf bash-ok");
            terminal.borrow_mut().send_input("\r");
            let output = pump(&mode, &mut events, &terminal, |output| output.contains("bash-ok")).await;
            assert!(output.contains("printf bash-ok"));
            assert!(output.contains("bash-ok"));
        })
        .await;
}

#[test]
fn streaming_escape_aborts_compaction_before_turn_cancellation() {
    let compaction_aborted = Cell::new(false);
    let turn_cancelled = Cell::new(false);
    let consumed = InteractiveMode::dispatch_streaming_interrupt(
        true,
        true,
        || compaction_aborted.set(true),
        || turn_cancelled.set(true),
    );

    assert!(consumed);
    assert!(compaction_aborted.get());
    assert!(!turn_cancelled.get());

    let turn_cancelled = Cell::new(false);
    let consumed = InteractiveMode::dispatch_streaming_interrupt(true, false, || {}, || turn_cancelled.set(true));
    assert!(consumed);
    assert!(turn_cancelled.get());
}

#[tokio::test(flavor = "current_thread")]
async fn running_bash_warning_uses_the_interrupt_key_text() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            let bash_mode = Rc::clone(&mode);
            let bash_task = tokio::task::spawn_local(async move {
                bash_mode.handle_bash_command("sleep 60".into(), false).await;
            });
            let started = tokio::time::timeout(Duration::from_secs(5), async {
                while !mode.session().is_bash_running() {
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
            })
            .await
            .is_ok();
            if !started {
                mode.session().abort_bash();
                bash_task.abort();
                let _ = bash_task.await;
                panic!("bash command did not start");
            }

            mode.submit("!printf ignored".into()).await.unwrap();
            let rendered = chat_text(&mode);
            let expected_warning = js_format!(
                "A bash command is running. Press {} to cancel it first.",
                key_text("app.interrupt")
            );
            mode.session().abort_bash();
            bash_task.await.expect("bash command task");

            assert!(rendered.contains(&expected_warning), "{rendered:?}");
            mode.stop().unwrap();
        })
        .await;
}

/// QA r139 F2: `/clone` during a running turn ends that turn first, so its working loader stops
/// instead of spinning on in the clone.
#[tokio::test(flavor = "current_thread")]
async fn clone_during_a_running_turn_ends_the_turn_and_its_working_loader() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, terminal, faux, _temp) = build_mode().await;
            let mut events = start(&mode).await;
            let entered = Arc::new(tokio::sync::Notify::new());
            let factory_entered = Arc::clone(&entered);
            faux.set_responses(vec![pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(
                move |_, options, _, _| {
                    let entered = Arc::clone(&factory_entered);
                    Box::pin(async move {
                        let signal = options
                            .expect("request options")
                            .stream
                            .request
                            .signal
                            .expect("abort signal");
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
                },
            ))]);
            let outgoing = mode.session();
            let prompt = tokio::task::spawn_local({
                let outgoing = outgoing.clone();
                async move { outgoing.prompt("start working", PromptOptions::default()).await }
            });
            tokio::time::timeout(Duration::from_secs(5), entered.notified())
                .await
                .unwrap();
            pump(&mode, &mut events, &terminal, |_| {
                status_text(&mode).contains("Thinking...")
            })
            .await;

            mode.submit(JsString::from("/clone")).await.unwrap();
            let chat_text = |mode: &Rc<InteractiveMode>| {
                String::from_utf16_lossy(
                    crate::utils::ansi::strip_ansi(&JsString::join(mode.chat_container.borrow_mut().render(80), "\n"))
                        .units(),
                )
            };
            pump(&mode, &mut events, &terminal, |_| {
                chat_text(&mode).contains("Cloned to new session")
            })
            .await;
            for _ in 0..20 {
                pump(&mode, &mut events, &terminal, |_| true).await;
            }
            let status = String::from_utf16_lossy(status_text(&mode).units());
            assert!(!status.contains("Thinking..."), "{status:?}");
            assert!(!outgoing.is_streaming(), "the outgoing turn ended before the clone");
            assert!(
                mode.loading_animation.borrow().is_none(),
                "no working loader in the clone"
            );
            tokio::time::timeout(Duration::from_secs(5), prompt)
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            mode.stop().unwrap();
        })
        .await;
}
