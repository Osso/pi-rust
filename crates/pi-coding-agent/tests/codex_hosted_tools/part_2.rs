use super::*;

#[tokio::test(start_paused = true)]
async fn image_generation_saves_png_and_returns_content() {
    let output = tempfile::tempdir().expect("temp dir");
    let run_generation: RunImageGeneration = Arc::new(|request, _ctx| {
        assert_eq!(request.prompt, "A simple blue circle");
        Box::pin(async {
            Ok(GeneratedImage {
                image: ImageContent::new("aW1hZ2U=", "image/png"),
                model: None,
                billing: None,
            })
        })
    });
    let runtime = create_extension_runtime();
    let extension = load_image_gen(
        &runtime,
        ImageGenerationToolOptions {
            run_generation: Some(run_generation),
            timeout_ms: None,
        },
    )
    .await;
    let mut options = HarnessOptions::new(output.path().to_str().unwrap());
    options.model = Some(model_with("openai-codex-responses", "openai-codex"));
    options.auth = oauth_auth("openai-codex", "test-key");
    let harness = Harness::new(vec![extension.clone()], runtime, options).await;
    let tool = extension
        .read()
        .tools
        .get("image_gen")
        .expect("tool")
        .definition
        .clone();

    let result = (tool.execute)(
        "call-1".to_owned(),
        json!({"prompt": "  A simple blue circle  "}),
        None,
        None,
        Some(harness.context()),
    )
    .await
    .expect("execute");

    assert_eq!(result.content.len(), 2);
    let path_text = text_of(&result);
    let path = path_text.strip_prefix("Generated image: ").expect("path prefix");
    assert!(
        path.starts_with(output.path().to_str().unwrap()),
        "unexpected path {path:?}"
    );
    let scalar_path = path.to_utf8().expect("utf-8 test path");
    let file_name = std::path::Path::new(&scalar_path)
        .file_name()
        .unwrap()
        .to_str()
        .expect("utf-8 test path");
    let hex = file_name
        .strip_prefix("image-gen-")
        .and_then(|name| name.strip_suffix(".png"))
        .expect("image name");
    assert_eq!(hex.len(), 16);
    assert!(hex.chars().all(|character| character.is_ascii_hexdigit()));
    assert_eq!(std::fs::read(&scalar_path).expect("saved image"), b"image");
    assert_eq!(
        result.content[1],
        TextOrImageContent::Image(ImageContent::new("aW1hZ2U=", "image/png"))
    );
}

#[tokio::test(start_paused = true)]
async fn image_generation_rejects_image_data_that_decodes_to_no_bytes() {
    let output = tempfile::tempdir().expect("temp dir");
    let run_generation: RunImageGeneration = Arc::new(|_request, _ctx| {
        Box::pin(async {
            Ok(GeneratedImage {
                image: ImageContent::new("!!!!", "image/png"),
                model: None,
                billing: None,
            })
        })
    });
    let runtime = create_extension_runtime();
    let extension = load_image_gen(
        &runtime,
        ImageGenerationToolOptions {
            run_generation: Some(run_generation),
            timeout_ms: None,
        },
    )
    .await;
    let mut options = HarnessOptions::new(output.path().to_str().unwrap());
    options.model = Some(model_with("openai-codex-responses", "openai-codex"));
    options.auth = oauth_auth("openai-codex", "test-key");
    let harness = Harness::new(vec![extension.clone()], runtime, options).await;
    let tool = extension
        .read()
        .tools
        .get("image_gen")
        .expect("tool")
        .definition
        .clone();

    let error = (tool.execute)(
        "call-1".to_owned(),
        json!({"prompt": "circle"}),
        None,
        None,
        Some(harness.context()),
    )
    .await
    .unwrap_err();

    assert_eq!(error.message, "OpenAI hosted image generation returned no image");
    let saved: Vec<_> = std::fs::read_dir(output.path())
        .expect("read output dir")
        .map(|entry| entry.expect("dir entry").file_name())
        .filter(|name| name.to_string_lossy().starts_with("image-gen-"))
        .collect();
    assert!(saved.is_empty(), "unexpected saved images {saved:?}");
}

#[tokio::test(start_paused = true)]
async fn image_generation_prefers_the_configured_default_codex_model() {
    assert_eq!(
        selected_image_model(json!({
            "defaultProvider": "openai-codex",
            "defaultModel": "gpt-6-astra",
            "enabledModels": ["openai-codex/gpt-6.1-terra"]
        }))
        .await,
        (
            "openai-codex".to_owned(),
            "gpt-6-astra".to_owned(),
            Some(JsString::from("test-key"))
        )
    );
}

#[tokio::test(start_paused = true)]
async fn image_generation_uses_the_first_enabled_codex_model_when_default_is_other_provider() {
    assert_eq!(
        selected_image_model(json!({
            "defaultProvider": "anthropic",
            "defaultModel": "claude-opus-5-5",
            "enabledModels": ["anthropic/claude-opus-5-5", "openai-codex/gpt-6.1-terra"]
        }))
        .await,
        (
            "openai-codex".to_owned(),
            "gpt-6.1-terra".to_owned(),
            Some(JsString::from("test-key"))
        )
    );
}

#[tokio::test(start_paused = true)]
async fn image_generation_validates_prompt_and_model() {
    let run_generation: RunImageGeneration = Arc::new(|_request, _ctx| {
        Box::pin(async {
            Ok(GeneratedImage {
                image: ImageContent::new("aQ==", "image/png"),
                model: None,
                billing: None,
            })
        })
    });
    let runtime = create_extension_runtime();
    let extension = load_image_gen(
        &runtime,
        ImageGenerationToolOptions {
            run_generation: Some(run_generation),
            timeout_ms: None,
        },
    )
    .await;
    let mut options = HarnessOptions::new("/repo");
    options.model = Some(model_with("openai-responses", "openai"));
    let harness = Harness::new(vec![extension.clone()], runtime, options).await;
    let tool = extension
        .read()
        .tools
        .get("image_gen")
        .expect("tool")
        .definition
        .clone();

    let error = (tool.execute)(
        "call-1".to_owned(),
        json!({"prompt": "circle"}),
        None,
        None,
        Some(harness.context()),
    )
    .await
    .unwrap_err();
    assert_eq!(
        error.message,
        "image_gen needs a logged-in Codex model as defaultModel or in enabledModels (pi login openai-codex)"
    );

    let error = (tool.execute)(
        "call-1".to_owned(),
        json!({"prompt": "  "}),
        None,
        None,
        Some(harness.context()),
    )
    .await
    .unwrap_err();
    assert_eq!(error.message, "image_gen prompt is required");
}

#[tokio::test(start_paused = true)]
async fn image_generation_missing_proxy_auth_does_not_use_configured_codex() {
    let run_generation: RunImageGeneration = Arc::new(|_, _| panic!("missing proxy auth must stop generation"));
    let runtime = create_extension_runtime();
    let extension = load_image_gen(
        &runtime,
        ImageGenerationToolOptions {
            run_generation: Some(run_generation),
            timeout_ms: None,
        },
    )
    .await;
    let auth = AuthStorage::in_memory(oauth_auth("openai-codex", "test-key").unwrap());
    let registry = ModelRegistry::in_memory(auth).unwrap();
    registry
        .register_provider(
            "proxy",
            ProviderConfigInput {
                auth_header: Some(true),
                ..Default::default()
            },
        )
        .unwrap();
    let mut options = HarnessOptions::new("/repo");
    options.model = Some(model_with("openai-responses", "proxy"));
    options.model_registry = Some(Arc::new(registry));
    options.settings = json!({"enabledModels": ["openai-codex/gpt-6.1-terra"]})
        .as_object()
        .cloned();
    let harness = Harness::new(vec![extension.clone()], runtime, options).await;
    let tool = extension
        .read()
        .tools
        .get("image_gen")
        .expect("tool")
        .definition
        .clone();

    let error = (tool.execute)(
        "call-1".to_owned(),
        json!({"prompt": "circle"}),
        None,
        None,
        Some(harness.context()),
    )
    .await
    .unwrap_err();
    assert_eq!(error.message, "No API key found for \"proxy\"");
}

#[tokio::test(start_paused = true)]
async fn image_generation_reports_timeout_after_provider_generic_abort() {
    let run_generation: RunImageGeneration = Arc::new(|request, _ctx| {
        Box::pin(async move {
            let signal = request.signal.expect("signal");
            signal.wait().await;
            Err(JsString::from("Request was aborted"))
        })
    });
    let runtime = create_extension_runtime();
    let extension = load_image_gen(
        &runtime,
        ImageGenerationToolOptions {
            run_generation: Some(run_generation),
            timeout_ms: Some(5),
        },
    )
    .await;
    let mut options = HarnessOptions::new("/repo");
    options.model = Some(model_with("openai-codex-responses", "openai-codex"));
    options.auth = oauth_auth("openai-codex", "test-key");
    let harness = Harness::new(vec![extension.clone()], runtime, options).await;
    let tool = extension
        .read()
        .tools
        .get("image_gen")
        .expect("tool")
        .definition
        .clone();
    let context = harness.context();

    let handle = tokio::spawn((tool.execute)(
        "call-1".to_owned(),
        json!({"prompt": "circle"}),
        None,
        None,
        Some(context),
    ));
    for _ in 0..10 {
        tokio::task::yield_now().await;
    }
    tokio::time::advance(std::time::Duration::from_millis(5)).await;
    tokio::task::yield_now().await;
    let error = handle.await.expect("join").unwrap_err();
    assert_eq!(error.message, "OpenAI hosted image generation timed out after 5ms");
}
