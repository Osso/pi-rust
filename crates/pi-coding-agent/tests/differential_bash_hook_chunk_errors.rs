use pi_js_compat::js_json as json;
use pi_js_compat::js_json::JsString;

use pi_agent_core::agent::{AgentTool, ToolError};
use pi_ai::request::BoxFuture;
use pi_coding_agent::core::tools::bash::{
    BashExecOptions, BashExecResult, BashOperationError, BashOperations, BashTool, BashToolOptions,
};
use pi_js_compat::callback_error::CallbackError;
use std::sync::{Arc, Mutex};
struct Operations(Arc<Mutex<Vec<JsString>>>);
impl BashOperations for Operations {
    fn exec<'a>(
        &'a self,
        _: &'a JsString,
        _: &'a JsString,
        options: BashExecOptions,
    ) -> BoxFuture<'a, Result<BashExecResult, BashOperationError>> {
        Box::pin(async move {
            self.0.lock().unwrap().push("before-data".into());
            (options.on_data)(b"payload").map_err(|error| ToolError::new(error.message))?;
            self.0.lock().unwrap().push("after-data".into());
            Ok(BashExecResult {
                exit_code: Some(0.0),
                detached: None,
            })
        })
    }
}

#[tokio::test]
async fn native_lifecycle_getter_rejects_before_updates_or_execution() {
    use pi_coding_agent::core::tools::bash::{BashBackgroundJobs, BashGetLifecycle};
    let trace = Arc::new(Mutex::new(Vec::<JsString>::new()));
    let sink = trace.clone();
    let failure = JsString::from("lifecycle-") + JsString::from_utf16(vec![0xd800]);
    let callback_error = failure.clone();
    let get_lifecycle: BashGetLifecycle = Arc::new(move || {
        sink.lock().unwrap().push("lifecycle".into());
        Err(CallbackError::new(callback_error.clone()))
    });
    let tool = BashTool::with_options(
        "/repo",
        BashToolOptions {
            operations: Some(Arc::new(Operations(trace.clone()))),
            background_jobs: Some(Arc::new(BashBackgroundJobs {
                get_lifecycle: Some(get_lifecycle),
                lifecycle: None,
            })),
            ..Default::default()
        },
    );
    let updates = trace.clone();
    let result = tool
        .execute(
            "lifecycle".into(),
            json!({"command":"probe"}),
            None,
            Arc::new(move |_| {
                updates.lock().unwrap().push("update".into());
                Ok(())
            }),
            None,
        )
        .await;
    assert_eq!(result.unwrap_err().message, failure);
    assert_eq!(*trace.lock().unwrap(), vec![JsString::from("lifecycle")]);
}
