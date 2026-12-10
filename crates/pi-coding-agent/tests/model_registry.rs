//! Ports `packages/coding-agent/test/model-registry.test.ts` and
//! `model-registry-resolved-auth.test.ts` registry-facade cases.

#[path = "support/env_probe.rs"]
mod env_probe;

use indexmap::IndexMap;
use pi_js_compat::js_json::JsString;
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

#[path = "model_registry/part_1.rs"]
mod part_1;

#[path = "model_registry/part_2.rs"]
mod part_2;

#[path = "model_registry/pool_rotation_probes.rs"]
mod pool_rotation_probes;

#[path = "model_registry/pool_failure_probes.rs"]
mod pool_failure_probes;
