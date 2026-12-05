//! Differential coverage for the `ask-secret` and `browser-cli` bundled extensions.

use crate::shared_bundled_extensions as support;
use pi_js_compat::js_json::JsString;

use std::sync::Arc;

use pi_coding_agent::bundled_extensions::browser_cli::{
    BrowserCliCommandResult, BrowserCliCommandRunner, BrowserCliExtensionOptions, create_browser_cli_tool_definition,
};
use pi_js_compat::js_json as json;
use support::{Harness, RecordingUi};

#[tokio::test]
async fn browser_cli_rejects_an_aborted_command() {
    let controller_token = pi_js_compat::abort::AbortController::new();
    let token = controller_token.signal();
    let runner: BrowserCliCommandRunner = Arc::new(|_executable, _args, _session, signal| {
        Box::pin(async move {
            if let Some(signal) = signal {
                signal.wait().await;
            }
            Ok(BrowserCliCommandResult {
                stdout: "late".into(),
                stderr: JsString::default(),
                exit_code: Some(0),
            })
        })
    });
    let tool = create_browser_cli_tool_definition(BrowserCliExtensionOptions {
        run_command: Some(runner),
    });
    let harness = Harness::load("/tmp", Arc::new(RecordingUi::default()), |api| {
        api.register_tool(create_browser_cli_tool_definition(BrowserCliExtensionOptions::default()))
    })
    .await;
    let execution = tokio::spawn({
        let token = token.clone();
        async move {
            (tool.execute)(
                "call-3".to_owned(),
                json!({"commands": [["wait", "1000"], ["get", "title"]]}),
                Some(token),
                None,
                Some(harness.context()),
            )
            .await
        }
    });
    tokio::task::yield_now().await;
    controller_token.abort(None);
    let error = execution.await.unwrap().unwrap_err();
    assert_eq!(error.message, "browser-cli command aborted");
}
