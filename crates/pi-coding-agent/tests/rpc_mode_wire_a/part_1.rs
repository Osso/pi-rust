use super::*;

#[test]
fn rpc_missing_transcript_model_error_and_recovery() {
    const ERROR: &str = "Could not restore model faux/retired: it is not in the model registry. Select a model.";
    let (mut session, _root) = Session::start_with(&[("PI_HARNESS_TRANSCRIPT_MODEL", "retired")]);
    let native = session.command(json!({"id":"state","type":"get_state"}));

    let response: Value = serde_json::from_str(&native).unwrap();
    assert_eq!(response["success"], true);
    assert_eq!(response["data"]["modelError"], ERROR);
    assert!(response["data"].get("model").is_none());

    let native = session.command(json!({"id":"blocked","type":"prompt","message":"second question"}));

    assert_eq!(
        serde_json::from_str::<Value>(&native).unwrap(),
        json!({
            "id":"blocked","type":"response","command":"prompt","success":false,"error":ERROR
        })
    );

    let native = session.command(json!({"id":"select","type":"set_model","provider":"faux","modelId":"faux-1"}));

    assert_eq!(serde_json::from_str::<Value>(&native).unwrap()["success"], true);
    let native = session.command(json!({"id":"selected","type":"get_state"}));

    let state: Value = serde_json::from_str(&native).unwrap();
    assert_eq!(state["data"]["model"]["id"], "faux-1");
    assert!(state["data"].get("modelError").is_none());

    let native = session.command(json!({"id":"accepted","type":"prompt","message":"second question"}));

    assert_eq!(serde_json::from_str::<Value>(&native).unwrap()["success"], true);
    let settled = |line: &str| line.contains("\"type\":\"agent_settled\"");

    session.rust.wait_for(settled);
    session.finish("rpc_missing_transcript_model_error_and_recovery");
}

#[test]
fn rpc_detachment_idle() {
    let (mut session, _root) = Session::start();
    let native = session.command(json!({"id":"detach","type":"detach_running_tool"}));
    assert_eq!(
        serde_json::from_str::<Value>(&native).unwrap(),
        json!({"id":"detach","type":"response","command":"detach_running_tool","success":true,"data":{"detached":false}})
    );
    session.finish("rpc_detachment_idle");
}

#[test]
fn rpc_detaches_registered_running_handle() {
    let (mut session, _root) = Session::start_with(&[("PI_HARNESS_RPC_FIXTURE", r#"{"detachProbe":true}"#)]);
    session.send(r#"{"id":"waiting","type":"prompt","message":"/rpc-detach-fixture"}"#);
    let ready = |line: &str| line.contains("ready to detach");

    session.rust.wait_for(ready);

    let native = session.command(json!({"id":"detach","type":"detach_running_tool"}));
    assert_eq!(
        serde_json::from_str::<Value>(&native).unwrap()["data"],
        json!({"detached":true})
    );

    let wait_reply = |harness: &mut ModeHarness| {
        let response = |line: &str| line.contains("\"id\":\"waiting\"");
        harness
            .collected
            .iter()
            .find(|line| response(line))
            .cloned()
            .unwrap_or_else(|| harness.wait_for(response))
    };
    assert_success(&wait_reply(&mut session.rust));

    let native = session.command(json!({"id":"again","type":"detach_running_tool"}));
    assert_eq!(
        serde_json::from_str::<Value>(&native).unwrap()["data"],
        json!({"detached":false})
    );
    session.finish("rpc_detaches_registered_running_handle");
}

#[test]
fn rpc_ask_secret_masked_request_and_transcript() {
    const VALUE: &str = "fixture-rpc-value-7f3a";
    // The test runner gives this process a private /tmp. A fixed path also
    // makes the faux provider's streamed argument chunks deterministic.
    let destination = PathBuf::from("/tmp/pi-rpc-wire-a-secret");
    std::fs::create_dir(&destination).unwrap();
    let path = destination.join("private/key");
    let responses = json!([
        {"tool":{"name":"ask_secret","id":"secret-call","arguments":{"path":path,"label":"Fixture API key"}}},
        {"text":"Saved.","endTurn":"Saved.","toolId":"finish"}
    ]);
    let (mut session, root) = Session::start_with_responses(
        &[
            ("PI_HARNESS_RPC_FIXTURE", r#"{"askSecret":true}"#),
            ("PI_HARNESS_TOOLS_JSON", r#"["ask_secret"]"#),
        ],
        &responses.to_string(),
    );
    session.normalizer = session.normalizer.path(destination.to_str().unwrap(), "<secretDir>");
    session.send(r#"{"id":"start","type":"prompt","message":"Store the test key"}"#);
    // Without approval settings the call runs without an approval dialog.
    let request = |line: &str| {
        serde_json::from_str::<Value>(line)
            .is_ok_and(|event| event["type"] == "extension_ui_request" && event["method"] == "input")
    };

    let native = session.rust.wait_for(request);

    let request: Value = serde_json::from_str(&native).unwrap();
    assert_eq!(request["secret"], true);
    assert_eq!(request["title"], "Fixture API key");
    session.send(&json!({"type":"extension_ui_response","id":request["id"],"value":VALUE}).to_string());
    session
        .rust
        .wait_for(|line| line.contains("\"type\":\"agent_settled\""));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), format!("{VALUE}\n"));
    std::fs::remove_file(&path).unwrap();
    let transcript = std::fs::read_dir(root.path().join("rust/sessions"))
        .unwrap()
        .find_map(|entry| {
            let path = entry.unwrap().path();
            (path.extension().is_some_and(|ext| ext == "jsonl")).then(|| std::fs::read_to_string(&path).unwrap())
        })
        .expect("session transcript");
    assert!(transcript.contains("Saved secret to"));
    assert!(!transcript.contains(VALUE));
    std::fs::remove_dir_all(destination).unwrap();
    session.finish("rpc_ask_secret_masked_request_and_transcript");
}

#[test]
fn rpc_footer_publishes_branch_pull_request() {
    use std::os::unix::fs::PermissionsExt;
    let bin = tempfile::tempdir().unwrap();
    let github = bin.path().join("github");
    std::fs::write(&github, r"#!/usr/bin/python3
import json, sys
assert sys.argv[1:] == ['pr', 'branch', 'feature/ship', '--json']
print(json.dumps({'number':41208,'url':'https://github.com/example/demo/pull/41208','state':'open','checks':{'passed':4,'running':1,'failed':0}}))
").unwrap();
    std::fs::set_permissions(&github, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = std::env::join_paths(
        std::iter::once(bin.path().to_owned()).chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
    )
    .unwrap();
    let (mut session, _root) = Session::start_with(&[
        ("PI_HARNESS_RPC_FIXTURE", r#"{"defaultFooter":true}"#),
        ("PI_HARNESS_GIT_BRANCH", "feature/ship"),
        ("PATH", path.to_str().unwrap()),
    ]);
    let event = |line: &str| {
        serde_json::from_str::<Value>(line)
            .is_ok_and(|event| event["type"] == "extension_ui_request" && event["statusKey"] == "pull-request")
    };

    session.rust.wait_for(event);

    let native = session.command(json!({"id":"state","type":"get_state"}));
    let expected = "https://github.com/example/demo/pull/41208 open ✓ 4 ○ 1 ✗ 0";
    assert_eq!(
        serde_json::from_str::<Value>(&native).unwrap()["data"]["extensionStatuses"]["pull-request"],
        expected
    );
    session.finish("rpc_footer_publishes_branch_pull_request");
}

#[test]
fn rpc_name_reminder_persists_once_per_unnamed_prompt() {
    let responses = r#"[{"text":"42.","endTurn":"Answered.","toolId":"first"},{"text":"48.","endTurn":"Answered.","toolId":"second"},{"text":"54.","endTurn":"Answered.","toolId":"third"}]"#;
    let (mut session, _root) = Session::start_with_responses(
        &[
            ("PI_HARNESS_RPC_FIXTURE", r#"{"sessionAutoname":true}"#),
            ("PI_HARNESS_TOOLS_JSON", r#"["set_session_name"]"#),
        ],
        responses,
    );
    for (index, prompt) in [
        (0, "Explain 6 × 7.\u{2028}Keep it brief."),
        (1, "And 6 × 8?"),
        (2, "And 6 × 9?"),
    ] {
        if index == 2 {
            assert_success(&session.command(json!({"id":"name","type":"set_session_name","name":"Multiply numbers"})));
        }
        // The JSONL input itself must not contain a raw line separator.
        session.send(
            &json!({"id":format!("p{index}"),"type":"prompt","message":prompt})
                .to_string()
                .replace('\u{2028}', "\\u2028"),
        );
        let settled = |line: &str| line.contains("\"type\":\"agent_settled\"");

        session.rust.wait_for(settled);

        let native = session.command(json!({"id":format!("state{index}"),"type":"get_state"}));
        let response: Value = serde_json::from_str(&native).unwrap();
        assert_eq!(response["data"]["messageCount"], [4, 8, 11][index]);
    }
    let requests = wait_for_context_requests(&session.context_log, 3, "naming fixture");
    for (request, (reminder_count, has_current_reminder)) in requests.iter().zip([(1, true), (2, true), (2, false)]) {
        assert_session_naming_context(&request["context"], reminder_count, has_current_reminder);
    }
    let (events, code, stderr) = session.rust.finish();
    let reminders: Vec<_> = events
        .iter()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .filter(|event| event["type"] == "message_start" && event["message"]["customType"] == "session-name-reminder")
        .collect();
    assert_eq!(reminders.len(), 2);
    assert!(reminders.iter().all(|event| event["message"]["display"] == false));
    assert_eq!(code, 0, "harness stderr: {stderr}");
    assert!(stderr.is_empty(), "{stderr}");
    std::fs::remove_dir_all(session.package_dir).unwrap();
}

fn assert_session_naming_context(context: &Value, reminder_count: usize, has_current_reminder: bool) {
    const REMINDER_START: &str = "This session has no name yet.";
    let system_prompt = context["systemPrompt"].as_str().unwrap();
    assert!(system_prompt.contains("only when a session-name reminder follows the current user prompt"));
    assert!(system_prompt.contains("Ignore reminders from earlier prompts"));
    assert!(
        system_prompt.contains("An explicit user instruction to name the session or leave it unnamed takes precedence")
    );

    let messages = &context["messages"];
    assert_eq!(messages.to_string().matches(REMINDER_START).count(), reminder_count);
    let latest_message = messages.as_array().unwrap().last().unwrap().to_string();
    assert_eq!(latest_message.contains(REMINDER_START), has_current_reminder);
    if has_current_reminder {
        assert!(latest_message.contains("Follow any explicit user naming instruction"));
    }
}

#[test]
fn rpc_input_images_preserve_absent_empty_and_populated_extension_input() {
    let (mut session, root) = Session::start_with(&[("PI_HARNESS_RPC_FIXTURE", r#"{"imagesProbe":true}"#)]);
    let image = json!({"type":"image","data":"AA==","mimeType":"image/png"});
    let mut expected = Vec::new();
    for kind in ["prompt", "steer", "follow_up"] {
        for command in [
            json!({"id":format!("{kind}-absent"),"type":kind,"message":"absent"}),
            json!({"id":format!("{kind}-empty"),"type":kind,"message":"empty","images":[]}),
            json!({"id":format!("{kind}-image"),"type":kind,"message":"image","images":[image.clone()]}),
        ] {
            assert_success(&session.command(command));
        }
        expected.extend([json!("absent"), json!([]), json!([image.clone()])]);
    }
    let report = std::fs::read_to_string(root.path().join("rust/state/images-report.jsonl")).unwrap();
    let values: Vec<Value> = report.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    assert_eq!(values, expected);
    session.finish("rpc_input_images_preserve_absent_empty_and_populated_extension_input");
}

#[test]
fn rpc_interrupt_preserves_queued_images() {
    let image = json!({
        "type": "image",
        "mimeType": "image/png",
        "data": "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+j8ioAAAAASUVORK5CYII="
    });
    let (mut session, root) = Session::start_with_responses(
        &[("PI_HARNESS_PRINT_FIXTURE", "{}")],
        r#"[{"pending":true},{"text":"resumed","endTurn":"finished","toolId":"call-2"}]"#,
    );

    session.send(r#"{"id":"start","type":"prompt","message":"Start a long response"}"#);
    assert_success(&session.response("start"));

    let ready = root.path().join("rust/state/print-ready.json");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while !ready.exists() {
        assert!(std::time::Instant::now() < deadline, "provider must start");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }

    assert_success(&session.command(json!({
        "id":"queued-image",
        "type":"follow_up",
        "message":"",
        "images":[image]
    })));

    assert_success(&session.command(json!({"id":"interrupt","type":"interrupt"})));

    session
        .rust
        .wait_for(|line| is_agent_end_with_stop_reason(line, "aborted"));
    let requests = wait_for_context_requests(&session.context_log, 2, "native");
    session
        .rust
        .wait_for(|line| is_agent_end_with_stop_reason(line, "stop"));
    session.rust.wait_for(|line| line.contains(r#""type":"agent_settled""#));
    assert_eq!(requests.len(), 2);
    let expected_content = json!([{"type":"text","text":""}, image]);
    let messages = requests[1]["context"]["messages"].as_array().unwrap();
    assert_eq!(messages.last().unwrap()["content"], expected_content);
    let event = last_user_message_event(&session.rust.collected);
    assert_eq!(event["message"]["inputSource"], "rpc");
    assert_eq!(event["message"]["content"], expected_content);
    session.finish("rpc_interrupt_preserves_queued_images");
}

#[test]
fn done_error_rpc_session_events() {
    let (mut session, _root) =
        Session::start_with_responses(&[("PI_HARNESS_DONE_ERROR", "1")], r#"[{"stopReason":"error"}]"#);
    assert_success(&session.command(json!({"id":"retry","type":"set_auto_retry","enabled":false})));

    session.send(r#"{"id":"prompt","type":"prompt","message":"hello"}"#);
    assert_success(&session.response("prompt"));

    let agent_end = |line: &str| line.contains("\"type\":\"agent_end\"");

    session.rust.wait_for(agent_end);

    // agent_settled and a command response are independent producers; settle before querying.
    let agent_settled = |line: &str| line.contains("\"type\":\"agent_settled\"");

    session.rust.wait_for(agent_settled);

    let native = session.command(json!({"id":"messages","type":"get_messages"}));

    assert!(native.contains("\"stopReason\":\"error\""));
    assert!(!native.contains("An unknown error occurred"));
    session.finish("done_error_rpc_session_events");
}

#[test]
fn rpc_emits_agent_settled_after_agent_end() {
    let (mut session, _root) = Session::start();
    assert_success(&session.command(json!({"id":"prompt","type":"prompt","message":"hello"})));

    let agent_end = |line: &str| line.contains("\"type\":\"agent_end\"");

    session.rust.wait_for(agent_end);

    let agent_settled = |line: &str| line.contains("\"type\":\"agent_settled\"");

    let native_settled = session.rust.wait_for(agent_settled);

    assert_eq!(
        serde_json::from_str::<Value>(&native_settled).unwrap(),
        json!({"type":"agent_settled","aborted":false})
    );

    session.finish("rpc_emits_agent_settled_after_agent_end");
}

#[test]
fn rpc_callable_status_evaluates_undefined_and_preserves_original_throw() {
    for mode in ["value", "omit", "throw"] {
        let config = json!({"status":mode}).to_string();
        let (mut session, root) = Session::start_with(&[("PI_HARNESS_RPC_FIXTURE", &config)]);
        assert_success(&session.command(json!({"id":"ready","type":"get_state"})));
        let state = root.path().join("rust/state");
        assert_eq!(
            std::fs::read_to_string(state.join("status-calls.jsonl")).unwrap(),
            "null\n"
        );
        let report = std::fs::read_to_string(state.join("status-report.json")).unwrap();
        if mode == "throw" {
            assert!(report.contains("ESTATUS"));
            assert!(report.contains("TypeError"));
            assert!(report.contains(r"rpc-status-\ud800"));
        } else {
            assert_eq!(report, r#"{"returned":true}"#);
        }
        session.finish(&format!("rpc_callable_status_{mode}"));
    }
}

#[test]
fn rpc_audit_rebinding_preserves_replacement_observers() {
    let (mut session, root) = Session::start_with(&[("PI_HARNESS_PRINT_FIXTURE", r#"{"rebindProbe":true}"#)]);
    assert_success(&session.command(json!({"id":"new","type":"new_session"})));

    session.send(r#"{"id":"prompt","type":"prompt","message":"hello"}"#);
    assert_success(&session.response("prompt"));

    session
        .rust
        .wait_for(|line| line.contains("\"type\":\"agent_settled\""));

    for name in ["session", "agent"] {
        let path = root
            .path()
            .join("rust/state")
            .join(format!("print-observer-{name}.json"));
        assert_eq!(std::fs::read_to_string(path).unwrap(), "{\"observed\":true}");
    }
    session.finish("rpc_audit_rebinding_preserves_replacement_observers");
}

#[test]
fn rpc_bash_emits_user_bash_before_local_execution() {
    let (mut session, root) = Session::start_with(&[("PI_HARNESS_RPC_FIXTURE", r#"{"bashHook":true}"#)]);
    let native = session.command(json!({"id":"bash","type":"bash","command":"printf hello","excludeFromContext":true}));

    let response: Value = serde_json::from_str(&native).unwrap();
    assert_eq!(response["data"]["output"], "hello");

    let hook = std::fs::read_to_string(root.path().join("rust/state/bash-hook.jsonl")).unwrap();
    let event: Value = serde_json::from_str(hook.lines().next().unwrap()).unwrap();
    assert_eq!(event["command"], "printf hello");
    assert_eq!(event["excludeFromContext"], true);
    assert_eq!(event["cwd"], root.path().join("cwd").display().to_string());
    session.finish("rpc_bash_emits_user_bash_before_local_execution");
}

#[test]
fn rpc_bash_returns_and_records_an_extension_result_without_local_execution() {
    let (mut session, root) = Session::start_with(&[("PI_HARNESS_RPC_FIXTURE", r#"{"bashHookResult":true}"#)]);
    let native = session.command(json!({"id":"bash-result","type":"bash","command":"printf local"}));

    let response: Value = serde_json::from_str(&native).unwrap();
    assert_eq!(response["data"]["output"], "handled output");
    assert_eq!(response["data"]["exitCode"], 17);
    let native = session.command(json!({"id":"messages","type":"get_messages"}));

    let messages: Value = serde_json::from_str(&native).unwrap();
    assert!(messages["data"]["messages"].as_array().unwrap().iter().any(|message| {
        message["role"] == "bashExecution"
            && message["command"] == "printf local"
            && message["output"] == "handled output"
    }));

    assert_eq!(
        std::fs::read_to_string(root.path().join("rust/state/bash-hook.jsonl"))
            .unwrap()
            .lines()
            .count(),
        1
    );
    session.finish("rpc_bash_returns_and_records_an_extension_result_without_local_execution");
}

#[test]
fn rpc_bash_uses_extension_operations_for_local_execution() {
    let (mut session, root) = Session::start_with(&[("PI_HARNESS_RPC_FIXTURE", r#"{"bashHookOperations":true}"#)]);
    let native = session.command(json!({"id":"bash-operations","type":"bash","command":"printf local"}));

    let response: Value = serde_json::from_str(&native).unwrap();
    assert_eq!(response["data"]["output"], "operations output\n");
    assert_eq!(response["data"]["exitCode"], 7);

    let report: Value =
        serde_json::from_str(&std::fs::read_to_string(root.path().join("rust/state/bash-operations.json")).unwrap())
            .unwrap();
    assert_eq!(report["command"], "printf local");
    assert_eq!(report["cwd"], root.path().join("cwd").display().to_string());
    session.finish("rpc_bash_uses_extension_operations_for_local_execution");
}

#[test]
fn rpc_bash_handler_failures_do_not_fall_back_to_local_execution() {
    for (suffix, fixture, expected_error) in [
        ("throw", r#"{"bashHookThrow":true}"#, "rpc bash hook failed"),
        (
            "invalid",
            r#"{"bashHookInvalid":true}"#,
            "Invalid user_bash handler result",
        ),
    ] {
        let (mut session, root) = Session::start_with(&[("PI_HARNESS_RPC_FIXTURE", fixture)]);
        let marker = root.path().join("bash-fallback-ran");
        let command = format!("printf local > {}", marker.display());
        let native = session.command(json!({"id":"bash-failure","type":"bash","command":command}));

        let response: Value = serde_json::from_str(&native).unwrap();
        assert_eq!(response["success"], false);
        assert!(response["error"].as_str().unwrap().contains(expected_error));
        assert!(
            !marker.exists(),
            "failed user_bash handler must not run the local command"
        );

        session.finish(&format!(
            "rpc_bash_handler_failures_do_not_fall_back_to_local_execution_{suffix}"
        ));
    }
}

#[test]
fn rpc_audit_takes_over_stdout_before_binding_extensions() {
    let (mut session, root) = Session::start_with(&[("PI_HARNESS_RPC_FIXTURE", r#"{"stdoutProbe":true}"#)]);
    assert_success(&session.command(json!({"id":"ready","type":"get_state"})));

    assert_eq!(
        std::fs::read_to_string(root.path().join("rust/state/stdout-probe.json")).unwrap(),
        "{\"takenOver\":true}"
    );
    session.finish("rpc_audit_takes_over_stdout_before_binding_extensions");
}

#[test]
fn rpc_runtime_diagnostics_report_only_unreported_messages_across_rebinds() {
    let (mut session, _root) = Session::start_with(&[
        (
            "PI_HARNESS_RUNTIME_DIAGNOSTICS",
            r#"[{"type":"error","message":"startup failure"},{"type":"warning","message":"startup warning"},{"type":"warning","message":"startup warning"}]"#,
        ),
        (
            "PI_HARNESS_REPLACEMENT_DIAGNOSTICS",
            r#"[{"type":"warning","message":"startup warning"},{"type":"info","message":"replacement info"}]"#,
        ),
    ]);
    assert_success(&session.command(json!({"id":"new-1","type":"new_session"})));

    assert_success(&session.command(json!({"id":"new-2","type":"new_session"})));

    session.finish_with_stderr(
        "rpc_runtime_diagnostics_report_only_unreported_messages_across_rebinds",
        "Error: startup failure\nWarning: startup warning\nreplacement info\n",
    );
}

#[test]
fn rpc_unknown_command_retains_raw_type_and_error_text() {
    let (mut session, _root) = Session::start();
    session.send(r#"{"id":"unknown-raw","type":"odd\ud800"}"#);
    let native = session.response("unknown-raw");
    let decoded = pi_js_compat::js_json::parse_lossless(&native).unwrap();
    let label =
        pi_js_compat::js_json::JsString::from("odd") + pi_js_compat::js_json::JsString::from_utf16(vec![0xd800]);
    assert_eq!(
        decoded["command"],
        pi_js_compat::js_json::JsValue::String(label.clone())
    );
    assert_eq!(
        decoded["error"],
        pi_js_compat::js_json::JsValue::String(pi_js_compat::js_json::JsString::from("Unknown command: ") + label)
    );
    session.finish("rpc_unknown_command_retains_raw_type_and_error_text");
}

const RESUME_TOOL_ALLOWLIST: (&str, &str) = ("PI_HARNESS_TOOLS_JSON", r#"["schedule_resume"]"#);

#[test]
fn daemon_worker_asks_for_its_schedule_on_the_next_prompt() {
    let at = "2099-01-01T14:00:00-06:00";
    let params = json!({"at":at, "prompt":"Continue the task", "reminder":false});
    let responses = json!([
        resume_tool_call("schedule-call", &params),
        {"text":"I will resume later.","endTurn":"Scheduled","toolId":"end-scheduled"},
        {"text":"Working now.","endTurn":"Answered","toolId":"end-resident"}
    ]);
    let (mut session, _root) = start_schedule_resume_fixture(responses);
    assert_success(&session.command(json!({"id":"first", "type":"prompt", "message":"Resume later"})));
    let schedule = respond_to_resume_request(&mut session, "schedule_resume");
    assert_eq!(schedule["payload"], json!({"at":at,"prompt":"Continue the task"}));
    let outcome = session.rust.wait_for(|line| line.contains("Scheduled. Only the work"));
    assert!(
        outcome.contains("Do all other work of the request or goal now"),
        "{outcome}"
    );
    session
        .rust
        .wait_for(|line| line.contains("\"type\":\"agent_settled\""));

    session.send(r#"{"id":"prompt","type":"prompt","message":"Work now instead"}"#);
    let refresh = respond_to_resume_request(&mut session, "has_scheduled_resume");
    assert_eq!(refresh["payload"], json!({}));
    assert_success(&session.response("prompt"));
    session
        .rust
        .wait_for(|line| line.contains("\"type\":\"agent_end\"") && line.contains("Working now."));
    finish_schedule_resume_fixture(session);
}

#[test]
fn daemon_worker_reminder_replaces_deferral_without_pausing() {
    let at = "2099-01-01T14:00:00-06:00";
    let deferral = json!({"at":at,"prompt":"Continue the task","reminder":false});
    let default = json!({"at":at,"prompt":"Check the result"});
    let responses = json!([
        resume_tool_call("deferral", &deferral),
        resume_tool_call("reminder", &default),
        {"text":"Reminder set.","endTurn":"Scheduled","toolId":"end-reminder"},
        {"text":"Still working.","endTurn":"Answered","toolId":"end-resident"}
    ]);
    let (mut session, _root) = start_schedule_resume_fixture(responses);
    assert_success(&session.command(json!({"id":"first","type":"prompt","message":"Set a reminder"})));
    let request = respond_to_resume_request(&mut session, "schedule_resume");
    assert_eq!(request["payload"], json!({"at":at,"prompt":"Continue the task"}));
    let request = respond_to_resume_request(&mut session, "schedule_resume");
    assert_eq!(
        request["payload"],
        json!({"at":at,"prompt":"Check the result","reminder":true})
    );
    session
        .rust
        .wait_for(|line| line.contains("\"type\":\"agent_settled\""));
    assert_persisted_reminder_does_not_defer(&mut session);

    session.send(r#"{"id":"next","type":"prompt","message":"Keep working"}"#);
    let next = session
        .rust
        .wait_for(|line| line.contains("\"id\":\"next\"") || line.contains("\"type\":\"worker_request\""));
    assert_success(&next);
    session
        .rust
        .wait_for(|line| line.contains("\"type\":\"agent_end\"") && line.contains("Still working."));
    finish_schedule_resume_fixture(session);
}

fn assert_persisted_reminder_does_not_defer(session: &mut Session) {
    use pi_agent_core::agent::types::AgentMessage;
    use pi_ai::types::ToolResultContent;
    use pi_coding_agent::core::extensions::types::last_turn_scheduled_resume;
    use pi_coding_agent::core::session_manager::SessionManager;

    let state = session.command(json!({"id":"state","type":"get_state"}));
    assert_success(&state);
    let state: Value = serde_json::from_str(&state).unwrap();
    let path = state["data"]["sessionFile"].as_str().expect("transcript path");
    let transcript = SessionManager::open_read_only(&path.into(), None).unwrap();
    let context = transcript.build_session_context();
    let reminder = context.messages.iter().find_map(|message| match message {
        AgentMessage::ToolResult(result) if result.tool_call_id == "reminder" => Some(result),
        _ => None,
    });
    let reminder = reminder.expect("persisted reminder result");
    assert!(!reminder.is_error);
    assert_eq!(reminder.details, Some(pi_js_compat::js_json!({"reminder":true})));
    let [ToolResultContent::Text(text)] = reminder.content.as_slice() else {
        panic!("Expected one text result: {reminder:?}");
    };
    assert!(text.text.to_utf8_lossy().starts_with("Reminder scheduled."));
    assert!(!last_turn_scheduled_resume(context.messages.iter().rev()));
}

#[test]
fn daemon_worker_only_empty_schedule_resume_cancels() {
    let invalid = [
        json!({"reminder":true}),
        json!({"reminder":false}),
        json!({"at":"2099-01-01T14:00:00-06:00","reminder":true}),
        json!({"prompt":"Check the result","reminder":true}),
        json!({"at":"2099-01-01T14:00:00-06:00","prompt":"Check the result","reminder":"sometimes"}),
        json!({"at":null}),
    ];
    let mut responses = invalid
        .iter()
        .enumerate()
        .map(|(index, args)| resume_tool_call(&format!("invalid-{index}"), args))
        .collect::<Vec<_>>();
    responses.extend([
        resume_tool_call("cancel", &json!({})),
        json!({"text":"No follow-up needed.","endTurn":"Done","toolId":"end-cancel"}),
    ]);
    let (mut session, _root) = start_schedule_resume_fixture(json!(responses));
    assert_success(&session.command(json!({"id":"first","type":"prompt","message":"Cancel the follow-up"})));
    for index in 0..invalid.len() {
        let line = session.rust.wait_for(|line| {
            line.contains("\"type\":\"tool_execution_end\"") || line.contains("\"type\":\"worker_request\"")
        });
        let event: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(event["toolCallId"], format!("invalid-{index}"), "{event}");
        assert_eq!(event["isError"], true, "{event}");
    }
    let cancel = respond_to_resume_request(&mut session, "cancel_scheduled_resume");
    assert_eq!(cancel["payload"], json!({}));
    session.rust.wait_for(|line| line.contains("No schedule waits now."));
    session.rust.wait_for(|line| line.contains("\"type\":\"agent_end\""));
    finish_schedule_resume_fixture(session);
}

fn resume_tool_call(id: &str, arguments: &Value) -> Value {
    json!({"tool":{"name":"schedule_resume","id":id,"arguments":arguments}})
}

#[test]
fn schedule_resume_is_absent_without_the_daemon_worker_pipe() {
    let (mut session, _root) = Session::start_with(&[RESUME_TOOL_ALLOWLIST]);
    let tools = session.command(json!({"id":"tools", "type":"get_tools"}));
    assert_success(&tools);
    assert!(!tools.contains("schedule_resume"), "{tools}");
    finish_schedule_resume_fixture(session);
}

fn start_schedule_resume_fixture(responses: Value) -> (Session, TempDir) {
    Session::start_with_responses(
        &[("PI_SERVER_WORKER", "1"), RESUME_TOOL_ALLOWLIST],
        &responses.to_string(),
    )
}

fn finish_schedule_resume_fixture(session: Session) {
    let (_, code, stderr) = session.rust.finish();
    std::fs::remove_dir_all(session.package_dir).unwrap();
    assert_eq!(code, 0, "{stderr}");
}

fn respond_to_resume_request(session: &mut Session, method: &str) -> Value {
    let line = session
        .rust
        .wait_for(|line| line.contains("\"type\":\"worker_request\""));
    let request: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(request["method"], method);
    session.send(&json!({"type":"worker_response", "id":request["id"], "success":true, "data":null}).to_string());
    request
}
