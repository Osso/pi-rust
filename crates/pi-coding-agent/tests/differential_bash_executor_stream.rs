use crate::shared_oracle as oracle;
use pi_ai::request::BoxFuture;
use pi_coding_agent::core::bash_executor::{BashExecutorOptions, execute_bash_with_operations};
use pi_coding_agent::core::tools::bash::{BashExecOptions, BashExecResult, BashOperationError, BashOperations};
use pi_js_compat::abort::AbortController;
use pi_js_compat::js_json as json;
use pi_js_compat::js_json::{self, JsString, JsValue};
use std::sync::{Arc, Mutex};

fn normalize_temp_paths(value: &JsValue) -> JsValue {
    match value {
        JsValue::String(text) => {
            static REGEX: std::sync::OnceLock<pi_js_compat::js_regex::JsRegex> = std::sync::OnceLock::new();
            let regex =
                REGEX.get_or_init(|| pi_js_compat::js_regex::JsRegex::new(r"pi-bash-[0-9a-f]{16}\.log").unwrap());
            JsValue::String(regex.replace_all(text, "<LOG>"))
        }
        JsValue::Array(items) => JsValue::Array(items.iter().map(normalize_temp_paths).collect()),
        JsValue::Object(items) => JsValue::Object(
            items
                .iter()
                .map(|(key, value)| (key.clone(), normalize_temp_paths(value)))
                .collect(),
        ),
        value => value.clone(),
    }
}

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

// Frozen bash-executor.ts:77-149: stream TextDecoder, sanitize/callback, and
// custom exec options absence remain observable independently of the tool.
#[tokio::test]
async fn executor_stream_decoding_and_optional_environment_match_frozen() {
    let cases = vec![
        json!({"chunks":[]}),
        json!({"chunks":[[239,187,191,65]]}),
        json!({"chunks":[[],[239],[187],[191],[65],[239,187,191,66]]}),
        json!({"chunks":[[240,159],[152,128],[13,10]]}),
        json!({"chunks":[[226],[65],[255]]}),
        json!({"chunks":[[226,130]]}),
        json!({"chunks":[b"\x1b[31mred\x1b[0m\r\n\0".to_vec()]}),
        json!({"chunks":[b"\x1b[31mERROR: file.py:1\x1b[0".to_vec(),b"m\n".to_vec()]}),
        json!({"chunks":[b"before\x1b".to_vec(),b"[32mafter\n".to_vec()]}),
        json!({"chunks":[b"a\x1b]0;window ".to_vec(),b"title\x1b".to_vec(),b"\\b\n".to_vec()]}),
        json!({"chunks":[b"\x1b[31m".to_vec(),b"visible".to_vec()]}),
        // Bash preserves DEL and non-ANSI C1 characters (unlike the tool renderer).
        // Both the ESC CSI and the UTF-8 encoded C1 CSI span data callbacks.
        json!({"chunks":[
            "a\x7f\u{85}\r\u{fff9}\x1b[3".as_bytes().to_vec(),
            b"1mb".to_vec(),
            vec![0xc2u8],
            vec![0x9bu8,b'3',b'2'],
            b"mc\r\n".to_vec()
        ]}),
        // Flush the incomplete ANSI suffix together with the decoder's replacement character.
        json!({"chunks":[b"tail\x1b[".to_vec(),vec![226u8,130]]}),
        json!({"chunks":["tail\u{9b}".as_bytes().to_vec(),vec![226u8,130]]}),
        json!({"chunks":[format!("\x1b]{}", "x".repeat(300)).into_bytes()],"captureBeforeExit":true}),
        json!({"chunks":["xx\n".repeat(40_000).into_bytes(),b"done\n".to_vec()]}),
        json!({"chunks":[b"before".to_vec()],"error":"failure"}),
        json!({"chunks":[b"before".to_vec()],"abort":true,"error":"failure"}),
        json!({"chunks":[b"before".to_vec()],"abort":true}),
    ];
    let mut source = oracle::TsOracle::spawn(
        "bash-executor-stream-oracle.ts",
        "packages/coding-agent/src/core/tools/bash.ts",
    );
    let expected = source.request(&json!({"id":28052,"cases":cases}));
    assert_eq!(expected["ok"], JsValue::Bool(true), "{expected:?}");
    let mut failures = Vec::new();
    for (index, input) in cases.into_iter().enumerate() {
        let capture_before_exit = input["captureBeforeExit"] == JsValue::Bool(true);
        let controller = AbortController::new();
        let chunks = Arc::new(Mutex::new(Vec::new()));
        let before_exit_chunks = Arc::new(Mutex::new(None));
        let operations = Arc::new(Operations {
            input,
            calls: Mutex::new(Vec::new()),
            controller: controller.clone(),
            streamed_chunks: chunks.clone(),
            before_exit_chunks: before_exit_chunks.clone(),
        });
        let captured = chunks.clone();
        let options = BashExecutorOptions {
            signal: Some(controller.signal()),
            on_chunk: Some(Arc::new(move |text| {
                captured.lock().unwrap().push(text.clone());
                Ok(())
            })),
        };
        let result =
            match execute_bash_with_operations(&"command".into(), &"/cwd".into(), operations.clone(), &options).await {
                Ok(value) => json!({"ok":true,"value":js_json::to_value(&value).unwrap()}),
                Err(error) => json!({"ok":false,"error":error.message}),
            };
        if capture_before_exit {
            let streamed = before_exit_chunks.lock().unwrap().clone().unwrap();
            assert_eq!(
                JsString::join(&streamed, ""),
                JsString::from("]") + JsString::from("x".repeat(300))
            );
        }
        let actual = normalize_temp_paths(
            &json!({"result":result,"chunks":chunks.lock().unwrap().clone(),"calls":operations.calls.lock().unwrap().clone()}),
        );
        let expected_value = normalize_temp_paths(&expected["output"][index]);
        if actual != expected_value {
            let summarize = |value: &JsValue| {
                let output = value["result"]["value"]["output"].as_string().map(
                    |text| json!({"length":text.len(),"tail":text.slice(text.len().saturating_sub(80),text.len())}),
                );
                let chunks: Vec<_> = value["chunks"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|text| {
                        let text = text.as_string().unwrap();
                        json!({"length":text.len(),"tail":text.slice(text.len().saturating_sub(80),text.len())})
                    })
                    .collect();
                json!({"ok":value["result"]["ok"],"output":output,"chunks":chunks})
            };
            failures.push(json!({"case":index,"actual":summarize(&actual),"expected":summarize(&expected_value)}));
        }
    }
    assert!(failures.is_empty(), "{}", js_json::stringify_lossless(&json!(failures)));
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
