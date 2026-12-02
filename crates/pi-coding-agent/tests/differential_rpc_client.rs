use crate::shared_executable_script as executable_script;
use crate::shared_oracle as oracle;

use pi_coding_agent::modes::rpc::{RpcClient, RpcClientOptions, RpcCommandBody, RpcExtensionUiResponse};
use pi_js_compat::js_json::{self, JsValue};
use std::time::Duration;

const CHILD: &str = include_str!("../../../oracle/rpc-client-child.mjs");
const SOURCE: &str = "packages/coding-agent/src/modes/rpc/rpc-client.ts";

async fn native(request: &JsValue) -> JsValue {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("child.mjs");
    std::fs::write(&path, CHILD).unwrap();
    let options = rpc_fixture_client_options(request, &path);
    let client = RpcClient::new(options);
    let removal = std::sync::Arc::new(std::sync::Mutex::new(None));
    if request.get("listenerRemovesItself").and_then(JsValue::as_bool) == Some(true) {
        let slot = removal.clone();
        let subscription = client.on_event(move |_| {
            drop(slot.lock().unwrap().take());
            Ok(())
        });
        *removal.lock().unwrap() = Some(subscription);
    }
    let _fault = if request.get("listenerFault").and_then(JsValue::as_bool) == Some(true) {
        Some(client.on_event(|event| {
            if event.get("willRetry").and_then(JsValue::as_bool) == Some(true) {
                return Err(pi_ai::request::CallbackError::new("fixture callback"));
            }
            Ok(())
        }))
    } else {
        None
    };
    if request.get("operation").and_then(JsValue::as_string) == Some(&"spawn_error".into()) {
        let first = start_outcome(&client).await;
        let second = start_outcome(&client).await;
        client.stop().await.unwrap();
        let third = start_outcome(&client).await;
        client.stop().await.unwrap();
        return pi_js_compat::js_json!({"ok":true,"value":[first,second,third]});
    }
    client.start().await.unwrap();
    let result = if request.get("operation").and_then(JsValue::as_string) == Some(&"pipe_error".into()) {
        run_closed_pipe_case(&client).await
    } else if request.get("operation").and_then(JsValue::as_string) == Some(&"blocked_write".into()) {
        run_blocked_write_case(&client).await
    } else if request.get("operation").and_then(JsValue::as_string) == Some(&"stop_writing".into()) {
        client.stop().await.unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
        Ok(pi_js_compat::js_json!({"ok":true,"value":{"stderr":client.stderr()}}))
    } else if request.get("operation").and_then(JsValue::as_string) == Some(&"void_command".into()) {
        call_void_command(&client, request)
            .await
            .map(|()| pi_js_compat::js_json!({"ok":true}))
    } else if request.get("operation").and_then(JsValue::as_string) == Some(&"ui_response".into()) {
        send_ui_response(&client, request).await
    } else if request.get("operation").and_then(JsValue::as_string) == Some(&"idle".into()) {
        let (idle, sent) = tokio::join!(client.wait_for_idle(2000.0), client.prompt("input", None));
        sent.unwrap();
        idle.map(|()| pi_js_compat::js_json!({"ok":true}))
    } else if request.get("operation").and_then(JsValue::as_string) == Some(&"timeout".into()) {
        run_rpc_timeout_case(&client, request).await
    } else if request.get("operation").and_then(JsValue::as_string) == Some(&"collector_skip".into()) {
        run_collector_skip_case(&client).await
    } else if request.get("operation").and_then(JsValue::as_string) == Some(&"typed".into()) {
        run_typed_rpc_case(&client, request).await
    } else if request.get("operation").and_then(JsValue::as_string) == Some(&"send".into()) {
        client
            .send(RpcCommandBody::GetState)
            .await
            .map(|value| pi_js_compat::js_json!({"ok":true,"value":value}))
    } else {
        let (events, sent) = tokio::join!(client.collect_events(2000.0), client.prompt("input", None));
        sent.unwrap();
        events.map(|value| pi_js_compat::js_json!({"ok":true,"value":value}))
    };
    client.stop().await.unwrap();
    match result {
        Ok(value) => value,
        Err(error) => pi_js_compat::js_json!({"ok":false,"error":error.value()}),
    }
}

fn rpc_fixture_client_options(request: &JsValue, path: &std::path::Path) -> RpcClientOptions {
    let mut options = RpcClientOptions {
        executable_path: request.get("executable").and_then(JsValue::as_string).cloned(),
        cli_path: Some(path.to_str().unwrap().into()),
        ..Default::default()
    };
    options.env.insert(
        "PI_RPC_CLIENT_REPLY".into(),
        js_json::stringify_lossless(request.get("reply").unwrap()).into(),
    );
    options.env.insert(
        "PI_RPC_EXTRA_EVENTS".into(),
        js_json::stringify_lossless(request.get("events").unwrap_or(&JsValue::Array(Vec::new()))).into(),
    );
    if let Some(path) = request.get("cliPath").and_then(JsValue::as_string) {
        options.cli_path = Some(path.clone());
    }
    if let Some(path) = request.get("cwd").and_then(JsValue::as_string) {
        options.cwd = Some(path.clone());
    }
    if let Some(args) = request.get("nodeArgs").and_then(JsValue::as_array) {
        options.node_args = args.iter().map(|arg| arg.as_string().unwrap().clone()).collect();
    }
    if let Some(env) = request.get("envOverrides").and_then(JsValue::as_object) {
        options.env.extend(
            env.iter()
                .map(|(key, value)| (key.clone(), value.as_string().unwrap().clone())),
        );
    }
    options.env.insert(
        "PI_RPC_WRITING".into(),
        if request.get("keepWriting").and_then(JsValue::as_bool) == Some(true) {
            "1".into()
        } else {
            "0".into()
        },
    );
    options.env.insert(
        "PI_RPC_BLOCK_INPUT".into(),
        if request.get("closeInput").and_then(JsValue::as_bool) == Some(true) {
            "close".into()
        } else if request.get("blockInput").and_then(JsValue::as_bool) == Some(true) {
            "1".into()
        } else {
            "0".into()
        },
    );
    options
}

async fn run_closed_pipe_case(client: &RpcClient) -> Result<JsValue, pi_coding_agent::modes::rpc::RpcClientError> {
    let input_closed = std::sync::Arc::new(tokio::sync::Notify::new());
    let closed = input_closed.clone();
    let _subscription = client.on_event(move |event| {
        if event.get("type").and_then(JsValue::as_string) == Some(&"stdin_closed".into()) {
            closed.notify_one();
        }
        Ok(())
    });
    let results = tokio::time::timeout(Duration::from_secs(2), async {
        tokio::join!(client.get_state(), async {
            input_closed.notified().await;
            client.get_state().await
        })
    })
    .await;
    match results {
        Ok((first, second)) => Ok(
            pi_js_compat::js_json!({"ok":true,"value":[first.err().map(|error|error.to_string()),second.err().map(|error|error.to_string())]}),
        ),
        Err(_) => Ok(pi_js_compat::js_json!({"blocked":true})),
    }
}

async fn run_blocked_write_case(client: &RpcClient) -> Result<JsValue, pi_coding_agent::modes::rpc::RpcClientError> {
    let results = tokio::time::timeout(Duration::from_secs(2), async {
        tokio::join!(client.prompt("x".repeat(2 * 1024 * 1024), None), client.stop())
    })
    .await;
    match results {
        Ok((sent, stopped)) => Ok(
            pi_js_compat::js_json!({"ok":true,"value":[sent.err().map(|error|error.to_string()),stopped.err().map(|error|error.to_string())]}),
        ),
        Err(_) => Ok(pi_js_compat::js_json!({"blocked":true})),
    }
}

async fn run_rpc_timeout_case(
    client: &RpcClient,
    request: &JsValue,
) -> Result<JsValue, pi_coding_agent::modes::rpc::RpcClientError> {
    let delay = match request.get("delay").unwrap() {
        JsValue::Number(value) => *value,
        JsValue::String(value) if value == "NaN" => f64::NAN,
        JsValue::String(value) if value == "Infinity" => f64::INFINITY,
        JsValue::String(value) if value == "-Infinity" => f64::NEG_INFINITY,
        _ => panic!("unknown timer fixture"),
    };
    if request.get("idleTimeout").and_then(JsValue::as_bool) == Some(true) {
        tokio::time::timeout(Duration::from_secs(2), client.wait_for_idle(delay))
            .await
            .expect("normalized idle timeout must settle")
            .map(|()| pi_js_compat::js_json!({"ok":true}))
    } else {
        tokio::time::timeout(Duration::from_secs(2), client.collect_events(delay))
            .await
            .expect("normalized collection timeout must settle")
            .map(|value| pi_js_compat::js_json!({"ok":true,"value":value}))
    }
}

async fn run_collector_skip_case(client: &RpcClient) -> Result<JsValue, pi_coding_agent::modes::rpc::RpcClientError> {
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<JsValue>::new()));
    let captured = seen.clone();
    let (events, (sent, _watcher)) = tokio::join!(client.collect_events(2000.0), async {
        let watcher = client.on_event(move |event| {
            captured.lock().unwrap().push(event.clone());
            Ok(())
        });
        (client.prompt("input", None).await, watcher)
    });
    sent.unwrap();
    events
        .map(|events| pi_js_compat::js_json!({"ok":true,"value":{"events":events,"seen":seen.lock().unwrap().clone()}}))
}

async fn run_typed_rpc_case(
    client: &RpcClient,
    request: &JsValue,
) -> Result<JsValue, pi_coding_agent::modes::rpc::RpcClientError> {
    match request
        .get("method")
        .and_then(JsValue::as_string)
        .and_then(|s| s.to_utf8().ok())
        .as_deref()
    {
        Some("model") => client
            .set_model("provider", "id")
            .await
            .map(|value| pi_js_compat::js_json!({"ok":true,"value":value})),
        Some("cycle") => client
            .cycle_model()
            .await
            .map(|value| pi_js_compat::js_json!({"ok":true,"value":value})),
        Some("models") => client
            .get_available_models()
            .await
            .map(|value| pi_js_compat::js_json!({"ok":true,"value":value})),
        Some("new") => client
            .new_session(None)
            .await
            .map(|value| pi_js_compat::js_json!({"ok":true,"value":value})),
        Some("entries") => client
            .get_entries(None)
            .await
            .map(|value| pi_js_compat::js_json!({"ok":true,"value":value})),
        Some("tree") => client
            .get_tree()
            .await
            .map(|value| pi_js_compat::js_json!({"ok":true,"value":value})),
        Some("fork_messages") => client
            .get_fork_messages()
            .await
            .map(|value| pi_js_compat::js_json!({"ok":true,"value":value})),
        Some("text") => client
            .get_last_assistant_text()
            .await
            .map(|value| pi_js_compat::js_json!({"ok":true,"value":value})),
        Some("detach") => client
            .detach_running_tool()
            .await
            .map(|value| pi_js_compat::js_json!({"ok":true,"value":value})),
        _ => panic!("unknown fixture method"),
    }
}

async fn call_void_command(
    client: &RpcClient,
    request: &JsValue,
) -> Result<(), pi_coding_agent::modes::rpc::RpcClientError> {
    let method = request
        .get("method")
        .and_then(JsValue::as_string)
        .and_then(|method| method.to_utf8().ok());
    match method.as_deref() {
        Some("prompt") => client.prompt("input", None).await,
        Some("steer") => client.steer("input", None).await,
        Some("follow_up") => client.follow_up("input", None).await,
        Some("abort") => client.abort().await,
        Some("interrupt") => client.interrupt().await,
        Some("set_thinking_level") => {
            client
                .set_thinking_level(pi_agent_core::harness::ThinkingLevel::High)
                .await
        }
        Some("set_steering_mode") => {
            client
                .set_steering_mode(pi_coding_agent::modes::rpc::QueueMode::All)
                .await
        }
        Some("set_follow_up_mode") => {
            client
                .set_follow_up_mode(pi_coding_agent::modes::rpc::QueueMode::All)
                .await
        }
        Some("set_auto_compaction") => client.set_auto_compaction(true).await,
        Some("set_auto_retry") => client.set_auto_retry(true).await,
        Some("abort_retry") => client.abort_retry().await,
        Some("abort_bash") => client.abort_bash().await,
        Some("set_session_name") => client.set_session_name("demo").await,
        _ => panic!("unknown void method"),
    }
}

async fn send_ui_response(
    client: &RpcClient,
    request: &JsValue,
) -> Result<JsValue, pi_coding_agent::modes::rpc::RpcClientError> {
    let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
    let _subscription = client.on_event(move |event| {
        if event.get("type").and_then(JsValue::as_string) == Some(&"ui_response_received".into()) {
            let _ = sender.send(event.clone());
        }
        Ok(())
    });
    let response: RpcExtensionUiResponse =
        js_json::from_value(request.get("uiResponse").expect("UI response fixture")).unwrap();
    client.respond_to_extension_ui_request(response).await?;
    let event = tokio::time::timeout(Duration::from_secs(2), receiver.recv())
        .await
        .expect("child must observe the UI response")
        .expect("child must emit a UI response receipt");
    Ok(pi_js_compat::js_json!({"ok":true,"value":event}))
}

async fn start_outcome(client: &RpcClient) -> JsValue {
    match client.start().await {
        Ok(()) => pi_js_compat::js_json!({"ok":true}),
        Err(error) => pi_js_compat::js_json!({"ok":false,"error":error.value()}),
    }
}

#[tokio::test]
async fn repin5_rpc_client_detachment_boolean_and_failure_match_frozen() {
    use pi_js_compat::js_json;
    let mut source = oracle::TsOracle::spawn("rpc-client-oracle.mts", SOURCE);
    for (reply, expected) in [
        (
            js_json!({"type":"response","command":"detach_running_tool","success":true,"data":{"detached":true}}),
            js_json!({"ok":true,"value":true}),
        ),
        (
            js_json!({"type":"response","command":"detach_running_tool","success":true,"data":{"detached":false}}),
            js_json!({"ok":true,"value":false}),
        ),
        (
            js_json!({"type":"response","command":"detach_running_tool","success":false,"error":"Fixture refusal"}),
            js_json!({"ok":false,"error":{"name":"Error","message":"Fixture refusal"}}),
        ),
    ] {
        let request = js_json!({"operation":"typed","method":"detach","reply":reply});
        assert_eq!(source.request(&request), expected);
        assert_eq!(native(&request).await, expected);
    }
}

#[test]
fn repin5_frozen_rpc_client_detaches_tool_in_native_mode() {
    use pi_js_compat::js_json;
    let root = tempfile::tempdir().unwrap();
    let path = |name: &str| root.path().join(name).display().to_string();
    for name in ["cwd", "agent", "sessions", "state"] {
        std::fs::create_dir(path(name)).unwrap();
    }
    let request = js_json!({
        "operation":"typed", "method":"detach_active", "reply":{},
        "executable":env!("CARGO_BIN_EXE_pi-mode-harness"), "cwd":path("cwd"),
        "envOverrides":{
            "PI_HARNESS_MODE":"rpc", "PI_HARNESS_CWD":path("cwd"),
            "PI_HARNESS_AGENT_DIR":path("agent"), "PI_HARNESS_SESSION_DIR":path("sessions"),
            "PI_CODING_AGENT_STATE_DIR":path("state"), "PI_HARNESS_RPC_ROOT":path("state"),
            "PI_HARNESS_RESPONSES":"[]", "PI_HARNESS_RPC_FIXTURE": "{\"detachProbe\":true}"
        }
    });
    let mut source = oracle::TsOracle::spawn("rpc-client-oracle.mts", SOURCE);
    assert_eq!(
        source.request(&request),
        js_json!({"ok":true,"value":{"idle":false,"detached":true,"after":false}})
    );
}

#[tokio::test]
async fn rpc_client_stdin_error_uses_node_text_and_rejects_every_pending_request() {
    // Frozen :129-135 observes async stdin errors and rejects the whole pending map.
    let mut source = oracle::TsOracle::spawn("rpc-client-oracle.mts", SOURCE);
    let request = pi_js_compat::js_json!({"operation":"pipe_error","closeInput":true,"reply":{}});
    let error = "Agent process stdin error: write EPIPE. Stderr: ";
    let expected = pi_js_compat::js_json!({"ok":true,"value":[error,error]});
    assert_eq!(source.request(&request), expected, "frozen TypeScript client");
    assert_eq!(native(&request).await, expected, "native Rust client");
}

#[tokio::test]
async fn rpc_client_stop_is_not_blocked_by_stdin_write_backpressure() {
    // Frozen send :616 invokes buffered stdin.write synchronously; stop remains independent.
    let mut source = oracle::TsOracle::spawn("rpc-client-oracle.mts", SOURCE);
    let request = pi_js_compat::js_json!({"operation":"blocked_write","blockInput":true,"reply":{}});
    let expected = source.request(&request);
    assert_eq!(native(&request).await, expected);
}

#[tokio::test]
async fn rpc_client_stop_detaches_listeners_without_closing_the_live_stdout_pipe() {
    // Frozen :177-180 removes callbacks; it does not destroy child stdout before termination.
    let mut source = oracle::TsOracle::spawn("rpc-client-oracle.mts", SOURCE);
    let request = pi_js_compat::js_json!({"operation":"stop_writing","keepWriting":true,"reply":{}});
    let expected = source.request(&request);
    assert_eq!(native(&request).await, expected);
}

#[tokio::test]
async fn rpc_client_option_strings_keep_raw_units_until_the_node_spawn_boundary() {
    let mut source = oracle::TsOracle::spawn("rpc-client-oracle.mts", SOURCE);
    for options in [
        r#"{"executable":"pi-rpc-private-missing-\ud800"}"#,
        r#"{"cliPath":"entry-\ud800\u0000"}"#,
        r#"{"nodeArgs":["arg-\udfff\u0000"]}"#,
        r#"{"cwd":"cwd-\ud800\u0000"}"#,
        r#"{"envOverrides":{"PRIVATE":"env-\udfff\u0000"}}"#,
        r#"{"cliPath":"entry\u0000","cwd":"cwd\u0000"}"#,
        r#"{"cliPath":"entry\u0000","envOverrides":{"PRIVATE":"env\u0000"}}"#,
        r#"{"envOverrides":{"NEW_RPC_PRIVATE":"new\u0000","PATH":"path\u0000"}}"#,
        r#"{"envOverrides":{"z":"z\u0000","2":"two\u0000","1":"one\u0000"}}"#,
    ] {
        let mut request = js_json::parse_lossless(options).unwrap();
        let fields = request.as_object_mut().unwrap();
        fields.insert("operation".into(), JsValue::String("spawn_error".into()));
        fields.insert("reply".into(), pi_js_compat::js_json!({}));
        let expected = source.request(&request);
        assert_eq!(native(&request).await, expected);
    }
}

#[tokio::test]
async fn rpc_client_synchronous_spawn_validation_keeps_original_native_error_and_no_child() {
    // Frozen :98-108 throws before assigning this.process for argument validation failures.
    let mut source = oracle::TsOracle::spawn("rpc-client-oracle.mts", SOURCE);
    for executable in ["", "private\0runtime"] {
        let request = pi_js_compat::js_json!({"operation":"spawn_error","executable":executable,"reply":{}});
        let expected = source.request(&request);
        assert_eq!(native(&request).await, expected);
    }
}

#[tokio::test]
async fn rpc_client_failed_spawn_retains_the_process_until_stop() {
    // Frozen :109,:122-127,:146-150 retains the failed child and the original process error.
    let mut source = oracle::TsOracle::spawn("rpc-client-oracle.mts", SOURCE);
    let request = pi_js_compat::js_json!({"operation":"spawn_error","executable":"pi-rpc-client-no-such-private-executable","reply":{}});
    let expected = source.request(&request);
    assert_eq!(native(&request).await, expected);
}

#[tokio::test]
async fn rpc_client_number_timeouts_use_the_shared_node_normalization() {
    // Frozen :470/:490 pass the numeric delay directly to setTimeout.
    let mut source = oracle::TsOracle::spawn("rpc-client-oracle.mts", SOURCE);
    for delay in [
        JsValue::Number(0.0),
        JsValue::Number(-1.0),
        JsValue::Number(0.5),
        JsValue::Number(2147483648.0),
        JsValue::String("NaN".into()),
        JsValue::String("Infinity".into()),
        JsValue::String("-Infinity".into()),
    ] {
        for idle in [false, true] {
            let request = pi_js_compat::js_json!({"operation":"timeout","delay":delay.clone(),"idleTimeout":idle,"reply":{"type":"response","success":true}});
            let expected = source.request(&request);
            assert_eq!(native(&request).await, expected);
        }
    }
}

#[tokio::test]
async fn rpc_client_collection_unsubscribes_during_the_terminal_notification() {
    // Frozen removes the collector at agent_settled while still notifying the listener snapshot.
    let mut source = oracle::TsOracle::spawn("rpc-client-oracle.mts", SOURCE);
    let request = pi_js_compat::js_json!({"operation":"collector_skip","reply":{"type":"response","success":true,"command":"prompt"}});
    let expected = source.request(&request);
    assert_eq!(native(&request).await, expected);
}

#[tokio::test]
async fn rpc_client_listener_throw_and_snapshot_unsubscribe_match_the_source_loop() {
    // Frozen :549-580 catches callback failures and dispatches a snapshot of listeners.
    let mut source = oracle::TsOracle::spawn("rpc-client-oracle.mts", SOURCE);
    for (fault, removes) in [(true, false), (false, true)] {
        let request = pi_js_compat::js_json!({"operation":"collect","events":[{"type":"skip"}],"listenerFault":fault,"listenerRemovesItself":removes,"reply":{"type":"response","success":true,"command":"prompt"}});
        let expected = source.request(&request);
        assert_eq!(native(&request).await, expected, "fault={fault}, removes={removes}");
    }
}

#[tokio::test]
async fn rpc_client_line_dispatch_ignores_non_object_or_untyped_frames() {
    // Frozen :549-561 ignores non-objects and frames without a string type.
    let mut source = oracle::TsOracle::spawn("rpc-client-oracle.mts", SOURCE);
    let request = pi_js_compat::js_json!({"operation":"collect","events":[null,false,17,"raw",[],{}, {"type":17}, {"type":"visible"}],"reply":{"type":"response","success":true,"command":"prompt"}});
    let expected = source.request(&request);
    assert_eq!(native(&request).await, expected);
}

#[tokio::test]
async fn rpc_client_forwards_new_rpc_event_variants_as_raw_values() {
    let mut source = oracle::TsOracle::spawn("rpc-client-oracle.mts", SOURCE);
    let events = pi_js_compat::js_json!([
        {"type":"agent_updated","agent":{"id":"agent-1","displayName":"helper"}},
        {"type":"working_status","message":"Waiting for Supervisor"}
    ]);
    let request = pi_js_compat::js_json!({
        "operation":"collect",
        "events":events.clone(),
        "reply":{"type":"response","success":true,"command":"prompt"}
    });
    let expected = source.request(&request);
    let collected = expected["value"].as_array().expect("collected events");
    assert_eq!(&collected[..2], events.as_array().expect("fixture events"));
    assert_eq!(native(&request).await, expected);
}

#[tokio::test]
async fn rpc_client_honors_the_runtime_executable_and_argument_order() {
    // Frozen rpc-client.ts:98-106 uses executablePath, then nodeArgs/cliPath/mode/provider/model/args.
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("runtime.py");
    executable_script::write_executable_script(
        &path,
        "#!/usr/bin/python3\nimport json,sys,os\nfor line in sys.stdin:\n c=json.loads(line)\n print(json.dumps({'id':c['id'],'type':'response','command':c['type'],'success':True,'data':{'argv':sys.argv[1:],'env':os.environ['PI_RPC_TOKEN']}}),flush=True)\n",
    );
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
    let client = RpcClient::new(RpcClientOptions {
        executable_path: Some(path.to_str().unwrap().into()),
        cli_path: Some("entry".into()),
        node_args: vec!["runtime-flag".into()],
        provider: Some("provider".into()),
        model: Some("model".into()),
        args: vec!["extra".into()],
        env: [("PI_RPC_TOKEN".into(), "private".into())].into_iter().collect(),
        ..Default::default()
    });
    client.start().await.unwrap();
    let response = client.send(RpcCommandBody::GetState).await.unwrap();
    client.stop().await.unwrap();
    assert_eq!(
        response.get("data"),
        Some(
            &pi_js_compat::js_json!({"argv":["runtime-flag","entry","--mode","rpc","--provider","provider","--model","model","extra"],"env":"private"})
        )
    );
}

#[tokio::test]
async fn rpc_client_declared_entry_and_leaf_strings_keep_every_unit() {
    let mut source = oracle::TsOracle::spawn("rpc-client-oracle.mts", SOURCE);
    for (method, data) in [
        ("entries", r#"{"entries":[],"leafId":"\ud800"}"#),
        (
            "tree",
            r#"{"tree":[],"leafId":"\udfff","branchSummarySkipPrompt":false}"#,
        ),
        (
            "fork_messages",
            r#"{"messages":[{"entryId":"\ud800","text":"\udfff"}]}"#,
        ),
    ] {
        let request = pi_js_compat::js_json!({"operation":"typed","method":method,"reply":{"type":"response","success":true,"data":js_json::parse_lossless(data).unwrap()}});
        let expected = source.request(&request);
        assert_eq!(native(&request).await, expected);
    }
}

#[tokio::test]
async fn rpc_client_accepts_declared_model_shapes_without_requiring_full_models() {
    // Frozen client :262-288 and :46-51 declare reference/info shapes, not full Models.
    let mut source = oracle::TsOracle::spawn("rpc-client-oracle.mts", SOURCE);
    for (method, data) in [
        (
            "model",
            r#"{"extra":"\ud800","id":"i\udfff","provider":"p\ud800","tail":{"raw":17}}"#,
        ),
        (
            "cycle",
            r#"{"model":{"id":"i","unknown":false,"provider":"p"},"thinkingLevel":"high","isScoped":true}"#,
        ),
        (
            "models",
            r#"{"models":[{"contextWindow":4096.5,"extra":"\ud800","reasoning":true,"provider":"p","id":"i"}]}"#,
        ),
    ] {
        let request = pi_js_compat::js_json!({"operation":"typed","method":method,"reply":{"type":"response","command":"unused","success":true,"data":js_json::parse_lossless(data).unwrap()}});
        let expected = source.request(&request);
        let actual = native(&request).await;
        assert_eq!(actual, expected, "{method}");
        assert_eq!(
            js_json::stringify_lossless(&actual["value"]),
            js_json::stringify_lossless(&expected["value"]),
            "declared model fields and raw extras keep source key order: {method}"
        );
    }
}

#[tokio::test]
async fn rpc_client_error_construction_follows_external_success_truthiness() {
    // Frozen :631-639 uses Boolean(success), then new Error(error), not DTO bool/string parsing.
    let mut source = oracle::TsOracle::spawn("rpc-client-oracle.mts", SOURCE);
    for reply in [
        r#"{"type":"response","success":[],"data":{"cancelled":true}}"#,
        r#"{"type":"response","success":false,"error":null}"#,
        r#"{"type":"response","success":0,"error":["a",null,"\ud800"]}"#,
        r#"{"type":"response","success":false,"error":{"toString":0}}"#,
    ] {
        let request = pi_js_compat::js_json!({"operation":"typed","method":"new","reply":js_json::parse_lossless(reply).unwrap()});
        let expected = source.request(&request);
        assert_eq!(native(&request).await, expected, "{reply}");
    }
}

#[tokio::test]
async fn rpc_client_waits_for_agent_settled_after_agent_end() {
    // Frozen rpc-client.ts:472-520 waits for agent_settled, including retry and queued work.
    let mut source = oracle::TsOracle::spawn("rpc-client-oracle.mts", SOURCE);
    for operation in ["collect", "idle"] {
        let request = pi_js_compat::js_json!({"operation":operation,"reply":{"type":"response","command":"prompt","success":true}});
        let expected = source.request(&request);
        assert_eq!(native(&request).await, expected, "{operation}");
    }
}

#[tokio::test]
async fn rpc_client_void_command_helpers_throw_server_errors() {
    let mut source = oracle::TsOracle::spawn("rpc-client-oracle.mts", SOURCE);
    for method in [
        "prompt",
        "steer",
        "follow_up",
        "abort",
        "interrupt",
        "set_thinking_level",
        "set_steering_mode",
        "set_follow_up_mode",
        "set_auto_compaction",
        "set_auto_retry",
        "abort_retry",
        "abort_bash",
        "set_session_name",
    ] {
        let request = pi_js_compat::js_json!({"operation":"void_command","method":method,"reply":{"type":"response","success":false,"error":format!("rejected {method}")}});
        let expected = source.request(&request);
        assert_eq!(native(&request).await, expected, "{method}");
    }
}

#[tokio::test]
async fn rpc_client_sends_extension_ui_responses_without_an_rpc_acknowledgement() {
    let mut source = oracle::TsOracle::spawn("rpc-client-oracle.mts", SOURCE);
    for response in [
        r#"{"type":"extension_ui_response","id":"value-\ud800","value":"answer-\udfff"}"#,
        r#"{"type":"extension_ui_response","id":"confirm","confirmed":true}"#,
        r#"{"type":"extension_ui_response","id":"cancel","cancelled":true}"#,
    ] {
        let request = pi_js_compat::js_json!({"operation":"ui_response","reply":{},"uiResponse":js_json::parse_lossless(response).unwrap()});
        let expected = source.request(&request);
        assert_eq!(native(&request).await, expected, "{response}");
    }
}

#[tokio::test]
async fn rpc_client_send_returns_the_unchecked_external_envelope() {
    // Frozen :523-535 resolves the parsed object directly, with no DTO conversion.
    let mut source = oracle::TsOracle::spawn("rpc-client-oracle.mts", SOURCE);
    for reply in [
        r#"{"type":"response","command":"get_state","success":true,"data":null,"extra":{"text":"\ud800","2":2,"1":1}}"#,
        r#"{"type":"response","command":false,"success":"yes","error":{"raw":"\udfff"}}"#,
        r#"{"type":"response","success":0,"data":[false,17,null]}"#,
    ] {
        let request = pi_js_compat::js_json!({"operation":"send","reply":js_json::parse_lossless(reply).unwrap()});
        let expected = source.request(&request);
        assert_eq!(native(&request).await, expected, "{reply}");
    }
}
