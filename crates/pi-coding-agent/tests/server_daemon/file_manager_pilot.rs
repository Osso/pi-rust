use super::*;
use serde_json::{Value, json};

const ROOT: &str = "/home/osso/file-manager";
const LAUNCHER: &str = "/usr/local/libexec/pi-project-launch";
type Client = tokio::io::BufReader<UnixStream>;

async fn start(fixture: &RealDaemonFixture) -> (tokio::process::Child, Client) {
    fixture.set_server_settings(json!({"fileManagerPilot":true}));
    launch(fixture, &mut fixture.server_command()).await
}

pub(super) async fn launch(
    fixture: &RealDaemonFixture,
    command: &mut tokio::process::Command,
) -> (tokio::process::Child, Client) {
    let sudo = fixture.path("sudo");
    std::fs::write(
        &sudo,
        r#"#!/usr/bin/python3
import json, os, pathlib, sys, time
with pathlib.Path(__file__).with_name('calls').open('a') as log:
    print(json.dumps(sys.argv[1:]), file=log)
if sys.argv[2] == '/usr/local/libexec/pi-project-quota':
    if sys.argv[3:5] == ['set','unknown']:
        print('unknown project', file=sys.stderr)
        sys.exit(65)
    if sys.argv[3:5] == ['set','partial']:
        print('PARTIAL: disk applied, rollback failed', file=sys.stderr)
        sys.exit(70)
    if sys.argv[3:5] == ['set','malformed']:
        print('{"projects":null}')
        sys.exit(0)
    if sys.argv[3] == 'set-account':
        print(json.dumps({'projects':[dict(projectId='file-manager',uid=42001,diskUsedBytes=100,
            diskMaxBytes=130000000000,memoryCurrentBytes=200,memoryWorkingBytes=150,
            memoryHighBytes=None,memoryMaxBytes=None)],
            'accountQuotas':[dict(user=sys.argv[4],uid=1001,diskUsedBytes=12345,diskMaxBytes=200000000000)]}))
        sys.exit(0)
    print(json.dumps({'projects':[dict(projectId='file-manager',uid=42001,diskUsedBytes=100,
        diskMaxBytes=130000000000,memoryCurrentBytes=200,memoryWorkingBytes=150,
        memoryHighBytes=None,memoryMaxBytes=None if sys.argv[3]=='list' else int(sys.argv[7]))],
        'accountQuotas':[dict(user='allison',uid=1001,diskUsedBytes=12345,diskMaxBytes=200000000000)]}))
    sys.exit(0)
if sys.argv[4] == 'missing' or pathlib.Path(__file__).with_name('fail-launch').exists():
    print('pi-project-launch: cwd missing', file=sys.stderr)
    sys.exit(65)
finished = False
for line in sys.stdin:
    req = json.loads(line)
    if req['type'] == 'receive_project_mail':
        pathlib.Path(__file__).with_name('received').write_text(json.dumps(req['mail']))
    managed = sys.argv[4] == 'managed-summary'
    data = {'sessionId':'pilot','sessionFile':f'/home/osso/{sys.argv[3]}/.pi/pilot.jsonl'}
    if 'probe' in req:
        print(json.dumps(dict(type='worker_request',id='worker-id',**req['probe'])),flush=True)
        data = json.loads(next(sys.stdin))
    if managed:
        data.update(model={'provider':'proxy','id':'fixture'})
        active = {'id':'managed-active','parentId':'root','displayName':'active helper','agentType':'explore',
            'lifecycle':'running','currentActivity':{'phase':'tool','toolName':'read','detail':'notes.md'},
            'model':{'providerId':'proxy','modelId':'fixture'},'privateExtra':'managed-active-secret'}
        done = {'id':'managed-completed','parentId':'root','displayName':'finished helper','agentType':'explore',
            'lifecycle':'completed','currentActivity':None,
            'model':{'providerId':'proxy','modelId':'fixture'},'privateExtra':'managed-completed-secret'}
        if req['type'] == 'get_agents':
            data['agents'] = [done] if finished else [active, done]
        if req['type'] == 'get_messages':
            finished = True
            active['lifecycle'] = 'completed'
            print(json.dumps({'type':'agent_updated','agent':active}),flush=True)
    print(json.dumps(dict(type='response',id=req['id'],command=req['type'],success=True,data=data)),flush=True)
if sys.argv[3] == 'demo' and '--session' not in sys.argv:
    # Simulate listener retirement after stdin EOF, before a clean exit.
    time.sleep(0.2)
    pathlib.Path(__file__).with_name('listener.retired').write_text(str(os.getppid()))
"#,
    )
    .unwrap();
    std::fs::set_permissions(sudo, std::fs::Permissions::from_mode(0o700)).unwrap();
    let mut server = command
        .env("PATH", format!("{}:/usr/bin", fixture.root.path().display()))
        .spawn()
        .unwrap();
    let stream = connect_to_starting_daemon(&mut server, &fixture.path("runtime/pi/server.sock")).await;
    (server, tokio::io::BufReader::new(stream))
}

#[tokio::test]
async fn project_quotas_read_back_effective_limits_without_a_session() {
    let fixture = RealDaemonFixture::new();
    let (mut server, mut client) = start(&fixture).await;
    let list = json!({"type":"list_project_quotas","id":"list"});
    let data = daemon_data(daemon_request(&mut client, list).await);
    assert_eq!(data["projects"][0]["uid"], 42001);
    assert_eq!(data["projects"][0]["memoryHighBytes"], Value::Null);
    let mut set = json!({"type":"set_project_quota","id":"set","projectId":"file-manager",
        "diskMaxBytes":129999999999_u64,"memoryHighBytes":8589934592_u64,"memoryMaxBytes":17179869184_u64});
    for (field, value) in [
        ("projectId", json!("../foo")),
        ("projectId", json!("-option")),
        ("diskMaxBytes", json!(0)),
        ("diskMaxBytes", Value::Null),
        ("diskMaxBytes", json!(9_007_199_254_740_992_u64)),
        ("memoryHighBytes", json!(1.5)),
        ("memoryMaxBytes", json!("max")),
    ] {
        let mut invalid = set.clone();
        invalid[field] = value;
        let reply = daemon_request(&mut client, invalid).await;
        assert_eq!(reply["error"]["code"], "invalid_request", "{reply}");
    }
    let data = daemon_data(daemon_request(&mut client, set.clone()).await);
    assert_eq!(data["projects"][0]["diskMaxBytes"], 130000000000_u64);
    assert_eq!(data["projects"][0]["memoryMaxBytes"], 17179869184_u64);
    set["projectId"] = json!("unknown");
    set["memoryHighBytes"] = Value::Null;
    set["memoryMaxBytes"] = Value::Null;
    let reply = daemon_request(&mut client, set).await;
    assert_eq!(reply["error"]["message"], "unknown project");
    let calls = std::fs::read_to_string(fixture.path("calls")).unwrap();
    let actual: Vec<Value> = calls.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    let helper = "/usr/local/libexec/pi-project-quota";
    assert_eq!(
        actual,
        [
            json!(["-n", helper, "list"]),
            json!([
                "-n",
                helper,
                "set",
                "file-manager",
                "129999999999",
                "8589934592",
                "17179869184"
            ]),
            json!(["-n", helper, "set", "unknown", "129999999999", "max", "max"])
        ]
    );
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn account_quota_sets_allison_disk_limit_and_lists_it() {
    let fixture = RealDaemonFixture::new();
    let (mut server, mut client) = start(&fixture).await;
    let valid = json!({"type":"set_account_quota","id":"account","user":"allison",
        "diskMaxBytes":199999999999_u64,"memoryHighBytes":123,"memoryMaxBytes":456});
    for (field, value) in [
        ("user", json!("osso")),
        ("user", json!("ALLISON")),
        ("user", json!("")),
        ("user", Value::Null),
        ("user", json!(42)),
        ("diskMaxBytes", json!(0)),
        ("diskMaxBytes", Value::Null),
        ("diskMaxBytes", json!(-1)),
        ("diskMaxBytes", json!(1.5)),
        ("diskMaxBytes", json!("200000000000")),
        ("diskMaxBytes", json!(9_007_199_254_740_992_u64)),
    ] {
        let mut invalid = valid.clone();
        invalid[field] = value;
        let reply = daemon_request(&mut client, invalid).await;
        assert_eq!(reply["success"], false, "{reply}");
        assert_eq!(reply["error"]["code"], "invalid_request", "{reply}");
    }
    for field in ["user", "diskMaxBytes"] {
        let mut invalid = valid.clone();
        invalid.as_object_mut().unwrap().remove(field);
        let reply = daemon_request(&mut client, invalid).await;
        assert_eq!(reply["success"], false, "{reply}");
        assert_eq!(reply["error"]["code"], "invalid_request", "{reply}");
    }
    assert!(!fixture.path("calls").exists());

    let data = daemon_data(daemon_request(&mut client, valid).await);
    // Response carries both the existing projects list and the additive
    // accountQuotas array; the account row is the helper read-back
    // (200000000000), not the requested 199999999999.
    assert_eq!(data["projects"][0]["projectId"], "file-manager");
    assert_eq!(
        data["accountQuotas"],
        json!([{"user":"allison","uid":1001,"diskUsedBytes":12345,"diskMaxBytes":200000000000_u64}])
    );

    let data = daemon_data(daemon_request(&mut client, json!({"type":"list_project_quotas","id":"list"})).await);
    assert_eq!(data["projects"][0]["projectId"], "file-manager");
    assert_eq!(
        data["accountQuotas"],
        json!([{"user":"allison","uid":1001,"diskUsedBytes":12345,"diskMaxBytes":200000000000_u64}])
    );

    fixture.stop(&mut server).await;
    let calls = std::fs::read_to_string(fixture.path("calls")).unwrap();
    let actual: Vec<Value> = calls.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    let helper = "/usr/local/libexec/pi-project-quota";
    assert_eq!(
        actual,
        [
            json!(["-n", helper, "set-account", "allison", "199999999999"]),
            json!(["-n", helper, "list"])
        ]
    );
}

#[tokio::test]
async fn project_quotas_report_uncertain_writes_without_retrying() {
    let fixture = RealDaemonFixture::new();
    let (mut server, mut client) = start(&fixture).await;
    for (project, reason) in [
        ("partial", "PARTIAL: disk applied, rollback failed"),
        ("malformed", "Invalid project quota read-back; refresh before retrying"),
    ] {
        let request = json!({"type":"set_project_quota","id":project,"projectId":project,
            "diskMaxBytes":130000000000_u64,"memoryHighBytes":null,"memoryMaxBytes":null});
        let reply = daemon_request(&mut client, request).await;
        assert_eq!(reply["success"], false);
        assert_eq!(reply["error"]["code"], "server_error");
        assert_eq!(reply["error"]["message"], reason);
    }
    fixture.stop(&mut server).await;
    let calls = std::fs::read_to_string(fixture.path("calls")).unwrap();
    let projects: Vec<Value> = calls
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap()[3].clone())
        .collect();
    assert_eq!(projects, ["partial", "malformed"]);
}

async fn listed(client: &mut Client) -> Vec<Value> {
    daemon_data(daemon_request(client, json!({"id":"list","type":"list_sessions"})).await)["sessions"]
        .as_array()
        .unwrap()
        .clone()
}

async fn stop(client: &mut Client, session: &Value) {
    let request = json!({
        "id":"stop", "type":"stop_session", "sessionId":session["sessionId"],
        "runtimeInstanceId":session["runtimeInstanceId"]
    });
    let reply = daemon_request(client, request).await;
    assert_eq!(daemon_data(reply)["session"]["status"], "ended");
}

#[tokio::test]
async fn host_tools_list_and_message_a_running_project_main() {
    let fixture = RealDaemonFixture::new();
    let (mut server, mut client) = start(&fixture).await;
    let host = start_daemon_session(&fixture, &mut client).await;
    let project = daemon_data(
        daemon_request(&mut client, json!({"id":"managed","type":"start_session","cwd":ROOT})).await,
    )["session"]
        .clone();
    daemon_data(
        daemon_request(
            &mut client,
            json!({"id":"attach","type":"attach_session","sessionId":host["sessionId"],"mode":"control"}),
        )
        .await,
    );
    let call = |tool: &str, params: Value| json!({"type":"session_rpc","id":tool,"sessionId":host["sessionId"],"runtimeInstanceId":host["runtimeInstanceId"],"command":{"type":"call_tool","toolName":tool,"params":params}});
    for kind in ["receive_project_mail", "worker_response", "worker_event"] {
        let mut forged = call("forged", json!({}));
        forged["command"] = json!({"type":kind});
        let refusal = daemon_request(&mut client, forged).await;
        assert_eq!(refusal["error"]["code"], "not_allowed", "{refusal}");
    }
    let list = call("list_sessions", json!({"include_ended":false}));
    let result = daemon_data(daemon_request(&mut client, list.clone()).await);
    let entries = &result["response"]["data"]["result"]["details"]["sessions"];
    let pilot = entries
        .as_array()
        .expect("sessions")
        .iter()
        .find(|s| s["sessionId"] == "pilot")
        .expect("managed main missing");
    assert_eq!(pilot["eligibleToReceive"], true);
    assert!(pilot["pid"].is_number());
    let send = call(
        "send_agent_message",
        json!({"toAgentId":"main","toSessionId":"pilot","body":"hello\nfrom host"}),
    );
    let result = daemon_data(daemon_request(&mut client, send).await);
    assert_eq!(result["response"]["success"], true, "{result}");
    let mail: Value = serde_json::from_slice(&std::fs::read(fixture.path("received")).unwrap()).unwrap();
    assert_eq!(mail["senderSessionId"], host["sessionId"]);
    assert_eq!(mail["body"], "hello\nfrom host");
    stop(&mut client, &project).await;
    let after = daemon_data(daemon_request(&mut client, list).await);
    assert!(
        !after["response"]["data"]["result"]["details"]["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["sessionId"] == "pilot")
    );
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn managed_stdio_lists_and_sends_to_a_host_main() {
    use pi_coding_agent::core::session_control_db::list_runtime_mailbox_messages;
    let fixture = RealDaemonFixture::new();
    let (mut server, mut client) = start(&fixture).await;
    let host = start_daemon_session(&fixture, &mut client).await;
    let start = json!({"id":"managed","type":"start_session","cwd":ROOT});
    let project = daemon_data(daemon_request(&mut client, start).await)["session"].clone();
    let attach = json!({"id":"attach","type":"attach_session","sessionId":"pilot","mode":"control"});
    daemon_data(daemon_request(&mut client, attach).await);
    let list = json!({"type":"get_messages","probe":{"method":"mailbox_list","payload":{}}});
    let reply = daemon_rpc(&mut client, &project, list).await;
    let rows = reply["response"]["data"]["data"].as_array().expect("registry rows");
    let row = rows.iter().find(|r| r["sessionId"] == host["sessionId"]).unwrap();
    assert_eq!(row["eligibleToReceive"], true);
    assert!(row["pid"].is_number());
    let payload = json!({"recipientSessionId":host["sessionId"],"body":"project to host"});
    let send = json!({"type":"get_messages","probe":{"method":"mailbox_send","payload":payload}});
    let sent = daemon_rpc(&mut client, &project, send).await;
    assert_eq!(sent["response"]["data"]["success"], true, "{sent}");
    let messages = list_runtime_mailbox_messages(fixture.db()).unwrap();
    let message = messages.iter().find(|m| m.body == "project to host").unwrap();
    assert_eq!(message.sender.session_id, "pilot");
    assert_eq!(message.store_ref.session_path, "project-mail:file-manager");
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn file_manager_pilot_shares_the_server_with_ordinary_sessions() {
    let fixture = RealDaemonFixture::new();
    let (mut server, mut client) = start(&fixture).await;
    let ordinary = start_daemon_session(&fixture, &mut client).await;
    assert_eq!(ordinary["cwd"], json!(fixture.path("work")));
    for cwd in [ROOT, "/home/osso/file-manager/reports/2026"] {
        let reply = daemon_request(
            &mut client,
            json!({"id":"start","type":"start_session","cwd":cwd,"name":"test"}),
        )
        .await;
        let session = &daemon_data(reply)["session"];
        assert_eq!(session["sessionId"], "pilot");
        assert_eq!(session["sessionPath"], format!("{ROOT}/.pi/pilot.jsonl"));
        assert_eq!(session["cwd"], cwd);
        assert_eq!(session["owner"], "server");
        assert_eq!(session["eligibleToReceive"], false);
        let manifest = std::fs::read_to_string(fixture.path("agent/server-sessions.json")).unwrap();
        assert!(manifest.contains("\"pilot\""));
        let attach = daemon_request(
            &mut client,
            json!({"id":"attach","type":"attach_session","sessionId":"pilot","mode":"control"}),
        )
        .await;
        assert_eq!(daemon_data(attach)["session"]["cwd"], cwd);
        let sessions = listed(&mut client).await;
        assert!(sessions.iter().any(|s| s["sessionId"] == "pilot"));
        assert!(sessions.iter().any(|s| s["sessionId"] == ordinary["sessionId"]));
        for kind in ["clone_session", "fork_session"] {
            let request = json!({"id":"blocked", "type":kind, "sessionId":"pilot", "entryId":"entry",
                "runtimeInstanceId":session["runtimeInstanceId"]});
            let reply = daemon_request(&mut client, request).await;
            assert_eq!(reply["error"]["code"], "invalid_request", "{reply}");
        }
        stop(&mut client, session).await;
        assert!(
            listed(&mut client)
                .await
                .iter()
                .any(|s| s["sessionId"] == "pilot" && s["status"] == "ended")
        );
    }
    let calls = std::fs::read_to_string(fixture.path("calls")).unwrap();
    let actual: Vec<Value> = calls.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    let expected = [".", "reports/2026"].map(|rel| {
        json!([
            "-n",
            LAUNCHER,
            "file-manager",
            rel,
            "--",
            "--mode",
            "rpc",
            "--name",
            "test"
        ])
    });
    assert_eq!(actual, expected);
    stop(&mut client, &ordinary).await;
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn project_selection_launches_in_the_registered_checkout_and_survives_restart() {
    let fixture = RealDaemonFixture::new();
    let (mut server, mut client) = start(&fixture).await;
    for frame in [
        json!({"projectId":"../other"}),
        json!({"projectId":"demo","cwd":ROOT}),
        json!({"projectId":"demo","resumeSessionId":"other"}),
    ] {
        let mut request = frame;
        request["type"] = json!("start_session");
        request["id"] = json!("bad");
        assert_eq!(daemon_request(&mut client, request).await["success"], false);
    }
    assert!(!fixture.path("calls").exists());
    let request = json!({"type":"start_session","id":"project","projectId":"demo"});
    let session = daemon_data(daemon_request(&mut client, request).await)["session"].clone();
    assert_eq!(session["projectId"], "demo");
    assert_eq!(session["cwd"], "/home/osso/demo/src");
    let daemon_pid = server.id().unwrap();
    let launcher_pid = worker_child_pid(&server);
    let retired = fixture.path("listener.retired");
    drop(client);
    assert!(!retired.exists());
    fixture.stop(&mut server).await;
    let parent = std::fs::read_to_string(retired)
        .expect("SIGTERM shutdown must wait for the project launcher to retire its listener after stdin EOF");
    assert_eq!(
        parent,
        daemon_pid.to_string(),
        "launcher was orphaned during retirement"
    );
    assert!(
        !Path::new(&format!("/proc/{launcher_pid}")).exists(),
        "project launcher must exit before the daemon finishes shutdown"
    );
    let (mut server, mut client) = start(&fixture).await;
    let attach = json!({"id":"attach","type":"attach_session","mode":"control","sessionId":"pilot"});
    let restored = daemon_data(daemon_request(&mut client, attach).await)["session"].clone();
    assert_eq!(restored["projectId"], "demo");
    assert_ne!(restored["runtimeInstanceId"], session["runtimeInstanceId"]);
    stop(&mut client, &restored).await;
    fixture.stop(&mut server).await;
    let calls = std::fs::read_to_string(fixture.path("calls")).unwrap();
    let actual: Vec<Value> = calls.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    assert_eq!(
        actual,
        [
            json!(["-n", LAUNCHER, "demo", "src", "--", "--mode", "rpc"]),
            json!([
                "-n",
                LAUNCHER,
                "demo",
                "src",
                "--",
                "--mode",
                "rpc",
                "--session",
                "/home/osso/demo/.pi/pilot.jsonl"
            ])
        ]
    );
}

#[tokio::test]
async fn file_manager_pilot_rejects_import_by_header_or_explicit_cwd() {
    let fixture = RealDaemonFixture::new();
    let source = fixture.path("incoming.jsonl");
    let (mut server, mut client) = start(&fixture).await;
    for (header, override_cwd) in [(ROOT, None), ("/tmp", Some(ROOT))] {
        let body =
            json!({"type":"session","version":3,"id":"incoming","cwd":header,"timestamp":"2026-01-01T00:00:00.000Z"})
                .to_string()
                + "\n";
        std::fs::write(&source, &body).unwrap();
        let mut request = json!({"type":"import_session","id":"import","path":source});
        if let Some(cwd) = override_cwd {
            request["cwd"] = json!(cwd);
        }
        let reply = daemon_request(&mut client, request).await;
        assert_eq!(reply["error"]["code"], "invalid_request", "{reply}");
        assert!(
            reply["error"]["message"]
                .as_str()
                .unwrap()
                .contains("File Manager pilot")
        );
        assert_eq!(std::fs::read_to_string(&source).unwrap(), body);
    }
    assert!(listed(&mut client).await.is_empty());
    assert!(!fixture.path("calls").exists());
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn managed_crash_reopens_across_keeper_pid_namespaces() {
    let fixture = RealDaemonFixture::new();
    fixture.set_server_settings(json!({"fileManagerPilot":true}));
    let project = fixture.path("project");
    std::fs::create_dir(&project).unwrap();
    let transcript = fixture.seed_session_in("pilot", Path::new(ROOT));
    std::fs::rename(transcript, project.join("pilot.jsonl")).unwrap();
    let manifest = fixture.path("agent/server-sessions.json");
    let owned = json!([{"sessionId":"pilot","cwd":ROOT,"projectFile":format!("{ROOT}/pilot.jsonl")}]);
    std::fs::write(&manifest, owned.to_string()).unwrap();
    // Each launch runs the real worker with a new keeper PID namespace and the same project DB.
    let launcher = fixture.path("sudo");
    std::fs::write(
        &launcher,
        r#"#!/usr/bin/python3
import os, sys
root = '/home/osso/file-manager'
worker = '/opt/pi-project/pi-rust'
os.execlp('bwrap', 'bwrap', '--bind', '/', '/', '--unshare-pid', '--die-with-parent', '--proc', '/proc',
          '--ro-bind', os.environ['WORKER'], worker, '--tmpfs', '/home/osso',
          '--bind', os.environ['PROJECT'], root, '--chdir', root,
          '--setenv', 'PI_CODING_AGENT_STATE_DIR', root, '--', worker, *sys.argv[6:])
"#,
    )
    .unwrap();
    std::fs::set_permissions(launcher, std::fs::Permissions::from_mode(0o700)).unwrap();
    let mut server = fixture
        .server_command()
        .env("PATH", format!("{}:/usr/bin", fixture.root.path().display()))
        .env("WORKER", &fixture.executable)
        .env("PROJECT", project)
        .spawn()
        .unwrap();
    let stream = connect_to_starting_daemon(&mut server, &fixture.path("runtime/pi/server.sock")).await;
    let mut client = tokio::io::BufReader::new(stream);
    let attach = json!({"id":"attach","type":"attach_session","mode":"control","sessionId":"pilot"});
    let original = daemon_data(daemon_request(&mut client, attach.clone()).await);
    // Pin the old namespace inode across SIGKILL. Linux can otherwise reuse it immediately.
    let launcher = worker_child_pid(&server);
    let children = std::fs::read_to_string(format!("/proc/{launcher}/task/{launcher}/children")).unwrap();
    let init = children.trim();
    let _old_namespace = std::fs::File::open(format!("/proc/{init}/ns/pid")).unwrap();
    let worker = rustix::process::Pid::from_raw(launcher).unwrap();
    rustix::process::kill_process(worker, rustix::process::Signal::KILL).unwrap();
    let log = wait_for_daemon_log(&fixture, "crashed session pilot", 1).await;
    assert!(log.contains("restarted crashed session pilot"), "{log}");
    let restored = daemon_data(daemon_request(&mut client, attach).await);
    assert_ne!(original["runtimeInstanceId"], restored["runtimeInstanceId"]);
    assert_eq!(
        serde_json::from_slice::<Value>(&std::fs::read(manifest).unwrap()).unwrap(),
        owned
    );
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn managed_crash_limit_pauses_retries_until_daemon_restart() {
    let fixture = RealDaemonFixture::new();
    let (mut server, mut client) = start(&fixture).await;
    let request = json!({"id":"fresh","type":"start_session","cwd":ROOT});
    daemon_data(daemon_request(&mut client, request).await);
    for count in 1..=3 {
        let pid = rustix::process::Pid::from_raw(worker_child_pid(&server)).unwrap();
        rustix::process::kill_process(pid, rustix::process::Signal::KILL).unwrap();
        if count < 3 {
            wait_for_daemon_log(&fixture, "restarted crashed session pilot", count).await;
        }
    }
    wait_for_daemon_log(&fixture, "session pilot crashed 3 times", 1).await;
    fixture.stop(&mut server).await;
    let (mut server, mut client) = start(&fixture).await;
    let attach = json!({"id":"attach","type":"attach_session","mode":"control","sessionId":"pilot"});
    daemon_data(daemon_request(&mut client, attach).await);
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn failed_managed_crash_restart_keeps_the_session_resumable() {
    let fixture = RealDaemonFixture::new();
    let (mut server, mut client) = start(&fixture).await;
    let request = json!({"id":"fresh","type":"start_session","cwd":ROOT});
    let original = daemon_data(daemon_request(&mut client, request).await)["session"].clone();
    let worker = rustix::process::Pid::from_raw(worker_child_pid(&server)).unwrap();
    std::fs::write(fixture.path("fail-launch"), "").unwrap();
    rustix::process::kill_process(worker, rustix::process::Signal::KILL).unwrap();
    wait_for_daemon_log(&fixture, "pi server: restarting crashed session pilot failed:", 1).await;
    let manifest = std::fs::read(fixture.path("agent/server-sessions.json")).unwrap();
    let records: Value = serde_json::from_slice(&manifest).unwrap();
    assert_eq!(records[0]["sessionId"], "pilot");
    assert_ne!(records[0]["stopped"], true);
    std::fs::remove_file(fixture.path("fail-launch")).unwrap();
    let request = json!({"id":"resume","type":"start_session","cwd":ROOT,"resumeSessionId":"pilot"});
    let resumed = daemon_data(daemon_request(&mut client, request).await)["session"].clone();
    assert_eq!(resumed["sessionId"], original["sessionId"]);
    assert_eq!(resumed["sessionPath"], original["sessionPath"]);
    assert_ne!(resumed["runtimeInstanceId"], original["runtimeInstanceId"]);
    stop(&mut client, &resumed).await;
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn file_manager_pilot_resumes_after_crash_and_daemon_restart_until_stopped() {
    let fixture = RealDaemonFixture::new();
    let (mut server, mut client) = start(&fixture).await;
    let request = json!({"id":"fresh","type":"start_session","cwd":ROOT});
    let original = daemon_data(daemon_request(&mut client, request).await)["session"].clone();
    let worker = rustix::process::Pid::from_raw(worker_child_pid(&server)).unwrap();
    rustix::process::kill_process(worker, rustix::process::Signal::KILL).unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(session) = listed(&mut client).await.first()
                && session["sessionId"] == original["sessionId"]
                && session["runtimeInstanceId"] != original["runtimeInstanceId"]
            {
                assert_eq!(session["sessionPath"], original["sessionPath"]);
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("crashed project worker restored");
    // A fresh empty session is discarded on shutdown. Use a persisted positive control.
    fixture.seed_ended_session("ordinary");
    let resume = json!({"id":"resume", "type":"start_session", "cwd":fixture.path("work"),
        "resumeSessionId":"ordinary"});
    let ordinary = daemon_data(daemon_request(&mut client, resume).await)["session"].clone();
    drop(client);
    fixture.stop(&mut server).await;
    let (mut server, mut client) = start(&fixture).await;
    let attach = json!({"id":"restored","type":"attach_session","mode":"control","sessionId":ordinary["sessionId"]});
    let restored = daemon_data(daemon_request(&mut client, attach).await);
    assert_ne!(restored["runtimeInstanceId"], ordinary["runtimeInstanceId"]);
    let attach = json!({"id":"pilot","type":"attach_session","mode":"control","sessionId":"pilot"});
    let pilot = daemon_data(daemon_request(&mut client, attach).await)["session"].clone();
    assert_eq!(pilot["sessionPath"], original["sessionPath"]);
    stop(&mut client, &pilot).await;
    stop(&mut client, &restored["session"]).await;
    drop(client);
    fixture.stop(&mut server).await;
    let (mut server, mut client) = start(&fixture).await;
    assert!(
        listed(&mut client)
            .await
            .iter()
            .any(|s| s["sessionId"] == "pilot" && s["status"] == "ended")
    );
    let calls = std::fs::read_to_string(fixture.path("calls")).unwrap();
    let expected = json!([
        "-n",
        LAUNCHER,
        "file-manager",
        ".",
        "--",
        "--mode",
        "rpc",
        "--session",
        format!("{ROOT}/.pi/pilot.jsonl")
    ]);
    assert_eq!(calls.lines().count(), 3);
    for call in calls.lines().skip(1) {
        assert_eq!(serde_json::from_str::<Value>(call).unwrap(), expected);
    }
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn project_session_restarts_and_resumes_by_existing_id_only() {
    let fixture = RealDaemonFixture::new();
    let (mut server, mut client) = start(&fixture).await;
    let cwd = format!("{ROOT}/src");
    let start = json!({"id":"start","type":"start_session","cwd":cwd,"name":"File Manager"});
    let first = daemon_data(daemon_request(&mut client, start).await)["session"].clone();
    let restart = json!({"id":"restart","type":"restart_session","sessionId":"pilot","runtimeInstanceId":first["runtimeInstanceId"]});
    let next = daemon_data(daemon_request(&mut client, restart).await)["session"].clone();
    assert_eq!(next["sessionId"], first["sessionId"]);
    assert_ne!(next["runtimeInstanceId"], first["runtimeInstanceId"]);
    stop(&mut client, &next).await;
    let resume = json!({"id":"resume","type":"start_session","cwd":cwd,"resumeSessionId":"pilot"});
    let resumed = daemon_data(daemon_request(&mut client, resume).await)["session"].clone();
    assert_eq!(resumed["sessionPath"], first["sessionPath"]);
    assert_eq!(resumed["name"], first["name"]);
    stop(&mut client, &resumed).await;
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn file_manager_pilot_cannot_be_enabled_by_project_or_client() {
    let fixture = RealDaemonFixture::new();
    std::fs::create_dir_all(fixture.path("work/.pi")).unwrap();
    std::fs::write(
        fixture.path("work/.pi/settings.json"),
        r#"{"server":{"fileManagerPilot":true}}"#,
    )
    .unwrap();
    let (mut server, mut client) = fixture.start().await;
    let request = json!({"type":"start_session","id":"off","cwd":ROOT,"fileManagerPilot":true});
    let reply = daemon_request(&mut client, request).await;
    assert_eq!(reply["error"]["code"], "invalid_cwd", "{reply}");
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn file_manager_pilot_rejects_unsupported_requests_and_launch_failure() {
    let fixture = RealDaemonFixture::new();
    let (mut server, mut client) = start(&fixture).await;
    for (mut frame, code) in [
        (json!({"cwd":format!("{ROOT}/a/../b")}), "invalid_cwd"),
        (json!({"cwd":format!("{ROOT}-other")}), "invalid_cwd"),
        (json!({"cwd":ROOT,"resumeSessionId":"other"}), "invalid_request"),
        (json!({"cwd":ROOT,"toolSession":true}), "invalid_request"),
        (
            json!({"cwd":ROOT,"parent":{"hostId":"h","sessionId":"s","agentId":"a"}}),
            "invalid_request",
        ),
    ] {
        frame["type"] = json!("start_session");
        frame["id"] = json!("reject");
        let reply = daemon_request(&mut client, frame).await;
        assert_eq!(reply["error"]["code"], code, "{reply}");
    }
    assert!(!fixture.path("calls").exists());
    let failure = daemon_request(
        &mut client,
        json!({"type":"start_session","id":"bad","cwd":format!("{ROOT}/missing")}),
    )
    .await;
    assert_eq!(failure["success"], false);
    assert_eq!(
        std::fs::read_to_string(fixture.path("calls")).unwrap().lines().count(),
        1
    );
    assert!(listed(&mut client).await.is_empty());
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn managed_summary_lists_session_model_and_only_active_agents() {
    let fixture = RealDaemonFixture::new();
    let (mut server, mut client) = start(&fixture).await;
    let cwd = format!("{ROOT}/managed-summary");
    let session = daemon_data(
        daemon_request(&mut client, json!({"id":"start","type":"start_session","cwd":cwd})).await,
    )["session"]
        .clone();
    assert_eq!(session["sessionId"], "pilot");

    let sessions = listed(&mut client).await;
    let before = sessions
        .iter()
        .find(|s| s["sessionId"] == "pilot")
        .expect("managed summary missing before attach");
    assert_eq!(before["model"], "proxy/fixture");
    assert_eq!(
        before["agents"],
        json!([{
            "id": "managed-active",
            "parentId": "root",
            "displayName": "active helper",
            "agentType": "explore",
            "lifecycle": "running",
            "activity": "read: notes.md",
            "model": "proxy/fixture"
        }])
    );
    let before_text = serde_json::to_string(before).unwrap();
    assert!(!before_text.contains("managed-active-secret"), "{before}");
    assert!(!before_text.contains("managed-completed-secret"), "{before}");
    assert!(!before_text.contains("privateExtra"), "{before}");

    let attach = daemon_request(
        &mut client,
        json!({"id":"attach","type":"attach_session","sessionId":"pilot","mode":"control"}),
    )
    .await;
    assert_eq!(daemon_data(attach)["session"]["sessionId"], "pilot");

    let sessions = listed(&mut client).await;
    let after = sessions
        .iter()
        .find(|s| s["sessionId"] == "pilot")
        .expect("managed summary missing after attach");
    assert_eq!(after["model"], "proxy/fixture");
    assert_eq!(after["agents"], json!([]));
    stop(&mut client, &session).await;
    fixture.stop(&mut server).await;
}
