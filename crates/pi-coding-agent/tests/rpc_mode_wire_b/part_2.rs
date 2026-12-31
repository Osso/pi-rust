use super::*;

#[test]
fn thinking_timeout_recovery_retries_and_persists() {
    let mut s = Session::start_with_responses(
        &[
            ("PI_HARNESS_THINKING_TIMEOUT_MS", "1000"),
            ("PI_HARNESS_IMMUTABLE_PARTIALS", "1"),
        ],
        r#"[{"pending":true},{"text":"Recovered","endTurn":"done","toolId":"recovered"}]"#,
    );
    for command in [
        json!({"id":"retry-off","type":"set_auto_retry","enabled":false}),
        json!({"id":"compact-off","type":"set_auto_compaction","enabled":false}),
    ] {
        assert_eq!(s.command(command)["success"], true);
    }
    assert_eq!(s.prompt("prompt", "Original input")["success"], true);
    let retry = s.event("auto_retry_start");
    assert!(retry.to_string().contains("thinking phase exceeded 20 minutes"));
    assert_eq!(s.event("auto_retry_end")["success"], true);
    s.settled();
    let messages = s.command(json!({"id":"messages","type":"get_messages"}));
    assert_eq!(
        messages["data"]["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|message| message["role"] == "user")
            .count(),
        1
    );
    assert!(messages.to_string().contains("Recovered"));
    let record = read_aborted_session_line(s.root.path());
    let parsed = pi_coding_agent::core::session_manager::parse_session_entries(record.as_str());
    assert_eq!(parsed.len(), 1);
    let serialized =
        pi_coding_agent::core::session_tool_output::serialize_session_entry_for_persistence(&parsed[0]).unwrap();
    assert_eq!(serialized, record);
    let round_trip = s.root.path().join("aborted-roundtrip.jsonl");
    std::fs::write(&round_trip, serialized + "\n").unwrap();
    assert_eq!(std::fs::read_to_string(round_trip).unwrap(), record + "\n");
    s.finish("thinking_timeout_recovery_retries_and_persists");
}

#[test]
fn rpc_mode_reports_manual_compaction_failures() {
    let mut s = Session::start_with_responses(
        &[],
        r#"[{"text":"Hello there","endTurn":"greeted","toolId":"call-1"},{"text":"Summary of the conversation."}]"#,
    );
    assert_eq!(s.prompt("p1", "hello")["success"], true);
    s.event("agent_end");
    s.settled();
    let compact = s.command(json!({"id":"c1","type":"compact"}));
    assert_eq!(compact["success"], false);
    assert_eq!(compact["error"], "Nothing to compact (session too small)");
    let state = s.command(json!({"id":"s1","type":"get_state"}));
    assert_eq!(state["data"]["isStreaming"], false);
    s.finish("rpc_mode_reports_manual_compaction_failures");
}

#[test]
fn rpc_mode_routes_extension_ui_dialogs() {
    let mut s = Session::start_with_settings(
        &[("PI_HARNESS_APPROVAL", "1")],
        RESPONSES,
        Some(r#"{"approvalPreset":"ask-me"}"#),
    );
    assert_eq!(s.prompt("p1", "hello")["success"], true);
    let request = decode(&s.rpc.wait_for(|line| line.contains("\"method\":\"select\"")));
    s.send(&json!({"type":"extension_ui_response","id":request["id"],"value":"Allow once"}).to_string());
    let end = s.event("agent_end");
    assert!(end.to_string().contains("Hello there"));
    s.settled();
    let state = s.command(json!({"id":"s1","type":"get_state"}));
    assert_eq!(state["data"]["isStreaming"], false);
    s.finish("rpc_mode_routes_extension_ui_dialogs");
}

#[test]
fn rpc_startup_input_routes_dialog_replies_and_queues_commands_until_binding_finishes() {
    let mut s = Session::start_with(&[("PI_HARNESS_RPC_FIXTURE", r#"{"startupDialog":true}"#)]);
    let request = s.event("extension_ui_request");
    s.send(r#"{"id":"queued-state","type":"get_state"}"#);
    s.send(&json!({"type":"extension_ui_response","id":request["id"],"value":"two"}).to_string());
    assert_eq!(s.response("queued-state")["success"], true);
    assert_eq!(s.report("startup-dialog.json"), r#"{"value":"two"}"#);
    s.finish("rpc_startup_input_routes_dialog_replies_and_queues_commands_until_binding_finishes");
}

#[test]
fn rpc_startup_eof_cancels_pending_dialogs_and_shuts_down() {
    let mut s = Session::start_with(&[("PI_HARNESS_RPC_FIXTURE", r#"{"startupDialog":true}"#)]);
    let request = s.event("extension_ui_request");
    assert_eq!(request["method"], "select");
    let (lines, code, error) = s.rpc.finish();
    assert_eq!(code, 0, "{error}");
    assert!(error.is_empty(), "{error}");
    assert_eq!(
        std::fs::read_to_string(s.root.path().join("state/startup-dialog.json")).unwrap(),
        r#"{"value":null}"#
    );
    golden(
        "rpc_startup_eof_cancels_pending_dialogs_and_shuts_down",
        &s.normalizer,
        &lines,
    );
}

#[test]
fn rpc_mode_continues_an_interrupted_restored_session() {
    let mut s = Session::start_with(&[("PI_HARNESS_RESUME", "1")]);
    s.event("agent_end");
    s.settled();
    let state = s.command(json!({"id":"s1","type":"get_state"}));
    assert_eq!(state["data"]["isStreaming"], false);
    let messages = s.command(json!({"id":"m1","type":"get_messages"}));
    assert!(messages.to_string().contains("Hello there"));
    assert_eq!(s.command(json!({"id":"c1","type":"continue"}))["success"], true);
    s.settled();
    s.finish("rpc_mode_continues_an_interrupted_restored_session");
}

#[test]
fn rpc_call_tool_returns_success_and_inactive_responses() {
    let mut s = Session::start();
    let response = s.command(
        json!({"id":"remote-1","type":"call_tool","toolName":"end_turn","params":{"reason":"Fixture complete"}}),
    );
    assert_eq!(response["success"], true);
    assert_eq!(response["data"]["result"]["details"]["reason"], "Fixture complete");
    let response = s.command(json!({"id":"remote-2","type":"call_tool","toolName":"not-active","params":{}}));
    assert_eq!(response["success"], false);
    assert_eq!(response["error"], "Tool is not active: not-active");
    s.finish("rpc_call_tool_returns_success_and_inactive_responses");
}

/// QA r144 EEA F3: the error names the value the client sent, not a `{"value": ...}` wrapper.
#[test]
fn rpc_call_tool_rejects_non_object_and_missing_params() {
    let mut s = Session::start();
    let number = s.command(json!({"id":"number","type":"call_tool","toolName":"end_turn","params":5}));
    assert_eq!(number["success"], false);
    assert_eq!(number["error"], "Tool \"end_turn\" arguments must be an object, got: 5");
    let missing = s.command(json!({"id":"missing","type":"call_tool","toolName":"end_turn"}));
    assert_eq!(missing["success"], false);
    assert_eq!(
        missing["error"],
        "RPC field call_tool.params requires an object at the typed core boundary"
    );
    let (_, code, error) = s.rpc.finish();
    assert_eq!(code, 0, "{error}");
}

/// QA r144 EEA F2: `/model` runs through `prompt`, so queueing it is rejected like other commands.
#[test]
fn rpc_steer_and_follow_up_reject_a_queued_model_command() {
    let mut s = Session::start_with_responses(&[], r#"[{"pending":true}]"#);
    assert_eq!(s.prompt("prompt", "start working")["success"], true);
    s.event("model_request_start");
    for (id, kind, message) in [
        ("steer", "steer", "/model faux/faux-text"),
        ("follow", "follow_up", "/model"),
    ] {
        let response = s.command(json!({"id":id,"type":kind,"message":message}));
        assert_eq!(response["success"], false, "{response}");
        assert_eq!(
            response["error"],
            "Extension command \"/model\" cannot be queued. Use prompt() or execute the command when not streaming."
        );
    }
    let state = s.command(json!({"id":"state","type":"get_state"}));
    assert_eq!(state["data"]["pendingMessageCount"], 0);
    s.send(r#"{"id":"abort","type":"abort"}"#);
    s.settled();
    let messages = s.command(json!({"id":"messages","type":"get_messages"}));
    assert!(!messages.to_string().contains(r#""text":"/model"#), "{messages}");
    let (_, code, error) = s.rpc.finish();
    assert_eq!(code, 0, "{error}");
    let contexts = std::fs::read_to_string(s.root.path().join("context.jsonl")).unwrap();
    assert!(!contexts.contains(r#""text":"/model"#), "{contexts}");
}

/// A remote tool session stops its worker by closing stdin; the running tool's child must not outlive the worker.
#[test]
fn rpc_stdin_eof_stops_the_child_of_a_running_call_tool() {
    let mut s = Session::start_with(&[("PI_HARNESS_BASH_TOOL", "1")]);
    let pid_file = s.root.path().join("tool-child.pid");
    let command = format!("echo $$ > '{}'; exec sleep 300", pid_file.display());
    s.rpc
        .send(&json!({"id":"long","type":"call_tool","toolName":"bash","params":{"command":command}}).to_string());
    let child_pid = wait_for_pid_file(&pid_file);

    s.rpc.close_stdin();
    let (_, code, error) = s.rpc.finish_with_exit_deadline(Duration::from_secs(10));

    assert_eq!(code, 0, "{error}");
    let deadline = Instant::now() + Duration::from_secs(5);
    while process_is_alive(child_pid) {
        assert!(
            Instant::now() < deadline,
            "tool child {child_pid} outlived the RPC worker"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn wait_for_pid_file(path: &Path) -> u32 {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(pid) = std::fs::read_to_string(path)
            .ok()
            .and_then(|text| text.trim().parse().ok())
        {
            return pid;
        }
        assert!(Instant::now() < deadline, "tool child must write its pid");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Running or sleeping; a zombie has exited and only waits for its parent to reap it.
fn process_is_alive(pid: u32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/stat"))
        .ok()
        .and_then(|stat| stat.rsplit_once(") ").map(|(_, rest)| !rest.starts_with('Z')))
        .unwrap_or(false)
}

#[test]
fn rpc_cycle_model_backward_selects_previous_scoped_model() {
    let config = tempfile::tempdir().unwrap();
    let models_json = config.path().join("models.json");
    std::fs::write(
        &models_json,
        r#"{"providers":{"local":{"api":"openai-completions","baseUrl":"https://fixture.invalid","apiKey":"fixture-key","models":[{"id":"first","name":"First"},{"id":"middle","name":"Middle"},{"id":"last","name":"Last"}]}}}"#,
    )
    .unwrap();
    let mut s = Session::start_with(&[("PI_HARNESS_MODELS_JSON", models_json.to_str().unwrap())]);
    let scope = s
        .command(json!({"id":"scope","type":"set_scoped_models","models":["local/first","local/middle","local/last"]}));
    assert_eq!(scope["success"], true, "{scope}");
    let selected = s.command(json!({"id":"set","type":"set_model","provider":"local","modelId":"middle"}));
    assert_eq!(selected["success"], true, "{selected}");
    for (direction, expected) in [
        (Some("backward"), "first"),
        (Some("backward"), "last"),
        (Some("forward"), "first"),
        (None, "middle"),
    ] {
        let mut command = json!({"id":"cycle","type":"cycle_model"});
        if let Some(direction) = direction {
            command["direction"] = json!(direction);
        }
        let result = s.command(command);
        assert_eq!(result["success"], true, "{result}");
        assert_eq!(result["data"]["model"]["id"], expected);
        assert_eq!(result["data"]["isScoped"], true);
        let state = s.command(json!({"id":"state","type":"get_state"}));
        assert_eq!(state["data"]["model"]["id"], expected);
    }
    let (_, code, error) = s.rpc.finish();
    assert_eq!(code, 0, "{error}");
}

#[test]
fn rpc_cycle_model_rejects_invalid_direction() {
    let mut s = Session::start();
    for direction in [json!("sideways"), json!(17), Value::Null] {
        let response = s.command(json!({"id":"cycle","type":"cycle_model","direction":direction}));
        assert_eq!(response["success"], false, "{response}");
        assert!(response["error"].as_str().unwrap().contains("direction"), "{response}");
    }
    let (_, code, error) = s.rpc.finish();
    assert_eq!(code, 0, "{error}");
}

#[test]
fn rpc_model_commands_return_registry_models_unchanged() {
    const KEPT_COMPAT: &str = r#""compat":{"zeta":"z","supportsStore":false,"alpha":[1]}"#;
    let config = tempfile::tempdir().expect("models.json dir");
    let models_json = config.path().join("models.json");
    std::fs::write(
        &models_json,
        r#"{"providers":{"local":{"api":"openai-completions","baseUrl":"https://fixture.invalid","apiKey":"fixture-key","models":[{"unknownBefore":{"b":1},"id":"kept","name":"Kept","contextWindow":32,"compat":{"zeta":"z","supportsStore":false,"alpha":[1]},"unknownAfter":"after"}]}}}"#,
    )
    .expect("write models.json");
    let mut session = Session::start_with(&[("PI_HARNESS_MODELS_JSON", models_json.to_str().unwrap())]);

    for command in [
        json!({"id":"available","type":"get_available_models"}),
        json!({"id":"select","type":"set_model","provider":"local","modelId":"kept"}),
        json!({"id":"state","type":"get_state"}),
    ] {
        session.send(&command.to_string());
        let native = session.rpc.wait_for_id(command["id"].as_str().unwrap());
        assert!(native.contains(KEPT_COMPAT), "{native}");
        assert!(!native.contains("unknownAfter"), "{native}");
    }
    session.finish("rpc_model_commands_return_registry_models_unchanged");
}

#[cfg(unix)]
#[test]
fn rpc_share_session_uses_gh_flow_and_viewer_url() {
    use std::os::unix::fs::PermissionsExt;

    let bin = tempfile::tempdir().expect("fake gh directory");
    let gh = bin.path().join("gh");
    let fake_gh = r#"#!/usr/bin/python3
import sys

args = sys.argv[1:]
if args == ["auth", "status"]:
    raise SystemExit(0)
if args[:3] == ["gist", "create", "--public=false"]:
    print("https://gist.github.com/fixture-id")
    raise SystemExit(0)
raise SystemExit(64)
"#;
    std::fs::write(&gh, fake_gh).expect("fake gh script");
    let mut permissions = std::fs::metadata(&gh).unwrap().permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&gh, permissions).expect("make fake gh executable");
    let path = format!("{}:{}", bin.path().display(), std::env::var("PATH").expect("PATH"));
    let mut session = Session::start_with(&[("PATH", &path)]);
    assert_eq!(session.prompt("prompt", "share this")["success"], true);
    session.settled();
    let response = session.command(json!({"id":"share","type":"share_session"}));
    assert_eq!(response["success"], true, "{response}");
    assert!(response["data"]["url"].as_str().unwrap().ends_with("#fixture-id"));
    session.finish("rpc_share_session_uses_gh_flow_and_viewer_url");
}
#[test]
fn rpc_agent_commands_without_controls_return_errors() {
    let mut session = Session::start();
    for command in [
        json!({"id":"agents","type":"get_agents"}),
        json!({"id":"messages","type":"get_agent_messages","agentId":"agent-missing"}),
        json!({"id":"steer","type":"steer_agent","agentId":"agent-missing","message":"hello"}),
    ] {
        let response = session.command(command);
        assert_eq!(response["success"], false);
        assert_eq!(
            response["error"],
            "Agents are unavailable in this session (started with --no-supervisor)"
        );
    }
    session.finish("rpc_agent_commands_without_controls_return_errors");
}

#[test]
fn rpc_info_commands_return_wire_data() {
    let mut s = Session::start();
    for command in [
        json!({"id":"tools","type":"get_tools"}),
        json!({"id":"extensions","type":"get_extensions"}),
        json!({"id":"keybindings","type":"get_keybindings"}),
        json!({"id":"scoped-empty","type":"get_scoped_models"}),
    ] {
        let response = s.command(command);
        assert_eq!(response["success"], true, "{response}");
    }
    let available = s.command(json!({"id":"available","type":"get_available_models"}));
    let model = &available["data"]["models"][0];
    let pattern = format!(
        "{}/{}",
        model["provider"].as_str().unwrap(),
        model["id"].as_str().unwrap()
    );
    assert_eq!(
        s.command(json!({"id":"scoped-set","type":"set_scoped_models","models":[pattern]}))["success"],
        true
    );
    assert_eq!(
        s.command(json!({"id":"scoped-read","type":"get_scoped_models"}))["success"],
        true
    );
    for command in [
        json!({"id":"sessions","type":"list_sessions"}),
        json!({"id":"sessions-all","type":"list_sessions","scope":"all"}),
    ] {
        let response = s.command(command);
        let sessions = response["data"]["sessions"].as_array().unwrap();
        assert_eq!(sessions.len(), 1);
        assert!(sessions[0]["modified"].is_string());
        assert!(sessions[0]["path"].is_string());
    }
    for command in [
        json!({"id":"trust-read","type":"get_project_trust"}),
        json!({"id":"trust-set","type":"set_project_trust","trusted":true}),
        json!({"id":"trust-read-after","type":"get_project_trust"}),
        json!({"id":"continue-empty","type":"continue"}),
        json!({"id":"reload","type":"reload"}),
    ] {
        let response = s.command(command);
        assert_eq!(response["success"], true, "{response}");
    }
    std::fs::create_dir_all(s.root.path().join("cwd/other")).unwrap();
    assert_eq!(
        s.command(json!({"id":"set-cwd","type":"set_cwd","cwd":"other"}))["success"],
        true
    );
    let import_path = s.root.path().join("import.jsonl");
    let header = json!({"type":"session","version":3,"id":"rpc-imported-session","timestamp":"2026-11-27T00:00:00.000Z","cwd":s.root.path().join("cwd/other")});
    let message = json!({"type":"message","id":"rpc-imported-message","parentId":null,"timestamp":"2026-11-27T00:00:01.000Z","message":{"role":"user","content":[{"type":"text","text":"imported"}],"timestamp":1795737601000.0}});
    std::fs::write(&import_path, format!("{header}\n{message}\n")).unwrap();
    let imported = s.command(json!({"id":"import","type":"import_session","path":import_path}));
    assert_eq!(imported["data"]["cancelled"], false);
    let response = s.command(json!({"id":"changelog","type":"get_changelog"}));
    assert!(response["data"]["changelog"].as_str().is_some());
    s.finish("rpc_info_commands_return_wire_data");
}

/// The saved history is over `thresholdTokens`, so the prompt starts a threshold compaction
/// whose summarization request never answers; only `abort` can end it.
#[test]
fn rpc_abort_cancels_a_running_threshold_compaction() {
    let mut s = Session::start_with_responses(&[], r#"[{"pending":true}]"#);
    std::fs::write(
        s.root.path().join("agent/settings.json"),
        r#"{"compaction":{"enabled":true,"thresholdTokens":50}}"#,
    )
    .unwrap();
    assert_eq!(s.command(json!({"id":"reload","type":"reload"}))["success"], true);
    let path = write_long_session_fixture(&s);
    let switched = s.command(json!({"id":"switch","type":"switch_session","sessionPath":path}));
    assert_eq!(switched["success"], true, "{switched}");

    s.send(r#"{"id":"prompt","type":"prompt","message":"one more question"}"#);
    s.event("compaction_start");
    let abort = s.command(json!({"id":"abort","type":"abort"}));
    assert_eq!(abort["success"], true, "{abort}");
    let end = s.event("compaction_end");

    assert_eq!(end["aborted"], true, "{end}");
    let stats = s.command(json!({"id":"state","type":"get_state"}));
    assert_eq!(stats["data"]["isCompacting"], false, "{stats}");
    let transcript = std::fs::read_to_string(&path).unwrap();
    assert!(!transcript.contains("\"type\":\"compaction\""), "{transcript}");
    let (_, code, error) = s.rpc.finish();
    assert_eq!(code, 0, "{error}");
}

/// `reload` reports a settings file that loads with an error on stderr, like startup does
/// (settings-manager.md: the removed `thresholdPercent` names `thresholdTokens` on reload).
#[test]
fn rpc_reload_reports_settings_file_errors_on_stderr() {
    let mut s = Session::start();
    std::fs::write(
        s.root.path().join("agent/settings.json"),
        r#"{"compaction":{"thresholdPercent":64}}"#,
    )
    .unwrap();
    assert_eq!(s.command(json!({"id":"reload","type":"reload"}))["success"], true);
    let (_lines, code, error) = s.rpc.finish();
    assert_eq!(code, 0, "{error}");
    assert!(
        error.contains(
            "Warning: (reload, global settings) compaction.thresholdPercent was removed and is ignored; set compaction.thresholdTokens"
        ),
        "{error}"
    );
}

/// Starts RPC with a reasoning model `local/thinker` and the given global settings.json text.
fn start_with_thinker_and_settings(settings: &str) -> (Session, TempDir) {
    let config = tempfile::tempdir().unwrap();
    let models_json = config.path().join("models.json");
    std::fs::write(
        &models_json,
        r#"{"providers":{"local":{"api":"openai-completions","baseUrl":"https://fixture.invalid","apiKey":"fixture-key","models":[{"id":"thinker","reasoning":true}]}}}"#,
    )
    .unwrap();
    let env = [("PI_HARNESS_MODELS_JSON", models_json.to_str().unwrap())];
    (Session::start_with_settings(&env, RESPONSES, Some(settings)), config)
}

/// A change while the global settings.json is invalid applies for this run, leaves the file as it
/// is and is reported on stderr right after the command that made it, once, labeled with that
/// command; `reload` adds no second report (QA r144 EEB-3, decided 2026-12-11).
#[test]
fn rpc_change_while_settings_are_invalid_applies_and_warns_once_without_saving() {
    let broken = r#"{"defaultProvider": "mock", BROKEN"#;
    let (mut s, _config) = start_with_thinker_and_settings(broken);
    for command in [
        json!({"id":"model","type":"set_model","provider":"local","modelId":"thinker"}),
        json!({"id":"thinking","type":"set_thinking_level","level":"minimal"}),
        json!({"id":"compaction","type":"set_auto_compaction","enabled":false}),
    ] {
        let response = s.command(command);
        assert_eq!(response["success"], true, "{response}");
    }
    let state = s.command(json!({"id":"state","type":"get_state"}));
    assert_eq!(state["data"]["model"]["id"], "thinker", "{state}");
    assert_eq!(state["data"]["thinkingLevel"], "minimal", "{state}");
    assert_eq!(state["data"]["autoCompactionEnabled"], false, "{state}");
    assert_eq!(s.command(json!({"id":"reload","type":"reload"}))["success"], true);
    let settings_path = s.root.path().join("agent/settings.json");
    let (_lines, code, error) = s.rpc.finish();
    assert_eq!(code, 0, "{error}");
    let not_saved = format!(
        "global settings) Settings not saved: {} is invalid; the change applies only to this run",
        settings_path.display()
    );
    let warning = format!("Warning: (set_auto_compaction, {not_saved}");
    assert_eq!(error.matches(&warning).count(), 1, "{error}");
    assert_eq!(error.matches(&not_saved).count(), 1, "{error}");
    assert_eq!(std::fs::read_to_string(&settings_path).unwrap(), broken);
}

/// A settings change saved normally writes nothing to stderr (QA r144 EEB-3). A model or effort change over RPC
/// applies to its session only and leaves the defaults alone.
#[test]
fn rpc_saves_settings_without_warning_and_keeps_the_default_model() {
    let (mut s, _config) = start_with_thinker_and_settings(r#"{"theme":"dark"}"#);
    for command in [
        json!({"id":"model","type":"set_model","provider":"local","modelId":"thinker"}),
        json!({"id":"thinking","type":"set_thinking_level","level":"minimal"}),
        json!({"id":"compaction","type":"set_auto_compaction","enabled":false}),
    ] {
        let response = s.command(command);
        assert_eq!(response["success"], true, "{response}");
    }
    let settings_path = s.root.path().join("agent/settings.json");
    let (_lines, code, error) = s.rpc.finish();
    assert_eq!(code, 0, "{error}");
    assert_eq!(error, "");
    let saved: Value = serde_json::from_str(&std::fs::read_to_string(&settings_path).unwrap()).unwrap();
    assert_eq!(saved["compaction"]["enabled"], false, "{saved}");
    for key in ["defaultProvider", "defaultModel", "defaultThinkingLevel"] {
        assert!(saved.get(key).is_none(), "{key}: {saved}");
    }
    assert_eq!(saved["theme"], "dark", "{saved}");
}

#[test]
fn rpc_compaction_summary_edit_persists_and_rebuilds_context() {
    let mut s = Session::start();
    let path = open_compaction_fixture(&mut s, false);
    let updated =
        s.command(json!({"id":"edit","type":"update_compaction_summary","entryId":"compact","summary":"new summary"}));
    assert_eq!(
        updated,
        json!({"id":"edit","type":"response","command":"update_compaction_summary","success":true})
    );
    for (id, error) in [("absent", "not found"), ("kept", "not a compaction")] {
        let result = s.command(json!({"id":"invalid","type":"update_compaction_summary","entryId":id,"summary":"bad"}));
        assert_eq!(result["success"], false);
        assert!(result["error"].as_str().unwrap().contains(error), "{result}");
    }
    for command in ["get_entries", "get_tree", "get_messages"] {
        let result = s.command(json!({"id":command,"type":command}));
        assert_eq!(result["success"], true);
        assert!(result["data"].to_string().contains("new summary"), "{result}");
        assert!(!result["data"].to_string().contains("old summary"), "{result}");
    }
    let persisted = std::fs::read_to_string(path).unwrap();
    assert!(persisted.contains("new summary"));
    assert!(!persisted.contains("old summary"));
    let (_, code, error) = s.rpc.finish();
    assert_eq!(code, 0, "{error}");
}

#[test]
fn rpc_compaction_summary_materializes_and_aborts_without_persisting() {
    let mut s = Session::start_with_responses(&[], r#"[{"text":"materialized text"},{"pending":true}]"#);
    let path = open_compaction_fixture(&mut s, true);
    let before = std::fs::read_to_string(&path).unwrap();
    let tree = s.command(json!({"id":"tree","type":"get_tree"}));
    assert!(tree["data"].to_string().contains("providerNative"), "{tree}");
    let result = s.command(json!({"id":"load","type":"materialize_compaction_summary","entryId":"compact"}));
    assert_eq!(result["data"], json!({"summary":"materialized text"}), "{result}");
    s.send(r#"{"id":"pending","type":"materialize_compaction_summary","entryId":"compact"}"#);
    let abort = s.command(json!({"id":"abort","type":"abort_compaction_summary_materialization"}));
    assert_eq!(abort["success"], true, "{abort}");
    let result = s
        .rpc
        .collected
        .iter()
        .map(|line| decode(line))
        .find(|line| line["id"] == "pending")
        .unwrap_or_else(|| s.response("pending"));
    assert_eq!(result["data"], json!({"aborted":true}), "{result}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
    let (_, code, error) = s.rpc.finish();
    assert_eq!(code, 0, "{error}");
}

#[test]
fn rpc_abort_cancels_a_running_manual_compaction() {
    let mut s = Session::start_with_responses(&[], r#"[{"pending":true}]"#);
    let path = write_long_session_fixture(&s);
    let switched = s.command(json!({"id":"switch","type":"switch_session","sessionPath":path}));
    assert_eq!(switched["success"], true, "{switched}");
    let before = std::fs::read_to_string(&path).unwrap();

    s.send(r#"{"id":"compact","type":"compact"}"#);
    s.event("compaction_start");
    let abort = s.command(json!({"id":"abort","type":"abort"}));
    assert_eq!(abort["success"], true, "{abort}");
    let compact = s
        .rpc
        .collected
        .iter()
        .map(|line| decode(line))
        .find(|line| line["id"] == "compact")
        .unwrap_or_else(|| s.response("compact"));

    assert_eq!(compact["success"], false, "{compact}");
    assert_eq!(compact["error"], "Compaction cancelled", "{compact}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
    let (_, code, error) = s.rpc.finish();
    assert_eq!(code, 0, "{error}");
}

#[test]
fn rpc_interrupt_turn_leaves_a_manual_compaction_of_an_idle_session_alone() {
    let mut s = Session::start_with_responses(&[], r#"[{"pending":true}]"#);
    let path = write_long_session_fixture(&s);
    let switched = s.command(json!({"id":"switch","type":"switch_session","sessionPath":path}));
    assert_eq!(switched["success"], true, "{switched}");
    s.send(r#"{"id":"compact","type":"compact"}"#);
    s.event("compaction_start");

    let interrupt = s.command(json!({"id":"interrupt","type":"interrupt_turn"}));

    assert_eq!(interrupt["success"], true, "{interrupt}");
    let state = s.command(json!({"id":"state","type":"get_state"}));
    assert_eq!(state["data"]["isCompacting"], true, "{state}");
    let (_, code, error) = s.rpc.finish();
    assert_eq!(code, 0, "{error}");
}

/// QA r139 F2 and r148 EEJ F1: a session transition during a running prompt turn ends that
/// dispatch first, so the client gets one `agent_end` for each `agent_start` and the prompt's one
/// `agent_settled` before the transition response.
#[test]
fn rpc_session_transitions_end_the_running_turn_first() {
    for transition in [
        json!({"id":"transition","type":"clone"}),
        json!({"id":"transition","type":"new_session"}),
        json!({"id":"transition","type":"switch_session"}),
    ] {
        let mut s = Session::start_with_settings(
            &[("PI_HARNESS_BASH_TOOL", "1")],
            r#"[{"tool":{"name":"bash","arguments":{"command":"true"},"id":"bash-held"}},{"text":"Ran it.","endTurn":"done","toolId":"finish-held"}]"#,
            Some(r#"{"approvalPreset":"ask-me"}"#),
        );
        let mut transition = transition;
        if transition["type"] == "switch_session" {
            transition["sessionPath"] = json!(write_long_session_fixture(&s));
        }
        assert_eq!(s.prompt("prompt", "Run one command")["success"], true);
        s.rpc.wait_for(|line| line.contains("\"method\":\"select\""));
        let response = s.command(transition.clone());
        assert_eq!(response["success"], true, "{response}");
        let (lines, code, error) = s.rpc.finish();
        assert_eq!(code, 0, "{error}");
        let count = |kind: &str| {
            let needle = format!("\"type\":\"{kind}\"");
            lines.iter().filter(|line| line.contains(&needle)).count()
        };
        assert_eq!(count("agent_start"), 1, "{transition}");
        assert_eq!(count("agent_end"), 1, "{transition}: the running turn must end");
        let settled: Vec<usize> = lines
            .iter()
            .enumerate()
            .filter(|(_, line)| line.contains("\"type\":\"agent_settled\""))
            .map(|(index, _)| index)
            .collect();
        assert_eq!(settled.len(), 1, "{transition}: the prompt dispatch must settle once");
        assert_eq!(
            decode(&lines[settled[0]]),
            json!({"type":"agent_settled","aborted":true})
        );
        let responded = lines
            .iter()
            .position(|line| decode(line)["id"] == "transition")
            .expect("transition response");
        assert!(
            settled[0] < responded,
            "{transition}: settled after the transition response"
        );
    }
}

/// QA r144 EEA F4 (user decision 2026-12-11): an empty or whitespace-only `prompt` is rejected
/// and makes no model call.
#[test]
fn rpc_prompt_rejects_empty_and_whitespace_messages_without_a_model_call() {
    let mut s = Session::start();
    for (id, message) in [("empty", ""), ("blank", " \n\t\u{3000} ")] {
        let response = s.prompt(id, message);
        assert_eq!(response["success"], false, "{response}");
        assert_eq!(response["error"], "Cannot prompt: the message is empty");
    }
    let messages = s.command(json!({"id":"messages","type":"get_messages"}));
    assert_eq!(messages["data"]["messages"], json!([]), "{messages}");
    let (lines, code, error) = s.rpc.finish();
    assert_eq!(code, 0, "{error}");
    assert!(!lines.iter().any(|line| line.contains("\"type\":\"agent_start\"")));
    assert!(
        !s.root.path().join("context.jsonl").exists(),
        "the provider got a request"
    );
}

/// QA r144 EEA F4 (user decision 2026-12-11): a whitespace-only `steer` is rejected and does not
/// interrupt the streaming reply.
#[test]
fn rpc_whitespace_steer_is_rejected_and_the_streaming_reply_finishes() {
    let reply = "This reply streams slowly enough for a steer to arrive before it ends.";
    let responses = json!([{"text":reply,"endTurn":"done","toolId":"finish-steer"}]).to_string();
    let mut s = Session::start_with_responses(&[("PI_HARNESS_TOKENS_PER_SECOND", "20")], &responses);
    assert_eq!(s.prompt("prompt", "Write a reply")["success"], true);
    s.event("message_update");
    let steer = s.command(json!({"id":"steer","type":"steer","message":" \n\t "}));
    assert_eq!(steer["success"], false, "{steer}");
    assert_eq!(steer["error"], "Cannot steer: the message is empty");
    let ended = |lines: &[String]| lines.iter().any(|line| line.contains("\"type\":\"agent_end\""));
    assert!(
        !ended(&s.rpc.collected),
        "the steer must arrive while the reply streams"
    );
    s.settled();
    let text = s.command(json!({"id":"text","type":"get_last_assistant_text"}));
    assert_eq!(text["data"]["text"], reply, "{text}");
    let messages = s.command(json!({"id":"messages","type":"get_messages"}));
    let messages = messages["data"]["messages"].as_array().unwrap().clone();
    assert_eq!(messages.iter().filter(|message| message["role"] == "user").count(), 1);
    assert!(messages.iter().all(|message| message["stopReason"] != "aborted"));
    let (_, code, error) = s.rpc.finish();
    assert_eq!(code, 0, "{error}");
    let contexts = std::fs::read_to_string(s.root.path().join("context.jsonl")).unwrap();
    assert_eq!(contexts.lines().count(), 1, "one provider request: {contexts}");
}

/// QA r144 EEA F4 (user decision 2026-12-11): an empty `follow_up` is rejected and queues nothing;
/// a follow-up with only images is still accepted.
#[test]
fn rpc_empty_follow_up_is_rejected_but_an_image_only_follow_up_queues() {
    let mut s = Session::start_with_responses(&[], r#"[{"pending":true}]"#);
    assert_eq!(s.prompt("prompt", "start working")["success"], true);
    s.event("model_request_start");
    let empty = s.command(json!({"id":"empty","type":"follow_up","message":""}));
    assert_eq!(empty["success"], false, "{empty}");
    assert_eq!(empty["error"], "Cannot follow_up: the message is empty");
    let state = s.command(json!({"id":"state","type":"get_state"}));
    assert_eq!(state["data"]["pendingMessageCount"], 0);
    let image = json!({"type":"image","data":"YQ==","mimeType":"image/png"});
    let with_image = s.command(json!({"id":"image","type":"follow_up","message":"","images":[image]}));
    assert_eq!(with_image["success"], true, "{with_image}");
    let state = s.command(json!({"id":"state-image","type":"get_state"}));
    assert_eq!(state["data"]["pendingMessageCount"], 1);
    s.send(r#"{"id":"abort","type":"abort"}"#);
    s.settled();
    let (_, code, error) = s.rpc.finish();
    assert_eq!(code, 0, "{error}");
}

/// An alert relay or a client that writes a prompt itself does not speak with the user's rank.
#[test]
fn rpc_automatic_messages_are_not_stored_as_the_users_words() {
    let mut s = Session::start();
    for (id, automatic) in [("typed", json!(null)), ("alert", json!(true))] {
        let mut prompt = json!({"id":id,"type":"prompt","message":format!("{id} text")});
        if automatic == true {
            prompt["automatic"] = automatic;
        }
        let accepted = s.command(prompt);
        assert_eq!(accepted["success"], true, "{accepted}");
        s.settled();
    }
    for kind in ["prompt", "steer", "follow_up"] {
        let refused = s.command(json!({"id":"bad","type":kind,"message":"text","automatic":"yes"}));
        assert_eq!(refused["success"], false, "{refused}");
    }

    let entries = s.command(json!({"id":"entries","type":"get_entries"}));
    let sources = entries["data"]["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|entry| entry["message"]["role"] == "user")
        .map(|entry| entry["message"]["inputSource"].clone())
        .collect::<Vec<_>>();
    assert_eq!(sources, [json!("rpc"), json!("extension")]);
    let (_, code, error) = s.rpc.finish();
    assert_eq!(code, 0, "{error}");
}

#[test]
fn rpc_refused_relocation_keeps_the_queued_message() {
    let mut s = Session::start();
    let fixture = write_long_session_fixture(&s);
    let cwd = s.root.path().join("cwd");
    let default_file = |cwd: &std::path::Path| {
        let directory = pi_coding_agent::core::session_manager::get_default_session_dir(
            &cwd.to_str().unwrap().into(),
            Some(&s.root.path().join("agent").to_str().unwrap().into()),
        )
        .unwrap();
        std::path::PathBuf::from(directory.to_utf8_lossy()).join(fixture.file_name().unwrap())
    };
    let other = cwd.join("other");
    std::fs::create_dir_all(&other).unwrap();
    let (current, occupied) = (default_file(&cwd), default_file(&other));
    std::fs::copy(&fixture, &current).unwrap();
    std::fs::write(&occupied, "another session").unwrap();
    let switched = s.command(json!({"id":"switch","type":"switch_session","sessionPath":current}));
    assert_eq!(switched["success"], true, "{switched}");
    let queued = s.command(json!({"id":"queue","type":"follow_up","message":"keep this message"}));
    assert_eq!(queued["success"], true, "{queued}");

    let refused = s.command(json!({"id":"refused","type":"set_cwd","cwd":"other"}));

    assert_eq!(refused["success"], false, "{refused}");
    let state = s.command(json!({"id":"state","type":"get_state"}));
    assert_eq!(state["data"]["pendingMessageCount"], 1, "{state}");
    let (_, code, error) = s.rpc.finish();
    assert_eq!(code, 0, "{error}");
}

/// pi server keys browser use, computer use and local network by transcript path, so a
/// relocation reports the session's transcript path once the session is rebound.
#[test]
fn rpc_relocation_reports_the_rebound_session_file() {
    let mut s = Session::start();
    s.prompt("first", "hello");
    s.settled();
    std::fs::create_dir_all(s.root.path().join("cwd/other")).unwrap();
    assert_eq!(
        s.command(json!({"id":"set-cwd","type":"set_cwd","cwd":"other"}))["success"],
        true
    );
    let state = s.command(json!({"id":"state","type":"get_state"}))["data"].clone();
    let (lines, code, error) = s.rpc.finish();
    assert_eq!(code, 0, "{error}");
    let rebound = lines
        .iter()
        .map(|line| decode(line))
        .filter(|frame| frame["type"] == "session_rebound")
        .collect::<Vec<_>>();
    assert_eq!(
        rebound,
        vec![json!({"type":"session_rebound","sessionId":state["sessionId"],"sessionFile":state["sessionFile"]})]
    );
}
