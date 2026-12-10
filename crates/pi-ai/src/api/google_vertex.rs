//! Port of `packages/ai/src/api/google-vertex.ts`.

use pi_js_compat::js_json::JsString;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::api::google_client::{GoogleClient, spawn_generate_stream};
use crate::api::google_generative_ai::GoogleThinkingOptions;
use crate::api::google_shared::{
    GoogleThinkingLevel, is_gemini3_flash_id, is_gemini3_pro_id, is_gemini4_id, map_google_thinking_level,
    model_thinking_level, prepare_generate_content_params, thinking_effort_name,
};
use crate::api::lazy::{LazyApi, lazy_api};
use crate::api::simple_options::build_base_options;
use crate::models::clamp_thinking_level;
use crate::request::{ProviderStreams, SimpleStreamOptions, StreamOptions, error_stream};
use crate::types::{Context, Model, ModelThinkingLevel, ProviderEnv, ThinkingBudgets};
use crate::utils::event_stream::AssistantMessageEventStream;
use crate::utils::provider_env::get_provider_env_value;

const GCP_VERTEX_CREDENTIALS_MARKER: &str = "gcp-vertex-credentials";

/// Options for the Google Vertex adapter.
#[derive(Clone, Default)]
pub struct GoogleVertexOptions {
    pub stream: StreamOptions,
    pub tool_choice: Option<String>,
    pub thinking: Option<GoogleThinkingOptions>,
    pub project: Option<String>,
    pub location: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GoogleVertexOptionsExtra {
    #[serde(default)]
    tool_choice: Option<String>,
    #[serde(default)]
    thinking: Option<GoogleThinkingOptions>,
    #[serde(default)]
    project: Option<String>,
    #[serde(default)]
    location: Option<String>,
}

impl GoogleVertexOptions {
    /// Parse the API-specific fields carried by [`StreamOptions::extra`].
    pub fn from_stream_options(stream: StreamOptions) -> Result<Self, String> {
        let extra: GoogleVertexOptionsExtra =
            serde_json::from_value(Value::Object(stream.extra.clone())).map_err(|error| error.to_string())?;
        Ok(Self {
            stream,
            tool_choice: extra.tool_choice,
            thinking: extra.thinking,
            project: extra.project,
            location: extra.location,
        })
    }
}

/// `stream()`.
pub fn stream(model: Model, context: Context, options: StreamOptions) -> AssistantMessageEventStream {
    let options = match GoogleVertexOptions::from_stream_options(options) {
        Ok(options) => options,
        Err(message) => return error_stream(&model, &message),
    };
    run_stream(model, context, options)
}

/// `streamSimple()`.
pub fn stream_simple(model: Model, context: Context, options: SimpleStreamOptions) -> AssistantMessageEventStream {
    let base = build_base_options(&model, &context, Some(&options), None);
    let thinking = match simple_vertex_thinking_options(&model, &options) {
        Ok(thinking) => thinking,
        Err(error) => return error_stream(&model, &error.message),
    };
    // Base options omit `project` and `location`, so simple streaming uses
    // the environment-provided Vertex project and location.
    run_stream(
        model,
        context,
        GoogleVertexOptions {
            stream: base,
            tool_choice: None,
            thinking: Some(thinking),
            project: None,
            location: None,
        },
    )
}

/// Thinking options for `streamSimple()`; disabled when no reasoning level is requested.
fn simple_vertex_thinking_options(
    model: &Model,
    options: &SimpleStreamOptions,
) -> Result<GoogleThinkingOptions, crate::api::google_shared::GoogleRequestError> {
    let Some(reasoning) = options.reasoning else {
        return Ok(GoogleThinkingOptions {
            enabled: false,
            budget_tokens: None,
            level: None,
        });
    };
    let clamped = clamp_thinking_level(model, model_thinking_level(reasoning));
    let effort = if clamped == ModelThinkingLevel::Off {
        ModelThinkingLevel::High
    } else {
        clamped
    };
    if is_gemini3_pro_id(&model.id) || is_gemini3_flash_id(&model.id) || is_gemini4_id(&model.id) {
        let level = get_gemini3_thinking_level(effort, model)
            .map(|fallback| map_google_thinking_level(model, effort, fallback))
            .transpose()?;
        return Ok(GoogleThinkingOptions {
            enabled: true,
            budget_tokens: None,
            level,
        });
    }
    Ok(GoogleThinkingOptions {
        enabled: true,
        budget_tokens: get_google_budget(model, effort, options.thinking_budgets.as_ref()),
        level: None,
    })
}

/// `ProviderStreams` adapter for `googleVertexApi()`.
#[derive(Debug, Clone, Copy, Default)]
pub struct GoogleVertexApi;

impl ProviderStreams for GoogleVertexApi {
    fn stream(
        &self,
        model: Model,
        context: Context,
        options: StreamOptions,
    ) -> Result<AssistantMessageEventStream, crate::request::CallbackError> {
        Ok(stream(model, context, options))
    }

    fn stream_simple(
        &self,
        model: Model,
        context: Context,
        options: SimpleStreamOptions,
    ) -> Result<AssistantMessageEventStream, crate::request::CallbackError> {
        Ok(stream_simple(model, context, options))
    }
}

/// `googleVertexApi()` from `google-vertex.lazy.ts`.
pub fn google_vertex_api() -> LazyApi {
    lazy_api(std::sync::Arc::new(|| {
        Box::pin(async { Ok(std::sync::Arc::new(GoogleVertexApi) as std::sync::Arc<dyn ProviderStreams>) })
    }))
}

fn run_stream(model: Model, context: Context, options: GoogleVertexOptions) -> AssistantMessageEventStream {
    let request = options.stream.request.clone();
    let prepare_model = model.clone();
    spawn_generate_stream("google-vertex", model, request, async move {
        let client = resolve_client(&prepare_model, &options)?;
        let params = prepare_generate_content_params(
            &prepare_model,
            &context,
            &options.stream,
            options.tool_choice.as_deref(),
            || thinking_config(&prepare_model, options.thinking.as_ref()),
        )
        .await?;
        Ok((client, params))
    })
}

fn resolve_client(
    model: &Model,
    options: &GoogleVertexOptions,
) -> Result<GoogleClient, pi_js_compat::js_json::JsString> {
    if let Some(api_key) = resolve_api_key(options) {
        return Ok(GoogleClient::vertex_api_key(
            model,
            &api_key,
            options.stream.request.headers.as_ref(),
        ));
    }
    let project = project_from_options_or_env(options)?;
    let location = location_from_options_or_env(options)?;
    GoogleClient::vertex_adc(
        model,
        &project,
        &location,
        options.stream.request.headers.as_ref(),
        options.stream.request.env.as_ref(),
    )
    .map_err(|error| error.message)
}

fn thinking_config(model: &Model, thinking: Option<&GoogleThinkingOptions>) -> Option<Value> {
    if crate::api::google_shared::uses_server_managed_thinking(&model.id) {
        return None;
    }
    let thinking = thinking?;
    if thinking.enabled && model.reasoning {
        let mut config = Map::new();
        config.insert("includeThoughts".to_owned(), Value::Bool(true));
        if let Some(level) = thinking.level {
            // `THINKING_LEVEL_MAP` maps each level onto the identical Google enum value.
            config.insert("thinkingLevel".to_owned(), json!(level));
        } else if let Some(budget) = thinking.budget_tokens {
            config.insert("thinkingBudget".to_owned(), json!(budget));
        }
        return Some(Value::Object(config));
    }
    if model.reasoning && !thinking.enabled {
        return Some(get_disabled_thinking_config(model));
    }
    None
}

fn get_disabled_thinking_config(model: &Model) -> Value {
    if is_gemini3_pro_id(&model.id) || model.id == "gemini-3.7-flash" || is_gemini4_id(&model.id) {
        return json!({"thinkingLevel": GoogleThinkingLevel::Low});
    }
    if is_gemini3_flash_id(&model.id) {
        return json!({"thinkingLevel": GoogleThinkingLevel::Minimal});
    }
    json!({"thinkingBudget": 0})
}

fn get_gemini3_thinking_level(effort: ModelThinkingLevel, model: &Model) -> Option<GoogleThinkingLevel> {
    let effort = thinking_effort_name(effort)?;
    if is_gemini3_pro_id(&model.id) {
        return Some(match effort {
            "minimal" | "low" => GoogleThinkingLevel::Low,
            _ => GoogleThinkingLevel::High,
        });
    }
    Some(match effort {
        "minimal" if is_gemini4_id(&model.id) => GoogleThinkingLevel::Low,
        "minimal" => GoogleThinkingLevel::Minimal,
        "low" => GoogleThinkingLevel::Low,
        "medium" => GoogleThinkingLevel::Medium,
        _ => GoogleThinkingLevel::High,
    })
}

fn get_google_budget(
    model: &Model,
    effort: ModelThinkingLevel,
    custom_budgets: Option<&ThinkingBudgets>,
) -> Option<f64> {
    let effort = thinking_effort_name(effort)?;
    if let Some(budget) = custom_budgets.and_then(|budgets| match effort {
        "minimal" => budgets.minimal,
        "low" => budgets.low,
        "medium" => budgets.medium,
        _ => budgets.high,
    }) {
        return Some(budget);
    }
    let budgets: [f64; 4] = if model.id.contains("2.5-pro") {
        [128.0, 2048.0, 8192.0, 32768.0]
    } else if model.id.contains("2.5-flash") {
        [128.0, 2048.0, 8192.0, 24576.0]
    } else {
        return Some(-1.0);
    };
    Some(match effort {
        "minimal" => budgets[0],
        "low" => budgets[1],
        "medium" => budgets[2],
        _ => budgets[3],
    })
}

fn resolve_api_key(options: &GoogleVertexOptions) -> Option<JsString> {
    let api_key = options.stream.request.api_key.as_ref()?.trim();
    if api_key.is_empty() || api_key == GCP_VERTEX_CREDENTIALS_MARKER || is_placeholder_api_key(&api_key) {
        return None;
    }
    Some(api_key)
}

fn is_placeholder_api_key(api_key: &JsString) -> bool {
    api_key
        .strip_prefix('<')
        .and_then(|rest| rest.strip_suffix('>'))
        .is_some_and(|inner| !inner.is_empty() && !inner.contains('>'))
}

fn project_from_options_or_env(options: &GoogleVertexOptions) -> Result<JsString, String> {
    let env: Option<&ProviderEnv> = options.stream.request.env.as_ref();
    options
        .project
        .clone()
        .filter(|project| !project.is_empty())
        .map(JsString::from)
        .or_else(|| get_provider_env_value("GOOGLE_CLOUD_PROJECT", env))
        .or_else(|| get_provider_env_value("GCLOUD_PROJECT", env))
        .ok_or_else(|| {
            "Vertex AI requires a project ID. Set GOOGLE_CLOUD_PROJECT/GCLOUD_PROJECT or pass project in options."
                .to_owned()
        })
}

fn location_from_options_or_env(options: &GoogleVertexOptions) -> Result<JsString, String> {
    let env: Option<&ProviderEnv> = options.stream.request.env.as_ref();
    options
        .location
        .clone()
        .filter(|location| !location.is_empty())
        .map(JsString::from)
        .or_else(|| get_provider_env_value("GOOGLE_CLOUD_LOCATION", env))
        .ok_or_else(|| {
            "Vertex AI requires a location. Set GOOGLE_CLOUD_LOCATION or pass location in options.".to_owned()
        })
}
