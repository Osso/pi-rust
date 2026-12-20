use super::*;

const FOLLOW_UP: &str = "Check the domain transfer status";

async fn schedule(
    client: &mut tokio::io::BufReader<UnixStream>,
    session: &serde_json::Value,
    provider: &MockProvider,
    at: jiff::Timestamp,
) {
    worker_rpc(client, session, json!({"type":"prompt","message":"Schedule the check"})).await;
    let (stream, context) = provider.request().await;
    assert!(
        context["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["function"]["name"] == "schedule_resume"),
        "missing schedule_resume"
    );
    reply_with_tool(
        stream,
        "schedule",
        "schedule_resume",
        json!({"at":at.to_string(),"prompt":FOLLOW_UP}),
        None,
    )
    .await;
    let (stream, result) = provider.request().await;
    let last = result["messages"].as_array().unwrap().last().unwrap();
    assert!(last.to_string().contains("Scheduled"), "{last}");
    reply_with_tool(stream, "end-schedule", "end_turn", json!({"reason":"scheduled"}), None).await;
    let id = session["sessionId"].as_str().unwrap();
    wait_session_ended(client, id).await;
    assert_eq!(session_summary(client, id).await.unwrap()["unloaded"], true);
}

#[tokio::test]
async fn scheduled_resume_catches_up_once_after_daemon_downtime() {
    let fixture = RealDaemonFixture::new();
    let provider = MockProvider::start(&fixture).await;
    let (mut server, mut client) = start_fixture_with_idle(&fixture, 300_000).await;
    let session = start_controlled_session(&fixture, &mut client).await;
    let at = jiff::Timestamp::now() + Duration::from_secs(4);
    schedule(&mut client, &session, &provider, at).await;
    drop(client);
    fixture.stop(&mut server).await;
    assert!(jiff::Timestamp::now() < at);
    tokio::time::sleep(Duration::from_secs(4)).await;
    let (mut server, client) = start_fixture_with_idle(&fixture, 300_000).await;
    let (stream, context) = provider.request().await;
    let last = context["messages"].as_array().unwrap().last().unwrap();
    assert_eq!(last.to_string().matches(FOLLOW_UP).count(), 1, "{last}");
    reply_with_tool(stream, "end-check", "end_turn", json!({"reason":"checked"}), None).await;
    assert!(
        tokio::time::timeout(Duration::from_secs(2), provider.request())
            .await
            .is_err()
    );
    drop(client);
    fixture.stop(&mut server).await;
}
