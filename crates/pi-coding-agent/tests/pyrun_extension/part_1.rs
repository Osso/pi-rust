use super::*;

fn process_exists(pid: u64) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| !stat.contains(") Z "))
}

#[cfg(target_os = "linux")]
async fn wait_for_exit(pids: &[u64]) {
    tokio::time::timeout(Duration::from_secs(10), async {
        while pids.iter().any(|pid| process_exists(*pid)) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("a process of {pids:?} still runs"));
}

/// A runner in `directory/workspace` that starts a `sleep` in its process group, reports both PIDs
/// and then waits for another request (`wait`) or completes.
#[cfg(target_os = "linux")]
fn runner_with_a_command(directory: &str) -> PyrunRunner {
    let working_directory = std::path::Path::new(directory).join("workspace");
    std::fs::create_dir_all(&working_directory).unwrap();
    write_runner(
        directory,
        "fake-pyrun",
        r#"
import json, os, subprocess, sys
for raw in sys.stdin:
    code = json.loads(raw)["code"]
    command = subprocess.Popen(["sleep", "60"], stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    pids = [os.getpid(), command.pid]
    print(json.dumps({"type": "progress", "pids": pids}), flush=True)
    if code != "wait":
        print(json.dumps({"type": "completed", "executed": code, "value": {"cwd": os.getcwd(), "pids": pids}}), flush=True)
"#,
    );
    PyrunRunner::new(PyrunRunnerOptions {
        command: Some(format!("{directory}/fake-pyrun").into()),
        args: Some(Vec::new()),
        cwd: Some(working_directory.to_str().unwrap().into()),
        ..Default::default()
    })
}

fn pids(value: &Value) -> Vec<u64> {
    value["pids"]
        .as_array()
        .unwrap()
        .iter()
        .map(|pid| pid.as_u64().unwrap())
        .collect()
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn each_evaluation_has_its_own_process_that_ends_with_its_result() {
    let dir = temp_dir("one-process-per-call");
    let runner = runner_with_a_command(&dir);
    let (first, second) = tokio::join!(
        runner.evaluate(params("first"), None, None, None),
        runner.evaluate(params("second"), None, None, None),
    );
    let (first, second) = (first.unwrap(), second.unwrap());
    assert_eq!(first.executed, Some(JsString::from("first")));
    assert_eq!(second.executed, Some(JsString::from("second")));
    let (first, second) = (first.value.unwrap(), second.value.unwrap());
    assert_eq!(first["cwd"], json!(format!("{dir}/workspace")));
    let (first, second) = (pids(&first), pids(&second));
    assert_ne!(first[0], second[0]);
    wait_for_exit(&[first, second].concat()).await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn an_aborted_evaluation_ends_its_process_and_the_command_it_started() {
    let dir = temp_dir("abort-command");
    let runner = runner_with_a_command(&dir);
    let abort = pi_js_compat::abort::AbortController::new();
    let (started, mut start) = tokio::sync::mpsc::unbounded_channel();
    let progress: PyrunProgressCallback = Arc::new(move |update: CanonicalPyrunProgressUpdate| {
        started.send(pids(&update.raw)).unwrap();
        Ok(())
    });
    let evaluation = runner.evaluate(params("wait"), Some(progress), Some(abort.signal()), None);
    let stop = async {
        let pids = start.recv().await.expect("the evaluation reports its processes");
        assert!(pids.iter().all(|pid| process_exists(*pid)), "{pids:?}");
        abort.abort(None);
        pids
    };
    let (result, pids) = tokio::join!(evaluation, stop);
    assert_eq!(result.unwrap_err().to_string(), "Pyrun evaluation aborted");
    wait_for_exit(&pids).await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn runner_reports_sigxcpu_by_name() {
    let runner = PyrunRunner::new(PyrunRunnerOptions {
        command: Some("/usr/bin/python3".into()),
        args: Some(vec![
            "-c".into(),
            "import signal, sys; sys.stdin.readline(); signal.raise_signal(signal.SIGXCPU)".into(),
        ]),
        detached: Some(false),
        ..Default::default()
    });
    let error = tokio::time::timeout(
        Duration::from_secs(5),
        runner.evaluate(params("cpu limit"), None, None, None),
    )
    .await
    .expect("child should exit on SIGXCPU")
    .expect_err("child exited without a result");
    assert_eq!(error.to_string(), "Pyrun runner exited with signal SIGXCPU");
}

#[test]
fn resolves_runner_options_from_environment() {
    let env = vec![
        ("PI_PYRUN_RUNNER_COMMAND".into(), "custom-runner".into()),
        ("PI_PYRUN_RUNNER_ARGS".into(), "[\"--flag\",\"value\"]".into()),
    ];
    let resolved = resolve_pyrun_runner_options(Some(&env)).unwrap();
    assert_eq!(resolved.command, "custom-runner");
    assert_eq!(resolved.args, vec!["--flag", "value"]);

    let env = vec![("PI_PYRUN_RUNNER".into(), "legacy-runner".into())];
    assert_eq!(
        resolve_pyrun_runner_options(Some(&env)).unwrap().command,
        "legacy-runner"
    );

    let env = vec![("PI_PYRUN_RUNNER_ARGS".into(), "{}".into())];
    assert_eq!(
        resolve_pyrun_runner_options(Some(&env)).unwrap_err().to_string(),
        "PI_PYRUN_RUNNER_ARGS must be a JSON string array"
    );

    assert_eq!(resolve_pyrun_runner_options(Some(&[])).unwrap().command, "pyrun-jsonl");
}

#[tokio::test]
async fn evaluates_against_the_jsonl_runner_and_reports_progress() {
    let dir = temp_dir("runner");
    write_runner(
        &dir,
        "fake-pyrun",
        r#"
import json, sys
line = sys.stdin.readline()
params = json.loads(line)
print(json.dumps({"type": "console", "text": "hello\n"}), flush=True)
print(json.dumps({"type": "progress", "message": "working"}), flush=True)
print(json.dumps({"type": "completed", "executed": params["code"], "console": ["one", {"level": "warn", "message": "two"}], "value": {"ok": True}}), flush=True)
"#,
    );
    let runner = runner_for(&dir);
    let updates = Arc::new(Mutex::new(Vec::new()));
    let updates_for_callback = Arc::clone(&updates);
    let result = runner
        .evaluate(
            params("print(1)"),
            Some(Arc::new(move |update| {
                updates_for_callback.lock().unwrap().push(update.raw);
                Ok(())
            })),
            None,
            None,
        )
        .await
        .unwrap();
    assert_eq!(result.result_type, "completed");
    assert_eq!(result.executed.as_ref(), Some(&JsString::from("print(1)")));
    assert_eq!(result.value, Some(json!({"ok": true})));
    let updates = updates.lock().unwrap();
    assert_eq!(updates.len(), 2);
    assert_eq!(updates[0]["type"], json!("console"));
    assert_eq!(updates[1]["message"], json!("working"));
}

#[tokio::test]
async fn runner_requests_and_bridge_replies_use_javascript_json() {
    let dir = temp_dir("js-wire");
    write_runner(
        &dir,
        "fake-pyrun",
        r#"
import json, sys
request = sys.stdin.readline().strip()
print(json.dumps({"type":"pi_request", "id":1, "method":"echo", "params":{}}), flush=True)
reply = sys.stdin.readline().strip()
print(json.dumps({"type":"completed", "value":[request,reply]}), flush=True)
"#,
    );
    let runner = runner_for(&dir);
    let mut input = params("x");
    input.pi = Some(js_json::parse_lossless(r#"{"2":2.0,"1":1.0}"#).unwrap());
    let handler = Arc::new(|_: PiRequest| {
        Box::pin(async { Ok(Some(js_json::parse_lossless(r#"{"2":2.0,"1":1.0}"#).unwrap())) })
            as pi_coding_agent::core::extensions::types::BoxFuture<
                'static,
                Result<Option<Value>, pi_coding_agent::core::extensions::types::HandlerError>,
            >
    });
    let result = runner.evaluate(input, None, None, Some(handler)).await.unwrap();
    let wire = result.value.unwrap();
    assert!(
        wire[0].as_string().unwrap().contains(r#""pi":{"1":1,"2":2}"#),
        "{wire:?}"
    );
    assert_eq!(wire[1], json!(r#"{"id":1,"result":{"1":1,"2":2}}"#));
}

#[tokio::test]
async fn responds_to_pi_requests_over_the_same_stdin() {
    let dir = temp_dir("pi-request");
    write_runner(
        &dir,
        "fake-pyrun",
        r#"
import json, sys
sys.stdin.readline()
print(json.dumps({"type": "pi_request", "id": 1, "method": "models.scoped", "params": {"x": 1}}), flush=True)
response = json.loads(sys.stdin.readline())
print(json.dumps({"type": "completed", "executed": "x", "value": response}), flush=True)
"#,
    );
    let runner = runner_for(&dir);
    let seen = Arc::new(Mutex::new(Vec::new()));
    let seen_for_handler = Arc::clone(&seen);
    let handler = Arc::new(move |request: PiRequest| {
        seen_for_handler.lock().unwrap().push(request);
        Box::pin(async move { Ok(Some(json!({"models": ["m1"]}))) })
            as pi_coding_agent::core::extensions::types::BoxFuture<
                'static,
                Result<Option<Value>, pi_coding_agent::core::extensions::types::HandlerError>,
            >
    });
    let result = runner.evaluate(params("x"), None, None, Some(handler)).await.unwrap();
    assert_eq!(result.value, Some(json!({"id": 1, "result": {"models": ["m1"]}})));
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].method, "models.scoped");
    assert_eq!(seen[0].params, json!({"x": 1}));
}

#[tokio::test]
async fn concurrent_pi_requests_are_answered_by_id_in_any_order() {
    let dir = temp_dir("concurrent-pi-requests");
    write_runner(
        &dir,
        "fake-pyrun",
        r#"
import json, sys
sys.stdin.readline()
for request_id, method in ((1, "slow"), (2, "fast")):
    print(json.dumps({"type": "pi_request", "id": request_id, "method": method, "params": {}}), flush=True)
replies = [json.loads(sys.stdin.readline()) for _ in range(2)]
print(json.dumps({"type": "completed", "value": replies}), flush=True)
"#,
    );
    let fast_answered = Arc::new(tokio::sync::Notify::new());
    let handler = Arc::new(move |request: PiRequest| {
        let fast_answered = Arc::clone(&fast_answered);
        Box::pin(async move {
            if request.method == "slow" {
                fast_answered.notified().await;
                tokio::time::sleep(Duration::from_millis(100)).await;
            } else {
                fast_answered.notify_one();
            }
            Ok(Some(json!(request.method)))
        })
            as pi_coding_agent::core::extensions::types::BoxFuture<
                'static,
                Result<Option<Value>, pi_coding_agent::core::extensions::types::HandlerError>,
            >
    });
    let result = runner_for(&dir)
        .evaluate(params("x"), None, None, Some(handler))
        .await
        .unwrap();
    assert_eq!(
        result.value,
        Some(json!([{"id": 2, "result": "fast"}, {"id": 1, "result": "slow"}]))
    );
}

#[tokio::test]
async fn reports_runner_exit_status_and_stderr() {
    let dir = temp_dir("exit");
    write_runner(
        &dir,
        "fake-pyrun",
        r#"
import sys
sys.stdin.readline()
sys.stderr.write("boom\n")
sys.exit(3)
"#,
    );
    let error = runner_for(&dir)
        .evaluate(params("x"), None, None, None)
        .await
        .unwrap_err();
    assert_eq!(error.to_string(), "Pyrun runner exited with exit code 3\nboom");
}

#[tokio::test]
async fn rejects_large_request_when_runner_exits_before_reading_stdin() {
    let dir = temp_dir("early-exit");
    write_runner(&dir, "fake-pyrun", "import sys\nsys.exit(3)\n");
    let runner = runner_for(&dir);
    let code = "x".repeat(4 * 1024 * 1024);

    let result = tokio::time::timeout(Duration::from_secs(5), runner.evaluate(params(&code), None, None, None))
        .await
        .expect("early runner exit must settle the pending write");
    assert!(!result.unwrap_err().to_string().is_empty());
}

#[tokio::test]
async fn streamed_console_is_preserved_in_final_results_and_runner_errors() {
    let dir = temp_dir("streamed-console-results");
    write_runner(
        &dir,
        "fake-pyrun",
        r#"
import json, sys
for line in sys.stdin:
    request = json.loads(line)
    if request["code"] == "runner-exits":
        print(json.dumps({"type":"console","stream":"stdout","text":"BEFORE_EXIT"}), flush=True)
        sys.stderr.write("runner failed\n")
        sys.exit(7)
    print(json.dumps({"type":"console","stream":"stdout","text":"CHECK"}), flush=True)
    print(json.dumps({"type":"console","stream":"stdout","text":"POINT"}), flush=True)
    print(json.dumps({"type":"error","executed":request["code"],"console":None,"error":"maximum recursion depth exceeded"}), flush=True)
"#,
    );
    let runner = runner_for(&dir);
    let evaluator = create_pyrun_eval_executor(runner, None, PyrunEvalExecutorOptions::default());
    let harness = harness().await;
    let params = PyrunEvalParams {
        code: "a = []; a.append(a)".into(),
        ..Default::default()
    };
    let result = evaluator(params.clone(), harness.runner.create_context(), None, None, None)
        .await
        .unwrap();
    let visible = match &result.content[0] {
        TextOrImageContent::Text(text) => text.text.clone(),
        TextOrImageContent::Image(_) => panic!("expected text result"),
    };
    assert_eq!(visible, "CHECKPOINT\nError: maximum recursion depth exceeded");
    assert_eq!(
        js_json::stringify_lossless(result.details.as_ref().unwrap()),
        r#"{"type":"error","executed":"a = []; a.append(a)","console":["CHECKPOINT"],"error":"maximum recursion depth exceeded"}"#
    );

    let exit = evaluator(
        PyrunEvalParams {
            code: "runner-exits".into(),
            ..Default::default()
        },
        harness.runner.create_context(),
        None,
        None,
        None,
    )
    .await
    .unwrap_err();
    assert_eq!(
        exit.message,
        "BEFORE_EXIT\n\nPyrun runner exited with exit code 7\nrunner failed"
    );
}

#[test]
fn a_result_has_all_console_lines_while_the_live_text_and_details_keep_the_last_ones() {
    let live = Arc::new(Mutex::new(JsString::default()));
    let seen = Arc::clone(&live);
    let reporter = create_pyrun_progress_reporter(Some(Arc::new(move |update: AgentToolResult| {
        *seen.lock().unwrap() = first_text(&update);
        Ok(())
    })));
    for index in 0..400 {
        report_console(&reporter, &format!("line {index}\n"));
    }
    let result = CanonicalPyrunEvalResult {
        result_type: "completed".into(),
        ..Default::default()
    };
    let result = format_streamed_pyrun_eval_result(result, &reporter);

    let expected: Vec<String> = (0..400).map(|index| format!("line {index}")).collect();
    assert_eq!(first_text(&result), expected.join("\n"));
    assert!(live.lock().unwrap().starts_with("line 100\n"));
    let details = result.details.unwrap();
    assert_eq!(details["console"].as_array().unwrap().len(), 300);
}

#[test]
fn a_result_says_when_the_start_of_a_very_long_output_was_not_kept() {
    let reporter = create_pyrun_progress_reporter(None);
    let line = format!("{}\n", "x".repeat(99_999));
    for _ in 0..25 {
        report_console(&reporter, &line);
    }
    let text = reporter.console_text();
    assert!(text.starts_with("[Only about the last 1 MB of the output was kept.]\n"));
    assert!((STREAMED_CONSOLE_BYTE_LIMIT..STREAMED_CONSOLE_BYTE_LIMIT + 200_000).contains(&text.len()));
}

fn report_console(reporter: &PyrunProgressReporter, text: &str) {
    let raw = json!({"type": "console", "stream": "stdout", "text": text});
    reporter.report(&CanonicalPyrunProgressUpdate { raw }).unwrap();
}

fn first_text(result: &AgentToolResult) -> JsString {
    match &result.content[0] {
        TextOrImageContent::Text(text) => text.text.clone(),
        TextOrImageContent::Image(_) => panic!("expected text result"),
    }
}

#[tokio::test]
async fn reports_missing_runner_with_node_spawn_text() {
    let runner = PyrunRunner::new(PyrunRunnerOptions {
        command: Some("definitely-missing-pyrun".into()),
        ..Default::default()
    });
    let error = runner.evaluate(params("x"), None, None, None).await.unwrap_err();
    assert_eq!(error.to_string(), "spawn definitely-missing-pyrun ENOENT");
}

#[test]
fn caps_and_formats_console_output() {
    assert_eq!(cap_console_text(&JsString::from("hello"), 10), "hello");
    assert_eq!(cap_console_text(&JsString::from("hello"), 3), "llo");
    assert_eq!(cap_console_text(&JsString::from("é"), 1), "");
    assert_eq!(
        append_capped_console_text(&JsString::from("a\nb\n"), &JsString::from("c\n")),
        "a\nb\nc\n"
    );
    assert_eq!(STREAMED_CONSOLE_BYTE_LIMIT, 1_048_576);

    let entries = vec![
        CanonicalPyrunConsoleEntry::Text("one".into()),
        CanonicalPyrunConsoleEntry::Leveled {
            level: "warn".into(),
            message: "two".into(),
        },
    ];
    assert_eq!(cap_console_history(&entries), entries);
}

#[test]
fn console_history_keeps_the_last_lines_and_counts_empty_entries() {
    let older = CanonicalPyrunConsoleEntry::Text("discarded".into());
    let empty = CanonicalPyrunConsoleEntry::Text("".into());
    for ending in ["", "\n"] {
        let retained = format!("{}last{ending}", "\n".repeat(298));
        let message = format!("first\n{retained}");
        let entries = [
            older.clone(),
            CanonicalPyrunConsoleEntry::Text(message.clone().into()),
            empty.clone(),
        ];
        assert_eq!(
            cap_console_history(&entries),
            [CanonicalPyrunConsoleEntry::Text(retained.into()), empty.clone()]
        );
        assert_eq!(
            append_capped_console_text(&"discarded\n".into(), &message.clone().into()),
            message
        );
    }
}

#[test]
fn formats_result_values_like_the_tool_output() {
    let mut result = CanonicalPyrunEvalResult {
        result_type: "completed".into(),
        ..Default::default()
    };
    assert_eq!(format_result_value(&result), None);
    result.value = Some(json!("text"));
    assert_eq!(format_result_value(&result), Some("text".into()));
    result.value = Some(json!("   "));
    assert_eq!(format_result_value(&result), None);
    result.value = Some(json!({"stdout": "", "stderr": "", "exit_code": 0}));
    assert_eq!(format_result_value(&result), None);
    result.value = Some(json!({"stdout": "", "stderr": "", "exit_code": 2}));
    assert_eq!(format_result_value(&result), Some("exit code 2".into()));
    result.value = Some(json!({"stdout": "branch\n", "stderr": "warning \n", "exit_code": 0}));
    assert_eq!(format_result_value(&result), Some("branch\nwarning".into()));
    result.value = Some(json!({"stdout": "\n", "stderr": "fatal: no repo\n", "exit_code": 128}));
    assert_eq!(
        format_result_value(&result),
        Some("fatal: no repo\nexit code 128".into())
    );
    result.value = Some(js_json::parse_lossless(r#"{"2":2.0,"1":1.0}"#).unwrap());
    assert_eq!(
        format_result_value(&result).as_ref(),
        Some(&JsString::from(r#"{"1":1,"2":2}"#))
    );
    result.value = Some(json!({"a": 1}));
    assert_eq!(format_result_value(&result), Some("{\"a\":1}".into()));

    result.result_type = "needs_approval".into();
    assert_eq!(
        format_result_value(&result),
        Some("needs approval: unknown Pyrun operation".into())
    );
}

#[test]
fn formats_progress_updates_in_priority_order() {
    let update =
        |value: Value| pi_coding_agent::bundled_extensions::pyrun::runner::CanonicalPyrunProgressUpdate { raw: value };
    assert_eq!(
        format_progress_text(&update(json!({"type": "pi_request", "method": "models.scoped"}))),
        "Pi request: models.scoped"
    );
    assert_eq!(
        format_progress_text(&update(json!({"type": "console", "message": "m"}))),
        "m"
    );
    assert_eq!(
        format_progress_text(&update(json!({"type": "console", "text": "t"}))),
        "t"
    );
    assert_eq!(
        format_progress_text(&update(json!({"type": "console", "output": "o"}))),
        "o"
    );
    assert_eq!(
        format_progress_text(&update(json!({"type": "console", "status": "s"}))),
        "s"
    );
    assert_eq!(
        format_progress_text(&update(json!({"type": "console", "value": {"a": 1}}))),
        "{\"a\":1}"
    );
    let numeric = js_json::parse_lossless(r#"{"type":"console","value":{"2":2.0,"1":1.0}}"#).unwrap();
    assert_eq!(format_progress_text(&update(numeric)), r#"{"1":1,"2":2}"#);
    assert_eq!(format_progress_text(&update(json!({"type": "other"}))), "other");
}
