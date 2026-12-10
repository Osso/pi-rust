use super::*;

pub(super) struct StaticWidget;

pub(super) struct DisposableWidget(pub(super) Arc<std::sync::atomic::AtomicUsize>);

impl ExtensionUiComponent for DisposableWidget {
    fn render(&self, _width: usize) -> Vec<JsString> {
        vec![JsString::from("disposable widget")]
    }

    fn dispose(&self) {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
}

impl ExtensionUiComponent for StaticWidget {
    fn render(&self, _width: usize) -> Vec<JsString> {
        vec![JsString::from("custom widget")]
    }

    fn wants_input(&self) -> bool {
        false
    }
}

#[tokio::test(flavor = "current_thread")]
async fn extension_string_widgets_truncate_at_ten_lines() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let lines: Vec<String> = (0..12).map(|index| format!("line-{index}")).collect();
            mode.ui_sender
                .send(UiRequest::SetWidget {
                    key: JsString::from("status"),
                    content: Some(lines.into_iter().map(JsString::from).collect::<Vec<_>>()),
                    placement: WidgetPlacement::AboveEditor,
                })
                .expect("widget request");
            mode.handle_ui_requests().await;
            let rendered = JsString::join(mode.widget_container_above.borrow_mut().render(80), "\n");
            assert!(rendered.contains("line-0"), "{rendered:?}");
            assert!(rendered.contains("line-9"), "{rendered:?}");
            assert!(!rendered.contains("line-10"), "{rendered:?}");
            assert!(rendered.contains("... (widget truncated)"), "{rendered:?}");
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn extension_string_widgets_omit_blank_entries() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let lines = ["First", "", " \t", "Second\n\nThird", ""].map(JsString::from);
            mode.ui_context()
                .set_widget(
                    &"summary".into(),
                    Some(&lines),
                    Some(&ExtensionWidgetOptions {
                        placement: Some(WidgetPlacement::BelowEditor),
                    }),
                )
                .unwrap();
            mode.handle_ui_requests().await;
            assert_eq!(
                mode.widget_container_below.borrow_mut().render(10),
                [" First    ", " Second   ", "          ", " Third    "].map(JsString::from),
            );
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn extension_component_widgets_render_factory_components() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let factory: ExtensionUiComponentFactory = Arc::new(|_context| Box::new(StaticWidget));
            mode.ui_sender
                .send(UiRequest::SetWidgetComponent {
                    key: JsString::from("custom"),
                    content: Some(factory),
                    placement: WidgetPlacement::AboveEditor,
                })
                .expect("widget request");
            mode.handle_ui_requests().await;
            let rendered = JsString::join(mode.widget_container_above.borrow_mut().render(80), "\n");
            assert!(rendered.contains("custom widget"), "{rendered:?}");

            mode.ui_sender
                .send(UiRequest::SetWidgetComponent {
                    key: JsString::from("custom"),
                    content: None,
                    placement: WidgetPlacement::BelowEditor,
                })
                .expect("widget removal");
            mode.handle_ui_requests().await;
            let rendered = JsString::join(mode.widget_container_above.borrow_mut().render(80), "\n");
            assert!(!rendered.contains("custom widget"), "{rendered:?}");
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn replayed_question_replies_enter_history_as_displayed() {
    tokio::task::LocalSet::new()
            .run_until(async {
                let (mode, _terminal, _faux, _temp) = build_mode().await;
                let text = JsString::from(
                    "From:\n- agent: main\n\nMessage:\nUser answered questions (request request-123):\n- Preferred model? \u{2192} Kimi",
                );
                let message = AgentMessage::User(pi_ai::types::UserMessage {
                    role: pi_ai::types::UserRole::Tag,
                    content: pi_ai::types::UserContent::Text(text),
                    input_source: None,
                    provider_native: None,
                    timestamp: 1000.0,
                });
                mode.add_message_to_chat(&message, true);
                // Add the compacted text to editor history.
                let history: Vec<_> = mode.default_editor.borrow().get_history().to_vec();
                assert_eq!(
                    history,
                    [JsString::from("User answered questions:\n- Preferred model? \u{2192} Kimi")]
                );
            })
            .await;
}

#[tokio::test(flavor = "current_thread")]
async fn widgets_above_the_editor_render_through_their_own_region() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let (mode, terminal, _faux, _temp) = build_mode().await;
            let mut events = start(&mode).await;
            pump(&mode, &mut events, &terminal, |output| output.contains("faux-1")).await;
            let factory: ExtensionUiComponentFactory = Arc::new(|_context| Box::new(StaticWidget));
            mode.ui_sender
                .send(UiRequest::SetWidgetComponent {
                    key: JsString::from("custom"),
                    content: Some(factory),
                    placement: WidgetPlacement::AboveEditor,
                })
                .expect("widget request");
            pump(&mode, &mut events, &terminal, |output| output.contains("custom widget")).await;
            let widget = match mode.interaction.extension_widgets_above.borrow().values().next() {
                Some(ExtensionWidget::Component(component)) => Rc::clone(component),
                _ => panic!("component widget is mounted"),
            };
            // The root layout places the above-editor widget region, so the request stays region-local.
            assert!(mode.ui.request_component_render(&widget).unwrap());
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn extension_widget_replacement_disposes_before_constructing_new_widget() {
    struct Widget(Arc<Mutex<Vec<&'static str>>>);
    impl ExtensionUiComponent for Widget {
        fn render(&self, _width: usize) -> Vec<JsString> {
            vec!["widget".into()]
        }
        fn dispose(&self) {
            self.0.lock().unwrap().push("disposed");
        }
    }
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let log = Arc::new(Mutex::new(Vec::new()));
            for _ in 0..2 {
                let events = Arc::clone(&log);
                mode.ui_sender
                    .send(UiRequest::SetWidgetComponent {
                        key: "lifetime".into(),
                        placement: WidgetPlacement::AboveEditor,
                        content: Some(Arc::new(move |_| {
                            events.lock().unwrap().push("constructed");
                            Box::new(Widget(Arc::clone(&events)))
                        })),
                    })
                    .unwrap();
                mode.handle_ui_requests().await;
            }
            assert_eq!(*log.lock().unwrap(), vec!["constructed", "disposed", "constructed"]);
            mode.clear_extension_widgets();
            assert_eq!(
                *log.lock().unwrap(),
                vec!["constructed", "disposed", "constructed", "disposed"]
            );
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn extension_component_targeted_refresh_preserves_unrelated_render_state() {
    struct Widget(Arc<Mutex<(JsString, usize)>>);
    impl ExtensionUiComponent for Widget {
        fn render(&self, _width: usize) -> Vec<JsString> {
            let mut state = self.0.lock().unwrap();
            state.1 += 1;
            vec![state.0.clone()]
        }
        fn render_identity(&self) -> usize {
            Arc::as_ptr(&self.0) as usize
        }
    }
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, terminal, _faux, _temp) = build_mode().await;
            let changed = Arc::new(Mutex::new((JsString::from("widget before"), 0)));
            let unrelated = Arc::new(Mutex::new((JsString::from("unrelated row"), 0)));
            for (key, state) in [("target", Arc::clone(&changed)), ("other", Arc::clone(&unrelated))] {
                mode.ui_sender
                    .send(UiRequest::SetWidgetComponent {
                        key: key.into(),
                        content: Some(Arc::new(move |_| Box::new(Widget(Arc::clone(&state))))),
                        placement: WidgetPlacement::AboveEditor,
                    })
                    .unwrap();
            }
            mode.handle_ui_requests().await;
            let widgets: Vec<_> = mode
                .interaction
                .extension_widgets_above
                .borrow()
                .values()
                .filter_map(|widget| match widget {
                    ExtensionWidget::Component(component) => Some(Rc::clone(component)),
                    _ => None,
                })
                .collect();
            mode.ui.clear();
            for widget in &widgets {
                mode.ui.add_child(Rc::clone(widget));
            }
            mode.ui.start().unwrap();
            mode.ui.flush_pending().unwrap();
            let region = mode.ui.create_render_region(Rc::clone(&widgets[0])).unwrap();
            region.place(pi_tui::tui::RenderRegionRect {
                row: 0,
                col: 0,
                width: 80,
                height: 1,
            });
            let before = unrelated.lock().unwrap().1;
            changed.lock().unwrap().0 = "widget changed".into();
            terminal.borrow_mut().writes.clear();
            mode.extension_factory_context()
                .tui
                .request_component_render(Arc::as_ptr(&changed) as usize);
            mode.handle_ui_requests().await;
            mode.ui.flush_pending().unwrap();
            assert_eq!(
                unrelated.lock().unwrap().1,
                before,
                "target refresh must not render another component"
            );
            assert!(JsString::join(terminal.borrow().writes.clone(), "\n").contains("widget changed"));
            mode.ui.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn set_theme_object_installs_the_instance() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let theme = std::sync::Arc::new(
                crate::modes::interactive::theme::load_theme_from_path(
                    &js_path(
                        &Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../pi-coding-agent"))
                            .join("theme")
                            .join("light.json"),
                    ),
                    None,
                )
                .expect("light theme"),
            );
            let result = mode.set_theme_instance(std::sync::Arc::clone(&theme));
            assert!(result.success, "{result:?}");
            assert!(std::sync::Arc::ptr_eq(
                &crate::modes::interactive::theme::current_theme(),
                &theme
            ));
        })
        .await;
}

pub(super) async fn open_settings(
    mode: &Rc<InteractiveMode>,
    events: &mut tokio::sync::mpsc::UnboundedReceiver<SessionDisplayEvent>,
    terminal: &Rc<RefCell<CaptureTerminal>>,
) {
    terminal.borrow_mut().send_input("/settings");
    mode.ui.process_events();
    terminal.borrow_mut().send_input("\r");
    mode.ui.process_events();
    for _ in 0..100 {
        mode.drain_actions().await;
        mode.handle_ui_requests().await;
        mode.ui.flush_pending().unwrap();
        let mounted = mode
            .editor_container
            .borrow()
            .children()
            .first()
            .is_some_and(|child| !Rc::ptr_eq(child, &mode.editor_handle.borrow()));
        if mounted {
            break;
        }
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    let _ = pump(mode, events, terminal, |_| true).await;
    assert!(
        mode.editor_container
            .borrow()
            .children()
            .first()
            .is_some_and(|child| !Rc::ptr_eq(child, &mode.editor_handle.borrow())),
        "settings selector must be mounted"
    );
}

pub(super) fn activate_setting(mode: &Rc<InteractiveMode>, terminal: &Rc<RefCell<CaptureTerminal>>, label: &str) {
    for _ in 0..64 {
        terminal.borrow_mut().send_input("\u{7f}");
    }
    mode.ui.process_events();
    terminal.borrow_mut().send_input(label);
    mode.ui.process_events();
    terminal.borrow_mut().send_input("\r");
    mode.ui.process_events();
}

/// Reads `settings.json` after persisting queued writes. Releasing the settings guard drains
/// writes on a background thread, so a plain read races that thread.
pub(super) fn settings_file(mode: &InteractiveMode, agent_dir: &Path) -> serde_json::Value {
    mode.session().settings_manager().flush();
    let path = agent_dir.join("settings.json");
    let content = std::fs::read_to_string(&path).expect("settings.json must be written");
    serde_json::from_str(&content).expect("settings.json must be valid JSON")
}

#[tokio::test(flavor = "current_thread")]
async fn settings_selector_updates_http_timeout_and_writes_settings_file() {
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
            open_settings(&mode, &mut events, &terminal).await;

            activate_setting(&mode, &terminal, "HTTP idle timeout");
            let output = pump(&mode, &mut events, &terminal, |output| {
                output.contains("HTTP idle timeout: disabled")
            })
            .await;
            assert!(output.contains("HTTP idle timeout: disabled"));

            let value = settings_file(&mode, agent_dir.path());
            assert_eq!(value.get("httpIdleTimeoutMs"), Some(&serde_json::json!(0)));
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn settings_theme_preview_renders_and_confirm_persists() {
    tokio::task::LocalSet::new()
        .run_until(async {
            init_dark_theme();
            let agent_dir = tempfile::tempdir().expect("agent dir");
            let cwd = tempfile::tempdir().expect("cwd");
            std::fs::write(agent_dir.path().join("settings.json"), r#"{"quietStartup":true}"#).unwrap();
            let settings = SettingsManager::create(
                &js_path(cwd.path()),
                Some(&js_path(agent_dir.path())),
                SettingsManagerCreateOptions::default(),
            )
            .expect("settings manager");
            let (mode, terminal, _faux, _temp) =
                build_mode_with_settings(StaticResourceLoader::new(), None, settings).await;
            let run = tokio::task::spawn_local(Rc::clone(&mode).run());
            assert!(wait_for_terminal_text(&terminal, "faux-1").await, "startup");

            terminal.borrow_mut().send_read(b"/settings\r");
            assert!(wait_for_terminal_text(&terminal, "Auto-compact").await, "settings list");
            terminal.borrow_mut().send_read(b"Theme\r");
            assert!(wait_for_terminal_text(&terminal, "→ dark").await, "theme submenu");

            terminal.borrow_mut().writes.clear();
            terminal.borrow_mut().send_read(b"\x1b[B");
            assert!(wait_for_terminal_text(&terminal, "→ light").await, "light highlighted");
            let previewed_light = terminal
                .borrow()
                .writes
                .iter()
                .any(|write| write.contains("\x1b[38;2;90;128;128m→ light"));
            assert!(
                settings_file(&mode, agent_dir.path()).get("theme").is_none(),
                "preview must not save"
            );

            terminal.borrow_mut().writes.clear();
            terminal.borrow_mut().send_read(b"\x1b[A\r");
            let returned_to_list =
                wait_for_terminal_text(&terminal, "Type to search · Enter/Space to change · Esc to cancel").await;
            let applied_dark = terminal
                .borrow()
                .writes
                .iter()
                .any(|write| write.contains("\x1b[38;2;138;190;183mTheme "));
            mode.shutdown_requested.set(true);
            let confirmation = tokio::time::timeout(Duration::from_secs(5), run)
                .await
                .expect("interactive shutdown");

            assert!(
                previewed_light,
                "highlight must render the light accent; after confirmation: {confirmation:?}"
            );
            confirmation
                .expect("confirmation must not panic")
                .expect("interactive result");
            assert!(returned_to_list, "confirmation must return to the settings list");
            assert!(applied_dark, "settings list must render the dark accent");
            assert_eq!(settings_file(&mode, agent_dir.path())["theme"], "dark");
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn trust_selector_saves_decision_and_reports_status() {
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

            terminal.borrow_mut().send_input("/trust");
            mode.ui.process_events();
            terminal.borrow_mut().send_input("\r");
            mode.ui.process_events();
            let output = pump(&mode, &mut events, &terminal, |output| output.contains("Project trust")).await;
            assert!(output.contains("Project trust"));

            terminal.borrow_mut().send_input("\r");
            mode.ui.process_events();
            let output = pump(&mode, &mut events, &terminal, |output| {
                output.contains("Saved trust decision: trusted.")
            })
            .await;
            assert!(output.contains("Saved trust decision: trusted. Restart pi for this to take effect."));

            let session_cwd = mode.session().cwd().to_owned();
            let session_agent_dir = mode.session().agent_dir().to_owned();
            let store = crate::core::trust_manager::ProjectTrustStore::new(&session_agent_dir).expect("trust store");
            let entry = store
                .get_entry(&session_cwd)
                .expect("trust entry read")
                .expect("saved trust entry");
            assert_eq!(
                entry.decision,
                crate::core::trust_manager::ProjectTrustDecision::Trusted
            );
        })
        .await;
}
