//! Real hub and spoke with a project launcher fixture at the private pipe boundary.
use super::*;
use pi_coding_agent::core::session_control_db::{RuntimeMailboxMessageKind, list_runtime_mailbox_messages};
use serde_json::{Value, json};

type Client = tokio::io::BufReader<UnixStream>;

#[tokio::test]
async fn remote_mail_checks_the_target_session_online_and_on_reconnect() {
    let hub = RealDaemonFixture::new();
    let target = RealDaemonFixture::new();
    hub.set_server_settings(json!({"hub":"origin"}));
    let mut server = hub.server_command().env("PI_SERVER_HOST_ID", "origin").spawn().unwrap();
    let mut client = Client::new(connect_to_starting_daemon(&mut server, &hub.path("runtime/pi/server.sock")).await);
    let sender = start_controlled_session(&hub, &mut client).await;
    target.seed_ended_session("archived");
    let saved = json!([{"cwd":"/home/osso/file-manager","projectFile":"/home/osso/file-manager/.pi/pilot.jsonl","sessionId":"saved","stopped":true}]);
    std::fs::write(target.path("agent/server-sessions.json"), saved.to_string()).unwrap();
    let queued = send_remote(&mut client, &sender, "offline-unknown").await;
    assert_queued_for_target(&queued);
    let (mut spoke, mut remote) = computer_use::start_target(&hub, &target, &mut client).await;
    let peer = start_controlled_session(&target, &mut remote).await;
    daemon_data(
        daemon_request(
            &mut remote,
            json!({"id":"archive","type":"archive_session","sessionId":"archived"}),
        )
        .await,
    );
    for id in [sender["sessionId"].as_str().unwrap(), "archived"] {
        let error = send_remote(&mut client, &sender, id).await;
        let text = error["response"]["data"]["result"]["content"][0]["text"]
            .as_str()
            .unwrap();
        assert!(
            text.contains("unknown_session") && text.contains(id) && text.contains("target"),
            "{error}"
        );
    }
    let known = send_remote(&mut client, &sender, peer["sessionId"].as_str().unwrap()).await;
    assert_queued_for_target(&known);
    wait_for_message(&mut remote, &peer, &["hello-remote"]).await;
    wait_for_message(&mut client, &sender, &["unknown_session", "offline-unknown", "target"]).await;
    assert!(
        list_runtime_mailbox_messages(target.db())
            .unwrap()
            .iter()
            .all(|m| m.recipient.session_id == peer["sessionId"].as_str().unwrap())
    );
    let saved = send_remote(&mut client, &sender, "saved").await;
    assert_queued_for_target(&saved);
    tokio::time::timeout(Duration::from_secs(8), async {
        while !list_runtime_mailbox_messages(target.db())
            .unwrap()
            .iter()
            .any(|m| m.recipient.session_id == "saved" && m.body == "hello-remote")
        {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .unwrap();
    target.stop(&mut spoke).await;
    hub.stop(&mut server).await;
}

fn assert_queued_for_target(result: &Value) {
    let receipt = &result["response"]["data"]["result"]["content"][0]["text"];
    assert_eq!(receipt, "Queued message for relay to target.", "{result}");
}

async fn send_remote(client: &mut Client, sender: &Value, id: &str) -> Value {
    let params = json!({"toAgentId":"main","toHost":"target","toSessionId":id,"body":"hello-remote"});
    daemon_rpc(
        client,
        sender,
        json!({"type":"call_tool","toolName":"send_agent_message","params":params}),
    )
    .await
}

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
    let missing = json!({"type":"get_messages","probe":{"method":"mailbox_send","payload":{"toHost":"target","recipientSessionId":"missing","body":"offline"}}});
    let queued = daemon_rpc(&mut client, &project, missing.clone()).await;
    assert_eq!(queued["response"]["data"]["success"], true, "{queued}");
    // A known session without a running worker, as after an explicit stop.
    target.seed_ended_session("stopped");
    let (mut spoke, mut remote) = computer_use::start_target(&hub, &target, &mut client).await;
    let peer = start_controlled_session(&target, &mut remote).await;
    let failed = daemon_rpc(&mut client, &project, missing).await;
    assert_eq!(failed["response"]["data"]["success"], false, "{failed}");
    assert!(
        failed["response"]["data"]["error"]
            .to_string()
            .contains("unknown_session"),
        "{failed}"
    );
    let notice = take_project_mail(&hub).await;
    assert_eq!(notice["kind"], "system");
    assert!(notice["body"].to_string().contains("unknown_session"), "{notice}");
    let stopped = json!({"type":"get_messages","probe":{"method":"mailbox_send","payload":{"toHost":"target","recipientSessionId":"stopped","body":"are you there"}}});
    let sent = daemon_rpc(&mut client, &project, stopped).await;
    assert_eq!(sent["response"]["data"]["success"], true, "{sent}");
    let notice = take_project_mail(&hub).await;
    assert_eq!(notice["kind"], "system");
    assert!(notice["body"].to_string().contains("Not delivered yet"), "{notice}");
    check_inbound(&hub, &mut remote, &peer).await;
    check_inbound_sub_agent_mail(&hub, &target, &peer, "message_1", None).await;
    // 2026-12-29: the result of a remote call that lost its link stayed in the host inbox.
    let job = "remote-job:target:job:1:completed";
    check_inbound_sub_agent_mail(&hub, &target, &peer, job, None).await;
    // The same result when a sub-agent of the project made the call.
    let job = "remote-job:target:job:2:completed";
    check_inbound_sub_agent_mail(&hub, &target, &peer, job, Some("agent_7")).await;
    let payload = json!({"toHost":"target","senderSessionId":"forged","recipientSessionId":peer["sessionId"],"body":"hello-remote"});
    let send = json!({"type":"get_messages","probe":{"method":"mailbox_send","payload":payload}});
    let sent = daemon_rpc(&mut client, &project, send).await;
    assert_eq!(sent["response"]["data"]["success"], true, "{sent}");
    wait_for_message(&mut remote, &peer, &["hello-remote", "origin", "pilot"]).await;
    target.stop(&mut spoke).await;
    hub.stop(&mut server).await;
}

async fn check_inbound(hub: &RealDaemonFixture, remote: &mut Client, peer: &Value) {
    let params = json!({"toAgentId":"main","toHost":"origin","toSessionId":"pilot","body":"hello-managed","threadId":"managed-test"});
    let call = json!({"type":"call_tool","toolName":"send_agent_message","params":params});
    let result = daemon_rpc(remote, peer, call).await;
    let sent = &result["response"]["data"]["result"]["details"]["message"];
    assert_eq!(sent["body"], "hello-managed", "{result}");
    let message = take_project_mail(hub).await;
    assert_eq!(message["senderHost"], "target");
    assert_eq!(message["senderSessionId"], peer["sessionId"]);
    assert_eq!(message["threadId"], "managed-test");
    assert_eq!(message["body"], "hello-managed");
    assert_eq!(message["id"], sent["id"]);
}

/// 2026-12-23: mail that a remote sub-agent sent to a project main stayed in the host inbox.
async fn check_inbound_sub_agent_mail(
    hub: &RealDaemonFixture,
    target: &RealDaemonFixture,
    peer: &Value,
    id: &str,
    recipient_agent: Option<&str>,
) {
    use pi_coding_agent::core::session_control_db::{
        EnqueueStoredRuntimeMailboxMessageInput, RuntimeMailboxAddress, RuntimeMailboxStoreRef,
        enqueue_stored_runtime_mailbox_message,
    };
    let kind = if id.starts_with("remote-job:") {
        RuntimeMailboxMessageKind::System
    } else {
        RuntimeMailboxMessageKind::Message
    };
    let input = EnqueueStoredRuntimeMailboxMessageInput {
        recipient_host: Some("origin".into()),
        recipient: RuntimeMailboxAddress {
            agent_id: recipient_agent.map(Into::into),
            session_id: "pilot".into(),
        },
        sender: RuntimeMailboxAddress {
            agent_id: Some("agent_1".into()),
            session_id: peer["sessionId"].as_str().unwrap().into(),
        },
        kind,
        store_ref: RuntimeMailboxStoreRef {
            session_path: "/child.jsonl".into(),
            message_id: id.into(),
        },
        message: pi_js_compat::js_json!({
            "id":id,"kind":kind,"status":"pending","fromAgentId":"agent_1","toAgentId":recipient_agent.unwrap_or("main"),
            "body":"hello-from-child","fileRefs":[{"path":"/tmp/report.md"}],
        }),
        updated_at: None,
    };
    enqueue_stored_runtime_mailbox_message(target.db(), &input).unwrap();
    let message = take_project_mail(hub).await;
    assert_eq!(message["id"], id);
    assert_eq!(message["body"], "hello-from-child");
    assert_eq!(message["recipientAgentId"].as_str(), recipient_agent);
    assert_eq!(message["senderAgentId"], "agent_1");
}

async fn take_project_mail(hub: &RealDaemonFixture) -> Value {
    tokio::time::timeout(Duration::from_secs(10), async {
        while !hub.path("received").exists() || !list_runtime_mailbox_messages(hub.db()).unwrap().is_empty() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
    let mail: Value = serde_json::from_slice(&std::fs::read(hub.path("received")).unwrap()).unwrap();
    std::fs::remove_file(hub.path("received")).unwrap();
    mail["relayed"]["message"].clone()
}

async fn wait_for_message(client: &mut Client, peer: &Value, expected: &[&str]) {
    let until = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let result = daemon_rpc(client, peer, json!({"type":"get_messages"})).await;
        let messages = result["response"]["data"]["messages"].to_string();
        if expected.iter().all(|s| messages.contains(s)) {
            assert!(!messages.contains("Not delivered yet"), "{messages}");
            break;
        }
        assert!(tokio::time::Instant::now() < until, "Missing reply: {result}");
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
}
