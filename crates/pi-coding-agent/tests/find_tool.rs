use std::sync::Arc;

use pi_agent_core::agent::{AgentTool, AgentToolResult};
use pi_ai::request::BoxFuture;
use pi_ai::types::TextOrImageContent;
use pi_coding_agent::core::tools::find::{FindOperations, FindTool, FindToolOptions};
use pi_js_compat::js_json as json;
use pi_js_compat::js_json::{JsString, JsValue};

fn execute(tool: &FindTool, params: JsValue) -> Result<AgentToolResult, JsString> {
    let runtime = tokio::runtime::Runtime::new().expect("runtime");
    runtime
        .block_on(tool.execute("call".into(), params, None, Arc::new(|_result| Ok(())), None))
        .map_err(|error| error.message)
}

fn text(result: &AgentToolResult) -> JsString {
    let parts = result
        .content
        .iter()
        .filter_map(|entry| match entry {
            TextOrImageContent::Text(text) => Some(text.text.clone()),
            TextOrImageContent::Image(_) => None,
        })
        .collect::<Vec<_>>();
    JsString::join(&parts, "\n")
}

#[test]
fn includes_hidden_files_and_respects_gitignore() {
    let temp = tempfile::tempdir().expect("temp dir");
    std::fs::write(temp.path().join(".hidden.txt"), "x").expect("hidden");
    std::fs::write(temp.path().join("ignored.txt"), "x").expect("ignored");
    std::fs::write(temp.path().join(".gitignore"), "ignored.txt\n").expect("gitignore");
    std::fs::create_dir(temp.path().join(".git")).expect("git dir");
    std::fs::write(temp.path().join(".git/secret.txt"), "x").expect("git internals");
    let tool = FindTool::new(temp.path().to_str().expect("utf-8 test path"));
    let result = execute(&tool, json!({"pattern": "*hidden*"})).expect("hidden find");
    assert_eq!(text(&result), ".hidden.txt");
    let result = execute(&tool, json!({"pattern": "ignored.txt"})).expect("ignored find");
    assert_eq!(text(&result), "No files found matching pattern");
    let result = execute(&tool, json!({"pattern": "secret.txt"})).expect("git internals find");
    assert_eq!(text(&result), "No files found matching pattern");
}

#[test]
fn limit_schema_requires_a_positive_number() {
    let tool = FindTool::new("/repo");
    assert_eq!(
        tool.parameters()["properties"]["limit"]["minimum"],
        serde_json::json!(1)
    );
}

#[test]
fn reports_result_limits_and_flag_like_patterns() {
    let temp = tempfile::tempdir().expect("temp dir");
    std::fs::write(temp.path().join("-dash.txt"), "x").expect("dash file");
    std::fs::write(temp.path().join("-dash-two.txt"), "x").expect("second dash file");
    let tool = FindTool::new(temp.path().to_str().expect("utf-8 test path"));
    let result = execute(&tool, json!({"pattern": "-dash.txt"})).expect("dash find");
    assert_eq!(text(&result), "-dash.txt");

    let exact_limit = execute(&tool, json!({"pattern": "-dash.txt", "limit": 1})).expect("exact limit");
    assert_eq!(text(&exact_limit), "-dash.txt");
    assert!(exact_limit.details.is_none());

    let over_limit = execute(&tool, json!({"pattern": "-dash*", "limit": 1})).expect("over limit");
    let output = text(&over_limit).to_utf8().expect("UTF-8 test output");
    let listed = output.split("\n\n[").next().expect("listed results");
    assert_eq!(listed.lines().count(), 1);
    assert!(output.contains("[1 results limit reached. Use limit=2 for more, or refine pattern]"));
    assert_eq!(over_limit.details.expect("details")["resultLimitReached"], json!(1));
}

struct GlobOperations {
    results: Vec<JsString>,
    exists: bool,
    expected_limit: Option<f64>,
}

impl FindOperations for GlobOperations {
    fn exists<'a>(&'a self, _absolute_path: &'a JsString) -> BoxFuture<'a, std::io::Result<bool>> {
        Box::pin(async move { Ok(self.exists) })
    }

    fn supports_glob(&self) -> bool {
        true
    }

    fn glob<'a>(
        &'a self,
        _pattern: &'a JsString,
        _cwd: &'a JsString,
        ignore: &'a [JsString],
        limit: f64,
    ) -> BoxFuture<'a, std::io::Result<Vec<JsString>>> {
        if let Some(expected) = self.expected_limit {
            if expected.is_nan() {
                assert!(limit.is_nan());
            } else {
                assert_eq!(limit.to_bits(), expected.to_bits());
            }
        }
        assert_eq!(
            ignore,
            [JsString::from("**/node_modules/**"), JsString::from("**/.git/**")]
        );
        Box::pin(async move { Ok(self.results.clone()) })
    }
}

#[test]
fn custom_glob_operations_relativize_absolute_results() {
    let temp = tempfile::tempdir().expect("temp dir");
    let search = temp.path().join("search");
    std::fs::create_dir(&search).expect("search dir");
    let absolute = search.join("nested/file.txt");
    let operations = Arc::new(GlobOperations {
        results: vec![
            JsString::from(absolute.to_str().expect("utf-8 test path")),
            JsString::from(search.join("relative.txt").to_str().expect("utf-8 test path")),
        ],
        exists: true,
        expected_limit: None,
    });
    let tool = FindTool::with_options(
        temp.path().to_str().expect("utf-8 test path"),
        FindToolOptions {
            operations: Some(operations),
        },
    );
    let result = execute(&tool, json!({"pattern": "*.txt", "path": "search"})).expect("custom glob");
    assert_eq!(text(&result), "nested/file.txt\nrelative.txt");
}

#[test]
fn custom_glob_operations_report_missing_paths() {
    let temp = tempfile::tempdir().expect("temp dir");
    let tool = FindTool::with_options(
        temp.path().to_str().expect("utf-8 test path"),
        FindToolOptions {
            operations: Some(Arc::new(GlobOperations {
                results: Vec::new(),
                exists: false,
                expected_limit: None,
            })),
        },
    );
    let missing = temp.path().join("missing");
    let error = execute(
        &tool,
        json!({"pattern": "*.txt", "path": missing.to_str().expect("utf-8 test path")}),
    )
    .expect_err("missing path");
    assert_eq!(
        error,
        format!("Path not found: {}", missing.to_str().expect("utf-8 test path"))
    );
}

fn custom_tool(results: Vec<JsString>, expected_limit: f64) -> FindTool {
    FindTool::with_options(
        "/repo",
        FindToolOptions {
            operations: Some(Arc::new(GlobOperations {
                results,
                exists: true,
                expected_limit: Some(expected_limit),
            })),
        },
    )
}

#[test]
fn find_custom_normalizes_limit_and_probes_one_extra_result() {
    for (args, probe, expected_text, limit) in [
        (json!({"pattern":"*"}), 1001.0, "alpha\nbeta\ngamma", None),
        (
            json!({"pattern":"*","limit":-2}),
            2.0,
            "alpha\n\n[1 results limit reached. Use limit=2 for more, or refine pattern]",
            Some(1),
        ),
        (
            json!({"pattern":"*","limit":0.9}),
            2.0,
            "alpha\n\n[1 results limit reached. Use limit=2 for more, or refine pattern]",
            Some(1),
        ),
        (
            json!({"pattern":"*","limit":2.9}),
            3.0,
            "alpha\nbeta\n\n[2 results limit reached. Use limit=4 for more, or refine pattern]",
            Some(2),
        ),
        (json!({"pattern":"*","limit":3}), 4.0, "alpha\nbeta\ngamma", None),
    ] {
        let tool = custom_tool(["alpha", "beta", "gamma"].map(JsString::from).to_vec(), probe);
        let result = execute(&tool, args).unwrap();
        assert_eq!(text(&result), expected_text);
        assert_eq!(result.details, limit.map(|limit| json!({"resultLimitReached":limit})));
    }
}

#[test]
fn find_custom_binary64_limits_have_explicit_slice_and_notice_semantics() {
    for (number, probe, expected_text, details) in [
        (f64::NAN, f64::NAN, "", None),
        (f64::INFINITY, f64::INFINITY, "alpha\nbeta", None),
        (
            f64::NEG_INFINITY,
            2.0,
            "alpha\n\n[1 results limit reached. Use limit=2 for more, or refine pattern]",
            Some(json!({"resultLimitReached":1})),
        ),
        (1e20, 1e20, "alpha\nbeta", None),
    ] {
        let tool = custom_tool(["alpha", "beta"].map(JsString::from).to_vec(), probe);
        let mut args = json!({"pattern":"*"});
        args.as_object_mut()
            .unwrap()
            .insert("limit".into(), JsValue::Number(number));
        if !number.is_finite() {
            let wire = pi_js_compat::js_json::stringify_lossless(&args);
            assert_eq!(
                pi_js_compat::js_json::parse_lossless(wire).unwrap()["limit"],
                JsValue::Null
            );
        }
        let result = execute(&tool, args).unwrap();
        assert_eq!(text(&result), expected_text);
        assert_eq!(result.details, details);
    }
}

#[test]
fn find_custom_relative_paths_are_not_cleaned() {
    let paths = ["./a/../b", "dir//file", "dir/", "../file", " leading trailing ", "a\\b"];
    let tool = custom_tool(paths.map(JsString::from).to_vec(), 1001.0);
    let result = execute(&tool, json!({"pattern":"*"})).unwrap();
    assert_eq!(
        text(&result),
        "./a/../b\ndir//file\ndir/\n../file\n leading trailing \na\\b"
    );
    assert_eq!(result.details, None);
}

#[test]
fn find_custom_empty_results() {
    let tool = custom_tool(vec![], 2.0);
    let result = execute(&tool, json!({"pattern":"*","limit":0})).unwrap();
    assert_eq!(text(&result), "No files found matching pattern");
    assert_eq!(result.details, None);
}

struct ErrorOperations {
    error_in_exists: bool,
    message: JsString,
}

impl FindOperations for ErrorOperations {
    fn supports_glob(&self) -> bool {
        true
    }

    fn exists<'a>(&'a self, _: &'a JsString) -> BoxFuture<'a, std::io::Result<bool>> {
        Box::pin(async move {
            if self.error_in_exists {
                return Err(find_operation_error(&self.message));
            }
            Ok(true)
        })
    }

    fn glob<'a>(
        &'a self,
        _: &'a JsString,
        _: &'a JsString,
        _: &'a [JsString],
        _: f64,
    ) -> BoxFuture<'a, std::io::Result<Vec<JsString>>> {
        assert!(!self.error_in_exists, "glob must not run after exists error");
        Box::pin(async move { Err(find_operation_error(&self.message)) })
    }
}

fn find_operation_error(message: &JsString) -> std::io::Error {
    use pi_coding_agent::core::extensions::types::HandlerError;
    std::io::Error::other(HandlerError::new(message.clone()))
}

#[test]
fn find_custom_operation_errors_preserve_raw_messages() {
    for (error_in_exists, message) in [
        (true, JsString::from("exists denied\n")),
        (false, JsString::from("glob denied\n")),
        (true, JsString::from_utf16(vec![0x61, 0xd800])),
        (false, JsString::from_utf16(vec![0x62, 0xdfff])),
    ] {
        let tool = FindTool::with_options(
            "/repo",
            FindToolOptions {
                operations: Some(Arc::new(ErrorOperations {
                    error_in_exists,
                    message: message.clone(),
                })),
            },
        );
        assert_eq!(execute(&tool, json!({"pattern":"*"})).unwrap_err(), message);
    }
}

struct GatedOperations {
    gate_exists: bool,
    entered: tokio::sync::Notify,
    release: tokio::sync::Notify,
    finished: tokio::sync::Notify,
    events: std::sync::Mutex<Vec<&'static str>>,
}

impl GatedOperations {
    async fn gate(&self) {
        self.entered.notify_one();
        self.release.notified().await;
    }

    fn record(&self, event: &'static str) {
        self.events.lock().unwrap().push(event);
    }
}

impl FindOperations for GatedOperations {
    fn supports_glob(&self) -> bool {
        true
    }

    fn exists<'a>(&'a self, _: &'a JsString) -> BoxFuture<'a, std::io::Result<bool>> {
        Box::pin(async move {
            self.record("exists started");
            if self.gate_exists {
                self.gate().await;
            }
            self.record("exists finished");
            if self.gate_exists {
                self.finished.notify_one();
            }
            Ok(true)
        })
    }

    fn glob<'a>(
        &'a self,
        _: &'a JsString,
        _: &'a JsString,
        _: &'a [JsString],
        _: f64,
    ) -> BoxFuture<'a, std::io::Result<Vec<JsString>>> {
        Box::pin(async move {
            self.record("glob started");
            if !self.gate_exists {
                self.gate().await;
            }
            self.record("glob finished");
            self.finished.notify_one();
            Ok(vec!["alpha".into()])
        })
    }
}

#[tokio::test]
async fn find_abort_settles_before_pending_exists_or_glob_finishes() {
    use pi_js_compat::abort::AbortController;
    use std::time::Duration;
    const TIMEOUT: Duration = Duration::from_secs(5);
    for gate_exists in [true, false] {
        let operations = Arc::new(GatedOperations {
            gate_exists,
            entered: Default::default(),
            release: Default::default(),
            finished: Default::default(),
            events: Default::default(),
        });
        let tool = FindTool::with_options(
            "/repo",
            FindToolOptions {
                operations: Some(operations.clone()),
            },
        );
        let controller = AbortController::new();
        let mut execution = tool.execute(
            "call".into(),
            json!({"pattern":"*"}),
            Some(controller.signal()),
            Arc::new(|_| Ok(())),
            None,
        );
        tokio::select! {
            entered = tokio::time::timeout(TIMEOUT, operations.entered.notified()) => entered.unwrap(),
            result = &mut execution => panic!("settled before gate: {result:?}"),
        }
        controller.abort(None);
        let error = tokio::time::timeout(TIMEOUT, &mut execution)
            .await
            .unwrap()
            .unwrap_err();
        assert_eq!(error.message, "Operation aborted");
        let before = operations.events.lock().unwrap().clone();
        operations.release.notify_one();
        tokio::time::timeout(TIMEOUT, operations.finished.notified())
            .await
            .unwrap();
        tokio::task::yield_now().await;
        let after = operations.events.lock().unwrap().clone();
        if gate_exists {
            assert_eq!(before, ["exists started"]);
            assert_eq!(after, ["exists started", "exists finished"]);
        } else {
            assert_eq!(before, ["exists started", "exists finished", "glob started"]);
            assert_eq!(
                after,
                ["exists started", "exists finished", "glob started", "glob finished"]
            );
        }
    }
}

#[test]
fn find_fd_anchors_lowercase_patterns_at_glob_escaped_search_root() {
    let root = tempfile::tempdir().unwrap();
    let search = root.path().join("search[meta]*");
    let nested = search.join("SRC");
    std::fs::create_dir_all(&nested).unwrap();
    std::fs::write(nested.join("FILE.TXT"), "x").unwrap();
    let tool = FindTool::new(root.path().to_str().unwrap());
    let result = execute(
        &tool,
        json!({"path":"search[meta]*","pattern":"././src/*.txt","limit":1}),
    )
    .unwrap();
    assert_eq!(text(&result), "SRC/FILE.TXT");
    assert_eq!(result.details, None);
}

#[test]
fn find_custom_combined_caps_keep_warning_order_and_metadata() {
    let paths = (0..650)
        .map(|index| JsString::from(format!("{index:03}-{}", "x".repeat(20))))
        .collect();
    let tool = custom_tool(paths, 601.0);
    let result = execute(&tool, json!({"pattern":"*","limit":600.9})).unwrap();
    let output = text(&result).to_utf8().unwrap();
    assert!(
        output.ends_with(
            "\n\n[600 results limit reached. Use limit=1200 for more, or refine pattern. 10.0KB limit reached]"
        ),
        "unexpected warning: {:?}",
        output.lines().last()
    );
    let details = result.details.unwrap();
    assert_eq!(details["resultLimitReached"], json!(600));
    let truncation = &details["truncation"];
    assert_eq!(truncation["truncated"], json!(true));
    assert_eq!(truncation["totalLines"], json!(600));
    assert_eq!(truncation["totalBytes"], json!(14999));
    assert_eq!(truncation["maxBytes"], json!(10240));
    assert_eq!(truncation["outputLines"], json!(409));
    assert_eq!(truncation["outputBytes"], json!(10224));
}

#[cfg(unix)]
fn isolated_find_fixture(test_name: &str, script: Option<&str>) -> Option<std::path::PathBuf> {
    const FIXTURE_ROOT: &str = "PI_FIND_FIXTURE_ROOT";
    if let Some(root) = std::env::var_os(FIXTURE_ROOT) {
        return Some(root.into());
    }
    let root = tempfile::tempdir().unwrap();
    let bin = root.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    if let Some(script) = script {
        crate::shared_executable_script::write_executable_script(&bin.join("fd"), script);
    }
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", &format!("find_tool::{test_name}"), "--nocapture"])
        .env(FIXTURE_ROOT, root.path())
        .env("PATH", &bin)
        .current_dir(root.path())
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "{stdout}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(stdout.contains("1 passed"), "fixture test did not run: {stdout}");
    None
}

#[cfg(unix)]
const FD_RECORDING_SCRIPT: &str = r#"#!/bin/sh
if [ "$1" = --version ]; then exit 0; fi
printf '%s\n' "$@" > "$PI_FIND_FIXTURE_ROOT/argv"
/bin/cat "$PI_FIND_FIXTURE_ROOT/stdout"
"#;

#[cfg(unix)]
#[test]
fn find_fd_probes_extra_result_and_passes_anchored_pattern() {
    let Some(root) = isolated_find_fixture(
        "find_fd_probes_extra_result_and_passes_anchored_pattern",
        Some(FD_RECORDING_SCRIPT),
    ) else {
        return;
    };
    let search = root.join("search[meta]*");
    std::fs::create_dir(&search).unwrap();
    std::fs::write(
        root.join("stdout"),
        format!(
            "{}/one\n{}/two\n{}/three\n",
            search.display(),
            search.display(),
            search.display()
        ),
    )
    .unwrap();
    let tool = FindTool::new(root.to_str().unwrap());
    let result = execute(
        &tool,
        json!({"path":"search[meta]*","pattern":"././src/*.txt","limit":2.9}),
    )
    .unwrap();
    assert_eq!(
        text(&result),
        "one\ntwo\n\n[2 results limit reached. Use limit=4 for more, or refine pattern]"
    );
    assert_eq!(result.details, Some(json!({"resultLimitReached":2})));
    let argv = std::fs::read_to_string(root.join("argv")).unwrap();
    let escaped_pattern = format!("{}/search[[]meta[]][*]/src/*.txt", root.display());
    assert_eq!(
        argv.lines().collect::<Vec<_>>(),
        [
            "--glob",
            "--color=never",
            "--hidden",
            "--exclude",
            ".git",
            "--no-require-git",
            "--max-results",
            "3",
            "--full-path",
            "--ignore-case",
            "--",
            &escaped_pattern,
            search.to_str().unwrap()
        ]
    );
}

#[cfg(unix)]
#[test]
fn find_fd_decodes_line_endings_and_invalid_bytes_without_trimming_names() {
    let Some(root) = isolated_find_fixture(
        "find_fd_decodes_line_endings_and_invalid_bytes_without_trimming_names",
        Some(FD_RECORDING_SCRIPT),
    ) else {
        return;
    };
    let prefix = root.display();
    let mut stdout = format!("{prefix}/one\r{prefix}/ leading trailing \r\n{prefix}/dir/\n{prefix}/bad").into_bytes();
    stdout.extend_from_slice(&[255, b'\r', b'\n']);
    stdout.extend_from_slice(format!("{prefix}/last").as_bytes());
    std::fs::write(root.join("stdout"), stdout).unwrap();
    let tool = FindTool::new(root.to_str().unwrap());
    let result = execute(&tool, json!({"pattern":"*"})).unwrap();
    assert_eq!(text(&result), "one\n leading trailing \ndir/\nbad\u{fffd}\nlast");
    assert_eq!(result.details, None);
}

#[cfg(unix)]
#[test]
fn find_fd_reports_missing_command_and_exec_disappearance() {
    let Some(root) = isolated_find_fixture("find_fd_reports_missing_command_and_exec_disappearance", None) else {
        return;
    };
    let tool = FindTool::new(root.to_str().unwrap());
    assert_eq!(
        execute(&tool, json!({"pattern":"*"})).unwrap_err(),
        "fd is not available on PATH"
    );
    crate::shared_executable_script::write_executable_script(
        &root.join("bin/fd"),
        "#!/bin/sh\n/bin/rm -- \"$0\"\nexit 0\n",
    );
    assert_eq!(
        execute(&tool, json!({"pattern":"*"})).unwrap_err(),
        "Failed to run fd: spawn fd ENOENT"
    );
}

#[cfg(unix)]
#[test]
fn find_rejects_deleted_ambient_cwd() {
    let Some(root) = isolated_find_fixture("find_rejects_deleted_ambient_cwd", None) else {
        return;
    };
    let cwd = root.join("deleted");
    std::fs::create_dir(&cwd).unwrap();
    std::env::set_current_dir(&cwd).unwrap();
    std::fs::remove_dir(cwd).unwrap();
    let tool = FindTool::with_options(
        ".",
        FindToolOptions {
            operations: Some(Arc::new(GlobOperations {
                results: vec!["relative.txt".into()],
                exists: true,
                expected_limit: Some(1001.0),
            })),
        },
    );
    let result = execute(&tool, json!({"pattern":"*","path":"search"}));
    std::env::set_current_dir(&root).unwrap();
    assert_eq!(
        result.unwrap_err(),
        "ENOENT: process.cwd failed with error no such file or directory, the current working directory was likely removed without changing the working directory, uv_cwd"
    );
}

#[cfg(unix)]
async fn wait_for_find_fixture_file(path: &std::path::Path) {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    while !path.exists() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "fixture did not create {}",
            path.display()
        );
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
}

#[cfg(unix)]
const FD_ABORT_SCRIPT: &str = r#"#!/bin/sh
root=$PI_FIND_FIXTURE_ROOT
if [ "$1" = --version ]; then
    printf probed > "$root/version"
    exit 0
fi
# Rename so the polling test never reads the created-but-unwritten marker.
trap 'printf received > "$root/sigterm.tmp"; /bin/mv "$root/sigterm.tmp" "$root/sigterm"; exit 0' TERM
printf '%s' "$$" > "$root/pid"
if [ -f "$root/closed" ]; then exec 1>&- 2>&-; fi
printf ready > "$root/ready"
# A deadline gives the fixture a finite lifetime even if its test panics.
count=0
while [ "$count" -lt 500 ]; do
    /bin/sleep 0.02
    count=$((count + 1))
done
"#;

#[cfg(unix)]
#[tokio::test]
async fn find_fd_abort_sends_sigterm_with_open_or_closed_streams() {
    use pi_js_compat::abort::AbortController;
    let Some(root) = isolated_find_fixture(
        "find_fd_abort_sends_sigterm_with_open_or_closed_streams",
        Some(FD_ABORT_SCRIPT),
    ) else {
        return;
    };
    let tool = FindTool::new(root.to_str().unwrap());
    for closed in [false, true] {
        if closed {
            std::fs::write(root.join("closed"), "closed").unwrap();
        }
        let controller = AbortController::new();
        let mut execution = tool.execute(
            "call".into(),
            json!({"pattern":"*"}),
            Some(controller.signal()),
            Arc::new(|_| Ok(())),
            None,
        );
        let ready = root.join("ready");
        tokio::select! {
            () = wait_for_find_fixture_file(&ready) => {},
            result = &mut execution => panic!("settled before child started: {result:?}"),
        }
        controller.abort(None);
        let error = tokio::time::timeout(std::time::Duration::from_secs(5), &mut execution)
            .await
            .unwrap()
            .unwrap_err();
        assert_eq!(error.message, "Operation aborted");
        wait_for_find_fixture_file(&root.join("sigterm")).await;
        assert_eq!(std::fs::read_to_string(root.join("sigterm")).unwrap(), "received");
        let pid = std::fs::read_to_string(root.join("pid")).unwrap();
        let proc_path = std::path::PathBuf::from(format!("/proc/{pid}"));
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        while proc_path.exists() {
            assert!(tokio::time::Instant::now() < deadline, "fd was not reaped");
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        std::fs::remove_file(root.join("ready")).unwrap();
        std::fs::remove_file(root.join("sigterm")).unwrap();
    }
}

#[cfg(unix)]
#[test]
fn find_abort_during_git_discovery_does_not_start_fd() {
    use pi_js_compat::abort::AbortController;
    let Some(root) = isolated_find_fixture(
        "find_abort_during_git_discovery_does_not_start_fd",
        Some(FD_ABORT_SCRIPT),
    ) else {
        return;
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .max_blocking_threads(1)
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let (release, wait) = std::sync::mpsc::channel::<()>();
        let entered = Arc::new(tokio::sync::Notify::new());
        let blocked = tokio::task::spawn_blocking({
            let entered = entered.clone();
            move || {
                entered.notify_one();
                let _ = wait.recv();
            }
        });
        entered.notified().await;
        let controller = AbortController::new();
        let tool = FindTool::new(root.to_str().unwrap());
        let mut execution = tool.execute(
            "call".into(),
            json!({"pattern":"*"}),
            Some(controller.signal()),
            Arc::new(|_| Ok(())),
            None,
        );
        let version = root.join("version");
        tokio::select! {
            () = wait_for_find_fixture_file(&version) => {},
            result = &mut execution => panic!("settled during blocked git discovery: {result:?}"),
        }
        assert!(!root.join("ready").exists());
        controller.abort(None);
        let error = tokio::time::timeout(std::time::Duration::from_secs(5), &mut execution)
            .await
            .unwrap()
            .unwrap_err();
        assert_eq!(error.message, "Operation aborted");
        release.send(()).unwrap();
        blocked.await.unwrap();
        // Let the single blocking thread service the ancestry checks before testing absence.
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        assert!(!root.join("pid").exists(), "fd started after cancellation");
    });
}

#[cfg(unix)]
#[test]
fn find_fd_drains_stdout_until_eof_after_parent_exits() {
    let script = r#"#!/bin/sh
if [ "$1" = --version ]; then exit 0; fi
(/bin/sleep 0.05; printf '%s/after-parent\n' "$PI_FIND_FIXTURE_ROOT") &
exit 0
"#;
    let Some(root) = isolated_find_fixture("find_fd_drains_stdout_until_eof_after_parent_exits", Some(script)) else {
        return;
    };
    let tool = FindTool::new(root.to_str().unwrap());
    let result = execute(&tool, json!({"pattern":"*"})).unwrap();
    assert_eq!(text(&result), "after-parent");
    assert_eq!(result.details, None);
}

#[cfg(unix)]
#[test]
fn find_fd_rejects_nul_in_pattern_before_spawning() {
    let Some(root) = isolated_find_fixture(
        "find_fd_rejects_nul_in_pattern_before_spawning",
        Some(FD_RECORDING_SCRIPT),
    ) else {
        return;
    };
    let tool = FindTool::new(root.to_str().unwrap());
    let pattern = JsString::from("bad\0") + JsString::from_utf16(vec![0xd800]);
    let args = json!({"pattern":pattern});
    let error = execute(&tool, args).unwrap_err();
    assert_eq!(
        error,
        "The argument 'args[9]' must be a string without null bytes. Received 'bad\\x00\\ud800'"
    );
    assert!(!root.join("argv").exists());
}

#[cfg(unix)]
#[test]
fn find_fd_combined_caps_emit_refinement_then_byte_warning() {
    let Some(root) = isolated_find_fixture(
        "find_fd_combined_caps_emit_refinement_then_byte_warning",
        Some(FD_RECORDING_SCRIPT),
    ) else {
        return;
    };
    let paths: String = (0..650)
        .map(|index| format!("{}/{index:03}-{}\n", root.display(), "x".repeat(20)))
        .collect();
    std::fs::write(root.join("stdout"), paths).unwrap();
    let tool = FindTool::new(root.to_str().unwrap());
    let result = execute(&tool, json!({"pattern":"*","limit":600.9})).unwrap();
    let output = text(&result).to_utf8().unwrap();
    assert_eq!(
        output.lines().last().unwrap(),
        "[600 results limit reached. Use limit=1200 for more, or refine pattern. 10.0KB limit reached]"
    );
    let details = result.details.unwrap();
    assert_eq!(details["resultLimitReached"], json!(600));
    assert_eq!(details["truncation"]["truncated"], json!(true));
    assert_eq!(details["truncation"]["outputLines"], json!(409));
}

#[cfg(unix)]
#[test]
fn find_fd_preserves_stdout_on_failure_and_trims_stderr_with_js_whitespace() {
    let script = r#"#!/bin/sh
if [ "$1" = --version ]; then exit 0; fi
/bin/cat "$PI_FIND_FIXTURE_ROOT/stdout"
/bin/cat "$PI_FIND_FIXTURE_ROOT/stderr" >&2
exit 7
"#;
    let Some(root) = isolated_find_fixture(
        "find_fd_preserves_stdout_on_failure_and_trims_stderr_with_js_whitespace",
        Some(script),
    ) else {
        return;
    };
    let mut stderr = "\u{feff}\u{a0}\t\u{85}failure ".as_bytes().to_vec();
    stderr.extend_from_slice(&[0xff]);
    stderr.extend_from_slice("\u{85}\r\n\u{a0}".as_bytes());
    std::fs::write(root.join("stderr"), stderr).unwrap();
    std::fs::write(root.join("stdout"), b"").unwrap();
    let tool = FindTool::new(root.to_str().unwrap());
    assert_eq!(
        execute(&tool, json!({"pattern":"*"})).unwrap_err(),
        "\u{85}failure �\u{85}"
    );
    std::fs::write(root.join("stdout"), format!("{}/valid\r", root.display())).unwrap();
    assert_eq!(text(&execute(&tool, json!({"pattern":"*"})).unwrap()), "valid");
    std::fs::write(root.join("stdout"), b"").unwrap();
    std::fs::write(root.join("stderr"), "\u{feff}\u{a0}\r\n").unwrap();
    assert_eq!(
        execute(&tool, json!({"pattern":"*"})).unwrap_err(),
        "fd exited with code 7"
    );
}
