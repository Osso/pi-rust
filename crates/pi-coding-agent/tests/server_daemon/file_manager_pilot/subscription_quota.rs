use super::super::computer_use::start_target;
use super::*;

const LOGINS: &str = r#"[{"name":"a.json","provider":"claude","state":"ready","token":"sk-hidden","quota":{"weekly":{"used_percent":44.0,"resets_at":null},"five_hour":null}}]"#;

/// Only the hub's host has the CLI: a managed worker there and a session on a linked host both
/// get the quotas through the hub, without the fields that the contract does not name.
#[tokio::test]
async fn managed_and_linked_sessions_read_the_quotas_of_the_hub() {
    let hub = RealDaemonFixture::new();
    let target = RealDaemonFixture::new();
    hub.set_server_settings(json!({"hub":"origin","fileManagerPilot":true}));
    let program = hub.path("home/.cargo/bin/cliproxy");
    std::fs::create_dir_all(program.parent().unwrap()).unwrap();
    std::fs::write(&program, format!("#!/bin/sh\necho '{LOGINS}'\nexit 1\n")).unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();
    let mut command = hub.server_command();
    command.env("PI_SERVER_HOST_ID", "origin");
    let (mut server, mut client) = launch(&hub, &mut command).await;
    let start = json!({"id":"managed","type":"start_session","cwd":ROOT});
    let project = daemon_data(daemon_request(&mut client, start).await)["session"].clone();
    let (mut spoke, mut local) = start_target(&hub, &target, &mut client).await;
    let linked = start_daemon_session(&target, &mut local).await;
    for (client, session) in [(&mut client, &project), (&mut local, &linked)] {
        let attach = json!({"id":"attach","type":"attach_session","sessionId":session["sessionId"],"mode":"control"});
        daemon_data(daemon_request(client, attach).await);
    }

    let expected = json!([{"name":"a.json","provider":"claude","state":"ready",
        "quota":{"weekly":{"used_percent":44,"resets_at":null},"five_hour":null}}]);
    // Pi Desktop asks on its hub connection and names the hub's own host.
    let frame = json!({"id":"quotas","type":"list_subscription_quotas","hostId":"origin"});
    assert_eq!(daemon_data(daemon_request(&mut client, frame).await), expected);
    let probe = |payload| json!({"type":"get_messages","probe":{"method":"subscription_quota","payload":payload}});
    let managed = daemon_rpc(&mut client, &project, probe(json!({}))).await["response"]["data"].clone();
    assert_eq!(managed["data"], expected, "{managed}");
    let refused = daemon_rpc(&mut client, &project, probe(json!({"provider":"other"}))).await;
    let refused = &refused["response"]["data"];
    assert_eq!(refused["error"], "provider must be claude or codex", "{refused}");

    let tool = json!({"type":"call_tool","toolName":"subscription_quota","params":{"provider":"claude"}});
    let reply = daemon_rpc(&mut local, &linked, tool).await;
    let text = reply["response"]["data"]["result"]["content"][0]["text"]
        .as_str()
        .unwrap();
    assert_eq!(serde_json::from_str::<serde_json::Value>(text).unwrap(), expected);
    target.stop(&mut spoke).await;
    hub.stop(&mut server).await;
}
