//! Behavioral tests for the bundled `codex-web-search` and
//! `codex-image-generation` extensions.

use crate::shared_bundled as bundled;
use crate::shared_extensions as support;
use pi_js_compat::js_json::JsString;

use std::sync::{Arc, Mutex};

use bundled::{Harness, HarnessOptions, test_model};
use pi_ai::types::{ImageContent, TextOrImageContent};
use pi_coding_agent::bundled_extensions::codex_image_generation::{
    ImageGenerationRequest, ImageGenerationToolOptions, RunImageGeneration, add_image_generation_tool_to_payload,
    is_openai_hosted_image_generation_model,
};
use pi_coding_agent::bundled_extensions::codex_web_search::{
    RunWebSearch, WebSearchRequest, WebSearchToolOptions, add_anthropic_web_search_tool_to_payload,
    add_web_search_tool_to_payload, is_openai_hosted_web_search_model,
};
use pi_coding_agent::core::auth_storage::AuthStorage;
use pi_coding_agent::core::extensions::ExtensionRuntime;
use pi_coding_agent::core::extensions::{Extension, create_extension_runtime};
use pi_coding_agent::core::model_registry::{
    ExtensionOAuthConfig, ModelRegistry, ProviderConfigInput, ProviderModelInput,
};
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

async fn load_web_search(runtime: &ExtensionRuntime, options: WebSearchToolOptions) -> Extension {
    support::extension(runtime, "/repo", "<first-party:codex-web-search>", move |pi| {
        pi_coding_agent::bundled_extensions::codex_web_search::codex_web_search_extension(pi, &options)
            .expect("web search extension")
    })
    .await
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
type CapturedWebSearchRequest = (String, Option<JsString>, Option<JsString>);

async fn selected_image_model(settings: json::JsValue) -> (String, String, Option<JsString>) {
    let selected: SelectedImageModelCapture = Arc::new(Mutex::new(None));
    let capture = Arc::clone(&selected);
    let run_generation: RunImageGeneration = Arc::new(move |request: ImageGenerationRequest, _ctx| {
        *capture.lock().unwrap() = Some((request.model.provider, request.model.id, request.api_key));
        Box::pin(async { Ok(ImageContent::new("aW1hZ2U=", "image/png")) })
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

/// The provider and model id that `web_search` sends its search to when the session runs a
/// Chat Completions model, given `settings` and a logged-in `openai-codex` account.
async fn selected_web_search_model(settings: json::JsValue) -> (String, String) {
    let selected = Arc::new(Mutex::new(None));
    let capture = Arc::clone(&selected);
    let run_search: RunWebSearch = Arc::new(move |request: WebSearchRequest, _ctx| {
        *capture.lock().unwrap() = Some((request.model.provider, request.model.id));
        Box::pin(async { Ok(JsString::from("results")) })
    });
    let runtime = create_extension_runtime();
    let options = WebSearchToolOptions {
        run_search: Some(run_search),
        timeout_ms: None,
    };
    let extension = load_web_search(&runtime, options).await;
    let mut options = HarnessOptions::new("/repo");
    options.model = Some(model_with("openai-completions", "proxy"));
    options.settings = Some(settings.as_object().expect("settings object").clone());
    options.auth = oauth_auth("openai-codex", "test-key");
    let harness = Harness::new(vec![extension.clone()], runtime, options).await;
    let tool = extension
        .read()
        .tools
        .get("web_search")
        .expect("web_search tool")
        .definition
        .clone();
    let result = (tool.execute)(
        "call-1".to_owned(),
        json!({"query": "pi"}),
        None,
        None,
        Some(harness.context()),
    )
    .await
    .expect("execute web search");
    assert_eq!(text_of(&result), "results");
    selected.lock().unwrap().clone().expect("selected search model")
}

fn gated_web_search_refresh(
    refresh_started: Arc<Mutex<Option<tokio::sync::oneshot::Sender<()>>>>,
    refresh_release: Arc<Mutex<Option<tokio::sync::oneshot::Receiver<()>>>>,
) -> ExtensionOAuthConfig {
    ExtensionOAuthConfig {
        name: "Web search auth race".to_owned(),
        uses_callback_server: None,
        login: Arc::new(|_| Box::pin(async { unreachable!("unused login") })),
        refresh_token: Arc::new(move |_credentials, _signal| {
            let started = refresh_started.lock().unwrap().take().expect("single refresh");
            let release = refresh_release.lock().unwrap().take().expect("single release");
            Box::pin(async move {
                started.send(()).expect("test waits for refresh");
                release.await.expect("test releases refresh");
                Ok(pi_ai::oauth::OAuthCredentials::new(
                    "refresh-token",
                    "key-for-model-a",
                    9_999_999_999_999.0,
                ))
            })
        }),
        get_api_key: Arc::new(|credentials| Ok(credentials.access.clone())),
        modify_models: None,
    }
}

#[path = "codex_hosted_tools/part_1.rs"]
mod part_1;

#[path = "codex_hosted_tools/part_2.rs"]
mod part_2;

#[path = "codex_hosted_tools/proxy_images.rs"]
mod proxy_images;
