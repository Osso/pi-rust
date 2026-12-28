//! A user question to a managed project main, and its answer in the host question store.
use super::*;

async fn ask(client: &mut Client, id: &str, text: &str) -> Value {
    let frame = json!({"id":"ask","type":"ask_question","sessionId":id,"text":text});
    daemon_data(daemon_request(client, frame).await)["ref"].clone()
}

async fn answer(client: &mut Client, project: &Value, id: i64, answer: &str) -> Value {
    let probe = json!({"method":"answer_user_question","payload":{"id":id,"answer":answer}});
    let reply = daemon_rpc(client, project, json!({"type":"get_messages","probe":probe})).await;
    reply["response"]["data"].clone()
}

async fn asked(client: &mut Client) -> Vec<Value> {
    let frame = json!({"id":"asked","type":"list_asked_questions"});
    let data = daemon_data(daemon_request(client, frame).await);
    data["entries"].as_array().unwrap().clone()
}

#[tokio::test]
async fn user_question_wakes_an_unloaded_project_main_and_takes_only_its_answer() {
    let fixture = RealDaemonFixture::new();
    let (mut server, mut client) = unload_restored_project(&fixture).await;
    let other = ask(&mut client, "other-session", "For another session?").await;
    let own = ask(&mut client, "pilot", "Is the page open?").await;
    assert_eq!((other, own), (json!("u1"), json!("u2")));

    tokio::time::timeout(Duration::from_secs(10), async {
        while !fixture.path("received").exists() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the project main receives the question");
    let mail: Value = serde_json::from_slice(&std::fs::read(fixture.path("received")).unwrap()).unwrap();
    let body = mail["relayed"]["message"]["body"].as_str().unwrap();
    assert!(body.starts_with("User question 2: Is the page open?"), "{body}");

    let attach = json!({"id":"attach","type":"attach_session","sessionId":"pilot","mode":"control"});
    daemon_data(daemon_request(&mut client, attach).await);
    let project = listed(&mut client).await.remove(0);
    assert_eq!(project["eligibleToReceive"], true);
    let refused = answer(&mut client, &project, 1, "Not mine").await;
    assert_eq!(refused["error"], "Unknown user question 1", "{refused}");
    let accepted = answer(&mut client, &project, 2, "Yes").await;
    assert_eq!(accepted["success"], true, "{accepted}");

    let entries = asked(&mut client).await;
    let states: Vec<_> = entries.iter().map(|e| (&e["ref"], &e["state"], &e["answer"])).collect();
    assert_eq!(
        states,
        [
            (&json!("u2"), &json!("answered"), &json!("Yes")),
            (&json!("u1"), &json!("open"), &Value::Null)
        ]
    );
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn ask_command_of_a_host_session_reaches_a_project_main() {
    let fixture = RealDaemonFixture::new();
    let (mut server, mut client) = start(&fixture).await;
    let host = start_daemon_session(&fixture, &mut client).await;
    let start = json!({"id":"managed","type":"start_session","cwd":ROOT});
    daemon_data(daemon_request(&mut client, start).await);
    let attach = json!({"id":"attach","type":"attach_session","sessionId":host["sessionId"],"mode":"control"});
    daemon_data(daemon_request(&mut client, attach).await);

    let prompt = json!({"type":"prompt","message":"/ask pilot Is the page open?"});
    let reply = daemon_rpc(&mut client, &host, prompt).await;
    assert_eq!(reply["response"]["success"], true, "{reply}");

    let entries = asked(&mut client).await;
    assert_eq!(entries.len(), 1, "{entries:?}");
    assert_eq!(entries[0]["question"], "Is the page open?");
    fixture.stop(&mut server).await;
}
