use super::*;

#[test]
fn rpc_question_timeout_dismisses_the_client_dialog() {
    let mut s = Session::start_with(&[(
        "PI_HARNESS_RPC_FIXTURE",
        r#"{"questionsProbe":true,"questionsTimeout":25}"#,
    )]);
    s.send(r#"{"id":"questions-timeout","type":"prompt","message":"/rpc-questions-fixture"}"#);
    let request = s.event("extension_ui_request");
    assert_eq!(request["method"], "questions");
    let dismiss = s.event("extension_ui_dismiss");
    assert_eq!(dismiss["id"], request["id"]);
    assert_eq!(s.response("questions-timeout")["success"], true);
    assert_eq!(s.report("questions-report.json"), r#"{"answers":{},"cancelled":true}"#);
    s.finish("rpc_question_timeout_dismisses_the_client_dialog");
}

#[test]
fn rpc_ui_overflow_timeout_resolves_promptly() {
    let mut s = Session::start_with(&[("PI_HARNESS_RPC_FIXTURE", r#"{"uiProbe":true,"uiTimeout":2147483648}"#)]);
    s.send(r#"{"id":"timeout","type":"prompt","message":"/rpc-ui-fixture"}"#);
    let request = s.event("extension_ui_request");
    assert_eq!(request["method"], "select");
    assert_eq!(request["timeout"], 2147483648u64);
    wait_for_file(&s.root.path().join("state/ui-selected.json"), Duration::from_secs(2));
    assert_eq!(s.report("ui-selected.json"), r#"{"value":null}"#);
    assert_eq!(s.event("extension_ui_request")["method"], "confirm");
    s.finish("rpc_ui_overflow_timeout_resolves_promptly");
}

#[test]
fn rpc_external_response_ids_retain_every_json_value() {
    let mut s = Session::start();
    for id in [
        Value::Null,
        json!(false),
        json!(17),
        json!([1, 2]),
        json!({"value":"id"}),
    ] {
        s.send(&json!({"id":id,"type":"get_tree"}).to_string());
        let response = s.event("response");
        assert_eq!(response["id"], id);
        assert_eq!(response["command"], "get_tree");
        assert_eq!(response["success"], true);
    }
    s.finish("rpc_external_response_ids_retain_every_json_value");
}

#[test]
fn rpc_fire_and_forget_ui_methods_emit_exact_requests_without_editor_state() {
    let mut s = Session::start_with(&[("PI_HARNESS_RPC_FIXTURE", r#"{"fireProbe":true}"#)]);
    assert_eq!(s.prompt("fire", "/rpc-fire-fixture")["success"], true);
    assert_eq!(s.report("fire-report.json"), r#"{"editor":""}"#);
    let lines = s.finish("rpc_fire_and_forget_ui_methods_emit_exact_requests_without_editor_state");
    assert_eq!(lines.len(), 12);
    let statuses = lines
        .iter()
        .filter(|line| line.starts_with(r#"{"type":"working_status""#))
        .map(|line| decode(line))
        .collect::<Vec<_>>();
    assert_eq!(
        statuses,
        [
            json!({"type":"working_status","message":"working"}),
            json!({"type":"working_status"})
        ]
    );
}

#[test]
fn rpc_extension_state_filters_custom_entries_and_keeps_live_statuses() {
    let mut s = Session::start_with(&[("PI_HARNESS_RPC_FIXTURE", r#"{"stateProbe":true}"#)]);
    assert_eq!(s.prompt("state-fixture", "/rpc-state-fixture")["success"], true);
    let response = s.command(json!({"id":"custom-entries","type":"get_entries","customType":"supervisor-status"}));
    let entries = response["data"]["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["data"].clone())
        .collect::<Vec<_>>();
    assert_eq!(
        entries,
        [
            json!({"message":"Waiting for Supervisor…","displayId":"d1"}),
            json!({"message":"Continue.","displayId":"d1"})
        ]
    );
    let state = s.command(json!({"id":"state","type":"get_state"}));
    assert_eq!(
        state["data"]["extensionStatuses"],
        json!({"goal":"Goal: fix the footer","bwrap":"bwrap: workspace"})
    );
    s.finish("rpc_extension_state_filters_custom_entries_and_keeps_live_statuses");
}

#[test]
fn rpc_extension_shutdown_request_exits_after_prompt_finishes() {
    let mut s = Session::start_with(&[("PI_HARNESS_RPC_FIXTURE", r#"{"shutdownCommand":true}"#)]);
    assert_eq!(s.prompt("shutdown", "/rpc-shutdown-fixture")["success"], true);
    let (lines, code, error) = s.rpc.finish_with_exit_deadline(Duration::from_secs(10));
    assert_eq!(code, 0, "{error}");
    assert!(error.is_empty(), "{error}");
    golden(
        "rpc_extension_shutdown_request_exits_after_prompt_finishes",
        &s.normalizer,
        &lines,
    );
}

#[test]
fn rpc_switch_session_restores_the_original_session_and_rebinds_events() {
    let mut s = Session::start();
    assert_eq!(s.prompt("saved-prompt", "hello")["success"], true);
    s.event("agent_end");
    s.settled();
    let saved = s.command(json!({"id":"saved-state","type":"get_state"}));
    assert_eq!(s.command(json!({"id":"fresh","type":"new_session"}))["success"], true);
    let restored =
        s.command(json!({"id":"restored","type":"switch_session","sessionPath":saved["data"]["sessionFile"]}));
    assert_eq!(restored["data"]["cancelled"], false);
    let state = s.command(json!({"id":"restored-state","type":"get_state"}));
    assert_eq!(state["data"]["sessionId"], saved["data"]["sessionId"]);
    assert_eq!(state["data"]["messageCount"], saved["data"]["messageCount"]);
    s.finish("rpc_switch_session_restores_the_original_session_and_rebinds_events");
}

#[test]
fn rpc_switch_session_rejects_invalid_and_missing_transcripts_without_creating_them() {
    let mut s = Session::start();
    let before = s.command(json!({"id":"before","type":"get_state"}));
    for (command, error) in [
        (
            json!({"id":"absent","type":"switch_session"}),
            "sessionPath must be a non-empty string",
        ),
        (
            json!({"id":"number","type":"switch_session","sessionPath":17}),
            "sessionPath must be a non-empty string",
        ),
        (
            json!({"id":"empty","type":"switch_session","sessionPath":""}),
            "sessionPath must be a non-empty string",
        ),
        (
            json!({"id":"missing","type":"switch_session","sessionPath":"missing.jsonl"}),
            "Session not found: missing.jsonl",
        ),
    ] {
        let expected =
            json!({"id":command["id"],"type":"response","command":"switch_session","success":false,"error":error});
        assert_eq!(s.command(command), expected);
    }
    assert!(!s.root.path().join("cwd/missing.jsonl").exists());
    let after = s.command(json!({"id":"after","type":"get_state"}));
    assert_eq!(after["data"]["sessionId"], before["data"]["sessionId"]);
    s.finish("rpc_switch_session_rejects_invalid_and_missing_transcripts_without_creating_them");
}

#[test]
fn rpc_switch_session_automatically_continues_an_interrupted_archived_transcript() {
    let mut s = Session::start();
    let path = create_interrupted_switch_archive(s.root.path());
    assert_eq!(
        s.command(json!({"id":"switch","type":"switch_session","sessionPath":path}))["data"]["cancelled"],
        false
    );
    assert_restored_switch_continues(
        s,
        &path,
        "rpc_switch_session_automatically_continues_an_interrupted_archived_transcript",
    );
}

#[test]
fn rpc_extension_switch_session_automatically_continues_the_restored_turn() {
    let mut s = Session::start_with(&[("PI_HARNESS_RPC_FIXTURE", r#"{"switchProbe":true}"#)]);
    let path = create_interrupted_switch_archive(s.root.path());
    assert_eq!(
        s.prompt("extension-switch", &format!("/rpc-switch-fixture {}", path.display()))["success"],
        true
    );
    assert_restored_switch_continues(
        s,
        &path,
        "rpc_extension_switch_session_automatically_continues_the_restored_turn",
    );
}

#[test]
fn rpc_sighup_detach_does_not_synthesize_eof_while_stdout_flush_is_blocked() {
    let mut s = Session::start_with(&[
        (
            "PI_HARNESS_RPC_FIXTURE",
            r#"{"earlySignal":"SIGHUP","shutdownFlood":true}"#,
        ),
        ("PI_HARNESS_PAUSE_STDOUT", "1"),
    ]);
    s.send(r#"{"id":"flood","type":"prompt","message":"/rpc-flood-signal"}"#);
    wait_for_file(&s.root.path().join("state/rpc-shutdown.json"), Duration::from_secs(20));
    std::thread::sleep(Duration::from_millis(500));
    let waiting = s.rpc.is_running();
    std::fs::write(s.root.path().join("state/rpc-stdout-release"), "drain").unwrap();
    let (lines, code, error) = s.rpc.finish_with_exit_deadline(Duration::from_secs(20));
    assert!(waiting, "must await blocked stdout instead of synthetic EOF");
    assert_eq!(code, 129, "{error}");
    assert!(error.is_empty(), "{error}");
    let payload = "x".repeat(512 * 1024);
    let notification = lines
        .iter()
        .map(|line| decode(line))
        .find(|value| value["method"] == "notify")
        .unwrap();
    assert_eq!(notification["message"], payload);
    // The assertion above checks all bytes; keep the fixture small enough to review.
    let lines = lines
        .into_iter()
        .map(|line| line.replace(&payload, "<512 KiB flood>"))
        .collect::<Vec<_>>();
    golden(
        "rpc_sighup_detach_does_not_synthesize_eof_while_stdout_flush_is_blocked",
        &s.normalizer,
        &lines,
    );
}

#[test]
fn rpc_signal_sigint_at_first_startup_turn_disposes_and_exits_130() {
    assert_rpc_startup_signal(
        r#"{"earlySignal":"SIGINT"}"#,
        130,
        "rpc_signal_sigint_at_first_startup_turn_disposes_and_exits_130",
    );
}

#[test]
fn rpc_signal_sigterm_at_first_startup_turn_disposes_and_exits_143() {
    assert_rpc_startup_signal(
        r#"{"earlySignal":"SIGTERM"}"#,
        143,
        "rpc_signal_sigterm_at_first_startup_turn_disposes_and_exits_143",
    );
}

#[test]
fn rpc_signal_sighup_at_first_startup_turn_disposes_and_exits_129() {
    assert_rpc_startup_signal(
        r#"{"earlySignal":"SIGHUP"}"#,
        129,
        "rpc_signal_sighup_at_first_startup_turn_disposes_and_exits_129",
    );
}

#[test]
fn rpc_signal_second_hangup_exits_129_while_disposal_is_pending() {
    assert_rpc_pending_disposal_signal(
        rustix::process::Signal::HUP,
        129,
        "rpc_signal_second_hangup_exits_129_while_disposal_is_pending",
    );
}

#[test]
fn rpc_signal_second_sigint_exits_130_while_disposal_is_pending() {
    assert_rpc_pending_disposal_signal(
        rustix::process::Signal::INT,
        130,
        "rpc_signal_second_sigint_exits_130_while_disposal_is_pending",
    );
}

#[test]
fn rpc_signal_same_signal_exits_while_first_disposal_is_pending() {
    assert_rpc_pending_disposal_signal(
        rustix::process::Signal::TERM,
        143,
        "rpc_signal_same_signal_exits_while_first_disposal_is_pending",
    );
}

#[test]
fn rpc_bash_response_preserves_raw_request_id_without_chunk_events() {
    let mut s = Session::start();
    s.send(r#"{"id":"\ud800","type":"bash","command":"printf x"}"#);
    let response = s
        .rpc
        .wait_for(|line| line.contains("\"type\":\"response\"") && line.contains("\"command\":\"bash\""));
    let decoded = pi_js_compat::js_json::parse_lossless(&response).unwrap();
    assert_eq!(decoded["id"].as_string().unwrap().units(), &[0xd800]);
    let frames = &s.rpc.collected;
    assert_eq!(frames.len(), 2);
    let committed = decode(&frames[0]);
    assert_eq!(committed["type"], "bash_messages_committed");
    assert_eq!(committed["messages"][0]["output"], "x");
    assert_eq!(
        decoded["data"]["output"].as_string().unwrap().units(),
        &[u16::from(b'x')]
    );
    let lines = s.finish("rpc_bash_response_preserves_raw_request_id_without_chunk_events");
    assert_eq!(lines.len(), 2);
}

#[test]
fn rpc_clear_session_name_clears_the_state() {
    let mut s = Session::start();
    for command in [
        json!({"id":"set-name","type":"set_session_name","name":"temporary"}),
        json!({"id":"clear-name","type":"clear_session_name"}),
    ] {
        assert_eq!(s.command(command)["success"], true);
    }
    let state = s.command(json!({"id":"state","type":"get_state"}));
    assert!(state["data"].get("sessionName").is_none());
    s.finish("rpc_clear_session_name_clears_the_state");
}

#[test]
fn rpc_get_messages_uses_assistant_entry_append_time_for_tool_starts() {
    let mut s = Session::start_with_settings(
        &[("PI_HARNESS_BASH_TOOL", "1")],
        r#"[{"tool":{"name":"bash","arguments":{"command":"sleep 1"},"id":"bash-start"}},{"text":"Ran it.","endTurn":"done","toolId":"finish-start"}]"#,
        Some(r#"{"approvalPreset":"ask-me"}"#),
    );
    let before = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    assert_eq!(s.prompt("prompt", "Run one command")["success"], true);
    let approval = decode(&s.rpc.wait_for(|line| line.contains("\"method\":\"select\"")));
    assert!(approval["title"].as_str().unwrap().starts_with("Approve bash?"));
    s.send(&json!({"type":"extension_ui_response","id":approval["id"],"value":"Allow once"}).to_string());
    s.settled();
    let response = s.command(json!({"id":"messages","type":"get_messages"}));
    let entries = s.command(json!({"id":"entries","type":"get_entries"}));
    assert_tool_append_times(&response.to_string(), &entries.to_string(), before);
    s.finish("rpc_get_messages_uses_assistant_entry_append_time_for_tool_starts");
}

/// The batch runs in sequence because the harness `end_turn` tool is sequential.
#[test]
fn rpc_get_messages_lists_only_started_tool_calls() {
    let mut s = Session::start_with_settings(
        &[("PI_HARNESS_BASH_TOOL", "1")],
        r#"[{"content":[
            {"type":"toolCall","name":"bash","arguments":{"command":"until [ -e release ]; do sleep 0.05; done"},"id":"bash-running"},
            {"type":"toolCall","name":"end_turn","arguments":{"reason":"done"},"id":"finish-waiting"}
        ],"stopReason":"toolUse"}]"#,
        Some(r#"{"approvalPreset":"ask-me"}"#),
    );
    assert_eq!(s.prompt("prompt", "Run one command")["success"], true);
    let approval = decode(&s.rpc.wait_for(|line| line.contains("\"method\":\"select\"")));
    let waiting = s.command(json!({"id":"waiting","type":"get_messages"}));
    assert_eq!(waiting["data"]["toolCallStarts"], json!({}));

    s.send(&json!({"type":"extension_ui_response","id":approval["id"],"value":"Allow once"}).to_string());
    let started = s.event("tool_execution_start");
    assert_eq!(started["toolCallId"], "bash-running");
    let running = s.command(json!({"id":"running","type":"get_messages"}));
    assert_eq!(
        running["data"]["toolCallStarts"],
        json!({"bash-running": started["startedAt"]})
    );

    std::fs::write(s.root.path().join("cwd/release"), "").unwrap();
    s.settled();
    let finished = s.command(json!({"id":"finished","type":"get_messages"}));
    let starts = finished["data"]["toolCallStarts"].as_object().unwrap();
    assert_eq!(
        starts.keys().map(String::as_str).collect::<Vec<_>>(),
        ["bash-running", "finish-waiting"]
    );
    let (_, code, error) = s.rpc.finish();
    assert_eq!(code, 0, "{error}");
}

#[test]
fn rpc_abort_cancels_a_pending_tool_approval() {
    let mut s = Session::start_with_settings(
        &[("PI_HARNESS_BASH_TOOL", "1")],
        r#"[{"tool":{"name":"bash","arguments":{"command":"touch aborted-marker"},"id":"bash-abort"}},{"text":"Ran it.","endTurn":"done","toolId":"finish-abort"}]"#,
        Some(r#"{"approvalPreset":"ask-me"}"#),
    );
    assert_eq!(s.prompt("prompt", "Run one command")["success"], true);
    let approval = decode(&s.rpc.wait_for(|line| line.contains("\"method\":\"select\"")));
    assert!(approval["title"].as_str().unwrap().starts_with("Approve bash?"));
    let started = std::time::Instant::now();
    let abort = s.command(json!({"id":"abort","type":"abort"}));
    assert_eq!(abort["success"], true, "{abort}");
    assert!(
        started.elapsed() < std::time::Duration::from_secs(10),
        "{:?}",
        started.elapsed()
    );
    s.settled();
    assert!(!s.root.path().join("cwd").join("aborted-marker").exists());
    let (_, code, error) = s.rpc.finish();
    assert_eq!(code, 0, "{error}");
}

#[test]
fn rpc_tree_commands_restore_state_and_navigation() {
    let mut s = Session::start_with_responses(
        &[],
        r#"[{"text":"First reply","endTurn":"done","toolId":"first"},{"text":"Second reply","endTurn":"done","toolId":"second"}]"#,
    );
    for (id, message) in [("prompt-1", "first question"), ("prompt-2", "second question")] {
        assert_eq!(s.prompt(id, message)["success"], true);
        s.settled();
    }
    let entries = s.command(json!({"id":"entries","type":"get_entries","customType":"not-present"}));
    assert_eq!(entries["data"]["entries"], json!([]));
    let tree = s.command(json!({"id":"tree","type":"get_tree"}));
    assert_eq!(tree["data"]["branchSummarySkipPrompt"], false);
    let entries = s.command(json!({"id":"all-entries","type":"get_entries"}));
    let entry = entries["data"]["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| {
            entry["type"] == "message"
                && entry["message"]["role"] == "user"
                && entry["message"]["content"].to_string().contains("second question")
        })
        .unwrap();
    let result = s.command(json!({"id":"navigate","type":"navigate_tree","entryId":entry["id"]}));
    assert_eq!(
        result["data"],
        json!({"cancelled":false,"aborted":false,"editorText":"second question"})
    );
    let messages = s.command(json!({"id":"messages","type":"get_messages"}));
    assert!(messages.to_string().contains("First reply"));
    assert!(!messages.to_string().contains("second question"));
    let starts = messages["data"]["toolCallStarts"].as_object().unwrap();
    assert_eq!(starts.keys().map(String::as_str).collect::<Vec<_>>(), ["first"]);
    assert_eq!(
        s.command(json!({"id":"abort-summary","type":"abort_branch_summary"}))["success"],
        true
    );
    let queue = s.command(json!({"id":"clear-queue","type":"clear_queue"}));
    assert_eq!(queue["data"], json!({"steering":[],"followUp":[]}));
    s.finish("rpc_tree_commands_restore_state_and_navigation");
}

#[test]
fn rpc_clear_queue_returns_and_removes_queued_messages() {
    let mut s = Session::start_with_responses(&[], r#"[{"pending":true}]"#);
    assert_eq!(s.prompt("prompt", "start working")["success"], true);
    s.event("agent_start");
    // Queue the follow-up only after the active model request has started.
    s.event("model_request_start");
    s.send(r#"{"id":"queued-prompt","type":"prompt","message":"then summarize","streamingBehavior":"followUp"}"#);
    let queued = decode(&s.rpc.wait_for(|line| {
        decode(line)["type"] == "queue_update" && decode(line)["followUp"] == json!(["then summarize"])
    }));
    assert_eq!(queued["steering"], json!([]));
    assert_eq!(s.response("queued-prompt")["success"], true);
    s.send(r#"{"id":"clear","type":"clear_queue"}"#);
    s.rpc.wait_for(|line| {
        decode(line)["type"] == "queue_update"
            && decode(line)["steering"] == json!([])
            && decode(line)["followUp"] == json!([])
    });
    let queue = s.response("clear");
    assert_eq!(queue["data"], json!({"steering":[],"followUp":["then summarize"]}));
    s.send(r#"{"id":"abort","type":"abort"}"#);
    let mut response = false;
    let mut settled = false;
    while !response || !settled {
        let frame = decode(&s.rpc.wait_for(|_| true));
        if frame["id"] == "abort" {
            assert_eq!(frame["success"], true);
            response = true;
        }
        if frame["type"] == "agent_settled" {
            settled = true;
        }
    }
    let state = s.command(json!({"id":"state","type":"get_state"}));
    assert_eq!(state["data"]["pendingMessageCount"], 0);
    let messages = s.command(json!({"id":"messages","type":"get_messages"}));
    assert!(!messages.to_string().contains("then summarize"));
    s.finish("rpc_clear_queue_returns_and_removes_queued_messages");
}

#[test]
fn rpc_mode_command_matrix() {
    let mut s = Session::start();
    assert_rpc_static_commands(&mut s);
    assert_eq!(s.prompt("p1", "hello")["success"], true);
    s.event("agent_end");
    s.settled();
    for command in [
        json!({"id":"b1","type":"bash","command":"echo hello"}),
        json!({"id":"b2","type":"abort_bash"}),
        json!({"id":"s2","type":"get_state"}),
        json!({"id":"la2","type":"get_last_assistant_text"}),
        json!({"id":"st2","type":"get_session_stats"}),
        json!({"id":"h1","type":"export_html"}),
    ] {
        let response = s.command(command);
        assert_eq!(response["success"], true, "{response}");
    }
    assert_eq!(s.command(json!({"id":"u1","type":"bogus"}))["success"], false);
    s.send("{oops");
    let parse = decode(&s.rpc.wait_for(|line| line.contains("\"command\":\"parse\"")));
    assert_eq!(parse["success"], false);
    let entries = s.command(json!({"id":"e2","type":"get_entries"}));
    assert_eq!(s.command(json!({"id":"tr2","type":"get_tree"}))["success"], true);
    let entry_id = &entries["data"]["entries"][0]["id"];
    let fork_entry = entries["data"]["entries"]
        .as_array()
        .expect("entries")
        .iter()
        .find(|entry| entry["type"] == "message" && entry["message"]["role"] == "user")
        .expect("a user message entry");
    let (fork_id, fork_parent) = (&fork_entry["id"], &fork_entry["parentId"]);
    assert_eq!(
        s.command(json!({"id":"e3","type":"get_entries","since":entry_id}))["success"],
        true
    );
    s.command(json!({"id":"e4","type":"get_entries","since":"nonexistent"}));
    assert_eq!(
        s.command(json!({"id":"f1","type":"fork","entryId":fork_id}))["success"],
        true
    );
    assert_eq!(s.command(json!({"id":"s3","type":"get_state"}))["success"], true);
    let clone = s.command(json!({"id":"cl1","type":"clone"}));
    assert_eq!(
        clone,
        json!({"id":"cl1","type":"response","command":"clone","success":false,"error":format!("Entry {} not found", fork_parent.as_str().unwrap())})
    );
    for command in [
        json!({"id":"n1","type":"new_session"}),
        json!({"id":"s4","type":"get_state"}),
        json!({"id":"la3","type":"get_last_assistant_text"}),
        json!({"id":"sn2","type":"set_session_name","name":"demo"}),
    ] {
        let response = s.command(command);
        assert_eq!(response["success"], true, "{response}");
    }
    let named = s.command(json!({"id":"named-state","type":"get_state"}));
    assert_eq!(named["data"]["sessionName"], "demo");
    s.finish("rpc_mode_command_matrix");
}
