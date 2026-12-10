use super::*;

#[test]
fn print_text_warns_once_for_missing_skill_without_changing_stdout() {
    let fixture = Fixture::new();
    let baseline = resource_diagnostic_process(&fixture, &["-p"]).finish();
    let output = resource_diagnostic_process(&fixture, &["-p", "--skill", "./missing-skill"]).finish();
    assert_eq!(baseline, (vec![], 0, String::new()));
    assert_eq!(output.1, 0, "{}", output.2);
    assert_eq!(output.0, baseline.0);
    assert_eq!(
        output.2,
        format!("Warning: skill path does not exist: {}/missing-skill\n", fixture.cwd)
    );
}

#[test]
fn print_json_warns_once_for_invalid_prompt_template_without_changing_stdout() {
    let fixture = Fixture::new();
    std::fs::write(
        Path::new(&fixture.cwd).join("broken.md"),
        "---\ndescription: [broken\n---\nbody",
    )
    .unwrap();
    let baseline = resource_diagnostic_process(&fixture, &["--mode", "json"]).finish();
    let output =
        resource_diagnostic_process(&fixture, &["--mode", "json", "--prompt-template", "./broken.md"]).finish();
    assert_eq!(baseline.1, 0, "{}", baseline.2);
    assert!(baseline.2.is_empty(), "{}", baseline.2);
    assert_eq!(output.1, 0, "{}", output.2);
    let normalize = |lines: &[String]| {
        lines
            .iter()
            .map(|line| {
                serde_json::from_str::<Value>(line).expect("JSON stdout line");
                fixture.normalizer.normalize(line)
            })
            .collect::<Vec<_>>()
    };
    assert!(!baseline.0.is_empty());
    assert_eq!(normalize(&output.0), normalize(&baseline.0));
    assert_eq!(
        output.2,
        format!(
            "Warning: did not find expected ',' or ']' at line 2 column 1, while parsing a flow sequence at line 1 column 14: {}/broken.md\n",
            fixture.cwd
        )
    );
}

#[test]
fn rpc_warns_once_for_missing_prompt_template_without_changing_protocol() {
    let fixture = Fixture::new();
    let run = |args: &[&str]| {
        let mut process = resource_diagnostic_process(&fixture, args);
        let reply = rpc(&mut process, json!({"id":"messages","type":"get_messages"}));
        assert_eq!(reply["success"], true, "{reply}");
        process.finish()
    };
    let baseline = run(&["--mode", "rpc"]);
    let output = run(&["--mode", "rpc", "--prompt-template", "./missing-prompt"]);
    assert_eq!(baseline.1, 0, "{}", baseline.2);
    assert!(baseline.2.is_empty(), "{}", baseline.2);
    assert_eq!(output.1, 0, "{}", output.2);
    assert_eq!(output.0, baseline.0);
    assert_eq!(
        output.2,
        format!(
            "Warning: Prompt template path does not exist: {}/missing-prompt\n",
            fixture.cwd
        )
    );
}

#[test]
fn print_text_prints_the_final_assistant_text() {
    let fixture = Fixture::new();
    let outcome = fixture.run(
        "print-text",
        &["hello"],
        json!([{"text": "Hello there", "endTurn": "greeted", "toolId": "call-1"}]),
    );
    assert_text(&outcome, &["Hello there"]);
}

#[test]
fn print_text_respects_final_message_barriers() {
    let mut assistant = pi_ai::types::AssistantMessage::empty("faux", "faux", "faux-1", 0.0);
    assistant
        .content
        .push(pi_ai::types::AssistantContent::Text(pi_ai::types::TextContent::new(
            "older",
        )));
    for (suffix, expected) in [
        (json!({"role":"user","content":"newer request","timestamp":1}), &[][..]),
        (
            json!({"role":"toolResult","toolCallId":"x","toolName":"read","content":[],"isError":false,"timestamp":1}),
            &[][..],
        ),
        (
            json!({"role":"toolResult","toolCallId":"x","toolName":"end_turn","content":[],"isError":true,"timestamp":1}),
            &["older"][..],
        ),
        (
            serde_json::to_value(pi_ai::types::AssistantMessage::empty("faux", "faux", "faux-1", 1.0)).unwrap(),
            &[][..],
        ),
    ] {
        let fixture = Fixture::new();
        let outcome = fixture.run("print-text", &[], json!([{"initialMessages":[assistant,suffix]}]));
        assert_text(&outcome, expected);
    }
}

#[test]
fn print_whitespace_only_end_turn_is_not_printable() {
    let fixture = Fixture::new();
    let mut earlier = pi_ai::types::AssistantMessage::empty("faux", "faux", "faux-1", 1.0);
    earlier
        .content
        .push(pi_ai::types::AssistantContent::Text(pi_ai::types::TextContent::new(
            "final answer",
        )));
    let mut whitespace = pi_ai::types::AssistantMessage::empty("faux", "faux", "faux-1", 2.0);
    whitespace.stop_reason = pi_ai::types::StopReason::ToolUse;
    whitespace
        .content
        .push(pi_ai::types::AssistantContent::Text(pi_ai::types::TextContent::new(
            " \n",
        )));
    whitespace
        .content
        .push(pi_ai::types::AssistantContent::ToolCall(pi_ai::types::ToolCall::new(
            "finish",
            "end_turn",
            pi_js_compat::js_json::parse_lossless(r#"{"reason":"done"}"#)
                .unwrap()
                .as_object()
                .unwrap()
                .clone(),
        )));
    let outcome = fixture.run(
        "print-text",
        &[],
        json!([{"initialMessages":[
            {"role":"user","content":"question","timestamp":0},
            serde_json::to_value(earlier).unwrap(),
            serde_json::to_value(whitespace).unwrap(),
            {"role":"toolResult","toolCallId":"finish","toolName":"end_turn","content":[],"isError":false,"timestamp":3}
        ]}]),
    );
    assert_text(&outcome, &["final answer"]);
}

#[test]
fn print_skips_duplicate_turn_guard_marker() {
    let fixture = Fixture::new();
    let mut assistant = pi_ai::types::AssistantMessage::empty("faux", "faux", "faux-1", 1.0);
    assistant
        .content
        .push(pi_ai::types::AssistantContent::Text(pi_ai::types::TextContent::new(
            "42",
        )));
    let responses = json!([{
        "initialMessages": [
            serde_json::to_value(assistant).unwrap(),
            {
                "role":"user",
                "content":[{"type":"text","text":"You repeated the same response. Stop looping. Call `end_turn` with a concise reason describing the current state."}],
                "inputSource":"extension",
                "timestamp":2
            }
        ],
        "markDuplicateTurnGuard":true
    }]);
    let native = fixture.run("print-text", &[], responses);
    assert_eq!(native.0, ["42"]);
    assert_text(&native, &["42"]);
}

#[test]
fn print_local_final_prompt_does_not_print_earlier_answer() {
    for (final_prompt, fixture_config) in [
        ("/local-only", json!({"localCommand":true})),
        ("ping", json!({"localInput":true})),
    ] {
        let fixture = Fixture::new();
        let responses = json!([{
            "text":"old answer",
            "endTurn":"first prompt completed",
            "toolId":"finish",
            "printFixture":fixture_config
        }]);
        let native = fixture.run("print-text", &["first prompt", final_prompt], responses);
        assert!(native.0.is_empty(), "stdout: {:?}", native.0);
        assert_text(&native, &[]);
    }
}

#[test]
fn print_json_waits_for_blocked_stdout_before_starting_the_next_prompt() {
    let fixture = Fixture::new();
    let first_text = "x".repeat(PRINT_BLOCKED_TEXT_LENGTH);
    let responses = json!([
        {"text":first_text,"endTurn":"first complete","toolId":"first-call","printFixture":{"traceAgentStarts":true}},
        {"text":"second answer","endTurn":"second complete","toolId":"second-call"}
    ]);
    let mut env = fixture.rust_env("print-json", &["first question", "second question"], responses);
    env.push(("PI_HARNESS_PAUSE_STDOUT", "1".to_owned()));
    env.push(("PI_HARNESS_RPC_ROOT", fixture.rust_state.clone()));
    let mut harness = ModeHarness::spawn_rust(&env, Path::new(&fixture.cwd));
    let starts_path = Path::new(&fixture.rust_state).join("print-agent-starts.jsonl");
    let first_started = wait_for_line_count(&starts_path, 1, PRINT_MODE_EXIT_TIMEOUT);
    let second_started_before_release = wait_for_line_count(&starts_path, 2, PRINT_BLOCKED_STDOUT_OBSERVATION);
    std::fs::write(Path::new(&fixture.rust_state).join("rpc-stdout-release"), "release").unwrap();
    let second_started_after_release = wait_for_line_count(&starts_path, 2, PRINT_BLOCKED_STDOUT_DRAIN_TIMEOUT);
    assert!(first_started, "first model turn did not start");
    assert!(
        !second_started_before_release,
        "second model turn started while stdout was blocked"
    );
    assert!(
        second_started_after_release,
        "second model turn did not start after stdout drained: {}",
        std::fs::read_to_string(&starts_path).unwrap_or_default()
    );
    harness.close_stdin();
    let outcome = harness.finish_with_exit_deadline(PRINT_BLOCKED_STDOUT_DRAIN_TIMEOUT);
    assert_eq!(std::fs::read_to_string(starts_path).unwrap().lines().count(), 2);
    assert_eq!(outcome.1, 0, "{}", outcome.2);
    golden(
        &fixture,
        "print_json_waits_for_blocked_stdout_before_starting_the_next_prompt",
        &outcome,
    );
}

#[test]
fn print_reports_failed_reply_after_local_final_input() {
    let fixture = Fixture::new();
    let responses = json!([{
        "stopReason":"error",
        "errorMessage":"retry exhausted",
        "printFixture":{"localCommand":true}
    }]);
    let native = fixture.run("print-text", &["first prompt", "/local-only"], responses);
    assert!(native.0.is_empty(), "stdout: {:?}", native.0);
    assert_eq!(native.1, 1);
    assert_eq!(native.2, "retry exhausted\n");
    assert_eq!(native.1, 1);
}

#[test]
fn print_rebind_preserves_unrelated_replacement_session_and_agent_listeners() {
    for mode in ["print-text", "print-json"] {
        let fixture = Fixture::new();
        let native = fixture.run(
            mode,
            &["/print-rebind-probe", "continue"],
            json!([{"text":"after-rebind","printFixture":{"rebindProbe":true}}]),
        );
        assert_output(
            &fixture,
            "print_rebind_preserves_listeners",
            mode,
            &native,
            1,
            "No more faux responses queued\n",
        );
        if mode == "print-json" {
            assert!(native.0.iter().any(|line| line.contains("after-rebind")));
        } else {
            assert!(native.0.is_empty());
        }
        for name in ["session", "agent"] {
            {
                let root = &fixture.rust_state;
                let path = Path::new(root).join(format!("print-observer-{name}.json"));
                assert_eq!(
                    std::fs::read_to_string(&path).unwrap_or_else(|error| panic!(
                        "replacement {name} listener must survive: {}: {error}",
                        path.display()
                    )),
                    "{\"observed\":true}"
                );
            }
        }
    }
}

#[test]
fn print_signals_are_registered_before_extension_start_binding() {
    for mode in ["print-text", "print-json"] {
        for (signal, code) in [("SIGINT", 130), ("SIGTERM", 143), ("SIGHUP", 129)] {
            let fixture = Fixture::new();
            let responses = json!([{"printFixture":{"earlySignal":signal,"traceDispose":true}}]);
            let native = fixture.run(mode, &["never"], responses);
            assert_eq!(native.1, code);
            assert_output(
                &fixture,
                &format!("print_early_signal_{signal}"),
                mode,
                &native,
                code,
                "",
            );
            let trace = Path::new(&fixture.rust_state).join("print-trace.jsonl");
            assert!(
                std::fs::read_to_string(&trace).unwrap().contains("beforeInvalidate"),
                "{}",
                trace.display()
            );
        }
    }
}

#[test]
fn print_repeated_signal_exits_while_the_first_shutdown_is_pending() {
    for (first, second, code) in [
        (rustix::process::Signal::INT, rustix::process::Signal::INT, 130),
        (rustix::process::Signal::TERM, rustix::process::Signal::TERM, 143),
        (rustix::process::Signal::HUP, rustix::process::Signal::HUP, 129),
        (rustix::process::Signal::TERM, rustix::process::Signal::HUP, 129),
        (rustix::process::Signal::HUP, rustix::process::Signal::TERM, 143),
        (rustix::process::Signal::INT, rustix::process::Signal::TERM, 143),
        (rustix::process::Signal::TERM, rustix::process::Signal::INT, 130),
    ] {
        let fixture = Fixture::new();
        let native = fixture.run_repeated_signal(first, second);
        assert_eq!(native.1, code);
        assert!(native.0.is_empty());
        assert!(native.2.is_empty());
    }
}

#[test]
fn print_json_preserves_large_output_content_and_event_order() {
    let fixture = Fixture::new();
    let text = "large-λ-🦀\n".repeat(2500);
    let native = fixture.run(
        "print-json",
        &["large"],
        json!([{"text":text,"endTurn":"large output finished","toolId":"large-call"}]),
    );
    assert!(native.0.iter().any(|line| line.contains("large output finished")));
    assert!(native.0.iter().map(String::len).sum::<usize>() > 100_000);
    assert_output(
        &fixture,
        "print_json_preserves_large_output_content_and_event_order",
        "print-json",
        &native,
        0,
        "",
    );
}

#[test]
fn print_reload_action_awaits_runtime_and_returns_original_rejection() {
    run_reload_probe(false, false);
}

#[test]
fn print_reload_action_serializes_with_runtime_reload() {
    run_reload_probe(true, false);
}

#[test]
fn print_reload_success_retains_the_old_command_context() {
    run_reload_probe(false, true);
}

#[test]
fn print_catch_uses_js_string_and_finally_preserves_override_order() {
    for mode in ["print-text", "print-json"] {
        for (index, config) in [
            pi_js_compat::js_json!({"capture":true,"traceDispose":true,"promptRejection":{"kind":"raw","value":JsString::from("prompt-")+JsString::from_utf16(vec![0xd800])}}),
            pi_js_compat::js_json!({"capture":true,"traceDispose":true,"promptRejection":{"kind":"raw","value":{"toString":0}}}),
            pi_js_compat::js_json!({"capture":true,"traceDispose":true,"promptRejection":{"kind":"raw","value":{"toString":0}},"disposeRejection":{"kind":"error","name":"TypeError","message":"dispose overrides catch coercion","code":"EOVERRIDE"}}),
        ].into_iter().enumerate() {
            let fixture = Fixture::new();
            let native = fixture.run(mode, &["trigger"], pi_js_compat::js_json!([{"printFixture":config}]));
            let report = read_fixture_report(&fixture, "print-report.json");
            let trace = std::fs::read_to_string(Path::new(&fixture.rust_state).join("print-trace.jsonl")).unwrap();
            assert!(trace.contains("beforeInvalidate"), "{trace}");
            let wire = stringify_lossless(&report);
            if index == 0 {
                assert!(native.2.contains("prompt-"), "{native:?}");
            } else if index == 2 {
                assert!(wire.contains("dispose overrides catch coercion"), "{wire}");
                assert!(wire.contains("EOVERRIDE"), "{wire}");
            } else {
                assert!(wire.contains("TypeError"), "{wire}");
            }
            if mode == "print-json" { golden(&fixture, &format!("print_catch_{index}"), &native); }
        }
    }
}

#[test]
fn print_signals_exit_with_signal_code_even_when_dispose_rejects() {
    for (signal, code) in [
        (rustix::process::Signal::INT, 130),
        (rustix::process::Signal::TERM, 143),
        (rustix::process::Signal::HUP, 129),
    ] {
        let fixture = Fixture::new();
        let responses = pi_js_compat::js_json!([{"pending":true,"printFixture":{
            "disposeRejection":{"kind":"error","name":"TypeError","message":"signal dispose failed","code":"EPRINT"}
        }}]);
        let native = fixture.run_signalled("print-text", responses, signal);
        assert_eq!(native.1, code, "{native:?}");
        assert!(native.0.is_empty());
        assert!(native.2.is_empty());
    }
}

#[test]
fn print_mode_finally_rejects_with_original_dispose_error() {
    for mode in ["print-text", "print-json"] {
        for (index, rejection) in [
            pi_js_compat::js_json!({"kind":"error","name":"TypeError","message":JsString::from("dispose-")+JsString::from_utf16(vec![0xd800]),"code":"EPRINT"}),
            pi_js_compat::js_json!({"kind":"raw","value":JsString::from("raw-dispose-")+JsString::from_utf16(vec![0xdc00])}),
        ].into_iter().enumerate() {
            let fixture = Fixture::new();
            let outcome = fixture.run(mode, &[], pi_js_compat::js_json!([{"printFixture":{"capture":true,"disposeRejection":rejection}}]));
            let report = read_fixture_report(&fixture, "print-report.json");
            let wire = stringify_lossless(&report);
            if index == 0 {
                assert!(wire.contains("EPRINT") && wire.contains(r"dispose-\ud800"), "{wire}");
            } else {
                assert!(wire.contains(r"raw-dispose-\udc00"), "{wire}");
            }
            if mode == "print-json" { golden(&fixture, &format!("print_dispose_rejection_{index}"), &outcome); }
        }
    }
}

#[test]
fn print_text_skips_empty_initial_message_even_with_images() {
    let fixture = Fixture::new();
    let outcome = fixture.run(
        "print-text",
        &[""],
        json!([{
            "text":"image-only request should not run", "endTurn":"image-done", "toolId":"image-call",
            "initialImages":[{"type":"image","mimeType":"image/png","data":"iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVQIHWP4z8DwHwAFgAI/ScLbtAAAAABJRU5ErkJggg=="}]
        }]),
    );
    assert_text(&outcome, &[]);
}

#[test]
fn print_json_sends_initial_images_with_the_initial_message() {
    let fixture = Fixture::new();
    let native = fixture.run(
        "print-json",
        &["describe the image"],
        json!([{
            "text":"a pixel", "endTurn":"described", "toolId":"image-call",
            "initialImages":[{"type":"image","mimeType":"image/png","data":"iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVQIHWP4z8DwHwAFgAI/ScLbtAAAAABJRU5ErkJggg=="}]
        }]),
    );
    assert!(
        native
            .0
            .iter()
            .any(|line| line.contains(r#""role":"user""#) && line.contains(r#""mimeType":"image/png""#)),
        "user message carries the initial image: {:?}",
        native.0
    );
    assert_output(
        &fixture,
        "print_json_sends_initial_images_with_the_initial_message",
        "print-json",
        &native,
        0,
        "",
    );
}

/// QA r83: an image for a text-only model reaches the provider as a placeholder; print mode tells the
/// user on stderr and keeps stdout to the reply (Supervisor-approved 2026-12-08).
#[test]
fn print_text_warns_on_stderr_when_the_model_cannot_see_initial_images() {
    let fixture = Fixture::new();
    let outcome = fixture.run(
        "print-text",
        &["describe the image"],
        json!([{
            "text":"no image here", "endTurn":"described", "toolId":"image-call", "textOnlyModel": true,
            "initialImages":[{"type":"image","mimeType":"image/png","data":"iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVQIHWP4z8DwHwAFgAI/ScLbtAAAAABJRU5ErkJggg=="}]
        }]),
    );
    assert_eq!(outcome.1, 0, "{outcome:?}");
    assert_eq!(
        outcome.2.trim_end(),
        "Warning: faux-text does not support images; it saw a placeholder instead",
        "{outcome:?}"
    );
    assert_eq!(outcome.0, ["no image here"]);
}

#[test]
fn print_text_omits_end_turn_only_messages() {
    let fixture = Fixture::new();
    let outcome = fixture.run(
        "print-text",
        &["Read package.json"],
        json!([{"endTurn": "pi-monorepo", "toolId": "call-1"}]),
    );
    assert_text(&outcome, &[]);
}

#[test]
fn print_text_sends_follow_up_messages_and_prints_only_the_last_result() {
    let fixture = Fixture::new();
    let outcome = fixture.run(
        "print-text",
        &["first", "second"],
        json!([
            {"text": "first answer", "endTurn": "first", "toolId": "call-1"},
            {"text": "second answer", "endTurn": "second", "toolId": "call-2"}
        ]),
    );
    assert_text(&outcome, &["second answer"]);
}

#[test]
fn done_error_is_reported_in_text_and_json_modes() {
    for mode in ["print-text", "print-json"] {
        let fixture = Fixture::new();
        let outcome = fixture.run(mode, &["hello"], json!([{"stopReason":"error","doneError":true}]));
        assert_eq!(outcome.1, 1, "{outcome:?}");
        assert!(!outcome.2.is_empty(), "{outcome:?}");
        if mode == "print-json" {
            golden(&fixture, "done_error_is_reported_in_text_and_json_modes", &outcome);
        } else {
            assert!(outcome.0.is_empty());
        }
    }
}

#[test]
fn print_text_reports_assistant_errors_and_exits_non_zero() {
    let fixture = Fixture::new();
    let outcome = fixture.run(
        "print-text",
        &["hello"],
        json!([{"text": "", "stopReason": "error", "errorMessage": "provider failure"}]),
    );
    assert_eq!(outcome, (vec![], 1, "provider failure\n".into()));
}
