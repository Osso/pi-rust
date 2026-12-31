//! Pi server control capability behaviour against a real daemon and a real worker descendant.

use super::*;
use pi_coding_agent::core::session_control_db::SessionCapability;
use serde_json::json;

const PROBE: &str = r#"
import json, socket, sys
path, request_path = sys.argv[1], sys.argv[2]
frame = json.loads(open(request_path).read())
stream = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
stream.connect(path)
stream.sendall((json.dumps({"id":"h","type":"hello","version":1}) + "\n").encode())
reader = stream.makefile("r")
for line in reader:
    obj = json.loads(line)
    if obj.get("type") == "response" and obj.get("id") == "h":
        break
stream.sendall((json.dumps(frame) + "\n").encode())
for line in reader:
    obj = json.loads(line)
    if obj.get("type") == "response" and obj.get("id") == frame.get("id"):
        print(json.dumps(obj))
        break
"#;

fn write_probe(fixture: &RealDaemonFixture) -> std::path::PathBuf {
    let script = fixture.path("work/server-control-probe.py");
    std::fs::write(&script, PROBE).unwrap();
    script
}

pub(super) async fn session_socket_request(
    fixture: &RealDaemonFixture,
    client: &mut tokio::io::BufReader<UnixStream>,
    session: &serde_json::Value,
    frame: serde_json::Value,
) -> serde_json::Value {
    let script = write_probe(fixture);
    let request = fixture.path("work/server-control-request.json");
    std::fs::write(&request, serde_json::to_vec(&frame).unwrap()).unwrap();
    let socket = fixture.path("runtime/pi/server.sock");
    let command = format!(
        "python3 '{}' '{}' '{}'",
        script.display(),
        socket.display(),
        request.display()
    );
    let call = json!({"type":"call_tool","toolName":"bash","params":{"command":command}});
    let result = worker_rpc(client, session, call).await;
    let text = result["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_else(|| panic!("bash result text: {result}"));
    let line = text
        .lines()
        .find(|line| line.trim_start().starts_with('{'))
        .unwrap_or_else(|| panic!("no JSON reply in {text:?}"));
    serde_json::from_str(line).unwrap()
}

async fn tool_result_text(
    client: &mut tokio::io::BufReader<UnixStream>,
    session: &serde_json::Value,
    tool: &str,
    params: serde_json::Value,
) -> String {
    let call = json!({"type":"call_tool","toolName":tool,"params":params});
    let result = worker_rpc(client, session, call).await;
    result["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_else(|| panic!("tool result text: {result}"))
        .to_owned()
}

async fn start_agent_and_target(
    fixture: &RealDaemonFixture,
    user: &mut tokio::io::BufReader<UnixStream>,
) -> (serde_json::Value, serde_json::Value) {
    let target = start_daemon_session(fixture, user).await;
    let agent = start_daemon_session(fixture, user).await;
    daemon_data(
        daemon_request(
            user,
            json!({"id":"attach-agent","type":"attach_session","sessionId":agent["sessionId"],"mode":"control"}),
        )
        .await,
    );
    (agent, target)
}

async fn assert_agent_without_grant_is_refused(
    fixture: &RealDaemonFixture,
    user: &mut tokio::io::BufReader<UnixStream>,
    agent: &serde_json::Value,
    target: &serde_json::Value,
) {
    let agent_id = agent["sessionId"].as_str().unwrap();
    let target_id = target["sessionId"].as_str().unwrap();
    let target_runtime = target["runtimeInstanceId"].as_str().unwrap();
    let start = session_socket_request(
        fixture,
        user,
        agent,
        json!({"id":"start","type":"start_session","cwd":fixture.path("work")}),
    )
    .await;
    assert_eq!(start["success"], false, "{start}");
    assert_eq!(start["error"]["code"], "not_allowed", "{start}");
    assert!(
        start["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains(agent_id)),
        "{start}"
    );
    let stop = session_socket_request(
        fixture,
        user,
        agent,
        json!({"id":"stop","type":"stop_session","sessionId":target_id,"runtimeInstanceId":target_runtime}),
    )
    .await;
    assert_eq!(stop["error"]["code"], "not_allowed", "{stop}");
    let settings = session_socket_request(
        fixture,
        user,
        agent,
        json!({"id":"flag","type":"set_computer_use","sessionId":target_id,"enabled":true}),
    )
    .await;
    assert_eq!(settings["error"]["code"], "not_allowed", "{settings}");
    let self_control = session_socket_request(
        fixture,
        user,
        agent,
        json!({"id":"self","type":"set_server_control","sessionId":agent_id,"enabled":true}),
    )
    .await;
    assert_eq!(self_control["error"]["code"], "not_allowed", "{self_control}");
    let attach = session_socket_request(
        fixture,
        user,
        agent,
        json!({"id":"attach","type":"attach_session","sessionId":target_id,"mode":"observe"}),
    )
    .await;
    assert_eq!(attach["error"]["code"], "not_allowed", "{attach}");
    let read = read_session_file::read_request(target_id, "shot.png");
    let read = session_socket_request(fixture, user, agent, read).await;
    assert_eq!(read["error"]["code"], "not_allowed", "{read}");
    let log = std::fs::read_to_string(fixture.path("daemon.log")).unwrap();
    let refusal =
        format!("refused command attach_session: Pi server control is off for session {agent_id}; target={target_id} ");
    assert!(log.contains(&refusal), "{log}");
    let unknown = session_socket_request(
        fixture,
        user,
        agent,
        json!({"id":"gone","type":"attach_session","sessionId":"gone-session","mode":"control"}),
    )
    .await;
    assert_eq!(unknown["error"]["code"], "unknown_session", "{unknown}");

    let list = session_socket_request(fixture, user, agent, json!({"id":"list","type":"list_sessions"})).await;
    assert_eq!(list["success"], true, "{list}");
    let ids: Vec<_> = list["data"]["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|session| session["sessionId"].as_str())
        .collect();
    assert!(ids.contains(&agent_id), "{list}");
    assert!(ids.contains(&target_id), "{list}");
    let message = session_socket_request(
        fixture,
        user,
        agent,
        json!({
            "id":"message","type":"send_session_message","sessionId":"missing-session","message":"hello"
        }),
    )
    .await;
    assert_ne!(message["error"]["code"], "not_allowed", "{message}");
    let resume = tool_result_text(user, agent, "resume_session", json!({"id":target_id})).await;
    assert!(resume.contains("Pi server control is off"), "{resume}");
}

async fn assert_agent_with_grant_is_allowed(
    fixture: &RealDaemonFixture,
    user: &mut tokio::io::BufReader<UnixStream>,
    agent: &serde_json::Value,
    target_id: &str,
    target_runtime: &str,
) {
    let agent_id = agent["sessionId"].as_str().unwrap();
    daemon_data(
        daemon_request(
            user,
            json!({"id":"grant","type":"set_server_control","sessionId":agent_id,"enabled":true}),
        )
        .await,
    );
    let listed = daemon_data(
        daemon_request(
            user,
            json!({"id":"list-granted","type":"list_sessions","includeEnded":true}),
        )
        .await,
    );
    let granted = listed["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|session| session["sessionId"] == agent_id)
        .unwrap();
    assert_eq!(granted["serverControl"], true, "{listed}");
    let flags = daemon_data(daemon_request(user, json!({"id":"list-flags","type":"list_server_control"})).await);
    assert!(
        flags["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|flag| flag["sessionId"] == agent_id),
        "{flags}"
    );

    let started = session_socket_request(
        fixture,
        user,
        agent,
        json!({"id":"start-ok","type":"start_session","cwd":fixture.path("work")}),
    )
    .await;
    assert_eq!(started["success"], true, "{started}");
    let started_id = started["data"]["session"]["sessionId"].as_str().unwrap();
    assert!(!started_id.is_empty());
    let settings = session_socket_request(
        fixture,
        user,
        agent,
        json!({"id":"flag-ok","type":"set_browser_use","sessionId":target_id,"enabled":true}),
    )
    .await;
    assert_eq!(settings["success"], true, "{settings}");
    for (command, enabled) in [
        ("set_allow_deployments", true),
        ("set_allow_deployments", false),
        ("set_journal_access", true),
        ("set_journal_access", false),
    ] {
        let denied = session_socket_request(
            fixture,
            user,
            agent,
            json!({"id":"deploy","type":command,"sessionId":agent_id,"enabled":enabled}),
        )
        .await;
        assert_eq!(denied["error"]["code"], "not_allowed", "{denied}");
        assert_eq!(
            denied["error"]["message"],
            "Only a local user or a local main with its own server control can change another session's Release Manager permissions"
        );
    }
    let stop = session_socket_request(
        fixture,
        user,
        agent,
        json!({
            "id":"stop-ok","type":"stop_session","sessionId":target_id,"runtimeInstanceId":target_runtime
        }),
    )
    .await;
    assert_eq!(stop["success"], true, "{stop}");
    let attach = session_socket_request(
        fixture,
        user,
        agent,
        json!({
            "id":"attach-ok","type":"attach_session","sessionId":started_id,"mode":"observe"
        }),
    )
    .await;
    assert_eq!(attach["success"], true, "{attach}");
}

#[tokio::test]
async fn server_control_gates_socket_commands_and_keeps_list_and_messaging_open() {
    let fixture = RealDaemonFixture::new();
    let (mut server, mut user) = fixture.start().await;
    let (agent, target) = start_agent_and_target(&fixture, &mut user).await;
    assert_agent_without_grant_is_refused(&fixture, &mut user, &agent, &target).await;
    let target_id = target["sessionId"].as_str().unwrap();
    let target_runtime = target["runtimeInstanceId"].as_str().unwrap();
    assert_agent_with_grant_is_allowed(&fixture, &mut user, &agent, target_id, target_runtime).await;
    drop(user);
    fixture.stop(&mut server).await;
}

/// `/grants` runs in the session's worker, so its request reaches the server as an agent request.
#[tokio::test]
async fn a_session_without_server_control_lists_only_its_own_grants() {
    let fixture = RealDaemonFixture::new();
    let (mut server, mut user) = fixture.start().await;
    let (agent, target) = start_agent_and_target(&fixture, &mut user).await;
    for source in ["broker", "network"] {
        let own =
            json!({"id":"own","type":"session_grants","sessionId":agent["sessionId"],"action":"list","source":source});
        let own = session_socket_request(&fixture, &mut user, &agent, own).await;
        assert_ne!(own["error"]["code"], "not_allowed", "{own}");
        let other = json!({"id":"other","type":"session_grants","sessionId":target["sessionId"],"action":"list","source":source});
        let other = session_socket_request(&fixture, &mut user, &agent, other).await;
        assert_eq!(other["error"]["code"], "not_allowed", "{other}");
    }
    let sudo =
        json!({"id":"sudo","type":"session_grants","sessionId":agent["sessionId"],"action":"list","source":"authsudo"});
    let sudo = session_socket_request(&fixture, &mut user, &agent, sudo).await;
    assert_eq!(sudo["error"]["code"], "not_allowed", "{sudo}");
    drop(user);
    fixture.stop(&mut server).await;
}

async fn start_hub_and_target() -> (
    RealDaemonFixture,
    tokio::process::Child,
    tokio::io::BufReader<UnixStream>,
    RealDaemonFixture,
    tokio::process::Child,
    tokio::io::BufReader<UnixStream>,
) {
    let hub = RealDaemonFixture::new();
    hub.set_server_settings(json!({"hub":"hub-host"}));
    let mut hub_server = hub
        .server_command()
        .env("PI_SERVER_HOST_ID", "hub-host")
        .spawn()
        .unwrap();
    let mut hub_client = tokio::io::BufReader::new(
        connect_to_starting_daemon(&mut hub_server, &hub.path("runtime/pi/server.sock")).await,
    );
    let target = RealDaemonFixture::new();
    let runtime = format!("XDG_RUNTIME_DIR={}", hub.path("runtime").display());
    let link = ["env", &runtime, env!("CARGO_BIN_EXE_pi"), "server", "--link"];
    target.set_server_settings(json!({"hub":"hub-host","allowRemoteExecution":true,"hubCommand":link}));
    let mut target_server = target
        .server_command()
        .env("PI_SERVER_HOST_ID", "target-host")
        .spawn()
        .unwrap();
    let target_client = tokio::io::BufReader::new(
        connect_to_starting_daemon(&mut target_server, &target.path("runtime/pi/server.sock")).await,
    );
    tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            let reply = daemon_request(
                &mut hub_client,
                json!({"id":"probe","type":"hello","version":1,"hostId":"target-host"}),
            )
            .await;
            if reply["data"]["hostId"] == "target-host" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
    (hub, hub_server, hub_client, target, target_server, target_client)
}

#[tokio::test]
async fn hub_forwarded_tool_session_start_and_attach_need_only_its_caller() {
    let (hub, mut hub_server, mut hub_client, target, mut target_server, target_client) = start_hub_and_target().await;
    let agent = start_daemon_session(&hub, &mut hub_client).await;
    daemon_data(
        daemon_request(
            &mut hub_client,
            json!({"id":"attach","type":"attach_session","sessionId":agent["sessionId"],"mode":"control"}),
        )
        .await,
    );
    let agent_id = agent["sessionId"].as_str().unwrap().to_owned();
    let started = session_socket_request(
        &hub,
        &mut hub_client,
        &agent,
        json!({
            "id":"tool-start","type":"start_session","hostId":"target-host",
            "cwd":target.path("work"),"toolSession":true,
            "caller":{"hostId":"hub-host","sessionId":agent_id,"agentId":"main"}
        }),
    )
    .await;
    assert_eq!(started["success"], true, "{started}");
    let tool_id = started["data"]["session"]["sessionId"].as_str().unwrap();
    let attached = session_socket_request(
        &hub,
        &mut hub_client,
        &agent,
        json!({
            "id":"tool-attach","type":"attach_session","hostId":"target-host",
            "sessionId":tool_id,"mode":"control"
        }),
    )
    .await;
    assert_eq!(attached["success"], true, "{attached}");
    drop(hub_client);
    drop(target_client);
    hub.stop(&mut hub_server).await;
    target.stop(&mut target_server).await;
}

#[tokio::test]
async fn hub_forwards_the_session_identity_and_the_target_follows_the_origin_roots_grant() {
    let (hub, mut hub_server, mut hub_client, target, mut target_server, target_client) = start_hub_and_target().await;
    let agent = start_daemon_session(&hub, &mut hub_client).await;
    daemon_data(
        daemon_request(
            &mut hub_client,
            json!({"id":"attach","type":"attach_session","sessionId":agent["sessionId"],"mode":"control"}),
        )
        .await,
    );
    let agent_id = agent["sessionId"].as_str().unwrap().to_owned();
    let request = json!({
        "id":"remote-start","type":"start_session","hostId":"target-host","cwd":target.path("work")
    });
    let denied = session_socket_request(&hub, &mut hub_client, &agent, request.clone()).await;
    assert_eq!(denied["success"], false, "{denied}");
    assert_eq!(denied["error"]["code"], "not_allowed", "{denied}");
    assert!(
        denied["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains(&agent_id)),
        "{denied}"
    );
    daemon_data(
        daemon_request(
            &mut hub_client,
            json!({"id":"grant","type":"set_server_control","sessionId":agent_id,"enabled":true}),
        )
        .await,
    );
    let allowed = session_socket_request(&hub, &mut hub_client, &agent, request.clone()).await;
    assert_eq!(allowed["success"], true, "{allowed}");
    daemon_data(
        daemon_request(
            &mut hub_client,
            json!({"id":"revoke","type":"set_server_control","sessionId":agent_id,"enabled":false}),
        )
        .await,
    );
    let revoked = session_socket_request(&hub, &mut hub_client, &agent, request).await;
    assert_eq!(revoked["success"], false, "{revoked}");
    assert_eq!(revoked["error"]["code"], "not_allowed", "{revoked}");
    drop(hub_client);
    drop(target_client);
    hub.stop(&mut hub_server).await;
    target.stop(&mut target_server).await;
}

async fn accept_fake_hub_link(listener: &UnixListener) -> tokio::io::BufReader<UnixStream> {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
    let mut link = tokio::io::BufReader::new(accept_test_daemon_socket(listener).await);
    let mut line = String::new();
    assert_ne!(link.read_line(&mut line).await.unwrap(), 0);
    let hello: serde_json::Value = serde_json::from_str(&line).unwrap();
    assert_eq!(hello["type"], "link_hello", "{hello}");
    link.get_mut()
        .write_all(format!("{}\n", json!({"type":"link_hello_ack","version":1,"hostId":"hub-host"})).as_bytes())
        .await
        .unwrap();
    link
}

async fn hub_forwarded_request(
    link: &mut tokio::io::BufReader<UnixStream>,
    client: &str,
    mut frame: serde_json::Value,
) -> serde_json::Value {
    frame["client"] = json!(client);
    daemon_request(link, frame).await
}

#[tokio::test]
async fn forwarded_release_writes_are_refused_even_with_a_granted_local_identity() {
    let fixture = RealDaemonFixture::new();
    let (mut server, mut user, mut hub) = super::hub_links::start_grant_test_spoke(&fixture, Some(true)).await;
    let agent = start_daemon_session(&fixture, &mut user).await;
    let hello = daemon_data(daemon_request(&mut user, json!({"id":"hello","type":"hello","version":1})).await);
    let grant = json!({"id":"grant","type":"set_server_control","sessionId":agent["sessionId"],"enabled":true});
    daemon_data(daemon_request(&mut user, grant).await);
    for kind in ["set_allow_deployments", "set_journal_access"] {
        let request = json!({"id":"forward","type":kind,"sessionId":"other","enabled":true,
            "callerPeer":{"hostId":hello["hostId"],"sessionId":agent["sessionId"]},
            "callerPeerDetails":{"pid":agent["pid"],"mappedSession":agent["sessionId"]}});
        let reply = hub_forwarded_request(&mut hub, "forwarded", request).await;
        assert_eq!(reply["error"]["code"], "not_allowed", "{reply}");
        assert_eq!(
            reply["error"]["message"],
            "Release Manager permissions require a direct local client"
        );
    }
    drop(user);
    fixture.stop(&mut server).await;
}

/// A remote child and a remote tool session survive a hub link reconnect and reattach without
/// `server_control`; only the existing remote-execution policy and caller ownership apply.
#[tokio::test]
async fn remote_child_and_tool_session_reattach_after_link_reconnect_without_server_control() {
    let target = RealDaemonFixture::new();
    let hub_runtime = target.path("hub");
    let listener = bind_test_daemon_socket(&hub_runtime);
    let link = [
        "env",
        &format!("XDG_RUNTIME_DIR={}", hub_runtime.display()),
        env!("CARGO_BIN_EXE_pi"),
        "server",
        "--link",
    ];
    target.set_server_settings(json!({"hub":"hub-host","allowRemoteExecution":true,"hubCommand":link}));
    let (mut target_server, _target_client) = target.start().await;
    let mut link = accept_fake_hub_link(&listener).await;
    let caller_peer = json!({"hostId":"hub-host","sessionId":"parent-1","agentId":"main"});
    let parent = json!({"hostId":"hub-host","sessionId":"parent-1","agentId":"main"});

    let child = hub_forwarded_request(
        &mut link,
        "c-child",
        json!({"id":"child-start","type":"start_session","cwd":target.path("work"),"parent":parent,
            "callerPeer":{"hostId":"hub-host","sessionId":"parent-1"}}),
    )
    .await;
    assert_eq!(child["success"], true, "{child}");
    let child_id = child["data"]["session"]["sessionId"].as_str().unwrap().to_owned();
    let tool = hub_forwarded_request(
        &mut link,
        "c-tool",
        json!({"id":"tool-start","type":"start_session","cwd":target.path("work"),"toolSession":true,
            "caller":caller_peer,"callerPeer":{"hostId":"hub-host","sessionId":"parent-1"}}),
    )
    .await;
    assert_eq!(tool["success"], true, "{tool}");
    let tool_id = tool["data"]["session"]["sessionId"].as_str().unwrap().to_owned();
    for (id, session) in [("attach-child", &child_id), ("attach-tool", &tool_id)] {
        let attached = hub_forwarded_request(
            &mut link,
            "c-parent",
            json!({"id":id,"type":"attach_session","sessionId":session,"mode":"control",
                "callerPeer":{"hostId":"hub-host","sessionId":"parent-1"}}),
        )
        .await;
        assert_eq!(attached["success"], true, "{attached}");
    }

    drop(link);
    let mut link = tokio::time::timeout(Duration::from_secs(20), accept_fake_hub_link(&listener))
        .await
        .expect("target relinks to the fake hub");
    for (id, session) in [("reattach-child", &child_id), ("reattach-tool", &tool_id)] {
        let attached = hub_forwarded_request(
            &mut link,
            "c-parent-2",
            json!({"id":id,"type":"attach_session","sessionId":session,"mode":"control",
                "callerPeer":{"hostId":"hub-host","sessionId":"parent-1"}}),
        )
        .await;
        assert_eq!(attached["success"], true, "{attached}");
    }
    drop(link);
    target.stop(&mut target_server).await;
}

#[tokio::test]
async fn hub_forwards_a_granted_roots_remote_start_to_the_target() {
    let (hub, mut hub_server, mut hub_client, target, mut target_server, target_client) = start_hub_and_target().await;
    let root = start_daemon_session(&hub, &mut hub_client).await;
    daemon_data(
        daemon_request(
            &mut hub_client,
            json!({"id":"attach-root","type":"attach_session","sessionId":root["sessionId"],"mode":"control"}),
        )
        .await,
    );
    let root_id = root["sessionId"].as_str().unwrap().to_owned();
    let request =
        json!({"id":"root-remote-start","type":"start_session","hostId":"target-host","cwd":target.path("work")});
    let denied = session_socket_request(&hub, &mut hub_client, &root, request.clone()).await;
    assert_eq!(denied["success"], false, "{denied}");
    assert_eq!(denied["error"]["code"], "not_allowed", "{denied}");
    daemon_data(
        daemon_request(
            &mut hub_client,
            json!({"id":"grant-root","type":"set_server_control","sessionId":root_id,"enabled":true}),
        )
        .await,
    );
    let allowed = session_socket_request(&hub, &mut hub_client, &root, request).await;
    assert_eq!(allowed["success"], true, "{allowed}");
    drop(hub_client);
    drop(target_client);
    hub.stop(&mut hub_server).await;
    target.stop(&mut target_server).await;
}

/// The default Maintenance grant is seeded at daemon startup, before any socket command, so a
/// Maintenance worker can start a remote session through its worker pipe immediately after restart.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn daemon_start_seeds_maintenance_grant_before_worker_pipe_start_session() {
    const MAINTENANCE_ID: &str = "01a24373-fc92-7e5d-9919-3176a439b4aa";
    let hub = RealDaemonFixture::new();
    let target = RealDaemonFixture::new();
    hub.seed_ended_session(MAINTENANCE_ID);
    let cwd = hub.path("work");
    let target_cwd = target.path("work");
    let marker = hub.path("work/maintenance-start-result.json");
    let worker = hub.path("maintenance-worker");
    write_maintenance_worker(
        &worker,
        &marker,
        &hub.path("work/maintenance-trace.txt"),
        MAINTENANCE_ID,
        &target_cwd,
    );
    hub.set_server_settings(json!({
        "hub":"hub-host",
        "workerExecutables":{(MAINTENANCE_ID):worker.to_str().unwrap()}
    }));
    std::fs::write(
        hub.path("agent/server-sessions.json"),
        serde_json::to_vec(&json!([{"sessionId":MAINTENANCE_ID,"cwd":cwd}])).unwrap(),
    )
    .unwrap();
    let hub_runtime = hub.path("runtime");
    let link = [
        "env",
        &format!("XDG_RUNTIME_DIR={}", hub_runtime.display()),
        env!("CARGO_BIN_EXE_pi"),
        "server",
        "--link",
    ];
    target.set_server_settings(json!({
        "hub":"hub-host","allowRemoteExecution":true,"hubCommand":link
    }));
    let mut hub_server = hub
        .server_command()
        .env("PI_SERVER_HOST_ID", "hub-host")
        .spawn()
        .unwrap();
    let hub_socket = hub.path("runtime/pi/server.sock");
    tokio::time::timeout(Duration::from_secs(15), async {
        while !hub_socket.exists() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("hub daemon listens");
    let mut target_server = target
        .server_command()
        .env("PI_SERVER_HOST_ID", "target-host")
        .spawn()
        .unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    while !marker.exists() && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        marker.exists(),
        "Maintenance worker result missing; trace:\n{}\nhub log:\n{}\ntarget log:\n{}",
        std::fs::read_to_string(hub.path("work/maintenance-trace.txt")).unwrap_or_default(),
        std::fs::read_to_string(hub.path("daemon.log")).unwrap_or_default(),
        std::fs::read_to_string(target.path("daemon.log")).unwrap_or_default()
    );
    let frame: serde_json::Value = serde_json::from_slice(&std::fs::read(&marker).unwrap()).unwrap();
    assert_eq!(frame["success"], true, "{frame}");
    let rows =
        pi_coding_agent::core::session_control_db::list_session_capability(hub.db(), SessionCapability::ServerControl)
            .unwrap();
    assert!(
        rows.iter().any(|row| row.session_id.to_utf8_lossy() == MAINTENANCE_ID),
        "startup grant row missing"
    );
    target.stop(&mut target_server).await;
    hub.stop(&mut hub_server).await;
}

/// Fake Maintenance worker: asks for server control, then starts a session on the target host
/// through a hub channel and writes the final response to `marker`.
#[cfg(target_os = "linux")]
const MAINTENANCE_WORKER_SCRIPT: &str = r#"#!/usr/bin/python3
import json, pathlib, select, sys, time
session_path = sys.argv[sys.argv.index('--session') + 1]
session = pathlib.Path(session_path).stem
marker = pathlib.Path('__MARKER__')
trace = pathlib.Path('__TRACE__')
def log(text):
    with trace.open('a') as file:
        file.write(text + '\n')
poll = select.poll()
poll.register(sys.stdin.fileno(), select.POLLIN | select.POLLHUP)
channel = None
open_attempt = 0
next_open = None
def send(obj):
    print(json.dumps(obj), flush=True)
def request_open():
    global open_attempt, next_open
    open_attempt += 1
    next_open = time.time() + 0.3
    send({'type':'worker_request','id':f'open-{open_attempt}','method':'hub_open','payload':{}})
deadline = time.time() + 30
while time.time() < deadline:
    if channel is None and next_open is not None and time.time() >= next_open:
        request_open()
    if not poll.poll(50):
        continue
    line = sys.stdin.readline()
    if not line:
        break
    request = json.loads(line)
    kind = request.get('type')
    log(f'{kind} {request.get("id")} {request.get("success")}')
    if kind == 'bind_worker_pipe':
        send({'type':'response','command':'bind_worker_pipe','id':request.get('id'),'success':True})
    elif kind == 'get_state':
        send({'type':'response','command':'get_state','id':request.get('id'),'success':True,
              'data':{'sessionId':session,'sessionFile':session_path}})
        if session == '__MAINTENANCE__':
            time.sleep(2)
            send({'type':'worker_request','id':'maintenance-control','method':'server_control','payload':None})
    elif kind == 'worker_response':
        request_id = str(request.get('id',''))
        if request_id == 'maintenance-control':
            if not request.get('success') or request.get('data') is not True:
                marker.write_text(json.dumps(request))
                sys.exit(0)
            request_open()
        elif request_id.startswith('open-'):
            if request.get('success') and channel is None:
                channel = request['data']['channel']
                send({'type':'worker_request','id':'maintenance-frame','method':'hub_frame',
                      'payload':{'channel':channel,'frame':{
                          'type':'start_session','id':'maintenance-start','hostId':'target-host',
                          'cwd':'__TARGET_CWD__',
                          'parent':{'hostId':'hub-host','sessionId':'__MAINTENANCE__','agentId':'main'}}}})
            elif channel is None:
                next_open = time.time() + 0.2
    elif kind == 'worker_event':
        frame = request.get('frame', {})
        if frame.get('type') == 'response' and frame.get('id') == 'maintenance-start':
            if frame.get('success'):
                marker.write_text(json.dumps(frame))
                sys.exit(0)
            channel = None
            next_open = time.time() + 0.3
"#;

#[cfg(target_os = "linux")]
fn write_maintenance_worker(
    worker: &std::path::Path,
    marker: &std::path::Path,
    trace: &std::path::Path,
    maintenance_id: &str,
    target_cwd: &std::path::Path,
) {
    use std::os::unix::fs::PermissionsExt;

    let script = MAINTENANCE_WORKER_SCRIPT
        .replace("__MARKER__", marker.to_str().unwrap())
        .replace("__TRACE__", trace.to_str().unwrap())
        .replace("__MAINTENANCE__", maintenance_id)
        .replace("__TARGET_CWD__", target_cwd.to_str().unwrap());
    std::fs::write(worker, script).unwrap();
    std::fs::set_permissions(worker, std::fs::Permissions::from_mode(0o700)).unwrap();
}
