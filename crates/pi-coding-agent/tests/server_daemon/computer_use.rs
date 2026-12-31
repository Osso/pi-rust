//! `set_computer_use` and `list_computer_use` against the real daemon (the protocol `pi server
//! --stdio` relays byte for byte): the flag publishes a session update, shows in `list_sessions`
//! as `computerUse`, and survives a server restart.

use super::*;
use serde_json::json;
use std::os::unix::fs::PermissionsExt;

#[tokio::test]
async fn remote_input_tracks_origin_and_explicit_grant_across_two_daemons() {
    check_permissions(false).await;
}

#[tokio::test]
async fn managed_project_origin_needs_flag_and_grant_for_remote_input() {
    check_permissions(true).await;
}

type Client = tokio::io::BufReader<UnixStream>;

/// A deploy restarts the target server; its restored remote child still follows the origin's flag.
#[tokio::test]
async fn a_remote_child_keeps_its_grant_after_a_target_restart() {
    let hub = RealDaemonFixture::new();
    let target = RealDaemonFixture::new();
    let provider = MockProvider::start(&target).await;
    let (mut server, mut client, origin) = start_origin(&hub, false).await;
    let (mut spoke, mut local) = start_target(&hub, &target, &mut client).await;
    let id = origin["sessionId"].as_str().unwrap();
    let grant = json!({"type":"grant_remote_execution","hostId":"origin","sessionId":id,"id":"grant"});
    daemon_data(daemon_request(&mut local, grant).await);
    let held = pi_coding_agent::cli::server_remote_grants::RemoteGrantStore::new(hub.path("agent"));
    let token = held.read_held_remote_grant(id, &"target".into()).unwrap().unwrap();
    let start = json!({
        "id":"child","type":"start_session","hostId":"target","cwd":target.path("work"),"grant":token,
        "parent":{"hostId":"origin","sessionId":id,"agentId":"agent_1"}
    });
    let child = daemon_data(daemon_request(&mut client, start).await)["session"].clone();
    daemon_data(daemon_request(&mut client, set_computer_use(id, true)).await);
    let request = attach_child(&mut client, &child).await;
    // A session without an answer has no transcript, so the server would not reopen it.
    let mut prompt = request.clone();
    prompt["command"] = json!({"type":"prompt","message":"work"});
    daemon_data(daemon_request(&mut client, prompt).await);
    let (stream, _) = provider.request().await;
    reply_with_tool(stream, "end", "end_turn", json!({"reason":"done"}), Some("done")).await;
    daemon_event(&mut client, |frame| frame["event"]["type"] == "agent_settled").await;
    let before = call_tool_permission(&mut client, request).await;
    assert_eq!(before, "1");

    target.stop(&mut spoke).await;
    let (mut spoke, mut local) = start_target(&hub, &target, &mut client).await;
    for (enabled, expected) in [(true, "1"), (false, "off"), (true, "1")] {
        daemon_data(daemon_request(&mut client, set_computer_use(id, enabled)).await);
        let request = attach_child(&mut client, &child).await;
        assert_eq!(call_tool_permission(&mut client, request).await, expected);
    }
    let revoke = json!({"id":"revoke","type":"revoke_remote_execution","hostId":"origin","sessionId":id});
    daemon_data(daemon_request(&mut local, revoke).await);
    let request = attach_child(&mut client, &child).await;
    assert_eq!(call_tool_permission(&mut client, request).await, "off");
    target.stop(&mut spoke).await;
    hub.stop(&mut server).await;
}

/// Attach to the current worker of the child, which changes with a restart.
async fn attach_child(client: &mut Client, child: &serde_json::Value) -> serde_json::Value {
    let attach = json!({"id":"attach","type":"attach_session","hostId":"target","sessionId":child["sessionId"],"mode":"control"});
    let session = daemon_data(daemon_request(client, attach).await)["session"].clone();
    permission_rpc(&session, Some("target"))
}

/// A target asks the origin per capability: browser use and computer use are separate flags.
#[tokio::test]
async fn origin_answers_browser_use_and_computer_use_separately_for_a_granted_target() {
    use sha2::Digest;
    let hub = RealDaemonFixture::new();
    let target = RealDaemonFixture::new();
    let (mut server, mut client, origin) = start_origin(&hub, false).await;
    let (mut spoke, mut local) = start_target(&hub, &target, &mut client).await;
    let id = origin["sessionId"].as_str().unwrap();
    let grant = json!({"type":"grant_remote_execution","hostId":"origin","sessionId":id,"id":"grant"});
    daemon_data(daemon_request(&mut local, grant).await);
    let held = pi_coding_agent::cli::server_remote_grants::RemoteGrantStore::new(hub.path("agent"));
    let token = held.read_held_remote_grant(id, &"target".into()).unwrap().unwrap();
    let hash = format!("{:x}", sha2::Sha256::digest(token.to_utf8_lossy().as_bytes()));
    let check = |capability: &str| json!({"id":"check","type":"check_remote_computer_use","sessionId":id,"grantorHostId":"target","grantHash":hash,"capability":capability});
    for (computer_use, browser_use) in [(false, false), (true, false), (false, true), (true, true)] {
        daemon_data(daemon_request(&mut client, set_computer_use(id, computer_use)).await);
        let browser = json!({"id":"set","type":"set_browser_use","sessionId":id,"enabled":browser_use});
        daemon_data(daemon_request(&mut client, browser).await);
        let computer = daemon_data(daemon_request(&mut client, check("computer_use")).await);
        assert_eq!(computer, json!({"enabled":computer_use}), "browser={browser_use}");
        let browser = daemon_data(daemon_request(&mut client, check("browser_use")).await);
        assert_eq!(browser, json!({"enabled":browser_use}), "computer={computer_use}");
    }
    let other = daemon_request(&mut client, check("warp_access")).await;
    assert_eq!(other["error"]["code"], "invalid_request", "{other}");
    target.stop(&mut spoke).await;
    hub.stop(&mut server).await;
}

async fn check_permissions(project: bool) {
    let hub = RealDaemonFixture::new();
    let target = RealDaemonFixture::new();
    let (mut server, mut client, origin) = start_origin(&hub, project).await;
    let (mut spoke, mut local) = start_target(&hub, &target, &mut client).await;
    let id = origin["sessionId"].as_str().unwrap();
    let grant = json!({"type":"grant_remote_execution","hostId":"origin","sessionId":id,"id":"grant"});
    daemon_data(daemon_request(&mut local, grant).await);
    let held = pi_coding_agent::cli::server_remote_grants::RemoteGrantStore::new(hub.path("agent"));
    let token = held.read_held_remote_grant(id, &"target".into()).unwrap().unwrap();
    let mut start =
        json!({"id":"tool","type":"start_session","hostId":"target","cwd":target.path("work"),"grant":token});
    let mut child = start.clone();
    start["toolSession"] = json!(true);
    start["caller"] = json!({"hostId":"origin","sessionId":id,"agentId":"main"});
    child["parent"] = json!({"hostId":"origin","sessionId":id,"agentId":"agent_1"});
    let tool = attach_remote(&mut client, start).await;
    let agent = attach_remote(&mut client, child).await;
    check_matrix(&mut client, &mut local, &origin, [tool, agent]).await;
    target.stop(&mut spoke).await;
    hub.stop(&mut server).await;
}

async fn start_origin(hub: &RealDaemonFixture, project: bool) -> (tokio::process::Child, Client, serde_json::Value) {
    hub.set_server_settings(json!({"hub":"origin","fileManagerPilot":project}));
    let mut cmd = hub.server_command();
    if project {
        write_project_worker_shim(hub);
        cmd.env(
            "PATH",
            format!("{}:{}", hub.root.path().display(), std::env::var("PATH").unwrap()),
        );
    }
    let mut server = cmd.env("PI_SERVER_HOST_ID", "origin").spawn().unwrap();
    let mut client =
        tokio::io::BufReader::new(connect_to_starting_daemon(&mut server, &hub.path("runtime/pi/server.sock")).await);
    let origin = if project {
        let request = json!({"id":"start","type":"start_session","projectId":"demo"});
        let session = daemon_data(daemon_request(&mut client, request).await)["session"].clone();
        assert_eq!(session["projectId"], "demo");
        session
    } else {
        start_daemon_session(hub, &mut client).await
    };
    let attach = json!({"id":"attach-local","type":"attach_session","sessionId":origin["sessionId"],"mode":"control"});
    daemon_data(daemon_request(&mut client, attach).await);
    (server, client, origin)
}

pub(super) async fn start_target(
    hub: &RealDaemonFixture,
    target: &RealDaemonFixture,
    client: &mut Client,
) -> (tokio::process::Child, Client) {
    let runtime = format!("XDG_RUNTIME_DIR={}", hub.path("runtime").display());
    let link = ["env", &runtime, env!("CARGO_BIN_EXE_pi"), "server", "--link"];
    target.set_server_settings(json!({"hub":"origin","allowRemoteExecution":true,"hubCommand":link}));
    let mut spoke = target
        .server_command()
        .env("PI_SERVER_HOST_ID", "target")
        .spawn()
        .unwrap();
    let local =
        tokio::io::BufReader::new(connect_to_starting_daemon(&mut spoke, &target.path("runtime/pi/server.sock")).await);
    tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            let reply = daemon_request(
                client,
                json!({"id":"probe","type":"hello","version":1,"hostId":"target"}),
            )
            .await;
            if reply["data"]["hostId"] == "target" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
    (spoke, local)
}

async fn attach_remote(client: &mut Client, start: serde_json::Value) -> serde_json::Value {
    let session = daemon_data(daemon_request(client, start).await)["session"].clone();
    let attach = json!({"id":"attach","type":"attach_session","hostId":"target","sessionId":session["sessionId"],"mode":"control"});
    daemon_data(daemon_request(client, attach).await);
    permission_rpc(&session, Some("target"))
}

async fn check_matrix(
    client: &mut Client,
    local: &mut Client,
    origin: &serde_json::Value,
    remote: [serde_json::Value; 2],
) {
    let id = origin["sessionId"].as_str().unwrap();
    for (enabled, revoke, expected) in [
        (false, false, "off"),
        (true, false, "1"),
        (false, false, "off"),
        (true, true, "off"),
    ] {
        daemon_data(daemon_request(client, set_computer_use(id, enabled)).await);
        if revoke {
            let request = json!({"id":"revoke","type":"revoke_remote_execution","hostId":"origin","sessionId":id});
            daemon_data(daemon_request(local, request).await);
        }
        let value = call_tool_permission(client, permission_rpc(origin, None)).await;
        assert_eq!(value, if enabled { "1" } else { "off" }, "local");
        for (kind, request) in ["tool", "child"].into_iter().zip(&remote) {
            let value = call_tool_permission(client, request.clone()).await;
            assert_eq!(value, expected, "{kind}: flag={enabled}, revoked={revoke}");
        }
    }
}

fn permission_rpc(session: &serde_json::Value, host_id: Option<&str>) -> serde_json::Value {
    let probe = "print('permission=' + os.environ.get('PI_COMPUTER_USE','off'))";
    let mut rpc = json!({
        "type":"session_rpc", "id":"rpc", "sessionId":session["sessionId"],
        "runtimeInstanceId":session["runtimeInstanceId"],
        "command":{"type":"call_tool","toolName":"pyrun_eval","params":{"code":probe}}
    });
    if let Some(host) = host_id {
        rpc["hostId"] = json!(host);
    }
    rpc
}

async fn call_tool_permission(client: &mut tokio::io::BufReader<UnixStream>, rpc: serde_json::Value) -> String {
    let data = daemon_data(daemon_request(client, rpc).await);
    let text = data["response"]["data"]["result"]["content"][0]["text"]
        .as_str()
        .unwrap();
    text.lines()
        .find_map(|line| line.strip_prefix("permission="))
        .unwrap_or_else(|| panic!("{text}"))
        .to_owned()
}

/// Sudo shim for the project launcher: pure bidirectional passthrough to the real `pi` binary.
/// Stdin is inherited by the real worker; stdout lines are forwarded unchanged except the
/// sessionFile prefix, rewritten from the shim's isolated agent dir to the project-local path.
fn write_project_worker_shim(fixture: &RealDaemonFixture) {
    for directory in ["demo-src", "project-agent", "project-state", "project-runtime"] {
        std::fs::create_dir_all(fixture.path(directory)).unwrap();
    }
    let shim = fixture.path("sudo");
    let script = r#"#!/usr/bin/python3
import os, subprocess, sys
argv = sys.argv[1:]
prefix = ['-n', '/usr/local/libexec/pi-project-launch', 'demo', 'src', '--']
if argv[:5] != prefix:
    print(f'unexpected launcher argv: {argv!r}', file=sys.stderr)
    sys.exit(70)
env = dict(os.environ)
env['__AGENT_ENV__'] = '__AGENT__'
env['__STATE_ENV__'] = '__STATE__'
env['XDG_RUNTIME_DIR'] = '__RUNTIME__'
env['HOME'] = '__HOME__'
env['PI_OFFLINE'] = '1'
env.pop('PI_COMPUTER_USE', None)
proc = subprocess.Popen(['__PI__'] + argv[5:], stdin=sys.stdin, stdout=subprocess.PIPE,
                        stderr=sys.stderr, cwd='__WORK__', env=env, text=True)
for line in proc.stdout:
    sys.stdout.write(line.replace('__AGENT__', '/home/osso/demo/.pi/agent'))
    sys.stdout.flush()
sys.exit(proc.wait())
"#
    .replace("__AGENT_ENV__", &pi_coding_agent::config::env_agent_dir())
    .replace("__STATE_ENV__", &pi_coding_agent::config::env_state_dir())
    .replace("__PI__", env!("CARGO_BIN_EXE_pi"))
    .replace("__AGENT__", fixture.path("project-agent").to_str().unwrap())
    .replace("__STATE__", fixture.path("project-state").to_str().unwrap())
    .replace("__RUNTIME__", fixture.path("project-runtime").to_str().unwrap())
    .replace("__HOME__", fixture.path("home").to_str().unwrap())
    .replace("__WORK__", fixture.path("demo-src").to_str().unwrap());
    std::fs::write(&shim, script).unwrap();
    std::fs::set_permissions(&shim, std::fs::Permissions::from_mode(0o700)).unwrap();
}

fn computer_use_of(sessions: &serde_json::Value, session_id: &str) -> Option<serde_json::Value> {
    let session = sessions["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|session| session["sessionId"] == session_id)
        .unwrap_or_else(|| panic!("{session_id} is listed: {sessions}"));
    session.get("computerUse").cloned()
}

async fn list_sessions(client: &mut tokio::io::BufReader<UnixStream>) -> serde_json::Value {
    daemon_data(daemon_request(client, json!({"id":"list","type":"list_sessions","includeEnded":true})).await)
}

async fn list_computer_use(client: &mut tokio::io::BufReader<UnixStream>) -> serde_json::Value {
    daemon_data(daemon_request(client, json!({"id":"list-computer-use","type":"list_computer_use"})).await)
}

fn set_computer_use(session_id: &str, enabled: bool) -> serde_json::Value {
    json!({"id":"set","type":"set_computer_use","sessionId":session_id,"enabled":enabled})
}

/// Sends `set_computer_use` and returns its data and the session summary the daemon publishes
/// for that session: at once, or on the update timer when the listing just published it.
async fn set_and_await_update(
    client: &mut tokio::io::BufReader<UnixStream>,
    session_id: &str,
    enabled: bool,
) -> (serde_json::Value, serde_json::Value) {
    let (response, mut updates) =
        daemon_request_with_session_updates(client, set_computer_use(session_id, enabled)).await;
    let is_session_update =
        |frame: &serde_json::Value| frame["type"] == "session_updated" && frame["session"]["sessionId"] == session_id;
    updates.retain(is_session_update);
    let update = match updates.pop() {
        Some(update) => update,
        None => daemon_event(client, is_session_update).await,
    };
    (daemon_data(response), update["session"].clone())
}

#[tokio::test]
async fn daemon_sets_lists_and_publishes_computer_use_across_restarts() {
    let fixture = RealDaemonFixture::new();
    let flagged_path = fixture.seed_ended_session("computer-use");
    fixture.seed_ended_session("plain");
    let (mut server, mut client) = fixture.start().await;
    let before = list_sessions(&mut client).await;
    assert_eq!(computer_use_of(&before, "computer-use"), None);
    assert_eq!(list_computer_use(&mut client).await, json!({"sessions":[]}));

    let (data, published) = set_and_await_update(&mut client, "computer-use", true).await;
    assert_eq!(data, json!({}));
    assert_eq!(published["computerUse"], true, "{published}");

    let listed = list_computer_use(&mut client).await;
    let flagged = &listed["sessions"];
    assert_eq!(flagged.as_array().unwrap().len(), 1, "{listed}");
    assert_eq!(flagged[0]["sessionId"], "computer-use");
    assert_eq!(flagged[0]["sessionPath"], flagged_path.to_str().unwrap());
    assert!(
        flagged[0]["updatedAt"].as_str().is_some_and(|at| !at.is_empty()),
        "{listed}"
    );
    let sessions = list_sessions(&mut client).await;
    assert_eq!(computer_use_of(&sessions, "computer-use"), Some(json!(true)));
    assert_eq!(computer_use_of(&sessions, "plain"), None);

    let unknown = daemon_request(&mut client, set_computer_use("missing", true)).await;
    assert_eq!(unknown["error"]["code"], "not_found", "{unknown}");
    let mut invalid = set_computer_use("plain", true);
    invalid["enabled"] = json!("yes");
    let invalid = daemon_request(&mut client, invalid).await;
    assert_eq!(invalid["error"]["code"], "invalid_request", "{invalid}");
    assert_eq!(
        invalid["error"]["message"], "set_computer_use needs a boolean enabled",
        "{invalid}"
    );
    assert_eq!(computer_use_of(&list_sessions(&mut client).await, "plain"), None);

    drop(client);
    fixture.stop(&mut server).await;
    let (mut server, mut client) = fixture.start().await;
    assert_eq!(
        list_computer_use(&mut client).await,
        listed,
        "the flag survives a restart"
    );
    let sessions = list_sessions(&mut client).await;
    assert_eq!(computer_use_of(&sessions, "computer-use"), Some(json!(true)));

    let (data, published) = set_and_await_update(&mut client, "computer-use", false).await;
    assert_eq!(data, json!({}));
    assert_eq!(published.get("computerUse"), None, "{published}");
    assert_eq!(list_computer_use(&mut client).await, json!({"sessions":[]}));
    drop(client);
    fixture.stop(&mut server).await;
}
