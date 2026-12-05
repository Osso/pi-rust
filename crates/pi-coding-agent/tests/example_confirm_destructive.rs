#[path = "../examples/extensions/confirm_destructive.rs"]
mod example;
#[path = "support/extensions.rs"]
mod support;

use pi_coding_agent::core::extensions::*;
use pi_js_compat::js_json::JsString;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

#[derive(Default)]
struct RejectDialog(Mutex<Vec<Value>>);

impl ExtensionUiContext for RejectDialog {
    fn notify(&self, message: &JsString, level: Option<NotifyType>) -> Result<(), pi_ai::request::CallbackError> {
        self.0.lock().unwrap().push(json!(["notify", message, level]));
        Ok(())
    }

    fn confirm<'a>(
        &'a self,
        title: &JsString,
        message: &JsString,
        options: Option<&ExtensionUiDialogOptions>,
    ) -> BoxFuture<'a, Result<bool, pi_ai::request::CallbackError>> {
        self.0.lock().unwrap().push(json!([
            "confirm",
            title,
            message,
            options
                .and_then(|o| o.timeout)
                .map(pi_js_compat::number::js_number_value),
            options.is_some_and(|o| o.signal.is_some())
        ]));
        Box::pin(async { Ok(false) })
    }
}

#[tokio::test]
async fn reopened_history_prompts_before_resuming_another_session() {
    let (manager, _session_dir) = support::open_fixture_session(
        "/fixture",
        Some(&json!([
            {"role":"user","content":"Save this request","timestamp":0}
        ])),
    );
    let runtime = support::runtime();
    let extension = support::extension(&runtime, "/fixture", "<confirm-destructive>", |api| {
        example::confirm_destructive_extension(api).unwrap();
    })
    .await;
    let mut runner = ExtensionRunner::new(
        vec![extension],
        runtime,
        "/fixture",
        manager,
        support::model_registry().await,
        None,
    );
    support::bind(&mut runner);
    let ui = Arc::new(RejectDialog::default());
    runner.set_ui_context(Some(ui.clone()), ExtensionMode::Tui);
    let mut event: ExtensionEvent =
        serde_json::from_value(json!({"type":"session_before_switch","reason":"resume"})).unwrap();
    let result = match runner.emit(&mut event).await {
        EmitResult::SessionBeforeSwitch(result) => json!(result),
        other => panic!("unexpected result {other:?}"),
    };
    let mut trace = ui.0.lock().unwrap();
    trace.push(json!(["result", result]));
    assert_eq!(
        json!(*trace),
        json!([
            ["confirm", "Switch session?", "You have messages in the current session. Switch anyway?", null, false],
            ["notify", "Switch cancelled", "info"],
            ["result", {"cancel":true}]
        ])
    );
}
