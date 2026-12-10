use serde_json::json;

use super::{RealDaemonFixture, daemon_data, daemon_request};

/// 2026-12-10: after a host restart, a parent's reattach to its remote child got
/// "not_running" because the child's restore had not started yet; the child then
/// restored and ran on without its parent.
#[tokio::test]
async fn attach_waits_for_a_session_the_daemon_is_about_to_restore() {
    let fixture = RealDaemonFixture::new();
    let cwd = fixture.path("work");
    // More sessions than restore in parallel, so the last one waits in the queue.
    let ids: Vec<String> = (0..6).map(|index| format!("restored-{index}")).collect();
    for id in &ids {
        fixture.seed_ended_session(id);
    }
    let owned: Vec<_> = ids.iter().map(|id| json!({"sessionId":id,"cwd":cwd})).collect();
    std::fs::write(fixture.path("agent/server-sessions.json"), json!(owned).to_string()).unwrap();

    let (mut server, mut client) = fixture.start().await;
    let last = ids.last().unwrap();
    let attached = daemon_request(
        &mut client,
        json!({"id":"attach","type":"attach_session","sessionId":last,"mode":"observe"}),
    )
    .await;

    let attached = daemon_data(attached);
    assert_eq!(attached["session"]["sessionId"], *last);
    assert_eq!(attached["session"]["owner"], "server");
    fixture.stop(&mut server).await;
}
