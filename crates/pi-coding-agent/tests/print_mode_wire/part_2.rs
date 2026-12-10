use super::*;

#[test]
fn print_text_preserves_public_signed_narration_without_printing_private_thinking() {
    let signature = "Eg0KC0IJbmFycmF0aW9u";
    let raw = JsString::from(" public ") + JsString::from_utf16(vec![0xd800]) + " \n";
    let end = pi_js_compat::js_json!({"type":"toolCall","id":"narration-end","name":"end_turn","arguments":{"reason":"done"}});
    let public = pi_js_compat::js_json!({"type":"thinking","thinking":raw,"thinkingSignature":signature});
    for content in [
        pi_js_compat::js_json!([public.clone(), end.clone()]),
        pi_js_compat::js_json!([{"type":"thinking","thinking":"DO NOT PRINT","thinkingSignature":"private"}, public, {"type":"text","text":"tail"}, {"type":"text","text":""}, end]),
    ] {
        let outcome = Fixture::new().run("print-text", &["hello"], pi_js_compat::js_json!([{"content":content}]));
        assert_eq!(outcome.1, 0);
        assert!(outcome.0.join("\n").contains("public"));
        assert!(!outcome.0.join("\n").contains("DO NOT PRINT"));
    }
}

#[test]
fn print_json_streams_every_event_and_the_session_header() {
    let fixture = Fixture::new();
    let outcome = fixture.run(
        "print-json",
        &["hello"],
        json!([{"text": "Hello there", "endTurn": "greeted", "toolId": "call-1"}]),
    );
    assert_output(
        &fixture,
        "print_json_streams_every_event_and_the_session_header",
        "print-json",
        &outcome,
        0,
        "",
    );
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&outcome.0[0]).unwrap()["type"],
        "session"
    );
    assert!(outcome.0.iter().any(|line| line.contains(r#""type":"agent_end""#)));
}

#[test]
fn print_text_reports_truncated_responses_with_and_without_visible_text() {
    let cases = [
        json!([{"text":"partial answer","stopReason":"length"}]),
        json!([{"content":[{"type":"thinking","thinking":"private reasoning"}],"stopReason":"length"}]),
    ];
    for (index, responses) in cases.into_iter().enumerate() {
        let fixture = Fixture::new();
        let outcome = ModeHarness::spawn_rust(
            &fixture.rust_env("print-text", &["question"], responses),
            Path::new(&fixture.cwd),
        )
        .finish();
        assert_eq!(outcome.1, 1, "case {index}: {:?}", outcome);
        assert!(
            outcome
                .2
                .contains("Response was truncated: the model reached its output token limit."),
            "case {index}: {:?}",
            outcome
        );
        let stdout = outcome.0.join("\n");
        if index == 0 {
            assert!(stdout.contains("partial answer"), "{stdout}");
        } else {
            assert!(!stdout.contains("private reasoning"), "{stdout}");
        }
    }
}

#[test]
fn print_json_returns_nonzero_for_an_error_before_a_trailing_custom_message() {
    let fixture = Fixture::new();
    let mut assistant = pi_ai::types::AssistantMessage::empty("faux", "faux", "faux-1", 0.0);
    assistant.stop_reason = pi_ai::types::StopReason::Error;
    assistant.error_message = Some("provider failure".into());
    let initial_messages = json!([
        {"role":"user","content":"question","timestamp":1},
        serde_json::to_value(assistant).unwrap(),
        {"role":"custom","customType":"test-note","content":"turn finished","display":true,"timestamp":2}
    ]);
    let outcome = ModeHarness::spawn_rust(
        &fixture.rust_env("print-json", &[], json!([{"initialMessages":initial_messages}])),
        Path::new(&fixture.cwd),
    )
    .finish();

    assert_eq!(outcome.1, 1, "{:?}", outcome);
    assert!(outcome.2.contains("provider failure"), "{:?}", outcome);
    assert_eq!(outcome.0.len(), 1, "{:?}", outcome);
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&outcome.0[0]).unwrap()["type"],
        "session"
    );
    golden(
        &fixture,
        "print_json_returns_nonzero_for_an_error_before_a_trailing_custom_message",
        &outcome,
    );
}

#[test]
fn print_json_returns_nonzero_for_an_aborted_assistant_message() {
    let fixture = Fixture::new();
    let mut assistant = pi_ai::types::AssistantMessage::empty("faux", "faux", "faux-1", 0.0);
    assistant.stop_reason = pi_ai::types::StopReason::Aborted;
    assistant.error_message = Some("fixture provider failure".into());
    let outcome = ModeHarness::spawn_rust(
        &fixture.rust_env(
            "print-json",
            &[],
            json!([{"initialMessages":[serde_json::to_value(assistant).unwrap()]}]),
        ),
        Path::new(&fixture.cwd),
    )
    .finish();

    assert_eq!(outcome.1, 1, "{:?}", outcome);
    assert!(outcome.2.contains("fixture provider failure"), "{:?}", outcome);
    assert_eq!(outcome.0.len(), 1, "{:?}", outcome);
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&outcome.0[0]).unwrap()["type"],
        "session"
    );
    golden(
        &fixture,
        "print_json_returns_nonzero_for_an_aborted_assistant_message",
        &outcome,
    );
}

#[test]
fn print_json_does_not_fail_on_a_truncated_assistant_message() {
    let fixture = Fixture::new();
    let outcome = ModeHarness::spawn_rust(
        &fixture.rust_env(
            "print-json",
            &["question"],
            json!([{"text":"partial answer","stopReason":"length"}]),
        ),
        Path::new(&fixture.cwd),
    )
    .finish();

    assert_eq!(outcome.1, 0, "{:?}", outcome);
    assert!(outcome.2.is_empty(), "{:?}", outcome);
    let events: Vec<serde_json::Value> = outcome
        .0
        .iter()
        .map(|line| serde_json::from_str(line).expect("print JSON line"))
        .collect();
    assert!(
        events.iter().any(|event| event["message"]["stopReason"] == "length"),
        "{:?}",
        events
    );
    golden(
        &fixture,
        "print_json_does_not_fail_on_a_truncated_assistant_message",
        &outcome,
    );
}

#[test]
fn print_json_streams_session_start_and_shutdown_entries() {
    let fixture = Fixture::new();
    let outcome = ModeHarness::spawn_rust(
        &fixture.rust_env(
            "print-json",
            &["/print-rebind-probe"],
            json!([{"printFixture":{"rebindProbe":true,"sessionStartEntries":true,"shutdownEntry":true}}]),
        ),
        Path::new(&fixture.cwd),
    )
    .finish();

    assert_eq!(outcome.1, 0, "{}", outcome.2);
    let start_trace = std::fs::read_to_string(Path::new(&fixture.rust_state).join("print-session-starts.jsonl"))
        .expect("session-start fixture hook trace");
    assert_eq!(start_trace.lines().collect::<Vec<_>>(), ["startup", "new"]);
    let shutdown_trace = std::fs::read_to_string(Path::new(&fixture.rust_state).join("print-session-shutdown.jsonl"))
        .expect("session-shutdown fixture hook trace");
    assert_eq!(shutdown_trace.lines().collect::<Vec<_>>(), ["shutdown", "shutdown"]);
    let events: Vec<serde_json::Value> = outcome
        .0
        .iter()
        .map(|line| serde_json::from_str(line).expect("print JSON line"))
        .collect();
    let start_markers: Vec<&str> = events
        .iter()
        .filter(|event| event["type"] == "entry_appended" && event["entry"]["customType"] == "start-marker")
        .map(|event| event["entry"]["data"].as_str().expect("start reason"))
        .collect();
    assert_eq!(
        start_markers,
        ["startup", "new"],
        "events={events:#?}; stderr={}",
        outcome.2
    );
    let shutdown_markers = events
        .iter()
        .filter(|event| event["type"] == "entry_appended" && event["entry"]["customType"] == "shutdown-marker")
        .count();
    assert_eq!(shutdown_markers, 2, "{events:#?}");
    golden(
        &fixture,
        "print_json_streams_session_start_and_shutdown_entries",
        &outcome,
    );
}

#[test]
fn print_runtime_diagnostics_report_only_unreported_messages_across_rebinds() {
    let fixture = Fixture::new();
    let responses = json!([{"printFixture":{"rebindProbe":true}}]);
    let initial = json!([
        {"type":"error","message":"startup failure"},
        {"type":"warning","message":"startup warning"},
        {"type":"warning","message":"startup warning"}
    ])
    .to_string();
    let replacement = json!([
        {"type":"warning","message":"startup warning"},
        {"type":"info","message":"replacement info"}
    ])
    .to_string();
    let mut rust_env = fixture.rust_env("print-json", &["/print-rebind-probe"], responses);
    {
        let env = &mut rust_env;
        env.push(("PI_HARNESS_RUNTIME_DIAGNOSTICS", initial));
        env.push(("PI_HARNESS_REPLACEMENT_DIAGNOSTICS", replacement));
        env.push(("NO_COLOR", "1".into()));
    }

    let native = ModeHarness::spawn_rust(&rust_env, Path::new(&fixture.cwd)).finish();

    assert_eq!(native.1, 0, "native stderr: {}", native.2);
    assert_eq!(
        native.2,
        "Error: startup failure\nWarning: startup warning\nreplacement info\n"
    );
    golden(
        &fixture,
        "print_runtime_diagnostics_report_only_unreported_messages_across_rebinds",
        &native,
    );
}

#[test]
fn image_properties_cross_session_append_and_reload() {
    let root = tempfile::tempdir().unwrap();
    let directory = JsString::from(root.path().to_str().unwrap());
    let mut native = SessionManager::create(&directory, Some(&directory), None).unwrap();
    let assistant = AssistantMessage::empty("openai-completions", "openai", "fixture", 2.0);
    native.append_message(js_json::from_value(&message()).unwrap()).unwrap();
    native.append_message(AgentMessage::from(assistant)).unwrap();
    native.persist_for_recovery().unwrap();
    let path = native.get_session_file().unwrap().clone();
    drop(native);
    let mut native = SessionManager::open(&path, Some(&directory), None).unwrap();
    assert_eq!(
        image_wire(&js_json::to_value(&native.build_session_context().messages[0]).unwrap()),
        IMAGE
    );
    native.append_message(js_json::from_value(&message()).unwrap()).unwrap();
    drop(native);
    let mut native = SessionManager::open(&path, Some(&directory), None).unwrap();
    assert_eq!(
        image_wire(&js_json::to_value(&native.build_session_context().messages[2]).unwrap()),
        IMAGE
    );
    native.append_message(js_json::from_value(&message()).unwrap()).unwrap();
    drop(native);
    let reopened = SessionManager::open(&path, Some(&directory), None).unwrap();
    let messages = reopened.build_session_context().messages;
    assert_eq!(messages.len(), 4);
    for index in [0, 2, 3] {
        assert_eq!(image_wire(&js_json::to_value(&messages[index]).unwrap()), IMAGE);
    }
}

#[test]
fn rpc_prompt_get_messages_keeps_image_unknown_values_and_order() {
    let fixture = Fixture::new();
    let mut rpc = ModeHarness::spawn_rust(
        &fixture.rust_env("rpc", &[], json!([{"text":"ok"}])),
        Path::new(&fixture.cwd),
    );
    rpc.send(&format!(
        r#"{{"id":"image","type":"prompt","message":"look","images":[{IMAGE}]}}"#
    ));
    let response = js_json::parse_lossless(rpc.wait_for_id("image")).unwrap();
    assert_eq!(response["success"], JsValue::Bool(true), "{response:?}");
    rpc.wait_for(|line| line.contains("\"type\":\"agent_end\""));
    rpc.wait_for(|line| line.contains("\"type\":\"agent_settled\""));
    rpc.send(r#"{"id":"messages","type":"get_messages"}"#);
    let response = js_json::parse_lossless(rpc.wait_for_id("messages")).unwrap();
    assert_eq!(response["success"], JsValue::Bool(true), "{response:?}");
    let content = response["data"]["messages"][0]["content"].as_array().unwrap();
    let image = content
        .iter()
        .find(|block| block["type"] == JsValue::String("image".into()))
        .unwrap();
    assert_eq!(js_json::stringify_lossless(image), IMAGE);
    let outcome = rpc.finish();
    assert_eq!(outcome.1, 0, "{}", outcome.2);
    golden(
        &fixture,
        "rpc_prompt_get_messages_keeps_image_unknown_values_and_order",
        &outcome,
    );
}

#[test]
fn persisted_branch_resumes_in_real_rpc_without_inference() {
    check_resumed_branch(false);
    check_resumed_branch(true);
}

#[tokio::test]
async fn rpc_client_decodes_detachment_from_native_server() {
    let (_root, client, log) = start_server().await;
    assert!(!client.detach_running_tool().await.unwrap());
    let result = check_wire(
        &log,
        "detach_running_tool",
        Some("detached"),
        client.detach_running_tool().await,
    );
    result.unwrap();
    let ready = std::sync::Arc::new(tokio::sync::Notify::new());
    let registered = ready.clone();
    let _subscription = client.on_event(move |event| {
        if event["type"]
            .as_string()
            .is_some_and(|kind| kind == "extension_ui_request")
            && event["message"]
                .as_string()
                .is_some_and(|message| message == "ready to detach")
        {
            registered.notify_one();
        }
        Ok(())
    });
    let (prompt, detached) = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        tokio::join!(client.prompt("/rpc-detach-fixture", None), async {
            ready.notified().await;
            client.detach_running_tool().await
        })
    })
    .await
    .unwrap();
    prompt.unwrap();
    assert_eq!(detached.as_ref().ok(), Some(&true));
    check_wire(&log, "detach_running_tool", Some("detached"), detached).unwrap();
    client.stop().await.unwrap();
    assert_rpc_client_response_golden(&log, "detach");
}

#[tokio::test]
async fn rpc_client_export_path_retains_unpaired_units() {
    let (root, client, log) = start_server().await;
    seed_prompt(&client, "export", "persist", "persist").await;
    let path = pi_js_compat::js_json::JsString::from(root.path().to_str().unwrap())
        + "/out-"
        + pi_js_compat::js_json::JsString::from_utf16(vec![0xd800])
        + ".html";
    let exported = client.export_html(Some(path.clone())).await.unwrap();
    assert_eq!(exported.path, path);
    let result = check_wire(&log, "export_html", None, Ok::<_, String>(exported));
    client.stop().await.unwrap();
    result.unwrap();
    assert_rpc_client_response_golden(&log, "export");
}

#[tokio::test]
async fn every_typed_getter_decodes_native_server_responses_without_loss() {
    let mut failures = Vec::new();
    // Main-approved isolation: destructive operations each start from a fresh persisted conversation.
    for scenario in ["read", "new", "compact", "switch", "fork", "clone"] {
        let (root, client, log) = start_server().await;
        macro_rules! check {
            ($command:literal,$field:expr,$call:expr) => {
                if let Err(error) = check_wire(&log, $command, $field, $call.await) {
                    failures.push(format!("{scenario}: {error}"));
                }
            };
        }
        if scenario != "new" {
            seed_prompt(&client, scenario, "first", "x".repeat(2000)).await;
            seed_prompt(&client, scenario, "second", "second").await;
        }
        match scenario {
            "new" => {
                check!("new_session", None, client.new_session(None));
            }
            "compact" => {
                client.set_auto_compaction(true).await.unwrap();
                check!("compact", None, client.compact(None));
            }
            "switch" => {
                let state = client.send(RpcCommandBody::GetState).await.unwrap();
                let path = state["data"]["sessionFile"].as_string().unwrap().clone();
                check!("switch_session", None, client.switch_session(path));
            }
            "fork" => {
                let entries = client
                    .send(RpcCommandBody::GetEntries {
                        since: None,
                        custom_type: None,
                    })
                    .await
                    .unwrap();
                let id = entries["data"]["entries"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|entry| entry["message"]["role"].as_string() == Some(&"user".into()))
                    .unwrap()["id"]
                    .as_string()
                    .unwrap()
                    .clone();
                check!("fork", None, client.fork(id));
            }
            "clone" => {
                check!("clone", None, client.clone_session());
            }
            "read" => {
                check!("get_state", None, client.get_state());
                check!("set_model", None, client.set_model("faux", "faux-1"));
                check!("cycle_model", None, client.cycle_model());
                check!("get_available_models", Some("models"), client.get_available_models());
                check!("cycle_thinking_level", None, client.cycle_thinking_level());
                check!("get_session_stats", None, client.get_session_stats());
                check!("bash", None, client.bash("printf private"));
                check!("get_messages", Some("messages"), client.get_messages());
                check!("get_fork_messages", Some("messages"), client.get_fork_messages());
                check!("get_entries", None, client.get_entries(None));
                check!("get_tree", None, client.get_tree());
                check!(
                    "get_last_assistant_text",
                    Some("text"),
                    client.get_last_assistant_text()
                );
                check!("get_commands", Some("commands"), client.get_commands());
                check!(
                    "export_html",
                    None,
                    client.export_html(Some(root.path().join("out.html").to_str().unwrap().into()))
                );
            }
            _ => unreachable!(),
        }
        client.stop().await.unwrap();
        assert_rpc_client_response_golden(&log, scenario);
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[tokio::test]
async fn clipboard_text_unavailable_wayland_writers() {
    run_matrix(Some("missing-wayland-writer")).await;
    run_matrix(Some("nonexecutable-wayland-writer")).await;
}

#[tokio::test]
async fn clipboard_text_stdout_error() {
    run_matrix(Some("osc-broken-pipe")).await;
}

#[tokio::test]
async fn clipboard_text_execsync_timeout() {
    run_matrix(Some("execsync-whole-call-timeout")).await;
}

#[tokio::test]
async fn clipboard_text_detached_writer_timeout() {
    run_matrix(Some("x11-writer-timeout-xsel")).await;
}
