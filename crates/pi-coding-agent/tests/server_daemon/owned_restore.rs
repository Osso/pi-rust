//! Reopening owned sessions after SIGTERM, disconnects, and daemon restarts.

use super::*;
use serde_json::json;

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

#[tokio::test]
async fn restart_session_detaches_running_pyrun_and_reports_job_completion() {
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
    .expect("Pyrun has started executing before the worker restart");
    assert!(!marker.exists());

    let restarted = daemon_data(
        daemon_request(
            &mut client,
            json!({"id":"restart","type":"restart_session","sessionId":session["sessionId"]}),
        )
        .await,
    );
    assert_ne!(restarted["session"]["runtimeInstanceId"], session["runtimeInstanceId"]);
    let (request, context) = provider.request().await;
    assert!(
        !context
            .to_string()
            .contains("Pyrun runner exited before producing a result"),
        "{context}"
    );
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
    fixture.stop(&mut server).await;
}

/// Incident 2026-12-24: a deploy moved a running Pyrun call to the background, and `close_agent`
/// in the reopened session could not stop its live runner.
#[tokio::test]
async fn close_agent_stops_a_pyrun_job_that_a_daemon_restart_detached() {
    use serde_json::json;
    let fixture = RealDaemonFixture::new();
    let provider = MockProvider::start(&fixture).await;
    let entered = fixture.path("work/entered.txt");
    let code = format!(
        "import time\nopen({}, 'w').write(str(os.getpid()))\ntime.sleep(60)",
        serde_json::to_string(&entered).unwrap()
    );
    let (mut server, mut client) = fixture.start().await;
    let session = start_controlled_session(&fixture, &mut client).await;
    daemon_rpc(&mut client, &session, json!({"type":"prompt","message":"Run the job."})).await;
    let (request, _) = provider.request().await;
    reply_with_tool(request, "pyrun-call", "pyrun_eval", json!({"code":code}), None).await;
    tokio::time::timeout(Duration::from_secs(5), async {
        while std::fs::read_to_string(&entered).unwrap_or_default().is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("Pyrun has started executing before SIGTERM");
    drop(client);
    fixture.stop(&mut server).await;

    let (mut server, client) = fixture.start().await;
    let (request, context) = provider.request().await;
    let text = context.to_string();
    let job = text
        .split("moved to background as job ")
        .nth(1)
        .and_then(|rest| rest.split('.').next())
        .unwrap_or_else(|| panic!("the restart detached the call: {text}"));
    reply_with_tool(request, "close-call", "close_agent", json!({"agentId":job}), None).await;
    let (request, context) = provider.request().await;
    let closed = context["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|message| message["tool_call_id"] == "close-call")
        .expect("close_agent result")
        .to_string();
    assert!(!closed.contains("Could not cancel"), "{closed}");
    reply_with_tool(request, "done", "end_turn", json!({"reason":"done"}), Some("Closed.")).await;
    let pid = std::fs::read_to_string(&entered).unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        while Path::new("/proc").join(&pid).exists() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("close_agent stopped the job process");
    drop(client);
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn server_restart_is_recorded_before_continuation_and_absent_from_provider_request() {
    use serde_json::json;
    let fixture = RealDaemonFixture::new();
    let provider = MockProvider::start(&fixture).await;
    let path = fixture.seed_ended_session("interrupted");
    // Leave the user prompt without its assistant reply.
    let text = std::fs::read_to_string(&path).unwrap();
    let (unanswered, _) = text.trim_end().rsplit_once('\n').unwrap();
    std::fs::write(&path, format!("{unanswered}\n")).unwrap();
    let owned = json!([{"sessionId":"interrupted","cwd":fixture.path("work")}]);
    std::fs::write(fixture.path("agent/server-sessions.json"), owned.to_string()).unwrap();
    let (mut server, _client) = fixture.start().await;
    let (request, context) = provider.request().await;
    let entries = restart_entries(&path);
    reply_with_tool(request, "done", "end_turn", json!({"reason":"done"}), Some("Done.")).await;
    fixture.stop(&mut server).await;
    assert_eq!(entries, [json!(["custom", {"reason":"server"}])]);
    let body = context.to_string();
    assert!(body.contains("Fixture prompt"));
    assert!(!body.contains("server_restart"));
    assert!(!body.contains("Pi server restarted this session"));
    assert!(!body.contains(r#""reason":"server""#));
}

#[tokio::test]
async fn daemon_restart_sends_no_request_after_a_completed_supervisor_response() {
    use pi_coding_agent::supervisor::SUPERVISOR_RESPONSE_TOOL_NAME;

    let fixture = RealDaemonFixture::new();
    let provider = MockProvider::start(&fixture).await;
    let session = json!({"sessionId":"supervisor-reply", "cwd":fixture.path("work")});
    let path = fixture.seed_ended_session("supervisor-reply");
    let text = std::fs::read_to_string(&path).unwrap();
    let (prefix, last) = text.trim_end().rsplit_once('\n').unwrap();
    let mut reply: serde_json::Value = serde_json::from_str(last).unwrap();
    reply["message"]["stopReason"] = json!("toolUse");
    let decision = json!({"kind":"complete","reason":"Checks passed."});
    reply["message"]["content"] = json!([
        {"type":"toolCall","id":"decision","name":SUPERVISOR_RESPONSE_TOOL_NAME,"arguments":decision}
    ]);
    let result = json!({
        "type":"message","id":"result","parentId":reply["id"],"timestamp":reply["timestamp"],
        "message":{
            "role":"toolResult","toolCallId":"decision","toolName":SUPERVISOR_RESPONSE_TOOL_NAME,
            "content":[{"type":"text","text":"Supervisor response recorded."}],"isError":false,"details":decision,
            "timestamp":reply["message"]["timestamp"]
        }
    });
    std::fs::write(&path, format!("{prefix}\n{reply}\n{result}\n")).unwrap();
    std::fs::write(fixture.path("agent/server-sessions.json"), json!([session]).to_string()).unwrap();

    let (mut server, mut client) = fixture.start().await;
    wait_for_restored_worker(&mut client, &session).await;
    let request = tokio::time::timeout(Duration::from_secs(3), provider.request()).await;
    fixture.stop(&mut server).await;
    assert_eq!(restart_entries(&path), [json!(["custom", {"reason":"server"}])]);
    assert!(request.is_err(), "restart sent an unexpected model request");
}

#[tokio::test]
async fn daemon_restore_reports_unknown_remote_outcomes_without_replaying_commands() {
    use serde_json::json;
    let fixture = RealDaemonFixture::new();
    let provider = MockProvider::start(&fixture).await;
    let path = fixture.seed_ended_session("interrupted");
    let text = std::fs::read_to_string(&path).unwrap();
    let (prefix, last) = text.trim_end().rsplit_once('\n').unwrap();
    let mut entry: serde_json::Value = serde_json::from_str(last).unwrap();
    entry["message"]["stopReason"] = json!("toolUse");
    entry["message"]["content"] = json!([
        {"type":"toolCall","id":"py","name":"pyrun_eval","arguments":{"host":"remote","code":"print(42)"}},
        {"type":"toolCall","id":"sh","name":"bash","arguments":{"host":"remote","command":"echo 42"}}
    ]);
    std::fs::write(path, format!("{prefix}\n{entry}\n")).unwrap();
    let owned = json!([{"sessionId":"interrupted","cwd":fixture.path("work")}]);
    std::fs::write(fixture.path("agent/server-sessions.json"), owned.to_string()).unwrap();
    let (mut server, _client) = fixture.start().await;
    let (request, context) = provider.request().await;
    reply_with_tool(request, "done", "end_turn", json!({"reason":"done"}), Some("Stopped.")).await;
    fixture.stop(&mut server).await;
    for id in ["py", "sh"] {
        let result = context["messages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["tool_call_id"] == id)
            .unwrap();
        assert!(
            result["content"]
                .to_string()
                .contains("Remote execution outcome is unknown. The call was not repeated."),
            "{result}"
        );
    }
}

pub(super) fn restart_entries(path: &Path) -> Vec<serde_json::Value> {
    std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
        .filter(|entry| entry["customType"] == "server_restart")
        .map(|entry| serde_json::json!([entry["type"], entry["data"]]))
        .collect()
}

#[tokio::test]
async fn user_resume_does_not_append_server_restart() {
    let fixture = RealDaemonFixture::new();
    let path = fixture.seed_ended_session("manual");
    let (mut server, mut client) = fixture.start().await;
    let resume = serde_json::json!({"id":"resume", "type":"start_session", "cwd":fixture.path("work"), "resumeSessionId":"manual"});
    daemon_data(daemon_request(&mut client, resume).await);
    fixture.stop(&mut server).await;
    assert!(restart_entries(&path).is_empty());
}

#[path = "../support/release_gate.rs"]
mod release_gate;
use release_gate::wait_for_release;

#[test]
fn missing_release_stops_the_payload_before_its_side_effect() {
    let directory = tempfile::tempdir().unwrap();
    let gate = wait_for_release(&directory.path().join("release"), 2);
    let result = std::process::Command::new("timeout")
        .current_dir(directory.path())
        .args(["3", "/bin/sh", "-c", &format!("{gate}; echo done > completed")])
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(3), "{result:?}");
    assert!(!directory.path().join("completed").exists());
}

/// QA 2026-12-11: a finished parallel call ran again after restart while a sibling was still running.
#[tokio::test]
async fn daemon_restart_does_not_rerun_a_finished_call_from_an_unfinished_parallel_batch() {
    use serde_json::json;
    let fixture = RealDaemonFixture::new();
    let provider = MockProvider::start(&fixture).await;
    let counter = fixture.path("work/counter.txt");
    let release = fixture.path("work/release");
    let fast = format!("echo run >> '{}'", counter.display());
    let slow = wait_for_release(&release, 1500);
    let calls = [
        ("fast-call", json!({"command":fast})),
        ("slow-call", json!({"command":slow})),
    ];
    let session = stop_daemon_after_first_parallel_result(&fixture, &provider, &calls).await;

    // The restored session runs again each call of the batch without a saved result; the slow call
    // reattaches to its detached job. Release that job only once the restored worker answers:
    // a job that finishes earlier wakes the session with its report instead of resuming the batch.
    let (mut server, mut client) = fixture.start().await;
    wait_for_restored_worker(&mut client, &session).await;
    std::fs::write(&release, "").unwrap();
    let (request, context) = provider.request().await;
    let messages = context["messages"].as_array().expect("restored model context");
    for id in ["fast-call", "slow-call"] {
        let results: Vec<_> = messages
            .iter()
            .filter(|message| message["role"] == "tool" && message["tool_call_id"] == id)
            .collect();
        assert_eq!(results.len(), 1, "{id}: {context}");
        assert_eq!(results[0]["content"], "(no output)", "{id}: {context}");
    }
    assert_eq!(std::fs::read_to_string(&counter).unwrap(), "run\n");
    reply_with_tool(request, "done", "end_turn", json!({"reason":"done"}), Some("Deployed.")).await;
    drop(client);
    fixture.stop(&mut server).await;
}

/// Prompts a new session, answers with the parallel `bash` `calls`, and stops the daemon once the
/// first call has finished and (with a bounded wait) its result is saved. Returns the session.
async fn stop_daemon_after_first_parallel_result(
    fixture: &RealDaemonFixture,
    provider: &MockProvider,
    calls: &[(&str, serde_json::Value)],
) -> serde_json::Value {
    let (mut server, mut client) = fixture.start().await;
    let session = start_controlled_session(fixture, &mut client).await;
    daemon_rpc(
        &mut client,
        &session,
        serde_json::json!({"type":"prompt","message":"Deploy."}),
    )
    .await;
    let (request, _) = provider.request().await;
    reply_with_bash_calls(request, calls).await;
    let first = calls[0].0;
    daemon_event(&mut client, |event| {
        event["event"]["type"] == "tool_execution_end" && event["event"]["toolCallId"] == first
    })
    .await;
    wait_for_saved_tool_result(Path::new(session["sessionPath"].as_str().unwrap()), first).await;
    drop(client);
    fixture.stop(&mut server).await;
    session
}

/// Attaches to the restored `session` and waits until its new worker answers `get_state`.
async fn wait_for_restored_worker(client: &mut tokio::io::BufReader<UnixStream>, session: &serde_json::Value) {
    let session_id = session["sessionId"].as_str().unwrap();
    let attach = serde_json::json!({"id":"attach","type":"attach_session","sessionId":session_id,"mode":"control"});
    daemon_data(daemon_request(client, attach).await);
    let restored = wait_for_session_status(client, session_id, "running").await;
    worker_rpc(client, &restored, serde_json::json!({"type":"get_state"})).await;
}

/// Streams one assistant response that calls `bash` once for each `(id, arguments)` pair.
async fn reply_with_bash_calls(mut stream: tokio::net::TcpStream, calls: &[(&str, serde_json::Value)]) {
    use serde_json::json;
    let chunk = |delta, finish| json!({"id":"chatcmpl-fixture","object":"chat.completion.chunk","created":0,"model":"demo-model","choices":[{"index":0,"delta":delta,"finish_reason":finish}]});
    let mut body = format!("data: {}\n\n", chunk(json!({"role":"assistant"}), json!(null)));
    for (index, (id, arguments)) in calls.iter().enumerate() {
        let call = json!({"index":index,"id":id,"type":"function","function":{"name":"bash","arguments":arguments.to_string()}});
        body.push_str(&format!(
            "data: {}\n\n",
            chunk(json!({"tool_calls":[call]}), json!(null))
        ));
    }
    body.push_str(&format!(
        "data: {}\n\ndata: [DONE]\n\n",
        chunk(json!({}), json!("tool_calls"))
    ));
    let response = format!(
        "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(response.as_bytes()).await.unwrap();
}

/// Waits a bounded time for the session file to hold the tool result of `tool_call_id`.
/// It does not assert: a result that is never saved shows as a repeated call after restart.
async fn wait_for_saved_tool_result(session_path: &Path, tool_call_id: &str) {
    let needle = format!("\"toolCallId\":\"{tool_call_id}\"");
    let saved = || std::fs::read_to_string(session_path).is_ok_and(|text| text.contains(&needle));
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline && !saved() {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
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
async fn a_failed_stop_can_be_repeated() {
    let fixture = RealDaemonFixture::new();
    let (mut server, mut client) = fixture.start().await;
    let session = start_controlled_session(&fixture, &mut client).await;
    // The daemon writes its session list through this file.
    let blocked = fixture.path("agent/server-sessions.json.tmp");
    std::fs::create_dir(&blocked).unwrap();
    let stop = |id: &str| {
        json!({"id":id,"type":"stop_session","sessionId":session["sessionId"],
            "runtimeInstanceId":session["runtimeInstanceId"]})
    };
    let failed = daemon_request(&mut client, stop("fails")).await;
    assert_eq!(failed["error"]["code"], "server_error", "{failed}");

    std::fs::remove_dir(&blocked).unwrap();
    let stopped = daemon_data(daemon_request(&mut client, stop("works")).await);
    assert_eq!(stopped["session"]["status"], "ended", "{stopped}");
    drop(client);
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

/// A project directory can move while the saved server record and the session header keep its old path
/// (Enpass on aso, 2026-12-22: "spawn systemd-run ENOENT", which stopped a deployment).
#[tokio::test]
async fn daemon_reopens_a_session_in_its_current_directory_and_names_a_missing_one() {
    use serde_json::json;
    let fixture = RealDaemonFixture::new();
    let old = fixture.path("work/old-place");
    let current = fixture.path("work/new-place");
    let gone = fixture.path("work/gone");
    std::fs::create_dir_all(&current).unwrap();
    let transcript = fixture.seed_session_in("moved-session", &current);
    let text = std::fs::read_to_string(&transcript).unwrap();
    std::fs::write(
        &transcript,
        text.replace(current.to_str().unwrap(), old.to_str().unwrap()),
    )
    .unwrap();
    fixture.seed_session_in("gone-session", &gone);
    let records = json!([{"sessionId":"gone-session","cwd":gone},{"sessionId":"moved-session","cwd":old}]);
    std::fs::write(fixture.path("agent/server-sessions.json"), records.to_string()).unwrap();

    let (mut server, client) = fixture.start().await;
    let restored = json!([{"sessionId":"moved-session","cwd":current}]);
    wait_for_file(&fixture.path("agent/server-sessions.json"), |text| {
        (serde_json::from_str::<serde_json::Value>(text).ok()? == restored).then_some(())
    })
    .await;
    drop(client);
    fixture.stop(&mut server).await;
    let log = std::fs::read_to_string(fixture.path("daemon.log")).unwrap();
    let expected = format!(
        "not reopening session gone-session: its directory does not exist: {}",
        gone.display()
    );
    assert!(log.contains(&expected), "{log}");
}

/// A daemon stopped while it restores a session keeps the session's record: systemd also signals the
/// restoring worker, and that failure must not make the next start forget the session (server.md; QA 2026-12-11).
#[tokio::test]
async fn daemon_stopped_during_restore_keeps_the_session_for_the_next_start() {
    use serde_json::json;
    let fixture = RealDaemonFixture::new();
    let id = "restore-stopped";
    fixture.seed_ended_session(id);
    let cwd = fixture.path("work");
    let manifest = fixture.path("agent/server-sessions.json");
    // Registration replaces this original record with the normal fields.
    let original = json!([{"sessionId":id,"cwd":cwd,"pending":true}]);
    std::fs::write(&manifest, original.to_string()).unwrap();
    let worker = super::worker_executables::write_gated_restore_worker(&fixture);
    let connector = write_stalling_hub_connector(&fixture);
    let server = json!({"workerExecutables":{(id):worker},"hub":"stalling-hub","hubCommand":[connector,cwd]});
    std::fs::write(
        fixture.path("agent/settings.json"),
        json!({"server":server}).to_string(),
    )
    .unwrap();

    stop_daemon_during_restore(&fixture, id).await;
    let kept: serde_json::Value = serde_json::from_slice(&std::fs::read(&manifest).unwrap()).unwrap();
    assert_eq!(kept, original);
    assert_next_start_restores(&fixture, id).await;
}

/// The next daemon reopens the kept session: its worker registers and rewrites the record.
async fn assert_next_start_restores(fixture: &RealDaemonFixture, id: &str) {
    let cwd = fixture.path("work");
    std::fs::remove_file(cwd.join(format!("{id}.waiting"))).unwrap();
    let (mut server, client) = fixture.start().await;
    wait_for_file(&cwd.join(format!("{id}.waiting")), |pid| pid.parse::<i32>().ok()).await;
    std::fs::write(cwd.join(format!("{id}.release")), "").unwrap();
    let registered = serde_json::json!([{"sessionId":id,"cwd":cwd}]);
    wait_for_file(&fixture.path("agent/server-sessions.json"), |text| {
        (serde_json::from_str::<serde_json::Value>(text).ok()? == registered).then_some(())
    })
    .await;
    drop(client);
    fixture.stop(&mut server).await;
}

/// Stops the daemon like systemd's control-group stop: SIGTERM to the daemon, then to its restoring
/// worker, while the stalled hub connector holds the daemon between its shutdown signal and the restore abort.
async fn stop_daemon_during_restore(fixture: &RealDaemonFixture, id: &str) {
    use rustix::process::{Pid, Signal, kill_process};
    let (mut server, client) = fixture.start().await;
    let worker = wait_for_file(&fixture.path(&format!("work/{id}.waiting")), |pid| {
        pid.parse::<i32>().ok()
    })
    .await;
    wait_for_file(&fixture.path("work/connector.started"), |_| Some(())).await;
    drop(client);
    let daemon = Pid::from_raw(server.id().expect("daemon pid") as i32).unwrap();
    kill_process(daemon, Signal::TERM).unwrap();
    wait_for_file(&fixture.path("work/connector.stopping"), |_| Some(())).await;
    kill_process(Pid::from_raw(worker).unwrap(), Signal::TERM).unwrap();
    let prefix = format!("pi server: keeping session {id} for the next start: RPC worker startup failed");
    let outcome = wait_for_file(&fixture.path("daemon.log"), |log| {
        log.lines()
            .find(|line| line.contains(&format!(" session {id}")))
            .map(str::to_owned)
    })
    .await;
    std::fs::write(fixture.path("work/connector.release"), "").unwrap();
    let status = tokio::time::timeout(Duration::from_secs(30), server.wait())
        .await
        .unwrap()
        .unwrap();
    assert!(status.success(), "daemon exited with {status}");
    assert!(outcome.starts_with(&prefix), "{outcome}");
}

/// A hub connector that, when its stdin ends or on SIGTERM, touches `connector.stopping` and stalls until `connector.release` exists.
fn write_stalling_hub_connector(fixture: &RealDaemonFixture) -> std::path::PathBuf {
    let connector = fixture.path("stalling-connector");
    std::fs::write(
        &connector,
        r"#!/usr/bin/python3
import pathlib, signal, sys, time
work = pathlib.Path(sys.argv[1])
def stall(*_):
    (work / 'connector.stopping').touch()
    deadline = time.monotonic() + 30
    while not (work / 'connector.release').exists():
        if time.monotonic() >= deadline:
            sys.exit('missing connector.release')
        time.sleep(0.02)
    sys.exit(0)
signal.signal(signal.SIGTERM, stall)
(work / 'connector.started').touch()
for _ in sys.stdin:
    pass
stall()
",
    )
    .unwrap();
    std::fs::set_permissions(&connector, std::fs::Permissions::from_mode(0o700)).unwrap();
    connector
}

async fn wait_for_file<T>(path: &Path, mut parse: impl FnMut(&str) -> Option<T>) -> T {
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            if let Some(value) = std::fs::read_to_string(path).ok().as_deref().and_then(&mut parse) {
                return value;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("waiting for {}", path.display()))
}

const GOAL_CONTINUATION: &str = "Continue working toward the active goal.";

/// Restarts the daemon with a session whose saved last turn is a complete text reply after a refused `end_turn`.
async fn restart_after_a_complete_turn(
    fixture: &RealDaemonFixture,
    provider: &MockProvider,
    goal: Option<&str>,
) -> (
    tokio::process::Child,
    tokio::io::BufReader<UnixStream>,
    serde_json::Value,
) {
    let (mut server, mut client) = fixture.start().await;
    let session = start_controlled_session(fixture, &mut client).await;
    // An unnamed session gets a naming reminder as an extra user message.
    let name = json!({"type":"set_session_name","name":"Restart fixture"});
    worker_rpc(&mut client, &session, name).await;
    if let Some(objective) = goal {
        let arguments = json!({"action":"set","objective":objective});
        let request = prompt_provider(&mut client, &session, provider, "Set the goal.").await;
        reply_with_tool(request, "goal", "manage_goal", arguments, None).await;
        end_turn(&mut client, provider.request().await.0).await;
    }
    // The context states the goal from this prompt on, so a restart does not add it again.
    let request = prompt_provider(&mut client, &session, provider, "Start the work.").await;
    end_turn(&mut client, request).await;
    drop(client);
    fixture.stop(&mut server).await;
    append_text_reply_after_refused_end_turn(Path::new(session["sessionPath"].as_str().unwrap()));
    let (server, client) = fixture.start().await;
    (server, client, session)
}

async fn prompt_provider(
    client: &mut tokio::io::BufReader<UnixStream>,
    session: &serde_json::Value,
    provider: &MockProvider,
    message: &str,
) -> tokio::net::TcpStream {
    worker_rpc(client, session, json!({"type":"prompt","message":message})).await;
    let (request, context) = provider.request().await;
    assert_eq!(count_user_text(&context, message), 1, "{context}");
    request
}

async fn end_turn(client: &mut tokio::io::BufReader<UnixStream>, request: tokio::net::TcpStream) {
    let arguments = json!({"reason":"waiting"});
    reply_with_tool(request, "end", "end_turn", arguments, Some("Started.")).await;
    daemon_event(client, |event| event["event"]["type"] == "agent_settled").await;
}

/// Saves the records of a refused narrated reply. The provider fixture cannot stream the signed
/// thinking that causes this refusal.
fn append_text_reply_after_refused_end_turn(path: &Path) {
    use pi_coding_agent::core::tools::end_turn::NARRATED_REPLY_ERROR;
    let mut records: Vec<serde_json::Value> = std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let find_message = |role: &str| {
        let is_end = |record: &&serde_json::Value| record["message"]["role"] == role;
        records.iter().rfind(is_end).unwrap().clone()
    };
    let call = find_message("assistant");
    let mut refusal = find_message("toolResult");
    refusal["message"]["isError"] = json!(true);
    refusal["message"]["content"] = json!([{"type":"text","text":NARRATED_REPLY_ERROR}]);
    let mut reply = call.clone();
    reply["message"]["content"] = json!([{"type":"text","text":"The work waits for a reply."}]);
    reply["message"]["stopReason"] = json!("stop");
    for (id, mut record) in [("refused-call", call), ("refusal", refusal), ("text-reply", reply)] {
        record["parentId"] = records.last().unwrap()["id"].clone();
        record["id"] = json!(id);
        records.push(record);
    }
    let text: String = records.iter().map(|record| format!("{record}\n")).collect();
    std::fs::write(path, text).unwrap();
}

#[tokio::test]
async fn daemon_restart_continues_a_goal_after_a_complete_turn_with_a_user_message() {
    let fixture = RealDaemonFixture::new();
    let provider = MockProvider::start(&fixture).await;
    let (mut server, _client, _session) =
        restart_after_a_complete_turn(&fixture, &provider, Some("Finish the work")).await;
    let (_request, context) = provider.request().await;
    let last = context["messages"].as_array().unwrap().last().unwrap();
    assert_eq!(last["role"], "user", "{context}");
    assert!(last.to_string().contains(GOAL_CONTINUATION), "{last}");
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn daemon_restart_sends_no_request_after_a_complete_turn_without_a_goal() {
    let fixture = RealDaemonFixture::new();
    let provider = MockProvider::start(&fixture).await;
    let (mut server, mut client, session) = restart_after_a_complete_turn(&fixture, &provider, None).await;
    wait_for_restored_worker(&mut client, &session).await;
    let request = tokio::time::timeout(Duration::from_secs(3), provider.request()).await;
    assert!(request.is_err(), "{:?}", request.map(|(_, context)| context));
    fixture.stop(&mut server).await;
}

/// A host shutdown also ends the detached jobs, which a restart of the daemon keeps. The session
/// must continue after the boot and hear that its job is lost, instead of waiting for it.
#[tokio::test]
async fn host_shutdown_reports_the_lost_job_to_the_reopened_session() {
    let fixture = RealDaemonFixture::new();
    let provider = MockProvider::start(&fixture).await;
    let entered = fixture.path("work/entered.txt");
    let code = format!(
        "import time\nopen({}, 'w').write('started')\ntime.sleep(600)",
        serde_json::to_string(&entered).unwrap()
    );
    let (mut server, mut client) = fixture.start().await;
    let session = start_controlled_session(&fixture, &mut client).await;
    daemon_rpc(&mut client, &session, json!({"type":"prompt","message":"Run the job."})).await;
    let (request, _) = provider.request().await;
    reply_with_tool(request, "pyrun-call", "pyrun_eval", json!({"code":code}), None).await;
    tokio::time::timeout(Duration::from_secs(20), async {
        while !entered.exists() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the job runs before the host stops");
    drop(client);
    fixture.stop(&mut server).await;
    let log = std::fs::read_to_string(fixture.path("daemon.log")).unwrap();
    assert!(log.contains("pi server: stopped: 1 of 1 sessions saved in "), "{log}");
    assert!(kill_fixture_processes(&fixture) > 0, "the job outlives the daemon");

    let (mut server, client) = fixture.start().await;
    let mut reported = String::new();
    while !reported.contains("Job runner process exited before terminal confirmation.") {
        let (request, context) = provider.request().await;
        reported = context.to_string();
        reply_with_tool(
            request,
            "resumed",
            "end_turn",
            json!({"reason":"noted"}),
            Some("Noted."),
        )
        .await;
    }
    assert!(reported.contains("Run the job."), "{reported}");
    drop(client);
    fixture.stop(&mut server).await;
}

/// A blocking call that never ends, such as a read from a stuck file system, must not keep the
/// daemon alive after it saved its sessions: a host shutdown would wait for it until SIGKILL.
#[tokio::test]
async fn daemon_stop_does_not_wait_for_a_blocking_call_that_never_ends() {
    let fixture = RealDaemonFixture::new();
    let (mut server, mut client) = fixture.start().await;
    let models = fixture.path("agent/models.json");
    std::fs::remove_file(&models).unwrap();
    let mode = rustix::fs::Mode::RUSR | rustix::fs::Mode::WUSR;
    rustix::fs::mkfifoat(rustix::fs::CWD, &models, mode).unwrap();
    client
        .get_mut()
        .write_all(b"{\"id\":\"logins\",\"type\":\"list_logins\"}\n")
        .await
        .unwrap();
    let _never_ending_read = wait_for_model_reader(&models).await;
    fixture.stop(&mut server).await;
}

/// SIGKILLs every process that was started with this fixture's home, as the end of a host does.
fn kill_fixture_processes(fixture: &RealDaemonFixture) -> usize {
    let home = format!("HOME={}", fixture.path("home").display());
    let started_here = |pid: &i32| {
        std::fs::read(format!("/proc/{pid}/environ"))
            .is_ok_and(|environ| environ.split(|byte| *byte == 0).any(|entry| entry == home.as_bytes()))
    };
    std::fs::read_dir("/proc")
        .unwrap()
        .filter_map(|entry| entry.ok()?.file_name().to_str()?.parse::<i32>().ok())
        .filter(started_here)
        .filter_map(rustix::process::Pid::from_raw)
        .filter(|pid| rustix::process::kill_process(*pid, rustix::process::Signal::KILL).is_ok())
        .count()
}
