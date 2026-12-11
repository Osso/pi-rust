//! Reopening owned sessions after SIGTERM, disconnects, and daemon restarts.

use super::*;

#[tokio::test]
async fn daemon_sigterm_preserves_running_pyrun_and_reopens_interrupted_session() {
    use serde_json::json;
    let fixture = RealDaemonFixture::new();
    let provider = MockProvider::start(&fixture).await;
    let marker = fixture.path("work/marker.txt");
    let marker_path = serde_json::to_string(&marker).unwrap();
    let entered = fixture.path("work/entered.txt");
    let entered_path = serde_json::to_string(&entered).unwrap();
    let code = format!(
        "import time\nopen({entered_path}, 'w').write('started')\ntime.sleep(4)\nopen({marker_path}, 'w').write('done')\nprint('job-finished')"
    );
    let (mut server, mut client) = fixture.start().await;
    let session = start_controlled_session(&fixture, &mut client).await;
    daemon_rpc(&mut client, &session, json!({"type":"prompt","message":"Run the job."})).await;
    let (request, context) = provider.request().await;
    assert!(context.to_string().contains("Run the job."));
    assert!(context.to_string().contains("pyrun_eval"));
    reply_with_tool(request, "pyrun-call", "pyrun_eval", json!({"code":code}), None).await;
    daemon_event(&mut client, |event| {
        event["event"]["type"] == "tool_execution_start" && event["event"]["toolName"] == "pyrun_eval"
    })
    .await;
    tokio::time::timeout(Duration::from_secs(5), async {
        while !entered.exists() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("Pyrun has started executing before SIGTERM");
    assert!(!marker.exists());
    drop(client);
    fixture.stop(&mut server).await;
    let models = fixture.path("agent/models.json");
    let saved_models = fixture.path("agent/models.saved.json");
    std::fs::rename(&models, &saved_models).unwrap();
    rustix::fs::mkfifoat(
        rustix::fs::CWD,
        &models,
        rustix::fs::Mode::RUSR | rustix::fs::Mode::WUSR,
    )
    .unwrap();
    let (mut server, mut client) = fixture.start().await;
    let mut gate = wait_for_model_reader(&models).await;
    // The worker has opened the FIFO but cannot finish loading or answer get_state until EOF.
    // Replace the path for any subsequent model loads; the open FIFO remains blocked.
    std::fs::rename(&saved_models, &models).unwrap();
    let loading = daemon_data(daemon_request(&mut client, json!({"id":"loading","type":"list_sessions"})).await);
    std::io::Write::write_all(&mut gate, &std::fs::read(&models).unwrap()).unwrap();
    drop(gate);
    let (request, context) = provider.request().await;
    assert!(context.to_string().contains("Run the job."));
    assert!(
        !context
            .to_string()
            .contains("Pyrun runner exited before producing a result")
    );
    // Shutdown detached the call, so the resumed call reports its background job unless the job already
    // finished; the detached result echoes the code, so look for the detach notice, not the output.
    let already_finished = !context.to_string().contains("moved to background");
    reply_with_tool(
        request,
        "resumed",
        "end_turn",
        json!({"reason":"continued"}),
        Some("Continuing after restart."),
    )
    .await;
    if !already_finished {
        let (request, completion) = provider.request().await;
        assert!(completion.to_string().contains("job-finished"), "{completion}");
        reply_with_tool(
            request,
            "done",
            "end_turn",
            json!({"reason":"done"}),
            Some("Job complete."),
        )
        .await;
    }
    assert_eq!(std::fs::read_to_string(&marker).unwrap(), "done");
    let sessions = daemon_data(daemon_request(&mut client, json!({"id":"list","type":"list_sessions"})).await);
    let restored = sessions["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["sessionId"] == session["sessionId"])
        .unwrap();
    assert_eq!(restored["owner"], "server");
    assert_ne!(restored["runtimeInstanceId"], session["runtimeInstanceId"]);
    drop(client);
    fixture.stop(&mut server).await;
    let loading = loading["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["sessionId"] == session["sessionId"])
        .expect("interrupted session is listed while loading");
    assert_eq!(loading["owner"], "server", "before get_state: {loading}");
    assert_eq!(loading["attachment"], "rpc", "before get_state: {loading}");
    assert_eq!(loading["runtimeInstanceId"], restored["runtimeInstanceId"]);
}

pub(super) fn worker_child_pid(server: &tokio::process::Child) -> i32 {
    let pid = server.id().expect("server process ID");
    let children = std::fs::read_to_string(format!("/proc/{pid}/task/{pid}/children")).unwrap();
    let workers = children
        .split_whitespace()
        .map(|child| child.parse::<i32>().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(workers.len(), 1, "one worker child: {children:?}");
    workers[0]
}

pub(super) async fn wait_for_session_status(
    client: &mut tokio::io::BufReader<UnixStream>,
    session_id: &str,
    status: &str,
) -> serde_json::Value {
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let data =
                daemon_data(daemon_request(client, serde_json::json!({"id":"poll","type":"list_sessions"})).await);
            let found = data["sessions"]
                .as_array()
                .unwrap()
                .iter()
                .find(|session| session["sessionId"] == session_id && session["status"] == status)
                .cloned();
            if let Some(session) = found {
                return session;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{session_id} reaches status {status}"))
}

#[tokio::test]
async fn running_worker_storage_failure_reports_rename_failed() {
    use serde_json::json;
    let fixture = RealDaemonFixture::new();
    fixture.seed_ended_session("rename-worker");
    let (mut server, mut client) = fixture.start().await;
    let start =
        json!({"id":"start","type":"start_session","cwd":fixture.path("work"),"resumeSessionId":"rename-worker"});
    daemon_data(daemon_request(&mut client, start).await);
    let rename = |name: &str| json!({"id":"rename","type":"rename_session","sessionId":"rename-worker","name":name});

    // The worker writes the name to the control database; make that write fail.
    let db = rusqlite::Connection::open(pi_js_compat::js_json::encode_node_utf8(&fixture.db())).unwrap();
    db.execute_batch(
        "CREATE TRIGGER block_rename BEFORE UPDATE OF name ON session_metadata
         BEGIN SELECT RAISE(ABORT, 'rename blocked by fixture'); END;",
    )
    .unwrap();
    let reply = daemon_request(&mut client, rename("Blocked")).await;
    assert_eq!(reply["success"], false, "{reply}");
    assert_eq!(reply["error"]["code"], "rename_failed", "{reply}");
    let message = reply["error"]["message"].as_str().unwrap();
    assert!(message.contains("rename blocked by fixture"), "{reply}");

    // The same worker renames once storage accepts the write again.
    db.execute_batch("DROP TRIGGER block_rename;").unwrap();
    let renamed = daemon_data(daemon_request(&mut client, rename("Accepted")).await);
    assert_eq!(renamed, json!({"sessionId":"rename-worker","name":"Accepted"}));
    drop((db, client));
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn abrupt_controller_disconnect_releases_control_and_killed_worker_resumes() {
    use serde_json::json;
    let fixture = RealDaemonFixture::new();
    fixture.seed_ended_session("edge-session");
    let (mut server, mut first) = fixture.start().await;
    let cwd = fixture.path("work");
    let socket = fixture.path("runtime/pi/server.sock");
    let resume = |id: &str| json!({"id":id,"type":"start_session","cwd":cwd,"resumeSessionId":"edge-session"});
    let session = daemon_data(daemon_request(&mut first, resume("resume")).await)["session"].clone();
    let attach = |id: &str| json!({"id":id,"type":"attach_session","sessionId":"edge-session","mode":"control"});
    daemon_data(daemon_request(&mut first, attach("first-control")).await);

    // The controller vanishes without detaching; its control must not outlive the connection.
    drop(first);
    let mut second = tokio::io::BufReader::new(UnixStream::connect(&socket).await.unwrap());
    let taken = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let reply = daemon_request(&mut second, attach("second-control")).await;
            if reply["success"] == true {
                return reply;
            }
            assert_eq!(reply["error"]["code"], "controller_busy", "{reply}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("control is released after the controller disconnects");
    assert_eq!(taken["data"]["mode"], "control");
    let state = daemon_rpc(&mut second, &session, json!({"type":"get_state"})).await;
    assert_eq!(state["response"]["data"]["sessionId"], "edge-session", "{state}");

    let mut third = tokio::io::BufReader::new(UnixStream::connect(&socket).await.unwrap());
    assert_eq!(
        daemon_request(&mut third, attach("third-control")).await,
        json!({"type":"response","id":"third-control","command":"attach_session","success":false,
            "error":{"code":"controller_busy","message":"Another client controls this session"}})
    );

    // A worker killed outside the daemon leaves its session ended and resumable.
    let worker = rustix::process::Pid::from_raw(worker_child_pid(&server)).unwrap();
    rustix::process::kill_process(worker, rustix::process::Signal::KILL).unwrap();
    let ended = wait_for_session_status(&mut third, "edge-session", "ended").await;
    assert!(ended.get("turn").is_none(), "ended summary omits turn: {ended}");
    // Until the daemon reaps the worker, a request either finds its stdin closed or is pending when the
    // exit is observed; afterwards the attachment is gone.
    let stale_rpc = json!({"id":"stale-rpc","type":"session_rpc","sessionId":"edge-session",
        "runtimeInstanceId":session["runtimeInstanceId"],"command":{"type":"get_state"}});
    let exited = json!({"type":"response","command":"get_state","success":false,"error":"RPC worker exited"});
    let released = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let reply = daemon_request(&mut second, stale_rpc.clone()).await;
            if reply["error"]["code"] == "server_error" {
                assert_eq!(reply["error"]["message"], "RPC worker stdin is closed", "{reply}");
            } else if reply["success"] != true || reply["data"]["response"] != exited {
                return reply;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the killed worker's attachment is released");
    assert_eq!(
        released,
        json!({"type":"response","id":"stale-rpc","command":"session_rpc","success":false,
            "error":{"code":"not_attached","message":"Attach to the session first"}})
    );
    let resumed = daemon_data(daemon_request(&mut third, resume("resume-again")).await)["session"].clone();
    assert_eq!(resumed["owner"], "server");
    assert_ne!(resumed["runtimeInstanceId"], session["runtimeInstanceId"]);
    // The old controller's attachment belonged to the killed worker, so the replacement needs a new attach.
    let replacement_rpc = json!({"id":"replacement-rpc","type":"session_rpc","sessionId":"edge-session",
        "runtimeInstanceId":resumed["runtimeInstanceId"],"command":{"type":"get_state"}});
    assert_eq!(
        daemon_request(&mut second, replacement_rpc).await,
        json!({"type":"response","id":"replacement-rpc","command":"session_rpc","success":false,
            "error":{"code":"not_attached","message":"Attach to the session first"}})
    );
    drop((second, third));
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn daemon_reopens_owned_sessions_and_does_not_restore_explicitly_stopped_sessions() {
    use serde_json::json;
    let fixture = RealDaemonFixture::new();
    fixture.seed_ended_session("keep-session");
    fixture.seed_ended_session("stop-session");
    let owned_path = fixture.path("agent/server-sessions.json");
    std::fs::write(&owned_path, "[{\"sessionId\":\"truncated").unwrap();
    let (mut server, mut client) = fixture.start().await;
    let cwd = fixture.path("work");
    let start_keep = daemon_data(
        daemon_request(
            &mut client,
            json!({"id":"keep","type":"start_session","cwd":cwd,"resumeSessionId":"keep-session"}),
        )
        .await,
    );
    let start_stop = daemon_data(
        daemon_request(
            &mut client,
            json!({"id":"stop","type":"start_session","cwd":cwd,"resumeSessionId":"stop-session"}),
        )
        .await,
    );
    assert_eq!(start_keep["session"]["owner"], "server");
    assert_eq!(start_stop["session"]["owner"], "server");
    let stopped = daemon_data(daemon_request(&mut client, json!({"id":"stop-now","type":"stop_session","sessionId":"stop-session","runtimeInstanceId":start_stop["session"]["runtimeInstanceId"]})).await);
    assert_eq!(stopped["session"]["status"], "ended");
    let remembered: serde_json::Value = serde_json::from_slice(&std::fs::read(&owned_path).unwrap()).unwrap();
    assert_eq!(remembered, json!([{"sessionId":"keep-session","cwd":cwd}]));
    drop(client);
    fixture.stop(&mut server).await;
    let (mut server, mut client) = fixture.start().await;
    let sessions = tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let data = daemon_data(daemon_request(&mut client, json!({"id":"list","type":"list_sessions"})).await);
            if data["sessions"]
                .as_array()
                .unwrap()
                .iter()
                .any(|session| session["sessionId"] == "keep-session" && session["owner"] == "server")
            {
                return data["sessions"].as_array().unwrap().clone();
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .unwrap_or_else(|error| {
        panic!(
            "restored session: {error}; daemon: {}",
            std::fs::read_to_string(fixture.path("daemon.log")).unwrap()
        )
    });
    let kept = sessions
        .iter()
        .find(|session| session["sessionId"] == "keep-session")
        .unwrap();
    assert_ne!(kept["runtimeInstanceId"], start_keep["session"]["runtimeInstanceId"]);
    let stopped = sessions
        .iter()
        .find(|session| session["sessionId"] == "stop-session")
        .unwrap();
    assert_eq!(stopped["owner"], "external");
    assert_eq!(stopped["status"], "ended");
    drop(client);
    fixture.stop(&mut server).await;
    let log = std::fs::read_to_string(fixture.path("daemon.log")).unwrap();
    assert!(log.contains(&format!(
        "pi server: ignoring {}: not a list of {{ sessionId, cwd }}",
        owned_path.display()
    )));
}
