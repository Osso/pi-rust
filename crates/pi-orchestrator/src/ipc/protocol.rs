//! Lossless JSONL envelopes and validated parser boundaries for the frozen orchestrator protocol.
pub use pi_coding_agent::{RpcCommand, RpcExtensionUiRequest, RpcExtensionUiResponse, RpcResponse};
use pi_js_compat::{
    js_format,
    js_json::{self, JsString, JsValue as Value},
};
use serde::{Deserialize, Serialize};

pub type ProtocolMessage = Value;
pub type OrchestratorResponse = Value;
pub type RpcServerMessage = Value;
pub type RpcClientMessage = Value;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum OrchestratorRequest {
    Spawn {
        cwd: JsString,
        #[serde(skip_serializing_if = "Option::is_none")]
        label: Option<JsString>,
        #[serde(skip_serializing_if = "Option::is_none")]
        provider: Option<JsString>,
        #[serde(skip_serializing_if = "Option::is_none")]
        model: Option<JsString>,
    },
    List,
    Stop {
        #[serde(rename = "instanceId")]
        instance_id: JsString,
    },
    Status {
        #[serde(rename = "instanceId")]
        instance_id: JsString,
    },
    Rpc {
        #[serde(rename = "instanceId")]
        instance_id: JsString,
        command: RpcCommand,
    },
    RpcStream {
        #[serde(rename = "instanceId")]
        instance_id: JsString,
    },
}

pub fn encode_message(value: &Value) -> JsString {
    encode_message_utf8(value).into()
}

pub(crate) fn encode_message_utf8(value: &Value) -> String {
    let mut line = js_json::stringify_lossless(value);
    line.push('\n');
    line
}
fn parse_json_object(line: &JsString, context: &str) -> Result<Value, JsString> {
    let value = js_json::parse_lossless(line.clone())
        .map_err(|error| js_format!("Invalid {} JSON: {}", context, error.into_message()))?;
    if !value.is_object() {
        return Err(js_format!("Invalid {}: expected a JSON object", context));
    }
    Ok(value)
}

fn has_nonempty_type(value: &Value) -> bool {
    value
        .get("type")
        .and_then(Value::as_string)
        .is_some_and(|value| !value.is_empty())
}

pub fn parse_request_line(line: &JsString) -> Result<Value, JsString> {
    let value = parse_json_object(line, "orchestrator request")?;
    if !has_nonempty_type(&value) {
        return Err("Invalid orchestrator request: missing string type".into());
    }
    Ok(value)
}

pub fn parse_response_line(line: &JsString) -> Result<Value, JsString> {
    let value = parse_json_object(line, "orchestrator response")?;
    if !has_nonempty_type(&value) || value.get("ok").and_then(Value::as_bool).is_none() {
        return Err("Invalid orchestrator response: missing type or ok".into());
    }
    Ok(value)
}

pub fn parse_rpc_client_message(line: &JsString) -> Result<Value, JsString> {
    let value = parse_json_object(line, "RPC command")?;
    if !has_nonempty_type(&value) {
        return Err("Invalid RPC command: missing string type".into());
    }
    Ok(value)
}
pub fn error_response(error: impl Into<JsString>) -> Value {
    pi_js_compat::js_json!({"type":"error","ok":false,"error":error.into()})
}
