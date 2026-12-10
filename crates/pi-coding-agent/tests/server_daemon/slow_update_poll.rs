use std::time::{Duration, Instant};

use serde_json::json;

use super::{RealDaemonFixture, daemon_data, daemon_request};

/// Answered questions the daemon re-reads on every update poll, as a busy question store has.
fn seed_answered_questions(fixture: &RealDaemonFixture, count: usize) {
    let db = rusqlite::Connection::open(pi_js_compat::js_json::encode_node_utf8(&fixture.db())).unwrap();
    let now = pi_coding_agent::utils::iso_time::now_iso_string();
    let payload = json!({"blocking":false,"questions":[{"header":"Deploy","question":"Did the deploy work?".repeat(20),
        "options":[{"label":"Yes","description":"It worked."},{"label":"No","description":"It failed."}]}]});
    let response = json!({"kind":"answer","answers":{"Did the deploy work?":"Yes"}});
    db.execute_batch("BEGIN").unwrap();
    for index in 0..count {
        let reply_to = json!({"sessionId":"asker","agentId":null,"requestId":format!("tool-{index}")});
        db.execute(
            "INSERT INTO supervisor_requests (sender_session_id, project_id, kind, payload_json, deadline_at,
             status, created_at, claimed_at, completed_at, response_json, reply_to_json)
             VALUES ('asker', 'project', 'question', ?1, '9999-12-31T23:59:59.999Z', 'completed', ?2, ?2, ?2, ?3, ?4)",
            rusqlite::params![payload.to_string(), now, response.to_string(), reply_to.to_string()],
        )
        .unwrap();
    }
    db.execute_batch("COMMIT").unwrap();
}

/// Shutdown publishes once more; without the seeded rows that publish is fast, so stopping
/// measures the daemon instead of this fixture's deliberately slow store.
fn clear_seeded_questions(fixture: &RealDaemonFixture) {
    let db = rusqlite::Connection::open(pi_js_compat::js_json::encode_node_utf8(&fixture.db())).unwrap();
    db.execute("DELETE FROM supervisor_requests WHERE sender_session_id = 'asker'", [])
        .unwrap();
}

/// 2026-12-10: Pi Desktop showed "Opening <session>…" for 4 to 40 s. Under host load one
/// update poll took longer than its 500 ms interval; the timer then ran the missed polls back
/// to back on the thread that answers clients, so each wait was longer than the last.
#[tokio::test]
async fn requests_are_answered_between_update_polls_that_overrun_their_interval() {
    let fixture = RealDaemonFixture::new();
    let (mut server, mut client) = fixture.start().await;
    daemon_data(daemon_request(&mut client, json!({"id":"ready","type":"list_sessions"})).await);
    // Enough stored questions that one poll takes longer than the interval.
    seed_answered_questions(&fixture, 12_000);

    let mut waits = Vec::new();
    for index in 0..20 {
        let started = Instant::now();
        let hello = daemon_request(
            &mut client,
            json!({"id":format!("hello-{index}"),"type":"hello","version":1}),
        )
        .await;
        waits.push(started.elapsed());
        assert_eq!(hello["success"], true, "{hello}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    let slowest = waits.iter().max().unwrap();
    assert!(
        *slowest < Duration::from_secs(10),
        "requests waited longer behind each poll: {waits:?}"
    );
    clear_seeded_questions(&fixture);
    fixture.stop(&mut server).await;
}
