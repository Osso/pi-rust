use pi_coding_agent::{
    core::{keybindings::KeybindingsManager, session_manager::SessionInfo},
    modes::interactive::{
        components::session_selector::{SessionListLoader, SessionSelectorComponent},
        theme::init_theme,
    },
};
use pi_js_compat::js_json::JsString;
use pi_tui::Component;
use serde_json::{Value, json};
use std::{cell::RefCell, rc::Rc, time::Instant};
struct Load {
    sender: Option<tokio::sync::oneshot::Sender<Result<Vec<SessionInfo>, JsString>>>,
}
fn loader(scope: &'static str, events: Rc<RefCell<Vec<Value>>>, loads: Rc<RefCell<Vec<Load>>>) -> SessionListLoader {
    Rc::new(move |progress| {
        assert!(progress.is_some());
        events.borrow_mut().push(json!(["load", scope]));
        let (sender, receiver) = tokio::sync::oneshot::channel();
        loads.borrow_mut().push(Load { sender: Some(sender) });
        Box::pin(async move { receiver.await.unwrap() })
    })
}
fn session(scope: &str) -> SessionInfo {
    SessionInfo {
        path: format!("/sessions/{scope}.jsonl").into(),
        id: scope.into(),
        cwd: "/fixture".into(),
        name: Some(format!("name {scope}").into()),
        is_archived: None,
        parent_session_path: None,
        created: 7258118400000.0,
        modified: 7258118400000.0,
        message_count: 2,
        first_message: "fixture".into(),
    }
}

#[tokio::test(flavor = "current_thread")]
async fn clears_previous_scope_rows_while_next_scope_loads() {
    init_theme(Some(&"dark".into()), false).unwrap();
    KeybindingsManager::new(Vec::new(), None).install();
    let events = Rc::new(RefCell::new(Vec::<Value>::new()));
    let loads = Rc::new(RefCell::new(Vec::<Load>::new()));
    let mut selector = SessionSelectorComponent::new(
        loader("current", events.clone(), loads.clone()),
        loader("all", events.clone(), loads.clone()),
        Rc::new(|_| {}),
        Rc::new(|| {}),
        Rc::new(|| {}),
        Rc::new(|| {}),
        pi_coding_agent::modes::interactive::components::session_selector::SessionSelectorOptions {
            rename_session: None,
            show_rename_hint: None,
            keybindings: None,
            control_db_path: None,
            archived_sessions_loader: None,
            current_session_file_path: None,
        },
    );
    let current_load = loads.borrow_mut()[0].sender.take().expect("current load started");
    assert!(current_load.send(Ok(vec![session("current")])).is_ok());
    selector.poll(Instant::now());
    assert!(selector.session_list().borrow().get_selected_session_path().is_some());

    selector.handle_input(&JsString::from("\t"));
    selector.poll(Instant::now());

    assert!(selector.session_list().borrow().get_selected_session_path().is_none());
}
