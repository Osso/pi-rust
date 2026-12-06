use pi_js_compat::node_fs::exists_sync;
use pi_js_compat::{
    js_json as json,
    js_json::{JsString, encode_node_utf8},
};
use pi_orchestrator::{
    handler::handle_ipc_request,
    radius::{RadiusOptions, RadiusPresence},
    rpc_process::RpcProcessInstance,
    storage::Storage,
    supervisor::*,
};
use std::sync::Arc;
fn disabled_radius(storage: Storage) -> Arc<RadiusPresence> {
    RadiusPresence::new(
        storage,
        pi_ai::http::default_fetch(),
        RadiusOptions {
            env: Arc::new(Default::default),
            credential: Arc::new(|| None),
            now: Arc::new(|| "time".into()),
            random: Arc::new(|| 0.5),
            hostname: "test".into(),
            platform: "linux".into(),
            arch: "x64".into(),
            pid: 1,
        },
    )
}

fn create(storage: Storage) -> Arc<OrchestratorSupervisor> {
    let radius = disabled_radius(storage.clone());
    OrchestratorSupervisor::new(
        storage,
        &radius,
        SupervisorOptions {
            now: Arc::new(|| "2026-10-21T00:00:00.000Z".into()),
            id: Arc::new(|| Ok("instance".into())),
            spawn: Arc::new(|cwd| {
                let mut command = tokio::process::Command::new("node");
                command.arg(
                    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/orchestrator-rpc-fake.mjs"),
                );
                RpcProcessInstance::spawn_command(&mut command, cwd)
            }),
        },
    )
}
#[tokio::test]
async fn restart_recovery_and_handler_unknown_instance_contract() {
    let dir = tempfile::tempdir().unwrap();
    let storage = Storage(JsString::from(dir.path().to_str().expect("utf-8 test path")));
    storage
        .save_instances(&[
            json!({"id":"a","status":"online","cwd":"/tmp/a","createdAt":"created-a"}),
            json!({"id":"b","status":"starting","cwd":"/tmp/b","createdAt":"created-b"}),
            json!({"id":"c","status":"error","cwd":"/tmp/c","createdAt":"created-c"}),
        ])
        .unwrap();
    let supervisor = create(storage);
    supervisor.recover_after_restart().await.unwrap();
    let records = supervisor.list_instances().unwrap();
    assert_eq!(records[0]["status"], json!("stopped"));
    assert_eq!(records[1]["status"], json!("stopped"));
    assert_eq!(records[2]["status"], json!("error"));
    assert_eq!(records[0]["lastSeenAt"], json!("2026-10-21T00:00:00.000Z"));
    for kind in ["status", "stop", "rpc", "rpc_stream"] {
        assert_eq!(
            handle_ipc_request(
                &supervisor,
                json!({"type":kind,"instanceId":"missing","command":{"type":"get_state"}})
            )
            .await
            .unwrap(),
            json!({"type":"error","ok":false,"error":"Unknown instance: missing"})
        );
    }
}
#[tokio::test]
async fn spawn_rpc_and_stop_preserve_record_lifecycle() {
    let dir = tempfile::tempdir().unwrap();
    let supervisor = create(Storage(JsString::from(
        (dir.path().join("state")).to_str().expect("utf-8 test path"),
    )));
    let instance = supervisor
        .spawn_instance(dir.path().to_str().unwrap().into(), Some("work".into()))
        .await
        .unwrap();
    assert_eq!(instance["status"], json!("online"));
    assert_eq!(instance["sessionId"], json!("session"));
    assert_eq!(instance["label"], json!("work"));
    let response = handle_ipc_request(
        &supervisor,
        json!({"type":"rpc","instanceId":"instance","command":{"type":"get_state","id":"rpc"}}),
    )
    .await
    .unwrap();
    assert_eq!(response["response"]["id"], json!("rpc"));
    assert_eq!(
        handle_ipc_request(&supervisor, json!({"type":"list"})).await.unwrap()["instances"][0]["sessionId"],
        json!("session")
    );
    assert_eq!(
        supervisor
            .stop_instance(&JsString::from("instance"))
            .await
            .unwrap()
            .unwrap()["status"],
        json!("stopped")
    );
    assert!(supervisor.list_instances().unwrap().is_empty());
    assert!(
        supervisor
            .stop_instance(&JsString::from("instance"))
            .await
            .unwrap()
            .is_none()
    );
    supervisor.shutdown().await.unwrap();
}

#[tokio::test]
async fn handler_stream_delivers_events_dialogs_and_command_response() {
    use pi_orchestrator::{handler::OrchestratorHandler, ipc::server::IpcRequestHandler};

    let dir = tempfile::tempdir().unwrap();
    let storage = Storage(dir.path().join("state").to_str().unwrap().into());
    let supervisor = OrchestratorSupervisor::new(
        storage.clone(),
        &disabled_radius(storage),
        SupervisorOptions {
            now: Arc::new(|| "2026-10-21T00:00:00.000Z".into()),
            id: Arc::new(|| Ok("instance".into())),
            spawn: Arc::new(|cwd| {
                // A private RPC peer. It emits a distinct event when it receives a UI answer.
                let mut command = tokio::process::Command::new("python3");
                command.args(["-u", "-c", include_str!("fixtures/handler_peer.py")]);
                RpcProcessInstance::spawn_command(&mut command, cwd)
            }),
        },
    );
    let cwd = dir.path().to_str().unwrap();
    let spawn = handle_ipc_request(&supervisor, json!({"type":"spawn","cwd":cwd,"label":"work"}))
        .await
        .unwrap();
    let summary = json!({"id":"instance","status":"online","cwd":cwd,"label":"work","sessionId":"session","sessionFile":"/tmp/fake.jsonl"});
    assert_eq!(spawn, json!({"type":"spawn_result","ok":true,"instance":summary}));
    assert_eq!(
        handle_ipc_request(&supervisor, json!({"type":"rpc_stream","instanceId":"instance"}))
            .await
            .unwrap(),
        json!({"type":"rpc_ready","ok":true,"instance":summary})
    );
    assert_eq!(
        handle_ipc_request(&supervisor, json!({"type":"status","instanceId":"instance"}))
            .await
            .unwrap(),
        json!({"type":"status_result","ok":true,"instance":summary})
    );
    assert_eq!(
        handle_ipc_request(&supervisor, json!({"type":"list"})).await.unwrap(),
        json!({"type":"list_result","ok":true,"instances":[summary]})
    );

    let record = supervisor.get_instance(&"instance".into()).unwrap().unwrap();
    assert_eq!(record["createdAt"], json!("2026-10-21T00:00:00.000Z"));
    assert_eq!(record["lastSeenAt"], record["createdAt"]);
    let session = json!({"sessionId":"session","sessionFile":"/tmp/fake.jsonl"});
    let response = handle_ipc_request(
        &supervisor,
        json!({"type":"rpc","instanceId":"instance","command":{"type":"get_state","id":"rpc"}}),
    )
    .await
    .unwrap();
    assert_eq!(
        response,
        json!({"type":"rpc_result","ok":true,"response":{"type":"response","id":"rpc","command":"get_state","success":true,"data":session}})
    );

    let messages = Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = messages.clone();
    let stream = OrchestratorHandler(supervisor.clone())
        .open_rpc_stream(&"instance".into(), Arc::new(move |v| sink.lock().unwrap().push(v)))
        .unwrap();
    stream
        .handle_request(json!({"type":"abort","id":"stream"}))
        .await
        .unwrap();
    let response = json!({"type":"response","id":"stream","command":"abort","success":true,"data":{"sessionId":"session","sessionFile":"/tmp/fake.jsonl"}});
    assert_eq!(
        *messages.lock().unwrap(),
        vec![
            json!({"type":"turn_end","id":"stream"}),
            json!({"type":"extension_ui_request","id":"ui","method":"confirm","title":"Test"}),
            response,
        ]
    );
    stream
        .handle_request(json!({"type":"extension_ui_response","id":"ui","confirmed":true}))
        .await
        .unwrap();
    // A subsequent command response is a barrier for all earlier child output.
    stream
        .handle_request(json!({"type":"get_state","id":"barrier"}))
        .await
        .unwrap();
    assert_eq!(
        messages.lock().unwrap()[3..],
        [
            json!({"type":"ui_answer_received","id":"ui","confirmed":true}),
            json!({"type":"response","id":"barrier","command":"get_state","success":true,"data":session}),
        ]
    );
    stream.close();
    assert_eq!(
        handle_ipc_request(&supervisor, json!({"type":"stop","instanceId":"instance"}))
            .await
            .unwrap(),
        json!({"type":"stop_result","ok":true,"instanceId":"instance"})
    );
    assert!(supervisor.list_instances().unwrap().is_empty());
    supervisor.shutdown().await.unwrap();
}

#[tokio::test]
async fn supervisor_stream_does_not_send_responses_to_session_event_subscribers() {
    let dir = tempfile::tempdir().unwrap();
    let supervisor = create(Storage(JsString::from(
        (dir.path().join("state")).to_str().expect("utf-8 test path"),
    )));
    supervisor
        .spawn_instance(dir.path().to_str().unwrap().into(), None)
        .await
        .unwrap();
    let events = Arc::new(std::sync::Mutex::new(vec![]));
    let sink = events.clone();
    let stream = supervisor
        .open_rpc_stream(
            &JsString::from("instance"),
            Arc::new(move |v| sink.lock().unwrap().push(v)),
            Arc::new(|_| {}),
        )
        .unwrap();
    stream.handle_rpc(json!({"type":"abort","id":"a"})).await.unwrap();
    assert_eq!(events.lock().unwrap().len(), 1);
    stream.close();
    supervisor.shutdown().await.unwrap();
}

#[tokio::test]
async fn supervisor_routes_dialogs_to_latest_stream_and_restores_remaining_handler() {
    let dir = tempfile::tempdir().unwrap();
    let supervisor = create(Storage(JsString::from(
        (dir.path().join("state")).to_str().expect("utf-8 test path"),
    )));
    supervisor
        .spawn_instance(dir.path().to_str().unwrap().into(), None)
        .await
        .unwrap();

    let first_dialogs = Arc::new(std::sync::Mutex::new(Vec::new()));
    let first_sink = Arc::clone(&first_dialogs);
    let first = supervisor
        .open_rpc_stream(
            &JsString::from("instance"),
            Arc::new(|_| {}),
            Arc::new(move |request| first_sink.lock().unwrap().push(request)),
        )
        .unwrap();
    let second_dialogs = Arc::new(std::sync::Mutex::new(Vec::new()));
    let second_sink = Arc::clone(&second_dialogs);
    let second = supervisor
        .open_rpc_stream(
            &JsString::from("instance"),
            Arc::new(|_| {}),
            Arc::new(move |request| second_sink.lock().unwrap().push(request)),
        )
        .unwrap();

    first.handle_rpc(json!({"type":"abort","id":"latest"})).await.unwrap();
    let dialog = json!({"type":"extension_ui_request","id":"ui","method":"confirm","title":"Test"});
    assert!(first_dialogs.lock().unwrap().is_empty());
    assert_eq!(*second_dialogs.lock().unwrap(), vec![dialog.clone()]);

    second.close();
    first.handle_rpc(json!({"type":"abort","id":"restored"})).await.unwrap();
    assert_eq!(*first_dialogs.lock().unwrap(), vec![dialog.clone()]);

    first.close();
    second.handle_rpc(json!({"type":"abort","id":"closed"})).await.unwrap();
    assert_eq!(*first_dialogs.lock().unwrap(), vec![dialog.clone()]);
    assert_eq!(*second_dialogs.lock().unwrap(), vec![dialog]);
    supervisor.shutdown().await.unwrap();
}

#[tokio::test]
async fn parity_serve_creates_normalized_socket_parent() {
    use pi_orchestrator::{config::Config, ipc::client::send_ipc_request, serve::RunningOrchestrator};

    let directory = tempfile::tempdir().unwrap();
    let base = directory.path().join("base");
    let project = directory.path().join("elsewhere/project");
    let other_state = directory.path().join("elsewhere/state");
    std::fs::create_dir(&base).unwrap();
    std::fs::create_dir_all(&project).unwrap();
    std::fs::create_dir(&other_state).unwrap();
    std::os::unix::fs::symlink(&project, base.join("link")).unwrap();
    let config = Config {
        dir: base.join("link/../state").to_str().unwrap().into(),
    };
    let storage = Storage(config.dir.clone());
    let radius = disabled_radius(storage.clone());
    let runtime = RunningOrchestrator::start(config, create(storage), radius)
        .await
        .unwrap();

    let state = base.join("state");
    let socket = state.join("orchestrator.sock");
    let response = send_ipc_request(&socket.to_str().unwrap().into(), &json!({"type":"list"}))
        .await
        .unwrap();
    assert_eq!(response, json!({"type":"list_result","ok":true,"instances":[]}));
    assert_eq!(std::fs::read(state.join("instances.json")).unwrap(), b"[]");
    assert_eq!(std::fs::read_dir(other_state).unwrap().count(), 0);
    runtime.shutdown().await.unwrap();
    assert!(!socket.exists());
}

#[tokio::test]
async fn serve_startup_cleanup_and_idempotent_shutdown() {
    let dir = tempfile::tempdir().unwrap();
    let config = pi_orchestrator::config::Config {
        dir: JsString::from((dir.path().join("runtime")).to_str().expect("utf-8 test path")),
    };
    let storage = Storage(config.dir.clone());
    let supervisor = create(storage.clone());
    let radius = RadiusPresence::new(
        storage.clone(),
        pi_ai::http::default_fetch(),
        RadiusOptions {
            env: Arc::new(Default::default),
            credential: Arc::new(|| None),
            now: Arc::new(|| "time".into()),
            random: Arc::new(|| 0.5),
            hostname: "test".into(),
            platform: "linux".into(),
            arch: "x64".into(),
            pid: 1,
        },
    );
    let runtime = pi_orchestrator::serve::RunningOrchestrator::start(config.clone(), supervisor, radius)
        .await
        .unwrap();
    assert!(exists_sync(&config.socket_path()));
    runtime.shutdown().await.unwrap();
    runtime.shutdown().await.unwrap();
    assert!(!exists_sync(&config.socket_path()));
    std::fs::write(encode_node_utf8(&config.instances_path()), "{").unwrap();
    let supervisor = create(storage.clone());
    let radius = RadiusPresence::new(
        storage,
        pi_ai::http::default_fetch(),
        RadiusOptions {
            env: Arc::new(Default::default),
            credential: Arc::new(|| None),
            now: Arc::new(|| "time".into()),
            random: Arc::new(|| 0.5),
            hostname: "test".into(),
            platform: "linux".into(),
            arch: "x64".into(),
            pid: 1,
        },
    );
    assert!(
        pi_orchestrator::serve::RunningOrchestrator::start(config.clone(), supervisor, radius)
            .await
            .is_err()
    );
    assert!(!exists_sync(&config.socket_path()));
}

#[tokio::test]
async fn failed_spawn_stays_stopped_but_unexpected_child_exit_stays_error() {
    let dir = tempfile::tempdir().unwrap();
    let supervisor = create(Storage(JsString::from(
        (dir.path().join("state")).to_str().expect("utf-8 test path"),
    )));
    assert!(
        supervisor
            .spawn_instance(
                dir.path()
                    .join("does-not-exist")
                    .to_str()
                    .expect("utf-8 test path")
                    .into(),
                None
            )
            .await
            .is_err()
    );
    assert_eq!(
        supervisor.get_instance(&JsString::from("instance")).unwrap().unwrap()["status"],
        json!("stopped")
    );
    assert!(supervisor.get_live_instance(&JsString::from("instance")).is_none());
    supervisor
        .spawn_instance(dir.path().to_str().unwrap().into(), None)
        .await
        .unwrap();
    assert!(
        supervisor
            .handle_rpc(&JsString::from("instance"), json!({"type":"exit","id":"exit"}))
            .await
            .is_err()
    );
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
    assert_eq!(
        supervisor.get_instance(&JsString::from("instance")).unwrap().unwrap()["status"],
        json!("error")
    );
    assert!(supervisor.get_live_instance(&JsString::from("instance")).is_none());
    assert!(
        supervisor
            .stop_instance(&JsString::from("instance"))
            .await
            .unwrap()
            .is_none()
    );
}
