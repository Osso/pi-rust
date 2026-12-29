use super::*;

// Faux emits cumulative message snapshots; this fills the pipe without a slow large-output drain.
pub(super) const PRINT_BLOCKED_TEXT_LENGTH: usize = 10_000;
pub(super) const PRINT_BLOCKED_STDOUT_OBSERVATION: std::time::Duration = std::time::Duration::from_millis(500);
pub(super) const PRINT_BLOCKED_STDOUT_DRAIN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);
pub(super) const PRINT_MODE_EXIT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// Collected stdout lines, exit code, and stderr.
pub(super) type ModeOutcome = (Vec<String>, i32, String);

pub(super) struct Fixture {
    pub(super) _root: TempDir,
    pub(super) cwd: String,
    pub(super) rust_agent: String,
    pub(super) rust_sessions: String,
    pub(super) rust_state: String,
    pub(super) package_dir: String,
    pub(super) normalizer: Normalizer,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.package_dir).expect("remove test package directory");
    }
}

impl Fixture {
    pub(super) fn new() -> Self {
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

    pub(super) fn env(
        &self,
        mode: &str,
        prompts: &[&str],
        responses: impl Into<JsValue>,
    ) -> Vec<(&'static str, String)> {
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

    pub(super) fn rust_env(
        &self,
        mode: &str,
        prompts: &[&str],
        responses: impl Into<JsValue>,
    ) -> Vec<(&'static str, String)> {
        let mut env = self.env(mode, prompts, responses);
        env.push(("PI_HARNESS_AGENT_DIR", self.rust_agent.clone()));
        env.push(("PI_HARNESS_SESSION_DIR", self.rust_sessions.clone()));
        env.push(("PI_CODING_AGENT_STATE_DIR", self.rust_state.clone()));
        env.push(("PI_HARNESS_PRINT_ROOT", self.rust_state.clone()));
        env.push(("PI_PACKAGE_DIR", self.package_dir.clone()));
        env
    }

    pub(super) fn run_reload_gate(&self, mode: &str, responses: impl Into<JsValue>) -> ModeOutcome {
        let rust = ModeHarness::spawn_rust(
            &self.rust_env(mode, &["/print-reload-probe"], responses),
            Path::new(&self.cwd),
        );
        release_reload_when_pending(Path::new(&self.rust_state));
        rust.finish()
    }

    pub(super) fn run_signalled(
        &self,
        mode: &str,
        responses: impl Into<JsValue>,
        signal: rustix::process::Signal,
    ) -> ModeOutcome {
        let rust = ModeHarness::spawn_rust(&self.rust_env(mode, &["pending"], responses), Path::new(&self.cwd));
        signal_when_ready(&rust, Path::new(&self.rust_state), signal);
        rust.finish()
    }

    pub(super) fn run_repeated_signal(
        &self,
        first: rustix::process::Signal,
        second: rustix::process::Signal,
    ) -> ModeOutcome {
        let responses = json!([{"pending":true,"printFixture":{"pendingShutdown":true}}]);
        let native = ModeHarness::spawn_rust(
            &self.rust_env("print-text", &["pending"], responses),
            Path::new(&self.cwd),
        );
        signal_twice_when_shutdown_pending(&native, Path::new(&self.rust_state), first, second);
        native.finish_with_exit_deadline(std::time::Duration::from_secs(5))
    }

    pub(super) fn run(&self, mode: &str, prompts: &[&str], responses: impl Into<JsValue>) -> ModeOutcome {
        ModeHarness::spawn_rust(&self.rust_env(mode, prompts, responses), Path::new(&self.cwd)).finish()
    }
}

pub(super) fn resource_diagnostic_process(fixture: &Fixture, args: &[&str]) -> ModeHarness {
    let mut all_args = vec!["--no-skills", "--no-prompt-templates"];
    all_args.extend_from_slice(args);
    resource_discovery_process(fixture, &all_args)
}

/// Real `pi` with global, settings and CLI skill and prompt-template discovery enabled.
pub(super) fn resource_discovery_process(fixture: &Fixture, args: &[&str]) -> ModeHarness {
    let mut command = Command::new(env!("CARGO_BIN_EXE_pi"));
    command
        .args([
            "--offline",
            "--no-supervisor",
            "--no-session",
            "--no-extensions",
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

pub(super) fn release_reload_when_pending(root: &Path) {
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

pub(super) fn signal_when_ready(harness: &ModeHarness, root: &Path, signal: rustix::process::Signal) {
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

pub(super) fn signal_twice_when_shutdown_pending(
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

pub(super) fn wait_for_line_count(path: &Path, expected: usize, timeout: std::time::Duration) -> bool {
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

pub(super) fn assert_output(fixture: &Fixture, name: &str, mode: &str, outcome: &ModeOutcome, exit: i32, stderr: &str) {
    assert_eq!(outcome.1, exit, "{outcome:?}");
    assert_eq!(outcome.2, stderr, "{name}");
    if mode == "print-json" {
        golden(fixture, name, outcome);
    }
}

pub(super) fn assert_text(outcome: &ModeOutcome, lines: &[&str]) {
    assert_eq!(outcome.0, lines);
    assert_eq!(outcome.1, 0, "{outcome:?}");
    assert!(outcome.2.is_empty(), "{outcome:?}");
}

pub(super) fn golden(fixture: &Fixture, name: &str, outcome: &ModeOutcome) {
    let lines = outcome
        .0
        .iter()
        .map(|line| fixture.normalizer.normalize(line))
        .collect::<Vec<_>>();
    mode_harness::assert_golden(&format!("print_mode_wire/{name}"), &lines);
}

pub(super) fn run_reload_probe(fifo: bool, success: bool) {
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

pub(super) fn read_fixture_report(fixture: &Fixture, file: &str) -> JsValue {
    pi_js_compat::js_json::parse_lossless(std::fs::read_to_string(Path::new(&fixture.rust_state).join(file)).unwrap())
        .unwrap()
}

// Lossless image wire and persisted branch resume.

pub(super) const IMAGE: &str = r#"{"before":{"\ud800":["\udfff",null]},"type":"image","middle":17,"data":"AA==","mimeType":"image/png","after":[{"nested":"\ud800"}]}"#;

pub(super) fn message() -> JsValue {
    js_json::parse_lossless(format!(r#"{{"role":"user","content":[{IMAGE}],"timestamp":1}}"#)).unwrap()
}

pub(super) fn image_wire(message: &JsValue) -> String {
    js_json::stringify_lossless(&message["content"][0])
}

pub(super) fn assistant(content: Value) -> Value {
    json!({"role":"assistant","api":"openai-responses","provider":"openai","model":"smoke-fixture",
        "usage":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0,"totalTokens":0,
            "cost":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0,"total":0}},
        "content":[content],"stopReason":"stop","timestamp":4})
}

pub(super) fn seed(root: &Path, messages: &[Value]) -> Value {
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

pub(super) fn rpc_process(root: &Path, file: &str) -> ModeHarness {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_pi"));
    // Session startup needs Git, but host tools must not change the saved get_tools response.
    std::os::unix::fs::symlink("/usr/bin/git", root.join("git")).unwrap();
    cmd.args(["--mode", "rpc", "--session", file])
        .env("PATH", root)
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

pub(super) fn rpc(process: &mut ModeHarness, command: Value) -> Value {
    let id = command["id"].as_str().unwrap();
    process.send(&command.to_string());
    serde_json::from_str(&process.wait_for_id(id)).unwrap()
}

pub(super) fn call_end_turn(process: &mut ModeHarness) -> Value {
    // end_turn needs no tool approval, so no select dialog precedes the response.
    process
        .send(&json!({"id":"finish","type":"call_tool","toolName":"end_turn","params":{"reason":"Done"}}).to_string());
    serde_json::from_str(&process.wait_for_id("finish")).unwrap()
}

pub(super) fn check_resumed_branch(late_user: bool) {
    let temp = mode_harness::golden_temp_root();
    let root = temp.path();
    std::fs::create_dir(root.join("state")).unwrap();
    std::fs::create_dir(root.join("agent")).unwrap();
    std::fs::write(
        root.join("agent/settings.json"),
        r#"{"disabledExtensions":["claude-memory-enrich","claude-memory-session-end"]}"#,
    )
    .unwrap();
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

// Typed Rust RPC client against the real native harness.

pub(super) fn check_wire<T: Serialize>(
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

pub(super) fn create_server_options(root: &Path) -> RpcClientOptions {
    let proxy = mode_harness::mode_fixtures().join("print_mode_wire/rpc_wire_proxy.py");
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

pub(super) fn assert_rpc_client_response_golden(log: &Path, name: &str) {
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

pub(super) async fn start_server() -> (tempfile::TempDir, RpcClient, PathBuf) {
    let root = mode_harness::golden_temp_root();
    let client = RpcClient::new(create_server_options(root.path()));
    client.start().await.unwrap();
    let log = root.path().join("wire.jsonl");
    (root, client, log)
}

pub(super) async fn seed_prompt(client: &RpcClient, scenario: &str, step: &str, message: impl Into<JsString>) {
    // Collection starts before the prompt acknowledgment, including any remaining server startup.
    client
        .prompt_and_wait(message, None, DEFAULT_EVENT_TIMEOUT)
        .await
        .unwrap_or_else(|error| panic!("{scenario}: {step} seed prompt failed: {error}"));
}

// Clipboard text private-process selection, error and lifetime scenarios.

pub(super) struct NativeClipboard {
    pub(super) root: PathBuf,
    pub(super) fails: bool,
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
