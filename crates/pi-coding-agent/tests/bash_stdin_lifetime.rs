use pi_coding_agent::core::tools::bash::{BashExecOptions, BashOperations, create_local_bash_operations};
use pi_js_compat::abort::AbortController;
use pi_js_compat::js_json as json;
use pi_js_compat::js_json::{self, JsString};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[test]
#[ignore = "isolated real shell stdin process"]
fn stdin_write_child() {
    let mode = std::env::var("PI_STDIN_MODE").unwrap();
    let shell = JsString::from(if mode == "path" {
        "back\\slash"
    } else {
        "C:\\Windows\\System32\\bash.exe"
    });
    let command = if mode == "path" {
        "probe".into()
    } else {
        "x".repeat(200_000)
    };
    let cwd = pi_js_compat::process_cwd::cwd().unwrap();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let controller = AbortController::new();
    let abort = mode == "abort";
    let data = Arc::new(Mutex::new(Vec::new()));
    let capture = data.clone();
    let result = runtime.block_on(async {
        if abort {
            let controller = controller.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(50)).await;
                controller.abort(None);
            });
        }
        create_local_bash_operations(Some(&shell))
            .exec(
                &command.into(),
                &cwd,
                BashExecOptions {
                    on_data: Arc::new(move |bytes| {
                        capture.lock().unwrap().extend_from_slice(bytes);
                        Ok(())
                    }),
                    signal: Some(controller.signal()),
                    timeout: if mode == "timeout" { Some(0.05) } else { None },
                    env: Some(
                        [(
                            JsString::from("PATH"),
                            Some(JsString::from(std::env::var("PI_STDIN_PATH").unwrap())),
                        )]
                        .into(),
                    ),
                    detach: None,
                },
            )
            .await
    });
    let result = match result {
        Ok(value) => json!({"ok":true,"value":{"exitCode":value.exit_code}}),
        Err(error) => json!({"ok":false,"error":error.message}),
    };
    println!(
        "STDIN_RESULT:{}",
        js_json::stringify_lossless(
            &json!({"result":result,"data":data.lock().unwrap().clone(),"artifactExists":false})
        )
    );
}

// Shared support is compiled once per integration target.
#[path = "support/executable_script.rs"]
pub mod shared_executable_script;
