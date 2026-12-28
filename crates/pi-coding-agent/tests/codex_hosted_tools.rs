//! Behavioral tests for the bundled `web-search` and `codex-image-generation` extensions.

use crate::shared_bundled as bundled;
use crate::shared_extensions as support;
use pi_js_compat::js_json::JsString;

use std::sync::{Arc, Mutex};

use bundled::{Harness, HarnessOptions, test_model};
use pi_ai::types::{ImageContent, TextOrImageContent};
use pi_coding_agent::bundled_extensions::codex_image_generation::{
    GeneratedImage, ImageGenerationRequest, ImageGenerationToolOptions, RunImageGeneration,
    add_image_generation_tool_to_payload, is_openai_hosted_image_generation_model,
};
use pi_coding_agent::core::auth_storage::AuthStorage;
use pi_coding_agent::core::extensions::ExtensionRuntime;
use pi_coding_agent::core::extensions::{Extension, create_extension_runtime};
use pi_coding_agent::core::model_registry::{ModelRegistry, ProviderConfigInput};
use pi_js_compat::abort::AbortSignal;
use pi_js_compat::js_json as json;

fn oauth_auth(provider: &str, token: &str) -> Option<pi_js_compat::js_json::JsObject> {
    let expires = pi_js_compat::date::js_now_millis() + 3_600_000.0;
    json!({(provider): {
        "type": "oauth",
        "refresh": "refresh-token",
        "access": token,
        "expires": expires
    }})
    .as_object()
    .cloned()
}

fn text_of(result: &pi_agent_core::AgentToolResult) -> JsString {
    let TextOrImageContent::Text(text) = &result.content[0] else {
        panic!("text result");
    };
    text.text.clone()
}

async fn load_image_gen(runtime: &ExtensionRuntime, options: ImageGenerationToolOptions) -> Extension {
    support::extension(runtime, "/repo", "<first-party:codex-image-generation>", move |pi| {
        pi_coding_agent::bundled_extensions::codex_image_generation::codex_image_generation_extension(pi, &options)
            .expect("image generation extension")
    })
    .await
}

fn model_with(api: &str, provider: &str) -> pi_ai::types::Model {
    let mut model = test_model(false);
    model.api = api.to_owned();
    model.provider = provider.to_owned();
    model
}

type SelectedImageModelCapture = Arc<Mutex<Option<(String, String, Option<JsString>)>>>;

async fn selected_image_model(settings: json::JsValue) -> (String, String, Option<JsString>) {
    let selected: SelectedImageModelCapture = Arc::new(Mutex::new(None));
    let capture = Arc::clone(&selected);
    let run_generation: RunImageGeneration = Arc::new(move |request: ImageGenerationRequest, _ctx| {
        *capture.lock().unwrap() = Some((request.model.provider, request.model.id, request.api_key));
        Box::pin(async {
            Ok(GeneratedImage {
                image: ImageContent::new("aW1hZ2U=", "image/png"),
                model: None,
                billing: None,
            })
        })
    });
    let output = tempfile::tempdir().expect("temporary image directory");
    let runtime = create_extension_runtime();
    let extension = load_image_gen(
        &runtime,
        ImageGenerationToolOptions {
            run_generation: Some(run_generation),
            timeout_ms: None,
        },
    )
    .await;
    let mut options = HarnessOptions::new(output.path().to_str().expect("utf-8 temporary directory"));
    options.model = Some(model_with("anthropic-messages", "anthropic"));
    options.settings = Some(settings.as_object().expect("settings object").clone());
    options.auth = oauth_auth("openai-codex", "test-key");
    let harness = Harness::new(vec![extension.clone()], runtime, options).await;
    let tool = extension
        .read()
        .tools
        .get("image_gen")
        .expect("image_gen tool")
        .definition
        .clone();

    (tool.execute)(
        "call-1".to_owned(),
        json!({"prompt": "A simple blue circle"}),
        None,
        None,
        Some(harness.context()),
    )
    .await
    .expect("execute image generation");
    selected.lock().unwrap().clone().expect("selected request model")
}

#[path = "codex_hosted_tools/part_1.rs"]
mod part_1;

#[path = "codex_hosted_tools/part_2.rs"]
mod part_2;

#[path = "codex_hosted_tools/proxy_images.rs"]
mod proxy_images;

#[path = "codex_hosted_tools/web_search.rs"]
mod web_search;
