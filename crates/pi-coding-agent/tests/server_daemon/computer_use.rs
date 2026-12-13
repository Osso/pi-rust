//! `set_computer_use` and `list_computer_use` against the real daemon (the protocol `pi server
//! --stdio` relays byte for byte): the flag publishes a session update, shows in `list_sessions`
//! as `computerUse`, and survives a server restart.

use super::*;
use serde_json::json;

#[tokio::test]
async fn remote_input_tracks_origin_and_explicit_grant_across_two_daemons() {
    let hub = RealDaemonFixture::new();
    let target = RealDaemonFixture::new();
    hub.set_server_settings(json!({"hub":"origin"}));
    target.set_server_settings(json!({"hub":"origin","allowRemoteExecution":true,"hubCommand":["env",format!("XDG_RUNTIME_DIR={}",hub.path("runtime").display()),env!("CARGO_BIN_EXE_pi"),"server","--link"]}));
    let mut server = hub.server_command().env("PI_SERVER_HOST_ID", "origin").spawn().unwrap();
    let mut client =
        tokio::io::BufReader::new(connect_to_starting_daemon(&mut server, &hub.path("runtime/pi/server.sock")).await);
    let origin = start_daemon_session(&hub, &mut client).await;
    let id = origin["sessionId"].as_str().unwrap();
    let mut spoke = target
        .server_command()
        .env("PI_SERVER_HOST_ID", "target")
        .spawn()
        .unwrap();
    let mut local =
        tokio::io::BufReader::new(connect_to_starting_daemon(&mut spoke, &target.path("runtime/pi/server.sock")).await);
    tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            let reply = daemon_request(
                &mut client,
                json!({"id":"probe","type":"hello","version":1,"hostId":"target"}),
            )
            .await;
            if reply["data"]["hostId"] == "target" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
    let grant = json!({"type":"grant_remote_execution","hostId":"origin","sessionId":id,"id":"grant"});
    daemon_data(daemon_request(&mut local, grant).await);
    let held = pi_coding_agent::cli::server_remote_grants::RemoteGrantStore::new(hub.path("agent"));
    let token = held.read_held_remote_grant(id, &"target".into()).unwrap().unwrap();
    let start = json!({"id":"tool","type":"start_session","hostId":"target","cwd":target.path("work"),"toolSession":true,"grant":token,"caller":{"hostId":"origin","sessionId":id,"agentId":"main"}});
    let tool = daemon_data(daemon_request(&mut client, start).await)["session"].clone();
    daemon_data(daemon_request(&mut client,json!({"id":"attach","type":"attach_session","hostId":"target","sessionId":tool["sessionId"],"mode":"control"})).await);
    let rpc = json!({"type":"session_rpc","id":"rpc","hostId":"target","sessionId":tool["sessionId"],"runtimeInstanceId":tool["runtimeInstanceId"],"command":{"type":"call_tool","toolName":"pyrun_eval","params":{"code":"import os; print('permission=' + os.environ.get('PI_COMPUTER_USE','off'))"}}});
    for (enabled, revoke, expected) in [
        (false, false, "off"),
        (true, false, "1"),
        (false, false, "off"),
        (true, true, "off"),
    ] {
        daemon_data(daemon_request(&mut client, set_computer_use(id, enabled)).await);
        if revoke {
            daemon_data(
                daemon_request(
                    &mut local,
                    json!({"id":"revoke","type":"revoke_remote_execution","hostId":"origin","sessionId":id}),
                )
                .await,
            );
        }
        let data = daemon_data(daemon_request(&mut client, rpc.clone()).await);
        let text = data["response"]["data"]["result"]["content"][0]["text"]
            .as_str()
            .unwrap();
        assert!(
            text.lines().any(|line| line == format!("permission={expected}")),
            "{text}"
        );
    }
    target.stop(&mut spoke).await;
    hub.stop(&mut server).await;
}

fn computer_use_of(sessions: &serde_json::Value, session_id: &str) -> Option<serde_json::Value> {
    let session = sessions["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|session| session["sessionId"] == session_id)
        .unwrap_or_else(|| panic!("{session_id} is listed: {sessions}"));
    session.get("computerUse").cloned()
}

async fn list_sessions(client: &mut tokio::io::BufReader<UnixStream>) -> serde_json::Value {
    daemon_data(daemon_request(client, json!({"id":"list","type":"list_sessions","includeEnded":true})).await)
}

async fn list_computer_use(client: &mut tokio::io::BufReader<UnixStream>) -> serde_json::Value {
    daemon_data(daemon_request(client, json!({"id":"list-computer-use","type":"list_computer_use"})).await)
}

fn set_computer_use(session_id: &str, enabled: bool) -> serde_json::Value {
    json!({"id":"set","type":"set_computer_use","sessionId":session_id,"enabled":enabled})
}

/// Sends `set_computer_use` and returns its data and the session summary the daemon publishes
/// for that session: at once, or on the update timer when the listing just published it.
async fn set_and_await_update(
    client: &mut tokio::io::BufReader<UnixStream>,
    session_id: &str,
    enabled: bool,
) -> (serde_json::Value, serde_json::Value) {
    let (response, mut updates) =
        daemon_request_with_session_updates(client, set_computer_use(session_id, enabled)).await;
    let is_session_update =
        |frame: &serde_json::Value| frame["type"] == "session_updated" && frame["session"]["sessionId"] == session_id;
    updates.retain(is_session_update);
    let update = match updates.pop() {
        Some(update) => update,
        None => daemon_event(client, is_session_update).await,
    };
    (daemon_data(response), update["session"].clone())
}

#[tokio::test]
async fn daemon_sets_lists_and_publishes_computer_use_across_restarts() {
    let fixture = RealDaemonFixture::new();
    let flagged_path = fixture.seed_ended_session("computer-use");
    fixture.seed_ended_session("plain");
    let (mut server, mut client) = fixture.start().await;
    let before = list_sessions(&mut client).await;
    assert_eq!(computer_use_of(&before, "computer-use"), None);
    assert_eq!(list_computer_use(&mut client).await, json!({"sessions":[]}));

    let (data, published) = set_and_await_update(&mut client, "computer-use", true).await;
    assert_eq!(data, json!({}));
    assert_eq!(published["computerUse"], true, "{published}");

    let listed = list_computer_use(&mut client).await;
    let flagged = &listed["sessions"];
    assert_eq!(flagged.as_array().unwrap().len(), 1, "{listed}");
    assert_eq!(flagged[0]["sessionId"], "computer-use");
    assert_eq!(flagged[0]["sessionPath"], flagged_path.to_str().unwrap());
    assert!(
        flagged[0]["updatedAt"].as_str().is_some_and(|at| !at.is_empty()),
        "{listed}"
    );
    let sessions = list_sessions(&mut client).await;
    assert_eq!(computer_use_of(&sessions, "computer-use"), Some(json!(true)));
    assert_eq!(computer_use_of(&sessions, "plain"), None);

    let unknown = daemon_request(&mut client, set_computer_use("missing", true)).await;
    assert_eq!(unknown["error"]["code"], "not_found", "{unknown}");
    let mut invalid = set_computer_use("plain", true);
    invalid["enabled"] = json!("yes");
    let invalid = daemon_request(&mut client, invalid).await;
    assert_eq!(invalid["error"]["code"], "invalid_request", "{invalid}");
    assert_eq!(
        invalid["error"]["message"], "set_computer_use needs a boolean enabled",
        "{invalid}"
    );
    assert_eq!(computer_use_of(&list_sessions(&mut client).await, "plain"), None);

    drop(client);
    fixture.stop(&mut server).await;
    let (mut server, mut client) = fixture.start().await;
    assert_eq!(
        list_computer_use(&mut client).await,
        listed,
        "the flag survives a restart"
    );
    let sessions = list_sessions(&mut client).await;
    assert_eq!(computer_use_of(&sessions, "computer-use"), Some(json!(true)));

    let (data, published) = set_and_await_update(&mut client, "computer-use", false).await;
    assert_eq!(data, json!({}));
    assert_eq!(published.get("computerUse"), None, "{published}");
    assert_eq!(list_computer_use(&mut client).await, json!({"sessions":[]}));
    drop(client);
    fixture.stop(&mut server).await;
}
