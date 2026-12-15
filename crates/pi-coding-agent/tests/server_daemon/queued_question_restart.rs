//! Nonblocking questions survive the daemon restart a deploy performs.

use super::rpc_control::attach_restored_session;
use super::*;
use serde_json::json;

const QUESTION: &str = "Survives a deploy?";

/// Polls `list_questions` until `toolCallId`'s question is listed as pending.
async fn wait_for_listed_question(
    client: &mut tokio::io::BufReader<UnixStream>,
    tool_call_id: &str,
) -> serde_json::Value {
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let list = daemon_data(daemon_request(client, json!({"id":"list","type":"list_questions"})).await);
            if let Some(question) = list["questions"]
                .as_array()
                .unwrap()
                .iter()
                .find(|question| question["toolCallId"] == tool_call_id)
            {
                break question.clone();
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the queued question is listed")
}

async fn restart_daemon(
    fixture: &RealDaemonFixture,
    server: &mut tokio::process::Child,
    session: &serde_json::Value,
) -> (
    tokio::process::Child,
    tokio::io::BufReader<UnixStream>,
    serde_json::Value,
) {
    fixture.stop(server).await;
    let (server, mut client) = fixture.start().await;
    let restored = attach_restored_session(&mut client, session).await;
    worker_rpc(&mut client, &restored, json!({"type":"get_state"})).await;
    (server, client, restored)
}

#[tokio::test]
async fn queued_question_is_listed_and_answerable_after_daemon_restart() {
    let fixture = RealDaemonFixture::new();
    let provider = MockProvider::start(&fixture).await;
    let (mut server, mut client) = fixture.start().await;
    let session = start_controlled_session(&fixture, &mut client).await;
    worker_rpc(
        &mut client,
        &session,
        json!({"type":"prompt","message":"Queue a question."}),
    )
    .await;
    let (request, _) = provider.request().await;
    reply_with_tool(
        request,
        "deploy-question",
        "ask_questions",
        json!({"blocking":false,"questions":[{"question":QUESTION}]}),
        None,
    )
    .await;
    let (request, _) = provider.request().await;
    reply_with_tool(
        request,
        "queued",
        "end_turn",
        json!({"reason":"queued"}),
        Some("Queued."),
    )
    .await;
    daemon_event(&mut client, |frame| frame["event"]["type"] == "agent_settled").await;
    wait_for_listed_question(&mut client, "deploy-question").await;

    let (mut server, mut client, restored) = restart_daemon(&fixture, &mut server, &session).await;
    let question = wait_for_listed_question(&mut client, "deploy-question").await;
    assert_eq!(question["sessionId"], session["sessionId"]);
    assert_eq!(question["state"], "pending");
    let answer =
        json!({"id":"answer","type":"answer_question","questionId":question["questionId"],"answers":{QUESTION:"Yes"}});
    assert_eq!(
        daemon_data(daemon_request(&mut client, answer).await)["delivery"],
        "accepted"
    );
    let (request, context) = provider.request().await;
    assert!(
        context
            .to_string()
            .contains("User answered questions (request deploy-question)"),
        "{context}"
    );
    reply_with_tool(
        request,
        "answered",
        "end_turn",
        json!({"reason":"answered"}),
        Some("Answered."),
    )
    .await;
    daemon_event(&mut client, |frame| frame["event"]["type"] == "agent_settled").await;
    let list = daemon_data(daemon_request(&mut client, json!({"id":"list","type":"list_questions"})).await);
    assert_eq!(list["questions"], json!([]));

    drop(client);
    let (mut server, mut client, _) = restart_daemon(&fixture, &mut server, &restored).await;
    let list = daemon_data(daemon_request(&mut client, json!({"id":"list","type":"list_questions"})).await);
    assert_eq!(list["questions"], json!([]), "an answered question is not asked again");
    drop(client);
    fixture.stop(&mut server).await;
}
