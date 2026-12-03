use super::*;
use crate::core::{
    auth_storage::AuthStorage, create_event_bus, model_registry::ModelRegistry, session_manager::SessionManager,
};
use pi_ai::request::CallbackError;
use pi_js_compat::js_json::JsString;
use serde::Deserialize;
use std::{
    collections::HashMap,
    sync::{
        Mutex,
        atomic::{AtomicI64, Ordering},
    },
};

type Notice = (i64, NotifyType, String);

#[derive(Default)]
struct Ui {
    now: Arc<AtomicI64>,
    notices: Mutex<Vec<Notice>>,
}
impl ExtensionUiContext for Ui {
    fn notify(&self, text: &JsString, level: Option<NotifyType>) -> Result<(), CallbackError> {
        self.notices.lock().unwrap().push((
            self.now.load(Ordering::Relaxed),
            level.unwrap(),
            text.to_utf8().unwrap(),
        ));
        Ok(())
    }
}

async fn load_runner(ui: &Arc<Ui>) -> ExtensionRunner {
    let runtime = create_extension_runtime();
    let time = ui.now.clone();
    let clock: Clock = Arc::new(move || time.load(Ordering::Relaxed));
    let cwd = JsString::from(env!("CARGO_MANIFEST_DIR"));
    let extension = load_extension_from_factory(
        Arc::new(move |api| {
            let result = install(api, clock.clone());
            Box::pin(async move { result })
        }),
        &cwd,
        Arc::new(create_event_bus()),
        runtime.clone(),
        &"tps".into(),
    )
    .await
    .unwrap();
    let sessions = SessionManager::in_memory(Some(&cwd), None).unwrap();
    let models = ModelRegistry::in_memory(AuthStorage::in_memory(serde_json::Map::new())).unwrap();
    let mut runner = ExtensionRunner::new(
        vec![extension],
        runtime,
        cwd,
        Arc::new(Mutex::new(sessions)),
        Arc::new(models),
        None,
    );
    runner.set_ui_context(Some(ui.clone()), ExtensionMode::Tui);
    runner
}

#[derive(Deserialize)]
struct Sequence {
    events: HashMap<String, ExtensionEvent>,
    steps: Vec<(i64, String)>,
}

async fn emit_session_event(runner: &ExtensionRunner, mut event: ExtensionEvent) {
    if let ExtensionEvent::MessageEnd(message) = event {
        assert!(runner.emit_message_end(message).await.is_none());
    } else {
        runner.emit(&mut event).await;
    }
}

#[tokio::test]
async fn runner_replays_local_ts_sequence() {
    let sequence: Sequence = serde_json::from_str(include_str!("sequence.json")).unwrap();
    let expected: Vec<Notice> = serde_json::from_str(include_str!("notices.json")).unwrap();
    let ui = Arc::new(Ui::default());
    let mut runner = load_runner(&ui).await;
    for (at, key) in sequence.steps {
        ui.now.store(at, Ordering::Relaxed);
        match key.as_str() {
            "reload" => runner = load_runner(&ui).await,
            "headless" => runner.set_ui_context(None, ExtensionMode::Tui),
            "ui" => runner.set_ui_context(Some(ui.clone()), ExtensionMode::Tui),
            _ => emit_session_event(&runner, sequence.events[&key].clone()).await,
        }
    }
    assert_eq!(*ui.notices.lock().unwrap(), expected);
}
