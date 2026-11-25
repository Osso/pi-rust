use pi_js_compat::{
    js_json as json,
    js_json::{JsString, JsValue as Value, encode_node_utf8},
};
use pi_orchestrator::{
    ipc::protocol::{encode_message, parse_request_line, parse_response_line, parse_rpc_client_message},
    storage::Storage,
};
use std::{
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};
fn oracle(input: Value, dir: &Path) -> Value {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let lock: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(root.join("docs/porting/source-lock.json")).unwrap()).unwrap();
    let source = Path::new(lock["worktree"].as_str().unwrap());
    let mut child = Command::new(source.join("node_modules/.bin/tsx"))
        .arg("--tsconfig")
        .arg(source.join("tsconfig.json"))
        .arg(root.join("oracle/orchestrator-oracle.mjs"))
        .arg(source)
        .env("PI_ORCHESTRATOR_DIR", dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(pi_js_compat::js_json::stringify_lossless(&input).as_bytes())
        .unwrap();
    let result = child.wait_with_output().unwrap();
    assert!(result.status.success());
    serde_json::from_slice(&result.stdout).unwrap()
}
#[test]
fn frozen_protocol_storage_bidirectional_file_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let messages = json!([{"type":"spawn","cwd":"/tmp/中","label":"a\nb"},{"type":"rpc","instanceId":"i","command":{"type":"get_state","id":"r"}},{"type":"rpc_ready","ok":true},{"type":"response","success":false,"command":"prompt","error":"denied"},{"type":"probe","2":2,"1":1,"n":1.0}]);
    let machine = json!({"id":"machine","createdAt":"2026-10-21T00:00:00.000Z","label":"é"});
    let replacement = json!({"id":"a","status":"error","cwd":"/tmp/a","createdAt":"2026-10-21T00:00:00.000Z","extension":{"7":7,"2":2}});
    let expected = oracle(
        json!({"op":"foundation","messages":messages,"machine":machine,"instances":[{"id":"a","status":"online","cwd":"/tmp/a","createdAt":"2026-10-21T00:00:00.000Z"},{"id":"b","status":"stopped","cwd":"/tmp/b","createdAt":"2026-10-21T00:00:00.000Z"}],"replacement":replacement,"removeId":"b"}),
        dir.path(),
    );
    let store = Storage(JsString::from(
        (dir.path().to_owned()).to_str().expect("utf-8 test path"),
    ));
    assert_eq!(store.load_machine().unwrap().unwrap(), machine);
    assert_eq!(store.load_instances().unwrap(), vec![replacement.clone()]);
    assert_eq!(
        expected["encoded"],
        Value::Array(
            messages
                .as_array()
                .unwrap()
                .iter()
                .map(|v| Value::String(encode_message(v)))
                .collect()
        )
    );
    store.save_machine(&machine).unwrap();
    store.save_instances(&[replacement]).unwrap();
    assert_eq!(
        json!(std::fs::read_to_string(dir.path().join("machine.json")).unwrap()),
        expected["machineBytes"]
    );
    assert_eq!(
        json!(std::fs::read_to_string(dir.path().join("instances.json")).unwrap()),
        expected["instanceBytes"]
    );
    let read = oracle(json!({"op":"read_storage"}), dir.path());
    assert_eq!(read["machine"], expected["machine"]);
    assert_eq!(read["instances"], expected["instances"]);
    store.delete_machine().unwrap();
    store.delete_machine().unwrap();
    assert!(store.load_machine().unwrap().is_none());
}

fn capture_protocol_parse(result: Result<Value, JsString>) -> Value {
    match result {
        Ok(value) => json!({"ok":true,"value":value}),
        Err(error) => json!({"ok":false,"error":error}),
    }
}

#[test]
fn frozen_protocol_parser_shape_validation_matches_source() {
    let dir = tempfile::tempdir().unwrap();
    let cases = json!({
        "requests":[
            r#"{"type":"list"}"#,
            "{}",
            r#"{"type":""}"#,
            r#"{"type":1}"#,
            "[]",
            "null",
            "{"
        ],
        "responses":[
            r#"{"type":"list_result","ok":true}"#,
            r#"{"type":"error","ok":false}"#,
            "{}",
            r#"{"type":"","ok":true}"#,
            r#"{"type":"error","ok":"false"}"#,
            "[]",
            "{"
        ],
        "rpcClient":[
            r#"{"type":"get_state"}"#,
            r#"{"type":"extension_ui_response"}"#,
            "{}",
            r#"{"type":""}"#,
            r#"{"type":1}"#,
            "[]",
            "{"
        ]
    });
    let expected = oracle(
        json!({"op":"protocol_validation_matrix","cases":cases.clone()}),
        dir.path(),
    );
    let actual = json!({
        "requests":cases["requests"].as_array().unwrap().iter().map(|line| capture_protocol_parse(parse_request_line(line.as_string().unwrap()))).collect::<Vec<_>>(),
        "responses":cases["responses"].as_array().unwrap().iter().map(|line| capture_protocol_parse(parse_response_line(line.as_string().unwrap()))).collect::<Vec<_>>(),
        "rpcClient":cases["rpcClient"].as_array().unwrap().iter().map(|line| capture_protocol_parse(parse_rpc_client_message(line.as_string().unwrap()))).collect::<Vec<_>>()
    });
    assert_eq!(actual, expected);
}

fn write_storage_fixture(path: &Path, contents: &Value) {
    match contents {
        Value::Null => {
            if path.exists() {
                std::fs::remove_file(path).unwrap();
            }
        }
        Value::String(contents) => std::fs::write(path, encode_node_utf8(contents)).unwrap(),
        _ => panic!("storage fixture must be a string or null"),
    }
}

fn capture_machine_load(storage: &Storage) -> Value {
    match storage.load_machine() {
        Ok(machine) => json!({"ok":true,"value":machine.unwrap_or(Value::Null)}),
        Err(error) => json!({"ok":false,"error":error}),
    }
}

fn capture_instances_load(storage: &Storage) -> Value {
    match storage.load_instances() {
        Ok(instances) => json!({"ok":true,"value":Value::Array(instances)}),
        Err(error) => json!({"ok":false,"error":error}),
    }
}

#[test]
fn frozen_storage_shape_validation_and_json_error_context_match_source() {
    let dir = tempfile::tempdir().unwrap();
    let cases = json!([
        {"machine":null,"instances":null},
        {
            "machine":r#"{"id":"m","createdAt":"t","label":"label","extra":{"keep":true}}"#,
            "instances":r#"[{"id":"i","status":"online","cwd":"/tmp","createdAt":"t","lastSeenAt":"seen","label":"label","sessionId":"s","sessionFile":"f","radiusPiId":"r","extra":7}]"#
        },
        {"machine":"[]","instances":"{}"},
        {
            "machine":r#"{"createdAt":"t"}"#,
            "instances":r#"[{"id":"i","status":"online","createdAt":"t"}]"#
        },
        {
            "machine":r#"{"id":"m","createdAt":"t","label":null}"#,
            "instances":r#"[{"id":"i","status":"online","cwd":"/tmp","createdAt":"t","sessionId":null}]"#
        },
        {"machine":"{","instances":"["},
        {
            "machine":r#"{"id":"","createdAt":""}"#,
            "instances":r#"[{"id":"","status":"stopped","cwd":"","createdAt":""}]"#
        }
    ]);
    let expected = oracle(
        json!({"op":"storage_validation_matrix","cases":cases.clone()}),
        dir.path(),
    );
    let storage = Storage(JsString::from(dir.path().to_str().expect("utf-8 test path")));

    for (index, fixture) in cases.as_array().unwrap().iter().enumerate() {
        write_storage_fixture(&dir.path().join("machine.json"), &fixture["machine"]);
        write_storage_fixture(&dir.path().join("instances.json"), &fixture["instances"]);
        let actual = json!({
            "machine":capture_machine_load(&storage),
            "instances":capture_instances_load(&storage)
        });
        assert_eq!(actual, expected[index], "storage fixture {index}");
    }
}

#[test]
fn frozen_config_path_precedence_and_normalization_matrix() {
    use pi_orchestrator::config::{Config, IS_BUN_BINARY, VERSION, orchestrator_dir};
    let dir = tempfile::tempdir().unwrap();
    for env in [
        json!({}),
        json!({"PI_CONFIG_DIR":"/config//a/../b"}),
        json!({"PI_CONFIG_DIR":"../../relative/."}),
        json!({"PI_ORCHESTRATOR_DIR":"explicit//../state/"}),
        json!({"PI_ORCHESTRATOR_DIR":"","PI_CONFIG_DIR":""}),
        json!({"PI_ORCHESTRATOR_DIR":"/explicit","PI_CONFIG_DIR":"/ignored"}),
    ] {
        let map: std::collections::BTreeMap<String, JsString> =
            pi_js_compat::js_json::from_value(&env.clone()).unwrap();
        let config = Config {
            dir: orchestrator_dir(&map, &JsString::from("/home/test")),
        };
        let expected = oracle(json!({"op":"config","env":env,"home":"/home/test"}), dir.path());
        assert_eq!(
            json!({"dir":config.dir,"auth":config.auth_path(),"machine":config.machine_path(),"instances":config.instances_path(),"socket":config.socket_path(),"version":VERSION,"bun":IS_BUN_BINARY}),
            expected
        );
    }
}
