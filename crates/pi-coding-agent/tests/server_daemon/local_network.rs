//! `set_local_network` and `list_local_network` against the real daemon: the flag publishes a
//! session update, shows in `list_sessions` as `localNetwork`, and survives a server restart.

use super::*;
use serde_json::json;

fn local_network_of(sessions: &serde_json::Value, session_id: &str) -> Option<serde_json::Value> {
    let session = sessions["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|session| session["sessionId"] == session_id)
        .unwrap_or_else(|| panic!("{session_id} is listed: {sessions}"));
    session.get("localNetwork").cloned()
}

async fn list_sessions(client: &mut tokio::io::BufReader<UnixStream>) -> serde_json::Value {
    daemon_data(daemon_request(client, json!({"id":"list","type":"list_sessions","includeEnded":true})).await)
}

async fn list_local_network(client: &mut tokio::io::BufReader<UnixStream>) -> serde_json::Value {
    daemon_data(daemon_request(client, json!({"id":"list-local-network","type":"list_local_network"})).await)
}

fn set_local_network(session_id: &str, enabled: bool) -> serde_json::Value {
    json!({"id":"set","type":"set_local_network","sessionId":session_id,"enabled":enabled})
}

/// Sends `set_local_network` and returns its data and the session summary the daemon publishes
/// for that session: at once, or on the update timer when the listing just published it.
async fn set_and_await_update(
    client: &mut tokio::io::BufReader<UnixStream>,
    session_id: &str,
    enabled: bool,
) -> (serde_json::Value, serde_json::Value) {
    let (response, mut updates) =
        daemon_request_with_session_updates(client, set_local_network(session_id, enabled)).await;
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
async fn daemon_sets_lists_and_publishes_local_network_across_restarts() {
    let fixture = RealDaemonFixture::new();
    let flagged_path = fixture.seed_ended_session("local-network");
    fixture.seed_ended_session("plain");
    let (mut server, mut client) = fixture.start().await;
    let before = list_sessions(&mut client).await;
    assert_eq!(local_network_of(&before, "local-network"), None);
    assert_eq!(list_local_network(&mut client).await, json!({"sessions":[]}));

    let (data, published) = set_and_await_update(&mut client, "local-network", true).await;
    assert_eq!(data, json!({}));
    assert_eq!(published["localNetwork"], true, "{published}");

    let listed = list_local_network(&mut client).await;
    let flagged = &listed["sessions"];
    assert_eq!(flagged.as_array().unwrap().len(), 1, "{listed}");
    assert_eq!(flagged[0]["sessionId"], "local-network");
    assert_eq!(flagged[0]["sessionPath"], flagged_path.to_str().unwrap());
    assert!(
        flagged[0]["updatedAt"].as_str().is_some_and(|at| !at.is_empty()),
        "{listed}"
    );
    let sessions = list_sessions(&mut client).await;
    assert_eq!(local_network_of(&sessions, "local-network"), Some(json!(true)));
    assert_eq!(local_network_of(&sessions, "plain"), None);

    let unknown = daemon_request(&mut client, set_local_network("missing", true)).await;
    assert_eq!(unknown["error"]["code"], "not_found", "{unknown}");
    let mut invalid = set_local_network("plain", true);
    invalid["enabled"] = json!("yes");
    let invalid = daemon_request(&mut client, invalid).await;
    assert_eq!(invalid["error"]["code"], "invalid_request", "{invalid}");
    assert_eq!(
        invalid["error"]["message"], "set_local_network needs a boolean enabled",
        "{invalid}"
    );
    assert_eq!(local_network_of(&list_sessions(&mut client).await, "plain"), None);

    drop(client);
    fixture.stop(&mut server).await;
    let (mut server, mut client) = fixture.start().await;
    assert_eq!(
        list_local_network(&mut client).await,
        listed,
        "the flag survives a restart"
    );
    let sessions = list_sessions(&mut client).await;
    assert_eq!(local_network_of(&sessions, "local-network"), Some(json!(true)));

    let (data, published) = set_and_await_update(&mut client, "local-network", false).await;
    assert_eq!(data, json!({}));
    assert_eq!(published.get("localNetwork"), None, "{published}");
    assert_eq!(list_local_network(&mut client).await, json!({"sessions":[]}));
    drop(client);
    fixture.stop(&mut server).await;
}
