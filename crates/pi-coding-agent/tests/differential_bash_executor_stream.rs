use pi_ai::request::BoxFuture;
use pi_coding_agent::core::bash_executor::{BashExecutorOptions, execute_bash_with_operations};
use pi_coding_agent::core::tools::bash::{BashExecOptions, BashExecResult, BashOperationError, BashOperations};
use pi_js_compat::abort::AbortController;
use pi_js_compat::js_json as json;
use pi_js_compat::js_json::{JsString, JsValue};
use std::sync::{Arc, Mutex};

struct Operations {
    input: JsValue,
    calls: Mutex<Vec<JsValue>>,
    controller: AbortController,
    streamed_chunks: Arc<Mutex<Vec<JsString>>>,
    before_exit_chunks: Arc<Mutex<Option<Vec<JsString>>>>,
}
impl BashOperations for Operations {
    fn exec<'a>(
        &'a self,
        command: &'a JsString,
        cwd: &'a JsString,
        options: BashExecOptions,
    ) -> BoxFuture<'a, Result<BashExecResult, BashOperationError>> {
        Box::pin(async move {
            self.calls.lock().unwrap().push(json!({"command":command,"cwd":cwd,"hasEnv":options.env.is_some(),"hasTimeout":options.timeout.is_some(),"hasDetach":options.detach.is_some()}));
            for chunk in self.input["chunks"].as_array().unwrap() {
                let bytes: Vec<u8> = chunk
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|value| value.as_u64().unwrap() as u8)
                    .collect();
                (options.on_data)(&bytes).map_err(|error| pi_agent_core::agent::ToolError::new(error.message))?;
            }
            *self.before_exit_chunks.lock().unwrap() = Some(self.streamed_chunks.lock().unwrap().clone());
            if self.input["abort"] == JsValue::Bool(true) {
                self.controller.abort(None);
            }
            if let Some(error) = self.input["error"].as_string() {
                return Err(BashOperationError::new(error.clone()));
            }
            Ok(BashExecResult {
                exit_code: Some(0.0),
                detached: None,
            })
        })
    }
}

#[tokio::test]
async fn abort_from_final_flush_callback_is_reflected_in_result() {
    let controller = AbortController::new();
    let chunks = Arc::new(Mutex::new(Vec::new()));
    let operations = Arc::new(Operations {
        input: json!({"chunks":[[226,130]]}),
        calls: Mutex::new(Vec::new()),
        controller: controller.clone(),
        streamed_chunks: chunks.clone(),
        before_exit_chunks: Arc::new(Mutex::new(None)),
    });
    let abort = controller.clone();
    let captured = chunks.clone();
    let result = execute_bash_with_operations(
        &"command".into(),
        &"/cwd".into(),
        operations,
        &BashExecutorOptions {
            signal: Some(controller.signal()),
            on_chunk: Some(Arc::new(move |text| {
                captured.lock().unwrap().push(text.clone());
                abort.abort(None);
                Ok(())
            })),
        },
    )
    .await
    .unwrap();

    assert_eq!(JsString::join(chunks.lock().unwrap().iter(), ""), "\u{fffd}");
    assert!(result.cancelled);
    assert_eq!(result.exit_code, None);
}
