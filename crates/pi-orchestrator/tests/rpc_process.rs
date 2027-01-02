use pi_js_compat::{
    js_json as json,
    js_json::{JsString, JsValue as Value},
};
use pi_orchestrator::rpc_process::RpcProcessInstance;
#[path = "../../pi-coding-agent/tests/support/executable_script.rs"]
mod executable_script;

/// Ends a test that hangs. The first Node start took more than 3 s on a loaded CI runner.
const HANG_LIMIT: std::time::Duration = std::time::Duration::from_secs(30);
#[tokio::test]
async fn child_response_correlation_events_exit_and_disposal() {
    let dir = tempfile::tempdir().unwrap();
    let mut command = tokio::process::Command::new("node");
    command.arg(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/orchestrator-rpc-fake.mjs"));
    let rpc = RpcProcessInstance::spawn_command(
        &mut command,
        &JsString::from((dir.path()).to_str().expect("utf-8 test path")),
    )
    .unwrap();
    let events = std::sync::Arc::new(std::sync::Mutex::new(vec![]));
    let collected = events.clone();
    rpc.on_event(std::sync::Arc::new(move |v| collected.lock().unwrap().push(v)));
    let (first, second) = tokio::join!(
        rpc.send(json!({"type":"get_state","id":"a"})),
        rpc.send(json!({"type":"get_state","id":"b"}))
    );
    assert_eq!(first.unwrap()["id"], json!("a"));
    assert_eq!(second.unwrap()["id"], json!("b"));
    assert_eq!(events.lock().unwrap().len(), 2);
    let error = rpc.send(json!({"type":"exit","id":"e"})).await.unwrap_err();
    assert_eq!(error, "RPC process exited (code=7 signal=null). Stderr: ");
    assert!(
        rpc.send(json!({"type":"get_state"}))
            .await
            .unwrap_err()
            .contains("not running")
    );
    rpc.dispose().await.unwrap();
}

#[tokio::test]
async fn duplicate_pending_id_orphans_original_even_after_disposal() {
    let dir = tempfile::tempdir().unwrap();
    let mut command = tokio::process::Command::new("node");
    command.arg(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/orchestrator-rpc-fake.mjs"));
    let rpc = RpcProcessInstance::spawn_command(
        &mut command,
        &JsString::from((dir.path()).to_str().expect("utf-8 test path")),
    )
    .unwrap();
    let first = rpc.clone();
    let mut pending = tokio::spawn(async move { first.send(json!({"type":"hang","id":"duplicate"})).await });
    tokio::task::yield_now().await;
    assert_eq!(
        rpc.send(json!({"type":"get_state","id":"duplicate"})).await.unwrap()["command"],
        json!("get_state")
    );
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(30), &mut pending)
            .await
            .is_err(),
        "overwritten original resolver must remain pending"
    );
    rpc.dispose().await.unwrap();
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(30), &mut pending)
            .await
            .is_err()
    );
    pending.abort();
    let _ = pending.await;
}

#[tokio::test]
async fn child_signal_error_uses_node_signal_name() {
    let dir = tempfile::tempdir().unwrap();
    let mut command = tokio::process::Command::new("node");
    command.arg(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/orchestrator-rpc-fake.mjs"));
    let rpc = RpcProcessInstance::spawn_command(
        &mut command,
        &JsString::from((dir.path()).to_str().expect("utf-8 test path")),
    )
    .unwrap();
    assert_eq!(
        rpc.send(json!({"type":"sigkill","id":"kill"})).await.unwrap_err(),
        "RPC process exited (code=null signal=SIGKILL). Stderr: "
    );
    rpc.dispose().await.unwrap();
}

#[tokio::test]
async fn native_sibling_pi_receives_rpc_mode_and_working_directory() {
    if let Some(cwd) = std::env::var_os("ORCHESTRATOR_SIBLING_PROBE") {
        let rpc = RpcProcessInstance::spawn(&JsString::from(
            (std::path::Path::new(&cwd)).to_str().expect("utf-8 test path"),
        ))
        .unwrap();
        let response = rpc.send(json!({"type":"get_state","id":"probe"})).await.unwrap();
        println!(
            "SIBLING_PROBE={}",
            pi_js_compat::js_json::stringify_lossless(&response["data"])
        );
        rpc.dispose().await.unwrap();
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let runner = dir.path().join("embedding");
    std::fs::copy(std::env::current_exe().unwrap(), &runner).unwrap();
    let pi = dir.path().join("pi");
    executable_script::write_executable_script(
        &pi,
        "#!/usr/bin/python3\nimport sys,json,os\nfor line in sys.stdin:\n request=json.loads(line)\n print(json.dumps({'type':'response','success':True,'id':request['id'],'command':request['type'],'data':{'argv':sys.argv[1:],'cwd':os.getcwd()}}),flush=True)\n",
    );
    let cwd = dir.path().join("working");
    std::fs::create_dir(&cwd).unwrap();
    let output = tokio::process::Command::new(runner)
        .args([
            "--exact",
            "native_sibling_pi_receives_rpc_mode_and_working_directory",
            "--nocapture",
        ])
        .env("ORCHESTRATOR_SIBLING_PROBE", &cwd)
        .output()
        .await
        .unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let text = String::from_utf8(output.stdout).unwrap();
    let result = text
        .lines()
        .find_map(|line| line.strip_prefix("SIBLING_PROBE="))
        .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(result).unwrap(),
        json!({"argv":["--mode","rpc"],"cwd":cwd})
    );
}

#[tokio::test]
async fn child_ignores_invalid_frames_before_a_correlated_response() {
    let dir = tempfile::tempdir().unwrap();
    let mut command = tokio::process::Command::new("node");
    command.arg(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/orchestrator-rpc-fake.mjs"));
    let rpc = RpcProcessInstance::spawn_command(&mut command, &JsString::from(dir.path().to_str().unwrap())).unwrap();
    let received = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let events = received.clone();
    rpc.on_event(std::sync::Arc::new(move |value| events.lock().unwrap().push(value)));
    for id in ["first", "second"] {
        let response = tokio::time::timeout(HANG_LIMIT, rpc.send(json!({"type":"malformed","id":id})))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            response,
            json!({"type":"response","id":id,"command":"malformed","success":true})
        );
    }
    assert!(received.lock().unwrap().is_empty());
    rpc.dispose().await.unwrap();
}

#[tokio::test]
async fn child_spawn_and_closed_stdin_report_exact_errors() {
    use std::sync::Arc;
    let dir = tempfile::tempdir().unwrap();
    let cwd = JsString::from(dir.path().to_str().unwrap());
    let missing = dir.path().join("missing");
    let mut command = tokio::process::Command::new(&missing);
    let Err(error) = RpcProcessInstance::spawn_command(&mut command, &cwd) else {
        panic!("missing executable spawned")
    };
    assert_eq!(
        error,
        format!("RPC process error: spawn {} ENOENT. Stderr: ", missing.display())
    );
    let mut command = tokio::process::Command::new("node");
    command.args([
        "-e",
        "require('node:fs').closeSync(0);console.log(JSON.stringify({type:'ready'}));setInterval(()=>{},1000)",
    ]);
    let rpc = RpcProcessInstance::spawn_command(&mut command, &cwd).unwrap();
    let mut fatal = rpc.subscribe_fatal_errors();
    let ready = Arc::new(tokio::sync::Notify::new());
    let notify = ready.clone();
    rpc.on_event(Arc::new(move |event| {
        if event["type"] == json!("ready") {
            notify.notify_one();
        }
    }));
    tokio::time::timeout(HANG_LIMIT, ready.notified()).await.unwrap();
    assert_eq!(
        rpc.send(json!({"type":"get_state","id":"probe"})).await.unwrap_err(),
        "write EPIPE"
    );
    assert_eq!(fatal.borrow_and_update().as_ref(), Some(&JsString::from("write EPIPE")));
    rpc.dispose().await.unwrap();
    assert_eq!(
        rpc.send(json!({"type":"get_state"})).await.unwrap_err(),
        "RPC process is not running. Stderr: "
    );
}

#[tokio::test]
async fn child_disposal_rejects_a_pending_request_after_child_receipt() {
    use std::sync::Arc;
    let dir = tempfile::tempdir().unwrap();
    let mut command = tokio::process::Command::new("node");
    command.arg(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/orchestrator-rpc-fake.mjs"));
    let rpc = RpcProcessInstance::spawn_command(&mut command, &JsString::from(dir.path().to_str().unwrap())).unwrap();
    let ready = Arc::new(tokio::sync::Notify::new());
    let notify = ready.clone();
    rpc.on_event(Arc::new(move |event| {
        if event == json!({"type":"received","id":"pending"}) {
            notify.notify_one();
        }
    }));
    let clone = rpc.clone();
    let pending = tokio::spawn(async move { clone.send(json!({"type":"hold","id":"pending"})).await });
    tokio::time::timeout(HANG_LIMIT, ready.notified()).await.unwrap();
    rpc.dispose().await.unwrap();
    assert_eq!(pending.await.unwrap().unwrap_err(), "RPC process disposed");
    assert_eq!(
        rpc.send(json!({"type":"get_state"})).await.unwrap_err(),
        "RPC process is not running. Stderr: "
    );
    rpc.dispose().await.unwrap();
}
