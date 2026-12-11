use super::*;

#[test]
fn web_search_payload_injection_matches_source() {
    assert_eq!(
        add_web_search_tool_to_payload(&json!({
            "model": "gpt",
            "tools": [{"type": "function", "name": "read"}]
        })),
        Some(json!({
            "model": "gpt",
            "tools": [
                {"type": "function", "name": "read"},
                {"type": "web_search", "external_web_access": true}
            ]
        }))
    );
    assert_eq!(
        add_web_search_tool_to_payload(&json!({"tools": [{"type": "web_search"}]})),
        None
    );
    assert_eq!(
        add_web_search_tool_to_payload(&json!({
            "tools": [
                {"type": "function", "name": "web_search"},
                {"type": "function", "name": "read"}
            ]
        })),
        Some(json!({
            "tools": [
                {"type": "function", "name": "read"},
                {"type": "web_search", "external_web_access": true}
            ]
        }))
    );
    assert_eq!(add_web_search_tool_to_payload(&json!("no")), None);
    assert_eq!(
        add_anthropic_web_search_tool_to_payload(&json!({
            "tools": [{"type": "web_search_20250305", "name": "web_search"}]
        })),
        None
    );
}

#[test]
fn image_generation_payload_injection_matches_source() {
    assert_eq!(
        add_image_generation_tool_to_payload(&json!({
            "model": "gpt",
            "tools": [
                {"type": "function", "name": "image_gen"},
                {"type": "function", "name": "read"}
            ]
        })),
        Some(json!({
            "model": "gpt",
            "tools": [
                {"type": "function", "name": "read"},
                {"type": "image_generation", "output_format": "png"}
            ]
        }))
    );
    assert_eq!(
        add_image_generation_tool_to_payload(&json!({"tools": [{"type": "image_generation", "output_format": "png"}]})),
        None
    );
}

#[test]
fn identifies_hosted_models() {
    assert!(is_openai_hosted_web_search_model(Some(&model_with(
        "openai-responses",
        "openai"
    ))));
    assert!(is_openai_hosted_web_search_model(Some(&model_with(
        "openai-codex-responses",
        "openai-codex"
    ))));
    assert!(!is_openai_hosted_web_search_model(Some(&model_with(
        "anthropic-messages",
        "anthropic"
    ))));
    assert!(!is_openai_hosted_web_search_model(None));

    assert!(is_openai_hosted_image_generation_model(Some(&model_with(
        "openai-codex-responses",
        "openai-codex"
    ))));
    assert!(is_openai_hosted_image_generation_model(Some(&model_with(
        "openai-codex-responses",
        "openai-codex-gc"
    ))));
    assert!(!is_openai_hosted_image_generation_model(Some(&model_with(
        "openai-responses",
        "openai"
    ))));
}

#[tokio::test(start_paused = true)]
async fn web_search_registers_tool_and_payload_handler() {
    let runtime = create_extension_runtime();
    let extension = load_web_search(&runtime, WebSearchToolOptions::default()).await;
    let tool = extension
        .read()
        .tools
        .get("web_search")
        .expect("web_search tool")
        .definition
        .clone();
    assert_eq!(tool.name, "web_search");
    assert_eq!(tool.label, "Web Search");
    assert_eq!(tool.approval_required, Some(true));
    assert_eq!(
        pi_js_compat::js_json::JsValue::from(tool.parameters.clone()),
        json!({
            "type": "object",
            "required": ["query"],
            "properties": {
                "query": {
                    "type": "string",
                    "description": "Search query to send to the web search provider."
                }
            }
        })
    );
    assert!(extension.read().handlers.before_provider_request.len() == 1);

    let mut options = HarnessOptions::new("/repo");
    options.model = Some(model_with("openai-responses", "openai"));
    let harness = Harness::new(vec![extension], runtime, options).await;
    assert_eq!(
        harness
            .runner
            .emit_before_provider_request(
                json!({
                    "tools": [{"type": "function", "name": "web_search"}]
                }),
                model_with("openai-responses", "openai"),
            )
            .await,
        json!({"tools": [{"type": "web_search", "external_web_access": true}]})
    );
}

/// A network-disabled session gets no hosted search in its provider payload.
#[tokio::test(start_paused = true)]
async fn web_search_is_not_injected_for_a_network_disabled_session() {
    let runtime = create_extension_runtime();
    let extension = load_web_search(&runtime, WebSearchToolOptions::default()).await;
    let mut options = HarnessOptions::new("/repo");
    options.model = Some(model_with("openai-responses", "openai"));
    options.settings = Some(Default::default());
    let harness = Harness::new(vec![extension], runtime, options).await;
    let settings = harness.context().settings_manager().unwrap().expect("settings manager");
    settings.lock().unwrap().disable_session_network();
    let payload = json!({"tools": [{"type": "function", "name": "web_search"}]});
    assert_eq!(
        harness
            .runner
            .emit_before_provider_request(payload.clone(), model_with("openai-responses", "openai"))
            .await,
        payload
    );
}

#[tokio::test(start_paused = true)]
async fn web_search_uses_the_serving_pool_member_for_openai_and_anthropic() {
    let runtime = create_extension_runtime();
    let extension = load_web_search(&runtime, WebSearchToolOptions::default()).await;
    let mut pool = test_model(false);
    pool.api = "pool".to_owned();
    pool.provider = "pool".to_owned();
    let mut options = HarnessOptions::new("/repo");
    options.model = Some(pool);
    let harness = Harness::new(vec![extension], runtime, options).await;

    assert_eq!(
        harness
            .runner
            .emit_before_provider_request(
                json!({
                    "model": "gpt-6.1-terra",
                    "tools": [
                        {"type": "function", "name": "read"},
                        {"type": "function", "name": "web_search"}
                    ]
                }),
                model_with("openai-responses", "openai"),
            )
            .await,
        json!({
            "model": "gpt-6.1-terra",
            "tools": [
                {"type": "function", "name": "read"},
                {"type": "web_search", "external_web_access": true}
            ]
        })
    );
    assert_eq!(
        harness
            .runner
            .emit_before_provider_request(
                json!({
                    "model": "claude-opus-5-5",
                    "tools": [
                        {"name": "read", "input_schema": {}},
                        {"type": "custom", "name": "web_search", "input_schema": {}}
                    ]
                }),
                model_with("anthropic-messages", "anthropic"),
            )
            .await,
        json!({
            "model": "claude-opus-5-5",
            "tools": [
                {"name": "read", "input_schema": {}},
                {"type": "web_search_20250305", "name": "web_search", "max_uses": 5}
            ]
        })
    );
}

#[tokio::test(start_paused = true)]
async fn image_generation_registers_tool_without_payload_handler() {
    let runtime = create_extension_runtime();
    let extension = load_image_gen(&runtime, ImageGenerationToolOptions::default()).await;
    let tool = extension
        .read()
        .tools
        .get("image_gen")
        .expect("image_gen tool")
        .definition
        .clone();
    assert_eq!(tool.name, "image_gen");
    assert_eq!(tool.label, "Image Generation");
    assert_eq!(tool.approval_required, Some(true));
    assert_eq!(
        pi_js_compat::js_json::JsValue::from(tool.parameters),
        json!({
            "type": "object",
            "required": ["prompt"],
            "properties": {
                "prompt": {
                    "type": "string",
                    "description": "Detailed description of the image to generate."
                }
            }
        })
    );
    assert!(extension.read().handlers.before_provider_request.is_empty());
}

#[tokio::test(start_paused = true)]
async fn web_search_executes_with_injected_search() {
    let captured: Arc<Mutex<Option<WebSearchRequest>>> = Arc::new(Mutex::new(None));
    let capture = Arc::clone(&captured);
    let run_search: RunWebSearch = Arc::new(move |request, _ctx| {
        *capture.lock().unwrap() = Some(request);
        Box::pin(async { Ok(JsString::from("Search result text")) })
    });
    let runtime = create_extension_runtime();
    let extension = load_web_search(
        &runtime,
        WebSearchToolOptions {
            run_search: Some(run_search),
            timeout_ms: None,
        },
    )
    .await;
    let mut options = HarnessOptions::new("/repo");
    options.model = Some(model_with("openai-responses", "openai-codex"));
    options.auth = oauth_auth("openai-codex", "test-key");
    let harness = Harness::new(vec![extension.clone()], runtime, options).await;
    let tool = extension
        .read()
        .tools
        .get("web_search")
        .expect("tool")
        .definition
        .clone();

    let result = (tool.execute)(
        "call-1".to_owned(),
        json!({"query": "  pi web search  "}),
        None,
        None,
        Some(harness.context()),
    )
    .await
    .expect("execute");

    assert_eq!(text_of(&result), "Search result text");
    let request = captured.lock().unwrap().clone().expect("request");
    assert_eq!(request.query, "pi web search");
    assert_eq!(request.api_key, Some(JsString::from("test-key")));
    assert!(request.signal.is_some());
}

#[tokio::test]
async fn web_search_keeps_the_authenticated_model_when_selection_changes() {
    const PROVIDER: &str = "web-search-auth-race";

    let mut model_a = model_with("openai-responses", PROVIDER);
    model_a.id = "model-a".to_owned();
    model_a.headers = Some([("X-Model".to_owned(), JsString::from("model-a"))].into());
    let mut model_b = model_a.clone();
    model_b.id = "model-b".to_owned();
    model_b.headers = Some([("X-Model".to_owned(), JsString::from("model-b"))].into());

    let auth = json!({
        (PROVIDER): {"type": "oauth", "refresh": "refresh-token", "access": "stale-key", "expires": 0}
    })
    .as_object()
    .expect("auth object")
    .clone();
    let registry = Arc::new(ModelRegistry::in_memory(AuthStorage::in_memory(auth)).expect("model registry"));
    let (refresh_started_tx, refresh_started_rx) = tokio::sync::oneshot::channel();
    let (release_tx, release_rx) = tokio::sync::oneshot::channel();
    let refresh_started = Arc::new(Mutex::new(Some(refresh_started_tx)));
    let refresh_release = Arc::new(Mutex::new(Some(release_rx)));
    let oauth = gated_web_search_refresh(refresh_started, refresh_release);
    registry
        .register_provider(
            PROVIDER,
            ProviderConfigInput {
                name: Some("Web search auth race".into()),
                api: Some("openai-responses".to_owned()),
                base_url: Some("https://provider.invalid/v1".into()),
                oauth: Some(oauth),
                models: Some(vec![
                    ProviderModelInput::from(model_a.clone()),
                    ProviderModelInput::from(model_b.clone()),
                ]),
                ..Default::default()
            },
        )
        .expect("register provider");

    let captured: Arc<Mutex<Option<CapturedWebSearchRequest>>> = Arc::new(Mutex::new(None));
    let capture = Arc::clone(&captured);
    let run_search: RunWebSearch = Arc::new(move |request, _ctx| {
        let header = request
            .headers
            .as_ref()
            .and_then(|headers| headers.get("X-Model"))
            .cloned()
            .flatten();
        *capture.lock().unwrap() = Some((request.model.id, request.api_key, header));
        Box::pin(async { Ok(JsString::from("Search result text")) })
    });
    let runtime = create_extension_runtime();
    let extension = load_web_search(
        &runtime,
        WebSearchToolOptions {
            run_search: Some(run_search),
            timeout_ms: None,
        },
    )
    .await;
    let mut options = HarnessOptions::new("/repo");
    options.model = Some(model_a);
    options.model_registry = Some(registry);
    let harness = Harness::new(vec![extension.clone()], runtime, options).await;
    let tool = extension
        .read()
        .tools
        .get("web_search")
        .expect("web_search tool")
        .definition
        .clone();
    let execution = tokio::spawn((tool.execute)(
        "call-1".to_owned(),
        json!({"query": "pi web search"}),
        None,
        None,
        Some(harness.context()),
    ));

    tokio::time::timeout(std::time::Duration::from_secs(2), refresh_started_rx)
        .await
        .expect("OAuth refresh starts")
        .expect("refresh notification");
    *harness.model.lock().unwrap() = Some(model_b);
    release_tx.send(()).expect("release OAuth refresh");
    execution.await.expect("tool task").expect("web search");

    assert_eq!(
        captured.lock().unwrap().clone(),
        Some((
            "model-a".to_owned(),
            Some(JsString::from("key-for-model-a")),
            Some(JsString::from("model-a")),
        ))
    );
}
