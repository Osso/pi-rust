use super::*;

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
    for timeout in [json!(0), json!(-1.5)] {
        let error = execute(&tool, json!({"command": "true", "timeout": timeout})).expect_err("non-positive timeout");
        assert_eq!(error, "Invalid timeout: must be a positive number of seconds");
    }
    let description = tool.parameters()["properties"]["timeout"]["description"].as_str();
    assert!(
        description.is_some_and(|text| text.contains("must be positive")),
        "{description:?}"
    );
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
