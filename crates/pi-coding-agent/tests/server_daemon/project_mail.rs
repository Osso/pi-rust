use super::*;
use pi_coding_agent::core::session_control_db::list_runtime_mailbox_messages;
use serde_json::{Value, json};

#[tokio::test]
async fn managed_main_exchanges_mail_over_the_daemon_link() {
    let hub = RealDaemonFixture::new();
    let target = RealDaemonFixture::new();
    let (mut server, mut client, project) = computer_use::start_origin(&hub, true).await;
    let (mut spoke, mut remote) = computer_use::start_target(&hub, &target, &mut client).await;
    let peer = start_controlled_session(&target, &mut remote).await;
    send(&mut remote, &peer, "origin", &project, "hello-managed").await;
    send(&mut client, &project, "target", &peer, "hello-remote").await;
    delivered(&mut client, &project, "target", &peer, "hello-managed").await;
    delivered(&mut remote, &peer, "origin", &project, "hello-remote").await;
    for fixture in [&hub, &target] {
        let rows = list_runtime_mailbox_messages(fixture.db()).unwrap();
        assert!(
            !rows.iter().any(|m| m.body.to_utf8_lossy().contains("hello-")),
            "{rows:?}"
        );
    }
    target.stop(&mut spoke).await;
    hub.stop(&mut server).await;
}

type Client = tokio::io::BufReader<UnixStream>;

async fn send(client: &mut Client, from: &Value, host: &str, to: &Value, body: &str) {
    let params =
        json!({"toAgentId":"main","toHost":host,"toSessionId":to["sessionId"],"body":body,"threadId":"managed-test"});
    let call = json!({"type":"call_tool","toolName":"send_agent_message","params":params});
    let result = daemon_rpc(client, from, call).await;
    assert_eq!(result["response"]["success"], true, "{result}");
    assert_ne!(result["response"]["data"]["result"]["isError"], true, "{result}");
}

async fn delivered(client: &mut Client, to: &Value, host: &str, from: &Value, body: &str) {
    let until = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let result = daemon_rpc(client, to, json!({"type":"get_messages"})).await;
        let messages = result["response"]["data"]["messages"].to_string();
        if messages.contains(body) {
            assert!(
                messages.contains(host) && messages.contains(from["sessionId"].as_str().unwrap()),
                "{messages}"
            );
            assert!(!messages.contains("Not delivered yet"), "{messages}");
            break;
        }
        assert!(tokio::time::Instant::now() < until, "Missing {body}: {result}");
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
}
