use indexmap::IndexMap;
use std::sync::{Arc, Mutex};

use pi_agent_core::agent::{AgentTool, AgentToolResult};
use pi_ai::request::BoxFuture;
use pi_ai::types::TextOrImageContent;
use pi_coding_agent::core::tools::bash::{
    BashDetachOptions, BashDetachedResult, BashExecOptions, BashExecResult, BashOperationError, BashOperations,
    BashTool, BashToolOptions, DetachedJobArtifacts, create_local_bash_operations,
};
use pi_coding_agent::core::tools::truncate::DEFAULT_MAX_BYTES;
use pi_js_compat::abort::AbortSignal;
use pi_js_compat::js_json as json;
use pi_js_compat::js_json::{JsString, JsValue, encode_node_utf8};
use std::process::Command;

fn execute(tool: &BashTool, params: JsValue) -> Result<AgentToolResult, JsString> {
    let runtime = tokio::runtime::Runtime::new().expect("runtime");
    runtime
        .block_on(tool.execute("call".to_owned(), json!(params), None, Arc::new(|_result| Ok(())), None))
        .map_err(|error| error.message)
}

fn text(result: &AgentToolResult) -> JsString {
    JsString::join(
        result.content.iter().filter_map(|entry| match entry {
            TextOrImageContent::Text(text) => Some(text.text.clone()),
            TextOrImageContent::Image(_) => None,
        }),
        "\n",
    )
}

struct ScriptedOperations {
    lines: usize,
    error: Option<&'static str>,
    bytes: Option<Vec<u8>>,
}

impl BashOperations for ScriptedOperations {
    fn exec<'a>(
        &'a self,
        _command: &'a JsString,
        _cwd: &'a JsString,
        options: BashExecOptions,
    ) -> BoxFuture<'a, Result<BashExecResult, BashOperationError>> {
        Box::pin(async move {
            if let Some(bytes) = &self.bytes {
                (options.on_data)(bytes).map_err(|error| pi_agent_core::agent::ToolError::new(error.message))?;
            }
            for index in 1..=self.lines {
                (options.on_data)(format!("{index}\n").as_bytes())
                    .map_err(|error| pi_agent_core::agent::ToolError::new(error.message))?;
            }
            match self.error {
                Some(error) => Err(BashOperationError::new(error)),
                None => Ok(BashExecResult {
                    exit_code: Some(0.0),
                    detached: None,
                }),
            }
        })
    }
}

#[test]
#[ignore = "isolated Bash output spill open failure"]
fn spill_open_error_child() {
    if std::env::var_os("PI_BASH_SPILL_FAILURE_CHILD").is_none() {
        return;
    }

    const EARLIER_LINE_COUNT: usize = 3000;
    let output = (0..EARLIER_LINE_COUNT)
        .map(|line| format!("line {line}\n"))
        .collect::<String>()
        + "last line\n";
    let tool = BashTool::with_options(
        "/repo",
        BashToolOptions {
            operations: Some(Arc::new(ScriptedOperations {
                lines: 0,
                error: None,
                bytes: Some(output.into_bytes()),
            })),
            ..Default::default()
        },
    );
    let result = execute(&tool, json!({"command": "spill-failure"})).expect("Bash result");
    let rendered = text(&result).to_utf8().expect("Bash output is valid UTF-8");
    let has_full_output_path = result
        .details
        .as_ref()
        .is_some_and(|details| details.get("fullOutputPath").is_some());
    println!(
        "{}",
        serde_json::json!({
            "event": "bash-spill-failure",
            "text": rendered,
            "hasFullOutputPath": has_full_output_path,
        })
    );
}

struct SplitBytes {
    bytes: Vec<u8>,
}

impl BashOperations for SplitBytes {
    fn exec<'a>(
        &'a self,
        _command: &'a JsString,
        _cwd: &'a JsString,
        options: BashExecOptions,
    ) -> BoxFuture<'a, Result<BashExecResult, BashOperationError>> {
        Box::pin(async move {
            (options.on_data)(&self.bytes[..1]).map_err(|error| pi_agent_core::agent::ToolError::new(error.message))?;
            (options.on_data)(&self.bytes[1..]).map_err(|error| pi_agent_core::agent::ToolError::new(error.message))?;
            Ok(BashExecResult {
                exit_code: Some(0.0),
                detached: None,
            })
        })
    }
}

#[test]
#[ignore = "isolated process environment fixture"]
fn local_spawn_environment_child() {
    let temp = tempfile::tempdir().unwrap();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let cases = [
        (None, "inherited:absent"),
        (Some(IndexMap::new()), "absent:absent"),
        (
            Some(IndexMap::from([
                ("BASH_REMOVE".into(), None),
                ("BASH_KEEP".into(), Some("kept".into())),
            ])),
            "absent:kept",
        ),
        (
            Some(IndexMap::from([("BASH_REMOVE".into(), Some("".into()))])),
            ":absent",
        ),
    ];
    for (env, expected) in cases {
        let bytes = Arc::new(Mutex::new(Vec::new()));
        let sink = bytes.clone();
        let result = runtime
            .block_on(create_local_bash_operations(None).exec(
                &"printf '%s:%s' \"${BASH_REMOVE-absent}\" \"${BASH_KEEP-absent}\"".into(),
                &temp.path().to_str().unwrap().into(),
                BashExecOptions {
                    on_data: Arc::new(move |data| {
                        sink.lock().unwrap().extend_from_slice(data);
                        Ok(())
                    }),
                    signal: None,
                    timeout: None,
                    env,
                    detach: None,
                },
            ))
            .unwrap();
        assert_eq!(result.exit_code, Some(0.0));
        assert_eq!(*bytes.lock().unwrap(), expected.as_bytes());
    }
}

#[path = "bash_tool/part_1.rs"]
mod part_1;

#[path = "bash_tool/part_2.rs"]
mod part_2;
