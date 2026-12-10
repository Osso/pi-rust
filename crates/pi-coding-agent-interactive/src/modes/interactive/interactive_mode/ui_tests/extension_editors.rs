use super::*;

#[tokio::test(flavor = "current_thread")]
async fn extension_context_exposes_autocomplete_and_editor_factories() {
    let local = tokio::task::LocalSet::new();
    local
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            let runner = mode.session().extension_runner();
            let context = runner.create_context();
            let ui = context.ui().expect("ui context");

            let wrapped = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let wrapped_by_factory = Arc::clone(&wrapped);
            ui.add_autocomplete_provider(Arc::new(move |provider| {
                wrapped_by_factory.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                provider
            }));
            mode.handle_ui_requests().await;
            assert_eq!(wrapped.load(std::sync::atomic::Ordering::SeqCst), 1);
            assert_eq!(mode.autocomplete_provider_wrappers.borrow().len(), 1);
            assert!(mode.autocomplete_provider.borrow().is_some());

            let factory: ExtensionEditorFactory = Arc::new(|_tui, _theme, _keybindings| {
                Rc::new(RefCell::new(TestEditorComponent)) as Rc<RefCell<dyn EditorComponent>>
            });
            ui.set_editor_component(Some(Arc::clone(&factory)));
            mode.handle_ui_requests().await;
            assert!(ui.get_editor_component().is_some());
            assert!(
                !Rc::ptr_eq(
                    &mode.editor(),
                    &(mode.default_editor.clone() as Rc<RefCell<dyn EditorComponent>>)
                ),
                "custom editor must be mounted"
            );

            ui.set_editor_component(None);
            mode.handle_ui_requests().await;
            assert!(ui.get_editor_component().is_none());
            assert!(
                Rc::ptr_eq(
                    &mode.editor(),
                    &(mode.default_editor.clone() as Rc<RefCell<dyn EditorComponent>>)
                ),
                "default editor must be restored"
            );
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn extension_ui_factory_builds_real_custom_editor() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            let ui = mode.session().extension_runner().create_context().ui().unwrap();
            ui.set_editor_component(Some(Arc::new(|tui, theme, keybindings| {
                Rc::new(RefCell::new(
                    CustomEditor::new(Rc::new(tui), theme, keybindings, Default::default()).expect("custom editor"),
                ))
            })));
            mode.handle_ui_requests().await;
            terminal.borrow_mut().send_input("real editor");
            mode.ui.process_events();
            assert_eq!(mode.editor().borrow().get_text().unwrap(), "real editor");
            let lines = mode.editor().borrow_mut().render(40);
            assert!(lines.iter().any(|line| line.contains("real editor")));
            assert!(lines.iter().any(|line| line.contains(pi_tui::tui::CURSOR_MARKER)));
            terminal.borrow_mut().send_input("\r");
            mode.ui.process_events();
            assert!(
                !mode.actions.borrow().is_empty(),
                "factory editor must inherit submit callback"
            );
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn custom_editor_uses_live_default_extension_shortcuts() {
    tokio::task::LocalSet::new()
        .run_until(async {
            use crate::core::extensions::{ExtensionApi, ExtensionFactory, LoadExtensionsResult};

            let runtime = crate::core::extensions::create_extension_runtime();
            let api_slot = Arc::new(Mutex::new(None));
            let factory: ExtensionFactory = Arc::new({
                let api_slot = Arc::clone(&api_slot);
                move |api: &ExtensionApi| {
                    *api_slot.lock().unwrap() = Some(api.clone());
                    Box::pin(async { Ok(()) })
                }
            });
            let extension = crate::core::extensions::load_extension_from_factory(
                factory,
                &"/tmp".into(),
                Arc::new(crate::core::event_bus::EventBusController::new()),
                runtime.clone(),
                &"/tmp/live-shortcuts".into(),
            )
            .await
            .unwrap();
            let loader = Arc::new(StaticResourceLoader {
                extensions: Some(LoadExtensionsResult {
                    extensions: vec![extension],
                    errors: Vec::new(),
                    runtime,
                }),
                ..Default::default()
            });
            let (mode, terminal, _faux, _temp) = build_mode_with_loader(loader, None).await;
            let mut events = start(&mode).await;
            let ui = mode.session().extension_runner().create_context().ui().unwrap();
            ui.set_editor_component(Some(Arc::new(|tui, theme, keybindings| {
                Rc::new(RefCell::new(
                    CustomEditor::new(Rc::new(tui), theme, keybindings, Default::default()).unwrap(),
                ))
            })));
            mode.handle_ui_requests().await;
            terminal.borrow_mut().send_input("ordinary input");
            mode.ui.process_events();
            assert_eq!(ui.get_editor_text().unwrap(), "ordinary input");

            let api = api_slot.lock().unwrap().take().unwrap();
            for text in ["first shortcut handler", "replacement shortcut handler"] {
                api.register_shortcut(
                    "alt+q".into(),
                    None,
                    Arc::new(move |ctx| {
                        Box::pin(async move {
                            ctx.ui()?.set_editor_text(&text.into())?;
                            Ok(())
                        })
                    }),
                )
                .unwrap();
                mode.setup_extension_shortcuts();
                terminal.borrow_mut().send_input("\x1bq");
                pump(&mode, &mut events, &terminal, |output| output.contains(text)).await;
                assert_eq!(ui.get_editor_text().unwrap(), text);
            }
            mode.stop().unwrap();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn extension_ui_factory_uses_base_fixed_cells() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, terminal, _faux, _temp) = build_mode_with_store(test_store()).await;
            let _events = start(&mode).await;
            let ui = mode.session().extension_runner().create_context().ui().unwrap();
            ui.set_editor_component(Some(Arc::new(|tui, theme, kb| {
                let cell = tui.create_fixed_cell();
                cell.place(0, 0);
                assert!(
                    !cell.update(&JsString::from("x")),
                    "TS base cells request a render, not an immediate write"
                );
                cell.clear();
                Rc::new(RefCell::new(
                    CustomEditor::new(Rc::new(tui), theme, kb, Default::default()).unwrap(),
                ))
            })));
            mode.handle_ui_requests().await;
            terminal.borrow_mut().send_input("fixed-cell input");
            mode.ui.process_events();
            assert_eq!(mode.editor().borrow().get_text().unwrap(), "fixed-cell input");
            assert!(
                mode.editor()
                    .borrow_mut()
                    .render(30)
                    .iter()
                    .any(|line| line.contains(pi_tui::tui::CURSOR_MARKER))
            );
        })
        .await;
}

struct ReleaseInput {
    opted_in: bool,
    inputs: Arc<std::sync::Mutex<Vec<JsString>>>,
}
impl ExtensionUiComponent for ReleaseInput {
    fn render(&self, _: usize) -> Vec<JsString> {
        vec!["release fixture".into()]
    }
    fn wants_key_release(&self) -> bool {
        self.opted_in
    }
    fn handle_input(&self, data: &JsString) {
        self.inputs.lock().unwrap().push(data.clone());
    }
}

#[tokio::test(flavor = "current_thread")]
async fn extension_ui_release_opt_in_reaches_real_tui() {
    assert!(!StaticWidget.wants_key_release());
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, terminal, _, _temp) = build_mode().await;
            let _events = start(&mode).await;
            for opted_in in [false, true] {
                let inputs = Arc::new(std::sync::Mutex::new(Vec::new()));
                let captured = inputs.clone();
                let (send, _receive) = tokio::sync::oneshot::channel();
                mode.show_extension_custom(
                    Rc::new(move |_, _| {
                        crate::core::extensions::ready_custom_component(Box::new(ReleaseInput {
                            opted_in,
                            inputs: captured.clone(),
                        }))
                    }),
                    None,
                    send,
                )
                .unwrap();
                tokio::task::yield_now().await;
                terminal.borrow_mut().send_input("a");
                terminal.borrow_mut().send_input("\x1b[97;1:3u");
                mode.ui.process_events();
                assert_eq!(
                    *inputs.lock().unwrap(),
                    if opted_in { vec!["a", "\x1b[97;1:3u"] } else { vec!["a"] }
                );
                mode.restore_editor();
            }
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn extension_ui_tui_lifecycle_is_synchronous_and_force_redraws() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, terminal, _, _temp) = build_mode().await;
            let _events = start(&mode).await;
            let lifecycle_events = Rc::new(RefCell::new(Vec::new()));
            let observed_events = Rc::clone(&lifecycle_events);
            terminal.borrow_mut().lifecycle_observer = Some(Rc::new(move |event| {
                observed_events.borrow_mut().push(event);
                Ok(())
            }));
            let tui = mode.extension_factory_context().tui;
            mode.set_extension_header(Some(Arc::new(|_| {
                Ok(crate::core::extensions::types::ExtensionUiHeader {
                    component: Box::new(StaticWidget),
                    set_expanded: None,
                })
            })))
            .unwrap();
            mode.ui.render_now().unwrap();
            terminal.borrow_mut().writes.clear();
            tui.request_render_force();
            mode.handle_ui_requests().await;
            mode.ui.flush_pending().unwrap();
            assert!(
                terminal.borrow().output().contains("custom widget"),
                "forced redraw must repaint unchanged frame: {:?}",
                terminal.borrow().writes
            );
            terminal.borrow_mut().writes.clear();
            tui.stop().unwrap();
            assert_eq!(
                *lifecycle_events.borrow(),
                vec!["stop"],
                "stop must finish before returning"
            );
            lifecycle_events.borrow_mut().clear();
            terminal.borrow_mut().writes.clear();
            tui.start().unwrap();
            assert_eq!(
                *lifecycle_events.borrow(),
                vec!["start"],
                "start must finish before returning"
            );
            lifecycle_events.borrow_mut().clear();
            terminal.borrow_mut().writes.clear();
            tui.stop().unwrap();
            assert_eq!(*lifecycle_events.borrow(), vec!["stop"]);
            lifecycle_events.borrow_mut().clear();
            let error = TerminalRawModeError::new(true, "fixture raw-mode failure");
            terminal.borrow_mut().start_error = Some(error.clone());
            let actual = tui.start().unwrap_err();
            assert_eq!(
                *lifecycle_events.borrow(),
                vec!["start"],
                "failed start must reach the terminal"
            );
            assert_eq!(actual.thrown_value(), CallbackError::from(error.clone()).thrown_value());
            assert!(
                actual
                    .original
                    .as_ref()
                    .unwrap()
                    .downcast_ref::<TerminalRawModeError>()
                    .is_some_and(|original| original == &error)
            );
            terminal.borrow_mut().start_error = None;
        })
        .await;
}
