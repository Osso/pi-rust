use super::*;

async fn redraws_loader() -> Arc<StaticResourceLoader> {
    use crate::core::extensions::{LoadExtensionsResult, create_extension_runtime, load_extension_from_factory};
    let runtime = create_extension_runtime();
    let extension = load_extension_from_factory(
        pi_coding_agent_extensions::native_user_extensions::redraws::factory(),
        &"/project".into(),
        Arc::new(crate::core::event_bus::EventBusController::new()),
        runtime.clone(),
        &"/project/.pi/extensions/redraws.ts".into(),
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

#[tokio::test(flavor = "current_thread")]
async fn redraws_command_is_silent_before_ui_binding() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, terminal, _faux, _temp) = build_mode_with_loader(redraws_loader().await, None).await;
            let runner = mode.session().extension_runner();
            let ctx = runner.create_command_context();
            assert!(!ctx.has_ui().unwrap());
            let command = runner.get_command("tui").unwrap();
            assert_eq!(command.description, Some("Show TUI stats".into()));
            (command.handler)("ignored".into(), ctx).await.unwrap();
            assert!(terminal.borrow().output().is_empty());
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn redraws_command_reports_live_renderer_after_resize() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, terminal, _faux, _temp) = build_mode_with_loader(redraws_loader().await, None).await;
            let mut events = start(&mode).await;
            pump(&mode, &mut events, &terminal, |output| output.contains("faux-1")).await;
            assert!(mode.is_extension_command(&"/tui".into()));
            let Renderer::Main(renderer) = mode.ui.renderer();
            let initial = renderer.full_redraws();
            assert!(initial > 0);
            for resize in [false, true] {
                if resize {
                    terminal.borrow_mut().columns += 8;
                    terminal.borrow_mut().events.push(TerminalEvent::Resize);
                    mode.ui.process_events();
                    mode.ui.flush_pending().unwrap();
                    assert!(renderer.full_redraws() > initial);
                }
                let notice = format!("TUI full redraws: {}", renderer.full_redraws());
                terminal.borrow_mut().send_input("/tui");
                mode.ui.process_events();
                terminal.borrow_mut().send_input("\r");
                pump(&mode, &mut events, &terminal, |output| output.contains(notice.as_str())).await;
            }
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn mounted_default_footer_uses_new_theme_colors() {
    use crate::core::extensions::ExtensionFactory;
    use pi_coding_agent_extensions::bundled_extensions::default_footer::default_footer_extension;

    tokio::task::LocalSet::new()
        .run_until(async {
            let footer_cwd = tempfile::tempdir().expect("footer cwd");
            std::fs::create_dir(footer_cwd.path().join(".git")).expect("empty .git directory");
            let factory: ExtensionFactory =
                Arc::new(|api| Box::pin(std::future::ready(default_footer_extension(api, &Default::default()))));
            let loader = single_extension_loader(factory, "<first-party:default-footer>").await;
            let setup = TestModeSetup {
                cwd: Some(footer_cwd.path().display().to_string()),
                ..Default::default()
            };
            let (mode, _terminal, _faux, _temp) = build_mode_with_extra_providers(
                loader,
                None,
                SettingsManager::in_memory(Default::default(), SettingsManagerCreateOptions::default()),
                Vec::new(),
                serde_json::Map::new(),
                false,
                setup,
            )
            .await;
            let _events = start_ui(&mode).await;
            mode.handle_ui_requests().await;
            let footer = mode.default_extension_footer.borrow().clone().expect("default footer");
            let cwd = mode.cwd();
            assert_eq!(
                footer.borrow_mut().render(200)[0],
                js_format!("\x1b[38;2;102;102;102m{}\x1b[39m", cwd)
            );

            let result = mode.set_theme_name(&"light".into());
            assert!(result.success, "{result:?}");
            assert_eq!(
                footer.borrow_mut().render(200)[0],
                js_format!("\x1b[38;2;118;118;118m{}\x1b[39m", cwd)
            );
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn replacing_extension_footers_disposes_the_previous_ones() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            let footer = |flag: &std::sync::Arc<std::sync::atomic::AtomicBool>| -> ExtensionUiFooterFactory {
                let flag = std::sync::Arc::clone(flag);
                std::sync::Arc::new(move |_context| {
                    Box::new(DisposingFooter(std::sync::Arc::clone(&flag)))
                        as Box<dyn crate::core::extensions::types::ExtensionUiComponent>
                })
            };
            let custom = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let default = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            mode.set_extension_footer(Some(footer(&custom)));
            mode.set_default_extension_footer(Some(footer(&default)));
            assert!(!custom.load(std::sync::atomic::Ordering::SeqCst));
            assert!(!default.load(std::sync::atomic::Ordering::SeqCst));

            mode.set_extension_footer(None);
            mode.set_default_extension_footer(None);
            assert!(custom.load(std::sync::atomic::Ordering::SeqCst));
            assert!(default.load(std::sync::atomic::Ordering::SeqCst));
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn stop_clears_terminal_progress_and_disposes_footer_components() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let settings = stop_settings(serde_json::json!({
                "terminal": {"showTerminalProgress": true}
            }));
            let (mode, terminal, _temp) = build_mode_for_stop(settings).await;
            let _events = start(&mode).await;
            let disposed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let footer_flag = std::sync::Arc::clone(&disposed);
            mode.set_extension_footer(Some(std::sync::Arc::new(move |_context| {
                Box::new(DisposingFooter(std::sync::Arc::clone(&footer_flag)))
                    as Box<dyn crate::core::extensions::types::ExtensionUiComponent>
            })));
            let args = JsValue::Object(JsObject::from_iter([(
                "command".into(),
                JsValue::String("echo pending".into()),
            )]));
            let tool = mode.create_tool_component("bash", "tool-1", args, &mode.cwd());
            mode.pending_tools.borrow_mut().insert(JsString::from("tool-1"), tool);
            let listener = mode.ui.add_input_listener(Rc::new(|_data: &JsString| {
                pi_tui::tui::TuiInputListenerResult::default()
            }));
            mode.terminal_input_listeners
                .borrow_mut()
                .push((listener, std::sync::Arc::new(|_data: &JsString| None)));
            terminal.borrow_mut().progress.clear();

            mode.stop().unwrap();

            assert!(disposed.load(std::sync::atomic::Ordering::SeqCst));
            assert_eq!(terminal.borrow().progress.last(), Some(&false));
            assert!(mode.pending_tools.borrow().is_empty());
            assert!(mode.terminal_input_listeners.borrow().is_empty());
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn editor_dialog_restore_preserves_mutated_children_and_absent_focus() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, terminal, _faux, _temp) = build_mode().await;
            let _events = start_ui(&mode).await;
            for has_focus in [true, false] {
                let raw = JsString::from_utf16(vec![0xd800, b'x' as u16, 0xdc00]);
                let first = Rc::new(RefCell::new(Text::new(raw.clone(), 0, 0)));
                let first_ref: ComponentRef = first.clone();
                let second = component(Text::new("second", 0, 0));
                let container = mode.editor_container.clone();
                *container.borrow_mut() = Container::with_children(vec![first_ref, second.clone()]);
                mode.ui.set_focus(has_focus.then(|| second.clone()));
                let restore = crate::modes::interactive::editor_dialog_restore::capture_editor_dialog_restore(
                    container.clone(),
                    mode.ui.clone(),
                );
                let changed = JsString::from("changed ") + &raw;
                let expected = vec![
                    changed.clone() + " ".repeat(21),
                    JsString::from("second") + " ".repeat(24),
                ];
                for _ in 0..2 {
                    let dialog = component(Text::new("dialog", 0, 0));
                    *container.borrow_mut() = Container::with_children(vec![dialog.clone()]);
                    mode.ui.set_focus(Some(dialog));
                    mode.ui.render_now().unwrap();
                    terminal.borrow_mut().writes.clear();
                    first.borrow_mut().set_text(changed.clone());
                    restore();
                    mode.ui.flush_pending().unwrap();
                    assert!(
                        terminal.borrow().output().contains(&changed),
                        "restore must request render"
                    );
                    assert_eq!(container.borrow_mut().render(30), expected);
                    let focus = mode.ui.get_focused_component();
                    if has_focus {
                        assert!(Rc::ptr_eq(&focus.unwrap(), &second));
                    } else {
                        assert!(focus.is_none());
                    }
                }
            }
            mode.stop().unwrap();
        })
        .await;
}

const LITERAL_COMMAND_NAMES: [&str; 19] = [
    "new",
    "settings",
    "scoped-models",
    "share",
    "copy",
    "unname",
    "session",
    "tools",
    "extensions",
    "changelog",
    "hotkeys",
    "fork",
    "clone",
    "tree",
    "trust",
    "logout",
    "continue",
    "reload",
    "arminsayshi",
];

#[tokio::test(flavor = "current_thread")]
async fn literal_command_sequence_accepts_eighteen_then_rejects_unknown_command() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, faux, _temp) = build_mode().await;
            let _events = start_ui(&mode).await;
            let session_id = mode.session().session_manager().get_session_id().to_owned();
            let mut accepted = Vec::new();
            for name in LITERAL_COMMAND_NAMES {
                let text = JsString::from(format!("/{name} extra"));
                faux.set_responses(vec![
                    faux_assistant_message(faux_text("literal accepted"), Default::default()).into(),
                ]);
                mode.submit(text.clone()).await.unwrap();
                let input = take_test_user_input(&mode).await;
                assert_eq!(input, text);
                mode.submit_main_loop_input(&input).await;
                mode.session().agent().wait_for_idle().await;
                if name != "arminsayshi" {
                    accepted.push(text);
                }
                let actual = mode
                    .session()
                    .messages()
                    .iter()
                    .filter(|message| matches!(message, AgentMessage::User(_)))
                    .map(InteractiveMode::get_user_message_text)
                    .collect::<Vec<_>>();
                assert_eq!(actual, accepted, "{name}");
                let errors = mode
                    .chat_container
                    .borrow_mut()
                    .render(120)
                    .into_iter()
                    .map(|line| pi_tui::utils::strip_terminal_sequences(&line).trim())
                    .filter(|line| !line.is_empty())
                    .collect::<Vec<_>>();
                if name == "arminsayshi" {
                    assert_eq!(errors, ["Error: Unknown slash command: /arminsayshi"]);
                } else {
                    assert!(errors.is_empty(), "{name}: {errors:?}");
                }
                assert_eq!(mode.session().session_manager().get_session_id(), &session_id);
            }
            assert_eq!(accepted.len(), 18);
            mode.stop().unwrap();
        })
        .await;
}

/// A pasted clipboard image path at the start of the editor is a prompt, not a slash command.
#[tokio::test(flavor = "current_thread")]
async fn submitted_absolute_path_is_sent_as_a_prompt() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, faux, _temp) = build_mode().await;
            let _events = start_ui(&mode).await;
            faux.set_responses(vec![
                faux_assistant_message(faux_text("an image"), Default::default()).into(),
            ]);
            let text = JsString::from("/tmp/pi-clipboard-0f.png what is this?");
            mode.submit(text.clone()).await.unwrap();
            let input = take_test_user_input(&mode).await;
            mode.submit_main_loop_input(&input).await;
            mode.session().agent().wait_for_idle().await;
            let prompts = mode
                .session()
                .messages()
                .iter()
                .filter(|message| matches!(message, AgentMessage::User(_)))
                .map(InteractiveMode::get_user_message_text)
                .collect::<Vec<_>>();
            assert_eq!(prompts, [text]);
            assert!(
                mode.session()
                    .messages()
                    .iter()
                    .any(|message| matches!(message, AgentMessage::User(user)
                if user.input_source == Some(pi_ai::types::InputSource::Interactive)))
            );
            assert!(
                !chat_text(&mode).contains("Unknown slash command"),
                "{:?}",
                chat_text(&mode)
            );
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn unsupported_builtin_arguments_and_old_aliases_are_literal_prompts() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let _events = start_ui(&mode).await;
            let session_id = mode.session().session_manager().get_session_id().to_owned();
            let inputs = LITERAL_COMMAND_NAMES
                .into_iter()
                .chain(["dementedelves", "resume", "agents", "quit"])
                .map(|name| format!("/{name} extra"))
                .chain(["/help", "/thinking", "/theme", "/daxnuts"].map(str::to_owned));
            for text in inputs {
                mode.submit(JsString::from(&text)).await.unwrap();
                assert_eq!(take_test_user_inputs(&mode), [JsString::from(&text)]);
                assert_eq!(mode.session().session_manager().get_session_id(), &session_id, "{text}");
            }
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn diagnostic_frames_preserve_padding_prefix_and_raw_utf16() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            init_zero_index_theme();
            let raw_error = JsString::from_utf16(vec![0xd800, 32, 0xd83d, 0xde00]);
            let raw_warning = JsString::from_utf16(vec![0xdc00]);
            mode.show_error(JsString::from("raw ") + &raw_error);
            mode.show_warning(JsString::from("warn ") + &raw_warning + "\nline");
            mode.show_error("Error: nested");
            let expected = vec![
                JsString::default(),
                JsString::from(" \x1b[38;5;0mError: raw ") + raw_error + "\x1b[39m" + " ".repeat(105),
                JsString::default(),
                JsString::from(" \x1b[38;5;0mWarning: warn ") + raw_warning + " ".repeat(105),
                JsString::from(" \x1b[38;5;0mline\x1b[39m") + " ".repeat(115),
                JsString::default(),
                JsString::from(" \x1b[38;5;0mError: Error: nested\x1b[39m") + " ".repeat(99),
            ];
            assert_eq!(mode.chat_container.borrow_mut().render(120), expected);
            mode.chat_container.borrow_mut().clear();
            mode.show_error("alpha beta");
            assert_eq!(
                mode.chat_container.borrow_mut().render(10),
                [
                    "",
                    " \x1b[38;5;0mError:   ",
                    " \x1b[38;5;0malpha    ",
                    " \x1b[38;5;0mbeta\x1b[39m     "
                ]
            );
            mode.stop().unwrap();
        })
        .await;
}
