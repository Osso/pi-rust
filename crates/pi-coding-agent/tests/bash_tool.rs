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

#[test]
fn executes_simple_commands() {
    let temp = tempfile::tempdir().expect("temp dir");
    let result = execute(
        &BashTool::new(temp.path().to_str().expect("utf-8 test path")),
        json!({"command": "echo 'test output'"}),
    )
    .expect("bash result");
    assert_eq!(text(&result).trim(), "test output");
    assert!(result.details.is_none());
}

#[test]
fn reports_non_zero_exit_codes() {
    let temp = tempfile::tempdir().expect("temp dir");
    let error = execute(
        &BashTool::new(temp.path().to_str().expect("utf-8 test path")),
        json!({"command": "exit 1"}),
    )
    .expect_err("exit 1");
    assert!(error.contains("Command exited with code 1"), "{error:?}");
}

#[test]
fn respects_the_timeout() {
    let temp = tempfile::tempdir().expect("temp dir");
    let error = execute(
        &BashTool::new(temp.path().to_str().expect("utf-8 test path")),
        json!({"command": "sleep 5", "timeout": 1}),
    )
    .expect_err("timeout");
    assert!(error.contains("Command timed out after 1 seconds"), "{error:?}");
    assert!(!error.contains("The shell exited with code"), "{error:?}");
}

#[test]
fn reports_signal_termination_using_the_shell_exit_code_convention() {
    let temp = tempfile::tempdir().expect("temp dir");
    let error = execute(
        &BashTool::new(temp.path().to_str().expect("utf-8 test path")),
        json!({"command": "kill -TERM $$"}),
    )
    .expect_err("signal-terminated shell");
    assert!(error.contains("Command exited with code 143"), "{error:?}");
}

#[test]
fn reports_shell_exit_when_background_writers_outlive_the_timeout() {
    let temp = tempfile::tempdir().expect("temp dir");
    let error = execute(
        &BashTool::new(temp.path().to_str().expect("utf-8 test path")),
        json!({
            "command": "(while true; do echo tick; sleep 0.02; done) & sleep 0.2; echo boom >&2; exit 3",
            "timeout": 1
        }),
    )
    .expect_err("background writer timeout")
    .to_utf8()
    .expect("timeout error text");

    assert!(error.contains("boom"), "{error:?}");
    assert!(
        error.contains("Command timed out after 1 seconds. The shell exited with code 3 after "),
        "{error:?}"
    );
    assert!(
        error.ends_with(" seconds, but background processes it started kept writing output until the timeout."),
        "{error:?}"
    );
    let elapsed_text = error
        .split("The shell exited with code 3 after ")
        .nth(1)
        .and_then(|tail| tail.split(" seconds,").next())
        .expect("shell exit time is present");
    let (seconds, tenths) = elapsed_text.split_once('.').expect("one decimal place");
    assert_eq!(seconds, "0");
    assert_eq!(tenths.len(), 1, "elapsed: {elapsed_text}");
    let elapsed = elapsed_text.parse::<f64>().expect("numeric shell exit time");
    assert!((0.1..=0.5).contains(&elapsed), "elapsed: {elapsed}");
}

#[test]
fn rejects_invalid_timeouts() {
    let temp = tempfile::tempdir().expect("temp dir");
    let tool = BashTool::new(temp.path().to_str().expect("utf-8 test path"));
    let error = execute(&tool, json!({"command": "true", "timeout": 0})).expect_err("zero timeout");
    assert_eq!(error, "Invalid timeout: must be a finite number of seconds");
    let error = execute(&tool, json!({"command": "true", "timeout": 2_147_484})).expect_err("large timeout");
    assert_eq!(error, "Invalid timeout: maximum is 2147483.647 seconds");
}

#[test]
fn reports_missing_working_directories() {
    let missing = "/this/directory/definitely/does/not/exist/12345";
    let error = execute(&BashTool::new(missing), json!({"command": "echo test"})).expect_err("missing cwd");
    assert!(error.contains("Working directory does not exist"), "{error:?}");
}

#[test]
fn reports_shell_spawn_failures_and_custom_shell_errors() {
    let temp = tempfile::tempdir().expect("temp dir");
    let tool = BashTool::with_options(
        temp.path().to_str().expect("utf-8 test path"),
        BashToolOptions {
            shell_path: Some("/nonexistent-shell-path-xyz123".to_owned().into()),
            ..Default::default()
        },
    );
    let error = execute(&tool, json!({"command": "echo test"})).expect_err("bad shell");
    assert!(error.contains("Custom shell path not found"), "{error:?}");
}

#[test]
fn prepends_the_command_prefix() {
    let temp = tempfile::tempdir().expect("temp dir");
    let tool = BashTool::with_options(
        temp.path().to_str().expect("utf-8 test path"),
        BashToolOptions {
            command_prefix: Some("export TEST_VAR=hello".to_owned().into()),
            ..Default::default()
        },
    );
    let result = execute(&tool, json!({"command": "echo $TEST_VAR"})).expect("prefix result");
    assert_eq!(text(&result).trim(), "hello");
}

#[test]
fn local_operations_stream_output_and_inherit_the_environment() {
    let temp = tempfile::tempdir().expect("temp dir");
    let runtime = tokio::runtime::Runtime::new().expect("runtime");
    let chunks = Arc::new(std::sync::Mutex::new(Vec::new()));
    let captured = Arc::clone(&chunks);
    let mut env = std::env::vars()
        .map(|(key, value)| (key.into(), Some(value.into())))
        .collect::<IndexMap<_, _>>();
    env.insert(
        JsString::from("TEST_LOCAL_BASH_OPS"),
        Some(JsString::from("from-local-ops")),
    );
    let result = runtime
        .block_on(create_local_bash_operations(None).exec(
            &JsString::from("echo $TEST_LOCAL_BASH_OPS"),
            &JsString::from(temp.path().to_str().expect("utf-8 test path")),
            BashExecOptions {
                on_data: Arc::new(move |data| {
                    captured.lock().expect("chunks").extend_from_slice(data);
                    Ok(())
                }),
                signal: None,
                timeout: None,
                env: Some(env),
                detach: None,
            },
        ))
        .expect("local ops");
    assert_eq!(result.exit_code, Some(0.0));
    let output = String::from_utf8(chunks.lock().expect("chunks").clone()).expect("utf8");
    assert_eq!(output.trim(), "from-local-ops");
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
fn timeout_and_abort_errors_include_the_full_output_path() {
    for (error, expected) in [
        ("timeout:5", "Command timed out after 5 seconds"),
        ("aborted", "Command aborted"),
    ] {
        let temp = tempfile::tempdir().expect("temp dir");
        let tool = BashTool::with_options(
            temp.path().to_str().expect("utf-8 test path"),
            BashToolOptions {
                operations: Some(Arc::new(ScriptedOperations {
                    lines: 3000,
                    error: Some(error),
                    bytes: None,
                })),
                ..Default::default()
            },
        );
        let error = execute(&tool, json!({"command": "chatty-fail"})).expect_err("scripted failure");
        assert!(error.contains(expected), "{error:?}");
        assert!(error.contains("[Showing lines "), "{error:?}");
        assert!(error.contains("Full output: "), "{error:?}");
        let path_start = error.find("Full output: ").expect("full output marker") + "Full output: ".len();
        let path = error
            .slice(path_start, error.len())
            .split(']')
            .next()
            .expect("full output path");
        let full_output = std::fs::read_to_string(encode_node_utf8(&path)).expect("full output file");
        assert!(full_output.contains("1\n2\n3"));
        assert!(full_output.contains("2998\n2999\n3000"));
    }
}

#[test]
fn shows_an_overlong_line_before_a_retained_trailing_blank_line() {
    let temp = tempfile::tempdir().expect("temp dir");
    let original = format!("{}\n\n", "x".repeat(DEFAULT_MAX_BYTES + 1));
    let tool = BashTool::with_options(
        temp.path().to_str().expect("utf-8 test path"),
        BashToolOptions {
            operations: Some(Arc::new(ScriptedOperations {
                lines: 0,
                error: None,
                bytes: Some(original.as_bytes().to_vec()),
            })),
            ..Default::default()
        },
    );
    let result = execute(&tool, json!({"command": "blank-tail"})).expect("bash result");
    let output = text(&result);
    let details = result.details.as_ref().expect("truncation details");
    let full_output_path = details["fullOutputPath"]
        .as_string()
        .expect("full output path")
        .to_utf8()
        .expect("utf-8 output path");
    let spilled = std::fs::read(&full_output_path).expect("spilled output");
    std::fs::remove_file(&full_output_path).expect("remove spill file");

    let expected = JsString::from(format!(
        "{}\n\n\n[Showing last 10.0KB of line 1. Full output: {full_output_path}]",
        "x".repeat(DEFAULT_MAX_BYTES - 1)
    ));
    assert_eq!(output, expected);
    assert_eq!(spilled.as_slice(), original.as_bytes());
    assert_eq!(details["truncation"]["totalLines"], json!(2));
    assert_eq!(details["truncation"]["outputLines"], json!(2));
    assert_eq!(details["truncation"]["outputBytes"], json!(DEFAULT_MAX_BYTES));
    assert_eq!(details["truncation"]["lastLinePartial"], json!(true));
}

#[test]
fn returns_the_truncated_tail_when_full_output_cannot_be_saved() {
    let temp = tempfile::tempdir().expect("temp dir");
    let missing_directory = temp.path().join("missing");
    let child = Command::new(std::env::current_exe().expect("test executable"))
        .args([
            "--ignored",
            "--exact",
            "bash_tool::spill_open_error_child",
            "--nocapture",
        ])
        .env("TMPDIR", missing_directory)
        .env("PI_BASH_SPILL_FAILURE_CHILD", "1")
        .output()
        .expect("run isolated Bash tool child");
    assert!(
        child.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&child.stdout),
        String::from_utf8_lossy(&child.stderr)
    );

    let stdout = String::from_utf8_lossy(&child.stdout);
    let frame = stdout
        .lines()
        .find(|line| line.contains("\"event\":\"bash-spill-failure\""))
        .expect("Bash spill result frame");
    let result: serde_json::Value = serde_json::from_str(frame).expect("Bash spill result JSON");
    let text = result["text"].as_str().expect("Bash result text");
    assert!(text.contains("last line"), "{text}");
    assert!(
        text.contains("Could not save the full output: ENOENT: no such file or directory, open"),
        "{text}"
    );
    assert!(!text.contains("Full output:"), "{text}");
    assert_eq!(result["hasFullOutputPath"], serde_json::Value::Bool(false));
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

#[test]
fn trailing_newline_does_not_add_a_truncated_line() {
    let temp = tempfile::tempdir().expect("temp dir");
    let tool = BashTool::with_options(
        temp.path().to_str().expect("utf-8 test path"),
        BashToolOptions {
            operations: Some(Arc::new(ScriptedOperations {
                lines: 4000,
                error: None,
                bytes: None,
            })),
            ..Default::default()
        },
    );
    let result = execute(&tool, json!({"command": "many-lines"})).expect("bash result");
    let details = result.details.as_ref().expect("details");
    assert_eq!(details["truncation"]["totalLines"], json!(4000));
    assert_eq!(details["truncation"]["outputLines"], json!(2000));
    let output = text(&result);
    assert!(output.starts_with("2001\n"), "{output:?}");
    assert!(
        output.contains("[Showing lines 2001-4000 of 4000. Full output: "),
        "{output:?}"
    );
}

#[test]
fn decodes_utf8_characters_split_across_chunks() {
    let temp = tempfile::tempdir().expect("temp dir");
    let euro = "€\n".as_bytes().to_vec();
    let tool = BashTool::with_options(
        temp.path().to_str().expect("utf-8 test path"),
        BashToolOptions {
            operations: Some(Arc::new(SplitBytes { bytes: euro })),
            ..Default::default()
        },
    );
    let result = execute(&tool, json!({"command": "split-utf8"})).expect("bash result");
    assert_eq!(text(&result).trim(), "€");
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
fn coalesces_streaming_updates() {
    struct Chatty;
    impl BashOperations for Chatty {
        fn exec<'a>(
            &'a self,
            _command: &'a JsString,
            _cwd: &'a JsString,
            options: BashExecOptions,
        ) -> BoxFuture<'a, Result<BashExecResult, BashOperationError>> {
            Box::pin(async move {
                for index in 0..5000 {
                    (options.on_data)(format!("line {index}\n").as_bytes())
                        .map_err(|error| pi_agent_core::agent::ToolError::new(error.message))?;
                }
                Ok(BashExecResult {
                    exit_code: Some(0.0),
                    detached: None,
                })
            })
        }
    }
    let temp = tempfile::tempdir().expect("temp dir");
    let tool = BashTool::with_options(
        temp.path().to_str().expect("utf-8 test path"),
        BashToolOptions {
            operations: Some(Arc::new(Chatty)),
            ..Default::default()
        },
    );
    let updates = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counter = Arc::clone(&updates);
    let runtime = tokio::runtime::Runtime::new().expect("runtime");
    let result = runtime
        .block_on(tool.execute(
            "call".to_owned(),
            json!(json!({"command": "chatty"})),
            None,
            Arc::new(move |_result| {
                counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Ok(())
            }),
            None,
        ))
        .expect("chatty result");
    assert!(updates.load(std::sync::atomic::Ordering::SeqCst) < 25);
    assert!(text(&result).contains("line 4999"));
}

#[test]
fn abort_signal_reports_command_aborted() {
    let temp = tempfile::tempdir().expect("temp dir");
    let controller_token = pi_js_compat::abort::AbortController::new();
    let token = controller_token.signal();
    controller_token.abort(None);
    let runtime = tokio::runtime::Runtime::new().expect("runtime");
    let error = runtime
        .block_on(BashTool::new(temp.path().to_str().expect("utf-8 test path")).execute(
            "call".to_owned(),
            json!(json!({"command": "echo hi"})),
            Some(token),
            Arc::new(|_result| Ok(())),
            None,
        ))
        .expect_err("aborted");
    assert_eq!(error.message, "Command aborted");
}

#[test]
fn detached_output_keeps_the_truncation_footer() {
    struct Detaching;
    impl BashOperations for Detaching {
        fn exec<'a>(
            &'a self,
            _command: &'a JsString,
            _cwd: &'a JsString,
            options: BashExecOptions,
        ) -> BoxFuture<'a, Result<BashExecResult, BashOperationError>> {
            Box::pin(async move {
                let output = (1..=2500).map(|line| format!("line {line}\n")).collect::<String>();
                (options.on_data)(output.as_bytes())
                    .map_err(|error| pi_agent_core::agent::ToolError::new(error.message))?;
                Ok(BashExecResult {
                    exit_code: None,
                    detached: Some(BashDetachedResult {
                        job_id: "background".to_owned().into(),
                        message: "Background job started".to_owned().into(),
                        log_path: None,
                    }),
                })
            })
        }
    }
    let temp = tempfile::tempdir().expect("temp dir");
    let tool = BashTool::with_options(
        temp.path().to_str().expect("utf-8 test path"),
        BashToolOptions {
            operations: Some(Arc::new(Detaching)),
            ..Default::default()
        },
    );
    let result = execute(&tool, json!({"command": "detach"})).expect("detached result");
    let output = text(&result);
    assert!(
        output.contains("[Showing lines 1477-2500 of 2500 (10.0KB limit). Full output: "),
        "{output:?}"
    );
    assert!(
        output.contains("Command moved to background as job background. Background job started"),
        "{output:?}"
    );
    assert_eq!(result.details.expect("details")["backgroundJobId"], json!("background"));
}

#[test]
fn local_operations_remove_artifacts_when_not_detached() {
    let temp = tempfile::tempdir().expect("temp dir");
    let directory = temp.path().join("job");
    std::fs::create_dir_all(&directory).expect("artifact directory");
    let artifacts = DetachedJobArtifacts {
        directory: directory.to_str().expect("utf-8 test path").to_owned().into(),
        output_path: directory
            .join("output.log")
            .to_str()
            .expect("utf-8 test path")
            .to_owned()
            .into(),
    };
    let runtime = tokio::runtime::Runtime::new().expect("runtime");
    let result = runtime
        .block_on(create_local_bash_operations(None).exec(
            &JsString::from("true"),
            &JsString::from(temp.path().to_str().expect("utf-8 test path")),
            BashExecOptions {
                on_data: Arc::new(|_| Ok(())),
                signal: None,
                timeout: None,
                env: Some(IndexMap::new()),
                detach: Some(BashDetachOptions {
                    artifacts: Some(artifacts),
                    job_id: None,
                    signal: AbortSignal::default(),
                    adopt: None,
                }),
            },
        ))
        .expect("local command");
    assert_eq!(result.exit_code, Some(0.0));
    assert!(result.detached.is_none());
    assert!(!directory.exists(), "artifacts directory must be removed");
}

#[test]
fn local_operations_detach_uses_the_default_result() {
    let temp = tempfile::tempdir().expect("temp dir");
    let directory = temp.path().join("job");
    std::fs::create_dir_all(&directory).expect("artifact directory");
    let artifacts = DetachedJobArtifacts {
        directory: directory.to_str().expect("utf-8 test path").to_owned().into(),
        output_path: directory
            .join("output.log")
            .to_str()
            .expect("utf-8 test path")
            .to_owned()
            .into(),
    };
    let controller_detach_signal = pi_js_compat::abort::AbortController::new();
    let detach_signal = controller_detach_signal.signal();
    controller_detach_signal.abort(None);
    let runtime = tokio::runtime::Runtime::new().expect("runtime");
    let result = runtime
        .block_on(create_local_bash_operations(None).exec(
            &JsString::from("sleep 0.2"),
            &JsString::from(temp.path().to_str().expect("utf-8 test path")),
            BashExecOptions {
                on_data: Arc::new(|_| Ok(())),
                signal: None,
                timeout: None,
                env: Some(IndexMap::new()),
                detach: Some(BashDetachOptions {
                    artifacts: Some(artifacts),
                    job_id: None,
                    signal: detach_signal,
                    adopt: None,
                }),
            },
        ))
        .expect("local command");
    let detached = result.detached.expect("detached result");
    assert_eq!(detached.job_id, "background");
    assert_eq!(detached.message, "Background job started");
    assert_eq!(detached.log_path, None);
}

#[test]
fn detach_keeps_the_timeout_active() {
    let temp = tempfile::tempdir().expect("temp dir");
    let directory = temp.path().join("job");
    std::fs::create_dir_all(&directory).expect("artifact directory");
    let artifacts = DetachedJobArtifacts {
        directory: directory.to_str().expect("utf-8 test path").to_owned().into(),
        output_path: directory
            .join("output.log")
            .to_str()
            .expect("utf-8 test path")
            .to_owned()
            .into(),
    };
    let marker = temp.path().join("alive.txt");
    let controller_detach_signal = pi_js_compat::abort::AbortController::new();
    let detach_signal = controller_detach_signal.signal();
    controller_detach_signal.abort(None);
    let runtime = tokio::runtime::Runtime::new().expect("runtime");
    let result = runtime
        .block_on(create_local_bash_operations(None).exec(
            &pi_js_compat::js_format!("sleep 0.5; echo alive > {}", marker.to_str().expect("utf-8 test path")),
            &JsString::from(temp.path().to_str().expect("utf-8 test path")),
            BashExecOptions {
                on_data: Arc::new(|_| Ok(())),
                signal: None,
                timeout: Some(0.2),
                env: Some(IndexMap::new()),
                detach: Some(BashDetachOptions {
                    artifacts: Some(artifacts),
                    job_id: None,
                    signal: detach_signal,
                    adopt: None,
                }),
            },
        ))
        .expect("local command");
    assert!(result.detached.is_some());
    runtime.block_on(async {
        tokio::time::sleep(std::time::Duration::from_millis(800)).await;
    });
    assert!(!marker.exists(), "detached command must be killed at its timeout");
}

#[test]
fn finishes_without_an_extra_update() {
    struct OneChunk;
    impl BashOperations for OneChunk {
        fn exec<'a>(
            &'a self,
            _command: &'a JsString,
            _cwd: &'a JsString,
            options: BashExecOptions,
        ) -> BoxFuture<'a, Result<BashExecResult, BashOperationError>> {
            Box::pin(async move {
                (options.on_data)(b"line\n").map_err(|error| pi_agent_core::agent::ToolError::new(error.message))?;
                Ok(BashExecResult {
                    exit_code: Some(0.0),
                    detached: None,
                })
            })
        }
    }
    let temp = tempfile::tempdir().expect("temp dir");
    let tool = BashTool::with_options(
        temp.path().to_str().expect("utf-8 test path"),
        BashToolOptions {
            operations: Some(Arc::new(OneChunk)),
            ..Default::default()
        },
    );
    let updates = Arc::new(Mutex::new(Vec::new()));
    let captured = Arc::clone(&updates);
    let runtime = tokio::runtime::Runtime::new().expect("runtime");
    runtime
        .block_on(tool.execute(
            "call".to_owned(),
            json!(json!({"command": "one-chunk"})),
            None,
            Arc::new(move |result| {
                captured.lock().expect("updates lock").push(result);
                Ok(())
            }),
            None,
        ))
        .expect("bash result");
    let updates = updates.lock().expect("updates lock");
    assert_eq!(updates.len(), 2);
    assert!(updates[0].content.is_empty());
    assert!(updates[0].details.is_none());
    assert!(text(&updates[1]).contains("line"));
}

#[test]
fn does_not_emit_updates_after_completion() {
    struct TwoChunks;
    impl BashOperations for TwoChunks {
        fn exec<'a>(
            &'a self,
            _command: &'a JsString,
            _cwd: &'a JsString,
            options: BashExecOptions,
        ) -> BoxFuture<'a, Result<BashExecResult, BashOperationError>> {
            Box::pin(async move {
                (options.on_data)(b"a\n").map_err(|error| pi_agent_core::agent::ToolError::new(error.message))?;
                (options.on_data)(b"b\n").map_err(|error| pi_agent_core::agent::ToolError::new(error.message))?;
                Ok(BashExecResult {
                    exit_code: Some(0.0),
                    detached: None,
                })
            })
        }
    }
    let temp = tempfile::tempdir().expect("temp dir");
    let tool = BashTool::with_options(
        temp.path().to_str().expect("utf-8 test path"),
        BashToolOptions {
            operations: Some(Arc::new(TwoChunks)),
            ..Default::default()
        },
    );
    let updates = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counter = Arc::clone(&updates);
    let runtime = tokio::runtime::Runtime::new().expect("runtime");
    runtime
        .block_on(tool.execute(
            "call".to_owned(),
            json!(json!({"command": "two-chunks"})),
            None,
            Arc::new(move |_result| {
                counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Ok(())
            }),
            None,
        ))
        .expect("bash result");
    let completed = updates.load(std::sync::atomic::Ordering::SeqCst);
    runtime.block_on(async {
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    });
    assert_eq!(updates.load(std::sync::atomic::Ordering::SeqCst), completed);
}

#[test]
fn bash_gap_local_streams_keep_independent_utf8_suffixes() {
    let temp = tempfile::tempdir().unwrap();
    let tool = BashTool::new(temp.path().to_str().unwrap());
    let result = execute(&tool, json!({
        "command": "printf '\\342'; sleep .15; printf 'middle' >&2; sleep .15; printf '\\202\\254'; sleep .15; printf '\\342' >&2"
    })).unwrap();
    assert_eq!(text(&result), "middle€�");
}

#[test]
fn bash_gap_local_spawn_omits_undefined_environment_properties() {
    let output = Command::new(std::env::current_exe().unwrap())
        .args([
            "--ignored",
            "--exact",
            "bash_tool::local_spawn_environment_child",
            "--nocapture",
        ])
        .env("BASH_REMOVE", "inherited")
        .env_remove("BASH_KEEP")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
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

#[tokio::test]
async fn bash_gap_detach_flushes_each_pending_utf8_suffix_before_disabling_callbacks() {
    use pi_coding_agent::core::tools::bash::{BashAdopt, DetachedBashProcess};
    let temp = tempfile::tempdir().unwrap();
    let detach = pi_js_compat::abort::AbortController::new();
    let abort = detach.clone();
    let bytes = Arc::new(Mutex::new(Vec::new()));
    let sink = bytes.clone();
    let adopted_exit = Arc::new(Mutex::new(None));
    let exit = adopted_exit.clone();
    let adopt: BashAdopt = Arc::new(move |process: DetachedBashProcess| {
        *exit.lock().unwrap() = Some(process.exit);
        Box::pin(async {
            Ok(BashDetachedResult {
                job_id: "test".into(),
                message: "adopted".into(),
                log_path: None,
            })
        })
    });
    let result = create_local_bash_operations(None)
        .exec(
            &"printf '\\342'; sleep .15; printf 'ready\\360' >&2; sleep .5; printf late".into(),
            &temp.path().to_str().unwrap().into(),
            BashExecOptions {
                on_data: Arc::new(move |chunk| {
                    sink.lock().unwrap().extend_from_slice(chunk);
                    if chunk == b"ready" {
                        abort.abort(None);
                    }
                    Ok(())
                }),
                signal: None,
                timeout: Some(3.0),
                env: None,
                detach: Some(BashDetachOptions {
                    artifacts: None,
                    job_id: None,
                    signal: detach.signal(),
                    adopt: Some(adopt),
                }),
            },
        )
        .await
        .unwrap();
    assert_eq!(result.detached.unwrap().job_id, "test");
    let exit = adopted_exit.lock().unwrap().take().unwrap();
    exit.wait().await.unwrap();
    assert_eq!(*bytes.lock().unwrap(), b"ready\xe2\xf0");
}
