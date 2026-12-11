//! Node execution env commands, shells, and abort.

use super::*;

#[tokio::test]
async fn executes_commands_in_cwd_with_environment_overrides() {
    let root = temp_dir();
    let env = env_at(root.path());
    let result = env
        .exec(
            &JsString::from("printf '%s:%s' \"$PWD\" \"$NODE_ENV_TEST\""),
            ShellExecOptions {
                env: Some([("NODE_ENV_TEST".into(), "ok".into())].into()),
                ..ShellExecOptions::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(
        result,
        pi_agent_core::harness::types::ShellExecResult {
            stdout: format!("{}:ok", std::fs::canonicalize(root.path()).unwrap().display()),
            stderr: String::new(),
            exit_code: 0,
        }
    );
}

#[tokio::test]
async fn applies_shell_environment_overrides() {
    let root = temp_dir();
    let mut shell_env = indexmap::IndexMap::new();
    shell_env.insert("PI_SESSION_FILE".into(), Some("/stale/parent.jsonl".into()));
    shell_env.insert("PI_CODING_AGENT".into(), Some("true".into()));
    let env = NodeExecutionEnv::new(NodeExecutionEnvOptions {
        cwd: JsString::from(root.path().to_str().expect("utf-8 test path")),
        shell_path: None,
        shell_env,
    });

    let missing = env
        .exec(
            &JsString::from("printf '%s:%s|%s' \"${PI_SESSION_FILE+x}\" \"${PI_SESSION_FILE-}\" \"$PI_CODING_AGENT\""),
            ShellExecOptions::default(),
        )
        .await
        .unwrap();
    assert_eq!(missing.stdout, "x:/stale/parent.jsonl|true");

    let empty = env
        .exec(
            &JsString::from("printf '%s:%s|%s' \"${PI_SESSION_FILE+x}\" \"${PI_SESSION_FILE-}\" \"$PI_CODING_AGENT\""),
            ShellExecOptions {
                env: Some([("PI_SESSION_FILE".into(), JsString::default())].into()),
                ..ShellExecOptions::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(empty.stdout, "x:|true");
}

#[tokio::test]
async fn streams_stdout_and_stderr_chunks() {
    let root = temp_dir();
    let env = env_at(root.path());
    let stdout = Arc::new(std::sync::Mutex::new(String::new()));
    let stderr = Arc::new(std::sync::Mutex::new(String::new()));
    let out_sink = Arc::clone(&stdout);
    let err_sink = Arc::clone(&stderr);
    let result = env
        .exec(
            &JsString::from("printf out; printf err >&2"),
            ShellExecOptions {
                on_stdout: Some(Arc::new(move |chunk: &str| {
                    out_sink.lock().unwrap().push_str(chunk);
                    Ok(())
                })),
                on_stderr: Some(Arc::new(move |chunk: &str| {
                    err_sink.lock().unwrap().push_str(chunk);
                    Ok(())
                })),
                ..ShellExecOptions::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(result.stdout, "out");
    assert_eq!(result.stderr, "err");
    assert_eq!(*stdout.lock().unwrap(), "out");
    assert_eq!(*stderr.lock().unwrap(), "err");
}

#[tokio::test]
async fn returns_non_zero_exit_codes_and_timeout_errors() {
    let sleep_command = JsString::from("sleep 5");
    let root = temp_dir();
    let env = env_at(root.path());
    let result = env
        .exec(&JsString::from("exit 7"), ShellExecOptions::default())
        .await
        .unwrap();
    assert_eq!(result.exit_code, 7);

    let error = env
        .exec(
            &sleep_command,
            ShellExecOptions {
                timeout: Some(0.01),
                ..ShellExecOptions::default()
            },
        )
        .await
        .map_err(operation::returned_error)
        .unwrap_err();
    assert_eq!(error.code, ExecutionErrorCode::Timeout);
    assert_eq!(error.message, "timeout:0.01");

    let invalid = env
        .exec(
            &JsString::from("printf ok"),
            ShellExecOptions {
                timeout: Some(0.0),
                ..ShellExecOptions::default()
            },
        )
        .await
        .map_err(operation::returned_error)
        .unwrap_err();
    assert_eq!(invalid.code, ExecutionErrorCode::Timeout);
    assert_eq!(invalid.message, "Invalid timeout: must be a positive number of seconds");
}

#[tokio::test]
async fn returns_callback_errors_from_stream_handlers() {
    let root = temp_dir();
    let env = env_at(root.path());
    let error = env
        .exec(
            &JsString::from("printf out"),
            ShellExecOptions {
                on_stdout: Some(Arc::new(|_: &str| Err(JsString::from("callback failed")))),
                ..ShellExecOptions::default()
            },
        )
        .await
        .map_err(operation::returned_error)
        .unwrap_err();
    assert_eq!(error.code, ExecutionErrorCode::CallbackError);
    assert_eq!(error.message, "callback failed");
}

#[tokio::test]
async fn returns_shell_unavailable_and_spawn_errors() {
    let root = temp_dir();
    let missing_shell = root.path().join("missing-shell");
    let env = NodeExecutionEnv::new(NodeExecutionEnvOptions {
        cwd: JsString::from(root.path().to_str().expect("utf-8 test path")),
        shell_path: Some(missing_shell.to_str().expect("utf-8 test path").into()),
        shell_env: Default::default(),
    });
    let error = env
        .exec(&JsString::from("printf ok"), ShellExecOptions::default())
        .await
        .map_err(operation::returned_error)
        .unwrap_err();
    assert_eq!(error.code, ExecutionErrorCode::ShellUnavailable);
    assert_eq!(
        error.message,
        format!("Custom shell path not found: {}", missing_shell.display())
    );

    let shell_path = root.path().join("not-executable-shell");
    env.write_file(
        &JsString::from("not-executable-shell"),
        text(&JsString::from("not executable")),
        None,
    )
    .await
    .unwrap();
    let env = NodeExecutionEnv::new(NodeExecutionEnvOptions {
        cwd: JsString::from(root.path().to_str().expect("utf-8 test path")),
        shell_path: Some(shell_path.to_str().expect("utf-8 test path").into()),
        shell_env: Default::default(),
    });
    let error = env
        .exec(&JsString::from("printf ok"), ShellExecOptions::default())
        .await
        .map_err(operation::returned_error)
        .unwrap_err();
    assert_eq!(error.code, ExecutionErrorCode::SpawnError);
}

#[tokio::test]
async fn returns_an_aborted_result_for_aborted_commands() {
    let sleep_command = JsString::from("sleep 5");
    let root = temp_dir();
    let env = env_at(root.path());
    let controller_signal = pi_js_compat::abort::AbortController::new();
    let signal = controller_signal.signal();
    let execution = env.exec(
        &sleep_command,
        ShellExecOptions {
            abort: Some(signal.clone()),
            ..ShellExecOptions::default()
        },
    );
    controller_signal.abort(None);
    let error = execution.await.map_err(operation::returned_error).unwrap_err();
    assert_eq!(error.code, ExecutionErrorCode::Aborted);
    assert_eq!(error.message, "aborted");
}

#[tokio::test]
async fn cleanup_is_best_effort() {
    let root = temp_dir();
    let env = env_at(root.path());
    env.cleanup();
}

#[tokio::test]
async fn abort_does_not_run_callbacks_after_settlement() {
    let root = temp_dir();
    let env = env_at(root.path());
    let called = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&called);
    env.exec(
        &JsString::from("printf out"),
        ShellExecOptions {
            on_stdout: Some(Arc::new(move |_: &str| {
                flag.store(true, Ordering::SeqCst);
                Ok(())
            })),
            ..ShellExecOptions::default()
        },
    )
    .await
    .unwrap();
    assert!(called.load(Ordering::SeqCst));
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn line_reader_closes_fifo_at_limit_before_writer_eof() {
    use std::io::Write;
    use std::time::Duration;
    let root = temp_dir();
    let path = create_line_fifo(root.path());
    let env = env_at(root.path());
    let reader = tokio::spawn(async move {
        env.read_text_lines(
            &"lines.fifo".into(),
            ReadTextLinesOptions {
                max_lines: Some(2.0),
                abort: None,
            },
        )
        .await
    });
    let mut writer = open_fifo_writer(&path).await;
    writer.write_all(b"first\r\nsecond\rthird").unwrap();
    let result = tokio::time::timeout(Duration::from_secs(5), reader).await;
    if result.is_err() {
        drop(writer);
        panic!("line limit did not settle before writer EOF");
    }
    assert_eq!(result.unwrap().unwrap().unwrap(), ["first", "second"]);
    assert_eq!(
        writer.write(b"late").unwrap_err().kind(),
        std::io::ErrorKind::BrokenPipe
    );
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn line_reader_aborts_pending_fifo_read_before_writer_eof() {
    use std::io::Write;
    use std::time::Duration;
    let root = temp_dir();
    let path = create_line_fifo(root.path());
    let env = env_at(root.path());
    let controller = pi_js_compat::abort::AbortController::new();
    let signal = controller.signal();
    let reader = tokio::spawn(async move {
        env.read_text_lines(
            &"lines.fifo".into(),
            ReadTextLinesOptions {
                max_lines: None,
                abort: Some(signal),
            },
        )
        .await
    });
    let mut writer = open_fifo_writer(&path).await;
    writer.write_all(b"partial").unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while rustix::io::ioctl_fionread(&writer).unwrap() != 0 {
        assert!(tokio::time::Instant::now() < deadline, "reader did not consume prefix");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    controller.abort(None);
    let result = tokio::time::timeout(Duration::from_secs(5), reader).await;
    drop(writer);
    let error = result
        .expect("abort did not settle before writer EOF")
        .unwrap()
        .map_err(operation::returned_error)
        .unwrap_err();
    assert_eq!(error.code, FileErrorCode::Aborted);
}

#[tokio::test]
async fn legacy_shell_path_matching_selects_stdin_or_argv() {
    if !enter_shell_fixture("harness_env::part_2::legacy_shell_path_matching_selects_stdin_or_argv") {
        return;
    }
    for (shell, expected) in [
        ("C:/Windows/System32/bash.exe", "<-s>\nordinary command"),
        (r"z:/windows\sysnative/BASH.exe", "<-s>\nordinary command"),
        ("K:/windows/system32/bash.exe", "<-s>\nordinary command"),
        ("C:/Windows/System32/not-bash.exe", "<-c>\n<ordinary command>\n"),
        ("1:/Windows/System32/bash.exe", "<-c>\n<ordinary command>\n"),
        ("prefix/C:/Windows/System32/bash.exe", "<-c>\n<ordinary command>\n"),
    ] {
        let env = write_shell_fixture(shell, "printf '<%s>\\n' \"$@\"\n/bin/cat");
        let result = env
            .exec(
                &"ordinary command".into(),
                ShellExecOptions {
                    timeout: Some(5.0),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(result.stdout, expected, "{shell}");
        assert_eq!(result.stderr, "", "{shell}");
        assert_eq!(result.exit_code, 0, "{shell}");
    }
}

#[tokio::test]
async fn legacy_shell_stdin_preserves_nul_and_encodes_raw_utf16() {
    if !enter_shell_fixture("harness_env::part_2::legacy_shell_stdin_preserves_nul_and_encodes_raw_utf16") {
        return;
    }
    let env = write_shell_fixture(LEGACY_SYSTEM32_SHELL, "od -An -v -tx1");
    let command = JsString::from_utf16(vec![0x61, 0, 0xd800, 0x62]);
    let result = env
        .exec(
            &command,
            ShellExecOptions {
                timeout: Some(5.0),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(result.stdout.trim(), "61 00 ef bf bd 62");
    assert_eq!(result.exit_code, 0);

    let ordinary = write_shell_fixture("ordinary/shell", "exit 0");
    let error = ordinary
        .exec(&"a\0b".into(), ShellExecOptions::default())
        .await
        .map_err(operation::returned_error)
        .unwrap_err();
    assert_eq!(error.code, ExecutionErrorCode::SpawnError);
    assert_eq!(
        error.message,
        r"The argument 'args[1]' must be a string without null bytes. Received 'a\x00b'"
    );
}

#[tokio::test]
async fn legacy_shell_large_stdin_runs_with_output_and_ignores_closed_pipe() {
    if !enter_shell_fixture("harness_env::part_2::legacy_shell_large_stdin_runs_with_output_and_ignores_closed_pipe") {
        return;
    }
    let command = "x".repeat(LARGE_SHELL_COMMAND_BYTES);
    let script = format!("head -c {LARGE_SHELL_COMMAND_BYTES} /dev/zero | tr '\\000' y\n/bin/cat");
    let env = write_shell_fixture(LEGACY_SYSTEM32_SHELL, &script);
    let result = env
        .exec(
            &command.clone().into(),
            ShellExecOptions {
                timeout: Some(5.0),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(result.stdout, "y".repeat(LARGE_SHELL_COMMAND_BYTES) + &command);
    assert_eq!(result.exit_code, 0);

    let env = write_shell_fixture(LEGACY_SYSTEM32_SHELL, "exec 0<&-\nprintf 'closed'\nsleep 0.2\nexit 7");
    let result = env
        .exec(
            &command.into(),
            ShellExecOptions {
                timeout: Some(5.0),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(result.stdout, "closed");
    assert_eq!(result.stderr, "");
    assert_eq!(result.exit_code, 7);
}

#[tokio::test]
async fn legacy_shell_exit_closes_inherited_stdin_but_waits_for_output_eof() {
    if !enter_shell_fixture("harness_env::part_2::legacy_shell_exit_closes_inherited_stdin_but_waits_for_output_eof") {
        return;
    }
    let command = JsString::from("x".repeat(LARGE_SHELL_COMMAND_BYTES));
    let env = write_shell_fixture(
        LEGACY_SYSTEM32_SHELL,
        "exec 3<&0\nsleep 3 >/dev/null 2>&1 &\nprintf 'exit'\nexit 0",
    );
    let result = env
        .exec(
            &command,
            ShellExecOptions {
                timeout: Some(1.0),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(result.stdout, "exit");
    assert_eq!(result.exit_code, 0);

    let env = write_shell_fixture(
        LEGACY_SYSTEM32_SHELL,
        "printf 'first'\n(sleep 0.2; printf 'later'; printf 'stderr later' >&2) &\nexit 0",
    );
    let result = env
        .exec(
            &command,
            ShellExecOptions {
                timeout: Some(5.0),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(result.stdout, "firstlater");
    assert_eq!(result.stderr, "stderr later");
    assert_eq!(result.exit_code, 0);
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn in_flight_file_abort_preserves_supplied_reason_in_nested_node_cause() {
    use pi_js_compat::abort::{AbortController, AbortReason};
    use pi_js_compat::js_json::JsValue;
    use pi_js_compat::node_error::NativeNodeError;
    use std::io::Write;
    use std::time::Duration;

    let raw = JsString::from_utf16(vec![0xd800]);
    for (reason, expected) in [
        (AbortReason::Value(JsValue::Null), pi_js_compat::js_json!(null)),
        (AbortReason::Value(JsValue::Bool(false)), pi_js_compat::js_json!(false)),
        (
            AbortReason::Value(JsValue::String(raw.clone())),
            pi_js_compat::js_json!(raw),
        ),
        (
            AbortReason::Error(NativeNodeError::new("Error", raw.clone())),
            pi_js_compat::js_json!({"name":"Error","message":raw}),
        ),
    ] {
        let root = temp_dir();
        let path = create_line_fifo(root.path());
        let env = env_at(root.path());
        let controller = AbortController::new();
        let signal = controller.signal();
        let reader = tokio::spawn(async move { env.read_text_file(&"lines.fifo".into(), Some(&signal)).await });
        let mut writer = open_fifo_writer(&path).await;
        writer.write_all(b"prefix").unwrap();
        controller.abort(Some(reason));
        drop(writer);
        let error = tokio::time::timeout(Duration::from_secs(5), reader)
            .await
            .unwrap()
            .unwrap()
            .map_err(operation::returned_error)
            .unwrap_err();
        assert_eq!(error.code, FileErrorCode::Aborted);
        assert_eq!(error.path, Some(path.to_str().unwrap().into()));
        assert_eq!(error.message, "The operation was aborted");
        let cause = error.cause.unwrap();
        let native = cause.downcast_ref::<NativeNodeError>().unwrap();
        assert_eq!(
            native.value(),
            pi_js_compat::js_json!({"name":"AbortError","message":"The operation was aborted","code":"ABORT_ERR","cause":expected})
        );
    }
}
