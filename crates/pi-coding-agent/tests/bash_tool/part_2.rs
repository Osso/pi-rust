use super::*;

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
                        message: "Background job started.".to_owned().into(),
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
        output.contains(
            "Command moved to background as job background. Background job started. A message with the result arrives"
        ),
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
    assert_eq!(detached.message, "Background job started.");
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
