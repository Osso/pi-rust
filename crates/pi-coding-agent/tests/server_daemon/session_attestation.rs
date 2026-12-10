//! Session root identity across real worker starts and compatible dispatch frames.

use super::*;
use pi_coding_agent::core::session_control_db::read_session_root_ref;
use serde_json::json;

#[tokio::test]
async fn dispatch_root_is_persisted_across_two_generations_and_legacy_sender() {
    let fixture = RealDaemonFixture::new();
    let (mut server, mut client) = fixture.start().await;
    let first = daemon_data(
        daemon_request(
            &mut client,
            json!({
                "id":"child","type":"start_session","cwd":fixture.path("work"),
                "parent":{"hostId":"origin","sessionId":"root","agentId":"agent-1"},
                "rootRef":"origin/root"
            }),
        )
        .await,
    );
    let child = first["session"]["sessionId"].as_str().unwrap();
    let child_root = read_session_root_ref(&fixture.db(), &child.into()).unwrap().unwrap();
    assert_eq!(child_root, "origin/root");
    let second = daemon_data(
        daemon_request(
            &mut client,
            json!({
                "id":"grandchild","type":"start_session","cwd":fixture.path("work"),
                "parent":{"hostId":"middle","sessionId":child,"agentId":"agent-2"},
                "rootRef":child_root
            }),
        )
        .await,
    );
    let grandchild = second["session"]["sessionId"].as_str().unwrap();
    assert_eq!(
        read_session_root_ref(&fixture.db(), &grandchild.into())
            .unwrap()
            .as_deref(),
        Some("origin/root")
    );
    let legacy = daemon_data(
        daemon_request(
            &mut client,
            json!({
                "id":"legacy","type":"start_session","cwd":fixture.path("work"),
                "parent":{"hostId":"old-host","sessionId":"old-parent","agentId":"agent-3"}
            }),
        )
        .await,
    );
    let legacy = legacy["session"]["sessionId"].as_str().unwrap();
    assert_eq!(
        read_session_root_ref(&fixture.db(), &legacy.into()).unwrap().as_deref(),
        Some("old-host/old-parent")
    );
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn tool_session_records_the_caller_root() {
    let fixture = RealDaemonFixture::new();
    let (mut server, mut client) = fixture.start().await;
    let started = daemon_data(
        daemon_request(
            &mut client,
            json!({
                "id":"tool","type":"start_session","cwd":fixture.path("work"),
                "toolSession":true,"rootRef":"caller-host/caller-root"
            }),
        )
        .await,
    );
    let tool = started["session"]["sessionId"].as_str().unwrap();
    assert_eq!(
        read_session_root_ref(&fixture.db(), &tool.into()).unwrap().as_deref(),
        Some("caller-host/caller-root")
    );
    let refused = daemon_request(
        &mut client,
        json!({"id":"plain","type":"start_session","cwd":fixture.path("work"),"rootRef":"caller-host/caller-root"}),
    )
    .await;
    assert_eq!(refused["success"], false);
    assert_eq!(refused["error"]["code"], "invalid_request");
    fixture.stop(&mut server).await;
}
