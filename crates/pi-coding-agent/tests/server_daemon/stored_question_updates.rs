use std::time::Duration;

use serde_json::json;

use super::{RealDaemonFixture, daemon_data, daemon_event, daemon_request};

fn insert_escalated_question(fixture: &RealDaemonFixture, tool_call: &str, question: &str) -> i64 {
    let db = rusqlite::Connection::open(pi_js_compat::js_json::encode_node_utf8(&fixture.db())).unwrap();
    let now = pi_coding_agent::utils::iso_time::now_iso_string();
    let payload = json!({"blocking":true,"questions":[{"question":question}]});
    let reply_to = json!({"sessionId":"asker","agentId":null,"requestId":tool_call});
    db.execute(
        "INSERT INTO supervisor_requests (sender_session_id, project_id, kind, payload_json, deadline_at,
         status, created_at, reply_to_json)
         VALUES ('asker', 'project', 'question', ?1, '9999-12-31T23:59:59.999Z', 'escalated', ?2, ?3)",
        rusqlite::params![payload.to_string(), now, reply_to.to_string()],
    )
    .unwrap();
    db.last_insert_rowid()
}

#[tokio::test]
async fn inbox_answer_persists_images_and_rejects_a_different_retry() {
    let fixture = RealDaemonFixture::new();
    let settings = fixture.path("agent/settings.json");
    let mut config: serde_json::Value = serde_json::from_slice(&std::fs::read(&settings).unwrap()).unwrap();
    config["supervisor"] = json!({"sessionId":"fixture-supervisor"});
    std::fs::write(settings, config.to_string()).unwrap();
    let (mut server, mut client) = fixture.start().await;
    daemon_data(daemon_request(&mut client, json!({"id":"subscribe","type":"list_questions"})).await);
    let id = insert_escalated_question(&fixture, "image", "Screenshot?");
    let mut frame = json!({"type":"answer_question","id":"answer","questionId":format!("a{id}"),"answers":{"Screenshot?":"[image 1]"},"images":[{"question":"Screenshot?","mimeType":"image/png","data":"YWJj"}]});
    daemon_data(daemon_request(&mut client, frame.clone()).await);
    let stored = pi_coding_agent::core::session_control_db::read_supervisor_request(fixture.db(), id)
        .unwrap()
        .unwrap();
    let response = serde_json::from_str::<serde_json::Value>(&pi_js_compat::js_json::stringify_lossless(
        &stored.response.unwrap(),
    ))
    .unwrap();
    assert_eq!(response["answers"]["Screenshot?"]["images"], frame["images"]);
    daemon_data(daemon_request(&mut client, frame.clone()).await);
    frame["images"][0]["data"] = json!("ZGVm");
    assert_eq!(
        daemon_request(&mut client, frame).await["error"]["code"],
        "already_resolved"
    );
    fixture.stop(&mut server).await;
}

async fn next_state(
    client: &mut tokio::io::BufReader<tokio::net::UnixStream>,
    question_id: &str,
    state: &str,
) -> serde_json::Value {
    tokio::time::timeout(
        Duration::from_secs(10),
        daemon_event(client, |event| {
            event["type"] == "question_updated"
                && event["question"]["questionId"] == question_id
                && event["question"]["state"] == state
        }),
    )
    .await
    .unwrap_or_else(|_| panic!("{question_id} is published as {state}"))
}

/// The update poll keeps the Supervisor settings between polls. An edit of settings.json that
/// moves the question store to this host must still show its questions on the next update.
#[tokio::test]
async fn a_settings_change_reaches_the_next_update() {
    let fixture = RealDaemonFixture::new();
    let settings_path = fixture.path("agent/settings.json");
    let mut settings: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&settings_path).unwrap()).unwrap();
    settings["supervisor"] = json!({"host":"elsewhere.invalid"});
    std::fs::write(&settings_path, settings.to_string()).unwrap();
    let (mut server, mut client) = fixture.start().await;
    daemon_data(daemon_request(&mut client, json!({"id":"subscribe","type":"list_questions"})).await);
    let question_id = format!("a{}", insert_escalated_question(&fixture, "tool-moved", "Ship it?"));
    let hidden = tokio::time::timeout(
        Duration::from_secs(2),
        daemon_event(&mut client, |event| {
            event["question"]["questionId"] == question_id.as_str()
        }),
    )
    .await;
    assert!(hidden.is_err(), "another host owns the question store");

    settings.as_object_mut().unwrap().remove("supervisor");
    std::fs::write(&settings_path, settings.to_string()).unwrap();
    next_state(&mut client, &question_id, "pending").await;
    fixture.stop(&mut server).await;
}

/// The update poll keeps unchanged stored questions between polls. A new question, an answer,
/// a cancellation and a later revision of an answer, each written by another process, must
/// still reach subscribed clients.
#[tokio::test]
async fn stored_question_changes_reach_subscribers_on_the_next_update() {
    let fixture = RealDaemonFixture::new();
    let (mut server, mut client) = fixture.start().await;
    daemon_data(daemon_request(&mut client, json!({"id":"subscribe","type":"list_questions"})).await);

    let answered = insert_escalated_question(&fixture, "tool-answer", "Deploy now?");
    let answered_id = format!("a{answered}");
    next_state(&mut client, &answered_id, "pending").await;
    let answers = pi_js_compat::js_json::parse_lossless(r#"{"Deploy now?":"Yes"}"#).unwrap();
    let stored = pi_coding_agent::core::session_control_db::answer_escalated_question(
        fixture.db(),
        answered,
        answers.as_object().unwrap(),
        &[],
    )
    .unwrap();
    assert!(stored.is_some(), "the escalated question accepts the answer");
    let event = next_state(&mut client, &answered_id, "answered").await;
    assert_eq!(event["question"]["answers"], json!({"Deploy now?":"Yes"}));

    let cancelled = insert_escalated_question(&fixture, "tool-cancel", "Rotate keys?");
    let cancelled_id = format!("a{cancelled}");
    next_state(&mut client, &cancelled_id, "pending").await;
    let db = rusqlite::Connection::open(pi_js_compat::js_json::encode_node_utf8(&fixture.db())).unwrap();
    db.execute(
        "UPDATE supervisor_requests SET status = 'cancelled', completed_at = ?1 WHERE id = ?2",
        rusqlite::params![pi_coding_agent::utils::iso_time::now_iso_string(), cancelled],
    )
    .unwrap();
    next_state(&mut client, &cancelled_id, "cancelled").await;

    let revision = pi_js_compat::js_json::parse_lossless(r#"{"Deploy now?":"No"}"#).unwrap();
    let revised = pi_coding_agent::core::session_control_db::revise_question_answer(
        fixture.db(),
        answered,
        revision.as_object().unwrap(),
        &[],
    )
    .unwrap();
    assert!(revised.is_some(), "the answered question accepts a revision");
    let revised = tokio::time::timeout(
        Duration::from_secs(10),
        daemon_event(&mut client, |event| {
            event["type"] == "question_updated"
                && event["question"]["questionId"] == answered_id
                && event["question"]["answers"] == json!({"Deploy now?":"No"})
        }),
    )
    .await;
    assert!(revised.is_ok(), "a revised answer is published");
    fixture.stop(&mut server).await;
}
