//! `set_computer_use` and `list_computer_use` against the real daemon (the protocol `pi server
//! --stdio` relays byte for byte): the flag publishes a session update, shows in `list_sessions`
//! as `computerUse`, and survives a server restart.

use super::*;
use serde_json::json;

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
