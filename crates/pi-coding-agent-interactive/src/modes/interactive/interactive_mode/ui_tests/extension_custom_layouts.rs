use super::*;

pub(super) struct FocusedExtensionInput(pub(super) Arc<std::sync::atomic::AtomicBool>);

impl ExtensionUiComponent for FocusedExtensionInput {
    fn focused(&self) -> Option<bool> {
        Some(self.0.load(std::sync::atomic::Ordering::SeqCst))
    }

    fn set_focused(&self, focused: bool) {
        self.0.store(focused, std::sync::atomic::Ordering::SeqCst);
    }

    fn render(&self, _width: usize) -> Vec<JsString> {
        vec![js_format!(
            "input{}",
            if self.focused() == Some(true) {
                pi_tui::tui::CURSOR_MARKER
            } else {
                ""
            }
        )]
    }
}

pub(super) struct SizedExtensionInput {
    pub(super) done: ExtensionUiDone,
    pub(super) focus: std::sync::atomic::AtomicBool,
    pub(super) rendered_width: Arc<std::sync::atomic::AtomicUsize>,
    pub(super) disposed: Arc<std::sync::atomic::AtomicUsize>,
}

impl ExtensionUiComponent for SizedExtensionInput {
    fn handle_input(&self, data: &JsString) {
        if data == "\r" {
            self.done
                .call(Some(pi_js_compat::js_json!({"action":"Search","query":"x"})));
        }
    }
    fn width(&self) -> Option<pi_tui::tui::SizeValue> {
        Some(pi_tui::tui::SizeValue::Absolute(70.0))
    }
    fn focused(&self) -> Option<bool> {
        Some(self.focus.load(std::sync::atomic::Ordering::SeqCst))
    }
    fn set_focused(&self, focused: bool) {
        self.focus.store(focused, std::sync::atomic::Ordering::SeqCst);
    }
    fn render(&self, width: usize) -> Vec<JsString> {
        self.rendered_width.store(width, std::sync::atomic::Ordering::SeqCst);
        vec![js_format!(
            "overlay{}",
            if self.focused() == Some(true) {
                pi_tui::tui::CURSOR_MARKER
            } else {
                ""
            }
        )]
    }
    fn dispose(&self) {
        self.disposed.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
}

pub(super) struct LocalEditorForm {
    pub(super) editor: RefCell<pi_tui::components::editor::Editor>,
    pub(super) done: ExtensionUiDone,
}
impl ExtensionUiComponent for LocalEditorForm {
    fn render(&self, width: usize) -> Vec<JsString> {
        self.editor.borrow_mut().render(width)
    }
    fn handle_input(&self, data: &JsString) {
        if data == "\r" {
            self.done
                .call(Some(pi_js_compat::js_json!(self.editor.borrow().get_text())));
        } else {
            self.editor.borrow_mut().handle_input(&JsString::from(data));
        }
    }
}

struct RetainedOverlay {
    handle: Rc<RefCell<Option<Rc<dyn crate::core::extensions::ExtensionUiOverlayHandle>>>>,
    events: Arc<std::sync::Mutex<Vec<&'static str>>>,
    done: ExtensionUiDone,
}
impl ExtensionUiComponent for RetainedOverlay {
    fn render(&self, _: usize) -> Vec<JsString> {
        vec!["toggle".into()]
    }
    fn on_overlay_handle(&self, handle: Rc<dyn crate::core::extensions::ExtensionUiOverlayHandle>) {
        assert!(handle.is_focused());
        self.events.lock().unwrap().push("hook");
        *self.handle.borrow_mut() = Some(handle);
        let retained = self.handle.clone();
        let events = self.events.clone();
        let done = self.done.clone();
        tokio::task::spawn_local(async move {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            let handle = retained.borrow().clone().unwrap();
            handle.set_hidden(true);
            assert!(handle.is_hidden());
            assert!(!handle.is_focused());
            events.lock().unwrap().push("hidden");
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            handle.set_hidden(false);
            assert!(!handle.is_hidden());
            assert!(handle.is_focused());
            events.lock().unwrap().push("shown");
            done.call(None);
        });
    }
    fn dispose(&self) {
        self.events.lock().unwrap().push("disposed");
    }
}

#[tokio::test(flavor = "current_thread")]
async fn extension_ui_local_on_handle_retains_handle_for_later_timer() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            let events = Arc::new(std::sync::Mutex::new(Vec::new()));
            let captured = events.clone();
            let option_events = events.clone();
            let (send, receive) = tokio::sync::oneshot::channel();
            mode.show_extension_custom(
                Rc::new(move |_, done| {
                    crate::core::extensions::ready_custom_component(Box::new(RetainedOverlay {
                        handle: Rc::new(RefCell::new(None)),
                        events: captured.clone(),
                        done,
                    }))
                }),
                Some(ExtensionUiCustomOptions {
                    overlay: Some(true),
                    on_handle: Some(Arc::new(move |_| option_events.lock().unwrap().push("option"))),
                    ..Default::default()
                }),
                send,
            )
            .unwrap();
            tokio::task::yield_now().await;
            assert_eq!(*events.lock().unwrap(), vec!["hook", "option"]);
            assert_eq!(
                tokio::time::timeout(std::time::Duration::from_secs(2), receive)
                    .await
                    .unwrap()
                    .unwrap()
                    .unwrap(),
                None
            );
            assert_eq!(
                *events.lock().unwrap(),
                vec!["hook", "option", "hidden", "shown", "disposed"]
            );
            assert!(!mode.ui.has_overlay_entries());
        })
        .await;
}

struct NestedInput {
    width: Arc<std::sync::atomic::AtomicUsize>,
    input: Arc<std::sync::Mutex<Vec<JsString>>>,
}
impl ExtensionUiComponent for NestedInput {
    fn render(&self, width: usize) -> Vec<JsString> {
        self.width.store(width, std::sync::atomic::Ordering::SeqCst);
        vec![JsString::from("nested")]
    }
    fn handle_input(&self, input: &JsString) {
        self.input.lock().unwrap().push(input.clone());
    }
}

#[tokio::test(flavor = "current_thread")]
async fn extension_ui_nested_overlay_options_input_and_passive_focus() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            let tui = mode.extension_factory_context().tui;
            let width = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let input = Arc::new(std::sync::Mutex::new(Vec::new()));
            let active = tui.show_overlay(
                Box::new(NestedInput {
                    width: width.clone(),
                    input: input.clone(),
                }),
                Some(crate::core::extensions::ExtensionUiOverlayOptions {
                    width: Some(pi_tui::tui::SizeValue::Absolute(23.0)),
                    ..Default::default()
                }),
            );
            mode.ui.render_now().unwrap();
            assert_eq!(width.load(std::sync::atomic::Ordering::SeqCst), 23);
            let passive = tui.show_overlay(
                Box::new(StaticWidget),
                Some(crate::core::extensions::ExtensionUiOverlayOptions {
                    non_capturing: true,
                    ..Default::default()
                }),
            );
            assert!(active.is_focused());
            assert!(!passive.is_focused());
            terminal.borrow_mut().send_input("nested key");
            mode.ui.process_events();
            assert_eq!(*input.lock().unwrap(), vec!["nested key"]);
            passive.focus();
            assert!(passive.is_focused());
            passive.unfocus();
            assert!(active.is_focused());
            active.set_hidden(true);
            assert!(!active.is_focused());
            active.set_hidden(false);
            assert!(active.is_focused());
            active.hide();
            assert!(mode.ui.has_overlay_entries(), "hide removes only its own entry");
            passive.hide();
            assert!(!mode.ui.has_overlay_entries());
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn extension_ui_local_editor_nested_overlay_and_handle_callback() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            let observed = Arc::new(std::sync::Mutex::new(Vec::new()));
            let callback = observed.clone();
            let (send, receive) = tokio::sync::oneshot::channel();
            mode.show_extension_custom(
                Rc::new(|context, done| {
                    let nested = context.tui.show_overlay(Box::new(StaticWidget), None);
                    assert!(nested.is_focused());
                    nested.set_hidden(true);
                    assert!(nested.is_hidden());
                    assert!(!nested.is_focused());
                    nested.set_hidden(false);
                    nested.focus();
                    assert!(nested.is_focused());
                    nested.unfocus();
                    assert!(!nested.is_focused());
                    nested.hide();
                    crate::core::extensions::ready_custom_component(Box::new(LocalEditorForm {
                        editor: RefCell::new(pi_tui::components::editor::Editor::new(
                            Rc::new(context.tui),
                            crate::modes::interactive::theme::get_editor_theme(),
                            pi_tui::components::editor::EditorOptions::default(),
                        )),
                        done,
                    }))
                }),
                Some(ExtensionUiCustomOptions {
                    overlay: Some(true),
                    on_handle: Some(Arc::new(move |handle| {
                        callback.lock().unwrap().push(handle.is_focused());
                        handle.set_hidden(true);
                        callback.lock().unwrap().push(handle.is_hidden());
                        handle.set_hidden(false);
                    })),
                    ..Default::default()
                }),
                send,
            )
            .unwrap();
            tokio::task::yield_now().await;
            assert_eq!(*observed.lock().unwrap(), vec![true, true]);
            terminal.borrow_mut().send_input("typed 🚀");
            mode.ui.process_events();
            terminal.borrow_mut().send_input("\r");
            mode.ui.process_events();
            assert_eq!(
                receive.await.unwrap().unwrap(),
                Some(pi_js_compat::js_json!("typed 🚀"))
            );
            assert!(!mode.ui.has_overlay_entries());
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn extension_ui_custom_restores_text_saved_before_construction_only_without_overlay() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            for overlay in [false, true] {
                mode.editor().borrow_mut().set_text(&JsString::from("before")).unwrap();
                let editor = mode.editor();
                let (send, receive) = tokio::sync::oneshot::channel();
                mode.show_extension_custom(
                    Rc::new(move |context, done| {
                        editor.borrow_mut().set_text(&JsString::from("factory")).unwrap();
                        crate::core::extensions::ready_custom_component(Box::new(LocalEditorForm {
                            editor: RefCell::new(pi_tui::components::editor::Editor::new(
                                Rc::new(context.tui),
                                crate::modes::interactive::theme::get_editor_theme(),
                                pi_tui::components::editor::EditorOptions::default(),
                            )),
                            done,
                        }))
                    }),
                    Some(ExtensionUiCustomOptions {
                        overlay: Some(overlay),
                        ..Default::default()
                    }),
                    send,
                )
                .unwrap();
                tokio::task::yield_now().await;
                let ui = mode.ui_context();
                ui.set_editor_text(&JsString::from("during")).unwrap();
                mode.handle_ui_requests().await;
                assert_eq!(mode.editor().borrow().get_text().unwrap(), "during");
                terminal.borrow_mut().send_input("\r");
                mode.ui.process_events();
                assert_eq!(receive.await.unwrap().unwrap(), Some(pi_js_compat::js_json!("")));
                assert_eq!(
                    mode.editor().borrow().get_text().unwrap(),
                    if overlay { "during" } else { "before" }
                );
            }
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn extension_editor_mutations_render_without_manual_refresh() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            let ui = mode.ui_context();

            terminal.borrow_mut().writes.clear();
            ui.set_editor_text(&JsString::from("set by extension")).unwrap();
            mode.handle_ui_requests().await;
            mode.ui.flush_pending().unwrap();
            let set_output = terminal.borrow().output();
            assert!(set_output.contains("set by extension"), "{set_output:?}");

            terminal.borrow_mut().writes.clear();
            ui.paste_to_editor(&JsString::from("pasted by extension")).unwrap();
            mode.handle_ui_requests().await;
            mode.ui.flush_pending().unwrap();
            let paste_output = terminal.borrow().output();
            assert!(paste_output.contains("pasted by extension"), "{paste_output:?}");
            mode.stop().unwrap();
        })
        .await;
}
