use crate::shared_oracle as oracle;

use pi_coding_agent::core::auth_storage::AuthStorage;
use pi_coding_agent::core::model_registry::ModelRegistry;
use pi_js_compat::{js_json, js_json::JsValue};
use serde_json::{Value, json};

fn empty_auth() -> AuthStorage {
    AuthStorage::in_memory(Vec::<(String, Value)>::new())
}

fn configuration_cases() -> Vec<(&'static str, &'static str)> {
    [
        base_and_override_configuration_cases(),
        thinking_compat_and_invalid_configuration_cases(),
    ]
    .concat()
}

fn base_and_override_configuration_cases() -> Vec<(&'static str, &'static str)> {
    vec![
        ("empty", r#"{"providers":{}}"#),
        ("null-root", "null"),
        ("missing-providers", "{}"),
        ("null-providers", r#"{"providers":null}"#),
        ("provider-array", r#"{"providers":{"local":[]}}"#),
        ("no-override", r#"{"providers":{"local":{}}}"#),
        ("key-only", r#"{"providers":{"local":{"apiKey":"private-test-key"}}}"#),
        (
            "custom-defaults",
            r#"{"providers":{"local":{"api":"openai-completions","baseUrl":"https://fixture.invalid","models":[{"id":"local-one"}]}}}"#,
        ),
        (
            "custom-endpoint-required",
            r#"{"providers":{"local":{"api":"openai-completions","models":[{"id":"local-one","baseUrl":"https://fixture.invalid"}]}}}"#,
        ),
        (
            "custom-api-required",
            r#"{"providers":{"local":{"baseUrl":"https://fixture.invalid","models":[{"id":"local-one"}]}}}"#,
        ),
        (
            "duplicate-custom",
            r#"{"providers":{"local":{"api":"openai-completions","baseUrl":"https://fixture.invalid","models":[{"id":"same","name":"first"},{"id":"same","name":"last"},{"id":"other","input":[]}]}}}"#,
        ),
        (
            "builtin-inheritance",
            r#"{"providers":{"anthropic":{"models":[{"id":"custom-inherited"}]}}}"#,
        ),
        (
            "provider-overrides",
            r#"{"providers":{"anthropic":{"baseUrl":"https://fixture.invalid/v2","headers":{"X-Provider":"provider-value"},"compat":{"supportsLongCacheRetention":false,"unknownFlag":{"nested":"retained"}}}}}"#,
        ),
        (
            "model-overrides",
            r#"{"providers":{"anthropic":{"modelOverrides":{"claude-opus-4-8":{"name":"human\ud800name","reasoning":false,"input":["image"],"cost":{"input":0},"headers":{"X-Model":"model-value"},"thinkingLevelMap":{"high":null},"compat":{"supportsLongCacheRetention":false,"unknown":"kept"}}}}}}"#,
        ),
        (
            "custom-replaces-builtin",
            r#"{"providers":{"anthropic":{"modelOverrides":{"claude-opus-4-8":{"name":"overridden","headers":{"Old":"ignored"}}},"models":[{"id":"claude-opus-4-8","name":"replacement","contextWindow":32,"maxTokens":4}]}}}"#,
        ),
        (
            "nested-compat-merge",
            r#"{"providers":{"openai":{"compat":{"openRouterRouting":{"only":["provider-one"],"max_price":{"prompt":"1.25"}},"chatTemplateKwargs":{"shared":"provider","providerOnly":true}},"modelOverrides":{"gpt-5.5":{"compat":{"openRouterRouting":{"order":["provider-two"],"max_price":{"completion":2}},"chatTemplateKwargs":{"shared":"model","modelOnly":null}}}}}}"#,
        ),
        (
            "responses-openrouter-routing",
            r#"{"providers":{"local":{"api":"openai-responses","baseUrl":"https://fixture.invalid","models":[{"id":"responses","compat":{"supportsDeveloperRole":true,"openRouterRouting":{"order":["fixture"],"max_price":{"prompt":1}}}}]}}}"#,
        ),
    ]
}

fn thinking_compat_and_invalid_configuration_cases() -> Vec<(&'static str, &'static str)> {
    vec![
        (
            "thinking-map-unknown-custom",
            r#"{"providers":{"local":{"api":"openai-completions","baseUrl":"https://fixture.invalid","models":[{"id":"unknown-thinking","thinkingLevelMap":{"unknownBefore":{"human":"\ud800"},"high":"high","unknownAfter":[1]}}]}}}"#,
        ),
        (
            "thinking-map-unknown-override",
            r#"{"providers":{"anthropic":{"modelOverrides":{"claude-opus-4-8":{"thinkingLevelMap":{"sourceOnly":"custom","high":null}}}}}}"#,
        ),
        (
            "thinking-map-known-unit",
            r#"{"providers":{"local":{"api":"openai-completions","baseUrl":"https://fixture.invalid","models":[{"id":"known-thinking","thinkingLevelMap":{"high":"\ud800"}}]}}}"#,
        ),
        (
            "thinking-map-known-rejects-number",
            r#"{"providers":{"local":{"api":"openai-completions","baseUrl":"https://fixture.invalid","models":[{"id":"invalid-thinking","thinkingLevelMap":{"high":0}}]}}}"#,
        ),
        (
            "compat-optional-union",
            r#"{"providers":{"local":{"api":"openai-completions","baseUrl":"https://fixture.invalid","models":[{"id":"optional-union","compat":{"supportsStore":null}}]}}}"#,
        ),
        (
            "compat-common-rejects-null",
            r#"{"providers":{"local":{"api":"openai-completions","baseUrl":"https://fixture.invalid","models":[{"id":"invalid-union","compat":{"supportsLongCacheRetention":null}}]}}}"#,
        ),
        (
            "compat-human-units",
            r#"{"providers":{"local":{"api":"openai-completions","baseUrl":"https://fixture.invalid","models":[{"id":"human-compat","compat":{"unknownBefore":"human\ud800value","chatTemplateKwargs":{"arg":"native\udc00text"},"supportsStore":null,"unknownAfter":{"b":1,"a":2}}}]}}}"#,
        ),
        (
            "compat-nested-falsey",
            r#"{"providers":{"local":{"api":"openai-completions","baseUrl":"https://fixture.invalid","models":[{"id":"falsey","compat":{"openRouterRouting":0,"vercelGatewayRouting":false,"chatTemplateKwargs":""}}]}}}"#,
        ),
        (
            "compat-nested-base-spread",
            r#"{"providers":{"local":{"api":"openai-completions","baseUrl":"https://fixture.invalid","compat":{"openRouterRouting":"\ud800A","vercelGatewayRouting":["fixture"],"chatTemplateKwargs":"\ud83d\ude00"},"models":[{"id":"spread","compat":{}}]}}}"#,
        ),
        (
            "compat-legacy-opaque",
            r#"{"providers":{"local":{"api":"openai-completions","baseUrl":"https://fixture.invalid","models":[{"id":"completions","compat":{"supportsFinishReason":false,"chatTemplateArgs":{"human":"\ud800"},"supportsThinkingTokenBudget":true,"supportsOpenAIGrammarTools":true,"deferredToolsMode":"kimi","sessionAffinityFormat":"openrouter"}},{"id":"responses","api":"openai-responses","compat":{"supportsReasoningEffort":false,"sessionAffinityFormat":"openrouter","supportsStrictMode":true,"supportsOpenAIGrammarTools":true,"supportsAdditionalTools":true,"supportsToolSearch":true,"supportsExplicitPromptCacheMode":true}},{"id":"anthropic","api":"anthropic-messages","compat":{"supportsStrictTools":true,"supportsToolReferences":true}}]}}}"#,
        ),
        (
            "custom-provider-with-retired-id",
            r#"{"providers":{"mistral":{"api":"openai-completions","baseUrl":"https://fixture.invalid","models":[{"id":"user-defined"}]}}}"#,
        ),
        (
            "custom-api-compat",
            r#"{"providers":{"local":{"api":"fixture-custom-api","baseUrl":"https://fixture.invalid","models":[{"id":"custom-api","compat":{"before":1,"supportsStore":null,"after":"kept"}}]}}}"#,
        ),
        (
            "invalid-context",
            r#"{"providers":{"local":{"api":"openai-completions","baseUrl":"https://fixture.invalid","models":[{"id":"bad","contextWindow":0}]}}}"#,
        ),
        (
            "invalid-max-tokens",
            r#"{"providers":{"local":{"api":"openai-completions","baseUrl":"https://fixture.invalid","models":[{"id":"bad","maxTokens":-1}]}}}"#,
        ),
        ("invalid-id-schema", r#"{"providers":{"local":{"models":[{"id":""}]}}}"#),
        (
            "invalid-fields-schema",
            r#"{"providers":{"local":{"baseUrl":17,"models":[{"id":"bad","name":"","cost":{"input":1}}]}}}"#,
        ),
        (
            "unknown-properties",
            r#"{"ignoredRoot":true,"providers":{"local":{"api":"openai-completions","baseUrl":"https://fixture.invalid","unknownProvider":{"any":"value"},"models":[{"id":"unknown-model","unknownModel":[1,2,3]}]}}}"#,
        ),
        (
            "comments",
            "{\n // provider comment\n \"providers\": { /* no config */ }\n}",
        ),
        ("trailing-comma", r#"{"providers":{},}"#),
        ("broken-json", "{"),
    ]
}

#[tokio::test]
async fn frozen_configuration_schema_defaults_merge_and_error_snapshots_match() {
    // Frozen model-registry.ts:369-393 and403-636. Both sides read the same real
    // models.json; no schema/model field/order normalization is applied.
    let mut oracle = oracle::TsOracle::spawn(
        "model-registry-oracle.ts",
        "packages/coding-agent/src/core/model-registry.ts",
    );
    let directory = tempfile::tempdir().unwrap();
    let mut failures = Vec::new();
    for (name, raw) in configuration_cases() {
        let path = directory.path().join(format!("{name}.json"));
        std::fs::write(&path, raw).unwrap();
        let expected: JsValue = oracle.request(&js_json!({
            "id":name,"operation":"config_snapshot","modelsPath":path.to_str().unwrap()
        }));
        assert_eq!(expected["ok"], JsValue::Bool(true), "{name}: {expected:?}");
        let registry = ModelRegistry::create(empty_auth(), Some(path.to_str().unwrap().into())).unwrap();
        let models = registry.get_all();
        if name == "custom-provider-with-retired-id" {
            assert!(
                models
                    .iter()
                    .any(|model| model.provider == "mistral" && model.id == "user-defined")
            );
        }
        let serialized_models = serde_json::to_string(&models).unwrap();
        let actual = js_json!({"error":registry.get_error(),"models":models,"serializedModels":serialized_models});
        if actual != expected["output"] {
            eprintln!(
                "configuration mismatch {name}; source-error={:?}; native-error={:?}",
                expected["output"]["error"], actual["error"]
            );
            failures.push(js_json!({"case":name,"expected":expected["output"],"actual":actual}));
        }
    }
    let log = std::env::temp_dir().join(format!("q15e-model-registry-config-{}.json", std::process::id()));
    std::fs::write(&log, js_json::stringify_lossless(&JsValue::Array(failures.clone()))).unwrap();
    assert!(
        failures.is_empty(),
        "{} configuration differences; {}",
        failures.len(),
        log.display()
    );
}

#[tokio::test]
async fn disabled_model_globs_filter_catalogs_like_frozen() {
    let mut oracle = oracle::TsOracle::spawn(
        "model-registry-oracle.ts",
        "packages/coding-agent/src/core/model-registry.ts",
    );
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("models.json");
    let config = disabled_models_config();
    std::fs::write(&path, serde_json::to_vec(&config).unwrap()).unwrap();
    let providers = [
        "fixture-google",
        "fixture-openrouter",
        "other-gateway",
        "literal-models",
    ];
    let queries = json!([
        {"provider":"fixture-google","id":"gemini-2.5-pro"},
        {"provider":"FIXTURE-GOOGLE","id":"GEMINI-3.8-PRO"},
        {"provider":"fixture-google","id":"gemini-3.9-pro"},
        {"provider":"fixture-google","id":"x-gemini-3.8-pro-preview"},
        {"provider":"fixture-openrouter","id":"google/gemini-3.8-pro"},
        {"provider":"other-gateway","id":"gemini-3.8-pro"},
        {"provider":"literal-models","id":"gemini-3.8-pro:high"},
        {"provider":"fixture-google","id":"!literal"},
        {"provider":"fixture-google","id":"#literal"}
    ]);
    let expected: JsValue = oracle.request(&js_json!({
        "id": "disabled-model-globs",
        "operation": "disabled_models_snapshot",
        "modelsPath": path.to_str().unwrap(),
        "providers": providers,
        "queries": queries.clone()
    }));
    assert_eq!(expected["ok"], JsValue::Bool(true), "{expected:?}");
    assert_eq!(
        expected["output"]["disabled"],
        js_json!([true, true, false, false, true, false, false, true, true])
    );

    let registry = ModelRegistry::create(empty_auth(), Some(path.to_str().unwrap().into())).unwrap();
    let all = registry
        .get_all()
        .into_iter()
        .filter(|model| providers.contains(&model.provider.as_str()))
        .map(|model| format!("{}/{}", model.provider, model.id))
        .collect::<Vec<_>>();
    let available = registry
        .get_available()
        .unwrap()
        .into_iter()
        .filter(|model| providers.contains(&model.provider.as_str()))
        .map(|model| format!("{}/{}", model.provider, model.id))
        .collect::<Vec<_>>();
    let disabled = queries
        .as_array()
        .unwrap()
        .iter()
        .map(|query| registry.is_model_disabled(query["provider"].as_str().unwrap(), query["id"].as_str().unwrap()))
        .collect::<Vec<_>>();
    let found = queries
        .as_array()
        .unwrap()
        .iter()
        .map(|query| {
            registry
                .find(query["provider"].as_str().unwrap(), query["id"].as_str().unwrap())
                .is_some()
        })
        .collect::<Vec<_>>();
    let mut disabled_model = registry
        .find("other-gateway", "gemini-3.8-pro")
        .expect("enabled provider model");
    disabled_model.provider = "fixture-google".to_owned();
    let disabled_auth = registry.has_configured_auth(&disabled_model).unwrap();
    let disabled_ids = [
        "gemini-3.8-pro",
        "google/gemini-3.8-pro",
        "gemini-4-neon",
        "GEMINI-3.8-PRO",
    ]
    .map(|id| registry.has_disabled_model_id(id));
    let actual = js_json!({"error":registry.get_error(),"all":all,"available":available,"disabled":disabled,"found":found,"disabledAuth":disabled_auth,"disabledIds":disabled_ids});
    assert_eq!(actual, expected["output"]);
}

fn disabled_models_config() -> Value {
    json!({
        "providers": {
            "fixture-google": {
                "api": "openai-completions",
                "baseUrl": "https://fixture.invalid",
                "apiKey": "fixture-key",
                "disabledModels": ["gemini-2.*", "gemini-3-*", "gemini-3.[0-8]-*", "!literal", "#literal"],
                "models": [
                    {"id": "gemini-2.5-pro"},
                    {"id": "gemini-3-pro-preview"},
                    {"id": "gemini-3.8-pro"},
                    {"id": "x-gemini-3.8-pro-preview"},
                    {"id": "gemini-4-neon"},
                    {"id": "!literal"},
                    {"id": "#literal"}
                ]
            },
            "fixture-openrouter": {
                "api": "openai-completions",
                "baseUrl": "https://fixture.invalid",
                "apiKey": "fixture-key",
                "disabledModels": ["google/gemini-3.[0-8]-*"],
                "models": [{"id": "google/gemini-3.8-pro"}]
            },
            "other-gateway": {
                "api": "openai-completions",
                "baseUrl": "https://fixture.invalid",
                "apiKey": "fixture-key",
                "models": [{"id": "gemini-3.8-pro"}]
            },
            "literal-models": {
                "api": "openai-completions",
                "baseUrl": "https://fixture.invalid",
                "apiKey": "fixture-key",
                "disabledModels": ["gemini-3.8-pro"],
                "models": [{"id": "gemini-3.8-pro:high"}]
            }
        }
    })
}

#[tokio::test]
async fn disabled_model_glob_config_validation_matches_frozen() {
    let mut oracle = oracle::TsOracle::spawn(
        "model-registry-oracle.ts",
        "packages/coding-agent/src/core/model-registry.ts",
    );
    let directory = tempfile::tempdir().unwrap();
    for (name, config) in [
        (
            "disabled-only",
            json!({"providers":{"local":{"disabledModels":["old-*"]}}}),
        ),
        (
            "disabled-empty-list",
            json!({"providers":{"local":{"disabledModels":[]}}}),
        ),
        (
            "disabled-empty-pattern",
            json!({"providers":{"local":{"disabledModels":[""]}}}),
        ),
    ] {
        let path = directory.path().join(format!("{name}.json"));
        std::fs::write(&path, serde_json::to_vec(&config).unwrap()).unwrap();
        let expected: JsValue = oracle.request(&js_json!({
            "id": name,
            "operation": "config_snapshot",
            "modelsPath": path.to_str().unwrap()
        }));
        assert_eq!(expected["ok"], JsValue::Bool(true), "{name}: {expected:?}");
        let registry = ModelRegistry::create(empty_auth(), Some(path.to_str().unwrap().into())).unwrap();
        let actual_error = registry.get_error().map(JsValue::String).unwrap_or(JsValue::Null);
        assert_eq!(actual_error, expected["output"]["error"], "{name}");
    }
}
