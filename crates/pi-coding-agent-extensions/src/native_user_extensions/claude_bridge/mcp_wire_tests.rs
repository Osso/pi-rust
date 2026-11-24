//! Bidirectional MCP wire proof against the pinned TypeScript server.

use std::io::{BufRead, BufReader, BufWriter, Write};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use pi_ai::types::Tool;
use pi_js_compat::js_json::{self, JsObject, JsString, JsValue};

use super::provider::{mcp_response_frame, mcp_result};

struct Oracle {
    child: Child,
    stdin: BufWriter<ChildStdin>,
    stdout: BufReader<ChildStdout>,
}

impl Oracle {
    fn spawn() -> Self {
        let lock: serde_json::Value =
            serde_json::from_str(include_str!("../../../../../docs/porting/source-lock.json")).unwrap();
        let source = PathBuf::from(lock["worktree"].as_str().unwrap());
        let module = source.join("packages/coding-agent/extensions/claude-bridge/src");
        let oracle = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../oracle/claude-bridge-mcp-oracle.ts");
        let mut child = Command::new(source.join("node_modules/.bin/tsx"))
            .arg("--tsconfig")
            .arg(source.join("tsconfig.json"))
            .arg(oracle)
            .arg(module)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .process_group(0)
            .spawn()
            .expect("pinned tsx starts the MCP oracle");
        let stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        Self {
            child,
            stdin: BufWriter::new(stdin),
            stdout: BufReader::new(stdout),
        }
    }

    fn request(&mut self, request: &JsValue) -> JsValue {
        let wire = js_json::stringify_lossless(request)
            .replace('\u{2028}', "\\u2028")
            .replace('\u{2029}', "\\u2029");
        self.stdin.write_all(wire.as_bytes()).unwrap();
        self.stdin.write_all(b"\n").unwrap();
        self.stdin.flush().unwrap();
        let mut line = String::new();
        assert_ne!(self.stdout.read_line(&mut line).unwrap(), 0, "MCP oracle closes");
        js_json::parse_lossless(&line).unwrap()
    }
}

impl Drop for Oracle {
    fn drop(&mut self) {
        use rustix::process::{Pid, Signal, kill_process_group};
        if let Some(pid) = Pid::from_raw(self.child.id() as i32) {
            let _ = kill_process_group(pid, Signal::KILL);
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn tool() -> Tool {
    Tool {
        name: "read".into(),
        description: "Read text".into(),
        parameters: serde_json::json!({
            "type": "object",
            "properties": {"path": {"type": "string"}},
            "required": ["path"]
        }),
        label: None,
        execution_mode: None,
        typebox_kind: false,
    }
}

fn object<const N: usize>(entries: [(&str, JsValue); N]) -> JsValue {
    JsValue::Object(
        entries
            .into_iter()
            .map(|(key, value)| (JsString::from(key), value))
            .collect(),
    )
}

fn control_request(request_id: &str, message: JsValue) -> JsValue {
    object([
        ("type", JsValue::String("control_request".into())),
        ("request_id", JsValue::String(request_id.into())),
        (
            "request",
            object([
                ("subtype", JsValue::String("mcp_message".into())),
                ("server_name", JsValue::String("custom-tools".into())),
                ("message", message),
            ]),
        ),
    ])
}

fn rpc_message(method: &str, id: f64, params: Option<JsValue>) -> JsValue {
    let mut message = JsObject::new();
    message.insert("jsonrpc".into(), JsValue::String("2.0".into()));
    message.insert("id".into(), JsValue::Number(id));
    message.insert("method".into(), JsValue::String(method.into()));
    if let Some(params) = params {
        message.insert("params".into(), params);
    }
    JsValue::Object(message)
}

fn native_rpc(request: &JsValue, result: Result<JsValue, JsString>) -> JsValue {
    mcp_response_frame(request, result)["response"]["response"]["mcp_response"].clone()
}

fn source_request(id: f64, method: &str, params: Option<JsValue>) -> JsValue {
    let mut request = JsObject::new();
    request.insert("id".into(), JsValue::Number(id));
    request.insert("op".into(), JsValue::String("source".into()));
    request.insert("method".into(), JsValue::String(method.into()));
    if let Some(params) = params {
        request.insert("params".into(), params);
    }
    JsValue::Object(request)
}

fn source_wire(response: &JsValue) -> &[JsValue] {
    assert_eq!(response["ok"], JsValue::Bool(true), "{response:?}");
    response["wire"].as_array().unwrap()
}

fn assert_same_wire(actual: &JsValue, expected: &JsValue) {
    assert_eq!(
        js_json::stringify_lossless(actual),
        js_json::stringify_lossless(expected),
        "actual={actual:?} expected={expected:?}"
    );
}

#[test]
fn claude_bridge_mcp_wire_round_trips_with_frozen_typescript() {
    let mut oracle = Oracle::spawn();
    let tools = [tool()];
    let init_message = rpc_message("initialize", 0.0, None);
    let init_request = control_request("native-init", init_message.clone());
    let init_result = mcp_result(&init_message, &tools).unwrap();
    let init_rpc = native_rpc(&init_request, Ok(init_result.clone()));

    let source_init = oracle.request(&source_request(1.0, "initialize", None));
    assert_same_wire(&init_result, &source_wire(&source_init)[0]["result"]);
    let parsed_init = oracle.request(&object([
        ("id", JsValue::Number(2.0)),
        ("op", JsValue::String("parseNative".into())),
        ("method", JsValue::String("initialize".into())),
        ("responses", JsValue::Array(vec![init_rpc.clone()])),
    ]));
    assert_eq!(parsed_init["ok"], JsValue::Bool(true), "{parsed_init:?}");
    assert_eq!(parsed_init["result"], source_init["result"]);

    let list_message = rpc_message("tools/list", 1.0, None);
    let list_request = control_request("native-list", list_message.clone());
    let list_result = mcp_result(&list_message, &tools).unwrap();
    let list_rpc = native_rpc(&list_request, Ok(list_result.clone()));
    let source_list = oracle.request(&source_request(3.0, "tools/list", None));
    assert_same_wire(&list_result, &source_wire(&source_list)[1]["result"]);
    let parsed_list = oracle.request(&object([
        ("id", JsValue::Number(4.0)),
        ("op", JsValue::String("parseNative".into())),
        ("method", JsValue::String("tools/list".into())),
        ("responses", JsValue::Array(vec![init_rpc.clone(), list_rpc.clone()])),
    ]));
    assert_eq!(parsed_list["result"], source_list["result"]);

    let call_params = object([
        ("name", JsValue::String("read".into())),
        ("arguments", JsValue::Object(JsObject::new())),
        (
            "_meta",
            object([("claudecode/toolUseId", JsValue::String("tool-read".into()))]),
        ),
    ]);
    let call_message = rpc_message("tools/call", 1.0, Some(call_params.clone()));
    let call_result = js_json::parse_lossless(r#"{"content":[{"type":"text","text":"native result"}]}"#).unwrap();
    let call_rpc = native_rpc(&control_request("native-call", call_message), Ok(call_result.clone()));
    let mut source_call_request = source_request(5.0, "tools/call", Some(call_params.clone()));
    source_call_request["toolResult"] = call_result.clone();
    let source_call = oracle.request(&source_call_request);
    assert_same_wire(&call_result, &source_wire(&source_call)[1]["result"]);
    let parsed_call = oracle.request(&object([
        ("id", JsValue::Number(6.0)),
        ("op", JsValue::String("parseNative".into())),
        ("method", JsValue::String("tools/call".into())),
        ("params", call_params),
        ("responses", JsValue::Array(vec![init_rpc.clone(), call_rpc.clone()])),
    ]));
    assert_same_wire(&parsed_call["result"], &call_result);

    for (id, schema, expected) in [
        (
            9.0,
            JsValue::Null,
            "read: MCP tool parameters must be an object schema, got null",
        ),
        (
            10.0,
            js_json::parse_lossless(r#"{"type":" object "}"#).unwrap(),
            "read: MCP tool parameters must be an object schema, got {\"type\":\" object \"}",
        ),
    ] {
        let mut request = source_request(id, "tools/list", None);
        request["schema"] = schema;
        let response = oracle.request(&request);
        assert_eq!(response["ok"], JsValue::Bool(false), "{response:?}");
        assert_eq!(response["error"]["message"], JsValue::String(expected.into()));
    }

    for (id, name, meta, expected) in [
        (
            7.0,
            "missing",
            Some(object([(
                "claudecode/toolUseId",
                JsValue::String("tool-missing".into()),
            )])),
            "Unknown tool: missing",
        ),
        (
            8.0,
            "read",
            None,
            "read: tools/call is missing _meta[\"claudecode/toolUseId\"] — cannot pair the result with its tool call",
        ),
    ] {
        let mut params = JsObject::new();
        params.insert("name".into(), JsValue::String(name.into()));
        params.insert("arguments".into(), JsValue::Object(JsObject::new()));
        if let Some(meta) = meta {
            params.insert("_meta".into(), meta);
        }
        let params = JsValue::Object(params);
        let message = rpc_message("tools/call", 1.0, Some(params.clone()));
        let native_error = native_rpc(&control_request("native-error", message), Err(JsString::from(expected)));
        let source_error = oracle.request(&source_request(id, "tools/call", Some(params.clone())));
        assert_eq!(source_error["ok"], JsValue::Bool(false));
        assert_eq!(source_wire_error(&source_error), JsValue::String(expected.into()));
        let parsed_error = oracle.request(&object([
            ("id", JsValue::Number(id + 1.0)),
            ("op", JsValue::String("parseNative".into())),
            ("method", JsValue::String("tools/call".into())),
            ("params", params),
            ("responses", JsValue::Array(vec![init_rpc.clone(), native_error])),
        ]));
        assert_eq!(parsed_error["error"], source_error["error"]);
    }
}

fn source_wire_error(response: &JsValue) -> JsValue {
    response["wire"].as_array().unwrap().last().unwrap()["error"]["message"].clone()
}
