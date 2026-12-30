use super::*;

/// During a turn, the first Escape closes an open autocomplete menu and keeps the turn running;
/// the next Escape interrupts it (custom-editor.md; QA round 101).
#[tokio::test(flavor = "current_thread")]
async fn escape_closes_autocomplete_before_interrupting_a_streaming_turn() {
    escape_closes_editor_overlay_before_interrupting("/", "/").await;
}

/// The same for reverse history search: the first Escape closes it and restores the empty draft
/// (custom-editor.md; QA round 102).
#[tokio::test(flavor = "current_thread")]
async fn escape_closes_history_search_before_interrupting_a_streaming_turn() {
    escape_closes_editor_overlay_before_interrupting("\x12", "").await;
}

/// Opens an editor overlay with `open_input` during a held turn, then checks that the first
/// Escape closes it (leaving `draft_after_close`) and the second interrupts the turn.
async fn escape_closes_editor_overlay_before_interrupting(open_input: &str, draft_after_close: &str) {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, terminal, faux, _temp) = build_mode().await;
            mode.settings_mut(|settings| settings.set_quiet_startup(true));
            let entered = Arc::new(tokio::sync::Notify::new());
            faux.set_responses(vec![response_held_until_abort(Arc::clone(&entered))]);
            let run = tokio::task::spawn_local(Rc::clone(&mode).run());
            start_held_turn(&terminal, &entered).await;
            terminal.borrow_mut().send_input(open_input);
            poll_every_10ms(200, || mode.editor().borrow().takes_cancel_key()).await;
            assert!(mode.editor().borrow().takes_cancel_key(), "the overlay opens");

            terminal.borrow_mut().send_input("\x1b");
            for _ in 0..20 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            assert!(!mode.editor().borrow().takes_cancel_key(), "Escape closes the overlay");
            assert!(mode.session().is_streaming(), "the turn keeps running");
            assert_eq!(mode.editor().borrow().get_text().unwrap(), draft_after_close);

            terminal.borrow_mut().send_input("\x1b");
            poll_every_10ms(100, || !mode.session().is_streaming()).await;
            assert!(!mode.session().is_streaming(), "the next Escape interrupts the turn");

            mode.shutdown_requested.set(true);
            tokio::time::timeout(Duration::from_secs(5), run)
                .await
                .expect("interactive shutdown")
                .unwrap()
                .unwrap();
        })
        .await;
}

/// A response that signals `entered`, then stays open until the request is aborted.
fn response_held_until_abort(entered: Arc<tokio::sync::Notify>) -> pi_ai::providers::faux::FauxResponseStep {
    pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(move |_, options, _, _| {
        let started = Arc::clone(&entered);
        Box::pin(async move {
            let signal = options.unwrap().stream.request.signal.unwrap();
            started.notify_one();
            signal.wait().await;
            Ok(faux_assistant_message(
                "aborted response",
                pi_ai::providers::faux::FauxAssistantMessageOptions {
                    stop_reason: Some(pi_ai::types::StopReason::Aborted),
                    ..Default::default()
                },
            ))
        })
    }))
}

/// Types and submits a prompt once startup renders, then waits for its turn to start.
async fn start_held_turn(terminal: &RefCell<CaptureTerminal>, entered: &tokio::sync::Notify) {
    assert!(wait_for_terminal_text(terminal, "faux-1").await, "startup");
    terminal.borrow_mut().send_input("hold the turn");
    assert!(wait_for_terminal_text(terminal, "hold the turn").await, "typed prompt");
    terminal.borrow_mut().send_input("\r");
    tokio::time::timeout(Duration::from_secs(5), entered.notified())
        .await
        .expect("the turn starts");
}

/// Checks `done` up to `attempts` times, sleeping 10 ms between checks.
async fn poll_every_10ms(attempts: usize, done: impl Fn() -> bool) {
    for _ in 0..attempts {
        if done() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test(flavor = "current_thread")]
async fn interactive_loop_renders_slash_suggestions_and_completes_single_file() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, terminal, _faux, temp) = build_mode().await;
            mode.settings_mut(|settings| settings.set_quiet_startup(true));
            let file_name = "autocomplete-only.txt";
            let attachment_name = "attachment-only.txt";
            std::fs::write(temp.path().join(file_name), "fixture").unwrap();
            std::fs::write(temp.path().join(attachment_name), "fixture").unwrap();
            let run = tokio::task::spawn_local(Rc::clone(&mode).run());
            assert!(wait_for_terminal_text(&terminal, "faux-1").await, "startup");

            terminal.borrow_mut().send_input("/");
            let slash_menu = wait_for_terminal_text(&terminal, "Open settings menu").await;

            {
                let mut terminal = terminal.borrow_mut();
                terminal.send_input("\x1b");
                terminal.send_input("\x7f");
                terminal.send_input("autocomplete-on");
                terminal.send_input("\t");
            }
            let file_rendered = wait_for_terminal_text(&terminal, file_name).await;
            let text = mode.editor().borrow().get_text().unwrap();

            {
                let mut terminal = terminal.borrow_mut();
                terminal.send_input("\x03");
                terminal.send_input("@");
                terminal.send_input("attachment-on");
            }
            let attachment_menu = wait_for_terminal_text(&terminal, attachment_name).await;

            mode.shutdown_requested.set(true);
            tokio::time::timeout(Duration::from_secs(5), run)
                .await
                .expect("interactive shutdown")
                .expect("interactive task")
                .expect("interactive result");

            assert_eq!(
                (slash_menu, file_rendered, text, attachment_menu),
                (true, true, JsString::from(file_name), true),
                "slash menu rendered, completed file rendered, editor text, attachment menu rendered"
            );
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn autocomplete_hides_templates_taken_by_extension_commands_and_keeps_aliases() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let loader = autocomplete_shadow_loader().await;
            let (mode, _terminal, _faux, _temp) = build_mode_with_loader(loader, None).await;
            mode.settings_mut(|settings| settings.set_quiet_startup(true));
            let _events = start(&mode).await;
            let provider = mode.create_base_autocomplete_provider();
            let suggestions = |provider: Rc<dyn AutocompleteProvider>, query: &'static str| async move {
                let line = JsString::from(query);
                provider
                    .get_suggestions(
                        vec![line.clone()],
                        0,
                        line.len(),
                        pi_tui::autocomplete::AutocompleteOptions {
                            signal: Default::default(),
                            force: true,
                        },
                    )
                    .await
                    .unwrap()
                    .items
                    .into_iter()
                    .map(|item| item.value)
                    .collect::<Vec<_>>()
            };

            let model = suggestions(Rc::clone(&provider), "/model").await;
            assert_eq!(model.iter().filter(|name| *name == "model").count(), 1, "{model:?}");
            assert!(model.iter().any(|name| name == "model:1"), "{model:?}");
            assert!(model.iter().any(|name| name == "model:2"), "{model:?}");
            let alpha = suggestions(Rc::clone(&provider), "/alpha").await;
            assert_eq!(alpha.iter().filter(|name| *name == "alpha").count(), 1, "{alpha:?}");
            let reload = Rc::clone(&provider)
                .get_suggestions(
                    vec![JsString::from("/re")],
                    0,
                    3,
                    pi_tui::autocomplete::AutocompleteOptions {
                        signal: Default::default(),
                        force: true,
                    },
                )
                .await
                .unwrap()
                .items;
            let exposes_reload_template =
                reload
                    .iter()
                    .filter_map(|item| item.description.as_ref())
                    .any(|description| {
                        description
                            .to_utf8()
                            .expect("fixture description is ASCII")
                            .contains("reload template")
                    });
            assert!(!exposes_reload_template, "{reload:?}");
            assert_eq!(
                suggestions(Rc::clone(&provider), "/solo").await,
                [JsString::from("solo")]
            );
            mode.stop().unwrap();
        })
        .await;
}

/// A template entered while streaming reaches
/// `session.prompt` with `steer`, which expands and queues it.
#[tokio::test(flavor = "current_thread")]
async fn streaming_template_submission_is_steered() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, terminal, faux, _temp) = build_mode_with_loader(autocomplete_shadow_loader().await, None).await;
            let mut events = start(&mode).await;
            let entered = Arc::new(tokio::sync::Notify::new());
            let release = Arc::new(tokio::sync::Notify::new());
            let first_entered = Arc::clone(&entered);
            let first_release = Arc::clone(&release);
            faux.set_responses(vec![
                pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(move |_, _, _, _| {
                    let entered = Arc::clone(&first_entered);
                    let release = Arc::clone(&first_release);
                    Box::pin(async move {
                        entered.notify_one();
                        release.notified().await;
                        Ok(faux_assistant_message("Working", Default::default()))
                    })
                })),
                faux_assistant_message("Steered", Default::default()).into(),
            ]);
            let session = mode.session();
            let initial =
                tokio::task::spawn_local(async move { session.prompt("start", PromptOptions::default()).await });
            tokio::time::timeout(Duration::from_secs(5), entered.notified())
                .await
                .expect("initial response should start");

            let submit_mode = Rc::clone(&mode);
            let submission = tokio::task::spawn_local(async move { submit_mode.submit("/solo".into()).await });
            pump(&mode, &mut events, &terminal, |_| submission.is_finished()).await;
            submission.await.expect("submission task").unwrap();
            assert!(!chat_text(&mode).contains("Agent is already processing"));

            release.notify_one();
            tokio::time::timeout(Duration::from_secs(5), initial)
                .await
                .expect("agent run should settle")
                .expect("prompt task")
                .expect("prompt result");
            let user_texts: Vec<JsString> = mode
                .session()
                .messages()
                .into_iter()
                .filter_map(|message| match message {
                    pi_agent_core::agent::AgentMessage::User(user) => match user.content {
                        pi_ai::types::UserContent::Text(text) => Some(text),
                        pi_ai::types::UserContent::Blocks(blocks) => blocks.into_iter().find_map(|block| match block {
                            pi_ai::types::TextOrImageContent::Text(text) => Some(text.text),
                            pi_ai::types::TextOrImageContent::Image(_) => None,
                        }),
                    },
                    _ => None,
                })
                .collect();
            assert_eq!(user_texts, [JsString::from("start"), JsString::from("template")]);
            assert!(
                mode.session()
                    .messages()
                    .iter()
                    .any(|message| matches!(message, AgentMessage::User(user)
                if user.input_source == Some(pi_ai::types::InputSource::Interactive)))
            );
            mode.stop().unwrap();
        })
        .await;
}

async fn autocomplete_shadow_loader() -> Arc<StaticResourceLoader> {
    let extension_runtime = crate::core::extensions::create_extension_runtime();
    let extensions = load_shadow_command_extensions(&extension_runtime).await;
    Arc::new(StaticResourceLoader {
        prompts: crate::core::resource_loader::LoadedPrompts {
            prompts: ["model", "alpha", "solo", "reload"]
                .into_iter()
                .map(virtual_prompt)
                .collect(),
            diagnostics: Vec::new(),
        },
        extensions: Some(crate::core::extensions::LoadExtensionsResult {
            extensions,
            errors: Vec::new(),
            runtime: extension_runtime,
        }),
        ..Default::default()
    })
}

/// Four extensions that each register one command; `model` and `alpha` are registered twice.
async fn load_shadow_command_extensions(
    extension_runtime: &crate::core::extensions::ExtensionRuntime,
) -> Vec<crate::core::extensions::Extension> {
    let mut extensions = Vec::new();
    for (index, name) in ["model", "model", "alpha", "alpha"].into_iter().enumerate() {
        let name = name.to_owned();
        let factory: crate::core::extensions::ExtensionFactory = Arc::new(move |api| {
            api.register_command(name.clone(), None, None, Arc::new(|_, _| Box::pin(async { Ok(()) })))
                .unwrap();
            Box::pin(async { Ok(()) })
        });
        extensions.push(
            crate::core::extensions::load_extension_from_factory(
                factory,
                &"/tmp".into(),
                Arc::new(crate::core::event_bus::EventBusController::new()),
                extension_runtime.clone(),
                &JsString::from(format!("/tmp/autocomplete-shadow-{index}")),
            )
            .await
            .unwrap(),
        );
    }
    extensions
}

fn virtual_prompt(name: &str) -> crate::core::prompt_templates::PromptTemplate {
    let file_path = JsString::from(format!("/virtual/prompts/{name}.md"));
    crate::core::prompt_templates::PromptTemplate {
        name: name.into(),
        description: JsString::from(format!("{name} template")),
        argument_hint: None,
        content: "template".into(),
        source_info: crate::core::source_info::create_synthetic_source_info(
            &file_path,
            &crate::core::source_info::SyntheticSourceInfoOptions {
                source: "test".into(),
                scope: None,
                origin: None,
                base_dir: None,
            },
        ),
        file_path,
    }
}
