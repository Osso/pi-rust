use super::*;

pub(super) fn spawn_resume_sse_server(target: &Path) -> (u16, Receiver<Vec<u8>>) {
    use serde_json::json;

    let arguments = json!({"path": target, "starter_prompt": "  Run the replacement starter  "});
    let resume = completion_sse(
        json!({"tool_calls": [{
            "index": 0, "id": "call-resume", "type": "function",
            "function": {"name": "resume_session", "arguments": arguments.to_string()}
        }]}),
        "tool_calls",
    );
    let reply = completion_sse(
        json!({
            "role": "assistant",
            "content": "Replacement reply",
            "tool_calls": [{
                "index": 0, "id": "call-replacement-end", "type": "function",
                "function": {"name": "end_turn", "arguments": r#"{"reason":"done"}"#}
            }]
        }),
        "tool_calls",
    );
    let listener = TcpListener::bind("127.0.0.1:0").expect("mock provider listener");
    let port = listener.local_addr().expect("mock provider address").port();
    let (sender, requests) = channel();
    std::thread::spawn(move || {
        for response in [resume, reply] {
            let (stream, _) = listener.accept().expect("mock provider request");
            serve_sse(stream, Some(sender.clone()), &response);
        }
    });
    (port, requests)
}

pub(super) fn is_replacement_starter(message: &Value) -> bool {
    message["role"] == "user" && message["content"][0]["text"] == "Run the replacement starter"
}

pub(super) fn assert_cli_rejects_unrestorable_model(mode_flags: &[&str]) {
    let fixture = fixture();
    let (session_dir, session_id) = seed_unrestorable_model_session(&fixture);
    let mut command = Command::new(env!("CARGO_BIN_EXE_pi"));
    command
        .args(mode_flags)
        .arg("--session-dir")
        .arg(&session_dir)
        .arg("--session")
        .arg(session_id)
        .args(["-p", "question"])
        .current_dir(&fixture.work);
    let mut env = environment(&fixture, &fixture.package_dir);
    env.push(("OPENAI_API_KEY".to_owned(), "fixture-openai-key".to_owned()));
    let output = run(&mut command, &env);
    assert_eq!(output.code, 1, "{}", output.stderr);
    assert_eq!(
        output.stderr.matches(UNRESTORABLE_MODEL_ERROR).count(),
        1,
        "{}",
        output.stderr
    );
    assert!(output.stdout.is_empty(), "{}", output.stdout);
}

pub(super) fn write_scope_marker_rules(fixture: &Fixture) {
    let rules_dir = fixture.agent_dir.join("rules");
    for (scope, marker) in [
        ("", "SHARED_SCOPE_MARKER"),
        ("main", "MAIN_SCOPE_MARKER"),
        ("supervisor", "SUPERVISOR_SCOPE_MARKER"),
        ("sub-agent", "SUB_AGENT_SCOPE_MARKER"),
    ] {
        let directory = if scope.is_empty() {
            rules_dir.clone()
        } else {
            rules_dir.join(scope)
        };
        std::fs::create_dir_all(&directory).expect("rule directory");
        std::fs::write(directory.join("scope.md"), marker).expect("scope rule");
    }
}

pub(super) fn write_supervisor_session_setting(fixture: &Fixture, session_id: &str) {
    std::fs::write(
        fixture.agent_dir.join("settings.json"),
        serde_json::to_vec(&serde_json::json!({
            "supervisor": { "sessionId": session_id },
        }))
        .expect("settings JSON"),
    )
    .expect("settings.json");
}

pub(super) fn assert_extension_inventory(missing: Option<&str>) {
    let fixture = fixture();
    let output = run_extensions_with_optional_executables(&fixture, missing);
    assert_eq!(output.code, 0, "stderr: {}", output.stderr);

    let actual: std::collections::BTreeSet<_> = output
        .stdout
        .lines()
        .filter_map(|line| {
            line.strip_prefix("runtime")
                .and_then(|row| row.split_whitespace().nth(1))
        })
        .collect();
    let expected: std::collections::BTreeSet<_> = pi_coding_agent::main_runner::FIRST_PARTY_EXTENSION_NAMES
        .iter()
        .copied()
        .filter(|name| Some(*name) != missing)
        .collect();
    assert_eq!(
        actual, expected,
        "inventory with {missing:?} missing:\n{}",
        output.stdout
    );
    let count = format!("Loaded extensions ({})", expected.len());
    assert_eq!(output.stdout.lines().next(), Some(count.as_str()));
}

pub(super) fn run_extensions_with_optional_executables(fixture: &Fixture, missing: Option<&str>) -> ProcessOutput {
    let bin = fixture._temp.path().join("bin");
    std::fs::create_dir(&bin).expect("private PATH");
    if missing != Some("browser-cli") {
        std::os::unix::fs::symlink("/bin/true", bin.join("browser-cli")).expect("browser-cli fixture");
    }
    let configured_command = |name| {
        if Some(name) == missing {
            bin.join(name)
        } else {
            PathBuf::from("/bin/true")
        }
    };
    let mut command = Command::new(env!("CARGO_BIN_EXE_pi"));
    command
        .arg("extensions")
        .current_dir(&fixture.work)
        .env("PATH", &bin)
        .env("PI_PYRUN_RUNNER_COMMAND", configured_command("pyrun"));
    run(&mut command, &environment(fixture, &fixture.package_dir))
}

pub(super) fn active_tool_names(output: &str) -> Vec<&str> {
    output
        .lines()
        .filter_map(|line| line.strip_prefix("yes "))
        .filter_map(|rest| rest.split_whitespace().next())
        .collect()
}

pub(super) fn assert_rpc_sandbox_selection(rpc: &mut RpcProcess, profile: &str) {
    rpc.send(serde_json::json!({"id":"sandbox-selector", "type":"prompt", "message":"/sandbox"}));
    let scope = rpc.wait_for_frame("sandbox scope", |frame| frame["title"] == "Save sandbox profile to");
    rpc.send(serde_json::json!({"type":"extension_ui_response", "id":scope["id"], "value":"session"}));
    let choices = rpc.wait_for_frame("sandbox profile", |frame| frame["title"] == "Sandbox profile");
    rpc.send(serde_json::json!({"type":"extension_ui_response", "id":choices["id"], "cancelled":true}));
    assert!(
        choices["options"]
            .as_array()
            .unwrap()
            .contains(&serde_json::json!(format!("{profile} (current)"))),
        "expected {profile} as current: {choices}"
    );
}

pub(super) fn assert_cli_fork_sandbox_selection(sandbox_command: &str, expected: &str) {
    let fixture = fixture();
    std::fs::write(
        fixture.agent_dir.join("settings.json"),
        r#"{"sandboxProfile":"full-access"}"#,
    )
    .unwrap();
    let (session_dir, source_id) = seed_unrestorable_model_session(&fixture);
    let mut source = spawn_rpc_process(&fixture, &session_dir, &source_id);
    source.send(serde_json::json!({"id":"select-model", "type":"set_model", "provider":"openai", "modelId":"gpt-4o"}));
    assert_eq!(source.response("select-model")["success"], true);
    source.send(serde_json::json!({"id":"set", "type":"prompt", "message":sandbox_command}));
    let response = source.response("set");
    assert_eq!(response["success"], true, "{response}");
    assert_rpc_sandbox_selection(&mut source, expected);

    let mut command = Command::new(env!("CARGO_BIN_EXE_pi"));
    command
        .args([
            "--mode",
            "rpc",
            "--offline",
            "--model",
            "openai/gpt-4o",
            "--session-dir",
        ])
        .arg(&session_dir)
        .args(["--fork", &source_id]);
    let mut fork = spawn_rpc_command(&fixture, command);
    fork.send(serde_json::json!({"id":"state", "type":"get_state"}));
    let state = fork.response("state");
    assert_ne!(state["data"]["sessionId"], source_id);
    assert_rpc_sandbox_selection(&mut fork, expected);
}

/// A runner that counts evaluations in its own `ctx`; `wait:<path>` blocks until `<path>` exists,
/// and `pi:<method>[:<text>]` sends that Pi bridge request (with `<text>` as its params) and returns
/// its response as the value.
pub(super) const COUNTING_PYRUN_RUNNER: &str = r#"#!/usr/bin/python3
import json, os, pathlib, sys, time
calls = 0
for line in sys.stdin:
    request = json.loads(line)
    code = request["code"]
    if code.startswith("pi:"):
        method, _, text = code[3:].partition(":")
        print(json.dumps({"type": "pi_request", "id": calls, "method": method, "params": text or None}), flush=True)
        response = json.loads(sys.stdin.readline())
        print(json.dumps({"type": "completed", "executed": code, "value": response}), flush=True)
        continue
    if code.startswith("wait:"):
        release = pathlib.Path(code[5:])
        with open(str(release) + ".started", "a") as started:
            print(os.getpid(), file=started)
        print(json.dumps({"type": "status", "status": "waiting for release"}), flush=True)
        while not release.exists():
            if not release.parent.is_dir():
                sys.exit("Pyrun test fixture was removed before release")
            time.sleep(0.02)
    calls += 1
    print(json.dumps({"type": "completed", "executed": code, "console": [f"calls={calls}"], "value": None}), flush=True)
"#;

pub(super) fn rpc_pyrun(rpc: &mut RpcProcess, id: &str, params: Value) -> Value {
    rpc.send(serde_json::json!({"id": id, "type": "call_tool", "toolName": "pyrun_eval", "params": params}));
    rpc.response(id)
}

pub(super) fn rpc_pyrun_text(response: &Value) -> &str {
    assert_eq!(response["success"], true, "{response}");
    response["data"]["result"]["content"][0]["text"]
        .as_str()
        .expect("pyrun text")
}

pub(super) fn write_isolated_tool_settings(fixture: &Fixture) {
    std::fs::write(
        fixture.agent_dir.join("settings.json"),
        r#"{"approvalPreset":"auto-approve","approvalPolicy":"auto-approve",
           "disabledExtensions":["claude-memory-enrich","claude-memory-session-end"]}"#,
    )
    .expect("settings.json");
}

pub(super) fn spawn_counting_pyrun_rpc(fixture: &Fixture, args: &[&str]) -> RpcProcess {
    let runner = fixture.work.join("counting-pyrun");
    if !runner.exists() {
        crate::shared_executable_script::write_executable_script(&runner, COUNTING_PYRUN_RUNNER);
        write_isolated_tool_settings(fixture);
    }
    let mut command = Command::new(env!("CARGO_BIN_EXE_pi"));
    command
        .args(["--mode", "rpc", "--offline"])
        .args(args)
        .env_remove("PI_HEADLESS_TOOL_AUTO_DETACH_MS")
        .env("PI_PYRUN_RUNNER_COMMAND", &runner);
    spawn_rpc_command(fixture, command)
}

/// Unnamed calls get a fresh `ctx`, a name keeps its `ctx`, and a busy name rejects a second call.
pub(super) fn assert_direct_rpc_pyrun_session_id_rules(fixture: &Fixture, rpc: &mut RpcProcess) {
    for id in ["unnamed-1", "unnamed-2"] {
        let response = rpc_pyrun(rpc, id, serde_json::json!({"code": "count"}));
        assert!(rpc_pyrun_text(&response).contains("calls=1"), "{response}");
    }
    let first = rpc_pyrun(
        rpc,
        "named-1",
        serde_json::json!({"code": "count", "session_id": "work"}),
    );
    let second = rpc_pyrun(
        rpc,
        "named-2",
        serde_json::json!({"code": "count", "session_id": "work"}),
    );
    assert!(rpc_pyrun_text(&first).contains("calls=1"), "{first}");
    assert!(rpc_pyrun_text(&second).contains("calls=2"), "{second}");

    let release = fixture.work.join("release");
    let started = fixture.work.join("release.started");
    let wait_code = format!("wait:{}", release.display());
    rpc.send(
        serde_json::json!({"id": "busy-1", "type": "call_tool", "toolName": "pyrun_eval",
        "params": {"code": wait_code, "session_id": "busy"}}),
    );
    let deadline = Instant::now() + RPC_RESPONSE_TIMEOUT;
    while !started.exists() {
        assert!(Instant::now() < deadline, "first evaluation did not start");
        std::thread::sleep(Duration::from_millis(20));
    }
    let rejected = rpc_pyrun(
        rpc,
        "busy-2",
        serde_json::json!({"code": "count", "session_id": "busy"}),
    );
    std::fs::write(&release, "").expect("release the first evaluation");
    let finished = rpc.response("busy-1");
    assert!(
        rejected
            .to_string()
            .contains("Pyrun session busy is busy with another evaluation"),
        "{rejected}"
    );
    assert!(rpc_pyrun_text(&finished).contains("calls=1"), "{finished}");
}

pub(super) fn pyrun_tool_call_sse(tool_call_id: &str, code: &str) -> String {
    pyrun_params_call_sse(tool_call_id, &serde_json::json!({"code": code}))
}

pub(super) fn pyrun_params_call_sse(tool_call_id: &str, params: &Value) -> String {
    let arguments = params.to_string();
    let tool_call = serde_json::json!({
        "index": 0, "id": tool_call_id, "type": "function",
        "function": {"name": "pyrun_eval", "arguments": arguments}
    });
    let chunk = serde_json::json!({
        "id": "pyrun-completion", "object": "chat.completion.chunk", "created": 0, "model": "demo-model",
        "choices": [{"index": 0, "delta": {"tool_calls": [tool_call]}, "finish_reason": "tool_calls"}]
    });
    format!("data: {chunk}\n\ndata: [DONE]\n\n")
}

/// Poll `get_messages` until the restarted process has appended its `self_restart` notice.
/// The exec'd process drops input the old one had buffered, so each probe has its own id.
pub(super) fn wait_for_rpc_restart(rpc: &mut RpcProcess) {
    let deadline = Instant::now() + RPC_RESPONSE_TIMEOUT;
    for attempt in 0.. {
        assert!(
            Instant::now() < deadline,
            "restarted Pi did not record its restart notice"
        );
        rpc.send(serde_json::json!({"id": format!("restart-probe-{attempt}"), "type": "get_messages"}));
        let probe_deadline = Instant::now() + Duration::from_secs(1);
        while let Ok(line) = rpc
            .responses
            .recv_timeout(probe_deadline.saturating_duration_since(Instant::now()))
        {
            let frame: Value = serde_json::from_str(&line).expect("RPC frame JSON");
            let is_probe = frame["id"].as_str().is_some_and(|id| id.starts_with("restart-probe-"));
            let has_restart_notice = frame["data"]["messages"]
                .as_array()
                .is_some_and(|messages| messages.iter().any(|message| message["customType"] == "self_restart"));
            if is_probe && has_restart_notice {
                return;
            }
        }
    }
}

/// Seed a session in this project, archive it, and return its directory, ID and plain path.
pub(super) fn archived_seeded_session(fixture: &Fixture) -> (std::path::PathBuf, String, std::path::PathBuf) {
    use pi_coding_agent::core::session_control_db::get_control_db_path;
    use pi_coding_agent::core::session_manager::SessionManager;
    use pi_js_compat::js_json::JsString;

    let (session_dir, session_id) = seed_unrestorable_model_session(fixture);
    let session_dir_string = JsString::from(session_dir.to_str().unwrap());
    let control_db = get_control_db_path(JsString::from(fixture.state_dir.to_str().expect("state dir")));
    let listed = SessionManager::list(
        &JsString::from(fixture.work.to_str().unwrap()),
        Some(&session_dir_string),
        None,
        Some(&control_db),
    )
    .expect("index the seeded session");
    let plain = listed[0].path.clone();
    pi_coding_agent::core::session_archive_storage::archive_persisted_session(&control_db, &plain)
        .expect("archive the session");
    let plain_path = std::path::PathBuf::from(plain.to_utf8().unwrap());
    assert!(!plain_path.exists(), "archiving removes the plain transcript");
    (session_dir, session_id, plain_path)
}
