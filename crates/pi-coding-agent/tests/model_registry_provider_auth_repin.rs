#[path = "support/env_probe.rs"]
mod env_probe;

use pi_coding_agent::core::{
    auth_storage::{AuthStatus, AuthStorage},
    model_registry::{ModelRegistry, ProviderConfigInput, ResolvedRequestAuth},
};
use pi_js_compat::{js_json, js_json::JsValue};

const PROVIDER: &str = "registry-provider-auth";
const REQUEST_PATH: &str = "PI_REGISTRY_PROVIDER_REQUESTS";

fn native_config(value: &JsValue) -> ProviderConfigInput {
    ProviderConfigInput {
        name: value.get("name").and_then(JsValue::as_string).cloned(),
        api_key: value.get("apiKey").and_then(JsValue::as_string).cloned(),
        headers: value
            .get("headers")
            .map(|headers| js_json::from_value(headers).unwrap()),
        auth_header: value.get("authHeader").and_then(JsValue::as_bool),
        ..Default::default()
    }
}
fn status_value(status: AuthStatus) -> JsValue {
    let mut value = js_json!({"configured":status.configured});
    if let Some(source) = status.source {
        value["source"] = js_json::to_value(&source).unwrap();
    }
    if let Some(label) = status.label {
        value["label"] = js_json::to_value(&label).unwrap();
    }
    value
}
fn auth_value(auth: ResolvedRequestAuth) -> JsValue {
    match auth {
        ResolvedRequestAuth::Err { error } => js_json!({"ok":false,"error":error}),
        ResolvedRequestAuth::Ok { api_key, headers, env } => {
            let mut value = js_json!({"ok":true});
            if let Some(key) = api_key {
                value["apiKey"] = js_json::to_value(&key).unwrap();
            }
            if let Some(headers) = headers {
                value["headers"] = js_json::to_value(&headers).unwrap();
            }
            if let Some(env) = env {
                value["env"] = js_json::to_value(&env).unwrap();
            }
            value
        }
    }
}
fn read_command_count(request: &JsValue) -> usize {
    request
        .get("witness")
        .and_then(JsValue::as_string)
        .map(|path| {
            let path = std::path::PathBuf::from(path.to_utf8().unwrap());
            if path.exists() {
                std::fs::read(path).unwrap().len()
            } else {
                0
            }
        })
        .unwrap_or(0)
}

#[tokio::test]
#[ignore = "private environment/process matrix entry"]
async fn isolated_provider_auth_matrix() {
    assert!(env_probe::in_probe(), "private fixture only");
    let requests =
        js_json::parse_lossless(std::fs::read_to_string(std::env::var_os(REQUEST_PATH).unwrap()).unwrap()).unwrap();
    let mut outputs = Vec::new();
    for request in requests.as_array().unwrap() {
        pi_js_compat::process_env::remove("PI_REGISTRY_PROVIDER_KEY");
        pi_js_compat::process_env::remove("PI_REGISTRY_PROVIDER_ABSENT");
        if let Some(value) = request.get("envValue").and_then(JsValue::as_string) {
            pi_js_compat::process_env::set("PI_REGISTRY_PROVIDER_KEY", &value.to_utf8().unwrap());
        }
        let data = request
            .get("auth")
            .and_then(JsValue::as_object)
            .cloned()
            .unwrap_or_default();
        let storage = AuthStorage::in_memory(data);
        let registry = ModelRegistry::in_memory(storage.clone()).unwrap();
        if let Some(config) = request.get("config") {
            registry.register_provider(PROVIDER, native_config(config)).unwrap();
        }
        if let Some(key) = request.get("runtimeKey").and_then(JsValue::as_string) {
            storage.set_runtime_api_key(PROVIDER, key);
        }
        let mut model = registry.find("anthropic", "claude-opus-4-8").unwrap();
        model.provider = PROVIDER.into();
        let before = js_json!({"configured":registry.has_configured_auth(&model).unwrap(),"status":status_value(registry.get_provider_auth_status(PROVIDER)),"display":registry.get_provider_display_name(PROVIDER),"oauth":registry.is_using_oauth(&model),"commandCount":read_command_count(request)});
        let key = registry.get_api_key_for_provider(PROVIDER).await.unwrap();
        let auth = auth_value(registry.get_api_key_and_headers(&model).await.unwrap());
        outputs.push(js_json!({"name":request["name"],"output":{"before":before,"key":key,"auth":auth,"commandCount":read_command_count(request)}}));
    }
    println!(
        "\nPROVIDER_AUTH_RESULT:{}",
        js_json::stringify_lossless(&JsValue::Array(outputs))
    );
}

#[tokio::test]
#[ignore = "private environment auth-header entry"]
async fn isolated_environment_auth_header() {
    assert!(env_probe::in_probe(), "private fixture only");
    let path = std::env::var_os("PI_REGISTRY_OPENAI_MODELS").unwrap();
    let registry = ModelRegistry::create(
        AuthStorage::in_memory(serde_json::Map::new()),
        Some(pi_js_compat::node_fs::decode_node_path(&path)),
    )
    .unwrap();
    let model = registry.find("openai", "gpt-5.5").unwrap();
    let auth = auth_value(registry.get_api_key_and_headers(&model).await.unwrap());
    println!("\nOPENAI_AUTH_RESULT:{}", js_json::stringify_lossless(&auth));
}

#[test]
fn blank_dynamic_api_key_with_auth_header_uses_the_environment_key() {
    let output = env_probe::run_probe(
        "isolated_blank_dynamic_key_auth_header",
        &[("OPENAI_API_KEY", "env-openai-key".into())],
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    let wire = stdout
        .lines()
        .find_map(|line| line.strip_prefix("BLANK_KEY_AUTH_RESULT:"))
        .expect("native auth result");
    let actual = js_json::parse_lossless(wire).unwrap();
    assert_eq!(
        actual,
        js_json!({"ok":true,"apiKey":"env-openai-key","headers":{"Authorization":"Bearer env-openai-key"}})
    );
}

#[tokio::test]
#[ignore = "private environment auth-header entry"]
async fn isolated_blank_dynamic_key_auth_header() {
    assert!(env_probe::in_probe(), "private fixture only");
    let registry = ModelRegistry::in_memory(AuthStorage::in_memory(serde_json::Map::new())).unwrap();
    registry
        .register_provider(
            "openai",
            ProviderConfigInput {
                api_key: Some("".into()),
                auth_header: Some(true),
                ..Default::default()
            },
        )
        .unwrap();
    let model = registry.find("openai", "gpt-5.5").unwrap();
    let auth = auth_value(registry.get_api_key_and_headers(&model).await.unwrap());
    println!("\nBLANK_KEY_AUTH_RESULT:{}", js_json::stringify_lossless(&auth));
}
