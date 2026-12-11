use pi_agent_core::agent::AgentTool;
use pi_ai::request::BoxFuture;
use pi_coding_agent::core::tools::bash::{
    BashDetachedResult, BashExecOptions, BashExecResult, BashOperationError, BashOperations, BashSpawnContext,
    BashTool, BashToolOptions,
};
use pi_coding_agent::core::tools::truncate::DEFAULT_MAX_BYTES;
use pi_js_compat::js_json as json;
use pi_js_compat::js_json::{self, JsString, JsValue};
use std::{
    fs,
    sync::{Arc, Mutex},
};
const ENV_NAMES: [&str; 5] = [
    "PI_SESSION_ID",
    "PI_SESSION_FILE",
    "PI_PROVIDER",
    "PI_MODEL",
    "PI_REASONING_LEVEL",
];
struct Operations {
    case: JsValue,
    calls: Mutex<Vec<JsValue>>,
}
impl BashOperations for Operations {
    fn exec<'a>(
        &'a self,
        command: &'a JsString,
        cwd: &'a JsString,
        options: BashExecOptions,
    ) -> BoxFuture<'a, Result<BashExecResult, BashOperationError>> {
        Box::pin(async move {
            let mut call = json!({"command":command,"cwd":cwd,"timeout":options.timeout.map_or_else(||"undefined".to_owned(), pi_js_compat::number::js_number_to_string)});
            if self.case["recordEnv"] == JsValue::Bool(true) {
                call["env"] = JsValue::Object(
                    ENV_NAMES
                        .iter()
                        .filter_map(|name| {
                            options
                                .env
                                .as_ref()
                                .expect("tool passes env")
                                .get(&JsString::from(*name))
                                .and_then(Option::as_ref)
                                .map(|value| ((*name).into(), json!(value)))
                        })
                        .collect(),
                );
            }
            self.calls.lock().unwrap().push(call);
            if let Some(chunks) = self.case["chunks"].as_array() {
                for chunk in chunks {
                    let bytes: Vec<_> = chunk
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|value| value.as_u64().unwrap() as u8)
                        .collect();
                    (options.on_data)(&bytes).map_err(|error| pi_agent_core::agent::ToolError::new(error.message))?;
                }
            }
            if let Some(error) = self.case.get("error").and_then(JsValue::as_string) {
                return Err(BashOperationError::new(error.clone()));
            }
            let detached = self.case.get("detached").map(|value| BashDetachedResult {
                job_id: value["jobId"].as_string().unwrap().clone(),
                message: value["message"].as_string().unwrap().clone(),
                log_path: value.get("logPath").and_then(JsValue::as_string).cloned(),
            });
            Ok(BashExecResult {
                exit_code: match self.case.get("exitNumber").and_then(JsValue::as_string) {
                    Some(number) => Some(pi_js_compat::number::parse_number(&number.to_utf8().unwrap())),
                    None => match self.case.get("exitCode") {
                        None => Some(0.0),
                        Some(JsValue::Null) => None,
                        Some(value) => Some(value.as_f64().unwrap()),
                    },
                },
                detached,
            })
        })
    }
}
/// Rewrites the spawn context with the case's `hook` command, cwd, and env overrides.
fn spawn_hook_from_case(hook: JsValue) -> pi_coding_agent::core::tools::bash::BashSpawnHook {
    Arc::new(move |mut context: BashSpawnContext| {
        if let Some(command) = hook.get("command").and_then(JsValue::as_string) {
            context.command = command.clone();
        }
        if let Some(cwd) = hook.get("cwd").and_then(JsValue::as_string) {
            context.cwd = cwd.clone();
        }
        if let Some(env) = hook.get("env").and_then(JsValue::as_object) {
            for (name, value) in env {
                context
                    .env
                    .insert(name.clone(), Some(value.as_string().unwrap().clone()));
            }
        }
        Ok(context)
    })
}

fn tool_params(case: &JsValue) -> JsValue {
    let mut params = json!({"command":case["command"]});
    if let Some(number) = case.get("number").and_then(JsValue::as_string) {
        params["timeout"] = JsValue::Number(match number.to_utf8().unwrap().as_str() {
            "NaN" => f64::NAN,
            "Infinity" => f64::INFINITY,
            _ => unreachable!(),
        });
    } else if let Some(timeout) = case.get("timeout") {
        params["timeout"] = timeout.clone();
    }
    params
}

async fn execute_case(case: &JsValue) -> JsValue {
    let operations = Arc::new(Operations {
        case: case.clone(),
        calls: Mutex::new(Vec::new()),
    });
    let updates = Arc::new(Mutex::new(Vec::new()));
    let captured = updates.clone();
    let hook = case.get("hook").cloned().map(spawn_hook_from_case);
    let tool = BashTool::with_options(
        "/repo",
        BashToolOptions {
            operations: Some(operations.clone()),
            command_prefix: case.get("prefix").and_then(JsValue::as_string).cloned(),
            spawn_hook: hook,
            ..Default::default()
        },
    );
    let params = tool_params(case);
    let result = match tool
        .execute(
            "bash-core".into(),
            params,
            None,
            Arc::new(move |value| {
                captured.lock().unwrap().push(js_json::to_value(&value).unwrap());
                Ok(())
            }),
            None,
        )
        .await
    {
        Ok(value) => json!({"ok":true,"value":js_json::to_value(&value).unwrap()}),
        Err(error) => json!({"ok":false,"error":error.message}),
    };
    json!({"result":result,"calls":operations.calls.lock().unwrap().clone(),"updates":updates.lock().unwrap().clone()})
}

#[tokio::test]
async fn bash_truncation_notice_reports_an_ended_long_line_size() {
    const LONG_LINE_BYTES: usize = 50_000;
    let mut original = vec![b'x'; LONG_LINE_BYTES];
    original.push(b'\n');
    let case = json!({"command":"ended-long-line","chunks":[original.clone()]});
    let actual = execute_case(&case).await;
    let value = &actual["result"]["value"];
    let content = value["content"].as_array().unwrap();
    let output = content
        .iter()
        .filter_map(|block| block.get("text").and_then(JsValue::as_string))
        .map(|text| text.to_utf8().unwrap())
        .collect::<Vec<_>>()
        .join("\n");
    let path = value["details"]["fullOutputPath"]
        .as_string()
        .expect("spilled output path")
        .to_utf8()
        .unwrap();
    let spilled = fs::read(&path).unwrap();
    fs::remove_file(path).unwrap();

    let expected_tail = "x".repeat(DEFAULT_MAX_BYTES);
    assert_eq!(output.split("\n\n").next(), Some(expected_tail.as_str()));
    assert!(
        output.contains("[Showing last 10.0KB of line 1 (line is 48.8KB). Full output: "),
        "{output}"
    );
    assert_eq!(spilled, original);
    assert_eq!(value["details"]["truncation"]["truncated"], json!(true));
    assert_eq!(value["details"]["truncation"]["truncatedBy"], json!("bytes"));
    assert_eq!(value["details"]["truncation"]["totalLines"], json!(1));
    assert_eq!(value["details"]["truncation"]["totalBytes"], json!(LONG_LINE_BYTES + 1));
    assert_eq!(value["details"]["truncation"]["outputLines"], json!(1));
    assert_eq!(value["details"]["truncation"]["outputBytes"], json!(DEFAULT_MAX_BYTES));
    assert_eq!(value["details"]["truncation"]["lastLinePartial"], json!(true));
}
