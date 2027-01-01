//! Idle main-session unload, wake on delivery, keep-open flag, and prompt-cache prefix.

use super::*;
use serde_json::json;

#[path = "scheduled_resume.rs"]
mod scheduled_resume;

const CHILD_PROMPT: &str = "Keep investigating the other tables until released";
const SCHEDULED_WAKE_PROMPT: &str = "Check the tables after the scheduled wake";
const MAIL_DURING_STOP: &str = "Mail during the stop";
const WARM_SUMMARY: &str = "warm summary";

#[derive(Clone, Copy)]
enum WarmSeed {
    Fresh,
    Due,
    NearExpiry,
}

fn start_with_idle(fixture: &RealDaemonFixture, idle_ms: u64) -> tokio::process::Command {
    let mut command = fixture.server_command();
    command.env("PI_SERVER_IDLE_UNLOAD_MS", idle_ms.to_string());
    command
}

async fn start_fixture_with_idle(
    fixture: &RealDaemonFixture,
    idle_ms: u64,
) -> (tokio::process::Child, tokio::io::BufReader<UnixStream>) {
    let mut server = start_with_idle(fixture, idle_ms).spawn().unwrap();
    let socket = fixture.path("runtime/pi/server.sock");
    let client = tokio::io::BufReader::new(connect_to_starting_daemon(&mut server, &socket).await);
    (server, client)
}

async fn session_summary(client: &mut tokio::io::BufReader<UnixStream>, session_id: &str) -> Option<serde_json::Value> {
    let listed =
        daemon_data(daemon_request(client, json!({"id":"list","type":"list_sessions","includeEnded":true})).await);
    listed["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|session| session["sessionId"] == session_id)
        .cloned()
}

async fn wait_session_ended(client: &mut tokio::io::BufReader<UnixStream>, session_id: &str) {
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            if let Some(session) = session_summary(client, session_id).await
                && session["owner"] != "server"
                && session["status"] == "ended"
            {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("session unloaded after idle");
}

async fn wait_session_running(client: &mut tokio::io::BufReader<UnixStream>, session_id: &str) {
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            if let Some(session) = session_summary(client, session_id).await
                && session["owner"] == "server"
            {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("session running");
}

fn system_prefix(context: &serde_json::Value) -> String {
    let system = context["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|message| message["role"] == "system")
        .cloned();
    serde_json::to_string(&json!({"system": system, "tools": context["tools"]})).unwrap()
}

async fn start_resumed(fixture: &RealDaemonFixture, client: &mut tokio::io::BufReader<UnixStream>, id: &str) {
    fixture.seed_ended_session(id);
    daemon_data(
        daemon_request(
            client,
            json!({"id":"resume","type":"start_session","cwd":fixture.path("work"),"resumeSessionId":id}),
        )
        .await,
    );
}

async fn attach_control(client: &mut tokio::io::BufReader<UnixStream>, session: &serde_json::Value) {
    daemon_data(
        daemon_request(
            client,
            json!({"id":"attach","type":"attach_session","sessionId":session["sessionId"],"mode":"control"}),
        )
        .await,
    );
}

/// Runs one real turn in another daemon and returns the records it saved. A restored session must
/// rebuild the request prefix of that turn before it may start an early summary.
async fn records_of_real_turn(fixture: &RealDaemonFixture, provider: &MockProvider) -> Vec<serde_json::Value> {
    let id = "prefix-turn";
    let path = fixture.seed_ended_session(id);
    let (mut server, mut client) = start_fixture_with_idle(fixture, 60_000).await;
    let session = resume_saved(fixture, &mut client, id).await;
    attach_control(&mut client, &session).await;
    worker_rpc(
        &mut client,
        &session,
        json!({"type":"prompt","message":"warm the cache"}),
    )
    .await;
    let (stream, _) = provider.request().await;
    reply_with_tool(stream, "end", "end_turn", json!({"reason":"warm"}), Some("warm")).await;
    daemon_event(&mut client, |frame| frame["event"]["type"] == "agent_settled").await;
    drop(client);
    fixture.stop(&mut server).await;
    let saved = std::fs::read_to_string(path).unwrap();
    saved.lines().map(|line| serde_json::from_str(line).unwrap()).collect()
}

async fn seed_warm_session(
    fixture: &RealDaemonFixture,
    provider: &MockProvider,
    id: &str,
    seed: WarmSeed,
) -> std::path::PathBuf {
    let models = fixture.path("agent/models.json");
    let mut config: serde_json::Value = serde_json::from_slice(&std::fs::read(&models).unwrap()).unwrap();
    config["providers"]["demo"]["models"][0]["contextWindow"] = json!(1_000_000);
    std::fs::write(models, config.to_string()).unwrap();
    let real_turn = records_of_real_turn(fixture, provider).await;
    let path = fixture.seed_ended_session(id);
    let mut records: Vec<serde_json::Value> = std::fs::read_to_string(&path)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    for entry in real_turn.iter().filter(|entry| entry["type"] == "custom") {
        let mut entry = entry.clone();
        entry["parentId"] = records.last().unwrap()["id"].clone();
        records.push(entry);
    }
    for index in 0..24 {
        for template in [1, 2] {
            let mut record = records[template].clone();
            record["parentId"] = records.last().unwrap()["id"].clone();
            record["id"] = json!(format!("turn-{index}-{template}"));
            records.push(record);
        }
    }
    let message = &mut records.last_mut().unwrap()["message"];
    let timestamp = match seed {
        WarmSeed::Fresh => None,
        WarmSeed::Due => Some(pi_ai::request::now_millis() - 55 * 60 * 1000),
        WarmSeed::NearExpiry => Some(pi_ai::request::now_millis() - (60 * 60 * 1000 - 5_000)),
    };
    if let Some(timestamp) = timestamp {
        message["timestamp"] = json!(timestamp);
    }
    let mut hashes = real_turn.iter().map(|record| &record["message"]["requestPrefixHash"]);
    message["requestPrefixHash"] = hashes.rfind(|hash| hash.is_string()).unwrap().clone();
    let usage = &mut message["usage"];
    usage["cacheRead"] = json!(348332);
    usage["cacheWrite1h"] = json!(1711);
    usage["cacheWrite"] = json!(1711);
    usage["totalTokens"] = json!(350045);
    std::fs::write(&path, records.iter().map(|row| format!("{row}\n")).collect::<String>()).unwrap();
    path
}

async fn spawn_warm_provider(
    provider: MockProvider,
    hold_first_request: bool,
) -> (
    std::sync::Arc<tokio::sync::Mutex<Vec<(i64, String)>>>,
    tokio::task::JoinHandle<()>,
) {
    let requests = std::sync::Arc::new(tokio::sync::Mutex::new(Vec::new()));
    let recorded = std::sync::Arc::clone(&requests);
    let task = tokio::spawn(async move {
        let mut first = true;
        loop {
            let (mut stream, context) = provider.request().await;
            recorded
                .lock()
                .await
                .push((pi_ai::request::now_millis(), context.to_string()));
            if first && hold_first_request {
                // The 90% timer fired first. Keep its request open across the unload deadline.
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
            first = false;
            let body = format!(
                "data: {}\n\ndata: [DONE]\n\n",
                json!({"choices":[{"index":0,"delta":{"role":"assistant","content":WARM_SUMMARY},"finish_reason":"stop"}]})
            );
            let response = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(response.as_bytes()).await.unwrap();
        }
    });
    (requests, task)
}

async fn resume_saved(
    fixture: &RealDaemonFixture,
    client: &mut tokio::io::BufReader<UnixStream>,
    id: &str,
) -> serde_json::Value {
    let request = json!({"id":"resume","type":"start_session","cwd":fixture.path("work"),"resumeSessionId":id});
    daemon_data(daemon_request(client, request).await)["session"].clone()
}

fn saved_summaries(path: &std::path::Path) -> Vec<String> {
    std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
        .filter(|entry| entry["type"] == "compaction")
        .map(|entry| entry["summary"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn warm_idle_compaction_persists_before_unload_and_graceful_stop() {
    for (explicit, seed) in [
        (false, WarmSeed::Due),
        (false, WarmSeed::Fresh),
        (true, WarmSeed::Fresh),
    ] {
        let fixture = RealDaemonFixture::new();
        let provider = MockProvider::start(&fixture).await;
        let id = "warm-session";
        let path = seed_warm_session(&fixture, &provider, id, seed).await;
        // The 90% timer fires first for a due context. Hold its request across the unload deadline.
        let (_, provider_task) = spawn_warm_provider(provider, matches!(seed, WarmSeed::Due)).await;
        let (mut server, mut client) = start_fixture_with_idle(&fixture, if explicit { 60_000 } else { 400 }).await;
        let session = resume_saved(&fixture, &mut client, id).await;
        if explicit {
            let stop = json!({"id":"stop","type":"stop_session","sessionId":id,
                "runtimeInstanceId":session["runtimeInstanceId"]});
            daemon_data(daemon_request(&mut client, stop).await);
        } else {
            wait_session_ended(&mut client, id).await;
        }
        fixture.stop(&mut server).await;
        provider_task.abort();
        let summaries = saved_summaries(&path);
        assert_eq!(summaries.len(), 1, "explicit stop: {explicit}");
        assert!(summaries[0].contains(WARM_SUMMARY));
    }
}

/// Waits until the wake prompt reaches the provider at or after the due time and its turn ends.
async fn wait_scheduled_turn(
    requests: &tokio::sync::Mutex<Vec<(i64, String)>>,
    client: &mut tokio::io::BufReader<UnixStream>,
    id: &str,
    due_ms: i64,
) {
    let woke = |requests: &[(i64, String)]| {
        requests
            .iter()
            .any(|(at, context)| *at >= due_ms && context.contains(SCHEDULED_WAKE_PROMPT))
    };
    tokio::time::timeout(Duration::from_secs(30), async {
        while !woke(&requests.lock().await)
            || session_summary(client, id).await.unwrap()["turn"]["busy"] != json!(false)
        {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the scheduled wake turn settles");
}

#[tokio::test]
async fn scheduled_release_compacts_only_when_the_cache_expires_before_the_wake() {
    for (seed, wake_delay_ms, expected_summaries) in [(WarmSeed::Fresh, 5_000, 0), (WarmSeed::NearExpiry, 8_000, 1)] {
        let fixture = RealDaemonFixture::new();
        let provider = MockProvider::start(&fixture).await;
        let id = "scheduled-warm-session";
        let path = seed_warm_session(&fixture, &provider, id, seed).await;
        let (requests, provider_task) = spawn_warm_provider(provider, false).await;
        let (mut server, mut client) = start_fixture_with_idle(&fixture, 1_000).await;
        let session = resume_saved(&fixture, &mut client, id).await;
        let due_ms = pi_ai::request::now_millis() + wake_delay_ms;
        let schedule = pi_coding_agent::core::session_control_db::ScheduledResume {
            session_id: id.to_owned().into(),
            session_path: session["sessionPath"].as_str().unwrap().to_owned().into(),
            due_ms,
            prompt: SCHEDULED_WAKE_PROMPT.to_owned().into(),
            reminder: false,
        };
        pi_coding_agent::core::session_control_db::schedule_resume(&fixture.db(), &schedule).unwrap();
        wait_session_ended(&mut client, id).await;
        assert!(pi_ai::request::now_millis() < due_ms, "released before the wake");
        let released = session_summary(&mut client, id).await.unwrap();
        assert_eq!(released["unloaded"], true, "{released}");
        wait_scheduled_turn(&requests, &mut client, id, due_ms).await;
        fixture.stop(&mut server).await;
        provider_task.abort();
        assert_eq!(
            saved_summaries(&path).len(),
            expected_summaries,
            "wake in {wake_delay_ms} ms"
        );
    }
}

#[tokio::test]
async fn idle_session_unloads_then_send_session_message_wakes_with_same_prompt_prefix() {
    let fixture = RealDaemonFixture::new();
    let provider = MockProvider::start(&fixture).await;
    let (mut server, mut client) = start_fixture_with_idle(&fixture, 400).await;
    let session = start_controlled_session(&fixture, &mut client).await;
    let id = session["sessionId"].as_str().unwrap().to_owned();
    worker_rpc(&mut client, &session, json!({"type":"prompt","message":"first prompt"})).await;
    let (stream, first_context) = provider.request().await;
    assert_eq!(count_user_text(&first_context, "first prompt"), 1, "{first_context}");
    let first_prefix = system_prefix(&first_context);
    reply_with_tool(
        stream,
        "end-first",
        "end_turn",
        json!({"reason":"first reply"}),
        Some("first reply"),
    )
    .await;
    daemon_event(&mut client, |frame| frame["event"]["type"] == "agent_settled").await;
    daemon_data(
        daemon_request(
            &mut client,
            json!({"id":"detach","type":"detach_session","sessionId":id,"runtimeInstanceId":session["runtimeInstanceId"]}),
        )
        .await,
    );
    wait_session_ended(&mut client, &id).await;

    assert_eq!(
        session_summary(&mut client, &id).await.unwrap().get("unloaded"),
        Some(&serde_json::Value::Bool(true))
    );
    let sent = daemon_data(
        daemon_request(
            &mut client,
            json!({"id":"wake","type":"send_session_message","sessionId":id,"message":"wake prompt","automatic":true}),
        )
        .await,
    );
    assert_eq!(sent["sessionId"], id, "{sent}");
    let (stream, second_context) = provider.request().await;
    assert_eq!(count_user_text(&second_context, "wake prompt"), 1, "{second_context}");
    assert_eq!(system_prefix(&second_context), first_prefix);
    assert_ne!(
        session_summary(&mut client, &id).await.unwrap().get("unloaded"),
        Some(&serde_json::Value::Bool(true))
    );
    reply_with_tool(
        stream,
        "end-woken",
        "end_turn",
        json!({"reason":"woken reply"}),
        Some("woken reply"),
    )
    .await;
    wait_session_running(&mut client, &id).await;
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            if session_summary(&mut client, &id).await.unwrap()["turn"]["busy"] == false {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("woken turn settled");
    let summary = session_summary(&mut client, &id).await.unwrap();
    let transcript = std::fs::read_to_string(summary["sessionPath"].as_str().unwrap()).unwrap();
    let wake = transcript.lines().find(|line| line.contains("wake prompt")).unwrap();
    assert!(wake.contains(r#""inputSource":"extension""#), "{wake}");
    drop(client);
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn no_unload_while_turn_running_attached_or_subagent_active() {
    let fixture = RealDaemonFixture::new();
    let provider = MockProvider::start(&fixture).await;
    let (mut server, mut client) = start_fixture_with_idle(&fixture, 300).await;
    let session = start_controlled_session(&fixture, &mut client).await;
    let id = session["sessionId"].as_str().unwrap().to_owned();
    worker_rpc(
        &mut client,
        &session,
        json!({"type":"prompt","message":"hold this turn open"}),
    )
    .await;
    let (stream, _) = provider.request().await;
    let denied = daemon_request(
        &mut client,
        json!({"id":"unload-busy","type":"unload_session",
        "sessionId":id,"runtimeInstanceId":session["runtimeInstanceId"]}),
    )
    .await;
    assert_eq!(denied["error"]["code"], "busy", "{denied}");
    let busy_reason = format!("idle unload blocked for session {id}: turn_busy");
    let log = wait_for_daemon_log(&fixture, &busy_reason, 1).await;
    assert_eq!(log.matches(&busy_reason).count(), 1, "{log}");
    assert_eq!(session_summary(&mut client, &id).await.unwrap()["owner"], "server");

    reply_with_tool(
        stream,
        "end-attached",
        "end_turn",
        json!({"reason":"still attached"}),
        Some("still attached"),
    )
    .await;
    daemon_event(&mut client, |frame| frame["event"]["type"] == "agent_settled").await;
    let attached_reason = format!("idle unload blocked for session {id}: client_attached");
    wait_for_daemon_log(&fixture, &attached_reason, 1).await;
    assert_eq!(
        session_summary(&mut client, &id).await.unwrap()["owner"],
        "server",
        "an attached client keeps the session loaded"
    );

    // Spawn a child whose model request stays open after the parent turn settles.
    worker_rpc(
        &mut client,
        &session,
        json!({"type":"prompt","message":"spawn a long-running child"}),
    )
    .await;
    let (parent_stream, parent_context) = provider.request().await;
    assert_eq!(count_user_text(&parent_context, "spawn a long-running child"), 1);
    reply_with_tool(
        parent_stream,
        "spawn-idle-child",
        "spawn_agent",
        json!({"prompt":CHILD_PROMPT,"context":"fresh","displayName":"Idle child"}),
        None,
    )
    .await;
    let (first_stream, first_context) = provider.request().await;
    let (second_stream, second_context) = provider.request().await;
    let (child_stream, parent_stream, parent_context) = if count_user_text(&first_context, CHILD_PROMPT) > 0 {
        (first_stream, second_stream, second_context)
    } else {
        (second_stream, first_stream, first_context)
    };
    assert_eq!(
        count_user_text(&parent_context, "spawn a long-running child"),
        1,
        "{parent_context}"
    );
    reply_with_tool(
        parent_stream,
        "end-parent",
        "end_turn",
        json!({"reason":"parent settled"}),
        Some("parent settled"),
    )
    .await;
    daemon_event(&mut client, |frame| frame["event"]["type"] == "agent_settled").await;
    daemon_data(
        daemon_request(
            &mut client,
            json!({"id":"detach","type":"detach_session","sessionId":id,"runtimeInstanceId":session["runtimeInstanceId"]}),
        )
        .await,
    );
    let agents_reason = format!("idle unload blocked for session {id}: active_agents");
    wait_for_daemon_log(&fixture, &agents_reason, 1).await;
    assert_eq!(
        session_summary(&mut client, &id).await.unwrap()["owner"],
        "server",
        "a running sub-agent keeps the parent loaded"
    );
    drop(child_stream);
    drop(client);
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn active_loop_prevents_idle_unload() {
    use std::io::Write;

    let fixture = RealDaemonFixture::new();
    let id = "loop-session";
    let path = fixture.seed_ended_session(id);
    let entry = json!({
        "type":"custom", "id":"loop-entry", "parentId":"second",
        "timestamp":pi_coding_agent::utils::iso_time::now_iso_string(),
        "customType":"loop",
        "data":{"sessionId":id,"intervalSeconds":3600,"prompt":"Check progress"}
    });
    let mut file = std::fs::OpenOptions::new().append(true).open(path).unwrap();
    writeln!(file, "{entry}").unwrap();
    drop(file);

    let (mut server, mut client) = start_fixture_with_idle(&fixture, 300).await;
    daemon_data(
        daemon_request(
            &mut client,
            json!({"id":"resume","type":"start_session","cwd":fixture.path("work"),"resumeSessionId":id}),
        )
        .await,
    );
    let reason = format!("idle unload deferred for session {id}: active_loop");
    wait_for_daemon_log(&fixture, &reason, 1).await;
    let session = session_summary(&mut client, id).await.unwrap();
    assert_eq!(session["owner"], "server", "{session}");
    assert_eq!(session["status"], "running", "{session}");
    let response = daemon_request(
        &mut client,
        json!({"id":"unload-loop","type":"unload_session",
        "sessionId":id,"runtimeInstanceId":session["runtimeInstanceId"]}),
    )
    .await;
    assert_eq!(response["error"]["code"], "busy", "{response}");
    assert_eq!(response["error"]["message"], "active_loop");
    drop(client);
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn keep_open_flag_prevents_unload_and_controls_are_local() {
    let fixture = RealDaemonFixture::new();
    let (mut server, mut client) = start_fixture_with_idle(&fixture, 500).await;
    fixture.seed_ended_session("keep-open-session");
    let started = daemon_data(
        daemon_request(
            &mut client,
            json!({"id":"resume","type":"start_session","cwd":fixture.path("work"),"resumeSessionId":"keep-open-session"}),
        )
        .await,
    );
    let id = started["session"]["sessionId"].as_str().unwrap().to_owned();
    let set = daemon_data(
        daemon_request(
            &mut client,
            json!({"id":"keep","type":"set_keep_open","sessionId":id,"enabled":true}),
        )
        .await,
    );
    assert_eq!(set, json!({}));
    let listed = session_summary(&mut client, &id).await.unwrap();
    assert_eq!(listed["keepOpen"], true, "{listed}");
    tokio::time::sleep(Duration::from_millis(1100)).await;
    assert_eq!(session_summary(&mut client, &id).await.unwrap()["owner"], "server");
    let flags = daemon_data(daemon_request(&mut client, json!({"id":"list","type":"list_keep_open"})).await);
    assert_eq!(flags["sessions"][0]["sessionId"], id, "{flags}");
    daemon_data(
        daemon_request(
            &mut client,
            json!({"id":"unkeep","type":"set_keep_open","sessionId":id,"enabled":false}),
        )
        .await,
    );
    wait_session_ended(&mut client, &id).await;
    drop(client);
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn supervisor_default_keep_open_prevents_unload() {
    let fixture = RealDaemonFixture::new();
    let id = pi_coding_agent::core::session_control_db::DEFAULT_KEEP_OPEN_SESSION_ID;
    fixture.seed_ended_session(id);
    let (mut server, mut client) = start_fixture_with_idle(&fixture, 300).await;
    start_resumed(&fixture, &mut client, id).await;
    let listed = session_summary(&mut client, id).await.unwrap();
    assert_eq!(listed["keepOpen"], true, "{listed}");
    tokio::time::sleep(Duration::from_millis(900)).await;
    let listed = session_summary(&mut client, id).await.unwrap();
    assert_eq!(listed["owner"], "server", "{listed}");
    assert!(listed.get("unloaded").is_none(), "{listed}");
    drop(client);
    fixture.stop(&mut server).await;
}

/// 2026-12-24: the mailbox wake timer held the thread that answers every client. A wake for mail
/// cancels the session's schedule, and that write waited for the write lock of the control database.
#[tokio::test]
async fn clients_are_answered_while_a_mail_wake_waits_for_the_control_database() {
    use pi_coding_agent::core::session_control_db::{SESSION_STOP_REASON_IDLE_UNLOAD, write_session_stop_reason};
    let fixture = RealDaemonFixture::new();
    let _provider = MockProvider::start(&fixture).await;
    fixture.seed_ended_session("mail-wake");
    let (mut server, mut client) = start_fixture_with_idle(&fixture, 60_000).await;
    let ended = session_summary(&mut client, "mail-wake").await.unwrap();
    let path = ended["sessionPath"].as_str().unwrap();
    write_session_stop_reason(fixture.db(), path, "mail-wake", SESSION_STOP_REASON_IDLE_UNLOAD).unwrap();

    let writer = rusqlite::Connection::open(pi_js_compat::js_json::encode_node_utf8(&fixture.db())).unwrap();
    writer.busy_timeout(Duration::from_secs(10)).unwrap();
    writer.execute_batch("BEGIN IMMEDIATE").unwrap();
    let socket = fixture.path("runtime/pi/server.sock");
    let mut sender = tokio::io::BufReader::new(UnixStream::connect(socket).await.unwrap());
    let mail = json!({"id":"wake","type":"send_session_message","sessionId":"mail-wake","message":"wake up"});
    let slowest = {
        let sent = daemon_request(&mut sender, mail);
        tokio::pin!(sent);
        let mut slowest = Duration::ZERO;
        for _ in 0..20 {
            let asked = std::time::Instant::now();
            daemon_data(daemon_request(&mut client, json!({"id":"hello","type":"hello","version":1})).await);
            slowest = slowest.max(asked.elapsed());
            let early = tokio::time::timeout(Duration::from_millis(100), &mut sent).await;
            assert!(early.is_err(), "the wake did not wait for the lock: {early:?}");
        }
        writer.execute_batch("ROLLBACK").unwrap();
        daemon_data(sent.await);
        slowest
    };

    wait_session_running(&mut client, "mail-wake").await;
    assert!(
        slowest < Duration::from_secs(1),
        "a client waited {slowest:?} for another writer"
    );
    drop((client, sender));
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn explicitly_ended_session_does_not_wake_on_message() {
    let fixture = RealDaemonFixture::new();
    fixture.seed_ended_session("explicit-ended");
    let (mut server, mut client) = start_fixture_with_idle(&fixture, 300).await;
    let reply = daemon_request(
        &mut client,
        json!({"id":"send-stopped","type":"send_session_message","sessionId":"explicit-ended","message":"do not wake"}),
    )
    .await;
    assert_eq!(reply["success"], false, "{reply}");
    assert_eq!(reply["error"]["code"], "not_managed", "{reply}");
    let listed = session_summary(&mut client, "explicit-ended").await.unwrap();
    assert_eq!(listed["status"], "ended", "{listed}");
    assert_eq!(listed["owner"], "external", "{listed}");
    assert!(listed.get("unloaded").is_none(), "{listed}");
    drop(client);
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn pending_supervisor_request_wakes_unloaded_supervisor() {
    use pi_coding_agent::core::session_control_db::{
        PostSupervisorRequestInput, SupervisorRequestKind, post_supervisor_request,
    };
    let fixture = RealDaemonFixture::new();
    let _provider = MockProvider::start(&fixture).await;
    fixture.seed_ended_session("supervisor-wake");
    let settings_path = fixture.path("agent/settings.json");
    let mut settings: serde_json::Value = serde_json::from_slice(&std::fs::read(&settings_path).unwrap()).unwrap();
    settings["supervisor"] = json!({"sessionId":"supervisor-wake"});
    std::fs::write(&settings_path, settings.to_string()).unwrap();
    let (mut server, mut client) = start_fixture_with_idle(&fixture, 5000).await;
    post_supervisor_request(
        fixture.db(),
        &PostSupervisorRequestInput {
            sender_session_id: "sender".into(),
            project_id: "demo".into(),
            kind: SupervisorRequestKind::SupervisorAdvisory,
            payload: pi_js_compat::js_json::JsObject::new(),
            reply_to: None,
            deadline_at: "2099-01-01T00:00:00.000Z".into(),
        },
    )
    .unwrap();
    wait_session_running(&mut client, "supervisor-wake").await;
    drop(client);
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn unloaded_marker_clears_on_wake_stop_archive_and_delete() {
    use pi_coding_agent::core::session_control_db::list_idle_unloaded_session_paths;
    let fixture = RealDaemonFixture::new();
    let provider = MockProvider::start(&fixture).await;
    let (mut server, mut client) = start_fixture_with_idle(&fixture, 400).await;

    fixture.seed_ended_session("idle-marker-a");
    start_resumed(&fixture, &mut client, "idle-marker-a").await;
    wait_session_ended(&mut client, "idle-marker-a").await;
    let listed = session_summary(&mut client, "idle-marker-a").await.unwrap();
    assert_eq!(listed["unloaded"], true, "{listed}");
    let path: pi_js_compat::js_json::JsString = listed["sessionPath"].as_str().unwrap().into();
    assert!(list_idle_unloaded_session_paths(fixture.db()).unwrap().contains(&path));

    daemon_data(
        daemon_request(
            &mut client,
            json!({"id":"wake-marker","type":"send_session_message","sessionId":"idle-marker-a","message":"wake marker"}),
        )
        .await,
    );
    let (stream, context) = provider.request().await;
    assert!(context.to_string().contains("wake marker"), "{context}");
    wait_session_running(&mut client, "idle-marker-a").await;
    let running = session_summary(&mut client, "idle-marker-a").await.unwrap();
    assert!(running.get("unloaded").is_none(), "{running}");
    assert!(!list_idle_unloaded_session_paths(fixture.db()).unwrap().contains(&path));
    reply_with_tool(
        stream,
        "end-marker-wake",
        "end_turn",
        json!({"reason":"woke"}),
        Some("woke"),
    )
    .await;

    wait_session_ended(&mut client, "idle-marker-a").await;
    let unloaded_again = session_summary(&mut client, "idle-marker-a").await.unwrap();
    assert_eq!(unloaded_again["unloaded"], true, "{unloaded_again}");
    daemon_data(
        daemon_request(
            &mut client,
            json!({"id":"archive-marker","type":"archive_session","sessionId":"idle-marker-a"}),
        )
        .await,
    );
    assert!(!list_idle_unloaded_session_paths(fixture.db()).unwrap().contains(&path));

    fixture.seed_ended_session("idle-marker-b");
    start_resumed(&fixture, &mut client, "idle-marker-b").await;
    wait_session_ended(&mut client, "idle-marker-b").await;
    let listed_b = session_summary(&mut client, "idle-marker-b").await.unwrap();
    assert_eq!(listed_b["unloaded"], true, "{listed_b}");
    let path_b: pi_js_compat::js_json::JsString = listed_b["sessionPath"].as_str().unwrap().into();
    daemon_data(
        daemon_request(
            &mut client,
            json!({"id":"delete-marker","type":"delete_session","sessionId":"idle-marker-b"}),
        )
        .await,
    );
    assert!(
        !list_idle_unloaded_session_paths(fixture.db())
            .unwrap()
            .contains(&path_b)
    );

    assert_stop_clears_unloaded_marker(&fixture, &mut client).await;
    drop(client);
    fixture.stop(&mut server).await;
}

async fn assert_stop_clears_unloaded_marker(
    fixture: &RealDaemonFixture,
    client: &mut tokio::io::BufReader<UnixStream>,
) {
    let id = "idle-marker-c";
    start_resumed(fixture, client, id).await;
    wait_session_ended(client, id).await;
    assert_eq!(session_summary(client, id).await.unwrap()["unloaded"], true);
    let stopped = daemon_data(
        daemon_request(
            client,
            json!({"id":"stop-marker-c","type":"stop_session","sessionId":id}),
        )
        .await,
    );
    assert_eq!(stopped["session"]["status"], "ended");
    assert!(stopped["session"].get("unloaded").is_none());
    let wake = daemon_request(
        client,
        json!({"id":"no-wake","type":"send_session_message","sessionId":id,"message":"must not run"}),
    )
    .await;
    assert_eq!(wake["error"]["code"], "not_managed", "{wake}");
    assert!(session_summary(client, id).await.unwrap().get("unloaded").is_none());
}

#[tokio::test]
async fn unloaded_rename_ordinary_persists_until_resume() {
    let fixture = RealDaemonFixture::new();
    let (mut server, mut client) = start_fixture_with_idle(&fixture, 400).await;
    let id = "rename-idle";
    start_resumed(&fixture, &mut client, id).await;
    wait_session_ended(&mut client, id).await;
    let rename = json!({"id":"rename","type":"rename_session","sessionId":id,"name":"  Renamed  "});
    let reply = daemon_data(daemon_request(&mut client, rename).await);
    assert_eq!(reply, json!({"sessionId":id,"name":"Renamed"}));
    let row = session_summary(&mut client, id).await.unwrap();
    assert_eq!(row["unloaded"], true);
    assert_eq!(row["name"], "Renamed");
    let resume = json!({"id":"again","type":"start_session","cwd":fixture.path("work"),"resumeSessionId":id});
    assert_eq!(
        daemon_data(daemon_request(&mut client, resume).await)["session"]["name"],
        "Renamed"
    );
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn repeated_manual_unload_joins_the_attempt_that_is_writing_a_summary() {
    let fixture = RealDaemonFixture::new();
    let provider = MockProvider::start(&fixture).await;
    let id = "repeat-unload";
    seed_warm_session(&fixture, &provider, id, WarmSeed::Fresh).await;
    let (requests, provider_task) = spawn_warm_provider(provider, true).await;
    let (mut server, mut client) = start_fixture_with_idle(&fixture, 60_000).await;
    let session = resume_saved(&fixture, &mut client, id).await;
    let request = json!({"id":"unload","type":"unload_session","sessionId":id,
        "runtimeInstanceId":session["runtimeInstanceId"]});
    let mut repeat_client = tokio::io::BufReader::new(
        UnixStream::connect(fixture.path("runtime/pi/server.sock"))
            .await
            .unwrap(),
    );
    let repeat = async {
        while requests.lock().await.is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        daemon_request(&mut repeat_client, request.clone()).await
    };
    let (first, repeated) = tokio::join!(daemon_request(&mut client, request.clone()), repeat);
    for reply in [first, repeated] {
        assert_eq!(daemon_data(reply)["session"]["unloaded"], true);
    }
    assert_eq!(requests.lock().await.len(), 1, "one summary request");
    fixture.stop(&mut server).await;
    provider_task.abort();
}

/// Queues mail for `id` as soon as the summary before its stop is being written.
async fn mail_during_summary(fixture: &RealDaemonFixture, requests: &tokio::sync::Mutex<Vec<(i64, String)>>, id: &str) {
    use pi_coding_agent::core::session_control_db::*;
    while requests.lock().await.is_empty() {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let mail: EnqueueStoredRuntimeMailboxMessageInput = serde_json::from_value(json!({
        "kind":"message","recipient":{"sessionId":id,"agentId":null},
        "sender":{"sessionId":"sender","agentId":null},
        "storeRef":{"sessionPath":"/sender.jsonl","messageId":"late"},
        "message":{"id":"late","kind":"message","status":"pending","fromAgentId":"main","toAgentId":"main",
            "body":MAIL_DURING_STOP,"createdAt":pi_coding_agent::utils::iso_time::now_iso_string()}
    }))
    .unwrap();
    enqueue_stored_runtime_mailbox_message(fixture.db(), &mail).unwrap();
    let recipient = RuntimeMailboxAddress {
        session_id: id.into(),
        agent_id: None,
    };
    notify_runtime_mailbox_recipient(fixture.db(), &recipient).unwrap();
}

/// A stopped session does not wake for mail, so mail that it accepts while it stops is lost.
/// The same mail cancels an unload; the session that keeps running must then take it.
#[tokio::test]
async fn mail_during_the_summary_before_a_stop_is_not_lost() {
    for command in ["stop_session", "unload_session"] {
        let fixture = RealDaemonFixture::new();
        let provider = MockProvider::start(&fixture).await;
        let id = "mail-during-stop";
        let path = seed_warm_session(&fixture, &provider, id, WarmSeed::Fresh).await;
        let (requests, provider_task) = spawn_warm_provider(provider, true).await;
        let (mut server, mut client) = start_fixture_with_idle(&fixture, 60_000).await;
        let session = resume_saved(&fixture, &mut client, id).await;
        let request = json!({"id":"end","type":command,"sessionId":id,
            "runtimeInstanceId":session["runtimeInstanceId"]});
        let (reply, ()) = tokio::join!(
            daemon_request(&mut client, request),
            mail_during_summary(&fixture, &requests, id)
        );
        let transcript = || std::fs::read_to_string(&path).unwrap();
        if command == "stop_session" {
            assert_eq!(daemon_data(reply)["session"]["status"], "ended");
            assert!(!transcript().contains(MAIL_DURING_STOP));
            let pending =
                pi_coding_agent::core::session_control_db::has_pending_main_mail(&fixture.db(), &id.into()).unwrap();
            assert!(pending, "the mail stays queued");
        } else {
            assert_eq!(reply["error"]["code"], "busy", "{reply}");
            tokio::time::timeout(Duration::from_secs(15), async {
                while !transcript().contains(MAIL_DURING_STOP) {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            })
            .await
            .expect("the session that keeps running takes the mail");
        }
        assert_eq!(saved_summaries(&path).len(), 1, "{command}");
        fixture.stop(&mut server).await;
        provider_task.abort();
    }
}

async fn watch_goal_updates(fixture: &RealDaemonFixture, id: &str) -> tokio::io::BufReader<UnixStream> {
    let stream = UnixStream::connect(fixture.path("runtime/pi/server.sock"))
        .await
        .unwrap();
    let mut subscriber = tokio::io::BufReader::new(stream);
    assert_eq!(session_summary(&mut subscriber, id).await.unwrap()["goalActive"], false);
    subscriber
}

async fn wait_for_goal_update(client: &mut tokio::io::BufReader<UnixStream>, id: &str, active: bool) {
    tokio::time::timeout(
        Duration::from_secs(10),
        daemon_event(client, |event| {
            event["type"] == "session_updated"
                && event["session"]["sessionId"] == id
                && event["session"]["goalActive"] == active
        }),
    )
    .await
    .expect("goal change reaches session subscriber");
}

#[tokio::test]
async fn manual_unload_tracks_ordinary_goal_changes() {
    use pi_coding_agent::core::session_control_db::write_session_goal;

    let fixture = RealDaemonFixture::new();
    let (mut server, mut client) = fixture.start().await;
    let id = "ordinary-manual-goal";
    start_resumed(&fixture, &mut client, id).await;
    let session = session_summary(&mut client, id).await.unwrap();
    let path = session["sessionPath"].as_str().unwrap();
    let mut subscriber = watch_goal_updates(&fixture, id).await;
    let unload = json!({"id":"unload","type":"unload_session","sessionId":id,
        "runtimeInstanceId":session["runtimeInstanceId"]});

    let running = r#"{"objective":"Review evidence"}"#.into();
    write_session_goal(fixture.db(), path, Some(&running)).unwrap();
    assert_eq!(session_summary(&mut client, id).await.unwrap()["goalActive"], true);
    wait_for_goal_update(&mut subscriber, id, true).await;
    let blocked = daemon_request(&mut client, unload.clone()).await;
    assert_eq!(blocked["error"], json!({"code":"busy","message":"active_goal"}));

    let paused = json!({"objective":"Review evidence", "pausedAt":"2026-12-29T00:00:00Z"})
        .to_string()
        .into();
    write_session_goal(fixture.db(), path, Some(&paused)).unwrap();
    assert_eq!(session_summary(&mut client, id).await.unwrap()["goalActive"], false);
    wait_for_goal_update(&mut subscriber, id, false).await;
    let unloaded = daemon_data(daemon_request(&mut client, unload).await);
    assert_eq!(unloaded["session"]["unloaded"], true);
    assert!(
        session_summary(&mut client, id)
            .await
            .unwrap()
            .get("goalActive")
            .is_none()
    );
    fixture.stop(&mut server).await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn manual_unload_tracks_managed_goal_changes() {
    let fixture = RealDaemonFixture::new();
    fixture.set_server_settings(json!({"fileManagerPilot":true}));
    let (mut server, mut client) = super::file_manager_pilot::launch(&fixture, &mut fixture.server_command()).await;
    let started = daemon_data(
        daemon_request(
            &mut client,
            json!({"id":"new","type":"start_session","projectId":"demo"}),
        )
        .await,
    );
    let session = &started["session"];
    let id = session["sessionId"].as_str().unwrap();
    attach_control(&mut client, session).await;
    let mut subscriber = watch_goal_updates(&fixture, id).await;
    let unload = json!({"id":"unload","type":"unload_session","sessionId":id,
        "runtimeInstanceId":session["runtimeInstanceId"]});

    for (message, active) in [("/goal set Review evidence", true), ("/goal pause", false)] {
        let rpc = json!({"id":"goal","type":"session_rpc","sessionId":id,"runtimeInstanceId":session["runtimeInstanceId"],
            "command":{"type":"prompt","message":message}});
        let reply = daemon_data(daemon_request(&mut client, rpc).await);
        assert_eq!(reply["response"]["success"], true);
        assert_eq!(session_summary(&mut client, id).await.unwrap()["goalActive"], active);
        wait_for_goal_update(&mut subscriber, id, active).await;
        if active {
            let blocked = daemon_request(&mut client, unload.clone()).await;
            assert_eq!(blocked["error"], json!({"code":"busy","message":"active_goal"}));
        }
    }
    let unloaded = daemon_data(daemon_request(&mut client, unload).await);
    assert_eq!(unloaded["session"]["unloaded"], true);
    assert!(
        session_summary(&mut client, id)
            .await
            .unwrap()
            .get("goalActive")
            .is_none()
    );
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn manual_unload_of_attached_main_preserves_keep_open_and_allows_wake() {
    let fixture = RealDaemonFixture::new();
    let (mut server, mut client) = fixture.start().await;
    let id = "manual-unload";
    start_resumed(&fixture, &mut client, id).await;
    let session = session_summary(&mut client, id).await.unwrap();
    attach_control(&mut client, &session).await;
    daemon_data(
        daemon_request(
            &mut client,
            json!({"id":"keep","type":"set_keep_open","sessionId":id,"enabled":true}),
        )
        .await,
    );
    let mut request = json!({"id":"unload","type":"unload_session","sessionId":id,"runtimeInstanceId":"stale"});
    let stale = daemon_request(&mut client, request.clone()).await;
    assert_eq!(stale["error"]["code"], "stale_runtime", "{stale}");
    request["runtimeInstanceId"] = session["runtimeInstanceId"].clone();
    let data = daemon_data(daemon_request(&mut client, request).await);
    assert_eq!(data["session"]["status"], "ended", "{data}");
    assert_eq!(data["session"]["unloaded"], true);
    assert_eq!(data["session"]["keepOpen"], true);
    let resumed = daemon_data(
        daemon_request(
            &mut client,
            json!({"id":"again","type":"start_session","cwd":fixture.path("work"),"resumeSessionId":id}),
        )
        .await,
    );
    assert_ne!(resumed["session"]["runtimeInstanceId"], session["runtimeInstanceId"]);
    assert!(resumed["session"].get("unloaded").is_none());
    let detached = &resumed["session"];
    assert_eq!(detached["keepOpen"], true);
    let second = json!({"id":"unload-detached","type":"unload_session","sessionId":id,
        "runtimeInstanceId":detached["runtimeInstanceId"]});
    let result = daemon_data(daemon_request(&mut client, second).await);
    assert_eq!(result["session"]["unloaded"], true);
    assert_eq!(result["session"]["keepOpen"], true);
    fixture.stop(&mut server).await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn manual_unload_and_stop_managed_main_do_not_restart_the_worker() {
    let fixture = RealDaemonFixture::new();
    fixture.set_server_settings(json!({"fileManagerPilot":true}));
    let (mut server, mut client) = super::file_manager_pilot::launch(&fixture, &mut fixture.server_command()).await;
    let started = daemon_data(
        daemon_request(
            &mut client,
            json!({"id":"new","type":"start_session","projectId":"demo"}),
        )
        .await,
    );
    let session = &started["session"];
    let id = &session["sessionId"];
    attach_control(&mut client, session).await;
    let stop = json!({"id":"stop","type":"stop_session","sessionId":id});
    let refused = daemon_request(&mut client, stop.clone()).await;
    assert_eq!(refused["error"]["code"], "stale_runtime", "{refused}");
    let unload =
        json!({"id":"unload","type":"unload_session","sessionId":id,"runtimeInstanceId":session["runtimeInstanceId"]});
    let unloaded = daemon_data(daemon_request(&mut client, unload).await);
    assert_eq!(unloaded["session"]["unloaded"], true, "{unloaded}");
    let stopped = daemon_data(daemon_request(&mut client, stop).await);
    assert_eq!(stopped["session"]["status"], "ended", "{stopped}");
    assert!(stopped["session"].get("unloaded").is_none());
    let wake = daemon_request(
        &mut client,
        json!({"id":"wake","type":"send_session_message","sessionId":id,"message":"stay stopped"}),
    )
    .await;
    assert_eq!(wake["error"]["code"], "not_managed");
    assert_eq!(
        std::fs::read_to_string(fixture.path("calls")).unwrap().lines().count(),
        1
    );
    fixture.stop(&mut server).await;
}

async fn handle_requests_until_target_wakes(
    fixture: &RealDaemonFixture,
    provider: &MockProvider,
    target_message: &str,
    sender_prompt: &str,
    send_tool_args: serde_json::Value,
) {
    let mut sent_tool = false;
    let mut target_woke = false;
    let outcome = tokio::time::timeout(Duration::from_secs(50), async {
        while !target_woke {
            let Ok(request) = tokio::time::timeout(Duration::from_secs(20), provider.request()).await else {
                eprintln!(
                    "daemon log:\n{}",
                    std::fs::read_to_string(fixture.path("daemon.log")).unwrap_or_default()
                );
                panic!("target request timed out");
            };
            let (stream, context) = request;
            let text = context.to_string();
            if text.contains(target_message) && !text.contains(sender_prompt) {
                target_woke = true;
                reply_with_tool(
                    stream,
                    "end-target",
                    "end_turn",
                    json!({"reason":"woke"}),
                    Some("woke and replied"),
                )
                .await;
            } else if text.contains(sender_prompt) {
                if !sent_tool {
                    sent_tool = true;
                    reply_with_tool(
                        stream,
                        "send-message",
                        "send_agent_message",
                        send_tool_args.clone(),
                        None,
                    )
                    .await;
                } else {
                    reply_with_tool(stream, "end-sender", "end_turn", json!({"reason":"sent"}), Some("sent")).await;
                }
            } else {
                reply_with_tool(stream, "end-other", "end_turn", json!({"reason":"done"}), Some("done")).await;
            }
        }
    })
    .await;
    if outcome.is_err() {
        eprintln!(
            "{}",
            std::fs::read_to_string(fixture.path("daemon.log")).unwrap_or_default()
        );
        panic!("target woke");
    }
}

#[tokio::test]
async fn send_agent_message_wakes_unloaded_local_session() {
    let fixture = RealDaemonFixture::new();
    let provider = MockProvider::start(&fixture).await;
    let (mut server, mut client) = start_fixture_with_idle(&fixture, 400).await;
    start_resumed(&fixture, &mut client, "idle-local-target").await;
    wait_session_ended(&mut client, "idle-local-target").await;
    let sender = start_daemon_session(&fixture, &mut client).await;
    attach_control(&mut client, &sender).await;
    worker_rpc(
        &mut client,
        &sender,
        json!({"type":"prompt","message":"send the local wake message"}),
    )
    .await;
    handle_requests_until_target_wakes(
        &fixture,
        &provider,
        "hello local wake",
        "send the local wake message",
        json!({"toAgentId":"main","toSessionId":"idle-local-target","body":"hello local wake"}),
    )
    .await;
    wait_session_running(&mut client, "idle-local-target").await;
    drop(client);
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn send_agent_message_wakes_unloaded_session_across_hosts() {
    let hub = RealDaemonFixture::new();
    let target = RealDaemonFixture::new();
    let provider = MockProvider::start(&hub).await;
    hub.set_server_settings(json!({"hub":"hub-host"}));
    let port = provider.listener.local_addr().unwrap().port();
    target.write_local_model(port);
    let runtime = format!("XDG_RUNTIME_DIR={}", hub.path("runtime").display());
    let link = ["env", &runtime, env!("CARGO_BIN_EXE_pi"), "server", "--link"];
    target.set_server_settings(json!({"hub":"hub-host","hubCommand":link}));
    let mut hub_server = start_with_idle(&hub, 400)
        .env("PI_SERVER_HOST_ID", "hub-host")
        .spawn()
        .unwrap();
    let mut hub_client = tokio::io::BufReader::new(
        connect_to_starting_daemon(&mut hub_server, &hub.path("runtime/pi/server.sock")).await,
    );
    let mut target_server = start_with_idle(&target, 400)
        .env("PI_SERVER_HOST_ID", "target-host")
        .spawn()
        .unwrap();
    let mut target_client = tokio::io::BufReader::new(
        connect_to_starting_daemon(&mut target_server, &target.path("runtime/pi/server.sock")).await,
    );
    tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            let reply = daemon_request(
                &mut hub_client,
                json!({"id":"probe","type":"hello","version":1,"hostId":"target-host"}),
            )
            .await;
            if reply["data"]["hostId"] == "target-host" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
    start_resumed(&target, &mut target_client, "idle-remote-target").await;
    wait_session_ended(&mut target_client, "idle-remote-target").await;
    let sender = start_daemon_session(&hub, &mut hub_client).await;
    attach_control(&mut hub_client, &sender).await;
    worker_rpc(
        &mut hub_client,
        &sender,
        json!({"type":"prompt","message":"send the remote wake message"}),
    )
    .await;
    handle_requests_until_target_wakes(
        &hub,
        &provider,
        "hello remote wake",
        "send the remote wake message",
        json!({
            "toAgentId":"main","toSessionId":"idle-remote-target","toHost":"target-host",
            "body":"hello remote wake"
        }),
    )
    .await;
    wait_session_running(&mut target_client, "idle-remote-target").await;
    drop(hub_client);
    drop(target_client);
    hub.stop(&mut hub_server).await;
    target.stop(&mut target_server).await;
}
