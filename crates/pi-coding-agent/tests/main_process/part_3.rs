use super::*;

#[test]
fn startup_warns_once_about_unreadable_auth_storage_without_echoing_it() {
    let fixture = fixture();
    for (content, expected) in [
        (
            r#"{"openai":{"type":"api_key","key":"sk-fixture-secret""#,
            "Warning: (runtime creation, auth) Auth storage is not valid JSON\n",
        ),
        (
            "sk-fixture-secret",
            "Warning: (runtime creation, auth) Auth storage is not valid JSON\n",
        ),
        (
            "[]",
            "Warning: (runtime creation, auth) Auth storage must be a JSON object\n",
        ),
    ] {
        std::fs::write(fixture.agent_dir.join("auth.json"), content).unwrap();
        let output = run_rust(
            &fixture,
            &[
                "--list-models",
                "not-a-real-model-4b17",
                "--offline",
                "--no-supervisor",
                "--no-session",
            ],
        );
        assert_eq!(output.code, 0, "{content}: {}", output.stderr);
        assert_eq!(
            output.stderr.matches(expected).count(),
            1,
            "{content}: {}",
            output.stderr
        );
        assert!(!output.stderr.contains("sk-fixture-secret"), "{}", output.stderr);
        assert!(!output.stdout.contains("sk-fixture-secret"), "{}", output.stdout);
    }
}

/// QA r144 EEB-2: the JSON.parse message would quote a literal `apiKey` from models.json.
#[test]
fn startup_reports_malformed_models_json_without_echoing_it() {
    let fixture = fixture();
    let models_path = fixture.agent_dir.join("models.json");
    let content = r#"{"providers":{"mock":{"baseUrl":"http://x","apiKey":SECRETKEY99}}}"#;
    std::fs::write(&models_path, content).unwrap();
    let args = [
        "--list-models",
        "not-a-real-model-4b17",
        "--offline",
        "--no-supervisor",
        "--no-session",
    ];
    let output = run_rust(&fixture, &args);
    assert_eq!(output.code, 0, "{}", output.stderr);
    let expected = format!(
        "Warning: models.json error: Failed to parse models.json: not valid JSON (line 1 column 53)\n\nFile: {}\n",
        models_path.display()
    );
    assert_eq!(output.stderr.matches(&expected).count(), 1, "{}", output.stderr);
    assert!(!output.stderr.contains("SECRETKEY"), "{}", output.stderr);
    assert!(!output.stdout.contains("SECRETKEY"), "{}", output.stdout);
}

#[test]
fn startup_warns_once_about_malformed_global_settings() {
    let fixture = fixture();
    std::fs::write(fixture.agent_dir.join("settings.json"), r#"{"defaultModel": "#).unwrap();
    let output = run_rust(
        &fixture,
        &[
            "--list-models",
            "not-a-real-model-4b17",
            "--offline",
            "--no-supervisor",
            "--no-session",
        ],
    );
    assert_eq!(output.code, 0, "{}", output.stderr);
    let warnings: Vec<&str> = output
        .stderr
        .lines()
        .filter(|line| line.contains("global settings)"))
        .collect();
    assert_eq!(
        warnings,
        ["Warning: (startup session lookup, global settings) Unexpected end of JSON input"],
        "{}",
        output.stderr
    );
}

/// The project-trust bootstrap reloads settings before `pi list` reports them; a broken global
/// file must still produce one warning.
#[test]
fn package_list_warns_once_about_malformed_global_settings() {
    let fixture = fixture();
    std::fs::write(fixture.agent_dir.join("settings.json"), "{broken").unwrap();
    std::fs::create_dir_all(fixture.work.join(".pi")).unwrap();
    std::fs::write(fixture.work.join(".pi/settings.json"), "{}").unwrap();
    let output = run_rust(&fixture, &["list"]);
    assert_eq!(output.code, 0, "{}", output.stderr);
    let warnings: Vec<&str> = output
        .stderr
        .lines()
        .filter(|line| line.contains("global settings)"))
        .collect();
    assert_eq!(warnings.len(), 1, "{}", output.stderr);
    assert!(
        warnings[0].starts_with("Warning (package command, global settings): "),
        "{}",
        output.stderr
    );
}

/// Offline mode skips package updates, so `pi update` must not claim they were done.
#[test]
fn package_update_reports_the_offline_skip() {
    let fixture = fixture();
    let package = fixture.work.join("local-ext");
    std::fs::create_dir_all(&package).unwrap();
    let source = package.display().to_string();
    std::fs::write(
        fixture.agent_dir.join("settings.json"),
        serde_json::json!({ "packages": [source] }).to_string(),
    )
    .unwrap();
    let single = run_rust(&fixture, &["update", "--extension", &source]);
    assert_eq!(single.code, 0, "{}", single.stderr);
    assert_eq!(
        single.stdout.trim_end(),
        format!("Skipped {source} (offline mode)"),
        "{}",
        single.stderr
    );
    let all = run_rust(&fixture, &["update", "--extensions"]);
    assert_eq!(all.code, 0, "{}", all.stderr);
    assert_eq!(
        all.stdout.trim_end(),
        "Skipped package updates (offline mode)",
        "{}",
        all.stderr
    );
}

/// `--export <source> <output>` must not replace the transcript it reads, whether the output is
/// the same path or a hard link to it.
#[test]
fn export_refuses_to_overwrite_its_source_transcript() {
    let fixture = fixture();
    let source = fixture.work.join("cli-source.jsonl");
    let transcript = [
        serde_json::json!({"type":"session","version":3,"id":"export-src","timestamp":"2026-01-01T00:00:00.000Z","cwd":fixture.work}),
        serde_json::json!({"type":"message","id":"u1","parentId":null,"timestamp":"2026-01-01T00:00:01.000Z",
            "message":{"role":"user","content":"hello","timestamp":1}}),
    ]
    .iter()
    .map(|entry| entry.to_string() + "\n")
    .collect::<String>();
    std::fs::write(&source, &transcript).unwrap();
    std::fs::hard_link(&source, fixture.work.join("linked.html")).unwrap();
    // Supply the HTML assets so an unguarded export would reach the write and overwrite the source.
    let manifest = std::env::var_os("CARGO_MANIFEST_DIR").expect("Cargo test manifest directory");
    let templates = PathBuf::from(manifest).join("../pi-coding-agent-tools/src/core/export_html/templates");
    copy_directory_files(&templates, &fixture.package_dir.join("export-html"));
    copy_directory_files(
        &templates.join("vendor"),
        &fixture.package_dir.join("export-html/vendor"),
    );
    for output in ["cli-source.jsonl", "linked.html"] {
        let result = run_rust(&fixture, &["--export", "cli-source.jsonl", output]);
        assert_eq!(result.code, 1, "{output}: {}{}", result.stdout, result.stderr);
        assert!(
            result.stderr.contains("Cannot export to the session file itself: "),
            "{output}: {}",
            result.stderr
        );
        assert_eq!(std::fs::read_to_string(&source).unwrap(), transcript, "{output}");
    }
}

/// `--no-approve` ignores project settings, including `sessionDir`: the session must be stored in
/// the global session directory, not one chosen by the untrusted project.
#[test]
fn untrusted_project_session_dir_does_not_redirect_the_session() {
    let fixture = fixture();
    let global_dir = fixture.work.join("../global-sessions");
    let project_dir = fixture.work.join("../project-sessions");
    std::fs::create_dir_all(&global_dir).unwrap();
    std::fs::create_dir_all(&project_dir).unwrap();
    std::fs::write(
        fixture.agent_dir.join("settings.json"),
        serde_json::json!({ "sessionDir": global_dir }).to_string(),
    )
    .unwrap();
    std::fs::create_dir_all(fixture.work.join(".pi")).unwrap();
    std::fs::write(
        fixture.work.join(".pi/settings.json"),
        serde_json::json!({ "sessionDir": project_dir }).to_string(),
    )
    .unwrap();
    for (flag, expected) in [("--no-approve", &global_dir), ("--approve", &project_dir)] {
        let mut command = Command::new(env!("CARGO_BIN_EXE_pi"));
        command
            .args(["--mode", "rpc", "--offline", flag])
            .current_dir(&fixture.work)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for (name, value) in environment(&fixture, &fixture.package_dir) {
            command.env(name, value);
        }
        let mut child = command.spawn().expect("RPC process must start");
        writeln!(child.stdin.take().unwrap(), r#"{{"id":"s","type":"get_state"}}"#).unwrap();
        let output = child.wait_with_output().expect("RPC output");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let state: Value = stdout
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .find(|response| response["id"] == "s")
            .unwrap_or_else(|| {
                panic!(
                    "{flag}: no get_state response: {stdout}{}",
                    String::from_utf8_lossy(&output.stderr)
                )
            });
        let session_file = PathBuf::from(state["data"]["sessionFile"].as_str().expect("session file"));
        assert_eq!(
            std::fs::canonicalize(session_file.parent().unwrap()).unwrap(),
            std::fs::canonicalize(expected).unwrap(),
            "{flag}"
        );
    }
}

/// A startup error makes the listing commands fail like print mode: the error is reported, nothing
/// is listed, and the exit code is 1. Warnings alone still list (see the test below).
#[test]
fn listing_commands_exit_1_without_output_when_startup_reports_an_error() {
    let fixture = fixture();
    for args in [
        &["--list-models", "--bogus"][..],
        &["--list-models", "--provider", "faux"][..],
        &["tools", "--bogus"][..],
        &["extensions", "--bogus"][..],
    ] {
        let mut full = args.to_vec();
        full.extend(["--offline", "--no-supervisor", "--no-session"]);
        let output = run_rust(&fixture, &full);
        assert_eq!(output.code, 1, "{args:?}: {}{}", output.stdout, output.stderr);
        assert_eq!(output.stdout, "", "{args:?}");
        assert!(output.stderr.starts_with("Error: "), "{args:?}: {}", output.stderr);
    }
}

#[test]
fn startup_reports_runtime_diagnostics_once_for_list_and_print() {
    let fixture = fixture();
    std::fs::write(fixture.agent_dir.join("models.json"), "{").unwrap();
    let diagnostic = "Warning: models.json error: Failed to parse models.json:";
    for (command, marker) in [
        ("--list-models", "No models matching"),
        ("tools", "Available tools"),
        ("extensions", "Loaded extensions"),
    ] {
        let output_file = tempfile::NamedTempFile::new().unwrap();
        let mut process = Command::new(env!("CARGO_BIN_EXE_pi"));
        process.arg(command);
        if command == "--list-models" {
            process.arg("not-a-real-model-4b17");
        }
        let status = process
            .args(["--offline", "--no-supervisor", "--no-session"])
            .current_dir(&fixture.work)
            .envs(environment(&fixture, &fixture.package_dir))
            .env("OPENAI_API_KEY", "fixture-only")
            .stdin(Stdio::null())
            .stdout(output_file.as_file().try_clone().unwrap())
            .stderr(output_file.as_file().try_clone().unwrap())
            .status()
            .expect("run list command");
        let output = std::fs::read_to_string(output_file.path()).unwrap();
        assert!(status.success(), "{command}: {output}");
        assert_eq!(output.matches(diagnostic).count(), 1, "{command}: {output}");
        let warning = output.find(diagnostic).unwrap();
        let listing = output.find(marker).expect("list output");
        assert!(warning < listing, "{command}: {output}");
    }
    let output = run_rust(
        &fixture,
        &[
            "--offline",
            "--no-supervisor",
            "--no-session",
            "--provider",
            "faux",
            "--print",
            "hello",
        ],
    );
    assert_eq!(output.code, 1, "{}", output.stderr);
    assert!(output.stdout.is_empty(), "{}", output.stdout);
    assert_eq!(output.stderr.matches(diagnostic).count(), 1, "{}", output.stderr);
    let warning = output.stderr.find(diagnostic).unwrap();
    let error = output.stderr.find("Error: --provider requires --model").unwrap();
    assert!(warning < error, "{}", output.stderr);
}

#[test]
fn rpc_detaches_model_pyrun_and_background_job_completes() {
    use serde_json::json;

    const TOOL_CALL_ID: &str = "pyrun-wait";
    let fixture = fixture();
    let release = fixture.work.join("release");
    let code = format!("wait:{}", release.display());
    let port = spawn_sse_server(pyrun_tool_call_sse(TOOL_CALL_ID, &code));
    write_models(&fixture, port);
    let mut rpc = spawn_counting_pyrun_rpc(&fixture, &["--model", "demo/demo-model", "--api-key", "test"]);

    rpc.send(json!({"id": "state", "type": "get_state"}));
    let state = rpc.response("state");
    assert!(
        state["data"]["sessionFile"].is_string(),
        "expected a persisted RPC session: {state}"
    );
    rpc.send(json!({"id": "prompt", "type": "prompt", "message": "Run the Python evaluation"}));
    let prompt = rpc.response("prompt");
    assert_eq!(prompt["success"], true, "{prompt}");
    // A progress event proves that Pi is observing the blocked runner before we send detach.
    rpc.wait_for_frame("Pyrun waiting for release", |frame| {
        frame["type"] == "tool_execution_update"
            && frame["toolCallId"] == TOOL_CALL_ID
            && frame["partialResult"]["details"]["status"] == "waiting for release"
    });

    rpc.send(json!({"id": "detach", "type": "detach_running_tool"}));
    let detached = rpc.response("detach");
    assert_eq!(detached["success"], true, "{detached}");
    assert_eq!(detached["data"]["detached"], true, "{detached}");

    rpc.send(json!({"id": "jobs", "type": "get_agents"}));
    let jobs = rpc.response("jobs");
    let job = jobs["data"]["agents"]
        .as_array()
        .expect("RPC agent list")
        .iter()
        .find(|job| job["worker"]["toolCallId"] == TOOL_CALL_ID)
        .unwrap_or_else(|| panic!("missing background job for {TOOL_CALL_ID}: {jobs}"));
    assert_eq!(job["agentType"], "background", "{job}");
    assert_eq!(job["detached"], true, "{job}");
    assert_eq!(job["lifecycle"], "running", "{job}");
    let job_id = job["id"].as_str().expect("background job id");

    std::fs::write(&release, "").expect("release the detached evaluation");
    let terminal = rpc.wait_for_frame("terminal Pyrun job", |frame| {
        let agent = &frame["agent"];
        let lifecycle = agent["lifecycle"].as_str();
        frame["type"] == "agent_updated"
            && agent["id"] == job_id
            && matches!(lifecycle, Some("completed" | "aborted" | "failed"))
    });
    assert_eq!(terminal["agent"]["lifecycle"], "completed", "{terminal}");
}

/// `pi.restart()` replaces the Pi process before the bridge call returns; the evaluation that
/// asked for it still receives `{"started": true}` and its background job completes.
#[test]
fn rpc_pyrun_restart_request_is_answered_before_the_process_restarts() {
    use serde_json::json;

    const TOOL_CALL_ID: &str = "pyrun-restart";
    let fixture = fixture();
    let port = spawn_sse_server(pyrun_tool_call_sse(TOOL_CALL_ID, "pi:restart:Restarted from Python"));
    write_models(&fixture, port);
    // The restarted process drops `--model`, so the provider key must not come from `--api-key`.
    let models_path = fixture.agent_dir.join("models.json");
    let mut models: Value = serde_json::from_str(&std::fs::read_to_string(&models_path).unwrap()).unwrap();
    models["providers"]["demo"]["apiKey"] = json!("test");
    std::fs::write(&models_path, models.to_string()).unwrap();
    let mut rpc = spawn_counting_pyrun_rpc(&fixture, &["--model", "demo/demo-model"]);
    rpc.send(json!({"id": "prompt", "type": "prompt", "message": "Restart Pi from Python"}));
    assert_eq!(rpc.response("prompt")["success"], true);
    wait_for_rpc_restart(&mut rpc);
    rpc.send(json!({"id": "jobs", "type": "get_agents"}));
    let jobs = rpc.response("jobs");
    let job = jobs["data"]["agents"]
        .as_array()
        .expect("RPC agent list")
        .iter()
        .find(|job| job["displayName"] == "pi:restart:Restarted from Python")
        .unwrap_or_else(|| panic!("missing Pyrun background job: {jobs}"))
        .clone();
    let job_id = job["id"].as_str().expect("background job id");
    if job["lifecycle"] == "running" {
        rpc.wait_for_frame("terminal Pyrun restart job", |frame| {
            frame["type"] == "agent_updated"
                && frame["agent"]["id"] == job_id
                && matches!(
                    frame["agent"]["lifecycle"].as_str(),
                    Some("completed" | "aborted" | "failed")
                )
        });
    }
    let output = job["result"]["fileRefs"]
        .as_array()
        .and_then(|refs| refs.iter().find(|file| file["label"] == "Pyrun output"))
        .and_then(|file| file["path"].as_str())
        .unwrap_or_else(|| panic!("missing Pyrun output reference: {job}"));
    let text = std::fs::read_to_string(output).expect("job output");
    assert!(text.contains(r#""kind":"result""#), "{text}");
    assert!(text.contains(r#""started":true"#), "{text}");
}

#[test]
fn direct_rpc_pyrun_calls_keep_no_state_and_reject_a_session_id() {
    for args in [&[][..], &["--no-session"]] {
        let fixture = fixture();
        let mut rpc = spawn_counting_pyrun_rpc(&fixture, args);
        assert_direct_rpc_pyrun_calls_keep_no_state(&mut rpc, &fixture.work);
    }
}

/// A runner problem is limited to pyrun_eval: Pi starts, and each local call reports the reason.
#[test]
fn an_unusable_configured_pyrun_runner_fails_only_its_calls() {
    let fixture = fixture();
    write_isolated_tool_settings(&fixture);
    let missing = fixture.work.join("missing-runner");
    let guideless = fixture.work.join("pyrun-rs-jsonl");
    crate::shared_executable_script::write_executable_script(&guideless, "#!/bin/sh\necho no guide >&2\nexit 3\n");
    for (runner, reason) in [
        (missing, "is not an available executable"),
        (guideless, "exit status: 3: no guide"),
    ] {
        let mut command = Command::new(env!("CARGO_BIN_EXE_pi"));
        command
            .args(["--mode", "rpc", "--offline", "--no-session"])
            .env("PI_PYRUN_RUNNER_COMMAND", &runner);
        let mut rpc = spawn_rpc_command(&fixture, command);
        let response = rpc_pyrun(&mut rpc, "call", serde_json::json!({"code": "1"}));
        let text = response.to_string();
        assert!(text.contains(reason), "{response}");
        assert!(text.contains(runner.to_str().unwrap()), "{response}");
    }
}

#[cfg(target_os = "linux")]
#[test]
fn an_orderly_shutdown_ends_a_foreground_evaluation_without_a_session_file() {
    let fixture = fixture();
    let mut rpc = spawn_counting_pyrun_rpc(&fixture, &["--no-session"]);
    let started = fixture.work.join("release.started");
    let code = format!("wait:{}", fixture.work.join("release").display());
    rpc.send(
        serde_json::json!({"id": "wait", "type": "call_tool", "toolName": "pyrun_eval", "params": {"code": code}}),
    );
    let deadline = Instant::now() + RPC_RESPONSE_TIMEOUT;
    let pid = loop {
        if let Ok(text) = std::fs::read_to_string(&started)
            && let Ok(pid) = text.trim().parse::<u32>()
        {
            break pid;
        }
        assert!(Instant::now() < deadline, "the evaluation did not start");
        std::thread::sleep(Duration::from_millis(20));
    };
    child_pyrun_recovery::shut_down(&mut rpc);
    let deadline = Instant::now() + Duration::from_secs(10);
    while Path::new(&format!("/proc/{pid}")).exists() {
        assert!(Instant::now() < deadline, "the evaluation outlived its Pi process");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// pi server finds the session of a process through its parents.
#[cfg(target_os = "linux")]
#[test]
fn a_process_that_outlives_its_call_stays_below_the_session_process() {
    let fixture = fixture();
    let mut rpc = spawn_counting_pyrun_rpc(&fixture, &[]);
    let pid_file = fixture.work.join("orphan-pid");
    let pyrun = rpc_pyrun(
        &mut rpc,
        "pyrun",
        serde_json::json!({"code": format!("orphan:{}", pid_file.display())}),
    );
    rpc_pyrun_text(&pyrun);
    assert_adopted_until_exit(&rpc, &pid_file);

    let command = "setsid sleep 60 </dev/null >/dev/null 2>&1 & echo $! > bash-orphan-pid";
    rpc.send(
        serde_json::json!({"id": "bash", "type": "call_tool", "toolName": "bash", "params": {"command": command}}),
    );
    let bash = rpc.response("bash");
    assert_eq!(bash["success"], true, "{bash}");
    assert_adopted_until_exit(&rpc, &fixture.work.join("bash-orphan-pid"));
}

/// Without this, a program that waits for the end of such a process waits forever.
#[cfg(target_os = "linux")]
#[test]
fn an_adopted_process_that_ends_during_the_call_disappears() {
    let fixture = fixture();
    let mut rpc = spawn_counting_pyrun_rpc(&fixture, &[]);
    let pyrun = rpc_pyrun(&mut rpc, "pyrun", serde_json::json!({"code": "dead-orphan"}));
    assert_eq!(rpc_pyrun_text(&pyrun), "gone=True");
}

/// The orphan's new parent is a runner below the RPC process, and that runner ends with the orphan.
#[cfg(target_os = "linux")]
fn assert_adopted_until_exit(rpc: &RpcProcess, pid_file: &Path) {
    let orphan: u32 = std::fs::read_to_string(pid_file).unwrap().trim().parse().unwrap();
    // Let the interpreter or shell of the call exit.
    std::thread::sleep(Duration::from_millis(500));
    let runner = parent_pid(orphan);
    let runner_parent = parent_pid(runner);
    let pid = rustix::process::Pid::from_raw(i32::try_from(orphan).unwrap()).unwrap();
    rustix::process::kill_process(pid, rustix::process::Signal::KILL).unwrap();
    assert_eq!(runner_parent, rpc.child.id(), "orphan {orphan} has parent {runner}");
    let deadline = Instant::now() + Duration::from_secs(10);
    while Path::new(&format!("/proc/{runner}")).exists() {
        assert!(Instant::now() < deadline, "the runner outlived its last process");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(target_os = "linux")]
fn parent_pid(pid: u32) -> u32 {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
    let (_, fields) = stat.rsplit_once(')').unwrap();
    fields.split_whitespace().nth(1).unwrap().parse().unwrap()
}

#[test]
fn exact_session_id_reopens_persisted_cli_subagent_without_duplicate() {
    use serde_json::json;

    let fixture = fixture();
    let port = spawn_sse_server(SSE_BODY.to_owned());
    write_models(&fixture, port);
    let session_dir = fixture.agent_dir.join("sessions");
    let session_dir_arg = session_dir.to_str().expect("session directory path");
    let parent_id = "cg-parent-4301";
    let child_id = "cg-confirm-child";
    let common = ["--offline", "--approve", "--session-dir", session_dir_arg];
    let model = ["--model", "demo/demo-model", "--api-key", "test"];
    for (id, args) in [(parent_id, &[][..]), (child_id, &["--subagent-of", parent_id][..])] {
        let args = [&common[..], &model, &["--session-id", id], args, &["-p", id]].concat();
        let output = run_rust(&fixture, &args);
        assert_eq!(output.code, 0, "{id}: {}", output.stderr);
    }

    let transcript_suffix = format!("_{child_id}.jsonl");
    let child_transcripts = || {
        std::fs::read_dir(&session_dir)
            .expect("session directory")
            .map(|entry| entry.expect("session file").path())
            .filter(|path| path.to_string_lossy().ends_with(&transcript_suffix))
            .collect::<Vec<_>>()
    };
    let original_transcripts = child_transcripts();
    assert_eq!(original_transcripts.len(), 1, "{original_transcripts:?}");
    let original_path = original_transcripts[0].to_str().expect("child transcript path");

    let mut command = Command::new(env!("CARGO_BIN_EXE_pi"));
    command.args(common).args(["--mode", "rpc", "--session-id", child_id]);
    let mut rpc = spawn_rpc_command(&fixture, command);
    rpc.send(json!({"id": "state", "type": "get_state"}));
    let state = rpc.response("state");
    assert_eq!(state["success"], true, "{state}");
    assert_eq!(state["data"]["sessionId"], child_id, "{state}");
    assert_eq!(state["data"]["sessionFile"], original_path, "{state}");
    assert_eq!(child_transcripts(), original_transcripts);
}

#[test]
fn session_id_prefix_opens_and_restores_an_archived_session() {
    let fixture = fixture();
    let (session_dir, session_id, plain_path) = archived_seeded_session(&fixture);

    let mut rpc = spawn_rpc_process(&fixture, &session_dir, &session_id[..8]);
    rpc.send(serde_json::json!({"id": "state", "type": "get_state"}));
    let state = rpc.response("state");

    assert_eq!(state["data"]["sessionId"], session_id.as_str(), "{state}");
    assert_eq!(state["data"]["sessionFile"], plain_path.to_str().unwrap(), "{state}");
    assert!(plain_path.exists(), "opening restores the plain transcript");
}

#[test]
fn fork_by_id_prefix_copies_an_archived_session_without_restoring_it() {
    let fixture = fixture();
    let (session_dir, session_id, plain_path) = archived_seeded_session(&fixture);

    let mut command = Command::new(env!("CARGO_BIN_EXE_pi"));
    command
        .args(["--mode", "rpc", "--offline", "--session-dir"])
        .arg(&session_dir)
        .args(["--fork", &session_id[..8]]);
    let mut fork = spawn_rpc_command(&fixture, command);
    fork.send(serde_json::json!({"id": "state", "type": "get_state"}));
    let state = fork.response("state");
    fork.send(serde_json::json!({"id": "messages", "type": "get_messages"}));
    let messages = fork.response("messages");

    assert_ne!(state["data"]["sessionId"], session_id.as_str(), "{state}");
    assert_ne!(state["data"]["sessionFile"], plain_path.to_str().unwrap(), "{state}");
    assert!(
        messages["data"]["messages"]
            .as_array()
            .is_some_and(|messages| !messages.is_empty()),
        "the fork copies the archived history: {messages}"
    );
    assert!(!plain_path.exists(), "forking reads the archive without restoring it");
}

#[test]
fn rpc_reload_clears_the_status_of_an_unloaded_extension() {
    use serde_json::json;

    let fixture = fixture();
    let mut command = Command::new(env!("CARGO_BIN_EXE_pi"));
    command.args(["--mode", "rpc", "--offline", "--no-session"]);
    let mut rpc = spawn_rpc_command(&fixture, command);
    rpc.send(json!({"id": "safe", "type": "prompt", "message": "/safe on"}));
    rpc.wait_for_frame("safe status", |frame| {
        frame["method"] == "setStatus" && frame["statusKey"] == "safe" && frame["statusText"] == "safe:on"
    });

    std::fs::write(
        fixture.agent_dir.join("settings.json"),
        r#"{"disabledExtensions":["safe"]}"#,
    )
    .expect("disable the safe extension");
    rpc.send(json!({"id": "reload", "type": "reload"}));
    rpc.wait_for_frame("cleared safe status", |frame| {
        frame["method"] == "setStatus" && frame["statusKey"] == "safe" && frame.get("statusText").is_none()
    });
    let reload = rpc.response("reload");
    assert_eq!(reload["success"], true, "{reload}");
    rpc.send(json!({"id": "state", "type": "get_state"}));
    let state = rpc.response("state");

    assert!(state["data"]["extensionStatuses"].get("safe").is_none(), "{state}");
}

#[test]
fn rpc_state_keeps_the_objective_of_a_paused_goal() {
    use serde_json::json;

    let fixture = fixture();
    let mut command = Command::new(env!("CARGO_BIN_EXE_pi"));
    command.args(["--mode", "rpc", "--offline", "--no-session"]);
    let mut rpc = spawn_rpc_command(&fixture, command);
    let mut goal_after = |id: &str, message: &str| {
        rpc.send(json!({"id": id, "type": "prompt", "message": message}));
        rpc.response(id);
        let state_id = format!("{id}-state");
        rpc.send(json!({"id": state_id, "type": "get_state"}));
        let state = rpc.response(&state_id);
        (
            state["data"]["goal"].clone(),
            state["data"]["extensionStatuses"]["goal"].clone(),
        )
    };

    let (goal, _) = goal_after("set", "/goal set Ship the release");
    assert_eq!(
        goal,
        json!({"objective": "Ship the release", "paused": false, "mission": false})
    );
    let (goal, status) = goal_after("pause", "/goal pause");
    assert_eq!(status, "goal paused: Paused by user.");
    assert_eq!(
        goal,
        json!({
            "objective": "Ship the release", "paused": true,
            "pauseReason": "Paused by user.", "mission": false
        })
    );
    let (goal, _) = goal_after("clear", "/goal clear");
    assert!(goal.is_null(), "{goal}");
}
