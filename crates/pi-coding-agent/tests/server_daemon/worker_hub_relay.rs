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

/// `pi server --link HOST_ID`, the forced command of a key for a machine that is only controlled.
#[tokio::test]
async fn a_host_bound_link_admits_only_that_machine_and_starts_no_work_on_the_hub() {
    let hub = RealDaemonFixture::new();
    hub.set_server_settings(json!({"hub":"origin"}));
    let mut server = hub.server_command().env("PI_SERVER_HOST_ID", "origin").spawn().unwrap();
    let socket = hub.path("runtime/pi/server.sock");
    drop(connect_to_starting_daemon(&mut server, &socket).await);
    let connector = |input: Vec<serde_json::Value>| {
        let runtime = hub.path("runtime");
        async move {
            let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_pi"))
                .args(["server", "--link", "bound"])
                .env("XDG_RUNTIME_DIR", runtime)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .kill_on_drop(true)
                .spawn()
                .unwrap();
            let lines: String = input.iter().map(|frame| format!("{frame}\n")).collect();
            child.stdin.as_mut().unwrap().write_all(lines.as_bytes()).await.unwrap();
            child
        }
    };
    let link = |host: &str| json!({"type":"link_hello","version":1,"hostId":host,"serverInstanceId":"instance"});
    let list = json!({"id":"list","type":"list_sessions"});
    for first in [list.clone(), link("other")] {
        let child = connector(vec![first, list.clone()]).await;
        let output = tokio::time::timeout(Duration::from_secs(10), child.wait_with_output())
            .await
            .expect("the refused connector exits")
            .unwrap();
        assert!(!output.status.success());
        assert!(output.stdout.is_empty(), "{:?}", output.stdout);
        let error = String::from_utf8_lossy(&output.stderr).into_owned();
        assert!(error.contains("only the machine link of bound"), "{error}");
    }
    let start = json!({"id":"start","type":"start_session","cwd":"/tmp","toolSession":true});
    let channel = json!({"type":"link_channel","channel":"c1","frame":start});
    let receive = json!({"type":"link_request","frame":{"id":"move","type":"move_session_receive"}});
    let requests = json!({"type":"link_request","frame":{"id":"requests","type":"user_requests","request":"{\"action\":\"list\"}"}});
    let mut child = connector(vec![link("bound"), channel, receive, requests]).await;
    let mut output = tokio::io::BufReader::new(child.stdout.take().unwrap());
    let mut replies = std::collections::HashMap::new();
    tokio::time::timeout(Duration::from_secs(10), async {
        while replies.len() < 3 {
            let mut line = String::new();
            assert_ne!(output.read_line(&mut line).await.unwrap(), 0, "the link closed");
            let frame: serde_json::Value = serde_json::from_str(&line).unwrap();
            assert_ne!(frame["type"], "link_hello_rejected", "{frame}");
            if frame["type"] == "link_channel_frame" || frame["type"] == "link_reply" {
                replies.insert(
                    frame["frame"]["id"].as_str().unwrap().to_owned(),
                    frame["frame"].clone(),
                );
            }
        }
    })
    .await
    .expect("the hub answers all requests");
    for id in ["start", "move"] {
        assert_eq!(replies[id]["error"]["code"], "not_allowed", "{replies:?}");
    }
    // The stored requests depend on `trackerHosts` of the hub, not on the kind of link.
    let refusal = replies["requests"]["error"]["message"].as_str().unwrap();
    assert!(refusal.contains("no trackerHosts entry for bound"), "{refusal}");
    drop(child);
    hub.stop(&mut server).await;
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

/// The hub's answer to one frame a spoke worker sent on `channel`.
async fn channel_reply(
    link: &mut tokio::io::BufReader<UnixStream>,
    channel: &str,
    frame: serde_json::Value,
) -> serde_json::Value {
    let id = frame["id"].clone();
    let envelope = json!({"type":"link_channel","channel":channel,
        "peer":{"hostId":"origin","sessionId":"origin-session"},"frame":frame});
    link.get_mut()
        .write_all(format!("{envelope}\n").as_bytes())
        .await
        .unwrap();
    daemon_event(link, |reply| {
        reply["type"] == "link_channel_frame" && reply["frame"]["id"] == id
    })
    .await["frame"]
        .clone()
}

/// A hub daemon on host `target` with a link from host `origin`.
async fn start_hub_linked_to_origin(
    hub: &RealDaemonFixture,
    allow_remote_execution: bool,
) -> (tokio::process::Child, tokio::io::BufReader<UnixStream>) {
    hub.set_server_settings(json!({"hub":"target","allowRemoteExecution":allow_remote_execution}));
    let mut server = hub.server_command().env("PI_SERVER_HOST_ID", "target").spawn().unwrap();
    let socket = hub.path("runtime/pi/server.sock");
    let mut link = tokio::io::BufReader::new(connect_to_starting_daemon(&mut server, &socket).await);
    let hello = json!({"type":"link_hello","version":1,"hostId":"origin","serverInstanceId":"origin-1"});
    link.get_mut().write_all(format!("{hello}\n").as_bytes()).await.unwrap();
    daemon_event(&mut link, |frame| frame["type"] == "link_hello_ack").await;
    (server, link)
}

/// The reverse direction: a spoke worker's tool session on the hub is remote execution. The hub
/// applies `allowRemoteExecution` and binds the grant the spoke daemon injected (live
/// 2026-12-15: the hub dropped the grant, so browser use for the tool session was refused).
#[tokio::test]
async fn the_hub_admits_a_spoke_workers_tool_session_only_with_its_remote_grant() {
    use pi_coding_agent::cli::server_remote_grants::{Grantee, RemoteGrantStore};
    let hub = RealDaemonFixture::new();
    let (mut server, mut link) = start_hub_linked_to_origin(&hub, false).await;
    let grantee = Grantee {
        host_id: "origin".into(),
        session_id: "origin-session".into(),
    };
    let token = RemoteGrantStore::new(hub.path("agent"))
        .issue_remote_grant(&grantee)
        .unwrap();
    let start = |id: &str| {
        json!({"id":id,"type":"start_session","hostId":"target","toolSession":true,"cwd":hub.path("work"),
            "caller":{"hostId":"origin","sessionId":"origin-session","agentId":"main"}})
    };

    let refused = channel_reply(&mut link, "worker-1", start("ungranted")).await;
    assert_eq!(refused["error"]["code"], "remote_execution_refused", "{refused}");
    let mut granted = start("granted");
    granted["grant"] = json!(token.to_utf8_lossy());
    let started = channel_reply(&mut link, "worker-1", granted).await;
    assert_eq!(started["success"], true, "{started}");
    drop(link);
    hub.stop(&mut server).await;
}

/// `spawn_agent` with `grantHostAccess`: the parent on a spoke starts a child on the hub and
/// delivers a grant for its own host. The hub stores it only for that parent's child.
#[tokio::test]
async fn the_hub_stores_a_spoke_parents_grant_only_for_its_own_child() {
    use pi_coding_agent::cli::server_remote_grants::RemoteGrantStore;
    let hub = RealDaemonFixture::new();
    let (mut server, mut link) = start_hub_linked_to_origin(&hub, true).await;
    let start = json!({"id":"child","type":"start_session","hostId":"target","cwd":hub.path("work"),
        "parent":{"hostId":"origin","sessionId":"origin-session","agentId":"agent_1"}});
    let started = channel_reply(&mut link, "worker-1", start).await;
    assert_eq!(started["success"], true, "{started}");
    let child = started["data"]["session"]["sessionId"].as_str().unwrap().to_owned();
    let grant = |id: &str, session: &str| {
        json!({"id":id,"type":"store_remote_grant","hostId":"target","sessionId":session,
            "grantorHostId":"origin","token":"child-token"})
    };

    let stored = channel_reply(&mut link, "worker-1", grant("own", &child)).await;
    assert_eq!(stored["success"], true, "{stored}");
    let held = RemoteGrantStore::new(hub.path("agent"))
        .read_held_remote_grant(&child, &"origin".into())
        .unwrap();
    assert_eq!(held, Some("child-token".into()));

    let refused = channel_reply(&mut link, "worker-1", grant("foreign", "other-session")).await;
    assert_eq!(refused["error"]["code"], "not_allowed", "{refused}");
    drop(link);
    hub.stop(&mut server).await;
}
