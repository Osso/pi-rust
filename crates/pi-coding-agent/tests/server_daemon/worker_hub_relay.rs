//! An ordinary daemon worker on a spoke reaches another host through its daemon:
//! its `host=` hub frames travel over the daemon's own hub link, never a connector of its own.

use super::*;
use serde_json::json;

const HUB: &str = "fake-hub";

/// A spoke daemon whose `server.hub` connector reaches a socket this test plays the hub on.
async fn start_spoke(
    fixture: &RealDaemonFixture,
) -> (tokio::process::Child, tokio::io::BufReader<UnixStream>, UnixListener) {
    let hub_runtime = fixture.path("hub");
    let listener = bind_test_daemon_socket(&hub_runtime);
    fixture.set_server_settings(json!({"hub":HUB,"hubCommand":[
        "env", format!("XDG_RUNTIME_DIR={}", hub_runtime.display()), env!("CARGO_BIN_EXE_pi"), "server", "--link"
    ]}));
    let (server, local) = fixture.start().await;
    (server, local, listener)
}

async fn accept_link(listener: &UnixListener) -> tokio::io::BufReader<UnixStream> {
    let mut link = tokio::io::BufReader::new(accept_test_daemon_socket(listener).await);
    assert_eq!(
        read_socket_frame(&mut link).await["type"].as_string().unwrap(),
        "link_hello"
    );
    link.get_mut()
        .write_all(format!("{}\n", json!({"type":"link_hello_ack","version":1,"hostId":HUB})).as_bytes())
        .await
        .unwrap();
    link
}

/// The next worker hub frame the spoke relays over its link.
async fn next_channel_frame(link: &mut tokio::io::BufReader<UnixStream>) -> (serde_json::Value, serde_json::Value) {
    tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            let mut line = String::new();
            assert_ne!(link.read_line(&mut line).await.unwrap(), 0, "the spoke link closed");
            let envelope: serde_json::Value = serde_json::from_str(&line).unwrap();
            if envelope["type"] == "link_channel" {
                return (envelope["channel"].clone(), envelope["frame"].clone());
            }
        }
    })
    .await
    .expect("the worker's hub frame arrives on the spoke's link")
}

async fn reply_on_channel(
    link: &mut tokio::io::BufReader<UnixStream>,
    channel: &serde_json::Value,
    request: &serde_json::Value,
    data: serde_json::Value,
) {
    let response = json!({"type":"response","id":request["id"],"command":request["type"],"success":true,"data":data});
    let envelope = json!({"type":"link_channel_frame","channel":channel,"frame":response});
    link.get_mut()
        .write_all(format!("{envelope}\n").as_bytes())
        .await
        .unwrap();
}

/// Answers the worker's remote tool session as the hub would, returning the start frame.
async fn serve_remote_bash(link: &mut tokio::io::BufReader<UnixStream>) -> serde_json::Value {
    let (channel, hello) = next_channel_frame(link).await;
    assert_eq!(hello["type"], "hello", "{hello}");
    reply_on_channel(link, &channel, &hello, json!({"version":1,"hostId":HUB})).await;
    let (start_channel, start) = next_channel_frame(link).await;
    assert_eq!(start_channel, channel);
    assert_eq!(start["type"], "start_session", "{start}");
    let session = json!({"sessionId":"remote-tool","runtimeInstanceId":"remote-runtime"});
    reply_on_channel(link, &channel, &start, json!({"session":session})).await;
    let (_, attach) = next_channel_frame(link).await;
    assert_eq!(attach["type"], "attach_session", "{attach}");
    reply_on_channel(
        link,
        &channel,
        &attach,
        json!({"runtimeInstanceId":"remote-runtime","mode":"control"}),
    )
    .await;
    let (_, call) = next_channel_frame(link).await;
    assert_eq!(call["type"], "session_rpc", "{call}");
    assert_eq!(call["command"]["type"], "call_tool", "{call}");
    let result = json!({"content":[{"type":"text","text":"ran on the hub"}]});
    reply_on_channel(
        link,
        &channel,
        &call,
        json!({"response":{"success":true,"data":{"result":result}}}),
    )
    .await;
    start
}

#[tokio::test]
async fn an_ordinary_spoke_worker_reaches_the_hub_through_its_daemon_link() {
    let fixture = RealDaemonFixture::new();
    let provider = MockProvider::start(&fixture).await;
    let (mut server, mut local, listener) = start_spoke(&fixture).await;
    let mut link = accept_link(&listener).await;
    let spoke_host =
        daemon_data(daemon_request(&mut local, json!({"id":"hello","type":"hello","version":1})).await)["hostId"]
            .clone();
    let session = start_daemon_session(&fixture, &mut local).await;
    let attach = json!({"id":"attach","type":"attach_session","sessionId":session["sessionId"],"mode":"control"});
    daemon_data(daemon_request(&mut local, attach).await);
    worker_rpc(
        &mut local,
        &session,
        json!({"type":"prompt","message":"Run bash on the hub"}),
    )
    .await;
    let (stream, _) = provider.request().await;
    reply_with_tool(
        stream,
        "remote-bash",
        "bash",
        json!({"command":"hostname","host":HUB}),
        None,
    )
    .await;

    let start = serve_remote_bash(&mut link).await;
    assert_eq!(start["hostId"], HUB);
    assert_eq!(start["toolSession"], true);
    assert_eq!(start["caller"]["hostId"], spoke_host);
    assert_eq!(start["caller"]["sessionId"], session["sessionId"]);
    assert_eq!(start["toolOwner"]["hostId"], spoke_host);

    let (stream, context) = provider.request().await;
    assert!(context.to_string().contains("ran on the hub"), "{context}");
    reply_with_tool(stream, "done", "end_turn", json!({"reason":"done"}), Some("Done.")).await;
    daemon_event(&mut local, |frame| frame["event"]["type"] == "agent_settled").await;
    let own_connection = tokio::time::timeout(Duration::from_millis(500), listener.accept()).await;
    assert!(own_connection.is_err(), "the worker opened its own hub connection");
    drop(local);
    fixture.stop(&mut server).await;
}
