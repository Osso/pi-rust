use pi_coding_agent::core::{
    auth_storage::AuthStorage,
    model_registry::{ExtensionOAuthConfig, ModelRegistry, ModifyModelsFn, ProviderConfigInput, ProviderModelInput},
};
use pi_js_compat::{callback_error::CallbackError, js_json, js_json::JsString};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
    mpsc,
};
use std::time::Duration;

const LIVE: &str = "registry-live-parent";
const SIDE: &str = "registry-live-side";

fn provider_model(id: &str, name: &str) -> ProviderModelInput {
    js_json::from_value(&js_json!({
        "id": id, "name": name, "reasoning": false, "input": ["text"],
        "cost": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0},
        "contextWindow": 128, "maxTokens": 32
    }))
    .unwrap()
}

fn side_config(name: &str) -> ProviderConfigInput {
    ProviderConfigInput {
        name: Some(name.into()),
        api: Some("openai-completions".into()),
        base_url: Some("https://provider.invalid".into()),
        api_key: Some("side-key".into()),
        models: Some(vec![provider_model("side", name)]),
        ..Default::default()
    }
}

fn parent_config(modify: ModifyModelsFn) -> ProviderConfigInput {
    ProviderConfigInput {
        api: Some("openai-completions".into()),
        base_url: Some("https://provider.invalid".into()),
        models: Some(vec![provider_model("one", "One")]),
        oauth: Some(ExtensionOAuthConfig {
            name: "Live Parent".into(),
            uses_callback_server: None,
            login: Arc::new(|_| Box::pin(async { unreachable!("unused login") })),
            refresh_token: Arc::new(|credential, _| Box::pin(async move { Ok(credential) })),
            get_api_key: Arc::new(|credential| Ok(credential.access.clone())),
            modify_models: Some(modify),
        }),
        ..Default::default()
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Change {
    Append,
    Delete,
    Reinsert,
}

fn change_side_provider(registry: ModelRegistry, change: Change, calls: Arc<AtomicUsize>) -> ModifyModelsFn {
    Arc::new(move |models, _| {
        // Unregister triggers a nested refresh, so only mutate on the first call.
        if calls.fetch_add(1, Ordering::Relaxed) == 0 {
            if change != Change::Append {
                registry.unregister_provider(SIDE)?;
            }
            if change != Change::Delete {
                registry.register_provider(SIDE, side_config("Side new"))?;
            }
        }
        Ok(models)
    })
}

fn assert_live_models(registry: &ModelRegistry, change: Change) {
    let models = registry.get_all();
    let actual = models
        .iter()
        .filter(|m| m.provider == LIVE || m.provider == SIDE)
        .map(|m| (m.provider.as_str(), m.id.as_str(), m.name.clone()))
        .collect::<Vec<_>>();
    let mut expected = vec![(LIVE, "one", JsString::from("One"))];
    if change != Change::Delete {
        expected.push((SIDE, "side", "Side new".into()));
    }
    assert_eq!(actual, expected, "{change:?}");
    let display = if change == Change::Delete { SIDE } else { "Side new" };
    assert_eq!(registry.get_provider_display_name(SIDE), display);
}

fn enable_modifier(storage: &AuthStorage) {
    let credential = js_json!({"type":"oauth","access":"access","refresh":"refresh","expires":9_999_999_999_999_f64});
    storage.set(LIVE, credential).unwrap();
}

fn check_rejected_modifier() {
    let storage = AuthStorage::in_memory(serde_json::Map::new());
    enable_modifier(&storage);
    let registry = ModelRegistry::in_memory(storage).unwrap();
    let modify: ModifyModelsFn = Arc::new(|_, _| Err(CallbackError::new("rejected by modifier")));
    assert_eq!(
        registry.register_provider(LIVE, parent_config(modify)),
        Err(CallbackError::new("rejected by modifier"))
    );
    assert!(registry.get_provider(LIVE).is_none());
    registry.refresh().unwrap();
}

fn check_refresh(change: Change) {
    let storage = AuthStorage::in_memory(serde_json::Map::new());
    let registry = ModelRegistry::in_memory(storage.clone()).unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let modify = change_side_provider(registry.clone(), change, calls.clone());
    registry.register_provider(LIVE, parent_config(modify)).unwrap();
    if change != Change::Append {
        registry.register_provider(SIDE, side_config("Side old")).unwrap();
    }
    enable_modifier(&storage);
    let nested_refreshes = usize::from(change != Change::Append);
    for pass in 1..=2 {
        registry.refresh().unwrap();
        assert_live_models(&registry, change);
        assert_eq!(calls.load(Ordering::Relaxed), pass + nested_refreshes);
    }
    registry.unregister_provider(LIVE).unwrap();
}

// This dedicated test binary owns the global OAuth registry. Bound lock reentry failures.
#[test]
fn refresh_observes_provider_changes_from_model_callbacks() {
    let (finished, result) = mpsc::channel();
    let worker = std::thread::spawn(move || {
        check_rejected_modifier();
        for change in [Change::Append, Change::Delete, Change::Reinsert] {
            check_refresh(change);
        }
        finished.send(()).unwrap();
    });
    assert_ne!(
        result.recv_timeout(Duration::from_secs(20)),
        Err(mpsc::RecvTimeoutError::Timeout),
        "registry refresh stalled during callback reentry"
    );
    worker.join().unwrap();
}
