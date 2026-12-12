use std::time::{Duration, Instant};

use serde_json::json;

use super::{RealDaemonFixture, daemon_data, daemon_request};

#[cfg(target_os = "linux")]
fn thread_read_bytes() -> u64 {
    std::fs::read_to_string("/proc/thread-self/io")
        .unwrap()
        .lines()
        .find_map(|line| line.strip_prefix("rchar: "))
        .unwrap()
        .parse()
        .unwrap()
}

/// A retained connection polls the same live path, most of whose agents have finished.
/// Measure logical reads on this test thread, independently of page-cache hits on the host.
#[cfg(target_os = "linux")]
#[test]
fn active_agent_polls_do_not_reread_terminal_history() {
    use pi_coding_agent::cli::server_session_agents::read_active_session_agents;
    use pi_coding_agent::core::session_control_db::{retain_control_db_connection, with_control_db};

    let fixture = RealDaemonFixture::new();
    let path = fixture.db();
    let db = rusqlite::Connection::open(path.to_utf8().unwrap()).unwrap();
    // Existing v15 file, including records that cannot contribute to a summary.
    db.execute_batch(
        r#"
        PRAGMA user_version=15;
        CREATE TABLE multi_agent_agents (
            session_path TEXT NOT NULL, agent_id TEXT NOT NULL, data TEXT NOT NULL, updated_at TEXT NOT NULL,
            PRIMARY KEY(session_path, agent_id)
        );
        WITH RECURSIVE history(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM history WHERE n < 2048)
        INSERT INTO multi_agent_agents SELECT 'live', 'done-' || n,
            json_object('lifecycle','completed','result',printf('%04096d',n)), 'now' FROM history;
        INSERT INTO multi_agent_agents VALUES
            ('live','bad','{','now'), ('live','missing','{}','now'),
            ('live','failed','{"lifecycle":"failed"}','now'), ('live','cancelled','{"lifecycle":"aborted"}','now'),
            ('live','first','{"lifecycle":"running","createdAt":"01"}','now'),
            ('live','another','{"lifecycle":"running","createdAt":"02"}','now'),
            ('outside','hidden','{"lifecycle":"running"}','now');
    "#,
    )
    .unwrap();
    drop(db);
    let _guard = retain_control_db_connection(&path).unwrap();
    let poll = || read_active_session_agents(&path, &["live".into(), "empty".into()]).unwrap();
    let active = poll();
    assert_eq!(active.len(), 1);
    let agents = active.values().next().unwrap();
    assert_eq!(agents.len(), 2);
    assert_eq!(agents[0]["id"].as_string().unwrap(), "first");
    assert_eq!(agents[1]["id"].as_string().unwrap(), "another");
    with_control_db(&path, |db| {
        db.execute_batch(
            r#"
            INSERT INTO multi_agent_agents VALUES ('live','bad-new','{','now');
            UPDATE multi_agent_agents SET data = '{"lifecycle":"completed"}'
            WHERE session_path='live' AND agent_id='first';
        "#,
        )?;
        Ok(())
    })
    .unwrap();
    let before = thread_read_bytes();
    let updated = poll();
    let bytes = thread_read_bytes() - before;
    assert_eq!(updated.len(), 1);
    assert_eq!(updated.values().next().unwrap(), &agents[1..]);
    eprintln!("active-agent poll: {bytes} logical bytes read");
    assert!(bytes < 256 * 1024, "poll reread terminal history: {bytes} bytes");
}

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
