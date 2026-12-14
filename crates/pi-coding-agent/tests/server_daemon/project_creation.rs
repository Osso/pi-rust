use super::*;
use serde_json::{Value, json};

type Client = tokio::io::BufReader<UnixStream>;

#[tokio::test]
async fn project_move_preview_includes_shared_sessions_and_rejects_stale_selection() {
    let fixture = RealDaemonFixture::new();
    fixture.set_server_settings(json!({"fileManagerPilot":true}));
    let dir = fixture.path("home/Projects/demo");
    std::fs::create_dir_all(&dir).unwrap();
    let (mut server, mut client) = fixture.start().await;
    let request = json!({"id":"start","type":"start_session","cwd":dir});
    let first = daemon_data(daemon_request(&mut client, request.clone()).await)["session"].clone();
    let second = daemon_data(daemon_request(&mut client, request).await)["session"].clone();
    let mut preview = json!({"id":"preview","type":"preview_project_move","sessionId":first["sessionId"],"runtimeInstanceId":first["runtimeInstanceId"],"create":false,"projectId":"books"});
    let data = daemon_data(daemon_request(&mut client, preview.clone()).await);
    assert_eq!(data["source"], json!(dir));
    assert_eq!(data["destination"], "/home/osso/books/demo");
    let rows = data["sessions"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    for row in [first, second] {
        assert!(
            rows.iter().any(|s| s["sessionId"] == row["sessionId"]
                && s["running"] == true
                && s["newCwd"] == data["destination"])
        );
    }
    assert!(data["planId"].is_string());
    let mut confirm = preview.clone();
    confirm["type"] = json!("project_move");
    confirm["planId"] = json!("stale");
    assert_eq!(
        daemon_request(&mut client, confirm).await["error"]["code"],
        "stale_plan"
    );
    preview["runtimeInstanceId"] = json!("stale");
    assert_eq!(daemon_request(&mut client, preview).await["success"], false);
    assert!(dir.is_dir());
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn confirmed_move_transfers_checkout_and_reopens_history() {
    let fixture = RealDaemonFixture::new();
    fixture.set_server_settings(json!({"fileManagerPilot":true}));
    let dir = fixture.path("home/Projects/demo");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("untracked"), "keep").unwrap();
    let sudo = fixture.path("sudo");
    std::fs::write(&sudo,r#"#!/usr/bin/python3
import json,pathlib,sys
root=pathlib.Path(__file__).parent/'books'
a=sys.argv[3:]
if a[0]=='adopt':
    root.mkdir(exist_ok=True)
    pathlib.Path(a[2]).rename(root/a[3])
    print(json.dumps({'projects':[{'projectId':'books'}]}))
    sys.exit()
assert a[:5]==['books','demo','--','--mode','rpc']
file=pathlib.Path(a[6]); local=root/file.relative_to('/home/osso/books')
header=json.loads(local.read_text().splitlines()[0]); assert header['cwd']=='/home/osso/books/demo'
assert 'Fixture prompt' in local.read_text() and 'Done.' in local.read_text()
for line in sys.stdin:
    req=json.loads(line)
    print(json.dumps(dict(type='response',id=req['id'],command=req['type'],success=True,data=dict(sessionId=header['id'],sessionFile=str(file)))),flush=True)
"#).unwrap();
    std::fs::set_permissions(sudo, std::fs::Permissions::from_mode(0o700)).unwrap();
    let mut server = fixture
        .server_command()
        .env("PATH", format!("{}:/usr/bin", fixture.root.path().display()))
        .spawn()
        .unwrap();
    let mut client = tokio::io::BufReader::new(
        connect_to_starting_daemon(&mut server, &fixture.path("runtime/pi/server.sock")).await,
    );
    fixture.seed_session_in("persisted", &dir);
    let request = json!({"type":"start_session","id":"start","cwd":dir,"resumeSessionId":"persisted"});
    let session = daemon_data(daemon_request(&mut client, request).await)["session"].clone();
    let allow = json!({"id":"allow","type":"set_computer_use","sessionId":"persisted","enabled":true});
    daemon_data(daemon_request(&mut client, allow).await);
    let mut req = json!({"id":"preview","type":"preview_project_move","sessionId":session["sessionId"],"runtimeInstanceId":session["runtimeInstanceId"],"create":false,"projectId":"books"});
    let data = daemon_data(daemon_request(&mut client, req.clone()).await);
    req["type"] = json!("project_move");
    req["planId"] = data["planId"].clone();
    let result = daemon_data(daemon_request(&mut client, req).await);
    let moved = &result["sessions"][0];
    assert_eq!(moved["sessionId"], session["sessionId"]);
    assert_eq!(moved["projectId"], "books");
    assert_eq!(moved["computerUse"], true);
    let list = json!({"id":"flags","type":"list_computer_use"});
    let flags = daemon_data(daemon_request(&mut client, list).await);
    assert_eq!(flags["sessions"].as_array().unwrap().len(), 1);
    assert_eq!(flags["sessions"][0]["sessionPath"], moved["sessionPath"]);
    assert_ne!(moved["runtimeInstanceId"], session["runtimeInstanceId"]);
    assert!(!dir.exists());
    assert_eq!(
        std::fs::read_to_string(fixture.path("books/demo/untracked")).unwrap(),
        "keep"
    );
    fixture.stop(&mut server).await;
}

async fn start(fixture: &RealDaemonFixture) -> (tokio::process::Child, Client) {
    fixture.set_server_settings(json!({"fileManagerPilot": true}));
    let sudo = fixture.path("sudo");
    std::fs::write(
        &sudo,
        r#"#!/usr/bin/python3
import json, pathlib, sys
with pathlib.Path(__file__).with_name('calls').open('a') as log:
    print(json.dumps(sys.argv[1:]), file=log)
if sys.argv[2] != '/usr/local/libexec/pi-project-quota' or sys.argv[3] != 'create':
    print('unexpected helper invocation', file=sys.stderr)
    sys.exit(70)
def limit(value):
    return None if value == 'max' else int(value)
print(json.dumps({'projects':[dict(projectId=sys.argv[4],uid=42042,diskUsedBytes=0,
    diskMaxBytes=int(sys.argv[5])+1,memoryCurrentBytes=0,memoryWorkingBytes=0,
    memoryHighBytes=limit(sys.argv[6]),memoryMaxBytes=limit(sys.argv[7]))]}))
"#,
    )
    .unwrap();
    std::fs::set_permissions(&sudo, std::fs::Permissions::from_mode(0o700)).unwrap();
    let mut server = fixture
        .server_command()
        .env("PATH", format!("{}:/usr/bin", fixture.root.path().display()))
        .spawn()
        .unwrap();
    let stream = connect_to_starting_daemon(&mut server, &fixture.path("runtime/pi/server.sock")).await;
    (server, tokio::io::BufReader::new(stream))
}

#[tokio::test]
async fn create_project_validates_before_invoking_helper_and_returns_read_back() {
    let fixture = RealDaemonFixture::new();
    let (mut server, mut client) = start(&fixture).await;
    let valid = json!({"type":"create_project","id":"create","projectId":"new-project",
        "diskMaxBytes":129999999999_u64,"memoryHighBytes":8589934592_u64,
        "memoryMaxBytes":17179869184_u64,"uid":1234});
    for (field, value) in [
        ("projectId", json!("../foo")),
        ("projectId", json!("-option")),
        ("projectId", json!("")),
        ("projectId", json!("Bad_Name")),
        ("projectId", Value::Null),
        ("projectId", json!(123)),
        ("diskMaxBytes", json!(0)),
        ("diskMaxBytes", Value::Null),
        ("diskMaxBytes", json!(9_007_199_254_740_992_u64)),
        ("diskMaxBytes", json!(1.5)),
        ("diskMaxBytes", json!("max")),
        ("memoryHighBytes", json!(0)),
        ("memoryHighBytes", json!(1.5)),
        ("memoryHighBytes", json!("max")),
        ("memoryHighBytes", json!(9_007_199_254_740_992_u64)),
        ("memoryMaxBytes", json!(0)),
        ("memoryMaxBytes", json!(-1)),
        ("memoryMaxBytes", json!("17179869184")),
        ("memoryMaxBytes", json!(9_007_199_254_740_992_u64)),
    ] {
        let mut invalid = valid.clone();
        invalid[field] = value;
        let reply = daemon_request(&mut client, invalid).await;
        assert_eq!(reply["success"], false, "{reply}");
        assert_eq!(reply["error"]["code"], "invalid_request", "{reply}");
    }
    for field in ["projectId", "diskMaxBytes", "memoryHighBytes", "memoryMaxBytes"] {
        let mut invalid = valid.clone();
        invalid.as_object_mut().unwrap().remove(field);
        let reply = daemon_request(&mut client, invalid).await;
        assert_eq!(reply["success"], false, "{reply}");
        assert_eq!(reply["error"]["code"], "invalid_request", "{reply}");
    }
    assert!(!fixture.path("calls").exists());

    let data = daemon_data(daemon_request(&mut client, valid).await);
    assert_eq!(
        data["projects"][0],
        json!({"projectId":"new-project","uid":42042,"diskUsedBytes":0,
            "diskMaxBytes":130000000000_u64,"memoryCurrentBytes":0,"memoryWorkingBytes":0,
            "memoryHighBytes":8589934592_u64,"memoryMaxBytes":17179869184_u64})
    );

    let second = json!({"type":"create_project","id":"second","projectId":"second2",
        "diskMaxBytes":50000000000_u64,"memoryHighBytes":Value::Null,"memoryMaxBytes":Value::Null});
    let data = daemon_data(daemon_request(&mut client, second).await);
    assert_eq!(data["projects"][0]["projectId"], "second2");
    assert_eq!(data["projects"][0]["diskMaxBytes"], 50000000001_u64);
    assert_eq!(data["projects"][0]["memoryHighBytes"], Value::Null);
    assert_eq!(data["projects"][0]["memoryMaxBytes"], Value::Null);

    fixture.stop(&mut server).await;
    let calls = std::fs::read_to_string(fixture.path("calls")).unwrap();
    let actual: Vec<Value> = calls.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    let helper = "/usr/local/libexec/pi-project-quota";
    assert_eq!(
        actual,
        [
            json!([
                "-n",
                helper,
                "create",
                "new-project",
                "129999999999",
                "8589934592",
                "17179869184"
            ]),
            json!(["-n", helper, "create", "second2", "50000000000", "max", "max"])
        ]
    );
}
