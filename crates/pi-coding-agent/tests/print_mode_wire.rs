use crate::mode_harness;

use pi_coding_agent::modes::rpc::{DEFAULT_EVENT_TIMEOUT, RpcClient, RpcClientOptions, RpcCommandBody};
use serde::Serialize;
use std::path::{Path, PathBuf};

use crate::shared_executable_script as executable_script;
use mode_harness::{ModeHarness, Normalizer, create_package_dir};
use pi_agent_core::agent::AgentMessage;
use pi_ai::types::AssistantMessage;
use pi_coding_agent::core::session_manager::SessionManager;
use pi_coding_agent::utils::clipboard::copy_to_clipboard;
use pi_coding_agent::utils::clipboard_image::ClipboardEnvironment;
use pi_coding_agent::utils::clipboard_native::{ClipboardError, ClipboardModule};
use pi_js_compat::js_json;
use pi_js_compat::js_json::{JsString, JsValue, parse_lossless, stringify_lossless};
use serde_json::{Value, json};
use std::os::unix::process::CommandExt;
use std::process::{Command, Output, Stdio};
use std::time::Duration;
use std::time::Instant;
use tempfile::TempDir;

// Faux emits cumulative message snapshots; this fills the pipe without a slow large-output drain.
const PRINT_BLOCKED_TEXT_LENGTH: usize = 10_000;
const PRINT_BLOCKED_STDOUT_OBSERVATION: std::time::Duration = std::time::Duration::from_millis(500);
const PRINT_BLOCKED_STDOUT_DRAIN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);
const PRINT_MODE_EXIT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// Collected stdout lines, exit code, and stderr.
type ModeOutcome = (Vec<String>, i32, String);

struct Fixture {
    _root: TempDir,
    cwd: String,
    rust_agent: String,
    rust_sessions: String,
    rust_state: String,
    package_dir: String,
    normalizer: Normalizer,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.package_dir).expect("remove test package directory");
    }
}

impl Fixture {
    fn new() -> Self {
        let root = mode_harness::golden_temp_root();
        let cwd = root.path().join("cwd");
        for directory in [
            cwd.clone(),
            root.path().join("rust/agent"),
            root.path().join("rust/sessions"),
            root.path().join("rust/state"),
        ] {
            std::fs::create_dir_all(&directory).expect("fixture directory");
        }
        let package_dir = create_package_dir(100);
        let normalizer = Normalizer::default()
            .path(&cwd.display().to_string(), "<cwd>")
            .path(&package_dir.display().to_string(), "<pkg>")
            .path(&root.path().display().to_string(), "<tmp>");
        Self {
            cwd: cwd.display().to_string(),

            rust_agent: root.path().join("rust/agent").display().to_string(),
            rust_sessions: root.path().join("rust/sessions").display().to_string(),
            rust_state: root.path().join("rust/state").display().to_string(),
            package_dir: package_dir.display().to_string(),
            normalizer,
            _root: root,
        }
    }

    fn env(&self, mode: &str, prompts: &[&str], responses: impl Into<JsValue>) -> Vec<(&'static str, String)> {
        let responses = responses.into();
        let done_error = responses
            .as_array()
            .unwrap()
            .iter()
            .any(|response| response.get("doneError").and_then(JsValue::as_bool) == Some(true));
        let mut env = vec![
            ("PI_HARNESS_MODE", mode.to_owned()),
            ("PI_HARNESS_CWD", self.cwd.clone()),
            ("PI_HARNESS_PROMPTS", serde_json::to_string(prompts).expect("prompts")),
            ("PI_HARNESS_RESPONSES", stringify_lossless(&responses)),
        ];
        if done_error {
            env.push(("PI_HARNESS_DONE_ERROR", "1".into()));
        }
        if let Some(messages) = responses
            .as_array()
            .unwrap()
            .first()
            .and_then(|response| response.get("initialMessages"))
        {
            env.push(("PI_HARNESS_INITIAL_MESSAGES", stringify_lossless(messages)));
        }
        if let Some(config) = responses
            .as_array()
            .unwrap()
            .first()
            .and_then(|response| response.get("printFixture"))
        {
            env.push(("PI_HARNESS_PRINT_FIXTURE", stringify_lossless(config)));
        }
        let mark_duplicate_turn_guard = responses
            .as_array()
            .unwrap()
            .first()
            .and_then(|response| response.get("markDuplicateTurnGuard"))
            .and_then(JsValue::as_bool)
            == Some(true);
        if mark_duplicate_turn_guard {
            env.push(("PI_HARNESS_MARK_DUPLICATE_TURN_GUARD", "1".to_owned()));
        }
        if let Some(images) = responses
            .as_array()
            .unwrap()
            .first()
            .and_then(|response| response.get("initialImages"))
        {
            env.push(("PI_HARNESS_INITIAL_IMAGES", stringify_lossless(images)));
        }
        let text_only_model = responses
            .as_array()
            .unwrap()
            .first()
            .and_then(|response| response.get("textOnlyModel"))
            .and_then(JsValue::as_bool)
            == Some(true);
        if text_only_model {
            env.push(("PI_HARNESS_TEXT_ONLY_MODEL", "1".to_owned()));
        }
        env
    }

    fn rust_env(&self, mode: &str, prompts: &[&str], responses: impl Into<JsValue>) -> Vec<(&'static str, String)> {
        let mut env = self.env(mode, prompts, responses);
        env.push(("PI_HARNESS_AGENT_DIR", self.rust_agent.clone()));
        env.push(("PI_HARNESS_SESSION_DIR", self.rust_sessions.clone()));
        env.push(("PI_CODING_AGENT_STATE_DIR", self.rust_state.clone()));
        env.push(("PI_HARNESS_PRINT_ROOT", self.rust_state.clone()));
        env.push(("PI_PACKAGE_DIR", self.package_dir.clone()));
        env
    }

    fn run_reload_gate(&self, mode: &str, responses: impl Into<JsValue>) -> ModeOutcome {
        let rust = ModeHarness::spawn_rust(
            &self.rust_env(mode, &["/print-reload-probe"], responses),
            Path::new(&self.cwd),
        );
        release_reload_when_pending(Path::new(&self.rust_state));
        rust.finish()
    }

    fn run_signalled(&self, mode: &str, responses: impl Into<JsValue>, signal: rustix::process::Signal) -> ModeOutcome {
        let rust = ModeHarness::spawn_rust(&self.rust_env(mode, &["pending"], responses), Path::new(&self.cwd));
        signal_when_ready(&rust, Path::new(&self.rust_state), signal);
        rust.finish()
    }

    fn run_repeated_signal(&self, first: rustix::process::Signal, second: rustix::process::Signal) -> ModeOutcome {
        let responses = json!([{"pending":true,"printFixture":{"pendingShutdown":true}}]);
        let native = ModeHarness::spawn_rust(
            &self.rust_env("print-text", &["pending"], responses),
            Path::new(&self.cwd),
        );
        signal_twice_when_shutdown_pending(&native, Path::new(&self.rust_state), first, second);
        native.finish_with_exit_deadline(std::time::Duration::from_secs(5))
    }

    fn run(&self, mode: &str, prompts: &[&str], responses: impl Into<JsValue>) -> ModeOutcome {
        ModeHarness::spawn_rust(&self.rust_env(mode, prompts, responses), Path::new(&self.cwd)).finish()
    }
}

fn resource_diagnostic_process(fixture: &Fixture, args: &[&str]) -> ModeHarness {
    let mut command = Command::new(env!("CARGO_BIN_EXE_pi"));
    command
        .args([
            "--offline",
            "--no-supervisor",
            "--no-session",
            "--no-extensions",
            "--no-skills",
            "--no-prompt-templates",
            "--provider",
            "openai",
            "--model",
            "gpt-4o",
        ])
        .args(args)
        .current_dir(&fixture.cwd)
        .env("HOME", fixture._root.path())
        .env("PI_CODING_AGENT_DIR", &fixture.rust_agent)
        .env("PI_CODING_AGENT_STATE_DIR", &fixture.rust_state)
        .env("PI_PACKAGE_DIR", &fixture.package_dir)
        .env("OPENAI_API_KEY", "fixture-only")
        .env("NO_COLOR", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);
    ModeHarness::spawn(command)
}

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

fn release_reload_when_pending(root: &Path) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while !root.join("print-reload-ready.json").exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "reload dependency must become ready"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    std::thread::sleep(std::time::Duration::from_millis(30));
    assert!(
        !root.join("print-reload-outcome.json").exists(),
        "reload caller must remain pending until its dependency rejects"
    );
    let entries = std::fs::read_to_string(root.join("print-reload-entries.jsonl")).unwrap();
    assert_eq!(
        entries.lines().count(),
        1,
        "runtime lifecycle gate must serialize reload dependencies"
    );
    std::fs::write(root.join("print-reload-release"), "release").unwrap();
}

fn signal_when_ready(harness: &ModeHarness, root: &Path, signal: rustix::process::Signal) {
    let ready = root.join("print-ready.json");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while !ready.exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "pending provider must become ready"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let value: serde_json::Value = serde_json::from_slice(&std::fs::read(ready).unwrap()).unwrap();
    harness.signal_actual_process(u32::try_from(value["pid"].as_u64().unwrap()).unwrap(), signal);
}

fn signal_twice_when_shutdown_pending(
    harness: &ModeHarness,
    root: &Path,
    first: rustix::process::Signal,
    second: rustix::process::Signal,
) {
    signal_when_ready(harness, root, first);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while !root.join("print-shutdown-ready").exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "shutdown must enter the real extension handler"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    signal_when_ready(harness, root, second);
}

fn wait_for_line_count(path: &Path, expected: usize, timeout: std::time::Duration) -> bool {
    let deadline = std::time::Instant::now() + timeout;
    while std::time::Instant::now() < deadline {
        if std::fs::read_to_string(path)
            .ok()
            .is_some_and(|contents| contents.lines().count() >= expected)
        {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    false
}

fn assert_output(fixture: &Fixture, name: &str, mode: &str, outcome: &ModeOutcome, exit: i32, stderr: &str) {
    assert_eq!(outcome.1, exit, "{outcome:?}");
    assert_eq!(outcome.2, stderr, "{name}");
    if mode == "print-json" {
        golden(fixture, name, outcome);
    }
}

fn assert_text(outcome: &ModeOutcome, lines: &[&str]) {
    assert_eq!(outcome.0, lines);
    assert_eq!(outcome.1, 0, "{outcome:?}");
    assert!(outcome.2.is_empty(), "{outcome:?}");
}

fn golden(fixture: &Fixture, name: &str, outcome: &ModeOutcome) {
    let lines = outcome
        .0
        .iter()
        .map(|line| fixture.normalizer.normalize(line))
        .collect::<Vec<_>>();
    mode_harness::assert_golden(&format!("print_mode_wire/{name}"), &lines);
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

fn run_reload_probe(fifo: bool, success: bool) {
    for mode in ["print-text", "print-json"] {
        let fixture = Fixture::new();
        let responses = pi_js_compat::js_json!([{"printFixture":{"reloadProbe":{
            "message":JsString::from("reload-")+JsString::from_utf16(vec![0xd800]),
            "fifo":fifo,"success":success
        }}}]);
        let native = fixture.run_reload_gate(mode, responses);
        let outcome = |root: &str| {
            pi_js_compat::js_json::parse_lossless(
                std::fs::read_to_string(Path::new(root).join("print-reload-outcome.json")).unwrap(),
            )
            .unwrap()
        };
        let expected = if success {
            pi_js_compat::js_json!({"returned":true,"oldContextIdle":true})
        } else {
            pi_js_compat::js_json!({"rejected":{"kind":"error","value":{"name":"Error","message":JsString::from("reload-")+JsString::from_utf16(vec![0xd800])},"typeError":false}})
        };
        assert_output(
            &fixture,
            &format!("print_reload_fifo_{fifo}_success_{success}"),
            mode,
            &native,
            0,
            "",
        );
        assert_eq!(outcome(&fixture.rust_state), expected);
    }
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

fn read_fixture_report(fixture: &Fixture, file: &str) -> JsValue {
    pi_js_compat::js_json::parse_lossless(std::fs::read_to_string(Path::new(&fixture.rust_state).join(file)).unwrap())
        .unwrap()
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

// Lossless image wire and persisted branch resume.

const IMAGE: &str = r#"{"before":{"\ud800":["\udfff",null]},"type":"image","middle":17,"data":"AA==","mimeType":"image/png","after":[{"nested":"\ud800"}]}"#;

fn message() -> JsValue {
    js_json::parse_lossless(format!(r#"{{"role":"user","content":[{IMAGE}],"timestamp":1}}"#)).unwrap()
}

fn image_wire(message: &JsValue) -> String {
    js_json::stringify_lossless(&message["content"][0])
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

fn assistant(content: Value) -> Value {
    json!({"role":"assistant","api":"openai-responses","provider":"openai","model":"smoke-fixture",
        "usage":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0,"totalTokens":0,
            "cost":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0,"total":0}},
        "content":[content],"stopReason":"stop","timestamp":4})
}

fn seed(root: &Path, messages: &[Value]) -> Value {
    let path = |path: &Path| JsString::from(path.to_str().unwrap());
    let mut session = SessionManager::create(&path(root), Some(&path(&root.join("sessions"))), None).unwrap();
    session
        .set_metadata_control_db_path(Some(&path(&root.join("state/control.sqlite"))), Default::default())
        .unwrap();
    let mut append = |message: Value| {
        session
            .append_message(js_json::from_value(&JsValue::from(message)).unwrap())
            .unwrap()
    };
    let first = append(json!({"role":"user","content":"First question","timestamp":1}));
    append(json!({"role":"user","content":"Discarded sibling","timestamp":2}));
    session.branch(&first).unwrap();
    for message in messages {
        session
            .append_message(js_json::from_value(&JsValue::from(message.clone())).unwrap())
            .unwrap();
    }
    session.persist_for_recovery().unwrap();
    session.set_session_goal_json(&JsString::from(json!({"objective":"Verify resumed tool state","branch":"smoke","createdAt":"2026-01-01T00:00:00Z","pausedAt":"2026-01-01T00:01:00Z","pauseReason":"Paused by user."}).to_string())).unwrap();
    json!({"path":session.get_session_file().unwrap().to_utf8().unwrap(),"sessionId":session.get_session_id().to_utf8().unwrap(),"leaf":session.get_leaf_id().unwrap().to_utf8().unwrap()})
}

fn rpc_process(root: &Path, file: &str) -> ModeHarness {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_pi"));
    cmd.args(["--mode", "rpc", "--session", file])
        .env("PI_CODING_AGENT_DIR", root.join("agent"))
        .env("PI_CODING_AGENT_STATE_DIR", root.join("state"))
        .env("PI_OFFLINE", "1")
        .current_dir(root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);
    ModeHarness::spawn(cmd)
}

fn rpc(process: &mut ModeHarness, command: Value) -> Value {
    let id = command["id"].as_str().unwrap();
    process.send(&command.to_string());
    serde_json::from_str(&process.wait_for_id(id)).unwrap()
}

fn call_end_turn(process: &mut ModeHarness) -> Value {
    // end_turn needs no tool approval, so no select dialog precedes the response.
    process
        .send(&json!({"id":"finish","type":"call_tool","toolName":"end_turn","params":{"reason":"Done"}}).to_string());
    serde_json::from_str(&process.wait_for_id("finish")).unwrap()
}

fn check_resumed_branch(late_user: bool) {
    let temp = mode_harness::golden_temp_root();
    let root = temp.path();
    std::fs::create_dir(root.join("state")).unwrap();
    let mut messages = vec![assistant(json!({"type":"text","text":"Visible answer"}))];
    if late_user {
        messages.push(
            json!({"role":"user","content":[{"type":"text","text":"New direction"}],"inputSource":"rpc","timestamp":5}),
        );
        messages.push(assistant(json!({"type":"thinking","thinking":"Private only"})));
    }
    let fixture = seed(root, &messages);
    let mut process = rpc_process(root, fixture["path"].as_str().unwrap());
    let state = rpc(&mut process, json!({"id":"state","type":"get_state"}));
    assert_eq!(state["data"]["sessionId"], fixture["sessionId"], "{state}");
    assert_eq!(state["data"]["sessionFile"], fixture["path"]);
    let tree = rpc(&mut process, json!({"id":"tree","type":"get_entries"}));
    assert_eq!(tree["data"]["leafId"], fixture["leaf"], "{tree}");
    let history = rpc(&mut process, json!({"id":"history","type":"get_messages"}));
    messages.insert(0, json!({"role":"user","content":"First question","timestamp":1}));
    assert_eq!(history["data"]["messages"], json!(messages));
    let tools = rpc(&mut process, json!({"id":"tools","type":"get_tools"}));
    for name in ["manage_goal", "end_turn", "send_agent_message"] {
        assert!(
            tools["data"]["tools"]
                .as_array()
                .unwrap()
                .iter()
                .any(|tool| tool["name"] == name),
            "missing {name}: {tools}"
        );
    }
    let status = rpc(
        &mut process,
        json!({"id":"goal","type":"call_tool","toolName":"manage_goal","params":{"action":"status"}}),
    );
    assert_eq!(
        status["data"]["result"]["details"]["objective"], "Verify resumed tool state",
        "{status}"
    );
    assert_eq!(
        status["data"]["result"]["content"][0]["text"],
        "Goal paused: Paused by user."
    );
    let end = call_end_turn(&mut process);
    assert_eq!(end["success"], true, "{end}");
    if late_user {
        assert_eq!(end["data"]["result"]["isError"], true, "{end}");
        assert_eq!(
            end["data"]["result"]["content"][0]["text"],
            pi_coding_agent::core::tools::end_turn::MISSING_VISIBLE_REPLY_ERROR
        );
    } else {
        assert_eq!(end["data"]["result"]["terminate"], true, "{end}");
    }
    process.close_stdin();
    let (events, code, stderr) = process.finish_with_exit_deadline(Duration::from_secs(10));
    assert_eq!(code, 0, "{stderr}");
    assert!(
        !events
            .iter()
            .any(|line| serde_json::from_str::<Value>(line).unwrap()["type"] == "agent_start")
    );
    let normalizer = Normalizer::default().path(root.to_str().unwrap(), "<tmp>");
    let lines = events.iter().map(|line| normalizer.normalize(line)).collect::<Vec<_>>();
    mode_harness::assert_golden(
        &format!("print_mode_wire/persisted_branch_late_user_{late_user}"),
        &lines,
    );
}

#[test]
fn persisted_branch_resumes_in_real_rpc_without_inference() {
    check_resumed_branch(false);
    check_resumed_branch(true);
}

// Typed Rust RPC client against the real native harness.

fn check_wire<T: Serialize>(
    log: &Path,
    command: &str,
    field: Option<&str>,
    result: Result<T, impl std::fmt::Display>,
) -> Result<(), String> {
    let result = result.map_err(|error| format!("{command}: {error}"))?;
    let text = std::fs::read_to_string(log).map_err(|error| error.to_string())?;
    let wire = text
        .lines()
        .rev()
        .filter_map(|line| js_json::parse_lossless(line).ok())
        .find(|value| {
            value.get("type").and_then(JsValue::as_string) == Some(&"response".into())
                && value.get("command").and_then(JsValue::as_string) == Some(&command.into())
        })
        .ok_or_else(|| format!("{command}: no wire response"))?;
    let data = wire
        .get("data")
        .ok_or_else(|| format!("{command}: missing wire data"))?;
    let expected = match field {
        Some(field) => data.get(field).ok_or_else(|| format!("{command}: missing {field}"))?,
        None => data,
    };
    let actual = js_json::to_value(&result).map_err(|error| error.to_string())?;
    if &actual != expected {
        return Err(format!("{command}: decoded {actual:?}, wire {expected:?}"));
    }
    Ok(())
}

fn create_server_options(root: &Path) -> RpcClientOptions {
    let proxy =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/modes/print_mode_wire/rpc_wire_proxy.py");
    for name in ["cwd", "agent", "sessions", "state", "package"] {
        std::fs::create_dir(root.join(name)).unwrap();
    }
    // The system prompt cites the package docs; a package under the fixed-length
    // root keeps token estimates independent of the build's target directory.
    mode_harness::install_package_assets(&root.join("package"));
    std::fs::write(
        root.join("agent/settings.json"),
        r#"{"compaction":{"enabled":false,"keepRecentMessages":1,"reserveTokens":100},"retry":{"enabled":false}}"#,
    )
    .unwrap();
    let mut options = RpcClientOptions {
        executable_path: Some("/usr/bin/python3".into()),
        cli_path: Some(proxy.to_str().unwrap().into()),
        cwd: Some(root.join("cwd").to_str().unwrap().into()),
        ..Default::default()
    };
    for (name, value) in [
        ("PI_NATIVE_MODE_HARNESS",env!("CARGO_BIN_EXE_pi-mode-harness").into()),
        ("PI_RPC_WIRE_LOG",root.join("wire.jsonl").display().to_string()),
        ("PI_HARNESS_MODE","rpc".into()),
        ("PI_HARNESS_CWD",root.join("cwd").display().to_string()),
        ("PI_PACKAGE_DIR",root.join("package").display().to_string()),
        ("PI_HARNESS_AGENT_DIR",root.join("agent").display().to_string()),
        ("PI_HARNESS_SESSION_DIR",root.join("sessions").display().to_string()),
        ("PI_CODING_AGENT_STATE_DIR",root.join("state").display().to_string()),
        ("PI_HARNESS_RPC_ROOT",root.join("state").display().to_string()),
        ("PI_HARNESS_RESPONSES",r#"[{"text":"first","endTurn":"done","toolId":"first"},{"text":"second","endTurn":"done","toolId":"second"},{"text":"summary"},{"text":"turn prefix summary"}]"#.into()),
        ("PI_HARNESS_RPC_FIXTURE",r#"{"uiProbe":true,"detachProbe":true}"#.into()),
    ] { options.env.insert(name.into(),value.into()); }
    options
}

fn assert_rpc_client_response_golden(log: &Path, name: &str) {
    let root = log.parent().unwrap();
    let normalizer = Normalizer::default().path(root.to_str().unwrap(), "<tmp>");
    let wire = std::fs::read_to_string(log).unwrap();
    let entry_id = regex::Regex::new(r#""(entryId|firstKeptEntryId)":"[0-9a-f]{8}""#).unwrap();
    let lines = wire
        .lines()
        .filter(|line| js_json::parse_lossless(*line).unwrap()["type"] == JsValue::String("response".into()))
        .map(|line| {
            entry_id
                .replace_all(&normalizer.normalize(line), r#""$1":"<entryId>""#)
                .into_owned()
        })
        .collect::<Vec<_>>();
    mode_harness::assert_golden(&format!("print_mode_wire/rpc_client_{name}"), &lines);
}

async fn start_server() -> (tempfile::TempDir, RpcClient, PathBuf) {
    let root = mode_harness::golden_temp_root();
    let client = RpcClient::new(create_server_options(root.path()));
    client.start().await.unwrap();
    let log = root.path().join("wire.jsonl");
    (root, client, log)
}

async fn seed_prompt(client: &RpcClient, scenario: &str, step: &str, message: impl Into<JsString>) {
    // Collection starts before the prompt acknowledgment, including any remaining server startup.
    client
        .prompt_and_wait(message, None, DEFAULT_EVENT_TIMEOUT)
        .await
        .unwrap_or_else(|error| panic!("{scenario}: {step} seed prompt failed: {error}"));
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

// Clipboard text private-process selection, error and lifetime scenarios.

struct NativeClipboard {
    root: PathBuf,
    fails: bool,
}

impl ClipboardModule for NativeClipboard {
    fn get_text(&self) -> Result<String, ClipboardError> {
        unreachable!("copy module never reads text")
    }

    fn set_text(&self, text: &str) -> Result<(), ClipboardError> {
        std::fs::write(self.root.join("native-input"), text).unwrap();
        if self.fails {
            Err(ClipboardError::new("native failed"))
        } else {
            Ok(())
        }
    }

    fn has_image(&self) -> Result<bool, ClipboardError> {
        unreachable!("copy module never reads images")
    }

    fn get_image_binary(&self) -> Result<Vec<u8>, ClipboardError> {
        unreachable!("copy module never reads images")
    }
}

async fn run_native_child(root: &Path) {
    pi_coding_agent::utils::uncaught::install_uncaught_handler();
    let crash_root = root.to_path_buf();
    pi_coding_agent::utils::uncaught::set_process_crash_handler(Some(std::sync::Arc::new(move |error| {
        if let Some(error) = error.downcast_ref::<pi_js_compat::node_error::NativeNodeError>() {
            std::fs::write(crash_root.join("uncaught.json"), stringify_lossless(&error.value())).unwrap();
        }
        std::process::exit(1);
    })));
    let config = parse_lossless(std::fs::read_to_string(root.join("config.json")).unwrap()).unwrap();
    let variables = config
        .get("env")
        .unwrap()
        .as_object()
        .unwrap()
        .iter()
        .map(|(key, value)| (key.to_utf8().unwrap(), value.as_string().unwrap().clone()))
        .collect();
    let environment = ClipboardEnvironment::new(
        config.get("platform").unwrap().as_string().unwrap().to_utf8().unwrap(),
        variables,
    );
    let native = NativeClipboard {
        root: root.to_path_buf(),
        fails: config.get("nativeError").and_then(JsValue::as_bool) == Some(true),
    };
    let available = config.get("nativeAvailable").and_then(JsValue::as_bool) == Some(true);
    if config.get("closeStdout").and_then(JsValue::as_bool) == Some(true) {
        std::fs::write(root.join("copy-ready"), "ready").unwrap();
        while !root.join("copy-release").exists() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }
    let result = copy_to_clipboard(
        config.get("text").unwrap().as_string().unwrap(),
        &environment,
        available.then_some(&native as &dyn ClipboardModule),
    )
    .await;
    let report = match result {
        Ok(()) => json!({"copied":true}),
        Err(error) => json!({"error":{"name":"Error","message":error.message().to_utf8().unwrap()}}),
    };
    std::fs::write(root.join("result.json"), serde_json::to_vec(&report).unwrap()).unwrap();
    if config.get("asyncError").and_then(JsValue::as_bool) == Some(true) {
        // A live fixture process lets the real deferred uncaught boundary run.
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    if config.get("closeStdout").and_then(JsValue::as_bool) == Some(true) {
        // Avoid a later libtest status write becoming a different broken-pipe fault.
        std::process::exit(0);
    }
    let wl_copy_is_configured = config.get("tools").unwrap().get("wl-copy").is_some();
    let wl_copy_name = JsString::from("wl-copy");
    let wl_copy_is_non_executable = config
        .get("nonExecutable")
        .and_then(JsValue::as_array)
        .is_some_and(|tools| tools.iter().any(|name| name.as_string() == Some(&wl_copy_name)));
    let should_wait_for_wl_copy = config.get("asyncError").and_then(JsValue::as_bool) != Some(true)
        && wl_copy_is_configured
        && !wl_copy_is_non_executable;
    if should_wait_for_wl_copy {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !root.join("wl-copy.finished").exists() {
            assert!(Instant::now() < deadline, "private unref stdin writer must drain");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
}

fn configure_command(command: &mut Command, root: &Path, bin: &Path, config: &Value) {
    for name in [
        "DISPLAY",
        "WAYLAND_DISPLAY",
        "XDG_SESSION_TYPE",
        "XDG_CURRENT_DESKTOP",
        "TERMUX_VERSION",
        "SSH_CONNECTION",
        "SSH_CLIENT",
        "MOSH_CONNECTION",
        "WSL_DISTRO_NAME",
        "WSL_INTEROP",
    ] {
        command.env_remove(name);
    }
    for (key, value) in config["env"].as_object().unwrap() {
        command.env(key, value.as_str().unwrap());
    }
    command.env("PI_CLIPBOARD_TEXT_STATE", root).env("PATH", bin);
}

fn collect_output(mut command: Command, close_stdout: bool, root: &Path) -> Output {
    use std::process::Stdio;
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = command.spawn().unwrap();
    if close_stdout {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !root.join("copy-ready").exists() {
            assert!(Instant::now() < deadline, "copy must reach the closed-stdout boundary");
            std::thread::sleep(Duration::from_millis(5));
        }
        drop(child.stdout.take());
        std::fs::write(root.join("copy-release"), "release").unwrap();
    }
    child.wait_with_output().unwrap()
}

fn tool_trace(root: &Path) -> Vec<Value> {
    std::fs::read_to_string(root.join("trace.jsonl"))
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn assert_detached_writers(root: &Path, config: &Value) {
    let Some(tools) = config.get("detachedTools").and_then(Value::as_array) else {
        return;
    };
    let parent_group = config["parentPgid"].as_i64().expect("parent process group");
    for tool in tools {
        let name = tool.as_str().expect("detached tool name");
        let child_group = std::fs::read_to_string(root.join(format!("{name}.pgid")))
            .expect("detached writer process group")
            .trim()
            .parse::<i64>()
            .expect("numeric process group");
        assert_ne!(
            child_group, parent_group,
            "{name} must leave its parent's process group"
        );
    }
}

fn configured_tool_is_executable(config: &Value, tool: &str) -> bool {
    let configured = config["tools"].get(tool).is_some();
    let marked_non_executable = config["nonExecutable"]
        .as_array()
        .is_some_and(|tools| tools.iter().any(|name| name == tool));
    configured && !marked_non_executable
}

fn await_tools(root: &Path, config: &Value) {
    let should_wait_for_wl_copy = config["asyncError"] != true && configured_tool_is_executable(config, "wl-copy");
    if should_wait_for_wl_copy {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !root.join("wl-copy.finished").exists() {
            assert!(Instant::now() < deadline, "private wl-copy must finish");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

fn assert_clipboard_selection(name: &str, trace: &[Value], copied: &Value, osc_count: usize) {
    let (programs, osc, success): (&[&str], usize, bool) = match name {
        "nonzero-wl-copy" | "early-wl-copy-epipe" => (&["wl-copy", "xclip"], 0, true),
        "successful-wl-copy" | "wayland-writer-detached" => (&["wl-copy"], 0, true),
        "remote-wl-copy" => (&["wl-copy"], 1, true),
        "native-local" | "remote-success-survives-osc-cap" => (&[], 0, true),
        "native-remote" | "no-display" | "missing-wayland-writer-no-x11" | "osc-limit-exact" | "osc-raw-utf16" => {
            (&[], 1, true)
        }
        "native-fail-pbcopy" => (&["pbcopy"], 0, true),
        "pbcopy-fail-osc" => (&["pbcopy"], 1, true),
        "linux-skip-native"
        | "missing-wayland-writer-x11"
        | "empty-remote-is-local"
        | "x11-writer-detached"
        | "missing-wayland-writer"
        | "nonexecutable-wayland-writer" => (&["xclip"], 0, true),
        "termux-first" => (&["termux-clipboard-set"], 0, true),
        "termux-failure-x11" => (&["termux-clipboard-set", "xclip"], 0, true),
        "x11-fallback-xsel" | "early-xclip-epipe-xsel" | "x11-writer-timeout-xsel" => (&["xclip", "xsel"], 0, true),
        "x11-all-fail-osc" => (&["xclip", "xsel"], 1, true),
        "remote-client" | "remote-mosh" => (&["xclip"], 1, true),
        "win32-command-selection-only" => (&["clip"], 0, true),
        "execsync-whole-call-timeout" => (&["pbcopy"], 0, false),
        "osc-limit-exceeded" | "osc-broken-pipe" => (&[], 0, false),
        _ => panic!("missing clipboard expectation: {name}"),
    };
    let actual = trace
        .iter()
        .map(|entry| entry["program"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(actual, programs, "{name}");
    assert_eq!(osc_count, osc, "{name}");
    assert_eq!(copied["copied"].as_bool() == Some(true), success, "{name}");
}

fn assert_clipboard_process(root: &Path, name: &str, config: &Value, native: Output) {
    let async_error = config["asyncError"] == true;
    assert_eq!(
        native.status.code(),
        Some(if async_error { 1 } else { 0 }),
        "{}",
        String::from_utf8_lossy(&native.stderr)
    );
    await_tools(root, config);
    assert_detached_writers(root, config);
    let report = if async_error {
        std::fs::read_to_string(root.join("uncaught.json")).unwrap()
    } else {
        std::fs::read_to_string(root.join("result.json")).unwrap()
    };
    let report_value: Value = serde_json::from_str(&report).unwrap();
    let mut observed = vec![report];
    let trace = tool_trace(root);
    observed.extend(trace.iter().map(Value::to_string));
    let wire = parse_lossless(std::fs::read_to_string(root.join("config.json")).unwrap()).unwrap();
    let expected = wire["text"].as_string().unwrap().to_utf8_lossy();
    for filename in config["tools"]
        .as_object()
        .unwrap()
        .keys()
        .map(|tool| format!("{tool}.input"))
        .chain(std::iter::once("native-input".to_owned()))
    {
        if let Ok(bytes) = std::fs::read(root.join(&filename)) {
            assert_eq!(bytes, expected.as_bytes(), "{name}: {filename}");
            observed.push(json!({"input":filename,"bytes":bytes.len()}).to_string());
        }
    }
    let osc = native
        .stdout
        .split(|byte| *byte == 0x1b)
        .filter(|chunk| chunk.starts_with(b"]52;c;"))
        .map(|chunk| chunk.iter().copied().take_while(|byte| *byte != 7).collect::<Vec<_>>())
        .collect::<Vec<_>>();
    for sequence in &osc {
        assert_eq!(
            &sequence[6..],
            pi_js_compat::base64::btoa(expected.as_bytes()).as_bytes(),
            "{name}: OSC52 bytes"
        );
    }
    assert_clipboard_selection(name, &trace, &report_value, osc.len());
    observed.push(json!({"osc52":osc.len()}).to_string());
    let normalizer = Normalizer::default().path(root.to_str().unwrap(), "<tmp>");
    let observed = observed
        .iter()
        .map(|line| normalizer.normalize(line))
        .collect::<Vec<_>>();
    mode_harness::assert_golden(&format!("print_mode_wire/clipboard_{name}"), &observed);
}

fn cases() -> Vec<(&'static str, Value)> {
    let x11 = json!({"DISPLAY":":fixture"});
    let wayland = json!({"DISPLAY":":fixture","WAYLAND_DISPLAY":"fixture","XDG_SESSION_TYPE":"wayland"});
    let mut cases = platform_clipboard_cases(&x11, &wayland);
    cases.extend(clipboard_fallback_cases(&x11, &wayland));
    let mut early = clipboard_case("linux", wayland, json!({"wl-copy":27,"xclip":0}), false, false);
    early["earlyExit"] = json!(["wl-copy"]);
    cases.push(("early-wl-copy-epipe", early));
    let mut early_xclip = clipboard_case("linux", x11.clone(), json!({"xclip":27,"xsel":0}), false, false);
    early_xclip["earlyExit"] = json!(["xclip"]);
    cases.push(("early-xclip-epipe-xsel", early_xclip));
    let mut x11_timeout = clipboard_case("linux", x11.clone(), json!({"xclip":0,"xsel":0}), false, false);
    x11_timeout["delayRead"] = json!({"xclip":7});
    cases.push(("x11-writer-timeout-xsel", x11_timeout));
    #[cfg(target_os = "linux")]
    {
        let mut x11_detached = clipboard_case("linux", x11.clone(), json!({"xclip":0}), false, false);
        x11_detached["detachedTools"] = json!(["xclip"]);
        cases.push(("x11-writer-detached", x11_detached));
        let mut wayland_detached = clipboard_case(
            "linux",
            json!({"WAYLAND_DISPLAY":"fixture","XDG_SESSION_TYPE":"wayland"}),
            json!({"wl-copy":0}),
            false,
            false,
        );
        wayland_detached["detachedTools"] = json!(["wl-copy"]);
        cases.push(("wayland-writer-detached", wayland_detached));
    }
    let missing = clipboard_case(
        "linux",
        json!({"DISPLAY":":fixture","WAYLAND_DISPLAY":"fixture"}),
        json!({"xclip":0}),
        false,
        false,
    );
    cases.push(("missing-wayland-writer", missing));
    let mut denied = clipboard_case(
        "linux",
        json!({"DISPLAY":":fixture","WAYLAND_DISPLAY":"fixture"}),
        json!({"wl-copy":0,"xclip":0}),
        false,
        false,
    );
    denied["nonExecutable"] = json!(["wl-copy"]);
    cases.push(("nonexecutable-wayland-writer", denied));
    let mut broken_stdout = clipboard_case("linux", json!({}), json!({}), false, false);
    broken_stdout["asyncError"] = json!(true);
    broken_stdout["closeStdout"] = json!(true);
    cases.push(("osc-broken-pipe", broken_stdout));
    for (name, length) in [("osc-limit-exact", 75000), ("osc-limit-exceeded", 75001)] {
        let mut config = clipboard_case("linux", json!({}), json!({}), false, false);
        config["text"] = json!("x".repeat(length));
        cases.push((name, config));
    }
    let mut remote_large = clipboard_case(
        "darwin",
        json!({"DISPLAY":":fixture","SSH_CLIENT":"remote"}),
        json!({}),
        true,
        false,
    );
    remote_large["text"] = json!("x".repeat(75001));
    cases.push(("remote-success-survives-osc-cap", remote_large));
    let mut raw = clipboard_case("linux", json!({}), json!({}), false, false);
    raw["rawText"] = json!(true);
    cases.push(("osc-raw-utf16", raw));
    let mut blocked = clipboard_case("darwin", x11, json!({"pbcopy":0}), false, false);
    blocked["text"] = json!("x".repeat(2 * 1024 * 1024));
    blocked["delayRead"] = json!({"pbcopy":6});
    cases.push(("execsync-whole-call-timeout", blocked));
    cases
}

fn clipboard_case(platform: &str, env: Value, tools: Value, native: bool, fails: bool) -> Value {
    json!({"platform":platform,"text":"copied text","env":env,"tools":tools,"nativeAvailable":native,"nativeError":fails})
}

fn platform_clipboard_cases(x11: &Value, wayland: &Value) -> Vec<(&'static str, Value)> {
    vec![
        (
            "nonzero-wl-copy",
            clipboard_case("linux", wayland.clone(), json!({"wl-copy":27,"xclip":0}), false, false),
        ),
        (
            "successful-wl-copy",
            clipboard_case("linux", wayland.clone(), json!({"wl-copy":0,"xclip":0}), false, false),
        ),
        (
            "remote-wl-copy",
            clipboard_case(
                "linux",
                json!({"WAYLAND_DISPLAY":"fixture","SSH_CONNECTION":"remote"}),
                json!({"wl-copy":0}),
                false,
                false,
            ),
        ),
        (
            "native-local",
            clipboard_case("darwin", x11.clone(), json!({"pbcopy":0}), true, false),
        ),
        (
            "native-remote",
            clipboard_case(
                "darwin",
                json!({"DISPLAY":":fixture","SSH_CONNECTION":"remote"}),
                json!({"pbcopy":0}),
                true,
                false,
            ),
        ),
        (
            "native-fail-pbcopy",
            clipboard_case("darwin", x11.clone(), json!({"pbcopy":0}), true, true),
        ),
        (
            "pbcopy-fail-osc",
            clipboard_case("darwin", x11.clone(), json!({"pbcopy":1}), true, true),
        ),
        (
            "linux-skip-native",
            clipboard_case("linux", x11.clone(), json!({"xclip":0}), true, false),
        ),
        (
            "win32-command-selection-only",
            clipboard_case("win32", json!({}), json!({"clip":0}), false, false),
        ),
    ]
}

fn clipboard_fallback_cases(x11: &Value, wayland: &Value) -> Vec<(&'static str, Value)> {
    vec![
        (
            "termux-first",
            clipboard_case(
                "linux",
                json!({"TERMUX_VERSION":"fixture","DISPLAY":":fixture"}),
                json!({"termux-clipboard-set":0,"xclip":0}),
                false,
                false,
            ),
        ),
        (
            "termux-failure-x11",
            clipboard_case(
                "linux",
                json!({"TERMUX_VERSION":"fixture","DISPLAY":":fixture"}),
                json!({"termux-clipboard-set":1,"xclip":0}),
                false,
                false,
            ),
        ),
        (
            "missing-wayland-writer-x11",
            clipboard_case("linux", wayland.clone(), json!({"xclip":0}), false, false),
        ),
        (
            "missing-wayland-writer-no-x11",
            clipboard_case("linux", json!({"WAYLAND_DISPLAY":"fixture"}), json!({}), false, false),
        ),
        (
            "x11-fallback-xsel",
            clipboard_case("linux", x11.clone(), json!({"xclip":1,"xsel":0}), false, false),
        ),
        (
            "x11-all-fail-osc",
            clipboard_case("linux", x11.clone(), json!({"xclip":1,"xsel":1}), false, false),
        ),
        (
            "no-display",
            clipboard_case("linux", json!({}), json!({}), false, false),
        ),
        (
            "remote-client",
            clipboard_case(
                "linux",
                json!({"DISPLAY":":fixture","SSH_CLIENT":"0"}),
                json!({"xclip":0}),
                false,
                false,
            ),
        ),
        (
            "remote-mosh",
            clipboard_case(
                "linux",
                json!({"DISPLAY":":fixture","MOSH_CONNECTION":" "}),
                json!({"xclip":0}),
                false,
                false,
            ),
        ),
        (
            "empty-remote-is-local",
            clipboard_case(
                "linux",
                json!({"DISPLAY":":fixture","SSH_CLIENT":"","MOSH_CONNECTION":""}),
                json!({"xclip":0}),
                false,
                false,
            ),
        ),
    ]
}

fn write_config(path: &Path, config: &Value) {
    let mut wire = JsValue::from(config.clone());
    if config["rawText"] == true {
        wire.as_object_mut().unwrap().insert(
            "text".into(),
            JsValue::String(JsString::from_utf16(vec![0x61, 0xd800, 0x62, 0xdc00, 0xd83e, 0xdd80])),
        );
    }
    std::fs::write(path, stringify_lossless(&wire)).unwrap();
}

#[tokio::test]
async fn clipboard_text_process_matrix() {
    run_matrix(None).await;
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

#[cfg(target_os = "linux")]
fn process_group_of(pid: u32) -> i64 {
    let output = Command::new("ps")
        .args(["-o", "pgid=", "-p", &pid.to_string()])
        .output()
        .expect("query process group");
    assert!(output.status.success(), "ps must report the test process group");
    String::from_utf8(output.stdout)
        .expect("numeric process group output")
        .trim()
        .parse()
        .expect("numeric process group")
}

#[cfg(target_os = "linux")]
fn with_parent_process_group(mut config: Value) -> Value {
    if config.get("detachedTools").is_some() {
        config["parentPgid"] = json!(process_group_of(std::process::id()));
    }
    config
}

#[cfg(not(target_os = "linux"))]
fn with_parent_process_group(config: Value) -> Value {
    config
}

async fn run_matrix(selected: Option<&str>) {
    if let Some(root) = std::env::var_os("PI_CLIPBOARD_TEXT_CHILD") {
        run_native_child(Path::new(&root)).await;
        return;
    }
    for (name, config) in cases().into_iter().filter(|(name, _)| {
        selected.map_or(
            *name != "execsync-whole-call-timeout"
                && *name != "x11-writer-timeout-xsel"
                && *name != "osc-broken-pipe"
                && *name != "missing-wayland-writer"
                && *name != "nonexecutable-wayland-writer",
            |selected| selected == *name,
        )
    }) {
        let config = with_parent_process_group(config);
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let bin = root.join("bin");
        std::fs::create_dir(&bin).unwrap();
        for tool in config["tools"].as_object().unwrap().keys() {
            executable_script::write_executable_script(
                &bin.join(tool),
                include_str!("fixtures/clipboard_text_tool.py"),
            );
            if config["nonExecutable"]
                .as_array()
                .is_some_and(|tools| tools.iter().any(|name| name == tool))
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(bin.join(tool), std::fs::Permissions::from_mode(0o600)).unwrap();
            }
        }
        let native_root = root.join("native");
        std::fs::create_dir(&native_root).unwrap();
        write_config(&native_root.join("config.json"), &config);
        let mut native = Command::new(std::env::current_exe().unwrap());
        native
            .args([
                "print_mode_wire::clipboard_text_process_matrix",
                "--exact",
                "--nocapture",
            ])
            .env("PI_CLIPBOARD_TEXT_CHILD", root.join("native"));
        configure_command(&mut native, &root.join("native"), &bin, &config);
        let native = collect_output(native, config["closeStdout"] == true, &root.join("native"));
        eprintln!("case {name}");
        assert_clipboard_process(&native_root, name, &config, native);
    }
}
