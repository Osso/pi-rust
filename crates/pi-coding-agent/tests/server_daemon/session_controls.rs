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
