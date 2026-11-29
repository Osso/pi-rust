use pi_coding_agent::core::extensions::{HandlerError, ToolInfo};
use pi_coding_agent::core::model_registry::ModelRegistry;
use pi_js_compat::js_json::{JsString, JsValue};
use serde_json::{Map, Value, json};
use std::sync::{Arc, Mutex};

pub(super) type ModeControls = (
    Arc<Mutex<Vec<String>>>,
    Arc<Mutex<pi_agent_core::harness::types::ThinkingLevel>>,
    Arc<Mutex<Option<pi_ai::types::Model>>>,
);

pub(super) fn initial_mode_controls(request: &Value) -> ModeControls {
    let tools = Arc::new(Mutex::new(
        serde_json::from_value::<Vec<String>>(
            request
                .get("tools")
                .cloned()
                .unwrap_or(json!(["read", "bash", "edit", "write", "custom"])),
        )
        .unwrap(),
    ));
    let thinking = Arc::new(Mutex::new(
        serde_json::from_value(request.get("thinking").cloned().unwrap_or(json!("off"))).unwrap(),
    ));
    let model = Arc::new(Mutex::new(
        serde_json::from_value(request.get("initialModel").cloned().unwrap_or(Value::Null)).unwrap(),
    ));
    (tools, thinking, model)
}

pub(super) fn fixture_tool_infos() -> Result<Vec<ToolInfo>, HandlerError> {
    Ok([
        "read",
        "bash",
        "edit",
        "write",
        "grep",
        "find",
        "ls",
        "ask_questions",
        "custom",
    ]
    .map(|name| ToolInfo {
        name: name.into(),
        description: name.into(),
        parameters: json!({}),
        prompt_guidelines: None,
        source_info: serde_json::from_value(
            json!({"path":"<fixture>","source":"fixture","scope":"temporary","origin":"top-level"}),
        )
        .unwrap(),
    })
    .into())
}

pub(super) fn fixture_model_registry(request: &Value) -> Arc<ModelRegistry> {
    let registry = Arc::new(
        ModelRegistry::in_memory(pi_coding_agent::core::auth_storage::AuthStorage::in_memory(Map::new())).unwrap(),
    );
    if let Some(models) = request["models"].as_array() {
        registry
            .register_provider(
                "fixture",
                pi_coding_agent::core::model_registry::ProviderConfigInput {
                    name: Some("fixture".into()),
                    api: Some("openai-completions".into()),
                    base_url: Some("https://fixture.invalid/v1".into()),
                    api_key: Some("fixture-key".into()),
                    models: Some(serde_json::from_value(json!(models)).unwrap()),
                    ..Default::default()
                },
            )
            .unwrap();
    }
    registry
}

pub(super) fn seed_mode_entries(
    manager: &pi_coding_agent::core::session_manager::SharedSessionManager,
    request: &Value,
) {
    for item in request["entries"].as_array().into_iter().flatten() {
        let mut m = manager.lock().unwrap();
        match item["type"].as_str().unwrap() {
            "custom" => {
                m.append_custom_entry(
                    &JsString::from(item["customType"].as_str().unwrap()),
                    item.get("data").cloned().map(JsValue::from),
                )
                .unwrap();
            }
            "custom_message" => {
                m.append_custom_message_entry(
                    &JsString::from(item["customType"].as_str().unwrap()),
                    serde_json::from_value(item["content"].clone()).unwrap(),
                    item["display"].as_bool().unwrap(),
                    item.get("details").cloned().map(JsValue::from),
                )
                .unwrap();
            }
            _ => {
                m.append_message(serde_json::from_value(item["message"].clone()).unwrap())
                    .unwrap();
            }
        }
    }
}
