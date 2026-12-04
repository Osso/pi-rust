//! Ports `packages/coding-agent/test/model-registry.test.ts` and
//! `model-registry-resolved-auth.test.ts` registry-facade cases.

#[path = "support/env_probe.rs"]
mod env_probe;
#[path = "support/oracle.rs"]
mod shared_oracle;

use indexmap::IndexMap;
use pi_js_compat::js_json;
use pi_js_compat::js_json::{JsString, JsValue};
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use pi_ai::request::SimpleStreamOptions;
use pi_ai::types::{
    AssistantContent, AssistantMessage, AssistantMessageEvent, Context, DoneReason, ErrorReason, Model, StopReason,
    TextContent,
};
use pi_ai::utils::event_stream::{AssistantMessageEventStream, StreamFailure, create_assistant_message_event_stream};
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

async fn registry_with_pool_members(
    label: &str,
    api: &str,
    members: &[(&str, &str, &str)],
) -> (PathBuf, ModelRegistry) {
    let dir = temp_dir(label);
    let path = dir.join("models.json");
    let mut providers = Map::new();
    let references: Vec<_> = members
        .iter()
        .map(|(provider, id, _)| format!("{provider}/{id}"))
        .collect();
    for (provider, id, api_key) in members {
        providers.insert(
            (*provider).to_owned(),
            json!({
                "api": api,
                "baseUrl": format!("https://{provider}.example.test/v1"),
                "apiKey": api_key,
                "models": [{"id": id}]
            }),
        );
    }
    fs::write(
        &path,
        json!({"providers": providers, "pools": {"flash": references}}).to_string(),
    )
    .unwrap();
    let registry = registry(storage_with(&[]), Some(path.display().to_string())).await;
    (dir, registry)
}

fn empty_context() -> Context {
    Context {
        system_prompt: None,
        messages: Vec::new(),
        tools: None,
    }
}

fn stream_pool(pool: Model, options: SimpleStreamOptions) -> AssistantMessageEventStream {
    pi_ai::compat::stream_simple(pool, empty_context(), options).unwrap()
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

fn catalog_refresh_snapshot(registry: &ModelRegistry, models: &[Model], lookups: &[(&str, &str)]) -> JsValue {
    let ids: Vec<_> = models.iter().map(|model| (&model.provider, &model.id)).collect();
    let found: Vec<_> = lookups
        .iter()
        .map(|&(provider, id)| registry.find(provider, id))
        .collect();
    js_json!({"error": registry.get_error(), "ids": ids, "found": found})
}

#[tokio::test]
async fn find_and_get_all_stay_in_sync_across_config_refresh() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("models.json");
    let oracle_path = dir.path().join("oracle-models.json");
    let initial_config = json!({
        "providers": {},
        "pools": {"flash": ["anthropic/claude-opus-4-8", "openai/gpt-5.5"]}
    });
    let next_config = json!({
        "providers": {"anthropic": {"disabledModels": ["claude-opus-4-8"]}},
        "pools": {"replacement": ["openai/gpt-5.5"]}
    });
    let lookups = [
        ("anthropic", "claude-opus-4-8"),
        ("openai", "gpt-5.5"),
        ("pool", "flash"),
        ("pool", "replacement"),
    ];
    fs::write(&path, initial_config.to_string()).unwrap();
    fs::write(&oracle_path, initial_config.to_string()).unwrap();
    let registry = registry(storage_with(&[]), Some(path.display().to_string())).await;
    let assert_lookups = |models: &[Model], visibility: [bool; 4]| {
        for ((provider, id), visible) in lookups.into_iter().zip(visibility) {
            let listed: Vec<_> = models
                .iter()
                .filter(|model| model.provider == provider && model.id == id)
                .collect();
            let found = registry.find(provider, id);
            assert_eq!(listed.len(), usize::from(visible), "{provider}/{id}");
            assert_eq!(listed.first().copied(), found.as_ref(), "{provider}/{id}");
        }
    };
    assert!(registry.get_error().is_none());
    let initial = registry.get_all();
    assert_lookups(&initial, [true, true, true, false]);
    let before = catalog_refresh_snapshot(&registry, &initial, &lookups);

    fs::write(&path, next_config.to_string()).unwrap();
    registry.refresh().unwrap();
    assert!(registry.get_error().is_none());
    let refreshed = registry.get_all();
    assert_lookups(&refreshed, [false, true, false, true]);
    let after = catalog_refresh_snapshot(&registry, &refreshed, &lookups);

    let mut expected = initial;
    expected.retain(|model| {
        let disabled_member = model.provider == "anthropic" && model.id == "claude-opus-4-8";
        model.provider != "pool" && !disabled_member
    });
    expected.push(registry.find("pool", "replacement").unwrap());
    assert_eq!(refreshed, expected);

    let mut oracle = shared_oracle::TsOracle::spawn(
        "model-registry-oracle.ts",
        "packages/coding-agent/src/core/model-registry.ts",
    );
    let frozen = oracle.request(&js_json!({
        "id": "pool-refresh",
        "operation": "pool_refresh",
        "modelsPath": oracle_path.to_str().unwrap(),
        "nextConfig": next_config,
        "lookups": lookups
    }));
    assert_eq!(frozen["ok"], JsValue::Bool(true), "{frozen:?}");
    assert_eq!(before, frozen["output"]["before"], "initial registry snapshot");
    assert_eq!(after, frozen["output"]["after"], "refreshed registry snapshot");
}

#[tokio::test]
async fn get_api_key_for_provider_swallows_resolution_errors() {
    let registry = registry(storage_with(&[]), None).await;
    assert_eq!(registry.get_api_key_for_provider("unknown").await.unwrap(), None);
}

#[tokio::test]
async fn configured_pool_resolves_first_duplicate_before_rejecting_nested_members() {
    const PROVIDER: &str = "duplicate-pool-member";
    const ID: &str = "duplicate-model";
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("models.json");
    fs::write(
        &path,
        json!({"providers": {}, "pools": {"flash": [format!("{PROVIDER}/{ID}")]}}).to_string(),
    )
    .unwrap();
    let registry = registry(storage_with(&[]), Some(path.display().to_string())).await;
    let ordinary = test_model(ID);
    let mut nested = ordinary.clone();
    nested.api = "pool".into();
    nested.max_tokens = 200.0;

    let register = |first: Model, second: Model| {
        let expected_apis = [first.api.clone(), second.api.clone()];
        registry
            .register_provider(
                PROVIDER,
                ProviderConfigInput {
                    base_url: Some("https://example.test/v1".into()),
                    api_key: Some("key".into()),
                    models: Some(vec![first.into(), second.into()]),
                    ..Default::default()
                },
            )
            .unwrap();
        let apis: Vec<_> = registry
            .get_all()
            .into_iter()
            .filter(|model| model.provider == PROVIDER && model.id == ID)
            .map(|model| model.api)
            .collect();
        assert_eq!(apis, expected_apis);
        assert_eq!(registry.find(PROVIDER, ID).unwrap().api, expected_apis[0]);
    };

    register(ordinary.clone(), nested.clone());
    assert_eq!(registry.get_error(), None);
    assert_eq!(registry.find("pool", "flash").unwrap().max_tokens, ordinary.max_tokens);

    // Frozen model-pool.ts finds the first matching identity, then excludes nested pools.
    register(nested, ordinary);
    assert_eq!(
        (
            registry.get_error().map(|error| error.to_utf8().unwrap()),
            registry.find("pool", "flash").map(|model| model.api)
        ),
        (
            Some("Pool \"flash\": no members resolve in the model registry.".to_owned()),
            None
        ),
    );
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
    let wire = serde_json::to_value(&pool).unwrap();
    let keys: Vec<&str> = wire.as_object().unwrap().keys().map(String::as_str).collect();
    assert_eq!(
        keys,
        [
            "provider",
            "id",
            "name",
            "api",
            "baseUrl",
            "contextWindow",
            "maxTokens",
            "input",
            "reasoning",
            "thinkingLevelMap",
            "cost"
        ]
    );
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
    let common_input = members[0]
        .input
        .iter()
        .copied()
        .filter(|modality| members.iter().all(|member| member.input.contains(modality)))
        .collect::<Vec<_>>();
    assert_eq!(pool.input, common_input);
    assert_eq!(pool.reasoning, members.iter().all(|member| member.reasoning));
    assert_eq!(pool.cost.rates, members[0].cost.rates);
    assert_eq!(pool.cost.properties, members[0].cost.properties);
    let member_levels = members
        .iter()
        .map(pi_ai::models::get_supported_thinking_levels)
        .collect::<Vec<_>>();
    let common_levels = member_levels[0]
        .iter()
        .copied()
        .filter(|level| member_levels.iter().all(|supported| supported.contains(level)))
        .collect::<Vec<_>>();
    assert_eq!(pi_ai::models::get_supported_thinking_levels(&pool), common_levels);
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

#[test]
fn pool_stream_cases_run_in_isolated_processes() {
    for test_name in [
        "pool_stream_rotates_on_quota_and_rate_limit_then_skips_cooling_members",
        "pool_stream_keeps_in_flight_members_across_same_name_refresh",
        "pool_stream_returns_the_earliest_retry_after_when_all_members_are_rate_limited",
        "pool_stream_preserves_zero_retry_after_when_a_rate_limit_expires_during_quota_fallback",
        "pool_stream_preserves_zero_retry_after_when_a_skipped_rate_limit_expires_during_quota_fallback",
        "pool_stream_rotates_when_requested_retry_delay_exceeds_the_cap",
        "pool_stream_does_not_rotate_after_partial_output",
        "pool_stream_reports_a_member_that_ends_without_a_final_event",
        "pool_stream_abort_reports_the_active_member_and_stops_fallback",
        "pool_stream_callback_failure_keeps_active_member_identity",
        "pool_stream_event_failure_keeps_member_identity",
        "pool_stream_rejects_models_not_owned_by_registry",
        "pool_stream_without_runtime_returns_a_clear_error",
        "pool_without_authenticated_members_returns_a_clear_error",
        "pool_stream_skips_a_member_whose_auth_resolution_fails",
        "pool_stream_passes_caller_supplied_empty_headers_and_env_to_the_member",
    ] {
        let _output = env_probe::run_probe(test_name, &[]);
    }
}

#[tokio::test]
#[ignore = "child process probe"]
async fn pool_stream_rotates_on_quota_and_rate_limit_then_skips_cooling_members() {
    if !env_probe::in_probe() {
        return;
    }
    const API: &str = "pool-rotation-fixture-api";
    let (dir, registry) = registry_with_pool_members(
        "pool-rotation",
        API,
        &[
            ("pool-first", "first-model", "first-member-key"),
            ("pool-second", "second-model", "second-member-key"),
            ("pool-third", "third-model", "third-member-key"),
        ],
    )
    .await;
    let calls = Arc::new(Mutex::new(Vec::new()));
    register_pool_rotation_provider(&registry, API, &calls);
    let pool = registry.find("pool", "flash").unwrap();
    let mut options = SimpleStreamOptions::default();
    options.stream.request.api_key = Some("pool-key-must-not-leak".into());
    let stream = pi_ai::compat::stream_simple(
        pool.clone(),
        Context {
            system_prompt: None,
            messages: Vec::new(),
            tools: None,
        },
        options,
    )
    .unwrap();
    let result = stream.result().await.unwrap();
    assert_eq!(result.provider, "pool-third");
    assert_eq!(result.model, "third-model");

    let next_stream = pi_ai::compat::stream_simple(
        pool.clone(),
        Context {
            system_prompt: None,
            messages: Vec::new(),
            tools: None,
        },
        SimpleStreamOptions::default(),
    )
    .unwrap();
    let next_result = next_stream.result().await.unwrap();
    assert_eq!(next_result.provider, "pool-third");

    registry.refresh().unwrap();
    let refreshed_result = stream_pool(pool.clone(), SimpleStreamOptions::default())
        .result()
        .await
        .unwrap();
    assert_eq!(refreshed_result.provider, "pool-third");

    tokio::time::sleep(std::time::Duration::from_millis(2_100)).await;
    let expired_result = stream_pool(pool, SimpleStreamOptions::default())
        .result()
        .await
        .unwrap();
    assert_eq!(expired_result.provider, "pool-third");
    // Both failures requested the same short delay, but only the throughput cooldown expires.
    assert_eq!(
        *calls.lock().unwrap(),
        vec![
            ("pool-first".to_owned(), Some("first-member-key".into())),
            ("pool-second".to_owned(), Some("second-member-key".into())),
            ("pool-third".to_owned(), Some("third-member-key".into())),
            ("pool-third".to_owned(), Some("third-member-key".into())),
            ("pool-third".to_owned(), Some("third-member-key".into())),
            ("pool-second".to_owned(), Some("second-member-key".into())),
            ("pool-third".to_owned(), Some("third-member-key".into())),
        ]
    );
    fs::remove_dir_all(dir).unwrap();
}

fn pool_refresh_config(api: &str) -> Value {
    json!({
        "providers": {
            "pool-first": {"api": api, "baseUrl": "https://first.example.test/v1", "apiKey": "first-key", "models": [{"id": "first-model"}]},
            "pool-second": {"api": api, "baseUrl": "https://second.example.test/v1", "apiKey": "second-key", "models": [{"id": "second-model"}]},
            "pool-new": {"api": api, "baseUrl": "https://new.example.test/v1", "apiKey": "new-key", "models": [{"id": "new-model"}]}
        },
        "pools": {"flash": ["pool-first/first-model", "pool-second/second-model"]}
    })
}

#[tokio::test]
#[ignore = "child process probe"]
async fn pool_stream_keeps_in_flight_members_across_same_name_refresh() {
    if !env_probe::in_probe() {
        return;
    }
    use tokio::sync::oneshot;
    use tokio::time::timeout;

    const API: &str = "pool-refresh-fixture-api";
    const LIMIT: Duration = Duration::from_secs(10);
    const SECOND_ERROR: &str = "original second member rate limit exceeded";
    const SECOND_RETRY_AFTER_MS: f64 = 37_123.0;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("models.json");
    let mut config = pool_refresh_config(API);
    fs::write(&path, config.to_string()).unwrap();
    let registry = registry(storage_with(&[]), Some(path.display().to_string())).await;
    let calls = Arc::new(Mutex::new(Vec::new()));
    let captured = Arc::clone(&calls);
    let (started_sender, started_receiver) = oneshot::channel();
    let (release_sender, release_receiver) = oneshot::channel();
    let gate = Mutex::new(Some((started_sender, release_receiver)));
    registry
        .register_provider(
            "pool-refresh-fixture",
            ProviderConfigInput {
                api: Some(API.to_owned()),
                stream_simple: Some(Arc::new(move |model, _context, _options| {
                    captured.lock().unwrap().push(model.provider.clone());
                    let mut message =
                        AssistantMessage::empty(model.api.clone(), model.provider.clone(), model.id.clone(), 1.0);
                    let (sender, stream) = create_assistant_message_event_stream();
                    if model.provider == "pool-first" {
                        let (started, release) = gate.lock().unwrap().take().expect("first attempt only");
                        tokio::spawn(async move {
                            started.send(()).unwrap();
                            release.await.unwrap();
                            message.stop_reason = StopReason::Error;
                            message.error_message = Some("insufficient_quota".into());
                            sender.push(AssistantMessageEvent::Error {
                                reason: ErrorReason::Error,
                                error: message,
                            });
                        });
                    } else if model.provider == "pool-second" {
                        message.stop_reason = StopReason::Error;
                        message.error_message = Some(SECOND_ERROR.into());
                        message.retry_after_ms = Some(SECOND_RETRY_AFTER_MS);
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

    let in_flight = stream_pool(registry.find("pool", "flash").unwrap(), SimpleStreamOptions::default());
    timeout(LIMIT, started_receiver)
        .await
        .expect("first member started")
        .unwrap();
    assert_eq!(*calls.lock().unwrap(), vec!["pool-first"]);

    config["pools"]["flash"] = json!(["pool-new/new-model"]);
    fs::write(&path, config.to_string()).unwrap();
    registry.refresh().unwrap();
    assert!(registry.get_error().is_none());
    release_sender.send(()).unwrap();

    let original = timeout(LIMIT, in_flight.result())
        .await
        .expect("original request completed")
        .unwrap();
    // The original members are cooling down, but the refreshed pool has no cooldown.
    // Its final retry summary must not replace the second member's error.
    let mut expected = AssistantMessage::empty(API, "pool-second", "second-model", 1.0);
    expected.stop_reason = StopReason::Error;
    expected.error_message = Some(SECOND_ERROR.into());
    expected.retry_after_ms = Some(SECOND_RETRY_AFTER_MS);
    assert_eq!(original, expected);
    assert_eq!(*calls.lock().unwrap(), vec!["pool-first", "pool-second"]);

    let next = stream_pool(registry.find("pool", "flash").unwrap(), SimpleStreamOptions::default());
    let refreshed = timeout(LIMIT, next.result())
        .await
        .expect("refreshed request completed")
        .unwrap();
    assert_eq!(
        (
            refreshed.provider.as_str(),
            refreshed.model.as_str(),
            refreshed.stop_reason
        ),
        ("pool-new", "new-model", StopReason::Stop)
    );
    assert_eq!(*calls.lock().unwrap(), vec!["pool-first", "pool-second", "pool-new"]);
}

/// Frozen model-pool.ts:118-124 spreads into a new object when either side supplied one, so a
/// caller's empty `headers`/`env` reach the member stream as empty maps.
#[tokio::test]
#[ignore = "child process probe"]
async fn pool_stream_passes_caller_supplied_empty_headers_and_env_to_the_member() {
    if !env_probe::in_probe() {
        return;
    }
    const API: &str = "pool-empty-maps-fixture-api";
    let (dir, registry) = registry_with_pool_members(
        "pool-empty-maps",
        API,
        &[("pool-third", "third-model", "third-member-key")],
    )
    .await;
    let seen = Arc::new(Mutex::new(Vec::new()));
    let captured = Arc::clone(&seen);
    registry
        .register_provider(
            "pool-empty-maps-fixture",
            ProviderConfigInput {
                api: Some(API.to_owned()),
                stream_simple: Some(Arc::new(move |model, _context, options| {
                    let request = &options.as_ref().expect("member options").stream.request;
                    captured.lock().unwrap().push((
                        request.headers.as_ref().map(IndexMap::len),
                        request.env.as_ref().map(IndexMap::len),
                    ));
                    let message =
                        AssistantMessage::empty(model.api.clone(), model.provider.clone(), model.id.clone(), 1.0);
                    let (sender, stream) = create_assistant_message_event_stream();
                    sender.push(AssistantMessageEvent::Done {
                        reason: DoneReason::Stop,
                        message,
                    });
                    Ok(stream)
                })),
                ..Default::default()
            },
        )
        .unwrap();
    let mut options = SimpleStreamOptions::default();
    options.stream.request.headers = Some(IndexMap::new());
    options.stream.request.env = Some(IndexMap::new());

    stream_pool(registry.find("pool", "flash").unwrap(), options)
        .result()
        .await
        .unwrap();

    assert_eq!(*seen.lock().unwrap(), vec![(Some(0), Some(0))]);
    fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
#[ignore = "child process probe"]
async fn pool_stream_skips_a_member_whose_auth_resolution_fails() {
    if !env_probe::in_probe() {
        return;
    }
    const API: &str = "pool-auth-failure-fixture-api";
    let (dir, registry) = registry_with_pool_members(
        "pool-auth-failure",
        API,
        &[
            ("pool-broken", "broken-model", "!false"),
            ("pool-third", "third-model", "third-member-key"),
        ],
    )
    .await;
    let calls = Arc::new(Mutex::new(Vec::new()));
    register_pool_rotation_provider(&registry, API, &calls);
    let pool = registry.find("pool", "flash").unwrap();
    let result = stream_pool(pool, SimpleStreamOptions::default())
        .result()
        .await
        .unwrap();
    assert_eq!(
        (result.provider.as_str(), result.stop_reason),
        ("pool-third", StopReason::Stop)
    );
    assert_eq!(
        *calls.lock().unwrap(),
        vec![("pool-third".to_owned(), Some("third-member-key".into()))]
    );
    fs::remove_dir_all(dir).unwrap();
}

type PoolProviderCalls = Arc<Mutex<Vec<(String, Option<JsString>)>>>;

fn register_pool_rotation_provider(registry: &ModelRegistry, api: &str, calls: &PoolProviderCalls) {
    const RETRY_AFTER_MS: f64 = 2_000.0;
    let captured = Arc::clone(calls);
    registry
        .register_provider(
            "pool-rotation-fixture",
            ProviderConfigInput {
                api: Some(api.to_owned()),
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
                    match model.provider.as_str() {
                        "pool-first" => {
                            message.stop_reason = StopReason::Error;
                            message.error_message = Some("429 insufficient_quota".into());
                            message.retry_after_ms = Some(RETRY_AFTER_MS);
                            sender.push(AssistantMessageEvent::Error {
                                reason: ErrorReason::Error,
                                error: message,
                            });
                        }
                        "pool-second" => {
                            message.stop_reason = StopReason::Error;
                            message.error_message = Some("Request too large on tokens per min".into());
                            message.retry_after_ms = Some(RETRY_AFTER_MS);
                            sender.push(AssistantMessageEvent::Error {
                                reason: ErrorReason::Error,
                                error: message,
                            });
                        }
                        _ => sender.push(AssistantMessageEvent::Done {
                            reason: DoneReason::Stop,
                            message,
                        }),
                    }
                    Ok(stream)
                })),
                ..Default::default()
            },
        )
        .unwrap();
}

#[tokio::test]
#[ignore = "child process probe"]
async fn pool_stream_returns_the_earliest_retry_after_when_all_members_are_rate_limited() {
    if !env_probe::in_probe() {
        return;
    }
    const API: &str = "pool-all-rate-limited-api";
    let (dir, registry) = registry_with_pool_members(
        "pool-all-rate-limited",
        API,
        &[
            ("pool-first", "first-model", "first-key"),
            ("pool-second", "second-model", "second-key"),
        ],
    )
    .await;
    let calls = Arc::new(Mutex::new(Vec::new()));
    let captured = Arc::clone(&calls);
    registry
        .register_provider(
            "pool-all-rate-limited-fixture",
            ProviderConfigInput {
                api: Some(API.to_owned()),
                stream_simple: Some(Arc::new(move |model, _context, _options| {
                    captured.lock().unwrap().push(model.provider.clone());
                    let mut message =
                        AssistantMessage::empty(model.api.clone(), model.provider.clone(), model.id.clone(), 1.0);
                    message.stop_reason = StopReason::Error;
                    let (reason, delay) = if model.provider == "pool-first" {
                        ("rate limit exceeded by first member", 20_000.0)
                    } else {
                        ("rate limit exceeded by second member", 40_000.0)
                    };
                    message.error_message = Some(reason.into());
                    message.retry_after_ms = Some(delay);
                    let (sender, stream) = create_assistant_message_event_stream();
                    sender.push(AssistantMessageEvent::Error {
                        reason: ErrorReason::Error,
                        error: message,
                    });
                    Ok(stream)
                })),
                ..Default::default()
            },
        )
        .unwrap();

    let pool = registry.find("pool", "flash").unwrap();
    let first = stream_pool(pool.clone(), SimpleStreamOptions::default())
        .result()
        .await
        .unwrap();
    assert_eq!(
        first.provider,
        "pool",
        "message={:?}, calls={:?}",
        first.error_message,
        *calls.lock().unwrap()
    );
    let first_wait = first.retry_after_ms.unwrap();
    assert!(first_wait > 0.0 && first_wait <= 20_000.0);
    // Frozen subtracts integer Date.now() values.
    assert_eq!(first_wait.fract(), 0.0);
    assert_eq!(
        first.error_message,
        Some(JsString::from(format!(
            "Pool \"flash\": every member is rate limited or out of quota; the next frees in {}s. Last error: rate limit exceeded by second member",
            (first_wait / 1000.0).ceil()
        )))
    );

    let next = stream_pool(pool, SimpleStreamOptions::default())
        .result()
        .await
        .unwrap();
    assert_eq!(next.provider, "pool");
    let next_wait = next.retry_after_ms.unwrap();
    assert!(next_wait > 0.0 && next_wait <= first_wait);
    assert_eq!(
        next.error_message,
        Some(JsString::from(format!(
            "Pool \"flash\": every member is rate limited or out of quota; the next frees in {}s.",
            (next_wait / 1000.0).ceil()
        )))
    );
    assert_eq!(*calls.lock().unwrap(), vec!["pool-first", "pool-second"]);
    fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
#[ignore = "child process probe"]
async fn pool_stream_preserves_zero_retry_after_when_a_rate_limit_expires_during_quota_fallback() {
    if !env_probe::in_probe() {
        return;
    }
    const API: &str = "pool-expired-rate-limit-api";
    const RATE_LIMIT_RETRY_DELAY_MS: f64 = 500.0;
    const LATER_MEMBER_DELAY: Duration = Duration::from_millis(700);
    let (dir, registry) = registry_with_pool_members(
        "pool-expired-rate-limit",
        API,
        &[
            ("pool-first", "first-model", "first-key"),
            ("pool-second", "second-model", "second-key"),
        ],
    )
    .await;
    let calls = Arc::new(Mutex::new(Vec::new()));
    let captured = Arc::clone(&calls);
    registry
        .register_provider(
            "pool-expired-rate-limit-fixture",
            ProviderConfigInput {
                api: Some(API.to_owned()),
                stream_simple: Some(Arc::new(move |model, _context, _options| {
                    let call = {
                        let mut calls = captured.lock().unwrap();
                        calls.push(model.provider.clone());
                        calls.len()
                    };
                    let mut message =
                        AssistantMessage::empty(model.api.clone(), model.provider.clone(), model.id.clone(), 1.0);
                    let (sender, stream) = create_assistant_message_event_stream();
                    if model.provider == "pool-first" && call == 1 {
                        message.stop_reason = StopReason::Error;
                        message.error_message = Some("rate limit exceeded".into());
                        message.retry_after_ms = Some(RATE_LIMIT_RETRY_DELAY_MS);
                        sender.push(AssistantMessageEvent::Error {
                            reason: ErrorReason::Error,
                            error: message,
                        });
                    } else if model.provider == "pool-second" {
                        message.stop_reason = StopReason::Error;
                        message.error_message = Some("insufficient_quota".into());
                        let event = AssistantMessageEvent::Error {
                            reason: ErrorReason::Error,
                            error: message,
                        };
                        tokio::spawn(async move {
                            tokio::time::sleep(LATER_MEMBER_DELAY).await;
                            sender.push(event);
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
    let error = stream_pool(pool.clone(), SimpleStreamOptions::default())
        .result()
        .await
        .unwrap();
    assert_eq!(error.provider, "pool");
    assert_eq!(error.retry_after_ms, Some(0.0));
    assert_eq!(
        error.error_message,
        Some(JsString::from(
            "Pool \"flash\": every member is rate limited or out of quota; the next frees in 0s. Last error: rate limit exceeded"
        ))
    );
    assert!(pi_ai::utils::retry::is_retryable_assistant_error(&error));

    let recovery = stream_pool(pool, SimpleStreamOptions::default())
        .result()
        .await
        .unwrap();
    assert_eq!(recovery.provider, "pool-first");
    assert_eq!(*calls.lock().unwrap(), vec!["pool-first", "pool-second", "pool-first"]);
    fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
#[ignore = "child process probe"]
async fn pool_stream_preserves_zero_retry_after_when_a_skipped_rate_limit_expires_during_quota_fallback() {
    if !env_probe::in_probe() {
        return;
    }
    const API: &str = "pool-skipped-expired-rate-limit-api";
    const RATE_LIMIT_RETRY_DELAY_MS: f64 = 500.0;
    const LATER_MEMBER_DELAY: Duration = Duration::from_millis(700);
    let (dir, registry) = registry_with_pool_members(
        "pool-skipped-expired-rate-limit",
        API,
        &[
            ("pool-first", "first-model", "first-key"),
            ("pool-second", "second-model", "second-key"),
        ],
    )
    .await;
    let calls = Arc::new(Mutex::new(Vec::new()));
    let captured = Arc::clone(&calls);
    registry
        .register_provider(
            "pool-skipped-expired-rate-limit-fixture",
            ProviderConfigInput {
                api: Some(API.to_owned()),
                stream_simple: Some(Arc::new(move |model, _context, _options| {
                    let call = {
                        let mut calls = captured.lock().unwrap();
                        calls.push(model.provider.clone());
                        calls.len()
                    };
                    let mut message =
                        AssistantMessage::empty(model.api.clone(), model.provider.clone(), model.id.clone(), 1.0);
                    let (sender, stream) = create_assistant_message_event_stream();
                    if call == 1 {
                        message.stop_reason = StopReason::Error;
                        message.error_message = Some("rate limit exceeded".into());
                        message.retry_after_ms = Some(RATE_LIMIT_RETRY_DELAY_MS);
                        sender.push(AssistantMessageEvent::Error {
                            reason: ErrorReason::Error,
                            error: message,
                        });
                    } else if call == 3 {
                        message.stop_reason = StopReason::Error;
                        message.error_message = Some("insufficient_quota".into());
                        let event = AssistantMessageEvent::Error {
                            reason: ErrorReason::Error,
                            error: message,
                        };
                        tokio::spawn(async move {
                            tokio::time::sleep(LATER_MEMBER_DELAY).await;
                            sender.push(event);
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
    let first = stream_pool(pool.clone(), SimpleStreamOptions::default())
        .result()
        .await
        .unwrap();
    assert_eq!(first.provider, "pool-second");

    let error = stream_pool(pool.clone(), SimpleStreamOptions::default())
        .result()
        .await
        .unwrap();
    assert_eq!(error.provider, "pool");
    assert_eq!(error.retry_after_ms, Some(0.0));
    assert_eq!(
        error.error_message,
        Some(JsString::from(
            "Pool \"flash\": every member is rate limited or out of quota; the next frees in 0s."
        ))
    );
    assert!(pi_ai::utils::retry::is_retryable_assistant_error(&error));

    let recovery = stream_pool(pool, SimpleStreamOptions::default())
        .result()
        .await
        .unwrap();
    assert_eq!(recovery.provider, "pool-first");
    assert_eq!(
        *calls.lock().unwrap(),
        vec!["pool-first", "pool-second", "pool-second", "pool-first"]
    );
    fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
#[ignore = "child process probe"]
async fn pool_stream_rotates_when_requested_retry_delay_exceeds_the_cap() {
    if !env_probe::in_probe() {
        return;
    }
    const API: &str = "pool-retry-cap-api";
    let (dir, registry) = registry_with_pool_members(
        "pool-retry-cap",
        API,
        &[
            ("pool-first", "first-model", "first-key"),
            ("pool-second", "second-model", "second-key"),
        ],
    )
    .await;
    let calls = Arc::new(Mutex::new(Vec::new()));
    let captured = Arc::clone(&calls);
    registry
        .register_provider(
            "pool-retry-cap-fixture",
            ProviderConfigInput {
                api: Some(API.to_owned()),
                stream_simple: Some(Arc::new(move |model, _context, _options| {
                    captured.lock().unwrap().push(model.provider.clone());
                    let mut message =
                        AssistantMessage::empty(model.api.clone(), model.provider.clone(), model.id.clone(), 1.0);
                    let (sender, stream) = create_assistant_message_event_stream();
                    if model.provider == "pool-first" {
                        message.stop_reason = StopReason::Error;
                        message.error_message = Some("temporary failure".into());
                        message.retry_after_ms = Some(1_001.0);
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
    options.stream.request.max_retry_delay_ms = Some(1_000.0);
    let first = stream_pool(pool.clone(), options.clone()).result().await.unwrap();
    assert_eq!(first.provider, "pool-second");
    let next = stream_pool(pool, options).result().await.unwrap();
    assert_eq!(next.provider, "pool-second");
    assert_eq!(*calls.lock().unwrap(), vec!["pool-first", "pool-second", "pool-second"]);
    fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
#[ignore = "child process probe"]
async fn pool_stream_does_not_rotate_after_partial_output() {
    if !env_probe::in_probe() {
        return;
    }
    const API: &str = "pool-partial-output-api";
    let (dir, registry) = registry_with_pool_members(
        "pool-partial-output",
        API,
        &[
            ("pool-first", "first-model", "first-key"),
            ("pool-second", "second-model", "second-key"),
        ],
    )
    .await;
    let calls = Arc::new(Mutex::new(Vec::new()));
    let captured = Arc::clone(&calls);
    registry
        .register_provider(
            "pool-partial-output-fixture",
            ProviderConfigInput {
                api: Some(API.to_owned()),
                stream_simple: Some(Arc::new(move |model, _context, _options| {
                    captured.lock().unwrap().push(model.provider.clone());
                    let mut message =
                        AssistantMessage::empty(model.api.clone(), model.provider.clone(), model.id.clone(), 1.0);
                    let (sender, stream) = create_assistant_message_event_stream();
                    sender.push(AssistantMessageEvent::Start {
                        partial: message.clone(),
                    });
                    if model.provider == "pool-first" {
                        message.content = vec![AssistantContent::Text(TextContent::new(""))];
                        sender.push(AssistantMessageEvent::TextStart {
                            content_index: 0,
                            partial: message.clone(),
                        });
                        message.content = vec![AssistantContent::Text(TextContent::new("visible output"))];
                        sender.push(AssistantMessageEvent::TextDelta {
                            content_index: 0,
                            delta: "visible output".into(),
                            partial: message.clone(),
                        });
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

    let mut stream = stream_pool(registry.find("pool", "flash").unwrap(), SimpleStreamOptions::default());
    let mut events = Vec::new();
    while let Some(event) = stream.next().await {
        events.push(event.unwrap());
    }
    let result = stream.result().await.unwrap();
    let start = AssistantMessage::empty(API, "pool-first", "first-model", 1.0);
    let mut text_start = start.clone();
    text_start.content = vec![AssistantContent::Text(TextContent::new(""))];
    let mut text_delta = text_start.clone();
    text_delta.content = vec![AssistantContent::Text(TextContent::new("visible output"))];
    let mut error = text_delta.clone();
    error.stop_reason = StopReason::Error;
    error.error_message = Some("insufficient_quota".into());
    assert_eq!(
        events,
        vec![
            AssistantMessageEvent::Start { partial: start },
            AssistantMessageEvent::TextStart {
                content_index: 0,
                partial: text_start,
            },
            AssistantMessageEvent::TextDelta {
                content_index: 0,
                delta: "visible output".into(),
                partial: text_delta,
            },
            AssistantMessageEvent::Error {
                reason: ErrorReason::Error,
                error: error.clone(),
            },
        ]
    );
    assert_eq!(result, error);
    assert_eq!(*calls.lock().unwrap(), vec!["pool-first"]);
    fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
#[ignore = "child process probe"]
async fn pool_stream_reports_a_member_that_ends_without_a_final_event() {
    if !env_probe::in_probe() {
        return;
    }
    const API: &str = "pool-missing-final-api";
    let (dir, registry) = registry_with_pool_members(
        "pool-missing-final",
        API,
        &[
            ("pool-first", "first-model", "first-key"),
            ("pool-second", "second-model", "second-key"),
        ],
    )
    .await;
    let calls = Arc::new(Mutex::new(Vec::new()));
    let captured = Arc::clone(&calls);
    registry
        .register_provider(
            "pool-missing-final-fixture",
            ProviderConfigInput {
                api: Some(API.to_owned()),
                stream_simple: Some(Arc::new(move |model, _context, _options| {
                    captured.lock().unwrap().push(model.provider.clone());
                    let message =
                        AssistantMessage::empty(model.api.clone(), model.provider.clone(), model.id.clone(), 1.0);
                    let (sender, stream) = create_assistant_message_event_stream();
                    if model.provider == "pool-first" {
                        sender.push(AssistantMessageEvent::Start { partial: message });
                        sender.end(None);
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

    let mut stream = stream_pool(registry.find("pool", "flash").unwrap(), SimpleStreamOptions::default());
    let mut events = Vec::new();
    while let Some(event) = stream.next().await {
        events.push(event.unwrap());
    }
    let result = stream.result().await.unwrap();
    assert!(result.timestamp.is_finite() && result.timestamp > 1.0);
    let start = AssistantMessage::empty(API, "pool-first", "first-model", 1.0);
    let mut error = AssistantMessage::empty(API, "pool-first", "first-model", result.timestamp);
    error.stop_reason = StopReason::Error;
    error.error_message = Some("pool-first/first-model: provider stream ended without a final event.".into());
    assert_eq!(
        events,
        vec![
            AssistantMessageEvent::Start { partial: start },
            AssistantMessageEvent::Error {
                reason: ErrorReason::Error,
                error: error.clone(),
            },
        ]
    );
    assert_eq!(result, error);
    assert_eq!(*calls.lock().unwrap(), vec!["pool-first"]);
    fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
#[ignore = "child process probe"]
async fn pool_stream_abort_reports_the_active_member_and_stops_fallback() {
    if !env_probe::in_probe() {
        return;
    }
    use pi_js_compat::abort::AbortController;
    use tokio::sync::oneshot;

    const API: &str = "pool-abort-api";
    let (dir, registry) = registry_with_pool_members(
        "pool-abort",
        API,
        &[
            ("pool-first", "first-model", "first-key"),
            ("pool-second", "second-model", "second-key"),
        ],
    )
    .await;
    let calls = Arc::new(Mutex::new(Vec::new()));
    let captured = Arc::clone(&calls);
    let (started_sender, started_receiver) = oneshot::channel();
    let started_sender = Arc::new(Mutex::new(Some(started_sender)));
    let notify_started = Arc::clone(&started_sender);
    registry
        .register_provider(
            "pool-abort-fixture",
            ProviderConfigInput {
                api: Some(API.to_owned()),
                stream_simple: Some(Arc::new(move |model, _context, _options| {
                    captured.lock().unwrap().push(model.provider.clone());
                    let message =
                        AssistantMessage::empty(model.api.clone(), model.provider.clone(), model.id.clone(), 1.0);
                    let (sender, stream) = create_assistant_message_event_stream();
                    sender.push(AssistantMessageEvent::Start {
                        partial: message.clone(),
                    });
                    if model.provider == "pool-first" {
                        if let Some(started) = notify_started.lock().unwrap().take() {
                            let _ = started.send(());
                        }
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

    let controller = AbortController::new();
    let mut options = SimpleStreamOptions::default();
    options.stream.request.signal = Some(controller.signal());
    let mut stream = stream_pool(registry.find("pool", "flash").unwrap(), options);
    started_receiver.await.unwrap();
    controller.abort(None);
    while let Some(event) = stream.next().await {
        let _ = event.unwrap();
    }
    let result = stream.result().await.unwrap();
    assert_eq!(result.provider, "pool-first");
    assert_eq!(result.stop_reason, StopReason::Aborted);
    assert_eq!(result.error_message.as_ref(), Some(&JsString::from("Request aborted")));
    assert_eq!(*calls.lock().unwrap(), vec!["pool-first"]);
    fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
#[ignore = "child process probe"]
async fn pool_stream_callback_failure_keeps_active_member_identity() {
    if !env_probe::in_probe() {
        return;
    }
    const API: &str = "pool-callback-failure-api";
    let (dir, registry) = registry_with_pool_members(
        "pool-callback-failure",
        API,
        &[
            ("pool-first", "first-model", "first-key"),
            ("pool-second", "second-model", "second-key"),
        ],
    )
    .await;
    let calls = Arc::new(Mutex::new(Vec::new()));
    let captured = Arc::clone(&calls);
    registry
        .register_provider(
            "pool-callback-failure-fixture",
            ProviderConfigInput {
                api: Some(API.to_owned()),
                stream_simple: Some(Arc::new(move |model, _context, _options| {
                    captured.lock().unwrap().push(model.provider.clone());
                    if model.provider == "pool-first" {
                        return Err(pi_ai::request::CallbackError::new("fixture callback failure"));
                    }
                    let message =
                        AssistantMessage::empty(model.api.clone(), model.provider.clone(), model.id.clone(), 1.0);
                    let (sender, stream) = create_assistant_message_event_stream();
                    sender.push(AssistantMessageEvent::Done {
                        reason: DoneReason::Stop,
                        message,
                    });
                    Ok(stream)
                })),
                ..Default::default()
            },
        )
        .unwrap();

    let result = stream_pool(registry.find("pool", "flash").unwrap(), SimpleStreamOptions::default())
        .result()
        .await
        .unwrap();
    assert_eq!(result.provider, "pool-first");
    assert_eq!(
        result.error_message.as_ref(),
        Some(&JsString::from("fixture callback failure"))
    );
    assert_eq!(*calls.lock().unwrap(), vec!["pool-first"]);
    fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
#[ignore = "child process probe"]
async fn pool_stream_event_failure_keeps_member_identity() {
    if !env_probe::in_probe() {
        return;
    }
    const API: &str = "pool-event-failure-api";
    let (dir, registry) = registry_with_pool_members(
        "pool-event-failure",
        API,
        &[
            ("pool-first", "first-model", "first-key"),
            ("pool-second", "second-model", "second-key"),
        ],
    )
    .await;
    let calls = Arc::new(Mutex::new(Vec::new()));
    let captured = Arc::clone(&calls);
    registry
        .register_provider(
            "pool-event-failure-fixture",
            ProviderConfigInput {
                api: Some(API.to_owned()),
                stream_simple: Some(Arc::new(move |model, _context, _options| {
                    captured.lock().unwrap().push(model.provider.clone());
                    let (sender, stream) = create_assistant_message_event_stream();
                    if model.provider == "pool-first" {
                        sender.fail(StreamFailure::new("fixture stream failure"));
                    } else {
                        let message =
                            AssistantMessage::empty(model.api.clone(), model.provider.clone(), model.id.clone(), 1.0);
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

    let mut stream = stream_pool(registry.find("pool", "flash").unwrap(), SimpleStreamOptions::default());
    let mut events = Vec::new();
    while let Some(event) = stream.next().await {
        events.push(event.unwrap());
    }
    let result = stream.result().await.unwrap();
    assert_eq!(result.provider, "pool-first");
    assert_eq!(
        result.error_message.as_ref(),
        Some(&JsString::from("fixture stream failure"))
    );
    assert_eq!(events.len(), 1);
    let AssistantMessageEvent::Error { reason, error } = &events[0] else {
        panic!("expected an error event, got {:?}", events);
    };
    assert_eq!(*reason, ErrorReason::Error);
    assert_eq!(error.provider, "pool-first");
    assert_eq!(error.api, API);
    assert_eq!(error.model, "first-model");
    assert!(error.content.is_empty());
    assert_eq!(error.stop_reason, StopReason::Error);
    assert_eq!(
        error.error_message.as_ref(),
        Some(&JsString::from("fixture stream failure"))
    );
    assert_eq!(*calls.lock().unwrap(), vec!["pool-first"]);
    fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
#[ignore = "child process probe"]
async fn pool_stream_rejects_models_not_owned_by_registry() {
    if !env_probe::in_probe() {
        return;
    }
    const API: &str = "pool-unowned-model-api";
    let (dir, registry) =
        registry_with_pool_members("pool-unowned-model", API, &[("pool-first", "first-model", "first-key")]).await;
    let mut pool = registry.find("pool", "flash").unwrap();
    pool.properties = Default::default();

    let result = stream_pool(pool, SimpleStreamOptions::default())
        .result()
        .await
        .unwrap();
    assert_eq!(result.provider, "pool");
    assert!(
        result
            .error_message
            .as_ref()
            .unwrap()
            .to_utf8()
            .unwrap()
            .contains("was not loaded by a model registry")
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
#[ignore = "child process probe"]
fn pool_stream_without_runtime_returns_a_clear_error() {
    if !env_probe::in_probe() {
        return;
    }
    const API: &str = "pool-no-runtime-api";
    let setup_runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let (dir, registry) = setup_runtime.block_on(registry_with_pool_members(
        "pool-no-runtime",
        API,
        &[("pool-first", "first-model", "first-key")],
    ));
    let pool = registry.find("pool", "flash").unwrap();
    drop(setup_runtime);

    let stream = pi_ai::compat::stream_simple(pool, empty_context(), SimpleStreamOptions::default()).unwrap();
    let result_runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let result = result_runtime.block_on(stream.result()).unwrap();
    assert_eq!(result.provider, "pool");
    assert!(
        result
            .error_message
            .as_ref()
            .unwrap()
            .to_utf8()
            .unwrap()
            .contains("no async runtime available")
    );
    fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
#[ignore = "child process probe"]
async fn pool_without_authenticated_members_returns_a_clear_error() {
    if !env_probe::in_probe() {
        return;
    }
    let dir = temp_dir("pool-no-auth");
    let path = dir.join("models.json");
    fs::write(
        &path,
        json!({"providers": {}, "pools": {"flash": ["anthropic/claude-opus-4-8", "openai/gpt-5.5"]}}).to_string(),
    )
    .unwrap();
    let registry = registry(storage_with(&[]), Some(path.display().to_string())).await;
    let result = stream_pool(registry.find("pool", "flash").unwrap(), SimpleStreamOptions::default())
        .result()
        .await
        .unwrap();
    assert_eq!(result.provider, "pool");
    assert!(
        result
            .error_message
            .as_ref()
            .unwrap()
            .to_utf8()
            .unwrap()
            .contains("no eligible members available")
    );
    assert_eq!(result.timestamp.fract(), 0.0, "Date.now() is integer milliseconds");
    fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn pool_configuration_skips_empty_and_unresolved_pools_and_keeps_resolved_members() {
    let dir = temp_dir("pool-config-errors");
    let path = dir.join("models.json");
    fs::write(
        &path,
        json!({
            "providers": {},
            "pools": {
                "empty": [],
                "missing": ["missing-provider/missing-model"],
                "partial": ["missing-provider/missing-model", "anthropic/claude-opus-4-8"],
                "nested": ["pool/partial"]
            }
        })
        .to_string(),
    )
    .unwrap();
    let registry = registry(storage_with(&[]), Some(path.display().to_string())).await;

    assert!(registry.find("pool", "empty").is_none());
    assert!(registry.find("pool", "missing").is_none());
    assert!(registry.find("pool", "nested").is_none());
    assert!(registry.find("pool", "partial").is_some());
    let error = registry.get_error().unwrap().to_utf8().unwrap();
    assert!(error.contains("Pool \"empty\": no members resolve"));
    assert!(error.contains("Pool \"missing\": no members resolve"));
    assert!(error.contains("Pool \"nested\": no members resolve"));
    fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn pool_configuration_rejects_non_array_and_non_string_member_lists() {
    for (label, pools) in [
        ("pool-members-not-array", json!({"flash": "provider/model"})),
        ("pool-member-not-string", json!({"flash": [42]})),
    ] {
        let dir = temp_dir(label);
        let path = dir.join("models.json");
        fs::write(&path, json!({"providers": {}, "pools": pools}).to_string()).unwrap();
        let registry = registry(storage_with(&[]), Some(path.display().to_string())).await;

        assert!(registry.get_error().is_some());
        assert!(registry.find("pool", "flash").is_none());
        fs::remove_dir_all(dir).unwrap();
    }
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
async fn provider_without_overrides_reports_the_current_required_fields() {
    let dir = temp_dir("provider-no-overrides");
    let path = dir.join("models.json");
    fs::write(&path, r#"{"providers":{"local":{}}}"#).unwrap();
    let registry = registry(storage_with(&[]), Some(path.display().to_string())).await;
    assert_eq!(
        registry.get_error().as_ref(),
        Some(&JsString::from(format!(
            "Failed to load models.json: Provider local: must specify \"disabled\", \"disabledModels\", \"baseUrl\", \"headers\", \"apiKey\", \"compat\", \"modelOverrides\", or \"models\".\n\nFile: {}",
            path.display()
        )))
    );
    fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn api_key_only_builtin_provider_override_authenticates_builtin_models() {
    let dir = temp_dir("api-key-only-builtin-provider");
    let path = dir.join("models.json");
    fs::write(&path, r#"{"providers":{"anthropic":{"apiKey":"fixture-key"}}}"#).unwrap();
    let registry = registry(storage_with(&[]), Some(path.display().to_string())).await;

    assert!(registry.get_error().is_none());
    let anthropic_models = registry
        .get_all()
        .into_iter()
        .filter(|model| model.provider == "anthropic")
        .collect::<Vec<_>>();
    assert!(!anthropic_models.is_empty());
    assert_eq!(
        registry
            .get_available()
            .unwrap()
            .into_iter()
            .filter(|model| model.provider == "anthropic")
            .collect::<Vec<_>>(),
        anthropic_models
    );
    assert!(matches!(
        registry.get_api_key_and_headers(&anthropic_models[0]).await.unwrap(),
        ResolvedRequestAuth::Ok { api_key: Some(api_key), .. } if api_key == "fixture-key"
    ));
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

#[tokio::test]
async fn model_override_merges_nested_openrouter_routing_fields_and_request_payload() {
    let dir = temp_dir("openrouter-routing-override");
    let path = dir.join("models.json");
    fs::write(
        &path,
        json!({
            "providers": {"openrouter": {
                "compat": {"openRouterRouting": {
                    "max_price": {"prompt": 1, "completion": 2},
                    "sort": {"by": "price", "partition": "model"},
                    "preferred_max_latency": {"p50": 2, "p90": 5},
                    "order": ["anthropic", "together"],
                    "data_collection": "deny"
                }},
                "modelOverrides": {"anthropic/claude-sonnet-4": {
                    "compat": {"openRouterRouting": {
                        "max_price": {"completion": 0.5},
                        "sort": {"by": "latency"},
                        "preferred_max_latency": {"p90": 3},
                        "order": ["together"]
                    }}
                }}
            }}
        })
        .to_string(),
    )
    .unwrap();

    let registry = registry(storage_with(&[]), Some(path.display().to_string())).await;
    let model = registry
        .find("openrouter", "anthropic/claude-sonnet-4")
        .expect("bundled OpenRouter model");
    let expected = json!({
        "max_price": {"prompt": 1, "completion": 0.5},
        "sort": {"by": "latency", "partition": "model"},
        "preferred_max_latency": {"p50": 2, "p90": 3},
        "order": ["together"],
        "data_collection": "deny"
    });
    let compat = serde_json::to_value(model.compat.as_ref().expect("model compat")).unwrap();
    assert_eq!(compat["openRouterRouting"], expected);

    let request_compat = pi_ai::api::openai_completions::get_compat(&model);
    let params = pi_ai::api::openai_completions::build_params(
        &model,
        &empty_context(),
        &pi_ai::request::StreamOptions::default(),
        &pi_ai::api::openai_completions::OpenAICompletionsOptions::default(),
        &request_compat,
        pi_ai::types::CacheRetention::Short,
    );
    let params = serde_json::to_value(params).unwrap();
    assert_eq!(params["provider"], expected);

    fs::remove_dir_all(dir).unwrap();
}
