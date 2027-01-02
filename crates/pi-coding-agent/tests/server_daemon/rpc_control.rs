//! Session RPC policy, steering, compaction, and detach through a real daemon.

use super::*;
use serde_json::json;

#[tokio::test]
async fn native_gap_observer_rpc_policy() {
    let fixture = RealDaemonFixture::new();
    let (mut server, mut client) = fixture.start().await;
    let session = start_daemon_session(&fixture, &mut client).await;
    let attached = daemon_data(
        daemon_request(
            &mut client,
            json!({"id":"attach","type":"attach_session","sessionId":session["sessionId"],"mode":"observe"}),
        )
        .await,
    );
    assert_eq!(attached["runtimeInstanceId"], session["runtimeInstanceId"]);
    for command in [
        "get_state",
        "get_messages",
        "get_agents",
        "get_commands",
        "get_tree",
        "get_fork_messages",
        "get_entries",
        "get_last_assistant_text",
        "get_session_stats",
    ] {
        let response = daemon_rpc(&mut client, &session, json!({"type":command})).await;
        assert_eq!(response["response"]["success"], true, "{command}: {response}");
        assert_eq!(response["response"]["command"], command);
        assert!(
            response["response"].get("id").is_none(),
            "{command} leaked the worker request ID"
        );
    }
    for (command, code, message) in [
        (
            "set_model",
            "read_only",
            "Observer attachment cannot send this RPC command",
        ),
        (
            "update_compaction_summary",
            "read_only",
            "Observer attachment cannot send this RPC command",
        ),
        (
            "materialize_compaction_summary",
            "read_only",
            "Observer attachment cannot send this RPC command",
        ),
        (
            "abort_compaction_summary_materialization",
            "read_only",
            "Observer attachment cannot send this RPC command",
        ),
        (
            "new_session",
            "identity_change_rejected",
            "Identity-changing RPC commands are disabled in v1",
        ),
        (
            "switch_session",
            "identity_change_rejected",
            "Identity-changing RPC commands are disabled in v1",
        ),
        (
            "fork",
            "identity_change_rejected",
            "Identity-changing RPC commands are disabled in v1",
        ),
        (
            "clone",
            "identity_change_rejected",
            "Identity-changing RPC commands are disabled in v1",
        ),
    ] {
        let response = daemon_request(&mut client, json!({"id":"rpc","type":"session_rpc","sessionId":session["sessionId"],"runtimeInstanceId":session["runtimeInstanceId"],"command":{"type":command}})).await;
        assert_eq!(
            response,
            json!({"type":"response","id":"rpc","command":"session_rpc","success":false,"error":{"code":code,"message":message}})
        );
    }
    let detached = daemon_data(daemon_request(&mut client,json!({"id":"detach","type":"detach_session","sessionId":session["sessionId"],"runtimeInstanceId":session["runtimeInstanceId"]})).await);
    assert_eq!(detached, json!({"detached":true}));
    fixture.stop(&mut server).await;
}

#[cfg(target_os = "linux")]
fn daemon_peak_kib(server: &tokio::process::Child) -> u64 {
    let status = std::fs::read_to_string(format!("/proc/{}/status", server.id().unwrap())).unwrap();
    let peak = status.lines().find(|line| line.starts_with("VmHWM:")).unwrap();
    peak.split_whitespace().nth(1).unwrap().parse().unwrap()
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn large_message_replies_bound_daemon_peak_memory_on_attach_and_rpc() {
    const COUNT: usize = 262_144;
    // One parsed reply takes 19 MiB, and jemalloc copies the list while it grows (39 MiB in total).
    // A second parsed copy would exceed the limit.
    const LIMIT_KIB: u64 = 48 * 1024;
    let fixture = RealDaemonFixture::new();
    let path = fixture.seed_ended_session("large-reply");
    let mut text = std::fs::read_to_string(&path).unwrap();
    let mut values = vec![0; COUNT];
    values[COUNT - 1] = 7;
    let now = pi_coding_agent::utils::iso_time::now_iso_string();
    let entry = json!({"type":"message","id":"third","parentId":"second","timestamp":now,
        "message":{"role":"toolResult","toolCallId":"call","toolName":"plot","isError":false,
            "timestamp":pi_js_compat::date::date_parse_millis(&now).unwrap(),
            "content":[{"type":"text","text":"Done"}],"details":{"values":values}}});
    text.push_str(&format!("{entry}\n"));
    std::fs::write(path, text).unwrap();
    let (mut server, mut client) = fixture.start().await;
    let start = daemon_request(
        &mut client,
        json!({"id":"start","type":"start_session",
        "cwd":fixture.path("work"),"resumeSessionId":"large-reply"}),
    )
    .await;
    let session = &daemon_data(start)["session"];
    let before = daemon_peak_kib(&server);
    let attach = daemon_request(
        &mut client,
        json!({"id":"attach","type":"attach_session",
        "sessionId":session["sessionId"],"mode":"observe"}),
    )
    .await;
    let attached = daemon_peak_kib(&server).saturating_sub(before);
    let snapshot = &attach["data"]["snapshot"]["get_messages"]["messages"];
    let numbers = snapshot[2]["details"]["values"].as_array().unwrap();
    assert_eq!(numbers.len(), COUNT);
    assert_eq!(numbers[COUNT - 1], 7);
    let rpc = daemon_rpc(&mut client, session, json!({"type":"get_messages","id":"client-id"})).await;
    let queried = daemon_peak_kib(&server).saturating_sub(before);
    assert_eq!(rpc["response"]["id"], "client-id");
    assert_eq!(&rpc["response"]["data"]["messages"], snapshot);
    drop(client);
    fixture.stop(&mut server).await;
    eprintln!("daemon peak: attach +{attached} KiB, through RPC +{queried} KiB");
    assert!(attached < LIMIT_KIB, "attach exceeded {LIMIT_KIB} KiB");
    assert!(queried < LIMIT_KIB, "RPC exceeded {LIMIT_KIB} KiB");
}

#[tokio::test]
async fn server_control_forwards_compaction_summary_commands() {
    let fixture = RealDaemonFixture::new();
    let path = fixture.seed_ended_session("summary-edit");
    let now = pi_coding_agent::utils::iso_time::now_iso_string();
    let mut contents = std::fs::read_to_string(&path).unwrap();
    contents.push_str(&format!("{}\n", json!({"type":"compaction","id":"compact","parentId":"second","timestamp":now,"summary":"old summary","firstKeptEntryId":"first","tokensBefore":1000})));
    std::fs::write(&path, contents).unwrap();
    let (mut server, mut client) = fixture.start().await;
    let session = daemon_data(
        daemon_request(
            &mut client,
            json!({"id":"resume","type":"start_session","cwd":fixture.path("work"),"resumeSessionId":"summary-edit"}),
        )
        .await,
    )["session"]
        .clone();
    daemon_data(
        daemon_request(
            &mut client,
            json!({"id":"attach","type":"attach_session","sessionId":session["sessionId"],"mode":"control"}),
        )
        .await,
    );
    let reply = daemon_rpc(
        &mut client,
        &session,
        json!({"id":"save","type":"update_compaction_summary","entryId":"compact","summary":"updated via server"}),
    )
    .await;
    assert_eq!(
        reply["response"],
        json!({"id":"save","type":"response","command":"update_compaction_summary","success":true})
    );
    let reply = daemon_rpc(
        &mut client,
        &session,
        json!({"id":"load","type":"materialize_compaction_summary","entryId":"compact"}),
    )
    .await;
    assert_eq!(reply["response"]["success"], false);
    assert!(
        reply["response"]["error"]
            .as_str()
            .unwrap()
            .contains("no provider-native checkpoint"),
        "{reply}"
    );
    let reply = daemon_rpc(
        &mut client,
        &session,
        json!({"id":"abort","type":"abort_compaction_summary_materialization"}),
    )
    .await;
    assert_eq!(
        reply["response"],
        json!({"id":"abort","type":"response","command":"abort_compaction_summary_materialization","success":true})
    );
    assert!(std::fs::read_to_string(path).unwrap().contains("updated via server"));
    fixture.stop(&mut server).await;
}

pub(super) async fn start_controlled_session(
    fixture: &RealDaemonFixture,
    client: &mut tokio::io::BufReader<UnixStream>,
) -> serde_json::Value {
    let session = start_daemon_session(fixture, client).await;
    daemon_data(
        daemon_request(
            client,
            json!({"id":"attach","type":"attach_session","sessionId":session["sessionId"],"mode":"control"}),
        )
        .await,
    );
    session
}

pub(super) async fn daemon_rpc(
    client: &mut tokio::io::BufReader<UnixStream>,
    session: &serde_json::Value,
    command: serde_json::Value,
) -> serde_json::Value {
    daemon_data(
        daemon_request(
            client,
            serde_json::json!({
                "id":"rpc","type":"session_rpc","sessionId":session["sessionId"],
                "runtimeInstanceId":session["runtimeInstanceId"],"command":command,
            }),
        )
        .await,
    )
}

#[tokio::test]
async fn unselected_turn_publishes_final_result_without_an_attachment() {
    let fixture = RealDaemonFixture::new();
    let provider = MockProvider::start(&fixture).await;
    let (mut server, mut client) = fixture.start().await;
    let session = start_daemon_session(&fixture, &mut client).await;
    let id = &session["sessionId"];
    daemon_data(daemon_request(&mut client, json!({"id":"subscribe","type":"list_sessions"})).await);
    for expected in ["completed", "error"] {
        let prompt = json!({"id":"send","type":"send_session_message","sessionId":id,"message":"Run the check"});
        daemon_data(daemon_request(&mut client, prompt).await);
        let (mut stream, _) = provider.request().await;
        if expected == "completed" {
            reply_with_tool(stream, "done", "end_turn", json!({"reason":"done"}), Some("Checked.")).await;
        } else {
            let body = r#"{"error":{"message":"Invalid request"}}"#;
            let response = format!(
                "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(response.as_bytes()).await.unwrap();
        }
        let event = daemon_event(&mut client, |frame| {
            frame["type"] == "session_updated"
                && frame["session"]["sessionId"] == *id
                && frame["session"]["turn"]["outcome"].is_string()
        });
        let update = tokio::time::timeout(Duration::from_secs(12), event)
            .await
            .expect("settled update");
        assert_eq!(update["session"]["turn"]["busy"], false);
        assert_eq!(update["session"]["turn"]["outcome"], expected);
    }
    drop(client);
    fixture.stop(&mut server).await;
}

pub(super) struct MockProvider {
    pub(super) listener: tokio::net::TcpListener,
}

impl MockProvider {
    pub(super) async fn start(fixture: &RealDaemonFixture) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        fixture.write_local_model(listener.local_addr().unwrap().port());
        Self { listener }
    }

    pub(super) async fn request(&self) -> (tokio::net::TcpStream, serde_json::Value) {
        tokio::time::timeout(Duration::from_secs(20), async {
            let (stream, _) = self.listener.accept().await.unwrap();
            let mut reader = tokio::io::BufReader::new(stream);
            let mut length = None;
            loop {
                let mut line = String::new();
                assert_ne!(reader.read_line(&mut line).await.unwrap(), 0);
                if line == "\r\n" {
                    break;
                }
                if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = Some(value.trim().parse::<usize>().unwrap());
                }
            }
            let mut content = vec![0; length.expect("mock request length")];
            reader.read_exact(&mut content).await.unwrap();
            (reader.into_inner(), serde_json::from_slice(&content).unwrap())
        })
        .await
        .expect("local provider request")
    }
}

pub(super) async fn reply_with_tool(
    mut stream: tokio::net::TcpStream,
    id: &str,
    name: &str,
    arguments: serde_json::Value,
    text: Option<&str>,
) {
    let chunk = |delta, finish| json!({"id":"chatcmpl-fixture","object":"chat.completion.chunk","created":0,"model":"demo-model","choices":[{"index":0,"delta":delta,"finish_reason":finish}]});
    let first = chunk(json!({"role":"assistant","content":text}), serde_json::Value::Null);
    let tool = chunk(
        json!({"tool_calls":[{"index":0,"id":id,"type":"function","function":{"name":name,"arguments":arguments.to_string()}}]}),
        serde_json::Value::Null,
    );
    let finish = chunk(json!({}), json!("tool_calls"));
    let body = format!("data: {first}\n\ndata: {tool}\n\ndata: {finish}\n\ndata: [DONE]\n\n");
    let response = format!(
        "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(response.as_bytes()).await.unwrap();
}

pub(super) async fn worker_rpc(
    client: &mut tokio::io::BufReader<UnixStream>,
    session: &serde_json::Value,
    command: serde_json::Value,
) -> serde_json::Value {
    let response = daemon_rpc(client, session, command).await["response"].clone();
    assert_eq!(response["success"], true, "{response}");
    response["data"].clone()
}

pub(super) fn count_user_text(context: &serde_json::Value, text: &str) -> usize {
    context["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|message| message["role"] == "user" && message["content"].to_string().contains(text))
        .count()
}

pub(super) const CHILD_PROMPT: &str = "Keep investigating the other tables until released";

pub(super) async fn read_parallel_requests(provider: &MockProvider) -> (tokio::net::TcpStream, tokio::net::TcpStream) {
    let (first, first_context) = provider.request().await;
    let (second, second_context) = provider.request().await;
    let first_child = count_user_text(&first_context, CHILD_PROMPT) > 0;
    let second_child = count_user_text(&second_context, CHILD_PROMPT) > 0;
    assert_ne!(first_child, second_child, "expected one request from each session");
    if first_child { (second, first) } else { (first, second) }
}

pub(super) async fn spawn_parallel_worker(
    provider: &MockProvider,
    client: &mut tokio::io::BufReader<UnixStream>,
    session: &serde_json::Value,
) -> (tokio::net::TcpStream, tokio::net::TcpStream, serde_json::Value) {
    worker_rpc(
        client,
        session,
        json!({"type":"prompt","message":"Delegate a worker and let it run"}),
    )
    .await;
    let (request, _) = provider.request().await;
    reply_with_tool(
        request,
        "spawn-worker",
        "spawn_agent",
        json!({"prompt":CHILD_PROMPT,"context":"fresh","displayName":"Parallel table worker"}),
        None,
    )
    .await;
    let (parent, child) = read_parallel_requests(provider).await;
    let agents = worker_rpc(client, session, json!({"type":"get_agents"})).await;
    let agent = agents["agents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|agent| agent["displayName"] == "Parallel table worker")
        .unwrap()
        .clone();
    assert_eq!(agent["lifecycle"], "running");
    assert!(agent["transcript"]["sessionId"].is_string());
    (parent, child, agent)
}

pub(super) async fn steer_running_wait(
    provider: &MockProvider,
    client: &mut tokio::io::BufReader<UnixStream>,
    session: &serde_json::Value,
    parent: tokio::net::TcpStream,
    child: &serde_json::Value,
) -> tokio::net::TcpStream {
    reply_with_tool(parent, "active-wait", "wait_agent", json!({}), None).await;
    daemon_event(client, |event| {
        event["event"]["type"] == "tool_execution_start" && event["event"]["toolCallId"] == "active-wait"
    })
    .await;
    let state = worker_rpc(client, session, json!({"type":"get_state"})).await;
    assert_eq!(
        (state["isStreaming"].as_bool(), state["isCompacting"].as_bool()),
        (Some(true), Some(false))
    );
    let steer = "What happened to the other table workers?";
    worker_rpc(
        client,
        session,
        json!({"type":"prompt","message":steer,"streamingBehavior":"steer"}),
    )
    .await;
    let (request, context) = provider.request().await;
    assert_eq!(count_user_text(&context, steer), 1, "{context}");
    assert!(
        context.to_string().contains("Woken after supervisor steering."),
        "{context}"
    );
    let state = worker_rpc(client, session, json!({"type":"get_state"})).await;
    assert_eq!(state["pendingMessageCount"], 0);
    let agents = worker_rpc(client, session, json!({"type":"get_agents"})).await;
    let current = agents["agents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|agent| agent["id"] == child["id"])
        .unwrap();
    assert_eq!(current["lifecycle"], "running");
    assert_eq!(current["transcript"], child["transcript"]);
    let transcript = std::fs::read_to_string(session["sessionPath"].as_str().unwrap()).unwrap();
    let steered = transcript
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
        .filter(|entry| {
            entry["type"] == "message"
                && entry["message"]["role"] == "user"
                && entry["message"]["content"].to_string().contains(steer)
        })
        .count();
    assert_eq!(steered, 1);
    request
}

#[tokio::test]
async fn repin5_rpc_steering_wakes_real_wait_agent() {
    let fixture = RealDaemonFixture::new();
    let provider = MockProvider::start(&fixture).await;
    let (mut server, mut client) = fixture.start().await;
    let session = start_controlled_session(&fixture, &mut client).await;
    let (parent, child, agent) = spawn_parallel_worker(&provider, &mut client, &session).await;
    let steered = steer_running_wait(&provider, &mut client, &session, parent, &agent).await;
    reply_with_tool(
        steered,
        "done",
        "end_turn",
        json!({"reason":"steering delivered"}),
        Some("The other worker is still active."),
    )
    .await;
    daemon_event(&mut client, |frame| frame["event"]["type"] == "agent_settled").await;
    drop(child);
    drop(client);
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn restored_automatic_follow_up_reaches_a_waiting_parent_before_its_child_finishes() {
    const ALERT: &str = "[Project disk quota] Automatic message, not from the user.";
    let fixture = RealDaemonFixture::new();
    let provider = MockProvider::start(&fixture).await;
    let (mut server, mut client) = fixture.start().await;
    let session = start_controlled_session(&fixture, &mut client).await;
    let (parent, child, _) = spawn_parallel_worker(&provider, &mut client, &session).await;
    reply_with_tool(parent, "pending-wait", "wait_agent", json!({}), None).await;
    daemon_event(&mut client, |frame| {
        frame["event"]["toolCallId"] == "pending-wait" && frame["event"]["type"] == "tool_execution_start"
    })
    .await;
    // Before automatic daemon messages steered, this was the saved follow-up shape.
    worker_rpc(
        &mut client,
        &session,
        json!({"type":"follow_up","automatic":true,"message":ALERT}),
    )
    .await;
    let state = worker_rpc(&mut client, &session, json!({"type":"get_state"})).await;
    assert_eq!(state["pendingMessageCount"], 1);
    crash_fixture_worker(&fixture, &session);
    drop((child, client));
    fixture.stop(&mut server).await;

    let (mut server, mut client) = fixture.start().await;
    let restored = attach_restored_session(&mut client, &session).await;
    let (first, context) = provider.request().await;
    let (_other, context) = if count_user_text(&context, CHILD_PROMPT) == 0 {
        (None, context)
    } else {
        let (other, context) = provider.request().await;
        (Some(other), context)
    };
    assert_eq!(count_user_text(&context, ALERT), 1, "{context}");
    assert!(
        context.to_string().contains("Woken after supervisor steering."),
        "{context}"
    );
    let state = worker_rpc(&mut client, &restored, json!({"type":"get_state"})).await;
    assert_eq!(state["pendingMessageCount"], 0);
    drop((first, client));
    fixture.stop(&mut server).await;
}

pub(super) fn crash_fixture_worker(fixture: &RealDaemonFixture, session: &serde_json::Value) {
    use pi_coding_agent::core::session_control_db::{RuntimeMailboxAddress, read_runtime_mailbox_listener};
    use rustix::process::{Pid, Signal, kill_process};
    let address = RuntimeMailboxAddress {
        agent_id: None,
        session_id: session["sessionId"].as_str().unwrap().into(),
    };
    let listener = read_runtime_mailbox_listener(fixture.db(), &address)
        .unwrap()
        .expect("fixture worker listener");
    assert_eq!(listener.session_path.as_deref(), session["sessionPath"].as_str());
    let pid = Pid::from_raw(i32::try_from(listener.pid).unwrap()).unwrap();
    kill_process(pid, Signal::KILL).unwrap();
}

pub(super) async fn attach_restored_session(
    client: &mut tokio::io::BufReader<UnixStream>,
    original: &serde_json::Value,
) -> serde_json::Value {
    let restored = tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let sessions =
                daemon_data(daemon_request(client, json!({"id":"restored-list","type":"list_sessions"})).await);
            if let Some(session) = sessions["sessions"].as_array().unwrap().iter().find(|session| {
                session["sessionId"] == original["sessionId"]
                    && session["owner"] == "server"
                    && session["runtimeInstanceId"] != original["runtimeInstanceId"]
            }) {
                break session.clone();
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("daemon reopened the crashed worker");
    daemon_data(
        daemon_request(
            client,
            json!({"id":"attach-restored","type":"attach_session","sessionId":restored["sessionId"],"mode":"control"}),
        )
        .await,
    );
    restored
}

pub(super) async fn compact_interrupted_parent(
    provider: &MockProvider,
    client: &mut tokio::io::BufReader<UnixStream>,
    session: &serde_json::Value,
) -> tokio::net::TcpStream {
    let command = json!({"id":"compact-parent","type":"session_rpc","sessionId":session["sessionId"],"runtimeInstanceId":session["runtimeInstanceId"],"command":{"type":"compact"}});
    client
        .get_mut()
        .write_all(format!("{command}\n").as_bytes())
        .await
        .unwrap();
    let (mut stream, summary_request) = provider.request().await;
    assert!(
        summary_request.to_string().contains("Record the completed table audit"),
        "{summary_request}"
    );
    let summary = "Earlier table audit completed; the parallel worker remains active.";
    let chunk = json!({"id":"compaction-fixture","object":"chat.completion.chunk","created":0,"model":"demo-model","choices":[{"index":0,"delta":{"role":"assistant","content":summary},"finish_reason":"stop"}]});
    let body = format!("data: {chunk}\n\ndata: [DONE]\n\n");
    let response = format!(
        "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(response.as_bytes()).await.unwrap();
    drop(stream);
    let (parent, resumed) = provider.request().await;
    assert!(resumed.to_string().contains(summary), "{resumed}");
    parent
}

#[tokio::test]
async fn repin5_rpc_steering_wakes_post_compaction_wait_with_restored_live_child() {
    let fixture = RealDaemonFixture::new();
    let provider = MockProvider::start(&fixture).await;
    let settings_path = fixture.path("agent/settings.json");
    let mut settings: serde_json::Value = serde_json::from_slice(&std::fs::read(&settings_path).unwrap()).unwrap();
    settings["compaction"] = json!({"enabled":true,"keepRecentMessages":3,"reserveTokens":16384});
    std::fs::write(settings_path, settings.to_string()).unwrap();
    let (mut server, mut client) = fixture.start().await;
    let session = start_controlled_session(&fixture, &mut client).await;
    worker_rpc(
        &mut client,
        &session,
        json!({"type":"set_session_name","name":"Compaction steering regression"}),
    )
    .await;
    worker_rpc(
        &mut client,
        &session,
        json!({"type":"prompt","message":"Record the completed table audit"}),
    )
    .await;
    let (audit, _) = provider.request().await;
    reply_with_tool(
        audit,
        "audit-done",
        "end_turn",
        json!({"reason":"audit complete"}),
        Some("Earlier table audit finished."),
    )
    .await;
    daemon_event(&mut client, |frame| frame["event"]["type"] == "agent_settled").await;
    let (parent, child, original_agent) = spawn_parallel_worker(&provider, &mut client, &session).await;
    crash_fixture_worker(&fixture, &session);
    drop((parent, child, client));
    fixture.stop(&mut server).await;

    let (mut server, mut client) = fixture.start().await;
    let restored = attach_restored_session(&mut client, &session).await;
    let (before_compaction, child) = read_parallel_requests(&provider).await;
    let parent = compact_interrupted_parent(&provider, &mut client, &restored).await;
    drop(before_compaction);
    let steered = steer_running_wait(&provider, &mut client, &restored, parent, &original_agent).await;
    reply_with_tool(
        steered,
        "steering-done",
        "end_turn",
        json!({"reason":"steering delivered"}),
        Some("The parallel worker remains active."),
    )
    .await;
    let compact = daemon_event(&mut client, |frame| {
        frame["type"] == "response" && frame["id"] == "compact-parent"
    })
    .await;
    assert_eq!(compact["data"]["response"]["success"], true, "{compact}");
    drop((child, client));
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn repin5_server_attach_retains_line_separators_and_hidden_name_reminder() {
    let fixture = RealDaemonFixture::new();
    let provider = MockProvider::start(&fixture).await;
    let (mut server, mut client) = fixture.start().await;
    let session = start_controlled_session(&fixture, &mut client).await;
    let prompt = format!(
        "Summarize this log:\n{}end of log",
        "build step ok\u{2028}".repeat(600_000)
    );
    // The prompt is over the compaction threshold, and the mock provider answers one request.
    worker_rpc(
        &mut client,
        &session,
        json!({"type":"set_auto_compaction","enabled":false}),
    )
    .await;
    worker_rpc(&mut client, &session, json!({"type":"prompt","message":prompt})).await;
    let (request, context) = provider.request().await;
    assert_eq!(count_user_text(&context, "end of log"), 1);
    let reply = "Every step passed.\u{2028}\u{2029}No failures.";
    reply_with_tool(request, "reply-done", "end_turn", json!({"reason":"done"}), Some(reply)).await;
    let event = daemon_event(&mut client, |frame| {
        frame["event"]["type"] == "message_end" && frame["event"]["message"]["role"] == "assistant"
    })
    .await;
    assert!(event["event"]["message"].to_string().contains(reply));
    daemon_event(&mut client, |frame| frame["event"]["type"] == "agent_settled").await;
    let state = worker_rpc(&mut client, &session, json!({"type":"get_state"})).await;
    assert_eq!(state["isStreaming"], false);
    assert_eq!(state["messageCount"], 4);
    let mut observer = tokio::io::BufReader::new(
        UnixStream::connect(fixture.path("runtime/pi/server.sock"))
            .await
            .unwrap(),
    );
    let data = daemon_data(
        daemon_request(
            &mut observer,
            json!({"id":"observer","type":"attach_session","sessionId":session["sessionId"],"mode":"observe"}),
        )
        .await,
    );
    assert_eq!(data["mode"], "observe");
    let messages = &data["snapshot"]["get_messages"]["messages"];
    assert_eq!(messages.as_array().unwrap().len(), 4);
    let serialized_prompt = serde_json::to_string(&prompt).unwrap();
    assert!(messages.to_string().contains(&serialized_prompt));
    assert!(messages.to_string().contains(reply));
    assert_eq!(messages[1]["customType"], "session-name-reminder");
    assert_eq!(messages[1]["display"], false);
    drop((observer, client));
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn repin5_rpc_detach_reports_a_real_background_job_at_first_appearance() {
    let fixture = RealDaemonFixture::new();
    let provider = MockProvider::start(&fixture).await;
    let (mut server, mut client) = fixture.start().await;
    let session = start_controlled_session(&fixture, &mut client).await;
    let idle = worker_rpc(&mut client, &session, json!({"type":"detach_running_tool"})).await;
    assert_eq!(idle["detached"], false);
    let mut observer = tokio::io::BufReader::new(
        UnixStream::connect(fixture.path("runtime/pi/server.sock"))
            .await
            .unwrap(),
    );
    daemon_data(
        daemon_request(
            &mut observer,
            json!({"id":"observe-job","type":"attach_session","sessionId":session["sessionId"],"mode":"observe"}),
        )
        .await,
    );
    worker_rpc(
        &mut client,
        &session,
        json!({"type":"prompt","message":"Run the long command"}),
    )
    .await;
    let (request, _) = provider.request().await;
    let command = "touch job-started; i=0; while [ \"$i\" -lt 300 ] && [ ! -f release-detached ]; do sleep 0.1; i=$((i+1)); done; printf detached-output";
    reply_with_tool(
        request,
        "bash-detach",
        "bash",
        json!({"command":command,"name":"wait for release"}),
        None,
    )
    .await;
    tokio::time::timeout(Duration::from_secs(10), async {
        while !fixture.path("work/job-started").exists() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("Bash payload started");
    let detached = worker_rpc(&mut client, &session, json!({"type":"detach_running_tool"})).await;
    assert_eq!(detached["detached"], true);
    let created = daemon_event(&mut observer, |frame| {
        frame["event"]["type"] == "agent_updated" && frame["event"]["agent"]["agentType"] == "background"
    })
    .await;
    assert_eq!(created["event"]["agent"]["lifecycle"], "running");
    assert_eq!(created["event"]["agent"]["displayName"], "wait for release");
    let (parent, context) = provider.request().await;
    let tool_results: Vec<_> = context["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|message| message["role"] == "tool")
        .collect();
    assert_eq!(tool_results.len(), 1);
    assert!(
        tool_results[0]["content"]
            .to_string()
            .contains("Command moved to background as job")
    );
    reply_with_tool(
        parent,
        "detach-done",
        "end_turn",
        json!({"reason":"background job started"}),
        Some("The command is running in the background."),
    )
    .await;
    daemon_event(&mut client, |frame| frame["event"]["type"] == "agent_settled").await;
    std::fs::write(fixture.path("work/release-detached"), "").unwrap();
    let agent_id = created["event"]["agent"]["id"].as_str().unwrap();
    let session_path = session["sessionPath"].as_str().unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let snapshot =
                pi_coding_agent::core::session_control_db::read_multi_agent_agent(fixture.db(), session_path, agent_id)
                    .unwrap()
                    .unwrap();
            if snapshot.lifecycle == pi_coding_agent::core::multi_agent_store::AgentLifecycle::Completed {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("detached Bash job completed");
    drop((observer, client));
    fixture.stop(&mut server).await;
}
