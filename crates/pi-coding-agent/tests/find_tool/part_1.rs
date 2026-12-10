use super::*;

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
