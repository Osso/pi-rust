use super::*;
use serde_json::{Value, json};

type Client = tokio::io::BufReader<UnixStream>;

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
