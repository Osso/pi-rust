//! Ports `packages/coding-agent/test/model-registry.test.ts` and
//! `model-registry-resolved-auth.test.ts` registry-facade cases.

use pi_js_compat::js_json::JsString;
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use pi_ai::request::SimpleStreamOptions;
use pi_ai::types::{AssistantMessage, AssistantMessageEvent, Context, DoneReason, ErrorReason, Model, StopReason};
use pi_ai::utils::event_stream::create_assistant_message_event_stream;
use pi_coding_agent::core::auth_storage::AuthStorage;
use pi_coding_agent::core::model_registry::ProviderConfigInput;
use pi_coding_agent::core::model_registry::{ModelRegistry, ResolvedRequestAuth};
use serde_json::{Map, Value, json};

fn temp_dir(name: &str) -> PathBuf {
    let unique = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("pi-registry-{name}-{}-{unique}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn storage_with(entries: &[(&str, Value)]) -> Arc<AuthStorage> {
    let mut data = Map::new();
    for (provider, credential) in entries {
        data.insert((*provider).to_owned(), credential.clone());
    }
    Arc::new(AuthStorage::in_memory(data))
}

async fn registry(storage: Arc<AuthStorage>, models_path: Option<String>) -> ModelRegistry {
    match models_path {
        Some(path) => ModelRegistry::create((*storage).clone(), Some(path.into())).unwrap(),
        None => ModelRegistry::in_memory((*storage).clone()).unwrap(),
    }
}

fn test_model(id: &str) -> Model {
    serde_json::from_value(json!({
        "id": id,
        "name": id,
        "api": "openai-completions",
        "provider": "placeholder",
        "baseUrl": "https://example.test/v1",
        "reasoning": false,
        "input": ["text"],
        "cost": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0},
        "contextWindow": 10000,
        "maxTokens": 1000,
    }))
    .unwrap()
}

#[tokio::test]
async fn exposes_model_registry_auth_resolution_to_extensions() {
    let registry = registry(
        storage_with(&[("anthropic", json!({"type": "api_key", "key": "stored-key"}))]),
        None,
    )
    .await;
    let model = registry.find("anthropic", "claude-opus-4-8").unwrap();
    let auth = registry.get_api_key_and_headers(&model).await.unwrap();
    match auth {
        ResolvedRequestAuth::Ok { api_key, headers, env } => {
            assert_eq!(api_key.as_ref(), Some(&JsString::from("stored-key")));
            assert_eq!(headers, None);
            assert_eq!(env, None);
        }
        other => panic!("unexpected auth: {other:?}"),
    }
}

#[tokio::test]
async fn get_api_key_and_headers_preserves_the_missing_key_auth_header_error() {
    let dir = temp_dir("auth-header-missing");
    let path = dir.join("models.json");
    fs::write(
        &path,
        json!({"providers": {"custom-provider": {
            "baseUrl": "https://example.test/v1",
            "api": "openai-completions",
            "authHeader": true,
            "models": [{"id": "test-model"}]
        }}})
        .to_string(),
    )
    .unwrap();
    let registry = registry(storage_with(&[]), Some(path.display().to_string())).await;
    let model = registry.find("custom-provider", "test-model").unwrap();
    let auth = registry.get_api_key_and_headers(&model).await.unwrap();
    assert_eq!(
        auth.error(),
        Some(&JsString::from("No API key found for \"custom-provider\""))
    );
    fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn get_api_key_and_headers_reports_failed_auth_header_resolution() {
    let dir = temp_dir("auth-header-failure");
    let path = dir.join("models.json");
    fs::write(
        &path,
        json!({"providers": {"custom-provider": {
            "baseUrl": "https://example.test/v1",
            "api": "openai-completions",
            "apiKey": "!exit 1",
            "authHeader": true,
            "models": [{"id": "test-model"}]
        }}})
        .to_string(),
    )
    .unwrap();
    let registry = registry(storage_with(&[]), Some(path.display().to_string())).await;
    let model = registry.find("custom-provider", "test-model").unwrap();
    let auth = registry.get_api_key_and_headers(&model).await.unwrap();
    assert!(!auth.is_ok());
    assert!(
        auth.error()
            .unwrap()
            .contains("Failed to resolve API key for provider \"custom-provider\"")
    );
    fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn compatibility_auth_includes_static_model_headers() {
    let registry = registry(storage_with(&[]), None).await;
    let mut model = test_model("ghost");
    model.provider = "missing-provider".to_owned();
    model.headers = Some([("X-Static-Model".to_owned(), JsString::from("static-value"))].into());
    match registry.get_api_key_and_headers(&model).await.unwrap() {
        ResolvedRequestAuth::Ok { headers, .. } => {
            let headers = headers.unwrap();
            assert_eq!(
                headers.get("X-Static-Model"),
                Some(&Some(JsString::from("static-value".to_owned())))
            );
        }
        other => panic!("unexpected auth: {other:?}"),
    }
}

#[tokio::test]
async fn get_api_key_and_headers_resolves_configured_auth_once() {
    let dir = temp_dir("configured");
    let path = dir.join("models.json");
    fs::write(
        &path,
        json!({"providers": {"demo": {
            "baseUrl": "https://example.com/v1",
            "apiKey": "$REGISTRY_TEST_KEY",
            "headers": {"x-configured": "$REGISTRY_TEST_HEADER"},
            "models": [{"id": "demo-model", "api": "openai-completions"}]
        }}})
        .to_string(),
    )
    .unwrap();
    let registry = registry(storage_with(&[]), Some(path.display().to_string())).await;
    // The configured key references a missing env var, so auth is unconfigured.
    let model = registry.find("demo", "demo-model").unwrap();
    let auth = registry.get_api_key_and_headers(&model).await.unwrap();
    assert!(!auth.is_ok());
    fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn provider_display_names_resolve_registered_oauth_builtin_and_fallback() {
    let registry = registry(storage_with(&[]), None).await;
    assert_eq!(
        registry.get_provider_display_name("anthropic"),
        "Anthropic (Claude Pro/Max)"
    );
    assert_eq!(registry.get_provider_display_name("not-a-provider"), "not-a-provider");
    registry
        .register_provider(
            "extension-display",
            ProviderConfigInput {
                name: Some("Extension Display".into()),
                base_url: Some("https://example.test/v1".to_owned().into()),
                api_key: Some("key".to_owned().into()),
                api: Some("openai-completions".to_owned()),
                models: Some(vec![test_model("model").into()]),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(
        registry.get_provider_display_name("extension-display"),
        "Extension Display"
    );
}

#[tokio::test]
async fn provider_auth_status_reports_stored_and_configured_sources() {
    let dir = temp_dir("status");
    let path = dir.join("models.json");
    fs::write(
        &path,
        json!({"providers": {"demo": {
            "baseUrl": "https://example.com/v1",
            "apiKey": "literal-key",
            "models": [{"id": "demo-model", "api": "openai-completions"}]
        }}})
        .to_string(),
    )
    .unwrap();
    let registry = registry(
        storage_with(&[("anthropic", json!({"type": "api_key", "key": "stored-key"}))]),
        Some(path.display().to_string()),
    )
    .await;
    assert_eq!(
        registry.get_provider_auth_status("anthropic").source,
        Some("stored".into())
    );
    assert_eq!(
        registry.get_provider_auth_status("demo").source,
        Some("models_json_key".into())
    );
    fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn has_configured_auth_and_oauth_follow_the_runtime_snapshot() {
    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_millis() as f64;
    let registry = registry(
        storage_with(&[(
            "anthropic",
            json!({"type": "oauth", "access": "a", "refresh": "r", "expires": now + 3_600_000.0}),
        )]),
        None,
    )
    .await;
    let model = registry.find("anthropic", "claude-opus-4-8").unwrap();
    assert!(registry.has_configured_auth(&model).unwrap());
    assert!(registry.is_using_oauth(&model));
    let openai = registry.find("openai", "gpt-5.5").unwrap();
    assert!(!registry.has_configured_auth(&openai).unwrap());
}

#[tokio::test]
async fn refresh_reloads_custom_models_from_disk() {
    let dir = temp_dir("refresh");
    let path = dir.join("models.json");
    fs::write(
        &path,
        json!({"providers": {"anthropic": {"baseUrl": "https://first.example.com/v1"}}}).to_string(),
    )
    .unwrap();
    let registry = registry(storage_with(&[]), Some(path.display().to_string())).await;
    assert_eq!(
        registry.find("anthropic", "claude-opus-4-8").unwrap().base_url,
        "https://first.example.com/v1"
    );

    fs::write(
        &path,
        json!({"providers": {"anthropic": {"baseUrl": "https://second.example.com/v1"}}}).to_string(),
    )
    .unwrap();
    registry.refresh().unwrap();
    assert_eq!(
        registry.find("anthropic", "claude-opus-4-8").unwrap().base_url,
        "https://second.example.com/v1"
    );
    fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn get_api_key_for_provider_swallows_resolution_errors() {
    let registry = registry(storage_with(&[]), None).await;
    assert_eq!(registry.get_api_key_for_provider("unknown").await.unwrap(), None);
}

#[tokio::test]
async fn configured_pool_uses_restrictive_metadata_and_member_auth() {
    let dir = temp_dir("pool-metadata");
    let path = dir.join("models.json");
    fs::write(
        &path,
        json!({
            "providers": {},
            "pools": {"flash": ["anthropic/claude-opus-4-8", "openai/gpt-5.5"]}
        })
        .to_string(),
    )
    .unwrap();
    let registry = registry(
        storage_with(&[("anthropic", json!({"type": "api_key", "key": "anthropic-key"}))]),
        Some(path.display().to_string()),
    )
    .await;

    let pool = registry.find("pool", "flash").expect("configured pool model");
    assert_eq!(pool.name, "Pool flash");
    assert_eq!(pool.provider, "pool");
    assert_eq!(pool.api, "pool");
    let members = [
        registry.find("anthropic", "claude-opus-4-8").unwrap(),
        registry.find("openai", "gpt-5.5").unwrap(),
    ];
    assert_eq!(
        pool.context_window,
        members
            .iter()
            .map(|member| member.context_window)
            .fold(f64::INFINITY, f64::min)
    );
    assert_eq!(
        pool.max_tokens,
        members
            .iter()
            .map(|member| member.max_tokens)
            .fold(f64::INFINITY, f64::min)
    );
    assert!(registry.has_configured_auth(&pool).unwrap());
    assert!(registry.get_available().unwrap().contains(&pool));
    let member_message = AssistantMessage::empty("anthropic", "anthropic", "claude-opus-4-8", 1.0);
    assert!(registry.is_message_from_model(&member_message, &pool));
    assert!(!registry.is_message_from_model(&member_message, &registry.find("openai", "gpt-5.5").unwrap()));
    assert!(matches!(
        registry.get_api_key_and_headers(&pool).await.unwrap(),
        ResolvedRequestAuth::Ok { api_key: Some(key), .. } if key == "pool"
    ));
    fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn pool_stream_rotates_on_quota_before_output_and_uses_member_auth() {
    const API: &str = "pool-fixture-api";
    let dir = temp_dir("pool-stream");
    let path = dir.join("models.json");
    fs::write(
        &path,
        json!({
            "providers": {
                "pool-first": {
                    "api": API,
                    "baseUrl": "https://first.example.test/v1",
                    "apiKey": "first-member-key",
                    "models": [{"id": "first-model"}]
                },
                "pool-second": {
                    "api": API,
                    "baseUrl": "https://second.example.test/v1",
                    "apiKey": "second-member-key",
                    "models": [{"id": "second-model"}]
                }
            },
            "pools": {"flash": ["pool-first/first-model", "pool-second/second-model"]}
        })
        .to_string(),
    )
    .unwrap();
    let calls = Arc::new(Mutex::new(Vec::new()));
    let captured = Arc::clone(&calls);
    let registry = registry(storage_with(&[]), Some(path.display().to_string())).await;
    registry
        .register_provider(
            "pool-stream-fixture",
            ProviderConfigInput {
                api: Some(API.to_owned()),
                stream_simple: Some(Arc::new(move |model, _context, options| {
                    captured.lock().unwrap().push((
                        model.provider.clone(),
                        options
                            .as_ref()
                            .and_then(|options| options.stream.request.api_key.clone()),
                    ));
                    let mut message =
                        AssistantMessage::empty(model.api.clone(), model.provider.clone(), model.id.clone(), 1.0);
                    let (sender, stream) = create_assistant_message_event_stream();
                    sender.push(AssistantMessageEvent::Start {
                        partial: message.clone(),
                    });
                    if model.provider == "pool-first" {
                        message.stop_reason = StopReason::Error;
                        message.error_message = Some("insufficient_quota".into());
                        sender.push(AssistantMessageEvent::Error {
                            reason: ErrorReason::Error,
                            error: message,
                        });
                    } else {
                        sender.push(AssistantMessageEvent::Done {
                            reason: DoneReason::Stop,
                            message,
                        });
                    }
                    Ok(stream)
                })),
                ..Default::default()
            },
        )
        .unwrap();

    let pool = registry.find("pool", "flash").unwrap();
    let mut options = SimpleStreamOptions::default();
    options.stream.request.api_key = Some("pool-key-must-not-leak".into());
    let stream = pi_ai::compat::stream_simple(
        pool,
        Context {
            system_prompt: None,
            messages: Vec::new(),
            tools: None,
        },
        options,
    )
    .unwrap();
    let result = stream.result().await.unwrap();

    assert_eq!(result.provider, "pool-second");
    assert_eq!(result.model, "second-model");
    assert_eq!(
        *calls.lock().unwrap(),
        vec![
            ("pool-first".to_owned(), Some("first-member-key".into())),
            ("pool-second".to_owned(), Some("second-member-key".into()))
        ]
    );
    fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn partial_provider_registration_keeps_existing_api_key_and_models() {
    let registry = registry(storage_with(&[]), None).await;
    registry
        .register_provider(
            "partial-provider",
            ProviderConfigInput {
                base_url: Some("https://partial.example.test/v1".into()),
                api_key: Some("retained-key".into()),
                api: Some("openai-completions".to_owned()),
                models: Some(vec![test_model("partial-model").into()]),
                ..Default::default()
            },
        )
        .unwrap();
    registry
        .register_provider(
            "partial-provider",
            ProviderConfigInput {
                headers: Some([("x-proxy".to_owned(), "enabled".into())].into()),
                ..Default::default()
            },
        )
        .unwrap();

    let model = registry.find("partial-provider", "partial-model").unwrap();
    assert!(registry.get_available().unwrap().contains(&model));
    assert!(matches!(
        registry.get_api_key_and_headers(&model).await.unwrap(),
        ResolvedRequestAuth::Ok { api_key: Some(key), headers: Some(headers), .. }
            if key == "retained-key" && headers.get("x-proxy") == Some(&Some("enabled".into()))
    ));
}

#[tokio::test]
async fn stored_auth_entry_that_resolves_to_no_key_does_not_use_models_json_key() {
    let dir = temp_dir("credential-owns-provider");
    let path = dir.join("models.json");
    fs::write(
        &path,
        json!({"providers": {"credential-owner": {
            "api": "openai-completions",
            "baseUrl": "https://credential-owner.example.test/v1",
            "apiKey": "fallback-key",
            "models": [{"id": "credential-model"}]
        }}})
        .to_string(),
    )
    .unwrap();
    let registry = registry(
        storage_with(&[(
            "credential-owner",
            json!({"type": "api_key", "key": "$PI_TEST_UNSET_AUTH_OWNER_KEY"}),
        )]),
        Some(path.display().to_string()),
    )
    .await;
    let model = registry.find("credential-owner", "credential-model").unwrap();

    assert_eq!(
        registry.get_api_key_and_headers(&model).await.unwrap().error(),
        Some(&JsString::from(
            "Credential for \"credential-owner\" in auth.json resolved to no API key"
        ))
    );
    fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn disabled_provider_is_hidden_and_rejects_request_auth() {
    let dir = temp_dir("disabled-provider");
    let path = dir.join("models.json");
    let stored_auth = storage_with(&[("anthropic", json!({"type": "api_key", "key": "anthropic-key"}))]);
    let enabled = registry(Arc::clone(&stored_auth), Some(path.display().to_string())).await;
    let model = enabled.find("anthropic", "claude-opus-4-8").unwrap();
    fs::write(
        &path,
        json!({"providers": {"anthropic": {"disabled": true}}}).to_string(),
    )
    .unwrap();
    let disabled = registry(stored_auth, Some(path.display().to_string())).await;

    assert!(disabled.get_error().is_none());
    assert!(disabled.find("anthropic", "claude-opus-4-8").is_none());
    assert!(!disabled.has_configured_auth(&model).unwrap());
    assert_eq!(
        disabled.get_api_key_and_headers(&model).await.unwrap().error(),
        Some(&JsString::from("Provider \"anthropic\" is disabled in models.json"))
    );
    fs::remove_dir_all(dir).unwrap();
}
