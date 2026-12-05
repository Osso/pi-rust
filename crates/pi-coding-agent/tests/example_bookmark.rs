#[path = "../examples/extensions/bookmark.rs"]
mod example;
#[path = "support/extensions.rs"]
mod support;

use pi_coding_agent::core::extensions::*;
use pi_js_compat::js_json::JsString;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

#[derive(Default)]
struct CaptureUi(Mutex<Vec<Value>>);

impl ExtensionUiContext for CaptureUi {
    fn notify(&self, message: &JsString, level: Option<NotifyType>) -> Result<(), pi_ai::request::CallbackError> {
        self.0.lock().unwrap().push(json!(["notify", message, level]));
        Ok(())
    }
}

fn assistant(text: &str) -> Value {
    json!({"role":"assistant","content":[{"type":"text","text":text}],"api":"faux","provider":"faux","model":"faux-1",
        "usage":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0,"totalTokens":0,"cost":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0,"total":0}},
        "stopReason":"stop","timestamp":0})
}

#[tokio::test]
async fn reopened_history_bookmarks_the_saved_answer_not_the_leaf() {
    let (manager, _session_dir) = support::open_fixture_session(
        "/fixture",
        Some(&json!([assistant("Saved answer"), {"role":"user","content":"Later request","timestamp":1}])),
    );
    let runtime = support::runtime();
    let extension = support::extension(&runtime, "/fixture", "<bookmark>", |api| {
        example::bookmark_extension(api).unwrap();
    })
    .await;
    let mut runner = ExtensionRunner::new(
        vec![extension],
        runtime,
        "/fixture",
        manager.clone(),
        support::model_registry().await,
        None,
    );
    let ui = Arc::new(CaptureUi::default());
    let mut actions = support::actions();
    let trace = ui.clone();
    actions.set_label = Arc::new(move |id, label| {
        let mut manager = manager.lock().unwrap();
        let index = manager
            .get_entries()
            .iter()
            .position(|entry| entry.id() == Some(id))
            .unwrap();
        manager.append_label_change(id, label).unwrap();
        assert_eq!(manager.get_label(id), label);
        trace.0.lock().unwrap().push(json!(["setLabel", index, label]));
        Ok(())
    });
    runner.bind_core(actions, support::context_actions(), None).unwrap();
    runner.set_ui_context(Some(ui.clone()), ExtensionMode::Tui);
    let command = runner.get_command("bookmark").unwrap();
    (command.handler)("follow-up".into(), runner.create_command_context())
        .await
        .unwrap();
    assert_eq!(
        *ui.0.lock().unwrap(),
        json!([
            ["setLabel", 0, "follow-up"],
            ["notify", "Bookmarked as: follow-up", "info"]
        ])
        .as_array()
        .unwrap()
        .clone()
    );
}
