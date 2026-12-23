//! Ordinary sessions that the administrator listed may use the release permissions without a sandbox.
use super::*;
use serde_json::{Value, json};

type Client = tokio::io::BufReader<UnixStream>;

async fn session_row(client: &mut Client, id: &str) -> Value {
    let list = daemon_data(daemon_request(client, json!({"id":"list","type":"list_sessions"})).await);
    let rows = list["sessions"].as_array().unwrap();
    rows.iter().find(|row| row["sessionId"] == id).unwrap().clone()
}

async fn allow_deployments(client: &mut Client, id: &str, enabled: bool) -> Value {
    let request = json!({"id":"allow","type":"set_allow_deployments","sessionId":id,"enabled":enabled});
    daemon_request(client, request).await
}

#[tokio::test]
async fn a_listed_host_session_can_be_allowed_to_deploy_without_a_network_helper() {
    let fixture = RealDaemonFixture::new();
    let work = fixture.path("work");
    fixture.seed_session_in("listed", &work);
    fixture.seed_session_in("unlisted", &work);
    std::fs::write(fixture.path("sessions"), "enpass-gui listed\n").unwrap();
    let mut server = fixture
        .server_command()
        .env("PI_PROJECT_SESSIONS", fixture.path("sessions"))
        .spawn()
        .unwrap();
    let mut client = tokio::io::BufReader::new(
        connect_to_starting_daemon(&mut server, &fixture.path("runtime/pi/server.sock")).await,
    );
    for id in ["listed", "unlisted"] {
        let start = json!({"id":"start","type":"start_session","cwd":work,"resumeSessionId":id});
        daemon_data(daemon_request(&mut client, start).await);
    }

    let listed = session_row(&mut client, "listed").await;
    assert_eq!(listed["deployEligible"], true, "{listed}");
    assert_eq!(listed.get("allowDeployments"), None, "off by default: {listed}");
    let unlisted = session_row(&mut client, "unlisted").await;
    assert_eq!(unlisted.get("deployEligible"), None, "{unlisted}");
    let refused = allow_deployments(&mut client, "unlisted", true).await;
    assert_eq!(refused["error"]["code"], "not_allowed", "{refused}");

    daemon_data(allow_deployments(&mut client, "listed", true).await);
    let listed = session_row(&mut client, "listed").await;
    assert_eq!(listed["allowDeployments"], true, "{listed}");
    assert_eq!(listed.get("localNetwork"), None, "{listed}");
    assert_eq!(listed.get("journalAccess"), None, "{listed}");
    daemon_data(allow_deployments(&mut client, "listed", false).await);
    let listed = session_row(&mut client, "listed").await;
    assert_eq!(listed.get("allowDeployments"), None, "{listed}");
    fixture.stop(&mut server).await;
}
