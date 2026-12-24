//! `set_local_network` and `list_local_network` against the real daemon: the flag publishes a
//! session update, shows in `list_sessions` as `localNetwork`, and survives a server restart.

use super::*;
use serde_json::json;

fn local_network_of(sessions: &serde_json::Value, session_id: &str) -> Option<serde_json::Value> {
    let session = sessions["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|session| session["sessionId"] == session_id)
        .unwrap_or_else(|| panic!("{session_id} is listed: {sessions}"));
    session.get("localNetwork").cloned()
}

async fn list_sessions(client: &mut tokio::io::BufReader<UnixStream>) -> serde_json::Value {
    daemon_data(daemon_request(client, json!({"id":"list","type":"list_sessions","includeEnded":true})).await)
}

async fn list_local_network(client: &mut tokio::io::BufReader<UnixStream>) -> serde_json::Value {
    daemon_data(daemon_request(client, json!({"id":"list-local-network","type":"list_local_network"})).await)
}

fn set_local_network(session_id: &str, enabled: bool) -> serde_json::Value {
    json!({"id":"set","type":"set_local_network","sessionId":session_id,"enabled":enabled})
}

/// Sends `set_local_network` and returns its data and the session summary the daemon publishes
/// for that session: at once, or on the update timer when the listing just published it.
async fn set_and_await_update(
    client: &mut tokio::io::BufReader<UnixStream>,
    session_id: &str,
    enabled: bool,
) -> (serde_json::Value, serde_json::Value) {
    let (response, mut updates) =
        daemon_request_with_session_updates(client, set_local_network(session_id, enabled)).await;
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
async fn daemon_sets_lists_and_publishes_local_network_across_restarts() {
    let fixture = RealDaemonFixture::new();
    let flagged_path = fixture.seed_ended_session("local-network");
    fixture.seed_ended_session("plain");
    let (mut server, mut client) = fixture.start().await;
    let before = list_sessions(&mut client).await;
    assert_eq!(local_network_of(&before, "local-network"), None);
    assert_eq!(list_local_network(&mut client).await, json!({"sessions":[]}));

    let (data, published) = set_and_await_update(&mut client, "local-network", true).await;
    assert_eq!(data, json!({}));
    assert_eq!(published["localNetwork"], true, "{published}");

    let listed = list_local_network(&mut client).await;
    let flagged = &listed["sessions"];
    assert_eq!(flagged.as_array().unwrap().len(), 1, "{listed}");
    assert_eq!(flagged[0]["sessionId"], "local-network");
    assert_eq!(flagged[0]["sessionPath"], flagged_path.to_str().unwrap());
    assert!(
        flagged[0]["updatedAt"].as_str().is_some_and(|at| !at.is_empty()),
        "{listed}"
    );
    let sessions = list_sessions(&mut client).await;
    assert_eq!(local_network_of(&sessions, "local-network"), Some(json!(true)));
    assert_eq!(local_network_of(&sessions, "plain"), None);

    let unknown = daemon_request(&mut client, set_local_network("missing", true)).await;
    assert_eq!(unknown["error"]["code"], "not_found", "{unknown}");
    let mut invalid = set_local_network("plain", true);
    invalid["enabled"] = json!("yes");
    let invalid = daemon_request(&mut client, invalid).await;
    assert_eq!(invalid["error"]["code"], "invalid_request", "{invalid}");
    assert_eq!(
        invalid["error"]["message"], "set_local_network needs a boolean enabled",
        "{invalid}"
    );
    assert_eq!(local_network_of(&list_sessions(&mut client).await, "plain"), None);

    drop(client);
    fixture.stop(&mut server).await;
    let (mut server, mut client) = fixture.start().await;
    assert_eq!(
        list_local_network(&mut client).await,
        listed,
        "the flag survives a restart"
    );
    let sessions = list_sessions(&mut client).await;
    assert_eq!(local_network_of(&sessions, "local-network"), Some(json!(true)));

    let (data, published) = set_and_await_update(&mut client, "local-network", false).await;
    assert_eq!(data, json!({}));
    assert_eq!(published.get("localNetwork"), None, "{published}");
    assert_eq!(list_local_network(&mut client).await, json!({"sessions":[]}));
    drop(client);
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn daemon_sets_lists_and_publishes_browser_use_and_warp_access() {
    let fixture = RealDaemonFixture::new();
    let flagged_path = fixture.seed_ended_session("flagged");
    fixture.seed_ended_session("plain");
    let (mut server, mut client) = fixture.start().await;
    for (name, field) in [("browser_use", "browserUse"), ("warp_access", "warpAccess")] {
        let set =
            |id: &str, enabled: bool| json!({"id":"set","type":format!("set_{name}"),"sessionId":id,"enabled":enabled});
        let list = json!({"id":"list-flag","type":format!("list_{name}")});
        let field_of = |sessions: &serde_json::Value, id: &str| {
            let session = sessions["sessions"]
                .as_array()
                .unwrap()
                .iter()
                .find(|s| s["sessionId"] == id)
                .cloned();
            session
                .unwrap_or_else(|| panic!("{id} is listed: {sessions}"))
                .get(field)
                .cloned()
        };
        assert_eq!(
            field_of(&list_sessions(&mut client).await, "flagged"),
            None,
            "{field} is off by default"
        );
        assert_eq!(
            daemon_data(daemon_request(&mut client, list.clone()).await),
            json!({"sessions":[]})
        );

        assert_eq!(
            daemon_data(daemon_request(&mut client, set("flagged", true)).await),
            json!({})
        );
        let listed = daemon_data(daemon_request(&mut client, list.clone()).await);
        assert_eq!(listed["sessions"].as_array().unwrap().len(), 1, "{listed}");
        assert_eq!(listed["sessions"][0]["sessionId"], "flagged");
        assert_eq!(listed["sessions"][0]["sessionPath"], flagged_path.to_str().unwrap());
        let sessions = list_sessions(&mut client).await;
        assert_eq!(field_of(&sessions, "flagged"), Some(json!(true)));
        assert_eq!(field_of(&sessions, "plain"), None);

        let unknown = daemon_request(&mut client, set("missing", true)).await;
        assert_eq!(unknown["error"]["code"], "not_found", "{unknown}");
        let mut invalid = set("plain", true);
        invalid["enabled"] = json!("yes");
        let invalid = daemon_request(&mut client, invalid).await;
        assert_eq!(invalid["error"]["code"], "invalid_request", "{invalid}");
        assert_eq!(
            invalid["error"]["message"],
            format!("set_{name} needs a boolean enabled"),
            "{invalid}"
        );

        assert_eq!(
            daemon_data(daemon_request(&mut client, set("flagged", false)).await),
            json!({})
        );
        assert_eq!(
            daemon_data(daemon_request(&mut client, list).await),
            json!({"sessions":[]})
        );
        assert_eq!(field_of(&list_sessions(&mut client).await, "flagged"), None);
    }
    drop(client);
    fixture.stop(&mut server).await;
}

const NETWORK_HELPER: &str = "/usr/local/libexec/pi-project-network";
const SCOPE: &str = "pi-project-file\u{2d}manager-42001.scope";

fn network_calls(fixture: &RealDaemonFixture) -> Vec<serde_json::Value> {
    let path = fixture.path("network-calls");
    match std::fs::read_to_string(&path) {
        Ok(text) if !text.trim().is_empty() => text
            .lines()
            .filter(|line| !line.trim().is_empty())
            .filter_map(|line| serde_json::from_str(line).ok())
            .filter(|call: &serde_json::Value| {
                call.as_array()
                    .is_some_and(|argv| argv.iter().any(|arg| arg == NETWORK_HELPER))
            })
            .collect(),
        _ => Vec::new(),
    }
}

fn assert_network_calls(calls: &[serde_json::Value], expected: &[&str]) {
    let want: Vec<serde_json::Value> = expected
        .iter()
        .map(|mode| json!(["-n", NETWORK_HELPER, SCOPE, mode]))
        .collect();
    assert_eq!(calls, want.as_slice());
}

async fn wait_for_network_call(fixture: &RealDaemonFixture, mode: &str) {
    let expected = json!(["-n", NETWORK_HELPER, SCOPE, mode]);
    tokio::time::timeout(std::time::Duration::from_secs(60), async {
        loop {
            if network_calls(fixture).contains(&expected) {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "network helper never ran {mode} for {SCOPE}: {:?}",
            network_calls(fixture)
        )
    });
}

// The fake sudo records every argv, dispatches quota calls like the pilot fixture,
// and runs the project worker in a forked child, as real sudo does. The child records
// its pid and writes the cgroup seam file the daemon reads instead of
// /proc/<pid>/cgroup in tests; the sudo process itself has no project scope.
const FAKE_SUDO: &str = r##"#!/usr/bin/python3
import json, os, pathlib, sys, time
root = pathlib.Path(__file__).resolve().parent
with (root / 'network-calls').open('a') as log:
    print(json.dumps(sys.argv[1:]), file=log)
if sys.argv[2] == '/usr/local/libexec/pi-project-network':
    while len(sys.argv) > 4 and (root / 'pause-network').exists():
        time.sleep(0.02)
    if (root / 'fail-network').exists():
        print('pi-project-network: refused test unit', file=sys.stderr)
        sys.exit(65)
    sys.exit(0)
if sys.argv[2] == '/usr/local/libexec/pi-project-quota':
    print(json.dumps({'projects':[dict(projectId='file-manager',uid=42001,diskUsedBytes=0,
        diskMaxBytes=130000000000,memoryCurrentBytes=0,memoryWorkingBytes=0,
        memoryHighBytes=None,memoryMaxBytes=None)],'accountQuotas':[]}))
    sys.exit(0)
argv = sys.argv
# Like real sudo, the launcher runs in a forked child; only the child is in the project scope.
child = os.fork()
if child:
    _, status = os.waitpid(child, 0)
    sys.exit(os.waitstatus_to_exitcode(status))
session_dir = pathlib.Path(argv[6])
session_dir.mkdir(parents=True, exist_ok=True)
(root / 'worker.pid').write_text(str(os.getpid()))
seam = root / 'cgroup-seam' / str(os.getpid())
seam.parent.mkdir(parents=True, exist_ok=True)
if not (root / 'no-scope').exists(): seam.write_text('0::/pi.slice/pi-project.slice/pi-project-\x2dfile\x2dmanager.slice/pi-project-file\x2dmanager-42001.scope\n')
finished = False
for line in sys.stdin:
    req = json.loads(line)
    data = {'sessionId':'pilot','sessionFile':f"/home/osso/{argv[3]}/.pi/pilot.jsonl"}
    if 'probe' in req:
        print(json.dumps(dict(type='worker_request',id='worker-id',**req['probe'])),flush=True)
        data = json.loads(next(sys.stdin))
    print(json.dumps(dict(type='response',id=req['id'],command=req['type'],success=True,data=data)),flush=True)
"##;

async fn start_network_daemon(
    fixture: &RealDaemonFixture,
) -> (tokio::process::Child, tokio::io::BufReader<UnixStream>) {
    fixture.set_server_settings(json!({"fileManagerPilot":true}));
    spawn_network_daemon(fixture, false).await
}

async fn spawn_network_daemon(
    fixture: &RealDaemonFixture,
    ordinary: bool,
) -> (tokio::process::Child, tokio::io::BufReader<UnixStream>) {
    let sudo = fixture.path("sudo");
    std::fs::write(&sudo, FAKE_SUDO).unwrap();
    std::fs::set_permissions(&sudo, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut daemon = fixture.server_command();
    if ordinary {
        daemon.env(
            "PI_PROJECT_NETWORK_COMMAND",
            format!("{} -n {NETWORK_HELPER}", sudo.display()),
        );
    }
    let mut server = daemon
        .env("PATH", format!("{}:/usr/bin", fixture.root.path().display()))
        .env(
            "PI_PROJECT_SCOPE_CGROUP_ROOT",
            fixture.path("cgroup-seam").to_str().unwrap(),
        )
        .spawn()
        .unwrap();
    let stream = connect_to_starting_daemon(&mut server, &fixture.path("runtime/pi/server.sock")).await;
    (server, tokio::io::BufReader::new(stream))
}

#[tokio::test]
async fn managed_local_network_toggle_runs_the_network_helper_for_the_worker_scope() {
    let fixture = RealDaemonFixture::new();
    let (mut server, mut client) = start_network_daemon(&fixture).await;
    let session = daemon_data(
        daemon_request(
            &mut client,
            json!({"id":"managed","type":"start_session","cwd":"/home/osso/file-manager"}),
        )
        .await,
    )["session"]
        .clone();
    let session_id = session["sessionId"].as_str().unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(30), async {
        loop {
            if fixture.path("worker.pid").exists() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("worker pid recorded");
    daemon_data(daemon_request(&mut client, set_local_network(session_id, true)).await);
    let on = json!(["-n", NETWORK_HELPER, SCOPE, "on"]);
    assert!(network_calls(&fixture).contains(&on), "{:?}", network_calls(&fixture));
    daemon_data(daemon_request(&mut client, set_local_network(session_id, false)).await);
    let off = json!(["-n", NETWORK_HELPER, SCOPE, "off"]);
    assert!(network_calls(&fixture).contains(&off), "{:?}", network_calls(&fixture));
    assert_network_calls(&network_calls(&fixture), &["on", "off"]);
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn worker_registering_with_the_flag_already_on_gets_on() {
    let fixture = RealDaemonFixture::new();
    pi_coding_agent::core::session_control_db::write_project_capability(
        &fixture.db(),
        pi_coding_agent::core::session_control_db::SessionCapability::LocalNetwork,
        &"/home/osso/file-manager/.pi/pilot.jsonl".into(),
        &"pilot".into(),
        true,
    )
    .unwrap();
    let (mut server, mut client) = start_network_daemon(&fixture).await;
    daemon_data(
        daemon_request(
            &mut client,
            json!({"id":"managed","type":"start_session","cwd":"/home/osso/file-manager"}),
        )
        .await,
    );
    wait_for_network_call(&fixture, "on").await;
    assert_network_calls(&network_calls(&fixture), &["on"]);
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn network_helper_failure_becomes_server_error_and_keeps_the_row_change() {
    let fixture = RealDaemonFixture::new();
    let (mut server, mut client) = start_network_daemon(&fixture).await;
    let session = daemon_data(
        daemon_request(
            &mut client,
            json!({"id":"managed","type":"start_session","cwd":"/home/osso/file-manager"}),
        )
        .await,
    )["session"]
        .clone();
    let session_id = session["sessionId"].as_str().unwrap().to_owned();
    std::fs::write(fixture.path("fail-network"), "").unwrap();
    let reply = daemon_request(&mut client, set_local_network(&session_id, true)).await;
    assert_eq!(reply["error"]["code"], "server_error", "{reply}");
    let message = reply["error"]["message"].as_str().unwrap();
    assert!(message.contains(SCOPE), "{message}");
    assert!(message.contains("65"), "{message}");
    assert_eq!(
        local_network_of(&list_sessions(&mut client).await, &session_id),
        Some(json!(true)),
        "the row change stays"
    );
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn live_worker_without_a_project_scope_fails_the_toggle() {
    let fixture = RealDaemonFixture::new();
    std::fs::write(fixture.path("no-scope"), "").unwrap();
    let (mut server, mut client) = start_network_daemon(&fixture).await;
    let session = daemon_data(
        daemon_request(
            &mut client,
            json!({"id":"managed","type":"start_session","cwd":"/home/osso/file-manager"}),
        )
        .await,
    )["session"]
        .clone();
    let session_id = session["sessionId"].as_str().unwrap().to_owned();
    let reply = daemon_request(&mut client, set_local_network(&session_id, true)).await;
    assert_eq!(reply["error"]["code"], "server_error", "{reply}");
    assert!(
        reply["error"]["message"]
            .as_str()
            .unwrap()
            .contains("No live project scope"),
        "{reply}"
    );
    assert!(network_calls(&fixture).iter().all(|call| call[1] != NETWORK_HELPER));
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn ordinary_session_local_network_toggle_makes_no_network_helper_call() {
    let fixture = RealDaemonFixture::new();
    let (mut server, mut client) = start_network_daemon(&fixture).await;
    let ordinary = start_daemon_session(&fixture, &mut client).await;
    assert!(fixture.path("scopes").exists(), "ordinary workers always use a scope");
    let session_id = ordinary["sessionId"].as_str().unwrap().to_owned();
    daemon_data(daemon_request(&mut client, set_local_network(&session_id, true)).await);
    daemon_data(daemon_request(&mut client, set_local_network(&session_id, false)).await);
    assert!(network_calls(&fixture).is_empty(), "{:?}", network_calls(&fixture));
    fixture.stop(&mut server).await;
}

#[cfg(target_os = "linux")]
#[path = "ordinary_network.rs"]
mod ordinary_network;

/// A host running a remote tool session asks the origin for the origin root's local network flag
/// with no remote grant (user decision 2026-12-15); every check reads the flag live.
#[tokio::test]
async fn origin_answers_its_local_network_flag_without_a_remote_grant() {
    let fixture = RealDaemonFixture::new();
    let (mut server, mut client) = fixture.start().await;
    let origin = start_daemon_session(&fixture, &mut client).await;
    let id = origin["sessionId"].as_str().unwrap();
    let check = json!({"id":"check","type":"check_remote_computer_use","sessionId":id,"grantorHostId":"target","capability":"local_network"});
    for enabled in [false, true, false, true] {
        daemon_data(daemon_request(&mut client, set_local_network(id, enabled)).await);
        let reply = daemon_data(daemon_request(&mut client, check.clone()).await);
        assert_eq!(reply, json!({"enabled":enabled}));
    }
    let mut unknown = check.clone();
    unknown["sessionId"] = json!("missing");
    assert_eq!(
        daemon_data(daemon_request(&mut client, unknown).await),
        json!({"enabled":false})
    );
    fixture.stop(&mut server).await;
}

const RUNNER_SCOPE: &str = "pi-project-file\\x2dmanager-42999.scope";

#[tokio::test]
async fn detached_runner_scopes_are_applied_with_the_worker_scope() {
    use pi_coding_agent::core::runtime_process::read_process_identity;
    let fixture = RealDaemonFixture::new();
    let (mut server, mut client) = start_network_daemon(&fixture).await;
    let session = daemon_data(
        daemon_request(
            &mut client,
            json!({"id":"managed","type":"start_session","cwd":"/home/osso/file-manager"}),
        )
        .await,
    )["session"]
        .clone();
    let session_id = session["sessionId"].as_str().unwrap().to_owned();
    let session_path = session["sessionPath"].as_str().unwrap().to_owned();
    // Spawn a detached runner stand-in in the older worker's scope.
    let runner = std::process::Command::new("/bin/sleep").arg("60").spawn().unwrap();
    let runner_pid = runner.id();
    let seam = fixture.path(&format!("cgroup-seam/{runner_pid}"));
    std::fs::create_dir_all(seam.parent().unwrap()).unwrap();
    std::fs::write(
        &seam,
        format!("0::/pi.slice/pi-project.slice/pi-project-file\\x2dmanager.slice/{RUNNER_SCOPE}\n"),
    )
    .unwrap();
    let now = pi_coding_agent::utils::iso_time::now_iso_string();
    let agent = json!({
        "id":"runner1","parentId":"root","displayName":"runner","agentType":"background",
        "lifecycle":"running","revision":1,"createdAt":now,"updatedAt":now,"cwd":"/home/osso/file-manager",
        "permission":{"policy":"auto-approve","narrowed":true}
    });
    pi_coding_agent::core::session_control_db::bootstrap_multi_agent_agent(
        fixture.db(),
        pi_js_compat::js_json::JsString::from(session_path.clone()),
        &"runner1".into(),
        &pi_js_compat::js_json::parse_lossless(agent.to_string()).unwrap(),
    )
    .unwrap();
    let identity = read_process_identity(runner_pid).unwrap();
    let db = rusqlite::Connection::open(pi_js_compat::js_json::encode_node_utf8(&fixture.db())).unwrap();
    let serialized = pi_coding_agent::core::session_control_db::serialize_process_identity(&identity);
    db.execute(
        "INSERT INTO multi_agent_runtime_owners (session_path, agent_id, process_identity, owner_session_id, owner_agent_id) VALUES (?, ?, ?, ?, NULL)",
        rusqlite::params![session_path, "runner1", serialized, session_id],
    )
    .unwrap();
    drop(db);
    daemon_data(daemon_request(&mut client, set_local_network(&session_id, true)).await);
    let on_worker = json!(["-n", NETWORK_HELPER, SCOPE, "on"]);
    let on_runner = json!(["-n", NETWORK_HELPER, RUNNER_SCOPE, "on"]);
    assert!(
        network_calls(&fixture).contains(&on_worker),
        "{:?}",
        network_calls(&fixture)
    );
    assert!(
        network_calls(&fixture).contains(&on_runner),
        "{:?}",
        network_calls(&fixture)
    );
    let mut child = runner;
    let _ = child.kill();
    let _ = child.wait();
    drop(client);
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn daemon_startup_applies_on_once_for_a_restored_managed_session() {
    let fixture = RealDaemonFixture::new();
    let (mut server, mut client) = start_network_daemon(&fixture).await;
    let session = daemon_data(
        daemon_request(
            &mut client,
            json!({"id":"managed","type":"start_session","cwd":"/home/osso/file-manager"}),
        )
        .await,
    )["session"]
        .clone();
    let session_id = session["sessionId"].as_str().unwrap().to_owned();
    daemon_data(daemon_request(&mut client, set_local_network(&session_id, true)).await);
    wait_for_network_call(&fixture, "on").await;
    drop(client);
    fixture.stop(&mut server).await;
    std::fs::remove_file(fixture.path("network-calls")).ok();
    let (mut server, mut client) = start_network_daemon(&fixture).await;
    wait_for_network_call(&fixture, "on").await;
    daemon_data(daemon_request(&mut client, set_local_network(&session_id, false)).await);
    assert_network_calls(&network_calls(&fixture), &["on", "off"]);
    fixture.stop(&mut server).await;
}
