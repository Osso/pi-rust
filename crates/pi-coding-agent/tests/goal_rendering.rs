use crate::shared_bundled as bundled;

use pi_coding_agent::bundled_extensions::goal::rendering::{
    render_supervisor_message, supervisor_status_entry_renderer,
};
use pi_coding_agent::core::extensions::types::{
    CustomMessageContent, CustomMessageValue, EntryRenderOptions, MessageRenderOptions,
};
use pi_coding_agent::core::session_manager::CustomEntry;
use pi_coding_agent::modes::interactive::theme::{ColorMode, ColorValue, REQUIRED_COLORS, Theme};
use pi_coding_agent::utils::ansi::strip_ansi;
use pi_js_compat::js_json as json;
use pi_js_compat::js_json::JsString;
use pi_tui::tui::ComponentRef;
use std::cell::RefCell;
use std::rc::Rc;

pub(super) fn theme() -> Theme {
    let colors = REQUIRED_COLORS
        .iter()
        .map(|key| (JsString::from(*key), ColorValue::Text("#808080".into())))
        .collect::<Vec<_>>();
    Theme::new(&colors, &colors, ColorMode::Truecolor, None, None).unwrap()
}

#[test]
fn supervisor_message_renderer_does_not_insert_a_blank_line() {
    let message = CustomMessageValue {
        custom_type: "supervisor".into(),
        content: CustomMessageContent::Text("body".into()),
        display: true,
        details: None,
        timestamp: 1.0,
    };
    let component = render_supervisor_message(&message, &MessageRenderOptions { expanded: false }, &theme()).unwrap();
    let rendered = component
        .borrow_mut()
        .render(100)
        .iter()
        .map(strip_ansi)
        .collect::<Vec<_>>();
    assert_eq!(rendered.len(), 2, "{rendered:?}");
    assert!(rendered[0].contains("[Supervisor]"), "{rendered:?}");
    assert!(rendered[1].contains("body"), "{rendered:?}");
}

#[tokio::test(flavor = "current_thread")]
async fn goal_countdown_rejected_scoped_repaint_preserves_visible_text() {
    tokio::task::LocalSet::new().run_until(async {
        let renderer = supervisor_status_entry_renderer();
        let deadline = pi_js_compat::date::to_iso_string_value(pi_js_compat::date::js_now_millis() + 300.0).unwrap();
        let entry: CustomEntry = json::from_value(&json!({"type":"custom", "id":"timer", "parentId":null, "timestamp":"2026-10-25T00:00:00.000Z", "customType":"supervisor-status", "data":{"message":"waiting", "reviewAt":deadline}})).unwrap();
        let cleanups = Rc::new(RefCell::new(Vec::<Rc<dyn Fn()>>::new()));
        let collect = cleanups.clone();
        let options = EntryRenderOptions { expanded:false, session_id:"timer-session".into(), request_render:Rc::new(|| Ok(false)), register_cleanup:Rc::new(move |cleanup| collect.borrow_mut().push(cleanup)) };
        let component = renderer(&entry, &options, &theme()).unwrap();
        let before = component.borrow_mut().render(14);
        tokio::time::sleep(std::time::Duration::from_millis(400)).await;
        assert_eq!(component.borrow_mut().render(14), before, "a root render must not update a rejected scoped countdown");
        for cleanup in cleanups.take() { cleanup(); }
    }).await;
}

#[tokio::test(flavor = "current_thread")]
async fn goal_countdown_owner_repaint_renders_due_without_shrinking_then_cleans_up() {
    use pi_coding_agent::bundled_extensions::goal::{
        rendering::create_supervisor_status_entry_renderer, wait_countdown::create_wait_countdown_refresher,
    };
    tokio::task::LocalSet::new().run_until(async {
        let directory = tempfile::tempdir().unwrap();
        let harness = bundled::Harness::new(Vec::new(), pi_coding_agent::core::extensions::create_extension_runtime(), bundled::HarnessOptions::new(directory.path().to_str().unwrap())).await;
        let ctx = harness.context();
        let refresher = create_wait_countdown_refresher();
        let renderer = create_supervisor_status_entry_renderer(refresher.clone());
        let deadline = pi_js_compat::date::to_iso_string_value(pi_js_compat::date::js_now_millis() + 250.0).unwrap();
        let entry: CustomEntry = json::from_value(&json!({"type":"custom", "id":"live-timer", "parentId":null, "timestamp":"2026-10-25T00:00:00.000Z", "customType":"supervisor-status", "data":{"message":"waiting", "reviewAt":deadline}})).unwrap();
        let target = Rc::new(RefCell::new(None::<ComponentRef>));
        let painted = Rc::new(RefCell::new(Vec::<Vec<JsString>>::new()));
        let callback_target = target.clone();
        let callback_painted = painted.clone();
        let cleanups = Rc::new(RefCell::new(Vec::<Rc<dyn Fn()>>::new()));
        let collect = cleanups.clone();
        let options = EntryRenderOptions { expanded:false, session_id:ctx.session_manager().unwrap().get_session_id(), request_render:Rc::new(move || {
            let lines = callback_target.borrow().as_ref().unwrap().borrow_mut().render(14);
            callback_painted.borrow_mut().push(lines);
            Ok(true)
        }), register_cleanup:Rc::new(move |cleanup| collect.borrow_mut().push(cleanup)) };
        let component = renderer(&entry, &options, &theme()).unwrap();
        let before = component.borrow_mut().render(14);
        *target.borrow_mut() = Some(component.clone());
        refresher.start(ctx, &deadline.into()).unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(400)).await;
        let painted = painted.borrow();
        assert_eq!(painted.len(), 1, "expiration repaints once");
        assert_eq!(painted[0].len(), before.len(), "countdown reserves wrapped height");
        assert!(painted[0].iter().any(|line| strip_ansi(line).contains("Review due")));
        drop(painted);
        for cleanup in cleanups.take() { cleanup(); }
        refresher.clear_all();
    }).await;
}
