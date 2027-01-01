use super::*;

#[test]
fn the_model_text_has_the_output_without_the_source() {
    let result = CanonicalPyrunEvalResult {
        result_type: "completed".into(),
        executed: Some("print(1)".into()),
        console: Some(vec![CanonicalPyrunConsoleEntry::Text("out".into())]),
        error: None,
        value: Some(json!("done")),
        approval: None,
        raw: None,
    };
    let silent = CanonicalPyrunEvalResult {
        console: None,
        value: None,
        ..result.clone()
    };
    let formatted = format_canonical_pyrun_eval_result(result);
    assert_eq!(
        formatted.content,
        vec![TextOrImageContent::Text(TextContent::new("out\ndone"))]
    );
    assert_eq!(formatted.is_error, Some(false));
    assert_eq!(formatted.details.unwrap()["executed"], json!("print(1)"));
    assert_eq!(
        format_canonical_pyrun_eval_result(silent).content,
        vec![TextOrImageContent::Text(TextContent::new("(no output)"))]
    );
}

#[test]
fn error_results_keep_a_single_error_prefix() {
    for (error, expected) in [
        ("Error: boom", "Error: boom"),
        ("socket closed", "Error: socket closed"),
    ] {
        let result = CanonicalPyrunEvalResult {
            result_type: "error".into(),
            executed: None,
            console: None,
            error: Some(error.into()),
            value: None,
            approval: None,
            raw: None,
        };
        assert_eq!(
            pi_coding_agent::bundled_extensions::pyrun::eval_tool::format_tool_text(&result),
            expected
        );
    }
}

#[tokio::test]
async fn pyrun_exports_current_session_context() {
    let harness = harness().await;
    let context = harness.runner.create_context();
    let session_id = context.session_manager().unwrap().get_session_id();
    let tool = harness
        .runner
        .get_tool_definition("pyrun_eval")
        .expect("installed Pyrun runner");
    let result = (tool.execute)(
        "pyrun-context".into(),
        json!({"code": "import os\nprint(os.getenv('PI_SESSION_ID'), os.getenv('PI_TOOL'))"}),
        None,
        None,
        Some(context),
    )
    .await
    .unwrap();
    assert!(result.is_error != Some(true), "{:?}", result.content);
    let expected = session_id + " pyrun";
    assert!(
        result
            .content
            .iter()
            .any(|part| matches!(part, TextOrImageContent::Text(text) if text.text.contains(&expected))),
        "{:?}",
        result.content,
    );
}

#[tokio::test]
async fn registers_pyrun_eval_with_the_canonical_schema() {
    let harness = harness().await;
    let tool = harness.runner.get_tool_definition("pyrun_eval").expect("tool");
    assert_eq!(tool.label, "Pyrun Eval");
    assert_eq!(tool.approval_required, Some(true));
    assert_eq!(
        tool.prompt_snippet.as_ref(),
        Some(&JsString::from(
            "Evaluate Python through the canonical Pyrun JSONL runtime adapter"
        ))
    );
    let guidelines = tool.prompt_guidelines.as_ref().unwrap();
    assert_eq!(guidelines.len(), 17);
    assert!(guidelines.iter().any(|line| {
        line == "Use Pyrun helpers directly: host, fs, cli, run, http, rg, fd, sqlite, kubectl, tools, text, seq, obj, and hr. json, Path, os, re, sys, time, collections, hashlib and difflib are preloaded; import other modules."
    }));
    assert!(guidelines.iter().any(|line| {
        line == "Each pyrun_eval runs in its own Python process, which ends with the call. Keep state that a later call needs in a file."
    }));
    assert!(tool.parameters["properties"].get("code").is_some());
    assert!(tool.parameters["properties"].get("session_id").is_none());
    assert_eq!(tool.parameters["required"], serde_json::json!(["code"]));
}

#[tokio::test]
async fn dispatches_builtin_pi_requests() {
    let harness = harness().await;
    let dispatcher = Arc::clone(&harness.dispatcher);
    let ctx = harness.runner.create_context();
    let result = dispatcher(
        PiRequest {
            method: "tools.call".into(),
            params: json!({"name": "read", "params": {"path": "x"}}),
        },
        ctx.clone(),
        None,
        Some("call-1".into()),
    )
    .await
    .unwrap()
    .expect("handled");
    assert_eq!(result["content"][0]["text"], json!("tool-output"));
    assert_eq!(
        harness.records.lock().unwrap().calls,
        vec![("read".into(), json!({"path": "x"}))]
    );

    assert_builtin_command_dispatch(&dispatcher, &ctx).await;
    let result = dispatcher(
        PiRequest {
            method: "compact".into(),
            params: json!({"customInstructions": "short"}),
        },
        ctx.clone(),
        None,
        None,
    )
    .await
    .unwrap()
    .expect("handled");
    assert_eq!(result, json!({"started": true}));
    assert!(harness.compacted.load(Ordering::SeqCst));

    let result = dispatcher(
        PiRequest {
            method: "messages.enqueue".into(),
            params: json!({"message": "hello", "deliverAs": "followUp"}),
        },
        ctx.clone(),
        None,
        None,
    )
    .await
    .unwrap()
    .expect("handled");
    assert_eq!(result, json!({"enqueued": true}));
    assert_eq!(
        harness.records.lock().unwrap().user_messages,
        vec![UserMessageContent::Text("hello".into())]
    );

    let result = dispatcher(
        PiRequest {
            method: "restart".into(),
            params: json!("notice"),
        },
        ctx.clone(),
        None,
        None,
    )
    .await
    .unwrap()
    .expect("handled");
    assert_eq!(result, json!({"started": true}));
    assert!(harness.restarted.load(Ordering::SeqCst));

    let error = dispatcher(
        PiRequest {
            method: "unknown.method".into(),
            params: json!({}),
        },
        ctx,
        None,
        None,
    )
    .await
    .unwrap_err();
    assert_eq!(error.to_string(), "Pi capability is unavailable: unknown.method");
}

/// `pi.sessions.resume` hands the runtime the pyrun_eval result to record in the outgoing
/// transcript when the switch commits (Supervisor answer to an ask_questions request, 2026-12-07).
#[tokio::test]
async fn sessions_resume_passes_the_eval_result_for_the_outgoing_transcript() {
    use pi_coding_agent::core::extensions::types::{
        ExtensionCommandContextActions, SessionTransitionResult, SwitchSessionOptions,
    };
    let mut harness = harness().await;
    let cwd = harness.runner.create_context().cwd().unwrap();
    let target = format!("{}/target.jsonl", js_json::encode_node_utf8(&cwd));
    std::fs::write(
        &target,
        "{\"type\":\"session\",\"version\":3,\"id\":\"target-id\",\"timestamp\":\"2025-01-01T00:00:00.000Z\",\"cwd\":\"/tmp\"}\n",
    )
    .unwrap();
    let recorded: Arc<Mutex<Option<SwitchSessionOptions>>> = Arc::new(Mutex::new(None));
    let record = Arc::clone(&recorded);
    harness
        .runner
        .bind_command_context(Some(ExtensionCommandContextActions {
            show_approval_selector: Arc::new(|| Ok(())),
            show_sandbox_selector: Arc::new(|| Ok(())),
            wait_for_idle: Arc::new(|| Box::pin(async {})),
            new_session: Arc::new(|_| Box::pin(async { Ok(SessionTransitionResult { cancelled: false }) })),
            fork: Arc::new(|_, _| Box::pin(async { Ok(SessionTransitionResult { cancelled: false }) })),
            navigate_tree: Arc::new(|_, _| Box::pin(async { Ok(SessionTransitionResult { cancelled: false }) })),
            switch_session: Arc::new(move |_, options| {
                *record.lock().unwrap() = options;
                Box::pin(async { Ok(SessionTransitionResult { cancelled: false }) })
            }),
            reload: Arc::new(|| Box::pin(async { Ok(()) })),
            restart: Arc::new(|_| Box::pin(async { Ok(()) })),
        }));
    let dispatcher = Arc::clone(&harness.dispatcher);
    let result = dispatcher(
        PiRequest {
            method: "sessions.resume".into(),
            params: json!({"path": "target.jsonl"}),
        },
        harness.runner.create_context(),
        None,
        Some("eval-call".into()),
    )
    .await
    .unwrap()
    .expect("handled");
    assert_eq!(result, json!({"cancelled": false, "resumed": true}));

    let options = recorded.lock().unwrap().take().expect("switch options");
    let message = options
        .source_tool_result
        .expect("eval result for the outgoing transcript");
    assert_eq!(message.tool_call_id, "eval-call");
    assert_eq!(message.tool_name, "pyrun_eval");
    assert!(!message.is_error);
    let TextOrImageContent::Text(text) = &message.content[0] else {
        panic!("text result");
    };
    assert_eq!(
        text.text,
        format!("Switched to session {target}. Later output of this evaluation is not recorded here.")
    );
}

#[test]
fn validates_dispatch_parameters_like_the_source() {
    let harness = futures_lite_block_on(harness());
    let dispatcher = Arc::clone(&harness.dispatcher);
    let ctx = harness.runner.create_context();
    let error = futures_lite_block_on(dispatcher(
        PiRequest {
            method: "tools.call".into(),
            params: json!({"name": "  "}),
        },
        ctx.clone(),
        None,
        None,
    ))
    .unwrap_err();
    assert_eq!(error.to_string(), "pi.tools.call requires a non-empty tool name");

    let error = futures_lite_block_on(dispatcher(
        PiRequest {
            method: "models.set".into(),
            params: json!({"provider": "p", "id": "i", "thinkingLevel": "nope"}),
        },
        ctx,
        None,
        None,
    ))
    .unwrap_err();
    assert_eq!(
        error.to_string(),
        "pi.models.set thinkingLevel must be off, minimal, low, medium, high, xhigh, max, or ultra"
    );
}

#[test]
fn tool_definition_prepares_a_uuidv7_agent_id() {
    let evaluate: pi_coding_agent::bundled_extensions::pyrun::index::PyrunEvaluate = Arc::new(|_, _, _, _, _| {
        Box::pin(async {
            Ok(AgentToolResult {
                content: Vec::new(),
                details: None,
                is_error: None,
                terminate: None,
            })
        })
    });
    let tool = create_pyrun_tool_definition(evaluate, Default::default());
    let prepared = futures_lite_block_on((tool.prepare_execution.as_ref().unwrap())(
        "call".into(),
        None,
        Some(futures_lite_block_on(harness()).runner.create_context()),
    ))
    .unwrap()
    .unwrap();
    assert!(!prepared.agent_id.is_empty());
}

/// 242 calls in three days ran completely and then failed with "name 'PY' is not defined" (2027-01-01).
#[tokio::test]
async fn a_leftover_heredoc_end_line_is_not_evaluated() {
    let evaluate: pi_coding_agent::bundled_extensions::pyrun::index::PyrunEvaluate = Arc::new(|params, _, _, _, _| {
        Box::pin(async move {
            Ok(AgentToolResult {
                content: Vec::new(),
                details: Some(Value::String(params.code)),
                is_error: None,
                terminate: None,
            })
        })
    });
    let tool = create_pyrun_tool_definition(evaluate, Default::default());
    for (code, evaluated) in [
        ("print(1)\nPY", "print(1)"),
        ("print(1)\nEOF\n", "print(1)"),
        ("print(1)\nCOPY\n", "print(1)\nCOPY\n"),
        ("if x:\n    PY", "if x:\n    PY"),
        ("print(1)\n\n", "print(1)\n\n"),
    ] {
        let context = harness().await.runner.create_context();
        let result = (tool.execute)("call".into(), json!({"code": code}), None, None, Some(context))
            .await
            .unwrap();
        assert_eq!(result.details, Some(json!(evaluated)), "{code:?}");
    }
}

#[tokio::test]
async fn pi_request_undefined_and_null_results_match_typescript_wire_format() {
    let dir = temp_dir("pi-request-null");
    write_runner(
        &dir,
        "fake-pyrun",
        r#"
import json, sys
sys.stdin.readline()
print(json.dumps({"type": "pi_request", "id": 1, "method": "first", "params": {}}), flush=True)
first = json.loads(sys.stdin.readline())
print(json.dumps({"type": "pi_request", "id": 2, "method": "second", "params": {}}), flush=True)
second = json.loads(sys.stdin.readline())
print(json.dumps({"type": "completed", "executed": "x", "value": {"first": first, "second": second}}), flush=True)
"#,
    );
    let runner = runner_for(&dir);
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let handler = Arc::new(move |_request: PiRequest| {
        let calls = Arc::clone(&calls);
        Box::pin(async move {
            let call = calls.fetch_add(1, Ordering::SeqCst);
            if call == 0 { Ok(None) } else { Ok(Some(Value::Null)) }
        })
            as pi_coding_agent::core::extensions::types::BoxFuture<
                'static,
                Result<Option<Value>, pi_coding_agent::core::extensions::types::HandlerError>,
            >
    });
    let result = runner.evaluate(params("x"), None, None, Some(handler)).await.unwrap();
    assert_eq!(
        result.value,
        Some(json!({"first": {"id": 1}, "second": {"id": 2, "result": null}})),
        "undefined omits the result key; null keeps it"
    );
}

#[tokio::test]
async fn custom_pi_request_handlers_treat_null_as_handled() {
    let harness = harness().await;
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let first_calls = Arc::clone(&calls);
    let first: pi_coding_agent::bundled_extensions::pyrun::eval_tool::PyrunPiRequestDispatcher =
        Arc::new(move |_request, _ctx, _signal, _tool_call_id| {
            first_calls.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Ok(None) })
                as pi_coding_agent::core::extensions::types::BoxFuture<
                    'static,
                    Result<Option<Value>, pi_coding_agent::core::extensions::types::HandlerError>,
                >
        });
    let second_calls = Arc::clone(&calls);
    let second: pi_coding_agent::bundled_extensions::pyrun::eval_tool::PyrunPiRequestDispatcher =
        Arc::new(move |_request, _ctx, _signal, _tool_call_id| {
            second_calls.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Ok(Some(Value::Null)) })
                as pi_coding_agent::core::extensions::types::BoxFuture<
                    'static,
                    Result<Option<Value>, pi_coding_agent::core::extensions::types::HandlerError>,
                >
        });
    let dispatcher = create_pyrun_pi_dispatcher(
        &harness.api,
        &PyrunExtensionOptions {
            pi_request_handlers: vec![first, second]
                .into_iter()
                .map(
                    |dispatch| pi_coding_agent::bundled_extensions::pyrun::index::PyrunPiRequestHandler {
                        dispatch,
                        dispose: None,
                    },
                )
                .collect(),
            ..Default::default()
        },
    );
    let ctx = harness.runner.create_context();
    let result = dispatcher(
        PiRequest {
            method: "custom.method".into(),
            params: json!({}),
        },
        ctx,
        None,
        None,
    )
    .await
    .unwrap();
    assert_eq!(result, Some(Value::Null), "null is a handled result");
    assert_eq!(
        calls.load(Ordering::SeqCst),
        2,
        "undefined falls through to the next handler"
    );
}
