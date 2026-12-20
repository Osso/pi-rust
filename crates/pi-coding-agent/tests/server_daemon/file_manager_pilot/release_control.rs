use super::super::server_control::session_socket_request;
use super::*;

async fn grant_control(client: &mut Client, session: &Value, enabled: bool) {
    let request =
        json!({"id":"control","type":"set_server_control","sessionId":session["sessionId"],"enabled":enabled});
    daemon_data(daemon_request(client, request).await);
}

#[tokio::test]
async fn inherited_control_cannot_write_release_choices_from_child_or_tool() {
    let fixture = deployment_fixture();
    let (mut server, mut user) = start_deployment_daemon(&fixture).await;
    let agent = start_controlled_session(&fixture, &mut user).await;
    grant_control(&mut user, &agent, true).await;
    let target = start_deployment_worker(&mut user, "publisher").await;
    let hello = daemon_data(daemon_request(&mut user, json!({"id":"hello", "type":"hello","version":1})).await);
    let host = hello["hostId"].as_str().unwrap();
    let parent = json!({"hostId":host,"sessionId":agent["sessionId"],"agentId":"main"});
    for mut start in [json!({"parent":parent}), json!({"toolSession":true,"caller":parent})] {
        start["id"] = json!("child");
        start["type"] = json!("start_session");
        start["cwd"] = json!(fixture.path("work"));
        start["rootRef"] = json!(format!("{host}/{}", agent["sessionId"].as_str().unwrap()));
        let child = daemon_data(daemon_request(&mut user, start).await)["session"].clone();
        let attach = json!({"id":"attach","type":"attach_session","sessionId":child["sessionId"],"mode":"control"});
        daemon_data(daemon_request(&mut user, attach).await);
        for kind in ["set_allow_deployments", "set_journal_access"] {
            let reply = session_socket_request(&fixture, &mut user, &child, change(kind, &target, true)).await;
            assert_eq!(reply["error"]["code"], "not_allowed", "{reply}");
            assert!(
                reply["error"]["message"]
                    .as_str()
                    .unwrap()
                    .contains("own server control"),
                "{reply}"
            );
        }
    }
    assert!(read_deployment_network_calls(&fixture).is_empty());
    drop(user);
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn local_controller_cannot_change_remote_or_unregistered_release_choices() {
    let fixture = deployment_fixture();
    let (mut server, mut user) = start_deployment_daemon(&fixture).await;
    let agent = start_controlled_session(&fixture, &mut user).await;
    grant_control(&mut user, &agent, true).await;
    let target = start_deployment_worker(&mut user, "publisher").await;
    let start = json!({"id":"other","type":"start_session","projectId":"demo"});
    let other = daemon_data(daemon_request(&mut user, start).await)["session"].clone();
    for kind in ["set_allow_deployments", "set_journal_access"] {
        let mut remote = change(kind, &target, true);
        remote["hostId"] = json!("another-host");
        for request in [remote, change(kind, &other, true), change(kind, &other, false)] {
            let reply = session_socket_request(&fixture, &mut user, &agent, request).await;
            assert_eq!(reply["error"]["code"], "not_allowed", "{reply}");
        }
    }
    assert!(read_deployment_network_calls(&fixture).is_empty());
    drop(user);
    fixture.stop(&mut server).await;
}

fn change(kind: &str, target: &Value, enabled: bool) -> Value {
    json!({"id":"release","type":kind,"sessionId":target["sessionId"],"enabled":enabled})
}

#[tokio::test]
async fn local_controller_changes_both_release_choices_on_its_new_managed_main() {
    let fixture = deployment_fixture();
    let (mut server, mut user) = start_deployment_daemon(&fixture).await;
    let agent = start_controlled_session(&fixture, &mut user).await;
    grant_control(&mut user, &agent, true).await;
    let start = json!({"id":"publisher","type":"start_session","cwd":format!("{ROOT}/publisher")});
    let target = daemon_data(session_socket_request(&fixture, &mut user, &agent, start).await)["session"].clone();
    for (set, list) in [
        ("set_allow_deployments", "list_allow_deployments"),
        ("set_journal_access", "list_journal_access"),
    ] {
        for enabled in [true, false] {
            let reply = session_socket_request(&fixture, &mut user, &agent, change(set, &target, enabled)).await;
            assert_eq!(daemon_data(reply), json!({}));
            let expected = if enabled { vec![&target] } else { vec![] };
            assert_permission_sessions(&mut user, list, &expected).await;
        }
    }
    assert_eq!(read_deployment_network_calls(&fixture).len(), 4);
    grant_control(&mut user, &agent, false).await;
    let denied = session_socket_request(
        &fixture,
        &mut user,
        &agent,
        change("set_allow_deployments", &target, true),
    )
    .await;
    assert_eq!(denied["error"]["code"], "not_allowed", "{denied}");
    assert_allowed_deployments(&mut user, &[]).await;
    drop(user);
    fixture.stop(&mut server).await;
}
