use super::ui_tests::{build_mode, start};

#[tokio::test(flavor = "current_thread")]
async fn extension_ui_render_handle_can_request_redraw_from_another_thread() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, terminal, _, _temp) = build_mode().await;
            let _events = start(&mode).await;
            let text = "timer redraw target";
            mode.editor().borrow_mut().set_text(&text.into()).unwrap();
            mode.ui.request_render_force();
            mode.ui.render_now().unwrap();
            let initial = terminal.borrow().output().to_utf8().unwrap().matches(text).count();
            assert!(initial > 0);

            let tui = mode.extension_factory_context().tui;
            std::thread::spawn(move || tui.request_render_force()).join().unwrap();
            mode.handle_ui_requests().await;
            mode.ui.flush_pending().unwrap();
            let after = terminal.borrow().output().to_utf8().unwrap().matches(text).count();
            assert!(after > initial);
            mode.stop().unwrap();
        })
        .await;
}
