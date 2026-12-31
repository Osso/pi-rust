//! Session controls over the normal socket, with real workers and a local model fixture.

use super::*;
use serde_json::{Value, json};
use tokio::io::BufReader;

type Socket = BufReader<UnixStream>;

pub(super) async fn listed_session(client: &mut Socket, id: &Value) -> Value {
    let data = socket_data(client, json!({"id":"list","type":"list_sessions"})).await;
    data["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["sessionId"] == *id)
        .unwrap_or_else(|| panic!("session {id} is not listed: {data}"))
        .clone()
}

async fn socket_data(client: &mut Socket, request: Value) -> Value {
    daemon_data(daemon_request(client, request).await)
}

pub(super) fn runtime_command(kind: &str, session: &Value) -> Value {
    json!({"id":kind,"type":kind,"sessionId":session["sessionId"],"runtimeInstanceId":session["runtimeInstanceId"]})
}

pub(super) fn resume(id: &Value) -> Value {
    json!({"id":"resume","type":"resume_session","sessionId":id})
}

async fn socket_error(client: &mut Socket, request: Value, code: &str) {
    let reply = daemon_request(client, request).await;
    assert_eq!(reply["success"], false, "{reply}");
    assert_eq!(reply["error"]["code"], code, "{reply}");
}

#[tokio::test]
async fn socket_interrupts_an_active_turn_without_pausing_the_goal() {
    let fixture = RealDaemonFixture::new();
    let provider = MockProvider::start(&fixture).await;
    let (mut server, mut client) = fixture.start().await;
    let session = start_controlled_session(&fixture, &mut client).await;
    let interrupt = runtime_command("interrupt_session", &session);
    let id = &session["sessionId"];
    assert_eq!(socket_data(&mut client, interrupt.clone()).await, json!({}));
    worker_rpc(
        &mut client,
        &session,
        json!({"type":"prompt","message":"/goal set Review the test evidence"}),
    )
    .await;
    let (_pending, _) = provider.request().await;
    let busy = listed_session(&mut client, id).await;
    assert_eq!(busy["turn"]["busy"], true, "{busy}");
    assert_eq!(busy["goalActive"], true, "{busy}");

    let mut stale = interrupt.clone();
    stale["runtimeInstanceId"] = json!("old-instance");
    socket_error(&mut client, stale, "stale_runtime").await;
    assert_eq!(listed_session(&mut client, id).await["turn"]["busy"], true);
    assert_eq!(socket_data(&mut client, interrupt).await, json!({}));
    let settled = wait_for_aborted_turn(&mut client, id).await;
    assert_eq!(settled["turn"]["busy"], false, "{settled}");
    assert_eq!(settled["runtimeInstanceId"], session["runtimeInstanceId"]);
    assert_eq!(settled["goalActive"], true, "{settled}");
    assert!(settled.get("endedBy").is_none(), "{settled}");
    fixture.stop(&mut server).await;
}

fn seed_pre_turn_compaction(fixture: &RealDaemonFixture, id: &str) -> std::path::PathBuf {
    let settings = fixture.path("agent/settings.json");
    let mut config: Value = serde_json::from_slice(&std::fs::read(&settings).unwrap()).unwrap();
    config["compaction"] = json!({"enabled":true,"idle":false,"keepRecentMessages":1,"thresholdTokens":1});
    std::fs::write(settings, config.to_string()).unwrap();

    let path = fixture.seed_ended_session(id);
    let transcript = std::fs::read_to_string(&path).unwrap();
    let mut turn = transcript
        .lines()
        .skip(1)
        .map(|row| serde_json::from_str::<Value>(row).unwrap());
    let mut user = turn.next().unwrap();
    let mut assistant = turn.next().unwrap();
    user["id"] = json!("third");
    user["parentId"] = json!("second");
    assistant["id"] = json!("fourth");
    assistant["parentId"] = json!("third");
    std::fs::write(&path, format!("{transcript}{user}\n{assistant}\n")).unwrap();
    path
}

#[tokio::test]
async fn socket_interrupts_pre_turn_compaction_without_starting_the_prompt() {
    use pi_coding_agent::core::session_control_db::write_session_goal;

    let fixture = RealDaemonFixture::new();
    let provider = MockProvider::start(&fixture).await;
    let id = "pre-turn-compaction";
    let path = seed_pre_turn_compaction(&fixture, id);
    let (mut server, mut control) = fixture.start().await;
    let mut prompt_client = BufReader::new(
        UnixStream::connect(fixture.path("runtime/pi/server.sock"))
            .await
            .unwrap(),
    );
    let session = socket_data(&mut control, resume(&json!(id))).await["session"].clone();
    socket_data(
        &mut prompt_client,
        json!({"id":"attach","type":"attach_session","sessionId":id,"mode":"control"}),
    )
    .await;
    let goal = r#"{"objective":"Review evidence"}"#.into();
    write_session_goal(fixture.db(), path.to_str().unwrap(), Some(&goal)).unwrap();

    let text = "This interrupted prompt must not start";
    let prompt = json!({"id":"prompt","type":"session_rpc","sessionId":id,"runtimeInstanceId":session["runtimeInstanceId"],
        "command":{"type":"prompt","message":text}});
    prompt_client
        .get_mut()
        .write_all(format!("{prompt}\n").as_bytes())
        .await
        .unwrap();
    let (_held_summary_request, context) = provider.request().await;
    assert_eq!(count_user_text(&context, text), 0, "{context}");
    let before = listed_session(&mut control, &json!(id)).await;
    assert_eq!(before["turn"]["busy"], false, "{before}");
    assert_eq!(before["goalActive"], true, "{before}");
    assert_eq!(
        socket_data(&mut control, runtime_command("interrupt_session", &session)).await,
        json!({})
    );

    let end = tokio::time::timeout(
        Duration::from_secs(8),
        daemon_event(&mut prompt_client, |frame| frame["event"]["type"] == "compaction_end"),
    )
    .await
    .expect("interrupt ends compaction while the provider is held open");
    assert_eq!(end["event"]["reason"], "threshold", "{end}");
    assert_eq!(end["event"]["aborted"], true, "{end}");
    let reply = daemon_data(daemon_response(&mut prompt_client, &prompt["id"]).await);
    assert_eq!(reply["response"]["success"], false, "{reply}");
    assert_eq!(
        reply["response"]["error"], "Turn interrupted during compaction",
        "{reply}"
    );
    let after = listed_session(&mut control, &json!(id)).await;
    assert_eq!(after["turn"], before["turn"], "{after}");
    assert_eq!(after["runtimeInstanceId"], session["runtimeInstanceId"], "{after}");
    assert_eq!(after["goalActive"], true, "{after}");
    let transcript = std::fs::read_to_string(path).unwrap();
    let user_messages = transcript
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .filter(|entry| entry["type"] == "message" && entry["message"]["role"] == "user");
    assert_eq!(
        user_messages.count(),
        2,
        "the interrupted prompt did not add a user message"
    );
    fixture.stop(&mut server).await;
}

pub(super) async fn wait_for_aborted_turn(client: &mut Socket, id: &Value) -> Value {
    tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            let row = listed_session(client, id).await;
            if row["turn"]["outcome"] == "aborted" {
                return row;
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .expect("the worker settles the interrupted turn")
}

#[tokio::test]
async fn socket_resumes_only_listed_sessions_and_reports_stops() {
    let fixture = RealDaemonFixture::new();
    fixture.seed_ended_session("saved");
    fixture.seed_ended_session("archived");
    let host = pi_coding_agent_base::server_wire::server_host_id().to_utf8_lossy();
    fixture.set_server_settings(json!({"hub":host}));
    let (mut server, mut client) = fixture.start().await;
    let id = json!("saved");
    let saved = listed_session(&mut client, &id).await;
    assert_eq!(saved["hostId"], host, "{saved}");
    assert_eq!(saved["status"], "ended", "{saved}");
    assert!(saved.get("endedBy").is_none(), "{saved}");
    assert_resume_refusals(&mut client, &id).await;
    let session = socket_data(&mut client, resume(&id)).await["session"].clone();
    assert_eq!(session["sessionId"], id, "{session}");
    assert_eq!(session["sessionPath"], saved["sessionPath"], "{session}");
    assert_eq!(session, listed_session(&mut client, &id).await);
    let runtime = session["runtimeInstanceId"].as_str().expect("loaded runtime");
    let repeated = socket_data(&mut client, resume(&id)).await;
    assert_eq!(repeated["session"]["runtimeInstanceId"], runtime);
    assert_eq!(repeated["session"], listed_session(&mut client, &id).await);

    socket_data(&mut client, runtime_command("unload_session", &session)).await;
    let unloaded = listed_session(&mut client, &id).await;
    assert_eq!(unloaded["unloaded"], true, "{unloaded}");
    assert!(unloaded.get("endedBy").is_none(), "{unloaded}");
    socket_error(
        &mut client,
        runtime_command("interrupt_session", &session),
        "not_managed",
    )
    .await;
    let reopened = socket_data(&mut client, resume(&id)).await["session"].clone();
    assert_ne!(reopened["runtimeInstanceId"].as_str().expect("new runtime"), runtime);
    socket_error(
        &mut client,
        runtime_command("interrupt_session", &session),
        "stale_runtime",
    )
    .await;
    socket_data(&mut client, runtime_command("stop_session", &reopened)).await;
    fixture.stop(&mut server).await;

    let (mut server, mut client) = fixture.start().await;
    let ended = listed_session(&mut client, &id).await;
    assert_eq!(ended["status"], "ended", "{ended}");
    assert_eq!(ended["endedBy"], "stop", "{ended}");
    let reopened = socket_data(&mut client, resume(&id)).await["session"].clone();
    assert!(reopened.get("endedBy").is_none(), "{reopened}");
    fixture.stop(&mut server).await;
}

async fn assert_resume_refusals(client: &mut Socket, id: &Value) {
    socket_error(
        client,
        json!({"id":"missing-id","type":"resume_session"}),
        "invalid_request",
    )
    .await;
    for field in [
        "cwd",
        "projectId",
        "sessionPath",
        "resumeSessionId",
        "name",
        "callerPeer",
        "ts",
    ] {
        let mut extra = resume(id);
        extra[field] = Value::Null;
        socket_error(client, extra, "invalid_request").await;
    }
    socket_data(
        client,
        json!({"id":"archive","type":"archive_session","sessionId":"archived"}),
    )
    .await;
    for id in ["unknown", "archived"] {
        socket_error(client, resume(&json!(id)), "not_found").await;
    }
    let missing_runtime = json!({"id":"no-runtime","type":"interrupt_session","sessionId":id});
    socket_error(client, missing_runtime, "invalid_request").await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn socket_session_controls_respect_the_existing_agent_grant() {
    use super::server_control::session_socket_request;
    let fixture = RealDaemonFixture::new();
    fixture.seed_ended_session("saved");
    let (mut server, mut client) = fixture.start().await;
    let agent = start_controlled_session(&fixture, &mut client).await;
    let target = start_daemon_session(&fixture, &mut client).await;
    let interrupt = runtime_command("interrupt_session", &target);
    let resume = resume(&json!("saved"));
    for request in [&interrupt, &resume] {
        let refused = session_socket_request(&fixture, &mut client, &agent, request.clone()).await;
        assert_eq!(refused["error"]["code"], "not_allowed", "{refused}");
    }
    socket_data(
        &mut client,
        json!({"id":"grant","type":"set_server_control","sessionId":agent["sessionId"],"enabled":true}),
    )
    .await;
    let interrupted = session_socket_request(&fixture, &mut client, &agent, interrupt).await;
    assert_eq!(daemon_data(interrupted), json!({}));
    let resumed = session_socket_request(&fixture, &mut client, &agent, resume).await;
    assert_eq!(daemon_data(resumed)["session"]["sessionId"], "saved");
    fixture.stop(&mut server).await;
}
