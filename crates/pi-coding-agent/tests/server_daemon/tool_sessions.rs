//! Tool sessions stay out of every session listing once their worker has stopped.

use super::*;
use pi_coding_agent::core::session_control_db::{
    EnqueueStoredRuntimeMailboxMessageInput, PostSharedChannelMessageInput, RuntimeMailboxAddress, SessionMetadata,
    enqueue_stored_runtime_mailbox_message, list_active_session_metadata_by_id, notify_runtime_mailbox_recipient,
    post_shared_channel_message,
};
use pi_coding_agent::core::session_directory::{SessionDirectoryOptions, list_sessions};
use pi_coding_agent::core::session_manager::SessionManager;
use serde_json::json;

/// Runs one model turn so the transcript persists, then stops the worker.
async fn start_prompt_and_stop(
    fixture: &RealDaemonFixture,
    client: &mut tokio::io::BufReader<UnixStream>,
    provider: &MockProvider,
    name: &str,
    tool_session: bool,
) -> SessionMetadata {
    let request = json!({"id":name,"type":"start_session","cwd":fixture.path("work"),"toolSession":tool_session});
    let session = daemon_data(daemon_request(client, request).await)["session"].clone();
    let attach = json!({"id":"attach","type":"attach_session","sessionId":session["sessionId"],"mode":"control"});
    daemon_data(daemon_request(client, attach).await);
    worker_rpc(client, &session, json!({"type":"prompt","message":"Run a tool"})).await;
    let (stream, _) = provider.request().await;
    reply_with_tool(stream, "done", "end_turn", json!({"reason":"done"}), Some("Done.")).await;
    daemon_event(client, |frame| frame["event"]["type"] == "agent_settled").await;
    let stop = json!({
        "id":format!("stop-{name}"),"type":"stop_session","sessionId":session["sessionId"],
        "runtimeInstanceId":session["runtimeInstanceId"]
    });
    daemon_data(daemon_request(client, stop).await);
    let id = session["sessionId"].as_str().unwrap();
    // Exact-ID lookups still find a tool session, so attach and attestation keep working.
    let mut rows = list_active_session_metadata_by_id(&fixture.db(), &id.into()).unwrap();
    assert_eq!(rows.len(), 1, "{name} has one metadata row");
    rows.remove(0)
}

async fn listed_server_ids(client: &mut tokio::io::BufReader<UnixStream>, expected: &str) -> Vec<String> {
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let data = daemon_data(daemon_request(client, json!({"id":"list","type":"list_sessions"})).await);
            let ids = data["sessions"]
                .as_array()
                .unwrap()
                .iter()
                .map(|session| session["sessionId"].as_str().unwrap().to_owned())
                .collect::<Vec<_>>();
            if ids.iter().any(|id| id == expected) {
                return ids;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("the normal session is listed")
}

fn directory_ids(fixture: &RealDaemonFixture, include_subagents: bool) -> Vec<String> {
    let options = SessionDirectoryOptions {
        include_ended: Some(true),
        include_subagents: Some(include_subagents),
        ..SessionDirectoryOptions::default()
    };
    list_sessions(&fixture.db(), &options)
        .unwrap()
        .into_iter()
        .map(|entry| entry.session_id.to_utf8_lossy())
        .collect()
}

fn session_manager_ids(fixture: &RealDaemonFixture, session: &SessionMetadata) -> Vec<String> {
    let path = std::path::PathBuf::from(session.session_path.to_utf8_lossy());
    let session_dir: pi_js_compat::js_json::JsString = path.parent().unwrap().to_str().unwrap().into();
    SessionManager::list(&session.cwd, Some(&session_dir), None, Some(&fixture.db()))
        .unwrap()
        .into_iter()
        .map(|info| info.id.to_utf8_lossy())
        .collect()
}

fn assert_only_normal_listed(ids: &[String], normal: &SessionMetadata, tool: &SessionMetadata, listing: &str) {
    assert!(
        ids.contains(&normal.id.to_utf8_lossy()),
        "{listing} lists the normal session: {ids:?}"
    );
    assert!(
        !ids.contains(&tool.id.to_utf8_lossy()),
        "{listing} hides the tool session: {ids:?}"
    );
}

#[tokio::test]
async fn a_stopped_tool_session_stays_out_of_listings_after_a_daemon_restart() {
    let fixture = RealDaemonFixture::new();
    let provider = MockProvider::start(&fixture).await;
    let (mut server, mut client) = fixture.start().await;
    let normal = start_prompt_and_stop(&fixture, &mut client, &provider, "normal", false).await;
    let tool = start_prompt_and_stop(&fixture, &mut client, &provider, "tool", true).await;

    let ids = listed_server_ids(&mut client, &normal.id.to_utf8_lossy()).await;
    assert_only_normal_listed(&ids, &normal, &tool, "server list_sessions");
    assert_only_normal_listed(&directory_ids(&fixture, false), &normal, &tool, "session directory");
    assert_only_normal_listed(
        &directory_ids(&fixture, true),
        &normal,
        &tool,
        "directory with sub-agents",
    );
    assert_only_normal_listed(
        &session_manager_ids(&fixture, &normal),
        &normal,
        &tool,
        "SessionManager::list",
    );

    drop(client);
    fixture.stop(&mut server).await;
    let (mut server, mut client) = fixture.start().await;
    let ids = listed_server_ids(&mut client, &normal.id.to_utf8_lossy()).await;
    assert_only_normal_listed(&ids, &normal, &tool, "server list_sessions after restart");
    drop(client);
    fixture.stop(&mut server).await;
}

/// Mail and a channel post for `session_id`, then the signal a sender uses to wake an idle recipient.
fn wake_with_mail_and_channel_post(fixture: &RealDaemonFixture, session_id: &str) {
    let recipient = RuntimeMailboxAddress {
        session_id: session_id.into(),
        agent_id: None,
    };
    let mail: EnqueueStoredRuntimeMailboxMessageInput = serde_json::from_value(json!({
        "kind":"reply","recipient":{"sessionId":session_id,"agentId":null},
        "sender":{"sessionId":"sender","agentId":null},
        "storeRef":{"sessionPath":"/sender.jsonl","messageId":"job-done"},
        "message":{"id":"job-done","kind":"reply","status":"pending","fromAgentId":"main","toAgentId":"main",
            "body":"Background job finished","createdAt":pi_coding_agent::utils::iso_time::now_iso_string()}
    }))
    .unwrap();
    enqueue_stored_runtime_mailbox_message(fixture.db(), &mail).unwrap();
    let post = PostSharedChannelMessageInput {
        sender: RuntimeMailboxAddress {
            session_id: "sender".into(),
            agent_id: None,
        },
        body: "restart after build".into(),
    };
    post_shared_channel_message(fixture.db(), &post).unwrap();
    notify_runtime_mailbox_recipient(fixture.db(), &recipient).unwrap();
}

#[tokio::test]
async fn a_tool_session_worker_ignores_mailbox_and_channel_wakes() {
    let fixture = RealDaemonFixture::new();
    let provider = MockProvider::start(&fixture).await;
    std::fs::write(fixture.path("work/note.txt"), "tool output\n").unwrap();
    let (mut server, mut client) = fixture.start().await;
    let request = json!({"id":"tool","type":"start_session","cwd":fixture.path("work"),"toolSession":true});
    let tool = daemon_data(daemon_request(&mut client, request).await)["session"].clone();
    let attach = json!({"id":"attach","type":"attach_session","sessionId":tool["sessionId"],"mode":"control"});
    daemon_data(daemon_request(&mut client, attach).await);

    wake_with_mail_and_channel_post(&fixture, tool["sessionId"].as_str().unwrap());
    let model_request = tokio::time::timeout(Duration::from_secs(5), provider.listener.accept()).await;
    assert!(model_request.is_err(), "a tool session started a model turn");

    let call = json!({"type":"call_tool","toolName":"read","params":{"path":fixture.path("work/note.txt")}});
    let result = worker_rpc(&mut client, &tool, call).await;
    assert_eq!(result["result"]["content"][0]["text"], "tool output\n", "{result}");
    drop(client);
    fixture.stop(&mut server).await;
}

async fn start_tool_session(
    fixture: &RealDaemonFixture,
    client: &mut tokio::io::BufReader<UnixStream>,
    name: &str,
) -> serde_json::Value {
    let request = json!({"id":name,"type":"start_session","cwd":fixture.path("work"),"toolSession":true});
    daemon_data(daemon_request(client, request).await)["session"].clone()
}

fn stored_tool_caller(fixture: &RealDaemonFixture, session_id: &str) -> Option<String> {
    let connection = rusqlite::Connection::open(fixture.db().to_utf8_lossy()).unwrap();
    connection
        .query_row(
            "SELECT tool_caller FROM session_metadata WHERE id = ?",
            [session_id],
            |row| row.get(0),
        )
        .unwrap()
}

/// The caller is stored so the tool session's detached jobs can mail it when they finish.
#[tokio::test]
async fn a_tool_session_stores_its_caller_and_refuses_a_malformed_one() {
    let fixture = RealDaemonFixture::new();
    let (mut server, mut client) = fixture.start().await;
    let malformed = [
        json!({"hostId":"laptop","sessionId":"a/b","agentId":"main"}),
        json!({"hostId":"","sessionId":"caller","agentId":"main"}),
        json!({"hostId":"laptop","sessionId":"caller"}),
    ];
    for caller in malformed {
        let request =
            json!({"id":"bad","type":"start_session","cwd":fixture.path("work"),"toolSession":true,"caller":caller});
        let reply = daemon_request(&mut client, request).await;
        assert_eq!(reply["error"]["code"], "invalid_request", "{caller}: {reply}");
    }
    let caller = json!({"hostId":"laptop","sessionId":"caller","agentId":"main"});
    let request =
        json!({"id":"good","type":"start_session","cwd":fixture.path("work"),"toolSession":true,"caller":caller});
    let session = daemon_data(daemon_request(&mut client, request).await)["session"].clone();
    let session_id = session["sessionId"].as_str().unwrap();
    assert_eq!(
        stored_tool_caller(&fixture, session_id).as_deref(),
        Some("pi-host://laptop/caller/main")
    );
    drop(client);
    fixture.stop(&mut server).await;
}

/// A tool session started for the remote agent `laptop/caller/main`, attached in control mode.
async fn start_called_tool_session(
    fixture: &RealDaemonFixture,
    client: &mut tokio::io::BufReader<UnixStream>,
) -> serde_json::Value {
    let caller = json!({"hostId":"laptop","sessionId":"caller","agentId":"main"});
    let request =
        json!({"id":"tool","type":"start_session","cwd":fixture.path("work"),"toolSession":true,"caller":caller});
    let session = daemon_data(daemon_request(client, request).await)["session"].clone();
    let attach = json!({"id":"attach","type":"attach_session","sessionId":session["sessionId"],"mode":"control"});
    daemon_data(daemon_request(client, attach).await);
    session
}

#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore = "requires pyrun-jsonl and sole use of the sandbox network namespace's abstract attestation socket"]
async fn pyrun_is_attested_to_its_session() {
    let fixture = RealDaemonFixture::new();
    let (mut server, mut client) = fixture.start().await;
    let tool = start_called_tool_session(&fixture, &mut client).await;
    let start = json!({"id":"main","type":"start_session","cwd":fixture.path("work")});
    let main = daemon_data(daemon_request(&mut client, start).await)["session"].clone();
    let attach = json!({"id":"attach","type":"attach_session","sessionId":main["sessionId"],"mode":"control"});
    daemon_data(daemon_request(&mut client, attach).await);
    for session in [&tool, &main] {
        assert_pyrun_is_attested(&mut client, session).await;
    }
    drop(client);
    fixture.stop(&mut server).await;
}

/// The Python process of a call is attested to `session`.
#[cfg(target_os = "linux")]
async fn assert_pyrun_is_attested(client: &mut tokio::io::BufReader<UnixStream>, session: &serde_json::Value) {
    let code = r#"import socket
pid = os.getpid()
start = int(Path('/proc/self/stat').read_text().rsplit(')', 1)[1].split()[19])
with socket.socket(socket.AF_UNIX) as s:
    s.connect('\0pi-attest-' + str(os.getuid()))
    s.sendall((json.dumps(dict(pid=pid, startTime=start)) + '\n').encode())
    reply = json.loads(s.makefile().readline())
print('identity:', pid, reply.get('sessionId'), reply['status'])"#;
    let call = json!({"type":"call_tool","toolName":"pyrun_eval","params":{"code":code}});
    let result = worker_rpc(client, session, call).await;
    let text = result["result"]["content"][0]["text"].as_str().unwrap();
    let identity = text.lines().find(|line| line.starts_with("identity:")).unwrap_or(text);
    assert!(
        identity.ends_with(&format!(" {} known", session["sessionId"].as_str().unwrap())),
        "{identity}"
    );
}

/// A `host=` call runs in a tool session: a process that it leaves behind continues there too.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_process_that_outlives_its_tool_session_call_continues() {
    let fixture = RealDaemonFixture::new();
    let (mut server, mut client) = fixture.start().await;
    let tool = start_called_tool_session(&fixture, &mut client).await;
    let output = fixture.path("work/outlived");
    let code = format!(
        "cli.command('/bin/sh', '-c', 'sleep 2; echo done > {}').spawn()",
        output.display()
    );
    let call = json!({"type":"call_tool","toolName":"pyrun_eval","params":{"code":code}});
    let result = worker_rpc(&mut client, &tool, call).await;
    assert!(!output.exists(), "the call waited for the process: {result}");
    let written = tokio::time::timeout(Duration::from_secs(10), async {
        while !output.exists() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    });
    assert!(written.await.is_ok(), "the process ended with its call: {result}");
    drop(client);
    fixture.stop(&mut server).await;
}

/// Python that marks `started`, runs past any short auto-detach delay, then prints `remote-pyrun-done`.
fn slow_pyrun_code(started: &Path) -> String {
    let started = serde_json::to_string(started).unwrap();
    format!("import time\nopen({started}, 'w').write('started')\ntime.sleep(3)\nprint('remote-pyrun-done')")
}

async fn wait_for_start(started: &Path) {
    tokio::time::timeout(Duration::from_secs(30), async {
        while !started.exists() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the Pyrun code started");
}

fn worker_frame(session: &serde_json::Value, id: &str, command: serde_json::Value) -> serde_json::Value {
    json!({
        "id":id,"type":"session_rpc","sessionId":session["sessionId"],
        "runtimeInstanceId":session["runtimeInstanceId"],"command":command,
    })
}

/// The background-job output path named by a "moved to background" Pyrun result.
fn background_output_path(result: &serde_json::Value) -> String {
    let text = result["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("Pyrun evaluation moved to background as job"), "{text}");
    let (_, path) = text.split_once("Output will be written to ").unwrap();
    path.split_once(". ").unwrap().0.to_owned()
}

/// Waits for the remote-job notice queued for the caller host.
async fn caller_notice(fixture: &RealDaemonFixture) -> String {
    use pi_coding_agent::core::host_relay_store::next_relay_mailbox;
    let relayed = tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            if let Some(relayed) = next_relay_mailbox(&fixture.db(), &"laptop".into(), None).unwrap() {
                return relayed;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("the finished job mails the caller host");
    relayed.data.get("body").unwrap().as_string().unwrap().to_utf8_lossy()
}

/// Waits for the caller's notice, then checks the job's output file.
async fn assert_caller_notice_and_output(fixture: &RealDaemonFixture, output_path: &str) {
    let body = caller_notice(fixture).await;
    assert!(body.contains("finished (completed)"), "{body}");
    assert!(body.contains(&format!("Output: {output_path} on ")), "{body}");
    let output = std::fs::read_to_string(output_path).unwrap();
    assert!(output.contains("remote-pyrun-done"), "{output}");
}

/// A host= pyrun_eval still running at the worker's auto-detach delay becomes a background job.
#[tokio::test]
async fn a_remote_pyrun_call_auto_detaches_and_its_job_mails_the_caller() {
    let fixture = RealDaemonFixture::new();
    let mut server = fixture
        .server_command()
        .env("PI_HEADLESS_TOOL_AUTO_DETACH_MS", "500")
        .spawn()
        .unwrap();
    let socket = connect_to_starting_daemon(&mut server, &fixture.path("runtime/pi/server.sock")).await;
    let mut client = tokio::io::BufReader::new(socket);
    let tool = start_called_tool_session(&fixture, &mut client).await;
    let code = slow_pyrun_code(&fixture.path("work/started"));
    let call = json!({"type":"call_tool","toolName":"pyrun_eval","params":{"code":code}});
    let result = worker_rpc(&mut client, &tool, call).await;
    let output_path = background_output_path(&result);
    assert_caller_notice_and_output(&fixture, &output_path).await;
    drop(client);
    fixture.stop(&mut server).await;
}

/// A host= bash job names the server host ID, which the detached bash runner must inherit, in
/// its notice to the caller; with a host ID that differs from the hostname, `host=` must route to it.
#[tokio::test]
async fn a_remote_bash_job_notice_names_the_server_host_id() {
    let fixture = RealDaemonFixture::new();
    let mut server = fixture
        .server_command()
        .env("PI_SERVER_HOST_ID", "tool-session-spoke")
        .env("PI_HEADLESS_TOOL_AUTO_DETACH_MS", "500")
        .spawn()
        .unwrap();
    let socket = connect_to_starting_daemon(&mut server, &fixture.path("runtime/pi/server.sock")).await;
    let mut client = tokio::io::BufReader::new(socket);
    let tool = start_called_tool_session(&fixture, &mut client).await;
    let call = json!({"type":"call_tool","toolName":"bash","params":{"command":"sleep 3; echo remote-bash-done"}});
    let result = worker_rpc(&mut client, &tool, call).await;
    let text = result["result"]["content"][0]["text"].as_str().unwrap().to_owned();
    assert!(text.contains("Command moved to background as job"), "{text}");
    let relayed = tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            if let Some(relayed) =
                pi_coding_agent::core::host_relay_store::next_relay_mailbox(&fixture.db(), &"laptop".into(), None)
                    .unwrap()
            {
                return relayed;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("the finished job mails the caller host");
    let body = relayed.data.get("body").unwrap().as_string().unwrap().to_utf8_lossy();
    assert!(body.contains(" on tool-session-spoke finished (completed)."), "{body}");
    assert!(
        body.ends_with("on tool-session-spoke; read it with host=tool-session-spoke."),
        "{body}"
    );
    drop(client);
    fixture.stop(&mut server).await;
}

/// The caller's "move to background" reaches the worker as `detach_running_tool` during `call_tool`.
#[tokio::test]
async fn a_running_remote_pyrun_call_moves_to_the_background_on_request() {
    let fixture = RealDaemonFixture::new();
    let (mut server, mut client) = fixture.start().await;
    let tool = start_called_tool_session(&fixture, &mut client).await;
    let started = fixture.path("work/started");
    let call = json!({"type":"call_tool","toolName":"pyrun_eval","params":{"code":slow_pyrun_code(&started)}});
    let frame = worker_frame(&tool, "call", call);
    client
        .get_mut()
        .write_all(format!("{frame}\n").as_bytes())
        .await
        .unwrap();
    wait_for_start(&started).await;
    let detach = worker_frame(&tool, "detach", json!({"type":"detach_running_tool"}));
    client
        .get_mut()
        .write_all(format!("{detach}\n").as_bytes())
        .await
        .unwrap();
    let detached = daemon_data(daemon_response(&mut client, &json!("detach")).await);
    assert_eq!(detached["response"]["data"]["detached"], true, "{detached}");
    let result = daemon_data(daemon_response(&mut client, &json!("call")).await);
    let output_path = background_output_path(&result["response"]["data"]);
    assert_caller_notice_and_output(&fixture, &output_path).await;
    drop(client);
    fixture.stop(&mut server).await;
}

/// The caller's connection ends during a call (its host sleeps, or the hub link drops). The reply has
/// no receiver then, so the call becomes a background job that mails its result to the caller.
#[tokio::test]
async fn a_running_remote_pyrun_call_moves_to_the_background_when_its_client_disconnects() {
    let fixture = RealDaemonFixture::new();
    let (mut server, mut client) = fixture.start().await;
    let tool = start_called_tool_session(&fixture, &mut client).await;
    let started = fixture.path("work/started");
    let call = json!({"type":"call_tool","toolName":"pyrun_eval","params":{"code":slow_pyrun_code(&started)}});
    let frame = worker_frame(&tool, "call", call);
    client
        .get_mut()
        .write_all(format!("{frame}\n").as_bytes())
        .await
        .unwrap();
    wait_for_start(&started).await;
    drop(client);
    let body = caller_notice(&fixture).await;
    assert!(body.contains("finished (completed)"), "{body}");
    let (_, output) = body.split_once("Output: ").unwrap();
    let (output_path, _) = output.split_once(" on ").unwrap();
    let output = std::fs::read_to_string(output_path).unwrap();
    assert!(output.contains("remote-pyrun-done"), "{output}");
    fixture.stop(&mut server).await;
}

/// Starts a slow remote Pyrun call, stops the daemon while it runs and returns the caller's notice.
async fn notice_after_daemon_stop(drop_client_first: bool) -> String {
    let fixture = RealDaemonFixture::new();
    let (mut server, mut client) = fixture.start().await;
    let tool = start_called_tool_session(&fixture, &mut client).await;
    let started = fixture.path("work/started");
    let call = json!({"type":"call_tool","toolName":"pyrun_eval","params":{"code":slow_pyrun_code(&started)}});
    let frame = worker_frame(&tool, "call", call);
    client
        .get_mut()
        .write_all(format!("{frame}\n").as_bytes())
        .await
        .unwrap();
    wait_for_start(&started).await;
    let client = (!drop_client_first).then_some(client);
    fixture.stop(&mut server).await;
    drop(client);
    let (mut server, _client) = fixture.start().await;
    let body = caller_notice(&fixture).await;
    fixture.stop(&mut server).await;
    body
}

/// The host that runs a remote call restarts its daemon: the call's job still mails its result.
#[tokio::test]
async fn a_running_remote_pyrun_call_mails_its_result_after_its_daemon_restarts() {
    let body = notice_after_daemon_stop(false).await;
    assert!(body.contains("finished (completed)"), "{body}");
}

/// Both hosts restart, as in a deploy: the caller's link ends just before the daemon stops.
#[tokio::test]
async fn a_remote_pyrun_call_mails_its_result_when_its_daemon_restarts_after_the_link_ends() {
    let body = notice_after_daemon_stop(true).await;
    assert!(body.contains("finished (completed)"), "{body}");
}

/// A live tool worker is not an abandoned empty session: the startup sweep of the next worker keeps its row.
#[tokio::test]
async fn a_running_tool_session_stays_live_and_keeps_its_row_when_another_worker_starts() {
    let fixture = RealDaemonFixture::new();
    let (mut server, mut client) = fixture.start().await;
    let first = start_tool_session(&fixture, &mut client, "first").await;
    assert_eq!(first["status"], "running", "{first}");
    let second = start_tool_session(&fixture, &mut client, "second").await;
    assert_eq!(second["status"], "running", "{second}");
    let first_id = first["sessionId"].as_str().unwrap();
    let rows = list_active_session_metadata_by_id(&fixture.db(), &first_id.into()).unwrap();
    assert_eq!(rows.len(), 1, "the first tool worker keeps its metadata row");
    drop(client);
    fixture.stop(&mut server).await;
}
