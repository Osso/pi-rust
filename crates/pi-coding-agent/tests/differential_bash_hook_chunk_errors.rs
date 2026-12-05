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

#[tokio::test]
async fn bash_gap_spawn_hook_failure_preserves_utf16_before_execution() {
    let trace = Arc::new(Mutex::new(Vec::new()));
    let failure = JsString::from("hook-") + JsString::from_utf16(vec![0xd800]);
    let error = failure.clone();
    let tool = BashTool::with_options(
        "/repo",
        BashToolOptions {
            operations: Some(Arc::new(Operations(trace.clone()))),
            spawn_hook: Some(Arc::new(move |_| Err(CallbackError::new(error.clone())))),
            ..Default::default()
        },
    );
    let updates = trace.clone();
    let result = tool
        .execute(
            "hook".into(),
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
    assert!(trace.lock().unwrap().is_empty());
}

#[tokio::test]
async fn bash_gap_synchronous_data_update_failure_rejects_with_exact_utf16() {
    let trace = Arc::new(Mutex::new(Vec::new()));
    let failure = JsString::from("update-") + JsString::from_utf16(vec![0xd800]);
    let error = failure.clone();
    let tool = BashTool::with_options(
        "/repo",
        BashToolOptions {
            operations: Some(Arc::new(Operations(trace.clone()))),
            ..Default::default()
        },
    );
    let updates = trace.clone();
    let result = tool
        .execute(
            "update".into(),
            json!({"command":"probe"}),
            None,
            Arc::new(move |result| {
                if result.content.is_empty() {
                    updates.lock().unwrap().push("initial".into());
                    Ok(())
                } else {
                    updates.lock().unwrap().push("update".into());
                    Err(ToolError::new(error.clone()))
                }
            }),
            None,
        )
        .await;
    assert_eq!(result.unwrap_err().message, failure);
    assert_eq!(
        *trace.lock().unwrap(),
        vec![JsString::from("initial"), "before-data".into(), "update".into()]
    );
}

struct TimerOperations;
impl BashOperations for TimerOperations {
    fn exec<'a>(
        &'a self,
        _: &'a JsString,
        _: &'a JsString,
        options: BashExecOptions,
    ) -> BoxFuture<'a, Result<BashExecResult, BashOperationError>> {
        Box::pin(async move {
            (options.on_data)(b"first").map_err(|error| ToolError::new(error.message))?;
            (options.on_data)(b"second").map_err(|error| ToolError::new(error.message))?;
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            Ok(BashExecResult {
                exit_code: Some(0.0),
                detached: None,
            })
        })
    }
}

#[test]
fn bash_gap_async_stream_and_timer_callback_errors_remain_uncaught() {
    use std::process::Command;
    for (mode, message) in [("local", "stream"), ("timer", "timer")] {
        let output = Command::new(std::env::current_exe().unwrap())
            .args([
                "--ignored",
                "--exact",
                "differential_bash_hook_chunk_errors::async_callback_error_child",
                "--nocapture",
            ])
            .env("PI_BASH_ASYNC_CALLBACK_TEST", mode)
            .output()
            .unwrap();
        assert_eq!(
            output.status.code(),
            Some(19),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let stdout = String::from_utf8(output.stdout).unwrap();
        let line = stdout
            .lines()
            .find_map(|line| line.strip_prefix("BASH_CALLBACK:"))
            .unwrap();
        let record = pi_js_compat::js_json::parse_lossless(line).unwrap();
        let expected = JsString::from(message) + JsString::from_utf16(vec![0xd800]);
        assert_eq!(record, json!({"name":"Error","message":expected}));
    }
}

#[test]
#[ignore = "isolated uncaught callback process"]
fn async_callback_error_child() {
    use pi_coding_agent::utils::uncaught;
    let mode = std::env::var("PI_BASH_ASYNC_CALLBACK_TEST").unwrap();
    uncaught::install_uncaught_handler();
    uncaught::set_process_crash_handler(Some(Arc::new(move |payload| {
        let error = payload.downcast_ref::<CallbackError>().unwrap();
        println!(
            "BASH_CALLBACK:{}",
            pi_js_compat::js_json::stringify_lossless(&json!({"name":error.name,"message":error.message}))
        );
        std::process::exit(19);
    })));
    let local = mode == "local";
    let temp = tempfile::tempdir().unwrap();
    let tool = BashTool::with_options(
        temp.path().to_str().unwrap(),
        BashToolOptions {
            operations: (!local).then(|| Arc::new(TimerOperations) as Arc<dyn BashOperations>),
            ..Default::default()
        },
    );
    let failure = JsString::from(if local { "stream" } else { "timer" }) + JsString::from_utf16(vec![0xd800]);
    let result = tokio::runtime::Runtime::new().unwrap().block_on(tool.execute(
        "async-error".into(),
        json!({"command":"printf payload"}),
        None,
        Arc::new(move |update| {
            let has_output = !update.content.is_empty();
            let timer_output = match update.content.first() {
                Some(pi_ai::types::TextOrImageContent::Text(text)) => text.text == "firstsecond",
                _ => false,
            };
            if (local && has_output) || timer_output {
                Err(ToolError::new(failure.clone()))
            } else {
                Ok(())
            }
        }),
        None,
    ));
    panic!("callback returned instead of reaching uncaught handler: {result:?}");
}
