use pi_js_compat::{
    js_json as json,
    js_json::{JsString, JsValue as Value},
};
use pi_orchestrator::rpc_process::RpcProcessInstance;
#[path = "support/executable_script.rs"]
mod executable_script;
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
    assert!(error.contains("code=7"), "{error:?}");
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
