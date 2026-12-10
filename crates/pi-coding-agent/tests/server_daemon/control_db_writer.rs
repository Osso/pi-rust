use std::time::{Duration, Instant};

use serde_json::json;

use super::{RealDaemonFixture, daemon_data, daemon_request};

/// 2026-12-10: Pi Desktop showed "Opening <session>…" for seconds to minutes. Each
/// request re-opened the control database and ran its setup, which waits for
/// the write lock that session workers hold while they write.
#[tokio::test]
async fn list_sessions_answers_while_another_process_writes_the_control_database() {
    let fixture = RealDaemonFixture::new();
    fixture.seed_ended_session("listed-session");
    let (mut server, mut client) = fixture.start().await;
    let ready = daemon_data(daemon_request(&mut client, json!({"id":"ready","type":"list_sessions"})).await);
    assert_eq!(ready["sessions"][0]["sessionId"], "listed-session");

    // Expired rows make the database setup delete them, which needs the write lock.
    let writer = rusqlite::Connection::open(pi_js_compat::js_json::encode_node_utf8(&fixture.db())).unwrap();
    writer
        .execute(
            "INSERT INTO shared_channel_messages (sender_session_id, sender_agent_id, body, created_at)
             VALUES ('old', 'main', 'expired', '2000-01-01T00:00:00.000Z')",
            [],
        )
        .unwrap();
    writer.execute_batch("BEGIN IMMEDIATE").unwrap();
    let started = Instant::now();
    let listed = daemon_data(daemon_request(&mut client, json!({"id":"busy","type":"list_sessions"})).await);
    let elapsed = started.elapsed();
    writer.execute_batch("ROLLBACK").unwrap();

    assert_eq!(listed["sessions"][0]["sessionId"], "listed-session");
    assert!(
        elapsed < Duration::from_secs(2),
        "list_sessions waited {elapsed:?} for another writer"
    );
    fixture.stop(&mut server).await;
}
