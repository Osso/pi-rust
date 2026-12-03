use pi_ai::request::BoxFuture;
use pi_js_compat::{
    js_json as json,
    js_json::{JsString, JsValue as Value},
};
use pi_orchestrator::{
    ipc::server::{IpcRequestHandler, OnMessage, RpcStream, start_ipc_server},
    rpc_process::RpcProcessInstance,
};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

#[path = "support/frozen_source.rs"]
mod frozen_source;
fn dir(name: &str) -> PathBuf {
    tempfile::Builder::new().prefix(name).tempdir().unwrap().keep()
}
fn ts(script: &std::path::Path) -> tokio::process::Command {
    let mut c = tokio::process::Command::new("node");
    c.arg("--import")
        .arg(frozen_source::worktree().join("node_modules/tsx/dist/loader.mjs"))
        .arg(script)
        .env("TSX_TSCONFIG_PATH", frozen_source::worktree().join("tsconfig.json"))
        .kill_on_drop(true);
    c
}
struct Handler(Arc<AtomicUsize>);
struct Stream(OnMessage, Arc<AtomicUsize>);
impl IpcRequestHandler for Handler {
    fn handle(&self, r: Value) -> BoxFuture<'_, Result<Value, JsString>> {
        Box::pin(async move {
            Ok(if r["type"] == json!("rpc_stream") {
                json!({"type":"rpc_ready","ok":true,"instance":{"id":"i"}})
            } else {
                json!({"type":"list_result","ok":true,"instances":[]})
            })
        })
    }
    fn open_rpc_stream(&self, _: &JsString, on: OnMessage) -> Option<Arc<dyn RpcStream>> {
        Some(Arc::new(Stream(on, self.0.clone())))
    }
}
impl RpcStream for Stream {
    fn handle_request(&self, _: Value) -> BoxFuture<'_, Result<(), JsString>> {
        Box::pin(async move {
            (self.0)(json!({"type":"started"}));
            tokio::time::sleep(Duration::from_millis(150)).await;
            self.1.fetch_add(1, Ordering::SeqCst);
            Ok(())
        })
    }
    fn close(&self) {}
}
#[tokio::test]
async fn bom_prefixed_ipc_matches_frozen() {
    let d = dir("bom");
    let path = d.join("orchestrator.sock");
    let script = d.join("peer.mjs");
    let source = frozen_source::worktree().display().to_string();
    std::fs::write(&script,format!("import {{startIpcServer}} from '{source}/packages/orchestrator/src/ipc/server.ts';const h=async()=>({{type:'list_result',ok:true,instances:[]}});h.openRpcStream=()=>undefined;const s=await startIpcServer(h);console.log('ready');")).unwrap();
    let mut child = ts(&script)
        .env("PI_ORCHESTRATOR_DIR", &d)
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut ready = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut ready)
        .await
        .unwrap();
    async fn send(path: &std::path::Path) -> String {
        let mut s = tokio::net::UnixStream::connect(path).await.unwrap();
        s.write_all("\u{feff}{\"type\":\"list\"}\n".as_bytes()).await.unwrap();
        let mut text = String::new();
        s.read_to_string(&mut text).await.unwrap();
        text
    }
    let expected = send(&path).await;
    child.kill().await.unwrap();
    child.wait().await.unwrap();
    let server = start_ipc_server(
        &JsString::from(path.to_str().expect("utf-8 test path")),
        Arc::new(Handler(Arc::new(AtomicUsize::new(0)))),
    )
    .await
    .unwrap();
    let actual = send(&path).await;
    server.close().await;
    println!("BOM TS={expected:?} Rust={actual:?}");
    assert_eq!(actual, expected);
}
#[tokio::test]
async fn queued_command_survives_disconnect_like_frozen() {
    let d = dir("close");
    let path = d.join("orchestrator.sock");
    let done = d.join("done");
    let script = d.join("peer.mjs");
    let source = frozen_source::worktree().display().to_string();
    std::fs::write(&script,format!("import {{writeFileSync}} from 'node:fs';import {{startIpcServer}} from '{source}/packages/orchestrator/src/ipc/server.ts';const h=async()=>({{type:'rpc_ready',ok:true,instance:{{id:'i'}}}});h.openRpcStream=(_id,response,event)=>({{async handleRequest(){{event({{type:'started'}});await new Promise(r=>setTimeout(r,150));writeFileSync({:?},'done');}},close(){{}}}});await startIpcServer(h);console.log('ready');",done.to_str().expect("utf-8 test path"))).unwrap();
    let mut child = ts(&script)
        .env("PI_ORCHESTRATOR_DIR", &d)
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut ready = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut ready)
        .await
        .unwrap();
    async fn send_and_close(path: &std::path::Path) {
        let mut s = tokio::net::UnixStream::connect(path).await.unwrap();
        s.write_all(b"{\"type\":\"rpc_stream\",\"instanceId\":\"i\"}\n")
            .await
            .unwrap();
        let mut reader = BufReader::new(s);
        let mut line = String::new();
        reader.read_line(&mut line).await.unwrap();
        reader
            .get_mut()
            .write_all(b"{\"type\":\"abort\",\"id\":\"one\"}\n")
            .await
            .unwrap();
        line.clear();
        reader.read_line(&mut line).await.unwrap();
        assert!(line.contains("started"));
        drop(reader);
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    send_and_close(&path).await;
    let expected = usize::from(done.exists());
    child.kill().await.unwrap();
    child.wait().await.unwrap();
    let count = Arc::new(AtomicUsize::new(0));
    let server = start_ipc_server(
        &JsString::from(path.to_str().expect("utf-8 test path")),
        Arc::new(Handler(count.clone())),
    )
    .await
    .unwrap();
    send_and_close(&path).await;
    server.close().await;
    let actual = count.load(Ordering::SeqCst);
    println!("disconnect completed work TS={expected} Rust={actual}");
    assert_eq!(actual, expected);
}
#[tokio::test]
async fn all_queued_commands_finish_in_order_after_disconnect_like_frozen() {
    use std::sync::Mutex;
    struct OrderedHandler(Arc<Mutex<Vec<Value>>>);
    struct OrderedStream(OnMessage, Arc<Mutex<Vec<Value>>>);
    impl IpcRequestHandler for OrderedHandler {
        fn handle(&self, _: Value) -> BoxFuture<'_, Result<Value, JsString>> {
            Box::pin(async { Ok(json!({"type":"rpc_ready","ok":true,"instance":{"id":"i"}})) })
        }
        fn open_rpc_stream(&self, _: &JsString, message: OnMessage) -> Option<Arc<dyn RpcStream>> {
            Some(Arc::new(OrderedStream(message, self.0.clone())))
        }
    }
    impl RpcStream for OrderedStream {
        fn handle_request(&self, request: Value) -> BoxFuture<'_, Result<(), JsString>> {
            Box::pin(async move {
                (self.0)(json!({"type":"started"}));
                tokio::time::sleep(Duration::from_millis(50)).await;
                self.1.lock().unwrap().push(request["id"].clone());
                Ok(())
            })
        }
        fn close(&self) {}
    }
    async fn send_and_disconnect(path: &std::path::Path) {
        let socket = tokio::net::UnixStream::connect(path).await.unwrap();
        let mut reader = BufReader::new(socket);
        reader
            .get_mut()
            .write_all(b"{\"type\":\"rpc_stream\",\"instanceId\":\"i\"}\n")
            .await
            .unwrap();
        let mut line = String::new();
        reader.read_line(&mut line).await.unwrap();
        reader
            .get_mut()
            .write_all(
                concat!(
                    "{\"type\":\"prompt\",\"id\":\"one\",\"message\":\"one\"}\n",
                    "{\"type\":\"prompt\",\"id\":\"two\",\"message\":\"two\"}\n",
                    "{\"type\":\"prompt\",\"id\":\"three\",\"message\":\"three\"}\n",
                )
                .as_bytes(),
            )
            .await
            .unwrap();
        line.clear();
        reader.read_line(&mut line).await.unwrap();
        assert!(line.contains("started"));
    }
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("orchestrator.sock");
    let done = directory.path().join("done.json");
    let script = directory.path().join("queued.mjs");
    let source = r#"
import { writeFileSync } from 'node:fs';
import { startIpcServer } from 'SOURCE/packages/orchestrator/src/ipc/server.ts';
const completed = [];
const handler = async () => ({ type: 'rpc_ready', ok: true, instance: { id: 'i' } });
handler.openRpcStream = (_id, _response, event) => ({
    async handleRequest(request) {
        event({ type: 'started' });
        await new Promise(resolve => setTimeout(resolve, 50));
        completed.push(request.id);
        writeFileSync(DONE, JSON.stringify(completed));
    },
    close() {},
});
await startIpcServer(handler);
console.log('ready');
"#
    .replace("SOURCE", frozen_source::worktree().to_str().expect("utf-8 source path"))
    .replace("DONE", &serde_json::to_string(&done).unwrap());
    std::fs::write(&script, source).unwrap();
    let mut child = ts(&script)
        .env("PI_ORCHESTRATOR_DIR", directory.path())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut ready = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut ready)
        .await
        .unwrap();
    assert_eq!(ready, "ready\n");
    send_and_disconnect(&path).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let expected = pi_js_compat::js_json::parse_lossless(std::fs::read_to_string(&done).unwrap()).unwrap();
    assert_eq!(expected, json!(["one", "two", "three"]));
    child.kill().await.unwrap();
    child.wait().await.unwrap();
    let completed = Arc::new(Mutex::new(Vec::new()));
    let server = start_ipc_server(
        &path.to_str().unwrap().into(),
        Arc::new(OrderedHandler(completed.clone())),
    )
    .await
    .unwrap();
    send_and_disconnect(&path).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(Value::Array(completed.lock().unwrap().clone()), expected);
    server.close().await;
}

#[tokio::test]
async fn inherited_pipes_deliver_final_reply_before_close() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../oracle");
    let worker = root.join("orchestrator-eof-worker.py");
    let directory = tempfile::tempdir().unwrap();
    let oracle = ts(&root.join("orchestrator-eof-process.mjs"))
        .arg(frozen_source::worktree())
        .arg(&worker)
        .current_dir(directory.path())
        .output();
    let output = tokio::time::timeout(Duration::from_secs(15), oracle)
        .await
        .unwrap()
        .unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let reference: Value = serde_json::from_slice(&output.stdout).unwrap();
    let closed = "RPC process exited (code=7 signal=null). Stderr: late diagnostic ��中";
    assert_eq!(
        reference,
        json!({"event":{"type":"draining"},"stopped":"RPC process is not running. Stderr: late diagnostic ",
        "response":{"type":"response","id":"a","command":"get_state","success":true,"data":"中\u{2028}文"},
        "exitsBeforeClose":0,"missing":closed,"exits":[closed]})
    );
    tokio::time::timeout(Duration::from_secs(15), assert_native_drain(&worker, reference))
        .await
        .unwrap();
}

#[tokio::test]
async fn disposal_waits_for_exit_but_not_for_inherited_pipe_eof() {
    let dir = tempfile::tempdir().unwrap();
    let worker = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../oracle/orchestrator-eof-worker.py");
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

async fn assert_native_drain(worker: &std::path::Path, reference: Value) {
    let dir = tempfile::tempdir().unwrap();
    let mut command = tokio::process::Command::new("python3");
    command.arg(worker);
    let rpc = RpcProcessInstance::spawn_command(&mut command, &dir.path().to_str().unwrap().into()).unwrap();
    let (events, mut event) = tokio::sync::mpsc::unbounded_channel();
    rpc.on_event(Arc::new(move |v| events.send(v).unwrap()));
    let (exits, mut exit) = tokio::sync::mpsc::unbounded_channel();
    rpc.on_exit(Arc::new(move |e| exits.send(e.unwrap()).unwrap()));
    let send = |command| {
        let rpc = rpc.clone();
        tokio::spawn(async move { rpc.send(command).await })
    };
    let answer = send(json!({"type":"get_state","id":"a"}));
    let missing = send(json!({"type":"get_messages","id":"b"}));
    assert_eq!(event.recv().await.unwrap(), reference["event"]);
    assert_eq!(
        rpc.send(json!({"type":"get_state","id":"c"})).await.unwrap_err(),
        *reference["stopped"].as_string().unwrap()
    );
    std::fs::write(dir.path().join("release-stdout"), "").unwrap();
    assert_eq!(answer.await.unwrap().unwrap(), reference["response"]);
    assert!(exit.try_recv().is_err());
    assert!(!missing.is_finished());
    std::fs::write(dir.path().join("release-stderr"), "").unwrap();
    assert_eq!(
        missing.await.unwrap().unwrap_err(),
        *reference["missing"].as_string().unwrap()
    );
    assert_eq!(exit.recv().await.unwrap(), *reference["exits"][0].as_string().unwrap());
    assert!(exit.try_recv().is_err());
}
