use super::*;

const ID: &str = "pilot";
const PROMPT: &str = "Continue the saved project work.";
const EARLY_MAIL: &str = "Resume before the timer.";

fn mail_receipts(fixture: &RealDaemonFixture) -> Vec<Value> {
    match std::fs::read_to_string(fixture.path("mail-receipts")) {
        Ok(text) => text.lines().map(|line| serde_json::from_str(line).unwrap()).collect(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(error) => panic!("read project mail receipts: {error}"),
    }
}

async fn first_receipt(fixture: &RealDaemonFixture) -> Value {
    tokio::time::timeout(Duration::from_secs(12), async {
        loop {
            if let Some(receipt) = mail_receipts(fixture).into_iter().next() {
                return receipt;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("project worker receives runtime mail")
}

async fn project_row(client: &mut Client) -> Value {
    listed(client)
        .await
        .into_iter()
        .find(|row| row["sessionId"] == ID)
        .expect("project session is listed")
}

async fn schedule_and_unload(fixture: &RealDaemonFixture) -> (tokio::process::Child, Client, Value, jiff::Timestamp) {
    // Normal idle eviction cannot explain the unload observed by these tests.
    let (server, mut client) = restore_busy_project_with_idle_timeout(fixture, "300000").await;
    std::fs::write(fixture.path("settle"), "").unwrap();
    let attach = json!({"id":"attach","type":"attach_session","sessionId":ID,"mode":"control"});
    let project = daemon_data(daemon_request(&mut client, attach).await)["session"].clone();
    let original_runtime = project["runtimeInstanceId"].clone();
    assert!(original_runtime.is_string(), "{project}");

    let deadline = jiff::Timestamp::from_second(jiff::Timestamp::now().as_second() + 8).unwrap();
    let offset = jiff::tz::Offset::from_hours(2).unwrap();
    let at = deadline
        .to_zoned(offset.to_time_zone())
        .strftime("%Y-%m-%dT%H:%M:%S%:z")
        .to_string();
    let command = json!({"type":"get_messages","probe":{
        "method":"schedule_resume","payload":{"at":at,"prompt":PROMPT}
    }});
    let result = daemon_rpc(&mut client, &project, command).await;
    let worker = &result["response"]["data"];
    assert_eq!(worker["success"], true, "schedule_resume was rejected: {worker}");
    drop(client);

    let stream = UnixStream::connect(fixture.path("runtime/pi/server.sock"))
        .await
        .unwrap();
    let mut observer = tokio::io::BufReader::new(stream);
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let row = project_row(&mut observer).await;
            if row["unloaded"] == true {
                assert_eq!(row["status"], "ended", "{row}");
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("scheduled resume unloads the project worker before the normal idle timeout");
    assert!(
        jiff::Timestamp::now() < deadline,
        "project did not unload before its deadline"
    );
    assert!(
        mail_receipts(fixture).is_empty(),
        "project received mail before its deadline"
    );
    (server, observer, original_runtime, deadline)
}

async fn assert_restarted(client: &mut Client, original_runtime: &Value) {
    let row = project_row(client).await;
    assert_eq!(row["owner"], "server", "{row}");
    assert!(row["runtimeInstanceId"].is_string(), "{row}");
    assert_ne!(&row["runtimeInstanceId"], original_runtime, "{row}");
}

#[tokio::test]
async fn restored_project_queries_pending_deferral_during_bind() {
    use pi_coding_agent::core::session_control_db::{ScheduledResume, schedule_resume};

    let fixture = RealDaemonFixture::new();
    let deadline: jiff::Timestamp = "2099-03-05T15:03:10Z".parse().unwrap();
    let deferral = ScheduledResume {
        session_id: ID.into(),
        session_path: format!("{ROOT}/.pi/{ID}.jsonl").into(),
        due_ms: deadline.as_millisecond(),
        prompt: PROMPT.into(),
        reminder: false,
    };
    schedule_resume(&fixture.db(), &deferral).unwrap();
    std::fs::write(fixture.path("bind-resume-probe"), "").unwrap();

    let (mut server, mut client) = restore_busy_project_with_idle_timeout(&fixture, "300000").await;
    let reply = std::fs::read_to_string(fixture.path("bind-resume-response")).unwrap();
    let reply: Value = serde_json::from_str(&reply).unwrap();
    let project = project_row(&mut client).await;
    std::fs::write(fixture.path("settle"), "").unwrap();
    fixture.stop(&mut server).await;

    assert_eq!(reply["type"], "worker_response", "{reply}");
    assert_eq!(reply["id"], "bind-resume", "{reply}");
    assert_eq!(reply["success"], true, "{reply}");
    assert_eq!(reply["data"], true, "{reply}");
    assert_eq!(project["owner"], "server", "{project}");
    assert!(project["runtimeInstanceId"].is_string(), "{project}");
}

#[tokio::test]
async fn managed_scheduled_resume_rejects_target_and_invalid_replacements() {
    use pi_coding_agent::core::session_control_db::list_scheduled_resumes;
    let fixture = RealDaemonFixture::new();
    let (mut server, mut client) = restore_busy_project_with_idle_timeout(&fixture, "300000").await;
    std::fs::write(fixture.path("loop-active"), "").unwrap();
    std::fs::write(fixture.path("settle"), "").unwrap();
    let attach = json!({"id":"attach","type":"attach_session","sessionId":ID,"mode":"control"});
    let project = daemon_data(daemon_request(&mut client, attach).await)["session"].clone();
    let future = "2099-03-05T15:03:10Z";
    let command =
        |payload: Value| json!({"type":"get_messages","probe":{"method":"schedule_resume","payload":payload}});
    let valid = command(json!({"at":future,"prompt":PROMPT}));
    let result = daemon_rpc(&mut client, &project, valid).await;
    assert_eq!(result["response"]["data"]["success"], true, "{result}");
    let original = list_scheduled_resumes(&fixture.db()).unwrap();
    assert_eq!(original.len(), 1);
    for payload in [
        json!({"at":future,"prompt":"new","sessionId":"other"}),
        json!({"at":future,"prompt":"  "}),
        json!({"at":"2099-03-05T15:03:10","prompt":"no zone"}),
        json!({"at":"2000-03-05T15:03:10Z","prompt":"past"}),
    ] {
        let result = daemon_rpc(&mut client, &project, command(payload)).await;
        assert_eq!(result["response"]["data"]["success"], false, "{result}");
        assert_eq!(list_scheduled_resumes(&fixture.db()).unwrap(), original);
    }
    drop(client);
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn managed_scheduled_resume_delivers_once_after_unload() {
    let fixture = RealDaemonFixture::new();
    let (mut server, mut client, original_runtime, deadline) = schedule_and_unload(&fixture).await;
    let receipt = first_receipt(&fixture).await;
    assert!(
        receipt["receivedAtMs"].as_i64().unwrap() >= deadline.as_millisecond(),
        "{receipt}"
    );
    let mail = &receipt["mail"]["relayed"];
    let main = json!({"sessionId":ID,"agentId":null});
    assert_eq!(mail["sender"], main);
    assert_eq!(mail["recipient"], main);
    assert_eq!(mail["message"]["fromAgentId"], "main");
    assert_eq!(mail["message"]["toAgentId"], "main");
    assert_eq!(mail["message"]["body"], PROMPT);
    assert_restarted(&mut client, &original_runtime).await;

    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(mail_receipts(&fixture), [receipt]);
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn managed_scheduled_resume_follows_earlier_main_mail() {
    let fixture = RealDaemonFixture::new();
    let (mut server, mut client, original_runtime, deadline) = schedule_and_unload(&fixture).await;
    let host = start_daemon_session(&fixture, &mut client).await;
    let attach = json!({"id":"attach-host","type":"attach_session","sessionId":host["sessionId"],"mode":"control"});
    daemon_data(daemon_request(&mut client, attach).await);
    let command = json!({"type":"call_tool","toolName":"send_agent_message",
        "params":{"toAgentId":"main","toSessionId":ID,"body":EARLY_MAIL}});
    let result = daemon_rpc(&mut client, &host, command).await;
    assert_eq!(result["response"]["success"], true, "{result}");
    assert_ne!(result["response"]["data"]["result"]["isError"], true, "{result}");

    let receipt = first_receipt(&fixture).await;
    assert!(
        receipt["receivedAtMs"].as_i64().unwrap() < deadline.as_millisecond(),
        "{receipt}"
    );
    let mail = &receipt["mail"]["relayed"];
    assert_eq!(mail["sender"]["sessionId"], host["sessionId"]);
    assert_eq!(mail["recipient"], json!({"sessionId":ID,"agentId":null}));
    assert_eq!(mail["message"]["body"], EARLY_MAIL);
    assert_restarted(&mut client, &original_runtime).await;

    let until = (deadline + Duration::from_secs(2)).duration_since(jiff::Timestamp::now());
    tokio::time::sleep(Duration::try_from(until).expect("deadline observation window remains")).await;
    let receipts = mail_receipts(&fixture);
    assert_eq!(receipts.len(), 2, "{receipts:?}");
    assert_eq!(receipts[0], receipt);
    assert_eq!(receipts[1]["mail"]["relayed"]["message"]["body"], PROMPT);
    assert!(receipts[1]["receivedAtMs"].as_i64().unwrap() >= deadline.as_millisecond());
    fixture.stop(&mut server).await;
}
