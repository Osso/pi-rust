//! Bundled `codex-image-generation` extension
//! (`packages/coding-agent/extensions/codex-image-generation/src/index.ts`).

use super::hosted_deadline::{format_timeout, spawn_deadline};
use super::hosted_request::{
    complete_hosted_request, required_trimmed_param, resolve_hosted_model, resolve_hosted_request_auth,
    single_prompt_context,
};
use std::sync::Arc;

use pi_agent_core::AgentToolResult;
use pi_ai::api::missing_api_key::missing_api_key_message;
use pi_ai::api::openai_sdk::{SdkClient, SdkClientConfig, format_request_error};
use pi_ai::request::{BoxFuture, ProviderRequestOptions};
use pi_ai::types::{ImageContent, Model, ProviderEnv, ProviderHeaders, TextContent, TextOrImageContent};
use pi_ai::utils::node_http_proxy::proxy_fetch;
use pi_js_compat::abort::AbortSignal;
use pi_js_compat::js_format;
use pi_js_compat::node_fs::node_file_write_error_record;
use pi_js_compat::{
    js_json,
    js_json::{JsString, JsValue as Value, encode_node_utf8},
};
use serde_json::json as schema_json;

use crate::core::extensions::types::{ExtensionApi, ExtensionContext, HandlerError, ToolDefinition};
use crate::core::tools::node_fs::node_fs_error;
use crate::utils::clipboard_image::extension_for_image_mime_type;
use crate::utils::mime::detect_supported_image_mime_type;
use crate::utils::paths::node_join;

const DEFAULT_IMAGE_GENERATION_TIMEOUT_MS: u64 = 300_000;
/// The Codex subscription answers with this model whatever name was requested.
const SUBSCRIPTION_IMAGE_MODEL: &str = "gpt-image-2-codex";

/// The value of the tool's `model` parameter.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ImageModelChoice {
    GptImage,
    NanoBanana,
}

impl ImageModelChoice {
    const DEFAULT_NAME: &str = "gpt-image-2.6";
    const NANO_BANANA_NAME: &str = "nano-banana-3";

    fn from_params(params: &Value) -> Result<Self, HandlerError> {
        match params.get("model") {
            None => Ok(Self::GptImage),
            Some(Value::String(name)) if *name == Self::DEFAULT_NAME => Ok(Self::GptImage),
            Some(Value::String(name)) if *name == Self::NANO_BANANA_NAME => Ok(Self::NanoBanana),
            Some(_) => Err(HandlerError::new(format!(
                "image_gen model must be {} or {}",
                Self::DEFAULT_NAME,
                Self::NANO_BANANA_NAME
            ))),
        }
    }

    /// The model name at the proxy, which bills both models to paid accounts.
    fn proxy_model(self) -> &'static str {
        match self {
            Self::GptImage => "gpt-image-2.6-sunburst",
            Self::NanoBanana => "openrouter-gmail/google/gemini-nano-banana-3",
        }
    }

    fn proxy_request(self, prompt: JsString) -> Value {
        match self {
            Self::GptImage => js_json!({
                "model": self.proxy_model(),
                "prompt": prompt,
                "size": "auto",
                "quality": "medium",
                "output_format": "png",
            }),
            // OpenRouter refuses `size`, `quality` and `output_format` for this model.
            Self::NanoBanana => js_json!({
                "model": self.proxy_model(),
                "prompt": prompt,
                "resolution": "2K",
                "aspect_ratio": "3:2",
            }),
        }
    }

    /// The model line of a result whose reply names no model.
    fn unreported_model(self) -> JsString {
        match self {
            Self::GptImage => "not reported".into(),
            Self::NanoBanana => js_format!("{} (requested; the reply names no model)", self.proxy_model()),
        }
    }
}

#[derive(Clone)]
pub struct ImageGenerationRequest {
    pub prompt: JsString,
    pub image_model: ImageModelChoice,
    pub model: Model,
    pub api_key: Option<JsString>,
    pub headers: Option<ProviderHeaders>,
    pub env: Option<ProviderEnv>,
    pub signal: Option<AbortSignal>,
}

pub struct GeneratedImage {
    pub image: ImageContent,
    /// The model named in a proxy reply; the hosted Codex tool reports none.
    pub model: Option<JsString>,
    /// `size`, `quality` and `usage` of a proxy reply, from which the price of the image is calculated.
    pub billing: Option<Value>,
}

pub type RunImageGeneration = Arc<
    dyn Fn(ImageGenerationRequest, ExtensionContext) -> BoxFuture<'static, Result<GeneratedImage, JsString>>
        + Send
        + Sync,
>;

#[derive(Clone, Default)]
pub struct ImageGenerationToolOptions {
    pub run_generation: Option<RunImageGeneration>,
    pub timeout_ms: Option<u64>,
}

pub fn is_openai_hosted_image_generation_model(model: Option<&Model>) -> bool {
    model.is_some_and(|model| {
        model.api == "openai-codex-responses"
            && matches!(
                model.provider.as_str(),
                "openai-codex" | "openai-codex-gc" | "openai-codex-team"
            )
    })
}

pub fn add_image_generation_tool_to_payload(payload: &Value) -> Option<Value> {
    let object = payload.as_object()?;
    let tools = object
        .get("tools")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let tools_without_function: Vec<Value> = tools
        .iter()
        .filter(|tool| !is_function_image_generation_tool(tool))
        .cloned()
        .collect();
    if tools_without_function.iter().any(is_hosted_image_generation_tool) {
        if tools_without_function.len() == tools.len() {
            return None;
        }
        let mut updated = object.clone();
        updated.insert("tools".into(), Value::Array(tools_without_function));
        return Some(Value::Object(updated));
    }
    let mut updated_tools = tools_without_function;
    updated_tools.push(js_json!({"type": "image_generation", "output_format": "png"}));
    let mut updated = object.clone();
    updated.insert("tools".into(), Value::Array(updated_tools));
    Some(Value::Object(updated))
}

fn is_hosted_image_generation_tool(value: &Value) -> bool {
    value.get("type").and_then(Value::as_string) == Some(&JsString::from("image_generation"))
}

fn is_function_image_generation_tool(value: &Value) -> bool {
    value.get("type").and_then(Value::as_string) == Some(&JsString::from("function"))
        && value.get("name").and_then(Value::as_string) == Some(&JsString::from("image_gen"))
}

fn resolve_image_generation_model(
    ctx: &ExtensionContext,
    image_model: ImageModelChoice,
) -> Result<Model, HandlerError> {
    let proxy_session_model = ctx.model()?.filter(|model| model.provider == "proxy");
    if proxy_session_model.is_some() || image_model == ImageModelChoice::NanoBanana {
        return resolve_proxy_image_model(ctx, proxy_session_model);
    }
    resolve_hosted_model(
        ctx,
        is_openai_hosted_image_generation_model,
        "image_gen needs a logged-in Codex model as defaultModel or in enabledModels (pi login openai-codex)",
    )
}

/// The Images API is below the OpenAI base URL. A proxy model of another API, such as Claude,
/// can have a different base URL, so an OpenAI model of the proxy supplies the route.
fn resolve_proxy_image_model(ctx: &ExtensionContext, session_model: Option<Model>) -> Result<Model, HandlerError> {
    if let Some(model) = session_model.filter(has_openai_base_url) {
        return Ok(model);
    }
    ctx.model_registry()?
        .get_all()
        .into_iter()
        .find(|model| model.provider == "proxy" && has_openai_base_url(model))
        .ok_or_else(|| HandlerError::new("image_gen needs an OpenAI model in the proxy provider"))
}

fn has_openai_base_url(model: &Model) -> bool {
    matches!(model.api.as_str(), "openai-completions" | "openai-responses")
}

async fn execute_image_generation(
    params: &Value,
    ctx: &ExtensionContext,
    signal: Option<AbortSignal>,
    run_generation: &RunImageGeneration,
    timeout_ms: u64,
) -> Result<GeneratedImage, HandlerError> {
    let prompt = required_trimmed_param(params, "prompt", "image_gen prompt is required")?;
    let image_model = ImageModelChoice::from_params(params)?;
    let model = resolve_image_generation_model(ctx, image_model)?;
    let auth = resolve_hosted_request_auth(ctx, &model).await?;
    let timeout_message = JsString::from(format!(
        "OpenAI hosted image generation timed out after {}",
        format_timeout(timeout_ms)
    ));
    let caller_signal = signal.clone();
    let (combined, timeout_signal, timer) = spawn_deadline(signal, timeout_ms, timeout_message.clone());
    let result = run_generation(
        ImageGenerationRequest {
            prompt: prompt.to_owned(),
            image_model,
            model,
            api_key: auth.api_key,
            headers: auth.headers,
            env: auth.env,
            signal: Some(combined),
        },
        ctx.clone(),
    )
    .await;
    timer.abort();
    let caller_aborted = caller_signal.as_ref().is_some_and(AbortSignal::aborted);
    let deadline_expired = timeout_signal.aborted() && !caller_aborted;
    match result {
        Ok(image) => Ok(image),
        Err(_) if deadline_expired => Err(HandlerError::new(timeout_message)),
        Err(error) => Err(HandlerError::from(error)),
    }
}

const NO_IMAGE_MESSAGE: &str = "OpenAI hosted image generation returned no image";

fn save_generated_image(image: &ImageContent, cwd: &JsString) -> Result<JsString, HandlerError> {
    let bytes = pi_js_compat::base64::buffer_from_base64(&*image.data);
    if bytes.is_empty() {
        return Err(HandlerError::new(NO_IMAGE_MESSAGE));
    }
    let mut random = [0u8; 8];
    getrandom::fill(&mut random).expect("OS random source must be available");
    let name = random.iter().map(|byte| format!("{byte:02x}")).collect::<String>();
    let extension = extension_for_image_mime_type(image.mime_type.clone()).unwrap_or("png");
    let output_path = node_join(cwd.clone(), js_format!("image-gen-{}.{}", name, extension));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(encode_node_utf8(&output_path))
        .map_err(|error| HandlerError::new(node_fs_error(&error, "open", &output_path)))?;
    std::io::Write::write_all(&mut file, &bytes)
        .map_err(|error| HandlerError::new(node_file_write_error_record(&error).message))?;
    Ok(output_path)
}

fn hosted_image_generation_provider_options(request: &ImageGenerationRequest) -> ProviderRequestOptions {
    ProviderRequestOptions {
        signal: request.signal.clone(),
        api_key: request.api_key.clone(),
        headers: request.headers.clone(),
        env: request.env.clone(),
        on_payload: Some(Arc::new(|payload, _model| {
            Box::pin(async move { Ok(add_image_generation_tool_to_payload(&payload)) })
        })),
        ..Default::default()
    }
}

/// Names the keys of the reply item, never their values: the image can be billed already.
fn missing_image_message(item: &Value) -> JsString {
    let keys = item
        .as_object()
        .map(|item| item.keys().cloned().collect::<Vec<_>>())
        .unwrap_or_default();
    js_format!(
        "{}: the reply item has no b64_json (keys: {})",
        NO_IMAGE_MESSAGE,
        JsString::join(keys.iter(), ", ")
    )
}

async fn generate_proxy_image(request: ImageGenerationRequest) -> Result<GeneratedImage, JsString> {
    let api_key = request
        .api_key
        .filter(|key| !key.is_empty())
        .ok_or_else(|| missing_api_key_message(&request.model.provider))?;
    let client = SdkClient::new(SdkClientConfig {
        api_key,
        base_url: request.model.base_url,
        default_headers: request.headers.unwrap_or_default(),
        timeout_ms: None,
        fetch: Some(proxy_fetch(request.env)),
    });
    let params = request.image_model.proxy_request(request.prompt);
    let response = client
        .generate_image(params, request.signal)
        .await
        .map_err(|error| format_request_error(&error, Some("Proxy image generation failed")))?;
    let model = response.data["model"].as_string().cloned();
    if model.as_ref().is_some_and(|model| *model == SUBSCRIPTION_IMAGE_MODEL) {
        return Err(js_format!(
            "Proxy image generation used {} instead of {}; the image was not saved",
            SUBSCRIPTION_IMAGE_MODEL,
            request.image_model.proxy_model()
        ));
    }
    let item = &response.data["data"][0];
    let encoded = item["b64_json"]
        .as_string()
        .ok_or_else(|| missing_image_message(item))?;
    let data = encoded.to_utf8().map_err(|_| NO_IMAGE_MESSAGE)?;
    let bytes = pi_js_compat::base64::buffer_from_base64(&data);
    let mime_type = detect_supported_image_mime_type(&bytes)
        .ok_or("Proxy image generation returned data that is not a PNG, JPEG, GIF or WebP picture")?;
    Ok(GeneratedImage {
        image: ImageContent::new(data, mime_type),
        model: Some(model.unwrap_or_else(|| request.image_model.unreported_model())),
        billing: Some(pi_js_compat::js_json!({
            "size": response.data["size"].clone(),
            "quality": response.data["quality"].clone(),
            "usage": response.data["usage"].clone(),
        })),
    })
}

async fn run_image_generation(request: ImageGenerationRequest) -> Result<GeneratedImage, JsString> {
    if request.model.provider == "proxy" {
        return generate_proxy_image(request).await;
    }
    let context = single_prompt_context(
        "Generate the requested image. Use the hosted image generation tool and return the generated image.",
        request.prompt.clone(),
    );
    let provider_options = hosted_image_generation_provider_options(&request);
    let message = complete_hosted_request(
        request.model,
        context,
        provider_options,
        "OpenAI hosted image generation failed",
    )
    .await?;
    let image = message.image_generation_result.ok_or(NO_IMAGE_MESSAGE)?;
    Ok(GeneratedImage {
        image,
        model: None,
        billing: None,
    })
}

fn image_generation_schema() -> serde_json::Value {
    schema_json!({
        "type": "object",
        "required": ["prompt"],
        "properties": {
            "prompt": {
                "type": "string",
                "description": "Detailed description of the image to generate."
            },
            "model": {
                "type": "string",
                "enum": [ImageModelChoice::DEFAULT_NAME, ImageModelChoice::NANO_BANANA_NAME],
                "description": "Default gpt-image-2.6: adds fewer elements that you did not ask for. nano-banana-3: better icons and column widths and a larger picture, always landscape 3:2, at about twice the price; use it when these matter or the user asks for it."
            }
        }
    })
}

pub fn create_image_generation_tool_definition(options: &ImageGenerationToolOptions) -> ToolDefinition {
    let run_generation = options
        .run_generation
        .clone()
        .unwrap_or_else(|| Arc::new(|request, _ctx| Box::pin(run_image_generation(request))));
    let timeout_ms = options.timeout_ms.unwrap_or(DEFAULT_IMAGE_GENERATION_TIMEOUT_MS);
    ToolDefinition {
        name: "image_gen".to_owned(),
        label: "Image Generation".into(),
        description:
            "Generate a picture and save it in the working directory. A failed call is not repeated with another model."
                .into(),
        prompt_snippet: Some("Generate an image from a detailed prompt.".into()),
        prompt_guidelines: Some(vec![
            "Use image_gen when the user asks to create a new image.".into(),
            "Describe composition, subject, style, lighting, palette, and constraints in the prompt.".into(),
        ]),
        approval_required: Some(true),
        approval_kind: None,
        parameters: image_generation_schema(),
        render_shell: None,
        prepare_arguments: None,
        prepare_execution: None,
        execution_mode: None,
        execute: image_generation_execute(run_generation, timeout_ms),
        render_call: None,
        render_result: None,
    }
}

fn image_generation_execute(
    run_generation: RunImageGeneration,
    timeout_ms: u64,
) -> crate::core::extensions::types::ToolExecute {
    Arc::new(move |_tool_call_id, params, signal, _on_update, ctx| {
        let run_generation = run_generation.clone();
        Box::pin(async move {
            let ctx = crate::core::extensions::types::require_extension_context(ctx)?;
            let GeneratedImage { image, model, billing } =
                execute_image_generation(&params, &ctx, signal, &run_generation, timeout_ms).await?;
            let output_path = save_generated_image(&image, &ctx.cwd()?)?;
            let mut text = js_format!("Generated image: {}", output_path);
            if let Some(model) = model {
                text = text + "\nModel: " + model;
            }
            Ok(AgentToolResult {
                content: vec![
                    TextOrImageContent::Text(TextContent::new(text)),
                    TextOrImageContent::Image(image),
                ],
                details: billing,
                is_error: None,
                terminate: None,
            })
        })
    })
}

/// Bundled `codex-image-generation` extension.
pub fn codex_image_generation_extension(
    pi: &ExtensionApi,
    options: &ImageGenerationToolOptions,
) -> Result<(), HandlerError> {
    pi.register_tool(create_image_generation_tool_definition(options))
}

/// Registers the extension factory under `<first-party:codex-image-generation>`.
pub fn register(registry: &mut crate::core::extensions::loader::ExtensionRegistry) {
    registry.register(
        "<first-party:codex-image-generation>",
        Arc::new(|pi| {
            let result = codex_image_generation_extension(pi, &ImageGenerationToolOptions::default());
            Box::pin(async move { result })
        }),
    );
}

#[cfg(test)]
mod lossless_tests {
    use super::*;
    #[test]
    fn hosted_payload_keeps_raw_content_and_tool_arguments() {
        let payload = pi_js_compat::js_json::parse_lossless(
            r#"{"input":"\ud800","tools":[{"type":"function","name":"keep","parameters":{"label":"\udc00"}}]}"#,
        )
        .unwrap();
        let changed = add_image_generation_tool_to_payload(&payload).unwrap();
        assert_eq!(changed["input"], payload["input"]);
        assert_eq!(changed["tools"][0], payload["tools"][0]);
    }
}
