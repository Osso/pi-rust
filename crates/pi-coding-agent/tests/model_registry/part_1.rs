use super::*;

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

/// Model headers belong to one provider/model pair: `at-lab` + `sub:echo` and `at-lab:sub` + `echo`
/// each send their own header (QA round 24).
#[tokio::test]
async fn model_headers_stay_with_their_provider_and_model_when_joined_ids_match() {
    let dir = temp_dir("model-header-identity");
    let path = dir.join("models.json");
    let provider = |id: &str, origin: &str| {
        json!({
            "api": "openai-completions",
            "baseUrl": "http://127.0.0.1:9/v1",
            "apiKey": "fixture",
            "models": [{"id": id, "headers": {"X-Origin": origin}}]
        })
    };
    fs::write(
        &path,
        json!({"providers": {"at-lab": provider("sub:echo", "first"), "at-lab:sub": provider("echo", "second")}})
            .to_string(),
    )
    .unwrap();
    let registry = registry(storage_with(&[]), Some(path.display().to_string())).await;
    for (provider, id, origin) in [("at-lab", "sub:echo", "first"), ("at-lab:sub", "echo", "second")] {
        let model = registry.find(provider, id).unwrap();
        match registry.get_api_key_and_headers(&model).await.unwrap() {
            ResolvedRequestAuth::Ok { headers, .. } => assert_eq!(
                headers.unwrap().get("X-Origin"),
                Some(&Some(JsString::from(origin))),
                "{provider}/{id}"
            ),
            other => panic!("unexpected auth: {other:?}"),
        }
    }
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
