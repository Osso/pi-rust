use super::*;
use serde_json::{Value, json};

#[path = "file_manager_pilot/linked_user_requests.rs"]
mod linked_user_requests;
#[path = "file_manager_pilot/release_control.rs"]
mod release_control;
#[path = "file_manager_pilot/scheduled_resume.rs"]
mod scheduled_resume;
#[path = "file_manager_pilot/subscription_quota.rs"]
mod subscription_quota;
#[path = "file_manager_pilot/user_questions.rs"]
mod user_questions;
#[path = "file_manager_pilot/web_search.rs"]
mod web_search;

const ROOT: &str = "/home/osso/file-manager";
const LAUNCHER: &str = "/usr/local/libexec/pi-project-launch";
type Client = tokio::io::BufReader<UnixStream>;

async fn start(fixture: &RealDaemonFixture) -> (tokio::process::Child, Client) {
    fixture.set_server_settings(json!({"fileManagerPilot":true}));
    launch(fixture, &mut fixture.server_command()).await
}

const PROJECT_LAUNCHER_SHIM: &str = r#"#!/usr/bin/python3
import json, os, pathlib, sys, time
root = pathlib.Path(__file__).parent
if sys.argv[2] == '/usr/local/libexec/pi-project-network':
    if sys.argv[3] == '--workers':
        sys.exit(0)
    with (root / 'network-calls').open('a') as log:
        print(json.dumps(sys.argv[3:]), file=log)
    if (root / f'fail-{sys.argv[4]}').exists():
        print('pi-project-network: refused test scope', file=sys.stderr)
        sys.exit(65)
    sys.exit(0)
with (root / 'calls').open('a') as log:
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
if '--project-read-file' in sys.argv or '--project-write-file' in sys.argv:
    # The sandbox shows the project directory at /home/osso/file-manager and runs the installed pi.
    view = str(root / 'srv/file-manager')
    args = [arg.replace('/home/osso/file-manager', view) for arg in sys.argv[6:]]
    os.environ['HOME'] = view
    os.execv((root / 'installed-pi').read_text(), ['pi', *args])
if '--project-archive' in sys.argv:
    operation = sys.argv[sys.argv.index('--project-archive') + 1]
    if operation == 'rename' and not (root / 'fail-launch').exists():
        assert sys.argv[8:10] == ['pilot','/home/osso/file-manager/.pi/pilot.jsonl'], sys.argv
        (root / 'private-name').write_text(sys.argv[10])
        sys.exit(0)
    if operation == 'delete' and not (root / 'fail-launch').exists():
        # The sandbox maps /home/osso/file-manager to the project directory on the host.
        path = pathlib.Path(sys.argv[9])
        (root / 'file-manager' / path.relative_to('/home/osso/file-manager')).unlink(missing_ok=True)
        sys.exit(0)
    if operation not in ('archive', 'restore') or pathlib.Path(__file__).with_name('fail-launch').exists():
        print('pi-project-launch: cwd missing', file=sys.stderr)
        sys.exit(65)
    sys.exit(0)
if sys.argv[4] == 'missing' or pathlib.Path(__file__).with_name('fail-launch').exists():
    print('pi-project-launch: cwd missing', file=sys.stderr)
    sys.exit(65)
session_id = 'pilot'
if cgroup_root := os.environ.get('PI_PROJECT_SCOPE_CGROUP_ROOT'):
    project, relative = sys.argv[3:5]
    session_id = f'{project}-{relative}'
    # Like real sudo, only the forked launcher is in the project scope.
    child = os.fork()
    if child:
        _, status = os.waitpid(child, 0)
        sys.exit(os.waitstatus_to_exitcode(status))
    pid = os.getpid()
    scope = f'pi-project-{project}-{pid}.scope'
    (pathlib.Path(cgroup_root) / str(pid)).write_text(f'0::/pi.slice/pi-project.slice/{scope}\n')
    (root / f'scope-{session_id}').write_text(scope)
settle = root / 'settle'
if sys.argv[4] == 'busy-restore':
    print(json.dumps({'type':'agent_start'}),flush=True)
name_file = settle.with_name('private-name')
if '--name' in sys.argv:
    name_file.write_text(sys.argv[sys.argv.index('--name')+1])

def request_daemon(request_id, **probe):
    print(json.dumps(dict(type='worker_request',id=request_id,**probe)),flush=True)
    return json.loads(next(sys.stdin))

finished = False
for line in sys.stdin:
    req = json.loads(line)
    if req['type'] == 'bind_worker_pipe' and (root / 'bind-resume-probe').exists():
        # Wait for the daemon's reply before acknowledging the bind.
        reply = request_daemon('bind-resume', method='has_scheduled_resume', payload={})
        (root / 'bind-resume-response').write_text(json.dumps(reply))
    if req['type'] == 'get_state':
        gate = pathlib.Path(__file__).with_name('pause-readiness')
        if gate.exists():
            gate.with_name('waiting').touch()
        while gate.exists():
            time.sleep(0.02)
    if req['type'] == 'receive_project_mail':
        (root / 'received').write_text(json.dumps(req['mail']))
        with (root / 'mail-receipts').open('a') as log:
            print(json.dumps(dict(mail=req['mail'], receivedAtMs=time.time_ns() // 1_000_000)), file=log)
    managed = sys.argv[4] == 'managed-summary'
    data = {'sessionId':session_id,'sessionFile':f'/home/osso/{sys.argv[3]}/.pi/{session_id}.jsonl'}
    if req['type'] in ('set_session_name', 'clear_session_name'):
        name = req.get('name')
        name_file.write_text(name or '')
        print(json.dumps(dict(type='session_info_changed',name=name)),flush=True)
    if req['type'] == 'get_state' and name_file.exists() and name_file.read_text():
        data['sessionName'] = name_file.read_text()
    goal = settle.with_name('goal-active')
    if req['type'] == 'get_state' and goal.exists():
        data['extensionStatuses'] = {'goal':'goal: finish work'}
    if req['type'] == 'prompt':
        status = {'/goal set Review evidence':'goal: Review evidence', '/goal pause':'goal paused: waiting'}
        if req.get('message') in status:
            print(json.dumps(dict(type='extension_ui_request', id='goal-status', method='setStatus',
                statusKey='goal', statusText=status[req['message']])), flush=True)
    if req['type'] == 'get_loop_active':
        data = pathlib.Path(__file__).with_name('loop-active').exists()
    if req['type'] == 'describe_session':
        data = 'Session pilot\ncwd: /live/src\ngoal: live goal'
    if 'probe' in req:
        data = request_daemon('worker-id', **req['probe'])
    if managed and req['type'] != 'get_loop_active':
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
    if req['type'] == 'get_agents' and sys.argv[4] == 'busy-restore' and not settle.exists():
        # The test deletes `root` at its end, also without `settle`.
        while root.exists() and not settle.exists():
            time.sleep(0.02)
        if goal.exists():
            status = dict(type='extension_ui_request',method='setStatus',statusKey='goal')
            state = goal.read_text()
            if state == 'running':
                status['statusText'] = 'goal: finish work'
            if state == 'paused':
                status['statusText'] = 'goal paused: waiting'
            print(json.dumps(dict(status,id=state)),flush=True)
        print(json.dumps({'type':'agent_end','messages':[]}),flush=True)
        print(json.dumps({'type':'agent_settled','aborted':False}),flush=True)
if sys.argv[3] == 'demo' and '--session' not in sys.argv:
    # Simulate listener retirement after stdin EOF, before a clean exit.
    time.sleep(0.2)
    pathlib.Path(__file__).with_name('listener.retired').write_text(str(os.getppid()))
"#;

pub(super) async fn launch(
    fixture: &RealDaemonFixture,
    command: &mut tokio::process::Command,
) -> (tokio::process::Child, Client) {
    let sudo = fixture.path("sudo");
    std::fs::write(&sudo, PROJECT_LAUNCHER_SHIM).unwrap();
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

async fn archived_listed(client: &mut Client) -> Vec<Value> {
    daemon_data(daemon_request(client, json!({"id":"archived","type":"list_archived_sessions"})).await)["sessions"]
        .as_array()
        .unwrap()
        .clone()
}

fn project_archive_calls(fixture: &RealDaemonFixture) -> Vec<Value> {
    let Ok(log) = std::fs::read_to_string(fixture.path("calls")) else {
        return Vec::new();
    };
    log.lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .filter(|call: &Value| {
            call.as_array()
                .is_some_and(|args| args.iter().any(|arg| arg == "--project-archive"))
        })
        .collect()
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
    let (mut blocker, blocked) = block_project_rpc(&fixture, &project).await;
    let send = call(
        "send_agent_message",
        json!({"toAgentId":"main","toSessionId":"pilot","body":"hello\nfrom host"}),
    );
    let result = tokio::time::timeout(Duration::from_secs(5), daemon_request(&mut client, send))
        .await
        .expect("host mail acknowledges before activity lock release");
    let result = daemon_data(result);
    let tool = &result["response"]["data"]["result"];
    assert_eq!(result["response"]["success"], true, "{result}");
    assert_ne!(tool["isError"], true, "{result}");
    assert_eq!(tool["content"][0]["text"], "Sent.", "{result}");
    std::fs::remove_file(fixture.path("pause-readiness")).unwrap();
    assert_eq!(
        daemon_data(daemon_response(&mut blocker, &blocked["id"]).await)["response"]["success"],
        true
    );
    drop(blocker);
    assert_host_mail(&fixture, &host, "hello\nfrom host").await;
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

async fn block_project_rpc(fixture: &RealDaemonFixture, project: &Value) -> (Client, Value) {
    let mut blocker = tokio::io::BufReader::new(
        UnixStream::connect(fixture.path("runtime/pi/server.sock"))
            .await
            .unwrap(),
    );
    daemon_data(
        daemon_request(
            &mut blocker,
            json!({"id":"attach-blocker","type":"attach_session","sessionId":project["sessionId"],"mode":"control"}),
        )
        .await,
    );
    std::fs::write(fixture.path("pause-readiness"), "").unwrap();
    let blocked = json!({
        "id":"block","type":"session_rpc","sessionId":project["sessionId"],
        "runtimeInstanceId":project["runtimeInstanceId"],
        "command":{"type":"get_state"}
    });
    blocker
        .get_mut()
        .write_all(format!("{blocked}\n").as_bytes())
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        while !fixture.path("waiting").exists() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("worker is waiting in the activity-locked command");
    (blocker, blocked)
}

fn deployment_fixture() -> RealDaemonFixture {
    let fixture = RealDaemonFixture::new();
    fixture.set_server_settings(json!({"fileManagerPilot":true}));
    std::fs::write(
        fixture.path("projects"),
        "file-manager 42001 /home/osso/file-manager\ndemo-tools 42003 /home/osso/demo-tools\n",
    )
    .unwrap();
    std::fs::create_dir(fixture.path("cgroup-seam")).unwrap();
    fixture
}

async fn start_deployment_daemon(fixture: &RealDaemonFixture) -> (tokio::process::Child, Client) {
    let mut command = fixture.server_command();
    command
        .env("PI_PROJECTS_MAPPING", fixture.path("projects"))
        .env("PI_PROJECT_SCOPE_CGROUP_ROOT", fixture.path("cgroup-seam"))
        .env(
            "PI_PROJECT_NETWORK_COMMAND",
            format!(
                "{} -n /usr/local/libexec/pi-project-network",
                fixture.path("sudo").display()
            ),
        );
    launch(fixture, &mut command).await
}

async fn start_deployment_worker(client: &mut Client, relative: &str) -> Value {
    let request = json!({"id":"start","type":"start_session","cwd":format!("{ROOT}/{relative}")});
    let data = daemon_data(daemon_request(client, request).await);
    assert_eq!(data["session"]["projectId"], "file-manager", "{data}");
    data["session"].clone()
}

fn read_deployment_scope(fixture: &RealDaemonFixture, session: &Value) -> String {
    let session_id = session["sessionId"].as_str().unwrap();
    std::fs::read_to_string(fixture.path(&format!("scope-{session_id}"))).unwrap()
}

fn read_deployment_network_calls(fixture: &RealDaemonFixture) -> Vec<Value> {
    let log = match std::fs::read_to_string(fixture.path("network-calls")) {
        Ok(log) => log,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Vec::new(),
        Err(error) => panic!("Cannot read network helper calls: {error}"),
    };
    log.lines().map(|line| serde_json::from_str(line).unwrap()).collect()
}

async fn set_allow_deployments(client: &mut Client, session: &Value, enabled: bool) -> Value {
    let request =
        json!({"id":"deploy","type":"set_allow_deployments","sessionId":session["sessionId"],"enabled":enabled});
    daemon_request(client, request).await
}

async fn set_deployment_test_lan(client: &mut Client, session: &Value, enabled: bool) {
    let request = json!({"id":"lan","type":"set_local_network","sessionId":session["sessionId"],"enabled":enabled});
    daemon_data(daemon_request(client, request).await);
}

async fn set_journal_access(client: &mut Client, session: &Value, enabled: bool) -> Value {
    let request =
        json!({"id":"journal","type":"set_journal_access","sessionId":session["sessionId"],"enabled":enabled});
    daemon_request(client, request).await
}

async fn assert_permission_sessions(client: &mut Client, kind: &str, expected: &[&Value]) {
    let response = daemon_request(client, json!({"id":"allowed","type":kind})).await;
    let data = daemon_data(response);
    let rows = data["sessions"].as_array().unwrap();
    assert_eq!(rows.len(), expected.len(), "{data}");
    for session in expected {
        let row = deployment_session_row(rows, session);
        assert_eq!(row["sessionPath"], session["sessionPath"], "{row}");
    }
}

async fn assert_allowed_deployments(client: &mut Client, expected: &[&Value]) {
    assert_permission_sessions(client, "list_allow_deployments", expected).await;
}

async fn assert_journal_access(client: &mut Client, expected: &[&Value]) {
    assert_permission_sessions(client, "list_journal_access", expected).await;
}

fn deployment_session_row<'a>(rows: &'a [Value], session: &Value) -> &'a Value {
    let id = &session["sessionId"];
    rows.iter()
        .find(|row| row["sessionId"] == *id)
        .unwrap_or_else(|| panic!("Session {id} is not in {rows:?}"))
}

#[tokio::test]
async fn managed_deployments_default_off_and_require_eligible_project() {
    let fixture = deployment_fixture();
    let (mut server, mut client) = start_deployment_daemon(&fixture).await;
    let eligible = start_deployment_worker(&mut client, "eligible").await;
    let request = json!({"id":"other","type":"start_session","projectId":"demo"});
    let ineligible = daemon_data(daemon_request(&mut client, request).await)["session"].clone();
    assert_eq!(ineligible["projectId"], "demo");

    let rows = listed(&mut client).await;
    let eligible_row = deployment_session_row(&rows, &eligible);
    let ineligible_row = deployment_session_row(&rows, &ineligible);
    assert_eq!(eligible_row.get("deployEligible"), Some(&json!(true)), "{eligible_row}");
    assert_eq!(eligible_row.get("allowDeployments"), None, "{eligible_row}");
    assert_eq!(ineligible_row.get("deployEligible"), None, "{ineligible_row}");
    assert_eq!(ineligible_row.get("allowDeployments"), None, "{ineligible_row}");
    assert_allowed_deployments(&mut client, &[]).await;

    let remote = json!({"id":"remote", "type":"set_allow_deployments", "sessionId":eligible["sessionId"],
        "enabled":true, "hostId":"another-host"});
    let reply = daemon_request(&mut client, remote).await;
    assert_eq!(reply["error"]["code"], "not_allowed", "{reply}");
    let reply = set_allow_deployments(&mut client, &ineligible, true).await;
    assert_eq!(reply["error"]["code"], "not_allowed", "{reply}");
    assert_allowed_deployments(&mut client, &[]).await;
    assert!(read_deployment_network_calls(&fixture).is_empty());
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn managed_deployments_are_independent_of_lan_and_other_sessions() {
    let fixture = deployment_fixture();
    let (mut server, mut client) = start_deployment_daemon(&fixture).await;
    let first = start_deployment_worker(&mut client, "first").await;
    let second = start_deployment_worker(&mut client, "second").await;
    let first_scope = read_deployment_scope(&fixture, &first);
    let second_scope = read_deployment_scope(&fixture, &second);
    assert_ne!(first_scope, second_scope);

    set_deployment_test_lan(&mut client, &first, true).await;
    assert_allowed_deployments(&mut client, &[]).await;
    set_deployment_test_lan(&mut client, &first, false).await;
    daemon_data(set_allow_deployments(&mut client, &first, true).await);
    let rows = listed(&mut client).await;
    let first_row = deployment_session_row(&rows, &first);
    let second_row = deployment_session_row(&rows, &second);
    assert_eq!(first_row.get("allowDeployments"), Some(&json!(true)), "{first_row}");
    assert_eq!(first_row.get("localNetwork"), None, "{first_row}");
    assert_eq!(second_row.get("allowDeployments"), None, "{second_row}");
    assert_allowed_deployments(&mut client, &[&first]).await;

    daemon_data(set_allow_deployments(&mut client, &second, true).await);
    set_deployment_test_lan(&mut client, &first, true).await;
    assert_allowed_deployments(&mut client, &[&first, &second]).await;
    daemon_data(set_allow_deployments(&mut client, &first, false).await);
    let rows = listed(&mut client).await;
    let first_row = deployment_session_row(&rows, &first);
    let second_row = deployment_session_row(&rows, &second);
    assert_eq!(first_row.get("allowDeployments"), None, "{first_row}");
    assert_eq!(first_row.get("localNetwork"), Some(&json!(true)), "{first_row}");
    assert_eq!(second_row.get("allowDeployments"), Some(&json!(true)), "{second_row}");
    assert_allowed_deployments(&mut client, &[&second]).await;
    assert_eq!(
        read_deployment_network_calls(&fixture),
        [
            json!([first_scope, "on"]),
            json!([first_scope, "off"]),
            json!([first_scope, "deploy-on"]),
            json!([second_scope, "deploy-on"]),
            json!([first_scope, "on"]),
            json!([first_scope, "deploy-off"]),
        ]
    );
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn managed_deployments_helper_failure_blocks_enable_and_revokes_grant() {
    let fixture = deployment_fixture();
    let (mut server, mut client) = start_deployment_daemon(&fixture).await;
    let session = start_deployment_worker(&mut client, "failure").await;
    let scope = read_deployment_scope(&fixture, &session);

    let fail_enable = fixture.path("fail-deploy-on");
    std::fs::write(&fail_enable, "").unwrap();
    let reply = set_allow_deployments(&mut client, &session, true).await;
    assert_eq!(reply["error"]["code"], "server_error", "{reply}");
    assert_eq!(
        read_deployment_network_calls(&fixture),
        [json!([scope, "deploy-on"])],
        "{reply}"
    );
    assert_allowed_deployments(&mut client, &[]).await;
    let rows = listed(&mut client).await;
    assert_eq!(deployment_session_row(&rows, &session).get("allowDeployments"), None);

    std::fs::remove_file(fail_enable).unwrap();
    daemon_data(set_allow_deployments(&mut client, &session, true).await);
    assert_allowed_deployments(&mut client, &[&session]).await;
    std::fs::write(fixture.path("fail-deploy-off"), "").unwrap();
    let reply = set_allow_deployments(&mut client, &session, false).await;
    assert_eq!(reply["error"]["code"], "server_error", "{reply}");
    assert_eq!(
        read_deployment_network_calls(&fixture),
        [
            json!([scope, "deploy-on"]),
            json!([scope, "deploy-on"]),
            json!([scope, "deploy-off"])
        ],
        "{reply}"
    );
    assert_allowed_deployments(&mut client, &[]).await;
    let rows = listed(&mut client).await;
    assert_eq!(deployment_session_row(&rows, &session).get("allowDeployments"), None);
    fixture.stop(&mut server).await;
}

/// 2026-12-24: the lease timer saved its scope record on the thread that answers every client, and
/// that write waited for the write lock of the control database.
#[tokio::test]
async fn clients_are_answered_while_a_deployment_lease_waits_for_the_control_database() {
    let fixture = deployment_fixture();
    let (mut server, mut client) = start_deployment_daemon(&fixture).await;
    let launched = std::time::Instant::now();
    let session = start_deployment_worker(&mut client, "renew").await;
    assert_eq!(
        set_allow_deployments(&mut client, &session, true).await["success"],
        true
    );
    assert_eq!(read_deployment_network_calls(&fixture).len(), 1);

    // The first renewal starts 30 s after the launch. It calls the helper, then saves the scope.
    tokio::time::sleep(Duration::from_secs(27).saturating_sub(launched.elapsed())).await;
    let writer = rusqlite::Connection::open(pi_js_compat::js_json::encode_node_utf8(&fixture.db())).unwrap();
    writer.busy_timeout(Duration::from_secs(10)).unwrap();
    writer.execute_batch("BEGIN IMMEDIATE").unwrap();
    let mut slowest = Duration::ZERO;
    let mut answers_after_renewal = 0;
    while answers_after_renewal < 10 {
        assert!(
            launched.elapsed() < Duration::from_secs(60),
            "the lease was not renewed"
        );
        let asked = std::time::Instant::now();
        daemon_data(daemon_request(&mut client, json!({"id":"hello","type":"hello","version":1})).await);
        slowest = slowest.max(asked.elapsed());
        if read_deployment_network_calls(&fixture).len() > 1 {
            answers_after_renewal += 1;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    writer.execute_batch("ROLLBACK").unwrap();

    assert!(
        slowest < Duration::from_secs(1),
        "a client waited {slowest:?} for another writer"
    );
    drop(client);
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn managed_deployments_renew_live_scope_and_release_on_stop() {
    let fixture = deployment_fixture();
    let (mut server, mut client) = start_deployment_daemon(&fixture).await;
    let session = start_deployment_worker(&mut client, "renew").await;
    let scope = read_deployment_scope(&fixture, &session);
    daemon_data(set_allow_deployments(&mut client, &session, true).await);
    let grant = json!([scope, "deploy-on"]);
    tokio::time::timeout(Duration::from_secs(45), async {
        while read_deployment_network_calls(&fixture).len() < 2 {
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    })
    .await
    .expect("live scope must renew before the 90s lease expires");
    stop(&mut client, &session).await;
    assert_eq!(
        read_deployment_network_calls(&fixture),
        [grant.clone(), grant, json!([scope, "deploy-off"])]
    );
    assert_allowed_deployments(&mut client, &[&session]).await;
    std::fs::remove_file(fixture.path("projects")).unwrap();
    let rows = listed(&mut client).await;
    let saved = deployment_session_row(&rows, &session);
    assert_eq!(saved.get("deployEligible"), None);
    assert_eq!(saved["allowDeployments"], true);
    daemon_data(set_allow_deployments(&mut client, &session, false).await);
    assert_allowed_deployments(&mut client, &[]).await;
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn managed_deployments_restore_grant_and_apply_to_restarted_scope() {
    let fixture = deployment_fixture();
    let (mut server, mut client) = start_deployment_daemon(&fixture).await;
    let session = start_deployment_worker(&mut client, "restart").await;
    let old_scope = read_deployment_scope(&fixture, &session);
    daemon_data(set_allow_deployments(&mut client, &session, true).await);
    drop(client);
    fixture.stop(&mut server).await;

    let (mut server, mut client) = start_deployment_daemon(&fixture).await;
    let request = json!({"id":"attach","type":"attach_session","mode":"control","sessionId":session["sessionId"]});
    let attached = daemon_data(daemon_request(&mut client, request).await);
    assert_ne!(
        attached["session"]["runtimeInstanceId"], session["runtimeInstanceId"],
        "{attached}"
    );
    let new_scope = read_deployment_scope(&fixture, &session);
    assert_ne!(old_scope, new_scope);
    assert_allowed_deployments(&mut client, &[&session]).await;
    let rows = listed(&mut client).await;
    let row = deployment_session_row(&rows, &session);
    assert_eq!(row.get("deployEligible"), Some(&json!(true)), "{row}");
    assert_eq!(row.get("allowDeployments"), Some(&json!(true)), "{row}");
    assert_eq!(row.get("localNetwork"), None, "{row}");
    let restore = json!([new_scope, "deploy-on"]);
    tokio::time::timeout(Duration::from_secs(10), async {
        while !read_deployment_network_calls(&fixture).contains(&restore) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("Expected {restore}, got {:?}", read_deployment_network_calls(&fixture)));
    fixture.stop(&mut server).await;
}

/// A job in a worker scope that outlives the worker, like a detached runner.
struct ScopeJob(std::process::Child);

impl ScopeJob {
    fn start(fixture: &RealDaemonFixture, scope: &str) -> Self {
        let child = std::process::Command::new("sleep").arg("600").spawn().unwrap();
        let cgroup = format!("0::/pi.slice/pi-project.slice/{scope}\n");
        std::fs::write(fixture.path(&format!("cgroup-seam/{}", child.id())), cgroup).unwrap();
        Self(child)
    }
}

impl Drop for ScopeJob {
    fn drop(&mut self) {
        self.0.kill().unwrap();
        self.0.wait().unwrap();
    }
}

/// Restarts the daemon and waits until it has restored the session. Returns the session's new scope.
async fn restart_deployment_daemon(
    fixture: &RealDaemonFixture,
    server: &mut tokio::process::Child,
    session: &Value,
) -> (tokio::process::Child, Client, String) {
    fixture.stop(server).await;
    let (server, mut client) = start_deployment_daemon(fixture).await;
    let request = json!({"id":"attach","type":"attach_session","mode":"control","sessionId":session["sessionId"]});
    daemon_data(daemon_request(&mut client, request).await);
    let scope = read_deployment_scope(fixture, session);
    (server, client, scope)
}

async fn wait_for_network_calls(fixture: &RealDaemonFixture, expected: &[Value]) {
    let settled = tokio::time::timeout(Duration::from_secs(10), async {
        while read_deployment_network_calls(fixture).len() < expected.len() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    });
    let _ = settled.await;
    assert_eq!(read_deployment_network_calls(fixture), expected);
}

/// agent-server, 2026-12-22: restarts reset the Release Manager polls of jobs that outlived their worker.
#[tokio::test]
async fn managed_deployments_keep_the_lease_of_a_job_that_outlives_a_daemon_restart() {
    let fixture = deployment_fixture();
    let (mut server, mut client) = start_deployment_daemon(&fixture).await;
    let session = start_deployment_worker(&mut client, "outlive").await;
    let first = read_deployment_scope(&fixture, &session);
    daemon_data(set_allow_deployments(&mut client, &session, true).await);
    let job = ScopeJob::start(&fixture, &first);
    drop(client);

    let (mut server, client, second) = restart_deployment_daemon(&fixture, &mut server, &session).await;
    let mut calls = vec![
        json!([first, "deploy-on"]),
        json!([second, "deploy-on"]),
        json!([first, "deploy-on"]),
    ];
    wait_for_network_calls(&fixture, &calls).await;
    drop(client);

    // The second scope is empty after the next restart. The job in the first one still runs.
    let (mut server, mut client, third) = restart_deployment_daemon(&fixture, &mut server, &session).await;
    calls.extend([json!([third, "deploy-on"]), json!([first, "deploy-on"])]);
    wait_for_network_calls(&fixture, &calls).await;

    daemon_data(set_allow_deployments(&mut client, &session, false).await);
    let mut revoked = read_deployment_network_calls(&fixture).split_off(calls.len());
    revoked.sort_by_key(Value::to_string);
    let mut expected = [json!([first, "deploy-off"]), json!([third, "deploy-off"])];
    expected.sort_by_key(Value::to_string);
    assert_eq!(revoked, expected);
    drop(client);

    let before = read_deployment_network_calls(&fixture);
    let (mut server, mut client, fourth) = restart_deployment_daemon(&fixture, &mut server, &session).await;
    daemon_data(set_allow_deployments(&mut client, &session, true).await);
    let calls = read_deployment_network_calls(&fixture).split_off(before.len());
    assert_eq!(calls, [json!([fourth, "deploy-on"])]);
    drop(job);
    drop(client);
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn managed_deployments_turned_off_without_a_worker_revoke_the_surviving_scope() {
    let fixture = deployment_fixture();
    let (mut server, mut client) = start_deployment_daemon(&fixture).await;
    let session = start_deployment_worker(&mut client, "unrestored").await;
    let scope = read_deployment_scope(&fixture, &session);
    daemon_data(set_allow_deployments(&mut client, &session, true).await);
    let _job = ScopeJob::start(&fixture, &scope);
    drop(client);
    fixture.stop(&mut server).await;
    assert_eq!(read_deployment_network_calls(&fixture), [json!([scope, "deploy-on"])]);
    std::fs::write(fixture.path("fail-launch"), "").unwrap();

    let (mut server, mut client) = start_deployment_daemon(&fixture).await;
    let id = session["sessionId"].as_str().unwrap();
    wait_for_daemon_log(&fixture, &format!("reopening session {id}"), 1).await;
    daemon_data(set_allow_deployments(&mut client, &session, false).await);
    assert_eq!(
        read_deployment_network_calls(&fixture),
        [json!([scope, "deploy-on"]), json!([scope, "deploy-off"])]
    );
    drop(client);
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn managed_journal_defaults_off_and_requires_eligible_project() {
    let fixture = deployment_fixture();
    let (mut server, mut client) = start_deployment_daemon(&fixture).await;
    let eligible = start_deployment_worker(&mut client, "journal-eligible").await;
    let request = json!({"id":"other","type":"start_session","projectId":"demo"});
    let ineligible = daemon_data(daemon_request(&mut client, request).await)["session"].clone();

    let rows = listed(&mut client).await;
    let eligible_row = deployment_session_row(&rows, &eligible);
    let ineligible_row = deployment_session_row(&rows, &ineligible);
    assert_eq!(eligible_row.get("deployEligible"), Some(&json!(true)), "{eligible_row}");
    assert_eq!(eligible_row.get("journalAccess"), None, "{eligible_row}");
    assert_eq!(ineligible_row.get("deployEligible"), None, "{ineligible_row}");
    assert_eq!(ineligible_row.get("journalAccess"), None, "{ineligible_row}");
    assert_journal_access(&mut client, &[]).await;

    let remote = json!({"id":"remote","type":"set_journal_access","sessionId":eligible["sessionId"],
        "enabled":true,"hostId":"another-host"});
    let reply = daemon_request(&mut client, remote).await;
    assert_eq!(reply["error"]["code"], "not_allowed", "{reply}");
    let reply = set_journal_access(&mut client, &ineligible, true).await;
    assert_eq!(reply["error"]["code"], "not_allowed", "{reply}");
    assert_journal_access(&mut client, &[]).await;
    assert!(read_deployment_network_calls(&fixture).is_empty());
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn managed_journal_and_deployments_share_one_endpoint_lease() {
    let fixture = deployment_fixture();
    let (mut server, mut client) = start_deployment_daemon(&fixture).await;
    let first = start_deployment_worker(&mut client, "journal-shared-first").await;
    let second = start_deployment_worker(&mut client, "journal-shared-second").await;
    let first_scope = read_deployment_scope(&fixture, &first);
    let second_scope = read_deployment_scope(&fixture, &second);
    let first_on = json!([first_scope.clone(), "deploy-on"]);
    let first_off = json!([first_scope.clone(), "deploy-off"]);
    let second_on = json!([second_scope.clone(), "deploy-on"]);
    let second_off = json!([second_scope.clone(), "deploy-off"]);

    daemon_data(set_allow_deployments(&mut client, &first, true).await);
    daemon_data(set_journal_access(&mut client, &first, true).await);
    assert_allowed_deployments(&mut client, &[&first]).await;
    assert_journal_access(&mut client, &[&first]).await;
    let rows = listed(&mut client).await;
    let row = deployment_session_row(&rows, &first);
    assert_eq!(row.get("allowDeployments"), Some(&json!(true)), "{row}");
    assert_eq!(row.get("journalAccess"), Some(&json!(true)), "{row}");
    assert_eq!(read_deployment_network_calls(&fixture), std::slice::from_ref(&first_on));

    daemon_data(set_allow_deployments(&mut client, &first, false).await);
    assert_allowed_deployments(&mut client, &[]).await;
    assert_journal_access(&mut client, &[&first]).await;
    let rows = listed(&mut client).await;
    let row = deployment_session_row(&rows, &first);
    assert_eq!(row.get("allowDeployments"), None, "{row}");
    assert_eq!(row.get("journalAccess"), Some(&json!(true)), "{row}");
    assert_eq!(read_deployment_network_calls(&fixture), std::slice::from_ref(&first_on));

    daemon_data(set_journal_access(&mut client, &first, false).await);
    assert_allowed_deployments(&mut client, &[]).await;
    assert_journal_access(&mut client, &[]).await;
    let rows = listed(&mut client).await;
    assert_eq!(deployment_session_row(&rows, &first).get("journalAccess"), None);
    assert_eq!(
        read_deployment_network_calls(&fixture),
        [first_on.clone(), first_off.clone()]
    );

    daemon_data(set_journal_access(&mut client, &second, true).await);
    daemon_data(set_allow_deployments(&mut client, &second, true).await);
    assert_allowed_deployments(&mut client, &[&second]).await;
    assert_journal_access(&mut client, &[&second]).await;
    assert_eq!(
        read_deployment_network_calls(&fixture),
        [first_on.clone(), first_off.clone(), second_on.clone()]
    );

    daemon_data(set_journal_access(&mut client, &second, false).await);
    assert_allowed_deployments(&mut client, &[&second]).await;
    assert_journal_access(&mut client, &[]).await;
    assert_eq!(
        read_deployment_network_calls(&fixture),
        [first_on.clone(), first_off.clone(), second_on.clone()]
    );
    daemon_data(set_allow_deployments(&mut client, &second, false).await);
    assert_allowed_deployments(&mut client, &[]).await;
    assert_eq!(
        read_deployment_network_calls(&fixture),
        [first_on, first_off, second_on, second_off]
    );
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn managed_journal_is_independent_of_lan() {
    let fixture = deployment_fixture();
    let (mut server, mut client) = start_deployment_daemon(&fixture).await;
    let session = start_deployment_worker(&mut client, "journal-lan").await;
    let scope = read_deployment_scope(&fixture, &session);

    set_deployment_test_lan(&mut client, &session, true).await;
    assert_journal_access(&mut client, &[]).await;
    let rows = listed(&mut client).await;
    let row = deployment_session_row(&rows, &session);
    assert_eq!(row.get("localNetwork"), Some(&json!(true)), "{row}");
    assert_eq!(row.get("journalAccess"), None, "{row}");
    set_deployment_test_lan(&mut client, &session, false).await;

    daemon_data(set_journal_access(&mut client, &session, true).await);
    set_deployment_test_lan(&mut client, &session, true).await;
    assert_journal_access(&mut client, &[&session]).await;
    let rows = listed(&mut client).await;
    let row = deployment_session_row(&rows, &session);
    assert_eq!(row.get("localNetwork"), Some(&json!(true)), "{row}");
    assert_eq!(row.get("journalAccess"), Some(&json!(true)), "{row}");

    daemon_data(set_journal_access(&mut client, &session, false).await);
    assert_journal_access(&mut client, &[]).await;
    let rows = listed(&mut client).await;
    let row = deployment_session_row(&rows, &session);
    assert_eq!(row.get("localNetwork"), Some(&json!(true)), "{row}");
    assert_eq!(row.get("journalAccess"), None, "{row}");
    assert_eq!(
        read_deployment_network_calls(&fixture),
        [
            json!([scope.clone(), "on"]),
            json!([scope.clone(), "off"]),
            json!([scope.clone(), "deploy-on"]),
            json!([scope.clone(), "on"]),
            json!([scope, "deploy-off"]),
        ]
    );
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn managed_journal_helper_failure_blocks_enable_and_revokes_grant() {
    let fixture = deployment_fixture();
    let (mut server, mut client) = start_deployment_daemon(&fixture).await;
    let session = start_deployment_worker(&mut client, "journal-failure").await;
    let scope = read_deployment_scope(&fixture, &session);

    let fail_enable = fixture.path("fail-deploy-on");
    std::fs::write(&fail_enable, "").unwrap();
    let reply = set_journal_access(&mut client, &session, true).await;
    assert_eq!(reply["error"]["code"], "server_error", "{reply}");
    assert_eq!(
        read_deployment_network_calls(&fixture),
        [json!([scope.clone(), "deploy-on"])],
        "{reply}"
    );
    assert_journal_access(&mut client, &[]).await;
    let rows = listed(&mut client).await;
    assert_eq!(deployment_session_row(&rows, &session).get("journalAccess"), None);

    std::fs::remove_file(fail_enable).unwrap();
    daemon_data(set_journal_access(&mut client, &session, true).await);
    assert_journal_access(&mut client, &[&session]).await;
    std::fs::write(fixture.path("fail-deploy-off"), "").unwrap();
    let reply = set_journal_access(&mut client, &session, false).await;
    assert_eq!(reply["error"]["code"], "server_error", "{reply}");
    assert_eq!(
        read_deployment_network_calls(&fixture),
        [
            json!([scope.clone(), "deploy-on"]),
            json!([scope.clone(), "deploy-on"]),
            json!([scope, "deploy-off"]),
        ],
        "{reply}"
    );
    assert_journal_access(&mut client, &[]).await;
    let rows = listed(&mut client).await;
    assert_eq!(deployment_session_row(&rows, &session).get("journalAccess"), None);
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn managed_journal_unloaded_save_and_restore_share_the_lease() {
    let fixture = deployment_fixture();
    let (mut server, mut client) = start_deployment_daemon(&fixture).await;
    let live = start_deployment_worker(&mut client, "journal-resume").await;
    let request = json!({"id":"unload","type":"unload_session","sessionId":live["sessionId"],"runtimeInstanceId":live["runtimeInstanceId"]});
    let session = daemon_data(daemon_request(&mut client, request).await)["session"].clone();
    assert_eq!(session["unloaded"], true, "{session}");
    let old_scope = read_deployment_scope(&fixture, &session);

    daemon_data(set_allow_deployments(&mut client, &session, true).await);
    daemon_data(set_journal_access(&mut client, &session, true).await);
    assert!(read_deployment_network_calls(&fixture).is_empty());
    assert_allowed_deployments(&mut client, &[&session]).await;
    assert_journal_access(&mut client, &[&session]).await;
    let rows = listed(&mut client).await;
    let row = deployment_session_row(&rows, &session);
    assert_eq!(row.get("deployEligible"), Some(&json!(true)), "{row}");
    assert_eq!(row.get("allowDeployments"), Some(&json!(true)), "{row}");
    assert_eq!(row.get("journalAccess"), Some(&json!(true)), "{row}");

    drop(client);
    fixture.stop(&mut server).await;
    assert!(read_deployment_network_calls(&fixture).is_empty());
    let (mut server, mut client) = start_deployment_daemon(&fixture).await;
    assert!(read_deployment_network_calls(&fixture).is_empty());
    let request =
        json!({"id":"resume","type":"start_session","cwd":session["cwd"],"resumeSessionId":session["sessionId"]});
    daemon_data(daemon_request(&mut client, request).await);
    let new_scope = read_deployment_scope(&fixture, &session);
    assert_ne!(old_scope, new_scope);
    assert_allowed_deployments(&mut client, &[&session]).await;
    assert_journal_access(&mut client, &[&session]).await;
    let restore = json!([new_scope.clone(), "deploy-on"]);
    tokio::time::timeout(Duration::from_secs(10), async {
        while !read_deployment_network_calls(&fixture).contains(&restore) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("Expected {restore}, got {:?}", read_deployment_network_calls(&fixture)));
    assert_eq!(read_deployment_network_calls(&fixture), [restore]);
    fixture.stop(&mut server).await;
}

async fn assert_host_mail(fixture: &RealDaemonFixture, host: &Value, body: &str) {
    tokio::time::timeout(Duration::from_secs(10), async {
        while !fixture.path("received").exists() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("project receives queued host mail");
    let mail: Value = serde_json::from_slice(&std::fs::read(fixture.path("received")).unwrap()).unwrap();
    assert_eq!(mail["relayed"]["sender"]["sessionId"], host["sessionId"]);
    assert_eq!(mail["relayed"]["message"]["body"], body);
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

/// Vermintide Reference, 2026-12-22: the host still had the record from before the project move.
#[tokio::test]
async fn the_supervisor_inspects_a_managed_session_live_or_gets_an_error() {
    let fixture = RealDaemonFixture::new();
    fixture.seed_ended_session("pilot");
    fixture.set_server_settings(json!({"fileManagerPilot":true}));
    let settings_path = fixture.path("agent/settings.json");
    let mut settings: Value = serde_json::from_slice(&std::fs::read(&settings_path).unwrap()).unwrap();
    fixture.seed_ended_session("supervisor");
    settings["supervisor"] = json!({"sessionId":"supervisor"});
    std::fs::write(&settings_path, settings.to_string()).unwrap();
    let root = fixture.path("srv/file-manager");
    std::fs::create_dir_all(root.join(".pi")).unwrap();
    let header = json!({"type":"session","version":3,"id":"pilot","timestamp":"2026-12-14T10:00:00.000Z","cwd":ROOT});
    std::fs::write(root.join(".pi/pilot.jsonl"), format!("{header}\n")).unwrap();
    let mapping = fixture.path("projects");
    std::fs::write(&mapping, format!("file-manager 42001 {}\n", root.display())).unwrap();
    let mut command = fixture.server_command();
    command.env("PI_PROJECTS_MAPPING", &mapping);
    let (mut server, mut client) = launch(&fixture, &mut command).await;
    let resume = json!({"id":"s","type":"start_session","cwd":fixture.path("work"),"resumeSessionId":"supervisor"});
    let supervisor = daemon_data(daemon_request(&mut client, resume).await)["session"].clone();
    let start = json!({"id":"managed","type":"start_session","cwd":ROOT});
    let project = daemon_data(daemon_request(&mut client, start).await)["session"].clone();
    for id in ["pilot", "supervisor"] {
        let attach = json!({"id":"attach","type":"attach_session","sessionId":id,"mode":"control"});
        daemon_data(daemon_request(&mut client, attach).await);
    }
    let inspect = |id: &str| json!({"type":"call_tool","toolName":"inspect_session","params":{"sessionId":id}});

    let live = daemon_rpc(&mut client, &supervisor, inspect("pilot")).await.to_string();
    assert!(live.contains("cwd: /live/src") && live.contains("live goal"), "{live}");
    let own = daemon_rpc(&mut client, &supervisor, inspect("supervisor"))
        .await
        .to_string();
    assert!(own.contains("Session supervisor on host"), "{own}");

    let probe =
        json!({"type":"get_messages","probe":{"method":"inspect_session","payload":{"sessionId":"supervisor"}}});
    let refused = daemon_rpc(&mut client, &project, probe).await.to_string();
    assert!(refused.contains("Only the configured Supervisor"), "{refused}");
    let private = json!({"id":"private","type":"session_rpc","sessionId":"pilot",
        "runtimeInstanceId":project["runtimeInstanceId"],"command":{"type":"describe_session"}});
    let private = daemon_request(&mut client, private).await;
    assert_eq!(private["error"]["code"], "not_allowed", "{private}");

    let stop = json!({"id":"stop","type":"stop_session","sessionId":"pilot",
        "runtimeInstanceId":project["runtimeInstanceId"]});
    daemon_data(daemon_request(&mut client, stop).await);
    let stopped = daemon_rpc(&mut client, &supervisor, inspect("pilot")).await.to_string();
    assert!(
        stopped.contains("managed project session pilot: it is not running"),
        "{stopped}"
    );
    fixture.stop(&mut server).await;
}

/// Sends from the managed `pilot` main the way `send_agent_message` does: resolve, then send.
async fn send_from_project(client: &mut Client, project: &Value, recipient: &str, body: &str) {
    for (method, payload) in [
        ("mailbox_target", json!({"sessionId":recipient})),
        ("mailbox_send", json!({"recipientSessionId":recipient,"body":body})),
    ] {
        // Like a worker's own request, `call_tool` does not wait for a session that is starting.
        let probe = json!({"type":"call_tool","probe":{"method":method,"payload":payload}});
        let reply = daemon_rpc(client, project, probe).await["response"]["data"].clone();
        assert_eq!(reply["success"], true, "{method}: {reply}");
        assert_ne!(reply["data"], false, "{method} does not know the recipient");
    }
}

/// Session workers of the daemon that have left the `systemd-run` scope wrapper.
fn worker_pids(server: &tokio::process::Child) -> Vec<i32> {
    let tasks = std::fs::read_dir(format!("/proc/{}/task", server.id().unwrap())).unwrap();
    tasks
        .filter_map(|task| std::fs::read_to_string(task.unwrap().path().join("children")).ok())
        .flat_map(|pids| {
            pids.split_whitespace()
                .map(|pid| pid.parse().unwrap())
                .collect::<Vec<i32>>()
        })
        .filter(|pid| {
            std::fs::read_to_string(format!("/proc/{pid}/cmdline"))
                .is_ok_and(|line| line.contains("--session") && !line.contains("systemd-run"))
        })
        .collect()
}

/// Stops the next worker before it reports ready.
async fn pause_new_worker(server: &tokio::process::Child, running: &[i32]) -> ResumeOnDrop {
    let pid = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Some(pid) = worker_pids(server).into_iter().find(|pid| !running.contains(pid)) {
                return rustix::process::Pid::from_raw(pid).unwrap();
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .expect("the host worker starts");
    rustix::process::kill_process(pid, rustix::process::Signal::STOP).unwrap();
    ResumeOnDrop(pid)
}

async fn assert_saved_once(path: &Path, body: &str) {
    let saved = || std::fs::read_to_string(path).unwrap().matches(body).count();
    tokio::time::timeout(Duration::from_secs(20), async {
        while saved() == 0 {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the host main receives the message");
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(saved(), 1, "delivered once");
}

#[tokio::test]
async fn managed_main_reaches_an_unloaded_or_starting_host_main_once() {
    const SCHEDULED_PROMPT: &str = "scheduled follow-up of the host main";
    for starting in [false, true] {
        let fixture = RealDaemonFixture::new();
        let id = "sleeping-host";
        let path = fixture.seed_ended_session(id);
        let (mut server, mut client) = start(&fixture).await;
        let resume = json!({"id":"resume","type":"start_session","cwd":fixture.path("work"),"resumeSessionId":id});
        let host = daemon_data(daemon_request(&mut client, resume.clone()).await)["session"].clone();
        let launch = json!({"id":"managed","type":"start_session","cwd":ROOT});
        let project = daemon_data(daemon_request(&mut client, launch).await)["session"].clone();
        let attach = json!({"id":"attach","type":"attach_session","sessionId":"pilot","mode":"control"});
        daemon_data(daemon_request(&mut client, attach).await);
        let unload = json!({"id":"unload","type":"unload_session","sessionId":id,
            "runtimeInstanceId":host["runtimeInstanceId"]});
        daemon_data(daemon_request(&mut client, unload).await);
        let own = json!({"type":"call_tool","probe":{"method":"mailbox_target","payload":{"sessionId":"pilot"}}});
        let own = daemon_rpc(&mut client, &project, own).await["response"]["data"].clone();
        assert_eq!(
            own["data"], false,
            "sub-agents write to their own main in its store: {own}"
        );
        let body = "project text for the sleeping host main";
        if starting {
            use pi_coding_agent::core::session_control_db::{ScheduledResume, schedule_resume};
            let running = worker_pids(&server);
            let wake = ScheduledResume {
                session_id: id.into(),
                session_path: path.to_str().unwrap().into(),
                due_ms: pi_ai::request::now_millis(),
                prompt: SCHEDULED_PROMPT.into(),
                reminder: false,
            };
            schedule_resume(&fixture.db(), &wake).unwrap();
            let worker = pause_new_worker(&server, &running).await;
            send_from_project(&mut client, &project, id, body).await;
            drop(worker);
            assert_saved_once(&path, SCHEDULED_PROMPT).await;
        } else {
            send_from_project(&mut client, &project, id, body).await;
        }
        assert_saved_once(&path, body).await;
        fixture.stop(&mut server).await;
    }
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
        assert_eq!(session["eligibleToReceive"], true);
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
                "/home/osso/demo/.pi/pilot.jsonl",
                "--server-restart",
                "server"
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

/// Kills the `pilot` worker while its launcher fails, and waits until the crash restart failed.
async fn crash_with_failing_restart(fixture: &RealDaemonFixture, server: &tokio::process::Child) {
    let worker = rustix::process::Pid::from_raw(worker_child_pid(server)).unwrap();
    std::fs::write(fixture.path("fail-launch"), "").unwrap();
    rustix::process::kill_process(worker, rustix::process::Signal::KILL).unwrap();
    wait_for_daemon_log(fixture, "restarting crashed session pilot failed:", 1).await;
}

/// wow-ui-sim, 2026-12-23: the restart met a full project disk, and the session stayed ended with an active goal.
#[tokio::test]
async fn a_failed_crash_restart_is_tried_again_until_it_works() {
    let fixture = RealDaemonFixture::new();
    let (mut server, mut client) = start(&fixture).await;
    daemon_data(daemon_request(&mut client, json!({"id":"fresh","type":"start_session","cwd":ROOT})).await);
    crash_with_failing_restart(&fixture, &server).await;
    std::fs::remove_file(fixture.path("fail-launch")).unwrap();
    wait_for_daemon_log(&fixture, "pi server: restarted crashed session pilot", 1).await;
    assert_eq!(listed(&mut client).await[0]["status"], "running");
    fixture.stop(&mut server).await;
}

/// release-manager, 2026-12-28: its disk was full, and senders only read that it was not running.
#[tokio::test]
async fn a_failed_restart_is_named_to_senders_and_in_the_session_list() {
    let fixture = RealDaemonFixture::new();
    let (mut server, mut client) = start(&fixture).await;
    daemon_data(daemon_request(&mut client, json!({"id":"fresh","type":"start_session","cwd":ROOT})).await);
    crash_with_failing_restart(&fixture, &server).await;
    let host = start_daemon_session(&fixture, &mut client).await;
    let attach = json!({"id":"attach","type":"attach_session","sessionId":host["sessionId"],"mode":"control"});
    daemon_data(daemon_request(&mut client, attach).await);

    let send = json!({"type":"call_tool","toolName":"send_agent_message",
        "params":{"toAgentId":"main","toSessionId":"pilot","body":"hello"}});
    let reply = daemon_rpc(&mut client, &host, send).await["response"]["data"]["result"].clone();
    assert_eq!(reply["isError"], true, "{reply}");
    let text = reply["content"][0]["text"].as_str().unwrap();
    let reason = "Recipient main is not running: its last start failed, and pi server tries again. ";
    assert!(text.contains(reason) && text.contains("cwd missing"), "{text}");
    let row = pilot_directory_row(&mut client, &host).await;
    assert_eq!(row["status"], "ended", "{row}");
    assert!(row["startError"].as_str().unwrap().contains("cwd missing"), "{row}");

    std::fs::remove_file(fixture.path("fail-launch")).unwrap();
    wait_for_daemon_log(&fixture, "pi server: restarted crashed session pilot", 1).await;
    let row = pilot_directory_row(&mut client, &host).await;
    assert_eq!(row["status"], "running", "{row}");
    assert_eq!(row.get("startError"), None, "{row}");
    fixture.stop(&mut server).await;
}

/// The `pilot` entry that `list_sessions` gives the agent of `host`.
async fn pilot_directory_row(client: &mut Client, host: &Value) -> Value {
    let list = json!({"type":"call_tool","toolName":"list_sessions","params":{"include_ended":true}});
    let reply = daemon_rpc(client, host, list).await["response"]["data"]["result"].clone();
    let rows = reply["details"]["sessions"].as_array().unwrap();
    rows.iter().find(|row| row["sessionId"] == "pilot").unwrap().clone()
}

/// A full project disk directly after a pi-server restart must not record the session as stopped.
#[tokio::test]
async fn a_failed_reopen_after_a_daemon_restart_is_tried_again() {
    let fixture = RealDaemonFixture::new();
    let (mut server, mut client) = start(&fixture).await;
    daemon_data(daemon_request(&mut client, json!({"id":"fresh","type":"start_session","cwd":ROOT})).await);
    drop(client);
    fixture.stop(&mut server).await;
    std::fs::write(fixture.path("fail-launch"), "").unwrap();
    let (mut server, mut client) = start(&fixture).await;
    wait_for_daemon_log(&fixture, "cwd missing", 1).await;
    std::fs::remove_file(fixture.path("fail-launch")).unwrap();
    wait_for_daemon_log(&fixture, "pi server: restarted session pilot", 1).await;
    assert_eq!(listed(&mut client).await[0]["status"], "running");
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn an_archived_session_ends_the_attempts_after_a_failed_crash_restart() {
    let fixture = RealDaemonFixture::new();
    let (mut server, mut client) = start(&fixture).await;
    daemon_data(daemon_request(&mut client, json!({"id":"fresh","type":"start_session","cwd":ROOT})).await);
    crash_with_failing_restart(&fixture, &server).await;
    std::fs::remove_file(fixture.path("fail-launch")).unwrap();
    let archive = json!({"id":"archive","type":"archive_session","sessionId":"pilot"});
    daemon_data(daemon_request(&mut client, archive).await);
    // The next attempt is due 5 s after the failure.
    tokio::time::sleep(Duration::from_secs(7)).await;
    let log = wait_for_daemon_log(&fixture, "restarting crashed session pilot failed:", 1).await;
    assert!(!log.contains("restarted crashed session pilot"), "{log}");
    fixture.stop(&mut server).await;
}

/// wow-ui-sim, 2026-12-23: the archived host copy from before the project move decided the answer.
#[tokio::test]
async fn host_mail_to_a_moved_project_main_that_is_down_does_not_call_it_archived() {
    let fixture = RealDaemonFixture::new();
    let before_move = fixture.seed_ended_session("pilot");
    pi_coding_agent::core::session_control_db::archive_session(fixture.db(), before_move.to_str().unwrap()).unwrap();
    let (mut server, mut client) = start(&fixture).await;
    let host = start_daemon_session(&fixture, &mut client).await;
    daemon_data(daemon_request(&mut client, json!({"id":"fresh","type":"start_session","cwd":ROOT})).await);
    let attach = json!({"id":"attach","type":"attach_session","sessionId":host["sessionId"],"mode":"control"});
    daemon_data(daemon_request(&mut client, attach).await);
    let project = listed(&mut client)
        .await
        .into_iter()
        .find(|s| s["sessionId"] == "pilot")
        .unwrap();
    stop(&mut client, &project).await;
    let send = json!({"type":"call_tool","toolName":"send_agent_message",
        "params":{"toAgentId":"main","toSessionId":"pilot","body":"hello"}});
    let reply = daemon_rpc(&mut client, &host, send).await["response"]["data"]["result"].clone();
    assert_eq!(reply["isError"], true, "{reply}");
    assert_eq!(
        reply["content"][0]["text"],
        "Project mailbox: Recipient main is not running"
    );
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
                && session["status"] == "running"
                && session["runtimeInstanceId"].is_string()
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
    let expected = |reason: &str| {
        json!([
            "-n",
            LAUNCHER,
            "file-manager",
            ".",
            "--",
            "--mode",
            "rpc",
            "--session",
            format!("{ROOT}/.pi/pilot.jsonl"),
            "--server-restart",
            reason
        ])
    };
    assert_eq!(calls.lines().count(), 3);
    for (call, reason) in calls.lines().skip(1).zip(["crash", "server"]) {
        assert_eq!(serde_json::from_str::<Value>(call).unwrap(), expected(reason));
    }
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn managed_listing_tracks_worker_name_changes_and_private_resume_state() {
    let fixture = RealDaemonFixture::new();
    let (mut server, mut client) = start(&fixture).await;
    let start = json!({"id":"start","type":"start_session","cwd":ROOT});
    let session = daemon_data(daemon_request(&mut client, start.clone()).await)["session"].clone();
    let attach = json!({"id":"attach","type":"attach_session","sessionId":"pilot","mode":"control"});
    daemon_data(daemon_request(&mut client, attach).await);
    let mut subscriber = tokio::io::BufReader::new(
        UnixStream::connect(fixture.path("runtime/pi/server.sock"))
            .await
            .unwrap(),
    );
    assert_eq!(listed(&mut subscriber).await[0]["name"], Value::Null);
    for (command, expected) in [
        (
            json!({"type":"set_session_name","name":"Nimbra Review"}),
            json!("Nimbra Review"),
        ),
        (json!({"type":"clear_session_name"}), Value::Null),
        (
            json!({"type":"set_session_name","name":"Nimbra Desktop"}),
            json!("Nimbra Desktop"),
        ),
    ] {
        let rpc = json!({"id":"name","type":"session_rpc","sessionId":"pilot",
            "runtimeInstanceId":session["runtimeInstanceId"],"command":command});
        daemon_data(daemon_request(&mut client, rpc).await);
        assert_eq!(listed(&mut client).await[0]["name"], expected);
        wait_for_project_update(&mut subscriber, "name", expected).await;
    }
    stop(&mut client, &session).await;
    assert_eq!(listed(&mut client).await[0]["name"], "Nimbra Desktop");
    // A private rename can be newer than the host's last saved summary.
    std::fs::write(fixture.path("private-name"), "Updated privately").unwrap();
    let mut resume = start;
    resume["resumeSessionId"] = json!("pilot");
    let resumed = daemon_data(daemon_request(&mut client, resume).await)["session"].clone();
    assert_eq!(resumed["name"], "Updated privately");
    stop(&mut client, &resumed).await;
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn simultaneous_project_stops_cannot_report_success_before_listener_retirement() {
    let fixture = RealDaemonFixture::new();
    let (mut server, mut first) = start(&fixture).await;
    let second = Client::new(
        UnixStream::connect(fixture.path("runtime/pi/server.sock"))
            .await
            .unwrap(),
    );
    daemon_data(
        daemon_request(
            &mut first,
            json!({"type":"start_session","id":"project","projectId":"demo"}),
        )
        .await,
    );
    let frame = json!({"type":"stop_project_workers","id":"stop","projectId":"demo"});
    let fixture_ref = &fixture;
    let stop = |mut client: Client, request| async move {
        let reply = daemon_request(&mut client, request).await;
        if reply["success"] == true {
            assert!(fixture_ref.path("listener.retired").exists());
        }
        reply
    };
    let (a, b) = tokio::join!(stop(first, frame.clone()), stop(second, frame));
    assert!(a["data"]["workers"] == 1 || b["data"]["workers"] == 1);
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn project_maintenance_preserves_the_owned_transcript() {
    let fixture = RealDaemonFixture::new();
    let (mut server, mut client) = start(&fixture).await;
    let request = json!({"id":"fresh","type":"start_session","cwd":ROOT});
    let first = daemon_data(daemon_request(&mut client, request).await)["session"].clone();
    for (kind, project, expected) in [
        ("stop_project_workers", "other", 0),
        ("stop_project_workers", "file-manager", 1),
        ("stop_project_workers", "file-manager", 0),
        ("resume_project_workers", "other", 0),
        ("resume_project_workers", "file-manager", 1),
        ("resume_project_workers", "file-manager", 0),
    ] {
        let frame = json!({"id":"maintenance","type":kind,"projectId":project});
        let reply = daemon_request(&mut client, frame).await;
        assert_eq!(daemon_data(reply)["workers"], expected, "{kind} {project}");
    }
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            if let Some(session) = listed(&mut client).await.first()
                && session["status"] == "running"
                && session["runtimeInstanceId"].is_string()
            {
                assert_ne!(session["runtimeInstanceId"], first["runtimeInstanceId"]);
                assert_eq!(session["sessionPath"], first["sessionPath"]);
                assert_eq!(session["sessionId"], first["sessionId"]);
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("project worker restored");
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
    let calls = std::fs::read_to_string(fixture.path("calls")).unwrap();
    assert!(!calls.contains("--server-restart"), "{calls}");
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
            "createdAt": null,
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

fn queue_unrelated_mail(fixture: &RealDaemonFixture, id: &str) {
    use pi_coding_agent::core::session_control_db::enqueue_stored_runtime_mailbox_message;
    for (key, agent) in [("child-mail", Some("child")), ("host-reply", None)] {
        let input = serde_json::from_value(json!({
            "kind":"reply","recipient":{"sessionId":id,"agentId":agent},
            "sender":{"sessionId":"sender","agentId":null},
            "storeRef":{"sessionPath":"/sender.jsonl","messageId":key},
            "message":{"id":key,"kind":"reply","status":"pending","fromAgentId":"main",
                "toAgentId":agent.unwrap_or("main"),"body":"Job finished",
                "createdAt":pi_coding_agent::utils::iso_time::now_iso_string()}
        }))
        .unwrap();
        enqueue_stored_runtime_mailbox_message(fixture.db(), &input).unwrap();
    }
}

async fn restore_busy_project(fixture: &RealDaemonFixture) -> (tokio::process::Child, Client) {
    restore_busy_project_with_idle_timeout(fixture, "300").await
}

async fn restore_busy_project_with_idle_timeout(
    fixture: &RealDaemonFixture,
    idle_unload_ms: &str,
) -> (tokio::process::Child, Client) {
    fixture.set_server_settings(json!({"fileManagerPilot":true}));
    let root = fixture.path("srv/file-manager");
    let mapping = fixture.path("projects");
    std::fs::write(&mapping, format!("file-manager 42001 {}\n", root.display())).unwrap();
    let file = root.join(".pi/pilot.jsonl");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(
        &file,
        format!(
            "{}\n",
            json!({"type":"session","version":3,"id":"pilot","timestamp":"2026-12-14T10:00:00.000Z","cwd":ROOT})
        ),
    )
    .unwrap();
    let mut command = fixture.server_command();
    command
        .env("PI_SERVER_IDLE_UNLOAD_MS", idle_unload_ms)
        .env("PI_PROJECTS_MAPPING", &mapping);
    let id = "pilot";
    let saved =
        json!([{"cwd":format!("{ROOT}/busy-restore"),"projectFile":format!("{ROOT}/.pi/pilot.jsonl"),"sessionId":id}]);
    std::fs::write(fixture.path("agent/server-sessions.json"), saved.to_string()).unwrap();
    let pair = launch(fixture, &mut command).await;
    wait_for_daemon_log(fixture, "idle unload blocked for session pilot: turn_busy", 1).await;
    pair
}

#[tokio::test]
async fn idle_project_completed_goal_releases_restore_blocker() {
    assert_restored_goal_releases_worker("complete").await;
}

#[tokio::test]
async fn idle_project_paused_goal_releases_restore_blocker() {
    assert_restored_goal_releases_worker("paused").await;
}

async fn assert_restored_goal_releases_worker(state: &str) {
    let fixture = RealDaemonFixture::new();
    std::fs::write(fixture.path("goal-active"), state).unwrap();
    let (mut server, mut client) = restore_busy_project(&fixture).await;
    std::fs::write(fixture.path("settle"), "").unwrap();
    wait_for_daemon_log(&fixture, "unloaded idle session pilot", 1).await;
    assert_eq!(listed(&mut client).await[0]["unloaded"], true);
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn idle_project_new_goal_blocks_unload() {
    let fixture = RealDaemonFixture::new();
    let (mut server, mut client) = restore_busy_project(&fixture).await;
    std::fs::write(fixture.path("goal-active"), "running").unwrap();
    std::fs::write(fixture.path("settle"), "").unwrap();
    wait_for_daemon_log(&fixture, "idle unload blocked for session pilot: active_goal", 1).await;
    assert_eq!(listed(&mut client).await[0]["owner"], "server");
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn idle_project_private_transcript_respects_worker_loop() {
    let fixture = RealDaemonFixture::new();
    let (mut server, mut client) = restore_busy_project(&fixture).await;
    let private = fixture.path("srv/file-manager/.pi");
    std::fs::set_permissions(&private, std::fs::Permissions::from_mode(0o000)).unwrap();
    std::fs::write(fixture.path("loop-active"), "").unwrap();
    std::fs::write(fixture.path("settle"), "").unwrap();
    wait_for_daemon_log(&fixture, "idle unload deferred for session pilot: active_loop", 1).await;
    assert_eq!(listed(&mut client).await[0]["owner"], "server");
    std::fs::remove_file(fixture.path("loop-active")).unwrap();
    wait_for_daemon_log(&fixture, "unloaded idle session pilot", 1).await;
    std::fs::set_permissions(&private, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(listed(&mut client).await[0]["unloaded"], true);
    fixture.stop(&mut server).await;
}

async fn unload_restored_project(fixture: &RealDaemonFixture) -> (tokio::process::Child, Client) {
    let (server, mut client) = restore_busy_project(fixture).await;
    let id = "pilot";
    std::fs::write(fixture.path("settle"), "").unwrap();
    wait_for_daemon_log(fixture, "idle unload timer started for session pilot", 1).await;
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Some(row) = listed(&mut client).await.into_iter().find(|row| row["sessionId"] == id)
                && row["status"] == "ended"
                && row["unloaded"] == true
            {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("idle project session unloaded");
    (server, client)
}

async fn wait_for_project_update(client: &mut Client, field: &str, expected: Value) {
    tokio::time::timeout(
        Duration::from_secs(10),
        daemon_event(client, |event| {
            assert_ne!(event["type"], "session_removed", "{event}");
            event["type"] == "session_updated" && event["session"][field] == expected
        }),
    )
    .await
    .expect("project update while subscribed");
}

async fn send_with_delayed_readiness(fixture: &RealDaemonFixture, request: &Value) -> Client {
    std::fs::write(fixture.path("pause-readiness"), "").unwrap();
    let mut sender = tokio::io::BufReader::new(
        UnixStream::connect(fixture.path("runtime/pi/server.sock"))
            .await
            .unwrap(),
    );
    sender
        .get_mut()
        .write_all(format!("{request}\n").as_bytes())
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        while !fixture.path("waiting").exists() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("worker is waiting to report state");
    sender
}

async fn assert_project_stays_listed(fixture: &RealDaemonFixture, client: &mut Client, request: Value) {
    let before = listed(client).await;
    assert_eq!(before.len(), 1);
    let mut sender = send_with_delayed_readiness(fixture, &request).await;
    let list = json!({"id":"during","type":"list_sessions"});
    let (response, updates) = daemon_request_with_session_updates(client, list).await;
    let mut loading = before[0].clone();
    loading["loading"] = json!(true);
    assert_eq!(daemon_data(response)["sessions"], json!([loading]), "{updates:?}");
    assert!(updates.iter().all(|event| event["type"] != "session_removed"));
    if !updates.iter().any(|event| event["session"]["loading"] == true) {
        wait_for_project_update(client, "loading", json!(true)).await;
    }
    std::fs::remove_file(fixture.path("pause-readiness")).unwrap();
    daemon_data(daemon_response(&mut sender, &request["id"]).await);
    wait_for_project_update(client, "status", json!("running")).await;
    let after = listed(client).await;
    assert_eq!(after.len(), 1);
    assert_eq!(after[0]["sessionId"], "pilot");
    assert_eq!(after[0]["status"], "running");
    assert!(after[0].get("loading").is_none());
    assert!(after[0].get("unloaded").is_none());
}

#[tokio::test]
async fn project_stays_listed_during_resume() {
    let fixture = RealDaemonFixture::new();
    let (mut server, mut client) = start(&fixture).await;
    let start = json!({"id":"start","type":"start_session","cwd":ROOT,"name":"File Manager"});
    let first = daemon_data(daemon_request(&mut client, start).await);
    stop(&mut client, &first["session"]).await;
    let resume = json!({"id":"resume","type":"start_session","cwd":ROOT,"resumeSessionId":"pilot"});
    assert_project_stays_listed(&fixture, &mut client, resume).await;
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn unloaded_rename_managed_updates_private_name_and_saved_listing() {
    let fixture = RealDaemonFixture::new();
    std::fs::write(fixture.path("private-name"), "Original").unwrap();
    let (mut server, mut client) = unload_restored_project(&fixture).await;
    let mut subscriber = tokio::io::BufReader::new(
        UnixStream::connect(fixture.path("runtime/pi/server.sock"))
            .await
            .unwrap(),
    );
    assert_eq!(listed(&mut subscriber).await[0]["name"], "Original");
    let rename = |name: &str| json!({"id":"rename","type":"rename_session","sessionId":"pilot","name":name});
    for (input, expected) in [(" ", Value::Null), ("  New name  ", json!("New name"))] {
        let result = daemon_data(daemon_request(&mut client, rename(input)).await);
        assert_eq!(result, json!({"sessionId":"pilot","name":expected}));
        wait_for_project_update(&mut subscriber, "name", expected).await;
        assert_eq!(listed(&mut client).await[0]["unloaded"], true);
        assert_eq!(
            std::fs::read_to_string(fixture.path("private-name")).unwrap(),
            input.trim()
        );
    }
    std::fs::write(fixture.path("fail-launch"), "").unwrap();
    let failure = daemon_request(&mut client, rename("Rejected")).await;
    assert_eq!(failure["error"]["code"], "rename_failed", "{failure}");
    assert!(failure["error"]["message"].as_str().unwrap().contains("cwd missing"));
    std::fs::remove_file(fixture.path("fail-launch")).unwrap();
    fixture.stop(&mut server).await;
    let mut command = fixture.server_command();
    command.env("PI_PROJECTS_MAPPING", fixture.path("projects"));
    let (mut server, mut client) = launch(&fixture, &mut command).await;
    let row = &listed(&mut client).await[0];
    assert_eq!(row["unloaded"], true);
    assert_eq!(row["name"], "New name");
    let resume = json!({"id":"resume","type":"start_session","cwd":row["cwd"],"resumeSessionId":"pilot"});
    assert_eq!(
        daemon_data(daemon_request(&mut client, resume).await)["session"]["name"],
        "New name"
    );
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn idle_project_marker_survives_daemon_restart() {
    let fixture = RealDaemonFixture::new();
    let (mut server, client) = unload_restored_project(&fixture).await;
    drop(client);
    fixture.stop(&mut server).await;
    let mut command = fixture.server_command();
    command.env("PI_PROJECTS_MAPPING", fixture.path("projects"));
    let (mut server, mut client) = launch(&fixture, &mut command).await;
    let rows = listed(&mut client).await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["sessionId"], "pilot");
    assert_eq!(rows[0]["status"], "ended");
    assert_eq!(rows[0]["unloaded"], true);
    drop(client);
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn project_stays_listed_during_message_wake() {
    let fixture = RealDaemonFixture::new();
    let (mut server, mut client) = unload_restored_project(&fixture).await;
    let wake = json!({"id":"wake","type":"send_session_message","sessionId":"pilot","message":"wake project"});
    assert_project_stays_listed(&fixture, &mut client, wake).await;
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn idle_project_session_unloads_without_host_metadata_and_wakes() {
    let fixture = RealDaemonFixture::new();
    std::fs::write(fixture.path("private-name"), "Idle project").unwrap();
    queue_unrelated_mail(&fixture, "pilot");
    let id = "pilot";
    let (mut server, mut client) = unload_restored_project(&fixture).await;
    tokio::time::sleep(Duration::from_millis(1100)).await;
    let rows = listed(&mut client).await;
    assert_eq!(rows[0]["unloaded"], true);
    assert_eq!(rows[0]["name"], "Idle project");
    assert!(!fixture.path("received").exists());
    let wake = daemon_request(
        &mut client,
        json!({"id":"wake","type":"send_session_message","sessionId":id,"message":"wake project"}),
    )
    .await;
    assert_eq!(daemon_data(wake)["sessionId"], id);
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if listed(&mut client)
                .await
                .into_iter()
                .any(|row| row["sessionId"] == id && row["owner"] == "server")
            {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("woken project session running");
    drop(client);
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn client_file_for_an_unloaded_project_session_is_written_in_the_project_sandbox() {
    let fixture = RealDaemonFixture::new();
    let (mut server, mut client) = unload_restored_project(&fixture).await;
    std::fs::write(fixture.path("installed-pi"), env!("CARGO_BIN_EXE_pi")).unwrap();
    // Larger than a pipe buffer.
    let bytes = vec![7; 300_000];
    let reply = daemon_request(
        &mut client,
        write_session_file::write_request("pilot", "../mail 1.eml", &bytes),
    )
    .await;
    let path = daemon_data(reply)["path"].as_str().unwrap().to_owned();
    let directory = fixture.path("srv/file-manager/.pi/attachments/pilot");
    assert!(
        path.starts_with(directory.to_str().unwrap()) && path.ends_with("-mail 1.eml"),
        "{path}"
    );
    assert_eq!(std::fs::read(&path).unwrap(), bytes);

    let launch = std::fs::read_to_string(fixture.path("calls")).unwrap();
    let launch: Value = serde_json::from_str(launch.lines().last().unwrap()).unwrap();
    assert_eq!(
        launch,
        json!([
            "-n",
            LAUNCHER,
            "file-manager",
            ".",
            "--",
            "--project-write-file",
            "/home/osso/file-manager/.pi/pilot.jsonl",
            "mail 1.eml"
        ])
    );
    let rows = listed(&mut client).await;
    assert_eq!(rows[0]["unloaded"], true, "{rows:?}");
    drop(client);
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn unloaded_project_session_file_is_read_in_the_project_sandbox() {
    use read_session_file::{PNG, PNG_BASE64, read_request};
    let fixture = RealDaemonFixture::new();
    let (mut server, mut client) = unload_restored_project(&fixture).await;
    std::fs::write(fixture.path("installed-pi"), env!("CARGO_BIN_EXE_pi")).unwrap();
    let view = fixture.path("srv/file-manager");
    std::fs::create_dir_all(view.join("busy-restore")).unwrap();
    std::fs::write(view.join("busy-restore/shot.png"), PNG).unwrap();
    std::fs::write(view.join("home.png"), PNG).unwrap();

    for path in [
        "shot.png",
        "~/home.png",
        "/home/osso/file-manager/busy-restore/shot.png",
    ] {
        let reply = daemon_request(&mut client, read_request("pilot", path)).await;
        assert_eq!(
            daemon_data(reply),
            json!({"mimeType":"image/png","data":PNG_BASE64}),
            "{path}"
        );
    }
    let missing = daemon_request(&mut client, read_request("pilot", "missing.png")).await;
    let expected = format!(
        "Could not read {}: No such file or directory (os error 2)",
        view.join("busy-restore/missing.png").display()
    );
    assert_eq!(missing["error"], json!({"code":"read_failed","message":expected}));
    let launch = std::fs::read_to_string(fixture.path("calls")).unwrap();
    let launch: Value = serde_json::from_str(launch.lines().last().unwrap()).unwrap();
    assert_eq!(
        launch,
        json!([
            "-n",
            LAUNCHER,
            "file-manager",
            ".",
            "--",
            "--project-read-file",
            "/home/osso/file-manager/busy-restore",
            "missing.png"
        ])
    );
    let rows = listed(&mut client).await;
    assert_eq!(rows[0]["unloaded"], true, "{rows:?}");
    drop(client);
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn host_main_mailbox_socket_wakes_idle_unloaded_project_main() {
    let fixture = RealDaemonFixture::new();
    let id = "pilot";
    let (mut server, mut client) = unload_restored_project(&fixture).await;
    let host = start_daemon_session(&fixture, &mut client).await;
    daemon_data(
        daemon_request(
            &mut client,
            json!({"id":"attach","type":"attach_session","sessionId":host["sessionId"],"mode":"control"}),
        )
        .await,
    );
    let send = json!({
        "id":"send","type":"session_rpc","sessionId":host["sessionId"],
        "runtimeInstanceId":host["runtimeInstanceId"],
        "command":{"type":"call_tool","toolName":"send_agent_message",
            "params":{"toAgentId":"main","toSessionId":id,"body":"hello idle project"}}
    });
    let result = daemon_data(daemon_request(&mut client, send).await);
    let tool = &result["response"]["data"]["result"];
    assert_eq!(result["response"]["success"], true, "{result}");
    assert_ne!(tool["isError"], true, "{result}");
    assert_eq!(tool["content"][0]["text"], "Sent.", "{result}");
    assert_host_mail(&fixture, &host, "hello idle project").await;
    drop(client);
    fixture.stop(&mut server).await;
}

fn assert_saved_archive_state(fixture: &RealDaemonFixture, id: &str, archived: bool) {
    let records: Value =
        serde_json::from_slice(&std::fs::read(fixture.path("agent/server-sessions.json")).unwrap()).unwrap();
    let saved = records
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["sessionId"] == id)
        .unwrap();
    assert_eq!(saved["stopped"], true);
    assert_eq!(saved.get("archived"), archived.then_some(&Value::Bool(true)));
}

async fn assert_archive_rejects_wake(fixture: &RealDaemonFixture, client: &mut Client, id: &str) {
    let calls = || std::fs::read_to_string(fixture.path("calls")).unwrap();
    let before = calls();
    let request = json!({"id":"wake","type":"send_session_message","sessionId":id,"message":"must not wake"});
    let wake = tokio::time::timeout(Duration::from_secs(10), daemon_request(client, request))
        .await
        .expect("archived wake request finishes");
    assert_eq!(wake["error"]["code"], "not_managed", "{wake}");
    assert_eq!(calls(), before);
}

#[tokio::test]
async fn managed_archive_unloaded_round_trip_hides_restart_and_wake() {
    use pi_coding_agent::core::session_control_db::{
        ReleasePermission, list_idle_unloaded_session_paths, read_authsudo_generation,
    };
    use pi_js_compat::js_json::JsString;

    let fixture = RealDaemonFixture::new();
    let (mut server, mut client) = unload_restored_project(&fixture).await;
    let before = listed(&mut client).await;
    assert_eq!(before.len(), 1);
    assert_eq!(before[0]["unloaded"], true);
    let id = before[0]["sessionId"].as_str().unwrap().to_owned();
    let path = before[0]["sessionPath"].as_str().unwrap().to_owned();
    let db = fixture.db();
    let id_js = JsString::from(id.as_str());
    let path_js = JsString::from(path.as_str());
    for permission in ReleasePermission::ALL {
        permission.write(&db, &path_js, &id_js, "file-manager", true).unwrap();
    }

    let reply = daemon_request(
        &mut client,
        json!({"id":"archive","type":"archive_session","sessionId":id,
            "projectId":"other","sessionPath":"/tmp/client-controlled.jsonl"}),
    )
    .await;
    assert_eq!(reply["success"], true, "{reply}");
    assert!(!listed(&mut client).await.iter().any(|row| row["sessionId"] == id));
    let archived = archived_listed(&mut client).await;
    let row = archived
        .iter()
        .find(|row| row["sessionId"] == id)
        .expect("archived managed row");
    assert_eq!(row["projectId"], "file-manager");
    assert_eq!(row["status"], "ended");
    assert_eq!(row["sessionPath"], path);
    assert!(!list_idle_unloaded_session_paths(db.clone()).unwrap().contains(&path_js));
    for permission in ReleasePermission::ALL {
        assert!(!permission.read(&db, &path_js, &id_js, "file-manager").unwrap());
    }
    assert_saved_archive_state(&fixture, &id, true);
    let root = format!(
        "{}/{id}",
        pi_coding_agent_base::server_wire::server_host_id().to_utf8_lossy()
    );
    let generation = read_authsudo_generation(&db, &root).unwrap();
    assert_eq!(generation, 1, "archiving ends the authsudo approvals of the session");

    drop(client);
    fixture.stop(&mut server).await;
    let mut command = fixture.server_command();
    command.env("PI_PROJECTS_MAPPING", fixture.path("projects"));
    let (mut server, mut client) = launch(&fixture, &mut command).await;
    assert!(!listed(&mut client).await.iter().any(|row| row["sessionId"] == id));
    assert!(
        archived_listed(&mut client)
            .await
            .iter()
            .any(|row| row["sessionId"] == id)
    );
    assert_archive_rejects_wake(&fixture, &mut client, &id).await;

    let reply = daemon_request(
        &mut client,
        json!({"id":"restore","type":"unarchive_session","sessionId":id,
            "sessionPath":"/tmp/client-controlled.jsonl"}),
    )
    .await;
    let data = daemon_data(reply);
    assert_eq!(data["session"]["status"], "ended");
    assert_eq!(data["session"]["projectId"], "file-manager");
    let active = listed(&mut client).await;
    let row = active
        .iter()
        .find(|row| row["sessionId"] == id)
        .expect("restored managed row");
    assert_eq!(row["status"], "ended");
    assert!(row.get("unloaded").is_none());
    assert!(
        archived_listed(&mut client)
            .await
            .iter()
            .all(|row| row["sessionId"] != id)
    );
    assert_saved_archive_state(&fixture, &id, false);
    let expected = ["archive", "restore"].map(|operation| {
        json!([
            "-n",
            LAUNCHER,
            "file-manager",
            ".",
            "--",
            "--project-archive",
            operation,
            id,
            path
        ])
    });
    assert_eq!(project_archive_calls(&fixture), expected);
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn managed_delete_removes_the_host_file_and_the_saved_record() {
    let fixture = RealDaemonFixture::new();
    let id = "pilot";
    let saved = json!([
        {"sessionId":id,"cwd":ROOT,"projectFile":format!("{ROOT}/.pi/pilot.jsonl"),"stopped":true},
        {"sessionId":"kept","cwd":ROOT,"projectFile":format!("{ROOT}/.pi/kept.jsonl"),"stopped":true}
    ]);
    std::fs::write(fixture.path("agent/server-sessions.json"), saved.to_string()).unwrap();
    std::fs::create_dir_all(fixture.path("file-manager/.pi")).unwrap();
    let host_file = fixture.path("file-manager/.pi/pilot.jsonl");
    std::fs::write(&host_file, "{\"type\":\"session\",\"id\":\"pilot\"}\n").unwrap();
    let (mut server, mut client) = start(&fixture).await;
    let delete = json!({"id":"delete","type":"delete_session","sessionId":id});

    std::fs::write(fixture.path("fail-launch"), "").unwrap();
    let failed = daemon_request(&mut client, delete.clone()).await;
    assert_eq!(failed["error"]["code"], "delete_failed", "{failed}");
    assert!(
        failed["error"]["message"].as_str().unwrap().contains("cwd missing"),
        "{failed}"
    );
    assert!(host_file.exists());
    assert!(listed(&mut client).await.iter().any(|row| row["sessionId"] == id));

    std::fs::remove_file(fixture.path("fail-launch")).unwrap();
    let deleted = daemon_request(&mut client, delete).await;
    assert_eq!(deleted["success"], true, "{deleted}");
    assert!(!host_file.exists());
    let rows = listed(&mut client).await;
    let ids: Vec<_> = rows.iter().map(|row| row["sessionId"].as_str().unwrap()).collect();
    assert_eq!(ids, ["kept"]);
    let records: Value =
        serde_json::from_slice(&std::fs::read(fixture.path("agent/server-sessions.json")).unwrap()).unwrap();
    assert_eq!(records.as_array().unwrap().len(), 1, "{records}");
    assert_eq!(records[0]["sessionId"], "kept");
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn managed_archive_helper_failures_keep_records_recoverable() {
    let fixture = RealDaemonFixture::new();
    let (mut server, mut client) = start(&fixture).await;
    let session = daemon_data(
        daemon_request(&mut client, json!({"id":"start","type":"start_session","cwd":ROOT})).await,
    )["session"]
        .clone();
    let id = session["sessionId"].as_str().unwrap();
    let running = daemon_request(
        &mut client,
        json!({"id":"running","type":"archive_session","sessionId":id}),
    )
    .await;
    assert_eq!(running["error"]["code"], "running", "{running}");
    stop(&mut client, &session).await;

    std::fs::write(fixture.path("fail-launch"), "").unwrap();
    let failed = daemon_request(
        &mut client,
        json!({"id":"archive","type":"archive_session","sessionId":id}),
    )
    .await;
    assert_eq!(failed["error"]["code"], "archive_failed", "{failed}");
    assert!(
        failed["error"]["message"].as_str().unwrap().contains("cwd missing"),
        "{failed}"
    );
    assert!(listed(&mut client).await.iter().any(|row| row["sessionId"] == id));
    assert!(archived_listed(&mut client).await.is_empty());
    let records: Value =
        serde_json::from_slice(&std::fs::read(fixture.path("agent/server-sessions.json")).unwrap()).unwrap();
    assert!(records[0].get("archived").is_none());

    std::fs::remove_file(fixture.path("fail-launch")).unwrap();
    let archived = daemon_request(
        &mut client,
        json!({"id":"retry","type":"archive_session","sessionId":id}),
    )
    .await;
    assert_eq!(archived["success"], true, "{archived}");
    std::fs::write(fixture.path("fail-launch"), "").unwrap();
    let failed = daemon_request(
        &mut client,
        json!({"id":"restore","type":"unarchive_session","sessionId":id}),
    )
    .await;
    assert_eq!(failed["error"]["code"], "unarchive_failed", "{failed}");
    assert!(
        failed["error"]["message"].as_str().unwrap().contains("cwd missing"),
        "{failed}"
    );
    assert!(listed(&mut client).await.iter().all(|row| row["sessionId"] != id));
    assert!(
        archived_listed(&mut client)
            .await
            .iter()
            .any(|row| row["sessionId"] == id)
    );

    std::fs::remove_file(fixture.path("fail-launch")).unwrap();
    let restored = daemon_request(
        &mut client,
        json!({"id":"restore-retry","type":"unarchive_session","sessionId":id}),
    )
    .await;
    assert_eq!(restored["success"], true, "{restored}");
    assert!(
        listed(&mut client)
            .await
            .iter()
            .any(|row| row["sessionId"] == id && row["status"] == "ended")
    );
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn managed_archive_rejects_saved_paths_outside_the_project() {
    let fixture = RealDaemonFixture::new();
    let saved = json!([
        {"sessionId":"pilot","cwd":ROOT,"projectFile":"/home/osso/other/.pi/pilot.jsonl","stopped":true},
        {"sessionId":"outside","cwd":ROOT,"projectFile":"/tmp/outside.jsonl","stopped":true}
    ]);
    std::fs::write(fixture.path("agent/server-sessions.json"), saved.to_string()).unwrap();
    let (mut server, mut client) = start(&fixture).await;
    for id in ["pilot", "outside"] {
        let reply = daemon_request(
            &mut client,
            json!({"id":"archive","type":"archive_session","sessionId":id,
                "sessionPath":"/tmp/client-controlled.jsonl"}),
        )
        .await;
        assert_eq!(reply["error"]["code"], "not_found", "{reply}");
    }
    assert!(project_archive_calls(&fixture).is_empty());
    fixture.stop(&mut server).await;
}
