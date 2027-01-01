use super::*;

#[tokio::test]
async fn terminal_required_questions() {
    assert_terminal_required(
        &["questions"],
        "pi questions requires an interactive terminal; use pi control questions list",
    )
    .await;
}

#[tokio::test]
async fn terminal_required_config() {
    assert_terminal_required(&["config"], "pi config requires an interactive terminal").await;
}

#[test]
fn terminal_commands_print_their_help_without_a_terminal() {
    for (command, usage) in [
        ("questions", "Usage: pi questions\n"),
        ("config", "Usage:\n  pi config [--approve|--no-approve]\n"),
    ] {
        for flag in ["--help", "-h"] {
            let fixture = fixture();
            let output = Command::new(env!("CARGO_BIN_EXE_pi"))
                .args([command, flag])
                .envs(environment(&fixture, &fixture.package_dir))
                .current_dir(&fixture.work)
                .stdin(std::process::Stdio::null())
                .output()
                .unwrap();
            assert_eq!(output.status.code(), Some(0), "{command} {flag}: {output:?}");
            let stdout = String::from_utf8(output.stdout).unwrap();
            assert!(stdout.starts_with(usage), "{command} {flag}: {stdout}");
        }
    }
}

#[tokio::test]
async fn terminal_commands_name_an_unknown_argument() {
    assert_terminal_required(&["questions", "--bogus"], "Unknown argument for pi questions: --bogus").await;
    assert_terminal_required(&["config", "--bogus"], "Unknown argument --bogus for \"config\".").await;
}

#[tokio::test]
async fn terminal_required_resume() {
    assert_terminal_required(
        &["--resume"],
        "--resume needs an interactive terminal; pass --session <id> instead",
    )
    .await;
}

#[test]
fn native_unknown_extension_keeps_frozen_diagnostic_and_exit_one() {
    let temp = tempfile::tempdir().unwrap();
    let agent = temp.path().join("agent");
    std::fs::create_dir_all(&agent).unwrap();
    let extension = temp.path().join("unknown.ts");
    std::fs::write(&extension, "export default () => {};").unwrap();
    std::fs::write(
        agent.join("settings.json"),
        serde_json::to_vec(&serde_json::json!({
            "extensions": [extension],
        }))
        .unwrap(),
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_pi"))
        .args(["--print", "--no-session", "hello"])
        .current_dir(temp.path())
        .env("HOME", temp.path())
        .env("PI_CODING_AGENT_DIR", &agent)
        .env("PI_CODING_AGENT_STATE_DIR", temp.path().join("state"))
        .env("PI_OFFLINE", "1")
        .env("NO_COLOR", "1")
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1), "{:?}", output);
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr.contains(&format!(
            "Extension does not export a valid factory function: {}",
            extension.display()
        )),
        "{stderr}"
    );
}

/// `pi architect` loads the OpenRouter catalog before entering the service: an unusable cache root
/// stops startup with the catalog error, while a usable one reaches the service's credential check.
#[test]
fn architect_loads_the_model_catalog_before_entering_its_service() {
    let temp = tempfile::tempdir().unwrap();
    let run = |cache_home: Option<&str>| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_pi"));
        command
            .arg("architect")
            .current_dir(temp.path())
            .env("HOME", temp.path())
            .env("PI_CODING_AGENT_DIR", temp.path().join("agent"))
            .env("PI_CODING_AGENT_STATE_DIR", temp.path().join("state"))
            .env("PI_OFFLINE", "1")
            .env("NO_COLOR", "1")
            .env_remove("XDG_CACHE_HOME")
            .stdin(std::process::Stdio::null());
        if let Some(cache_home) = cache_home {
            command.env("XDG_CACHE_HOME", cache_home);
        }
        let output = command.output().unwrap();
        (output.status.code(), String::from_utf8(output.stderr).unwrap())
    };
    let (code, stderr) = run(Some("file://elsewhere/cache"));
    assert_eq!(
        (code, stderr.as_str()),
        (
            Some(1),
            "Error: File URL host must be \"localhost\" or empty on linux\n"
        )
    );
    let (code, stderr) = run(None);
    assert_eq!(code, Some(1));
    assert!(
        stderr.starts_with("Error: No API key found for openai-codex."),
        "{stderr}"
    );
}

/// A pool without member credentials names the pool and its member providers. A key stored for
/// the synthetic `pool` provider, API key or OAuth, does not count (model-pools.md; QA round 20).
#[test]
fn pool_without_member_credentials_names_its_members() {
    let temp = tempfile::tempdir().unwrap();
    let agent_dir = temp.path().join("agent");
    std::fs::create_dir_all(&agent_dir).unwrap();
    let provider = |id: &str| {
        serde_json::json!({
            "api": "openai-completions",
            "baseUrl": "http://127.0.0.1:9/v1",
            "models": [{"id": id, "reasoning": false}]
        })
    };
    std::fs::write(
        agent_dir.join("models.json"),
        serde_json::json!({
            "providers": {"member-a": provider("model-a"), "member-b": provider("model-b")},
            "pools": {"flash": ["member-a/model-a", "member-b/model-b"]}
        })
        .to_string(),
    )
    .unwrap();
    for synthetic_credential in [
        r#"{"pool":{"type":"api_key","key":"synthetic-pool-key"}}"#,
        r#"{"pool":{"type":"oauth","access":"synthetic","refresh":"synthetic","expires":4102444800000}}"#,
    ] {
        std::fs::write(agent_dir.join("auth.json"), synthetic_credential).unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_pi"))
            .args(["-p", "--no-session", "--model", "pool/flash", "hello"])
            .current_dir(temp.path())
            .env("HOME", temp.path())
            .env("PI_CODING_AGENT_DIR", &agent_dir)
            .env("PI_CODING_AGENT_STATE_DIR", temp.path().join("state"))
            .env("PI_OFFLINE", "1")
            .env("NO_COLOR", "1")
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert_eq!(output.status.code(), Some(1), "{synthetic_credential}: {stderr}");
        assert!(
            stderr.starts_with("No API key found for any member of pool flash (member-a, member-b).\n\nUse /login"),
            "{synthetic_credential}: {stderr}"
        );
    }
}

/// QA round 29: RPC auto-resume of a pending user turn whose configured default model does not
/// exist reports that model error (the `get_state.modelError` text), not a missing API key.
#[test]
fn rpc_auto_resume_reports_the_unavailable_model() {
    use std::io::Write;
    let temp = tempfile::tempdir().unwrap();
    let agent_dir = temp.path().join("agent");
    std::fs::create_dir_all(&agent_dir).unwrap();
    std::fs::write(
        agent_dir.join("models.json"),
        serde_json::json!({"providers": {"qa-a": {
            "api": "openai-completions",
            "baseUrl": "http://127.0.0.1:9/v1",
            "apiKey": "fixture-key",
            "models": [{"id": "alpha", "reasoning": false}]
        }}})
        .to_string(),
    )
    .unwrap();
    std::fs::write(
        agent_dir.join("settings.json"),
        r#"{"defaultProvider":"qa-a","defaultModel":"unavailable-xyz"}"#,
    )
    .unwrap();
    let session = temp.path().join("pending.jsonl");
    std::fs::write(
        &session,
        format!(
            "{}\n{}\n",
            serde_json::json!({"type":"session","version":3,"id":"11111111-1111-4111-8111-111111111111","timestamp":"2026-11-27T00:00:00Z","cwd":temp.path()}),
            serde_json::json!({"type":"message","id":"ask","parentId":null,"timestamp":"2026-11-27T00:00:01Z","message":{"role":"user","content":[{"type":"text","text":"pending question"}],"timestamp":1795737601000.0}}),
        ),
    )
    .unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_pi"))
        .args(["--mode", "rpc", "--session", session.to_str().unwrap()])
        .current_dir(temp.path())
        .env("HOME", temp.path())
        .env("PI_CODING_AGENT_DIR", &agent_dir)
        .env("PI_CODING_AGENT_STATE_DIR", temp.path().join("state"))
        .env("PI_OFFLINE", "1")
        .env("NO_COLOR", "1")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"{\"id\":\"state\",\"type\":\"get_state\"}\n")
        .unwrap();
    let output = child.wait_with_output().unwrap();
    let stdout = String::from_utf8(output.stdout).unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    let state = stdout
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .find(|line| line["id"] == "state")
        .unwrap_or_else(|| panic!("no get_state response: {stdout}\n{stderr}"));
    let model_error = state["data"]["modelError"].as_str().unwrap_or_default();
    assert!(!model_error.is_empty(), "{state}");
    assert!(
        stderr.contains(&format!("Failed to continue restored session: {model_error}")),
        "{stderr}"
    );
    assert!(!stderr.contains("No API key"), "{stderr}");
}

/// A model from the fresh OpenRouter catalog cache keeps its unknown top-level properties, in order,
/// in every RPC command that returns a model.
#[test]
fn rpc_returns_cache_backed_models_with_their_unknown_properties() {
    let temp = tempfile::tempdir().unwrap();
    let models_dir = temp.path().join("cache/pi/models");
    std::fs::create_dir_all(&models_dir).unwrap();
    let model = r#"{"id":"fixture/cache-only","name":"Cache Only","provider":"openrouter","api":"openai-completions","baseUrl":"https://openrouter.ai/api/v1","reasoning":false,"input":["text"],"cost":{"input":1,"output":2,"cacheRead":3,"cacheWrite":4},"contextWindow":4096,"maxTokens":512,"custom":{"preserved":true},"zLast":"kept"}"#;
    let fetched_at = pi_js_compat::date::to_iso_string_value(pi_js_compat::date::js_now_millis()).unwrap();
    std::fs::write(
        models_dir.join("openrouter.json"),
        format!(r#"{{"fetchedAt":"{fetched_at}","models":[{model}]}}"#),
    )
    .unwrap();
    let commands = [
        r#"{"id":"available","type":"get_available_models"}"#,
        r#"{"id":"select","type":"set_model","provider":"openrouter","modelId":"fixture/cache-only"}"#,
        r#"{"id":"state","type":"get_state"}"#,
    ];
    let mut child = Command::new(env!("CARGO_BIN_EXE_pi"))
        .args(["--mode", "rpc", "--no-session", "--no-supervisor"])
        .current_dir(temp.path())
        .env("HOME", temp.path())
        .env("XDG_CACHE_HOME", temp.path().join("cache"))
        .env("PI_CODING_AGENT_DIR", temp.path().join("agent"))
        .env("PI_CODING_AGENT_STATE_DIR", temp.path().join("state"))
        .env("PI_OFFLINE", "1")
        .env("OPENROUTER_API_KEY", "fixture-key")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    std::io::Write::write_all(child.stdin.as_mut().unwrap(), (commands.join("\n") + "\n").as_bytes()).unwrap();
    drop(child.stdin.take());
    let output = child.wait_with_output().unwrap();
    let stdout = String::from_utf8(output.stdout).unwrap();
    for id in ["available", "select", "state"] {
        let response = stdout
            .lines()
            .find(|line| line.contains(&format!(r#""id":"{id}""#)))
            .unwrap_or_else(|| panic!("no {id} response: {stdout}"));
        assert!(response.contains(r#""success":true"#), "{response}");
        assert!(
            response.contains(model),
            "{id} must return the cached model unchanged: {response}"
        );
    }
}

#[test]
fn corrupt_control_db_startup_names_the_file() {
    let fixture = fixture();
    let path = fixture.state_dir.join("control.sqlite");
    std::fs::write(&path, b"not a database").expect("corrupt control database");

    let output = run_rust(&fixture, &["-p"]);
    let expected = format!("Error: control DB {}: file is not a database", path.display());
    assert_ne!(output.code, 0);
    assert!(output.stderr.lines().any(|line| line == expected), "{}", output.stderr);
}

#[test]
fn indexed_session_without_transcript_fails_instead_of_recreating_it() {
    let fixture = fixture();
    let session_dir = fixture.work.join("sessions");
    std::fs::create_dir_all(&session_dir).expect("session directory");
    let transcript = session_dir.join("stale-id.jsonl");
    let session_path = transcript.display().to_string();
    let cwd = fixture.work.display().to_string();
    let timestamp = "2026-11-26T12:00:00.000Z";
    let message_timestamp = u64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system clock after Unix epoch")
            .as_millis(),
    )
    .expect("message timestamp fits u64");
    let entries = [
        serde_json::json!({"type":"session","version":3,"id":"stale-id","timestamp":timestamp,"cwd":cwd}),
        serde_json::json!({"type":"message","id":"m1","parentId":null,"timestamp":timestamp,"message":{"role":"user","content":"hello","timestamp":message_timestamp}}),
    ];
    let contents = entries
        .iter()
        .map(std::string::ToString::to_string)
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    std::fs::write(&transcript, contents).expect("seed indexed transcript");
    let session_dir = session_dir.display().to_string();
    let args = [
        "--offline",
        "--session-dir",
        &session_dir,
        "--session",
        "stale-id",
        "--model",
        "missing-model",
        "-p",
        "hi",
    ];
    let first = run_rust(&fixture, &args);
    assert!(
        first.stderr.contains("Model \"missing-model\" not found"),
        "{}",
        first.stderr
    );
    std::fs::remove_file(&transcript).expect("remove indexed transcript");

    let result = run_rust(&fixture, &args);

    assert_eq!(result.code, 1, "{}", result.stderr);
    assert!(
        result
            .stderr
            .contains(&format!("Error: Session transcript is missing: {session_path}")),
        "{}",
        result.stderr
    );
    assert_eq!(std::fs::read_dir(&session_dir).expect("session directory").count(), 0);
}

#[test]
fn print_ask_me_denies_write_without_a_human_reviewer() {
    let fixture = fixture();
    std::fs::write(
        fixture.agent_dir.join("settings.json"),
        r#"{"approvalPreset":"ask-me"}"#,
    )
    .expect("settings.json");
    let result = print_write_approval_request(&fixture);
    assert!(
        !fixture.work.join("approval-test.txt").exists(),
        "unapproved write executed: {result}"
    );
    assert!(result.to_string().contains(APPROVAL_DENIAL_REASON), "{result}");
}

#[test]
fn print_unset_approval_settings_allow_write() {
    let fixture = fixture();
    let result = print_write_approval_request(&fixture);
    assert_eq!(
        std::fs::read_to_string(fixture.work.join("approval-test.txt")).expect("approved write"),
        APPROVAL_TEST_CONTENT,
        "{result}"
    );
    assert!(!result.to_string().contains(APPROVAL_DENIAL_REASON), "{result}");
}

#[tokio::test]
async fn print_resume_session_runs_starter_prompt_and_prints_reply() {
    let fixture = fixture();
    let session_dir = fixture.agent_dir.join("sessions");
    let common = [
        "-p",
        "--model",
        "demo/demo-model",
        "--api-key",
        "test",
        "--session-dir",
        session_dir.to_str().expect("session directory path"),
    ];
    write_models(&fixture, spawn_sse_server(SSE_BODY.to_owned()));
    let seed = run_rust(&fixture, &[&common[..], &["Seed the target"]].concat());
    assert_eq!(seed.code, 0, "{}", seed.stderr);
    assert_eq!(seed.stdout, "hello\n");
    let mut transcripts = std::fs::read_dir(&session_dir).expect("session directory");
    let target = transcripts
        .next()
        .expect("target transcript")
        .expect("session entry")
        .path();
    assert_eq!(target.extension().and_then(|ext| ext.to_str()), Some("jsonl"));
    assert!(transcripts.next().is_none(), "expected only the target session");

    let (port, requests) = spawn_resume_sse_server(&target);
    write_models(&fixture, port);
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_pi"));
    command
        .args(common)
        .arg("Switch to the target")
        .current_dir(&fixture.work)
        .envs(environment(&fixture, &fixture.package_dir))
        .stdin(Stdio::null())
        .kill_on_drop(true);
    let result = tokio::time::timeout(Duration::from_secs(20), command.output())
        .await
        .expect("print process timed out")
        .expect("print process must run");
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(String::from_utf8_lossy(&result.stdout), "Replacement reply\n");
    requests.recv_timeout(Duration::from_secs(5)).expect("outgoing request");
    let request = requests.recv_timeout(Duration::from_secs(5)).expect("starter request");
    let request: Value = serde_json::from_slice(&request).expect("starter request JSON");
    let messages = request["messages"].as_array().expect("request messages");
    assert!(
        messages.iter().any(is_replacement_starter),
        "starter user message missing from provider request: {request}"
    );

    let transcript = std::fs::read_to_string(target).expect("target transcript");
    assert!(
        transcript.lines().any(|line| {
            let entry: Value = serde_json::from_str(line).expect("transcript JSONL");
            is_replacement_starter(&entry["message"])
        }),
        "starter user message missing from target: {transcript}"
    );
}

#[tokio::test]
async fn rpc_replies_to_final_state_query_at_stdin_eof() {
    use tokio::io::AsyncWriteExt;

    let fixture = fixture();
    let env = environment(&fixture, &fixture.package_dir);
    for attempt in 1..=20 {
        for ending in ["", "\n"] {
            let input = format!("{}{ending}", r#"{"id":"state","type":"get_state"}"#);
            let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_pi"))
                .args(["--mode", "rpc", "--no-session", "--no-supervisor", "-ne"])
                .current_dir(&fixture.work)
                .envs(env.iter().cloned())
                .env("OPENAI_API_KEY", "fixture-openai-key")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .kill_on_drop(true)
                .spawn()
                .expect("start RPC process");
            let mut stdin = child.stdin.take().expect("piped RPC stdin");
            stdin
                .write_all(input.as_bytes())
                .await
                .expect("write final RPC command");
            drop(stdin);

            let output = tokio::time::timeout(RPC_RESPONSE_TIMEOUT, child.wait_with_output())
                .await
                .expect("RPC must exit on stdin EOF")
                .expect("collect RPC output");
            assert_eq!(output.status.code(), Some(0), "{output:?}");
            let response: Value = serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
                panic!("expected one state response on attempt {attempt} with ending {ending:?}: {error}; {output:?}")
            });
            assert_eq!(response["id"], "state");
            assert_eq!(response["type"], "response");
            assert_eq!(response["command"], "get_state");
            assert_eq!(response["success"], true);
            assert_eq!(response["data"]["isStreaming"], false);
        }
    }
}

#[test]
fn rpc_keeps_running_without_a_restorable_model_until_set_model() {
    let fixture = fixture();
    let (session_dir, session_id) = seed_unrestorable_model_session(&fixture);
    let mut rpc = spawn_rpc_process(&fixture, &session_dir, &session_id);
    rpc.send(serde_json::json!({"id":"state","type":"get_state"}));
    let state = rpc.response("state");
    assert_eq!(state["data"]["modelError"], UNRESTORABLE_MODEL_ERROR);
    assert!(state["data"].get("model").is_none());
    assert!(rpc.child.try_wait().unwrap().is_none(), "RPC must stay alive");

    rpc.send(serde_json::json!({"id":"prompt","type":"prompt","message":"question"}));
    let prompt = rpc.response("prompt");
    assert_eq!(prompt["success"], false);
    assert_eq!(prompt["error"], UNRESTORABLE_MODEL_ERROR);

    let session_file = state["data"]["sessionFile"].as_str().unwrap();
    rpc.send(serde_json::json!({"id":"new","type":"new_session"}));
    assert_eq!(rpc.response("new")["data"]["cancelled"], false);
    rpc.send(serde_json::json!({"id":"new-state","type":"get_state"}));
    let new_state = rpc.response("new-state");
    assert_eq!(new_state["data"]["model"]["provider"], "openai");
    assert!(new_state["data"].get("modelError").is_none());
    rpc.send(serde_json::json!({"id":"switch","type":"switch_session","sessionPath":session_file}));
    assert_eq!(rpc.response("switch")["data"]["cancelled"], false);
    rpc.send(serde_json::json!({"id":"restored","type":"get_state"}));
    let restored = rpc.response("restored");
    assert_eq!(restored["data"]["modelError"], UNRESTORABLE_MODEL_ERROR);
    assert!(restored["data"].get("model").is_none());

    rpc.send(serde_json::json!({
        "id":"select",
        "type":"set_model",
        "provider":"openai",
        "modelId":"gpt-4o"
    }));
    assert_eq!(rpc.response("select")["success"], true);
    rpc.send(serde_json::json!({"id":"selected-state","type":"get_state"}));
    let selected_state = rpc.response("selected-state");
    assert_eq!(selected_state["data"]["model"]["provider"], "openai");
    assert_eq!(selected_state["data"]["model"]["id"], "gpt-4o");
    assert!(selected_state["data"].get("modelError").is_none());
    let stderr = rpc.terminate_and_read_stderr();
    assert_eq!(stderr.matches(UNRESTORABLE_MODEL_ERROR).count(), 1, "{stderr}");
    assert!(
        stderr.contains(&format!("Warning: {UNRESTORABLE_MODEL_ERROR}")),
        "{stderr}"
    );
}

#[test]
fn print_mode_exits_with_unrestorable_model_error() {
    assert_cli_rejects_unrestorable_model(&["--print"]);
}

#[test]
fn json_mode_exits_without_emitting_output_for_unrestorable_model() {
    assert_cli_rejects_unrestorable_model(&["--mode", "json"]);
}

fn find_session_transcript(root: std::path::PathBuf, session_id: &str) -> String {
    let mut pending = vec![root];
    while let Some(directory) = pending.pop() {
        for entry in std::fs::read_dir(directory).expect("session directory") {
            let path = entry.expect("session entry").path();
            if path.is_dir() {
                pending.push(path);
            } else if path.to_string_lossy().ends_with(&format!("{session_id}.jsonl")) {
                return path.to_string_lossy().into_owned();
            }
        }
    }
    panic!("child transcript not found");
}

/// QA round 30: a CLI sub-agent (`--subagent-of`, and the same transcript reopened) loads shared and
/// sub-agent rules only, even when its ID matches the configured Supervisor (rules-scope.md).
#[test]
fn cli_subagent_session_loads_sub_agent_rules_even_with_the_supervisor_id() {
    let fixture = fixture();
    let (port, requests) = spawn_sse_capture_server();
    write_models(&fixture, port);
    write_scope_marker_rules(&fixture);
    let parent_id = "1c58564c-4d42-4cef-b2e0-2bf397d5658b";
    let child_id = "c4b77a30-1043-43c7-b4b0-ceffd03d0b66";
    write_supervisor_session_setting(&fixture, child_id);
    let common = ["--print", "--model", "demo/demo-model", "--api-key", "test"];
    let parent = run_rust(
        &fixture,
        &[&common[..], &["--session-id", parent_id, "parent"]].concat(),
    );
    assert_eq!(parent.code, 0, "{}", parent.stderr);
    requests.recv_timeout(Duration::from_secs(5)).expect("parent request");

    for step in ["create", "reopen"] {
        let args = if step == "create" {
            vec![
                "--session-id".to_owned(),
                child_id.to_owned(),
                "--subagent-of".to_owned(),
                parent_id.to_owned(),
                "child".to_owned(),
            ]
        } else {
            vec![
                "--session".to_owned(),
                find_session_transcript(fixture.agent_dir.clone(), child_id),
                "again".to_owned(),
            ]
        };
        let args: Vec<&str> = common.iter().copied().chain(args.iter().map(String::as_str)).collect();
        let output = run_rust(&fixture, &args);
        assert_eq!(output.code, 0, "{args:?}: {}", output.stderr);
        let request = requests
            .recv_timeout(Duration::from_secs(5))
            .expect("child must send a provider request");
        let request = String::from_utf8(request).expect("provider request UTF-8");
        for marker in ["SHARED_SCOPE_MARKER", "SUB_AGENT_SCOPE_MARKER"] {
            assert!(request.contains(marker), "{args:?}: missing {marker}");
        }
        for marker in ["MAIN_SCOPE_MARKER", "SUPERVISOR_SCOPE_MARKER"] {
            assert!(!request.contains(marker), "{args:?}: {marker} leaked into a sub-agent");
        }
    }
}
