use pi_js_compat::js_json as json;
use pi_orchestrator::rpc_process::RpcProcessInstance;
use std::{path::PathBuf, sync::Arc, time::Duration};

#[tokio::test]
async fn disposal_waits_for_exit_but_not_for_inherited_pipe_eof() {
    let dir = tempfile::tempdir().unwrap();
    let worker = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/orchestrator-eof-worker.py");
    let mut command = tokio::process::Command::new("python3");
    command.arg(worker).arg("--dispose");
    let rpc = RpcProcessInstance::spawn_command(&mut command, &dir.path().to_str().unwrap().into()).unwrap();
    let (events, mut event) = tokio::sync::mpsc::unbounded_channel();
    rpc.on_event(Arc::new(move |v| events.send(v).unwrap()));
    let (exits, mut exit) = tokio::sync::mpsc::unbounded_channel();
    rpc.on_exit(Arc::new(move |e| exits.send(e.unwrap()).unwrap()));
    tokio::time::timeout(Duration::from_secs(5), async {
        assert_eq!(event.recv().await.unwrap(), json!({"type":"ready"}));
        rpc.dispose().await.unwrap();
        assert!(exit.try_recv().is_err());
        std::fs::write(dir.path().join("release-pipes"), "").unwrap();
        assert_eq!(
            exit.recv().await.unwrap(),
            "RPC process exited (code=null signal=SIGTERM). Stderr: "
        );
    })
    .await
    .unwrap();
}
