use super::*;

#[tokio::test(flavor = "current_thread")]
async fn extension_ui_input_stack_keeps_top_dialog_when_covered_input_cancels() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            let editor = mode.editor_handle.borrow().clone();
            let (first_send, first_receive) = tokio::sync::oneshot::channel();
            mode.handle_ui_request(UiRequest::Input {
                title: "first".into(),
                placeholder: None,
                timeout: None,
                secret: false,
                signal: None,
                respond: first_send,
            })
            .await;
            let first = mode.editor_container.borrow().children()[0].clone();

            let (second_send, second_receive) = tokio::sync::oneshot::channel();
            mode.handle_ui_request(UiRequest::Input {
                title: "second".into(),
                placeholder: None,
                timeout: None,
                secret: false,
                signal: None,
                respond: second_send,
            })
            .await;
            let second = mode.editor_container.borrow().children()[0].clone();
            assert!(!Rc::ptr_eq(&first, &second));

            first.borrow_mut().handle_input(&"\x1b".into());
            assert_eq!(first_receive.await.unwrap(), None);
            assert!(
                Rc::ptr_eq(&second, &mode.editor_container.borrow().children()[0]),
                "canceling a covered input must leave the top input visible"
            );
            tokio::task::yield_now().await;

            second.borrow_mut().handle_input(&"\x1b".into());
            assert_eq!(second_receive.await.unwrap(), None);
            assert!(Rc::ptr_eq(&editor, &mode.editor_container.borrow().children()[0]));
            tokio::task::yield_now().await;
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn custom_editor_replacement_waits_for_extension_dialogs_to_close() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            let done = Rc::new(RefCell::new(None::<ExtensionUiDone>));
            let capture = Rc::clone(&done);
            let (send, receive) = tokio::sync::oneshot::channel();
            mode.show_extension_custom(
                Rc::new(move |_, done| {
                    *capture.borrow_mut() = Some(done);
                    crate::core::extensions::ready_custom_component(Box::new(StaticWidget))
                }),
                Some(ExtensionUiCustomOptions {
                    overlay: Some(false),
                    ..Default::default()
                }),
                send,
            )
            .unwrap();
            tokio::task::yield_now().await;
            let dialog = mode.editor_container.borrow().children()[0].clone();
            let factory: ExtensionEditorFactory =
                Arc::new(|_, _, _| Rc::new(RefCell::new(TestEditorComponent)) as Rc<RefCell<dyn EditorComponent>>);

            mode.set_custom_editor_component(Some(factory)).unwrap();
            assert!(
                Rc::ptr_eq(&dialog, &mode.editor_container.borrow().children()[0]),
                "custom editor replacement must not displace an open dialog"
            );
            done.borrow().as_ref().unwrap().call(None);
            assert_eq!(receive.await.unwrap().unwrap(), None);
            assert!(Rc::ptr_eq(
                &mode.editor_handle.borrow(),
                &mode.editor_container.borrow().children()[0]
            ));
            assert!(
                !Rc::ptr_eq(
                    &mode.editor(),
                    &(mode.default_editor.clone() as Rc<RefCell<dyn EditorComponent>>)
                ),
                "the replacement editor must appear when the dialog closes"
            );
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn reset_extension_ui_disposes_all_editor_dialogs_without_double_disposal() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            let disposals = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let retained = Rc::new(RefCell::new(Vec::new()));

            for _ in 0..2 {
                let (send, _receive) = tokio::sync::oneshot::channel();
                let disposed = disposals.clone();
                let retained_done = Rc::clone(&retained);
                mode.show_extension_custom(
                    Rc::new(move |_, done| {
                        retained_done.borrow_mut().push(done);
                        crate::core::extensions::ready_custom_component(Box::new(DisposableWidget(disposed.clone())))
                    }),
                    Some(ExtensionUiCustomOptions {
                        overlay: Some(false),
                        ..Default::default()
                    }),
                    send,
                )
                .unwrap();
                tokio::task::yield_now().await;
            }

            mode.reset_extension_ui().unwrap();
            assert!(Rc::ptr_eq(
                &mode.editor_handle.borrow(),
                &mode.editor_container.borrow().children()[0]
            ));
            assert_eq!(disposals.load(std::sync::atomic::Ordering::SeqCst), 2);
            for done in retained.borrow().iter() {
                done.call(None);
            }
            assert_eq!(
                disposals.load(std::sync::atomic::Ordering::SeqCst),
                2,
                "late Done must not dispose a reset dialog again"
            );
            assert!(Rc::ptr_eq(
                &mode.editor_handle.borrow(),
                &mode.editor_container.borrow().children()[0]
            ));
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn reset_extension_ui_removes_custom_overlays_and_preserves_other_overlays() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            let unrelated = mode.ui.show_overlay(component(Text::new("unrelated", 1, 0)), None);
            let disposals = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let retained = Rc::new(RefCell::new(Vec::new()));

            for _ in 0..2 {
                let (send, _receive) = tokio::sync::oneshot::channel();
                let disposed = disposals.clone();
                let retained_done = Rc::clone(&retained);
                mode.show_extension_custom(
                    Rc::new(move |_, done| {
                        retained_done.borrow_mut().push(done);
                        crate::core::extensions::ready_custom_component(Box::new(DisposableWidget(disposed.clone())))
                    }),
                    Some(ExtensionUiCustomOptions {
                        overlay: Some(true),
                        ..Default::default()
                    }),
                    send,
                )
                .unwrap();
                tokio::task::yield_now().await;
            }

            assert!(!unrelated.is_focused());
            assert!(mode.ui.has_overlay_entries());
            mode.reset_extension_ui().unwrap();
            assert!(mode.ui.has_overlay_entries(), "reset must preserve unrelated overlays");
            unrelated.focus();
            assert!(unrelated.is_focused(), "reset must preserve unrelated overlays");
            assert_eq!(disposals.load(std::sync::atomic::Ordering::SeqCst), 2);
            for done in retained.borrow().iter() {
                done.call(None);
            }
            assert_eq!(
                disposals.load(std::sync::atomic::Ordering::SeqCst),
                2,
                "late done must not dispose twice"
            );
            assert!(unrelated.is_focused(), "late done must not close unrelated overlays");
            unrelated.hide();
            assert!(
                !mode.ui.has_overlay_entries(),
                "reset must remove every extension overlay"
            );
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn extension_ui_done_removes_its_overlay_without_closing_a_newer_overlay() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            let retained = Rc::new(RefCell::new(None::<ExtensionUiDone>));
            let capture = Rc::clone(&retained);
            let disposals = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let disposed = disposals.clone();
            let (send, receive) = tokio::sync::oneshot::channel();
            mode.show_extension_custom(
                Rc::new(move |_, done| {
                    *capture.borrow_mut() = Some(done);
                    crate::core::extensions::ready_custom_component(Box::new(DisposableWidget(disposed.clone())))
                }),
                Some(ExtensionUiCustomOptions {
                    overlay: Some(true),
                    ..Default::default()
                }),
                send,
            )
            .unwrap();
            tokio::task::yield_now().await;

            let unrelated = mode
                .extension_factory_context()
                .tui
                .show_overlay(Box::new(StaticWidget), None);
            assert!(unrelated.is_focused());
            retained.borrow().as_ref().unwrap().call(None);
            assert_eq!(receive.await.unwrap().unwrap(), None);
            assert!(unrelated.is_focused(), "Done must remove its own overlay");
            assert_eq!(disposals.load(std::sync::atomic::Ordering::SeqCst), 1);
            unrelated.hide();
            assert!(
                !mode.ui.has_overlay_entries(),
                "the custom overlay must not remain underneath"
            );
            assert_eq!(disposals.load(std::sync::atomic::Ordering::SeqCst), 1);
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn extension_ui_overlay_uses_component_width_and_closes_once() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            mode.ui.set_show_hardware_cursor(true);
            let width = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let disposed = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let done = Rc::new(RefCell::new(None::<ExtensionUiDone>));
            let (w, d, callback) = (width.clone(), disposed.clone(), done.clone());
            let (send, receive) = tokio::sync::oneshot::channel();
            mode.show_extension_custom(
                Rc::new(move |_, done| {
                    *callback.borrow_mut() = Some(done.clone());
                    crate::core::extensions::ready_custom_component(Box::new(SizedExtensionInput {
                        done,
                        focus: std::sync::atomic::AtomicBool::new(false),
                        rendered_width: w.clone(),
                        disposed: d.clone(),
                    }))
                }),
                Some(ExtensionUiCustomOptions {
                    overlay: Some(true),
                    ..Default::default()
                }),
                send,
            )
            .unwrap();
            tokio::task::yield_now().await;
            terminal.borrow_mut().writes.clear();
            mode.ui.render_now().unwrap();
            assert_eq!(width.load(std::sync::atomic::Ordering::SeqCst), 70);
            assert!(
                JsString::join(&terminal.borrow().writes, "").contains("\x1b[13G"),
                "centered 70-cell overlay plus seven input cells must position hardware cursor at column 13"
            );
            assert!(
                !JsString::join(&terminal.borrow().writes, "").contains(pi_tui::tui::CURSOR_MARKER),
                "renderer must consume cursor markers"
            );
            let done = done.borrow().clone().unwrap();
            terminal.borrow_mut().send_input("\r");
            mode.ui.process_events();
            assert_eq!(
                receive.await.unwrap().unwrap(),
                Some(pi_js_compat::js_json!({"action":"Search","query":"x"}))
            );
            assert!(!mode.ui.has_overlay_entries());
            assert_eq!(disposed.load(std::sync::atomic::Ordering::SeqCst), 1);
            done.call(None);
            assert_eq!(disposed.load(std::sync::atomic::Ordering::SeqCst), 1);
            assert!(
                mode.editor()
                    .borrow_mut()
                    .render(40)
                    .iter()
                    .any(|line| line.contains(pi_tui::tui::CURSOR_MARKER))
            );
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn extension_ui_overlay_explicit_options_and_synchronous_close() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            let width = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let captured = width.clone();
            let done = Rc::new(RefCell::new(None::<ExtensionUiDone>));
            let callback = done.clone();
            let (send, receive) = tokio::sync::oneshot::channel();
            mode.show_extension_custom(
                Rc::new(move |_, done| {
                    *callback.borrow_mut() = Some(done.clone());
                    crate::core::extensions::ready_custom_component(Box::new(SizedExtensionInput {
                        done,
                        focus: std::sync::atomic::AtomicBool::new(false),
                        rendered_width: captured.clone(),
                        disposed: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
                    }))
                }),
                Some(ExtensionUiCustomOptions {
                    overlay: Some(true),
                    overlay_options: Some(Arc::new(|| crate::core::extensions::types::ExtensionUiOverlayOptions {
                        width: Some(pi_tui::tui::SizeValue::Absolute(47.0)),
                        ..Default::default()
                    })),
                    ..Default::default()
                }),
                send,
            )
            .unwrap();
            tokio::task::yield_now().await;
            mode.ui.render_now().unwrap();
            assert_eq!(width.load(std::sync::atomic::Ordering::SeqCst), 47);
            done.borrow().clone().unwrap().call(None);
            assert_eq!(receive.await.unwrap().unwrap(), None);
            assert!(!mode.ui.has_overlay_entries());
            let (send, receive) = tokio::sync::oneshot::channel();
            mode.show_extension_custom(
                Rc::new(|_, done| {
                    done.call(Some(pi_js_compat::js_json!("immediate")));
                    crate::core::extensions::ready_custom_component(Box::new(StaticWidget))
                }),
                Some(ExtensionUiCustomOptions {
                    overlay: Some(true),
                    ..Default::default()
                }),
                send,
            )
            .unwrap();
            tokio::task::yield_now().await;
            assert_eq!(
                receive.await.unwrap().unwrap(),
                Some(pi_js_compat::js_json!("immediate"))
            );
            assert!(
                !mode.ui.has_overlay_entries(),
                "factory completed synchronously: do not mount"
            );
            let (send, receive) = tokio::sync::oneshot::channel();
            let callback = Rc::new(RefCell::new(None::<ExtensionUiDone>));
            let captured = callback.clone();
            mode.show_extension_custom(
                Rc::new(move |_, done| {
                    *captured.borrow_mut() = Some(done);
                    crate::core::extensions::ready_custom_component(Box::new(StaticWidget))
                }),
                Some(ExtensionUiCustomOptions {
                    overlay: Some(false),
                    overlay_options: Some(Arc::new(|| panic!("non-overlay UI must not resolve overlay options"))),
                    ..Default::default()
                }),
                send,
            )
            .unwrap();
            tokio::task::yield_now().await;
            callback.borrow().clone().unwrap().call(None);
            assert_eq!(receive.await.unwrap().unwrap(), None);
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn extension_ui_overlay_focus_emits_cursor_and_restores_editor() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            let focused = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let state = focused.clone();
            let (send, _receive) = tokio::sync::oneshot::channel();
            mode.show_extension_custom(
                Rc::new(move |_, _| {
                    crate::core::extensions::ready_custom_component(Box::new(FocusedExtensionInput(state.clone())))
                }),
                Some(ExtensionUiCustomOptions {
                    overlay: Some(true),
                    ..Default::default()
                }),
                send,
            )
            .unwrap();
            tokio::task::yield_now().await;
            assert!(focused.load(std::sync::atomic::Ordering::SeqCst));
            let component = mode.ui.get_focused_component().unwrap();
            assert_eq!(
                component.borrow_mut().render(40),
                vec![format!("input{}", pi_tui::tui::CURSOR_MARKER)]
            );
            mode.ui.hide_overlay();
            assert!(!focused.load(std::sync::atomic::Ordering::SeqCst));
            assert!(
                mode.editor()
                    .borrow_mut()
                    .render(40)
                    .iter()
                    .any(|line| line.contains(pi_tui::tui::CURSOR_MARKER))
            );
        })
        .await;
}
