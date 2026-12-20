use super::super::server_control::session_socket_request;
use super::*;

async fn grant_control(client: &mut Client, session: &Value, enabled: bool) {
    let request =
        json!({"id":"control","type":"set_server_control","sessionId":session["sessionId"],"enabled":enabled});
    daemon_data(daemon_request(client, request).await);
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
