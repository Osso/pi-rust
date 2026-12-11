use super::*;

struct AsyncEditorForm {
    form: LocalEditorForm,
    disposed: Arc<std::sync::atomic::AtomicUsize>,
}
impl ExtensionUiComponent for AsyncEditorForm {
    fn render(&self, width: usize) -> Vec<JsString> {
        self.form.render(width)
    }
    fn handle_input(&self, data: &JsString) {
        self.form.handle_input(&JsString::from(data));
    }
    fn dispose(&self) {
        self.disposed.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
}

#[derive(Clone, Copy)]
struct SettlementCase {
    overlay: bool,
    early: bool,
    reject: bool,
}

type FactoryRelease = tokio::sync::oneshot::Sender<Result<(), JsString>>;
type FactoryPending = tokio::sync::oneshot::Receiver<Result<(), JsString>>;
type CustomResult = Result<Option<pi_js_compat::js_json::JsValue>, CallbackError>;

#[tokio::test(flavor = "current_thread")]
async fn extension_ui_async_factory_settlement_orders_mount_restore_and_early_done() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            for overlay in [false, true] {
                for (early, reject) in [(false, false), (false, true), (true, false), (true, true)] {
                    let case = SettlementCase { overlay, early, reject };
                    assert_async_factory_settlement(&mode, &terminal, case).await;
                }
            }
        })
        .await;
}

async fn assert_async_factory_settlement(
    mode: &InteractiveMode,
    terminal: &RefCell<CaptureTerminal>,
    case: SettlementCase,
) {
    mode.editor().borrow_mut().set_text(&JsString::from("before")).unwrap();
    let editor = mode.ui.get_focused_component().unwrap();
    let (release, pending) = tokio::sync::oneshot::channel::<Result<(), JsString>>();
    let handles = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let disposed = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let ui = mode.ui_context();
    let result = ui.custom(
        async_editor_factory(pending, case.early, disposed.clone()),
        Some(counting_custom_options(case.overlay, handles.clone())),
    );
    assert_pending_factory_keeps_editor(mode, terminal, &editor, ui.as_ref()).await;
    if case.early {
        let early_result = result.await;
        release_factory(release, case.reject).await;
        assert_eq!(early_result.unwrap(), Some(pi_js_compat::js_json!("early")));
        assert_editor_restored(mode, &editor, "during", "late settlement must not restore twice");
    } else {
        release_factory(release, case.reject).await;
        settle_released_factory(mode, terminal, &editor, result, case).await;
    }
    assert_settlement_counts(mode, case, &disposed, &handles);
}

fn async_editor_factory(
    pending: FactoryPending,
    early: bool,
    disposed: Arc<std::sync::atomic::AtomicUsize>,
) -> crate::core::extensions::types::ExtensionUiCustomFactory {
    let pending = Arc::new(std::sync::Mutex::new(Some(pending)));
    Arc::new(move |context, done| {
        let pending = pending.lock().unwrap().take().unwrap();
        let disposed = disposed.clone();
        if early {
            done.call(Some(pi_js_compat::js_json!("early")));
        }
        Ok(Box::pin(async move {
            pending.await.unwrap()?;
            let form = LocalEditorForm {
                editor: RefCell::new(pi_tui::components::editor::Editor::new(
                    Rc::new(context.tui),
                    crate::modes::interactive::theme::get_editor_theme(),
                    pi_tui::components::editor::EditorOptions::default(),
                )),
                done,
            };
            let component: Box<dyn ExtensionUiComponent> = Box::new(AsyncEditorForm { form, disposed });
            Ok(component)
        }))
    })
}

fn counting_custom_options(overlay: bool, handles: Arc<std::sync::atomic::AtomicUsize>) -> ExtensionUiCustomOptions {
    ExtensionUiCustomOptions {
        overlay: Some(overlay),
        on_handle: Some(Arc::new(move |_| {
            handles.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        })),
        ..Default::default()
    }
}

async fn release_factory(release: FactoryRelease, reject: bool) {
    let outcome = if reject {
        Err(JsString::from("async failure"))
    } else {
        Ok(())
    };
    release.send(outcome).unwrap();
    tokio::task::yield_now().await;
    tokio::task::yield_now().await;
}

async fn settle_released_factory(
    mode: &InteractiveMode,
    terminal: &RefCell<CaptureTerminal>,
    editor: &ComponentRef,
    result: impl std::future::Future<Output = CustomResult>,
    case: SettlementCase,
) {
    let restored_text = if case.overlay { "during" } else { "before" };
    if case.reject {
        assert_eq!(result.await, Err(CallbackError::new("async failure")));
        assert_editor_restored(mode, editor, restored_text, "rejected factory restores the editor");
        return;
    }
    assert_eq!(mode.ui.has_overlay_entries(), case.overlay);
    assert!(!Rc::ptr_eq(editor, &mode.ui.get_focused_component().unwrap()));
    terminal.borrow_mut().writes.clear();
    mode.ui.render_now().unwrap();
    terminal.borrow_mut().send_input("\r");
    mode.ui.process_events();
    assert_eq!(result.await.unwrap(), Some(pi_js_compat::js_json!("")));
    assert_eq!(mode.editor().borrow().get_text().unwrap(), restored_text);
}

fn assert_editor_restored(mode: &InteractiveMode, editor: &ComponentRef, text: &str, message: &str) {
    assert!(!mode.ui.has_overlay_entries());
    assert!(Rc::ptr_eq(editor, &mode.ui.get_focused_component().unwrap()));
    assert_eq!(mode.editor().borrow().get_text().unwrap(), text, "{message}");
}

fn assert_settlement_counts(
    mode: &InteractiveMode,
    case: SettlementCase,
    disposed: &std::sync::atomic::AtomicUsize,
    handles: &std::sync::atomic::AtomicUsize,
) {
    let mounted = !case.early && !case.reject;
    assert_eq!(
        disposed.load(std::sync::atomic::Ordering::SeqCst),
        usize::from(mounted),
        "unmounted components must not receive dispose"
    );
    assert_eq!(
        handles.load(std::sync::atomic::Ordering::SeqCst),
        usize::from(case.overlay && mounted)
    );
    assert!(!mode.ui.has_overlay_entries());
}

async fn assert_pending_factory_keeps_editor(
    mode: &InteractiveMode,
    terminal: &RefCell<CaptureTerminal>,
    editor: &ComponentRef,
    ui: &dyn ExtensionUiContext,
) {
    mode.handle_ui_requests().await;
    tokio::task::yield_now().await;
    assert!(!mode.ui.has_overlay_entries(), "pending factory must not mount");
    assert!(Rc::ptr_eq(editor, &mode.ui.get_focused_component().unwrap()));
    ui.set_editor_text(&JsString::from("during")).unwrap();
    mode.handle_ui_requests().await;
    terminal.borrow_mut().writes.clear();
    mode.ui.request_render_force();
    mode.ui.render_now().unwrap();
    assert!(
        JsString::join(&terminal.borrow().writes, "").contains("during"),
        "pending factory leaves editor visible"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn extension_ui_retained_done_after_rejection_preserves_unrelated_overlay() {
    tokio::task::LocalSet::new()
        .run_until(exercise_extension_ui_retained_done_after_rejection_preserves_unrelated_overlay())
        .await;
}

async fn exercise_extension_ui_retained_done_after_rejection_preserves_unrelated_overlay() {
    let (mode, _terminal, _faux, _temp) = build_mode().await;
    let _events = start(&mode).await;
    for overlay in [false, true] {
        for synchronous in [false, true] {
            assert_retained_done_after_rejection(&mode, overlay, synchronous).await;
        }
    }
}

async fn assert_retained_done_after_rejection(mode: &InteractiveMode, overlay: bool, synchronous: bool) {
    mode.editor().borrow_mut().set_text(&JsString::from("before")).unwrap();
    let done = reject_custom_and_retain_done(mode, overlay, synchronous).await;
    mode.editor()
        .borrow_mut()
        .set_text(&JsString::from("after rejection"))
        .unwrap();
    let unrelated = overlay.then(|| {
        mode.extension_factory_context()
            .tui
            .show_overlay(Box::new(StaticWidget), None)
    });
    done.call(None);
    assert_eq!(
        mode.ui.has_overlay_entries(),
        overlay,
        "Done after rejection must preserve unrelated overlays"
    );
    if let Some(unrelated) = unrelated {
        assert!(unrelated.is_focused());
        unrelated.hide();
    }
    assert_eq!(
        mode.editor().borrow().get_text().unwrap(),
        if overlay { "after rejection" } else { "before" }
    );
    assert_second_done_is_ignored(mode, &done);
}

async fn reject_custom_and_retain_done(mode: &InteractiveMode, overlay: bool, synchronous: bool) -> ExtensionUiDone {
    let retained = Rc::new(RefCell::new(None::<ExtensionUiDone>));
    let saved = retained.clone();
    let (send, receive) = tokio::sync::oneshot::channel();
    mode.show_extension_custom(
        Rc::new(move |_, done| {
            *saved.borrow_mut() = Some(done);
            if synchronous {
                Err(JsString::from("rejected"))
            } else {
                Ok(Box::pin(async { Err(JsString::from("rejected")) }))
            }
        }),
        Some(ExtensionUiCustomOptions {
            overlay: Some(overlay),
            ..Default::default()
        }),
        send,
    )
    .unwrap();
    tokio::task::yield_now().await;
    assert_eq!(receive.await.unwrap(), Err(CallbackError::new("rejected")));
    retained.borrow().clone().unwrap()
}

fn assert_second_done_is_ignored(mode: &InteractiveMode, done: &ExtensionUiDone) {
    mode.editor()
        .borrow_mut()
        .set_text(&JsString::from("after close"))
        .unwrap();
    done.call(None);
    assert_eq!(
        mode.editor().borrow().get_text().unwrap(),
        "after close",
        "only the first Done closes"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn extension_ui_unfocus_distinguishes_omitted_explicit_target_and_null() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            let editor = mode.ui.get_focused_component().unwrap();
            let tui = mode.extension_factory_context().tui;
            let first = tui.show_overlay(Box::new(StaticWidget), None);
            let second = tui.show_overlay(Box::new(StaticWidget), None);
            assert!(second.is_focused());
            second.unfocus();
            assert!(first.is_focused(), "omitted target restores previous focus");
            second.focus();
            second.unfocus_to(Some(editor.clone()));
            assert!(Rc::ptr_eq(&editor, &mode.ui.get_focused_component().unwrap()));
            second.focus();
            second.unfocus_to(None);
            assert!(mode.ui.get_focused_component().is_none(), "explicit null clears focus");
            first.focus();
            second.unfocus_to(None);
            assert!(first.is_focused(), "unfocused handle must not change focus");
            first.hide();
            second.hide();
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn extension_ui_factory_error_rejects_custom_without_changing_focus_or_overlay() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            mode.editor()
                .borrow_mut()
                .set_text(&JsString::from("draft 🚀"))
                .unwrap();
            let focused = mode.ui.get_focused_component().unwrap();
            for overlay in [false, true] {
                let ui = mode.ui_context();
                let result = ui.custom(
                    Arc::new(|_, _| Err(JsString::from("fixture constructor failed"))),
                    Some(ExtensionUiCustomOptions {
                        overlay: Some(overlay),
                        overlay_options: Some(Arc::new(|| panic!("failed factory must not resolve options"))),
                        on_handle: Some(Arc::new(|_| panic!("failed factory must not mount"))),
                        ..Default::default()
                    }),
                );
                mode.handle_ui_requests().await;
                assert_eq!(result.await, Err(CallbackError::new("fixture constructor failed")));
                assert!(!mode.ui.has_overlay_entries());
                assert!(Rc::ptr_eq(&focused, &mode.ui.get_focused_component().unwrap()));
                assert_eq!(mode.editor().borrow().get_text().unwrap(), "draft 🚀");
            }
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn extension_ui_factory_done_before_error_keeps_first_settlement() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            let ui = mode.ui_context();
            let result = ui.custom(
                Arc::new(|_, done| {
                    done.call(Some(pi_js_compat::js_json!("closed first")));
                    Err(JsString::from("too late"))
                }),
                None,
            );
            mode.handle_ui_requests().await;
            assert_eq!(result.await.unwrap(), Some(pi_js_compat::js_json!("closed first")));
            assert!(!mode.ui.has_overlay_entries());
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn closing_a_covered_extension_dialog_keeps_the_top_dialog_visible() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let _events = start(&mode).await;
            let first_done = Rc::new(RefCell::new(None::<ExtensionUiDone>));
            let first_capture = Rc::clone(&first_done);
            let first_disposals = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let first_disposed = first_disposals.clone();
            let (first_send, first_receive) = tokio::sync::oneshot::channel();
            mode.show_extension_custom(
                Rc::new(move |_, done| {
                    *first_capture.borrow_mut() = Some(done);
                    crate::core::extensions::ready_custom_component(Box::new(DisposableWidget(first_disposed.clone())))
                }),
                Some(ExtensionUiCustomOptions {
                    overlay: Some(false),
                    ..Default::default()
                }),
                first_send,
            )
            .unwrap();
            tokio::task::yield_now().await;
            let first_dialog = mode.editor_container.borrow().children()[0].clone();

            let second_done = Rc::new(RefCell::new(None::<ExtensionUiDone>));
            let second_capture = Rc::clone(&second_done);
            let second_disposals = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let second_disposed = second_disposals.clone();
            let (second_send, second_receive) = tokio::sync::oneshot::channel();
            mode.show_extension_custom(
                Rc::new(move |_, done| {
                    *second_capture.borrow_mut() = Some(done);
                    crate::core::extensions::ready_custom_component(Box::new(DisposableWidget(second_disposed.clone())))
                }),
                Some(ExtensionUiCustomOptions {
                    overlay: Some(false),
                    ..Default::default()
                }),
                second_send,
            )
            .unwrap();
            tokio::task::yield_now().await;
            let second_dialog = mode.editor_container.borrow().children()[0].clone();
            assert!(!Rc::ptr_eq(&first_dialog, &second_dialog));

            first_done.borrow().as_ref().unwrap().call(None);
            assert_eq!(first_receive.await.unwrap().unwrap(), None);
            assert_eq!(mode.editor_container.borrow().children().len(), 1);
            assert!(
                Rc::ptr_eq(&second_dialog, &mode.editor_container.borrow().children()[0]),
                "closing a covered dialog must keep the top dialog mounted"
            );
            assert_eq!(first_disposals.load(std::sync::atomic::Ordering::SeqCst), 1);
            assert_eq!(second_disposals.load(std::sync::atomic::Ordering::SeqCst), 0);

            second_done.borrow().as_ref().unwrap().call(None);
            assert_eq!(second_receive.await.unwrap().unwrap(), None);
            assert!(Rc::ptr_eq(
                &mode.editor_handle.borrow(),
                &mode.editor_container.borrow().children()[0]
            ));
            assert_eq!(second_disposals.load(std::sync::atomic::Ordering::SeqCst), 1);
        })
        .await;
}
