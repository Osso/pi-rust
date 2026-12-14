//! Real hub and spoke with a project launcher fixture at the private pipe boundary.
use super::*;
use pi_coding_agent::core::session_control_db::list_runtime_mailbox_messages;
use serde_json::{Value, json};

type Client = tokio::io::BufReader<UnixStream>;

#[tokio::test]
async fn managed_main_exchanges_mail_over_the_daemon_link() {
    let hub = RealDaemonFixture::new();
    let target = RealDaemonFixture::new();
    hub.set_server_settings(json!({"hub":"origin","fileManagerPilot":true}));
    let command = &mut hub.server_command();
    let (mut server, mut client) = file_manager_pilot::launch(&hub, command.env("PI_SERVER_HOST_ID", "origin")).await;
    let start = json!({"id":"managed","type":"start_session","cwd":"/home/osso/file-manager"});
    let project = daemon_data(daemon_request(&mut client, start).await)["session"].clone();
    let attach = json!({"id":"attach","type":"attach_session","sessionId":"pilot","mode":"control"});
    daemon_data(daemon_request(&mut client, attach).await);
    let (mut spoke, mut remote) = computer_use::start_target(&hub, &target, &mut client).await;
    let peer = start_controlled_session(&target, &mut remote).await;
    check_inbound(&hub, &mut remote, &peer).await;
    let payload = json!({"toHost":"target","senderSessionId":"forged","recipientSessionId":peer["sessionId"],"body":"hello-remote"});
    let send = json!({"type":"get_messages","probe":{"method":"mailbox_send","payload":payload}});
    let sent = daemon_rpc(&mut client, &project, send).await;
    assert_eq!(sent["response"]["data"]["success"], true, "{sent}");
    check_reply(&mut remote, &peer).await;
    target.stop(&mut spoke).await;
    hub.stop(&mut server).await;
}

async fn check_inbound(hub: &RealDaemonFixture, remote: &mut Client, peer: &Value) {
    let params = json!({"toAgentId":"main","toHost":"origin","toSessionId":"pilot","body":"hello-managed","threadId":"managed-test"});
    let call = json!({"type":"call_tool","toolName":"send_agent_message","params":params});
    let result = daemon_rpc(remote, peer, call).await;
    let sent = &result["response"]["data"]["result"]["details"]["message"];
    assert_eq!(sent["body"], "hello-managed", "{result}");
    tokio::time::timeout(Duration::from_secs(10), async {
        while !hub.path("received").exists() || !list_runtime_mailbox_messages(hub.db()).unwrap().is_empty() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
    let mail: Value = serde_json::from_slice(&std::fs::read(hub.path("received")).unwrap()).unwrap();
    let message = &mail["relayed"]["message"];
    assert_eq!(message["senderHost"], "target");
    assert_eq!(message["senderSessionId"], peer["sessionId"]);
    assert_eq!(message["threadId"], "managed-test");
    assert_eq!(message["body"], "hello-managed");
    assert_eq!(message["id"], sent["id"]);
}

async fn check_reply(client: &mut Client, peer: &Value) {
    let until = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let result = daemon_rpc(client, peer, json!({"type":"get_messages"})).await;
        let messages = result["response"]["data"]["messages"].to_string();
        if messages.contains("hello-remote") {
            assert!(messages.contains("origin") && messages.contains("pilot"), "{messages}");
            assert!(!messages.contains("Not delivered yet"), "{messages}");
            break;
        }
        assert!(tokio::time::Instant::now() < until, "Missing reply: {result}");
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
}
