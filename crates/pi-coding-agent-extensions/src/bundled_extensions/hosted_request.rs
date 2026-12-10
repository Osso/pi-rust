//! Request steps shared by the two Codex hosted-tool modules (web search and image generation).
use pi_ai::compat::stream_simple;
use pi_ai::request::{ProviderRequestOptions, SimpleStreamOptions, StreamOptions};
use pi_ai::types::{
    AssistantMessage, Context, Model, ProviderEnv, ProviderHeaders, UserContent, UserMessage, UserRole,
};
use pi_js_compat::js_json::{JsString, JsValue as Value};

use crate::core::extensions::types::{ExtensionContext, HandlerError};
use crate::core::model_registry::ResolvedRequestAuth;

/// The trimmed string parameter `name`; missing, non-string and blank values fail with `missing`.
pub(super) fn required_trimmed_param(params: &Value, name: &str, missing: &str) -> Result<JsString, HandlerError> {
    let value = params
        .get(name)
        .and_then(Value::as_string)
        .cloned()
        .unwrap_or_default()
        .trim();
    if value.is_empty() {
        return Err(HandlerError::new(missing));
    }
    Ok(value)
}

pub(super) struct HostedRequestAuth {
    pub(super) api_key: Option<JsString>,
    pub(super) headers: Option<ProviderHeaders>,
    pub(super) env: Option<ProviderEnv>,
}

pub(super) async fn resolve_hosted_request_auth(
    ctx: &ExtensionContext,
    model: &Model,
) -> Result<HostedRequestAuth, HandlerError> {
    let auth = ctx
        .model_registry()?
        .get_api_key_and_headers(model)
        .await
        .map_err(|error| HandlerError::new(error.message))?;
    match auth {
        ResolvedRequestAuth::Ok {
            api_key, headers, env, ..
        } => Ok(HostedRequestAuth { api_key, headers, env }),
        ResolvedRequestAuth::Err { error } => Err(HandlerError::new(error)),
    }
}

/// A context holding one user `prompt` under `system_prompt`.
pub(super) fn single_prompt_context(system_prompt: &str, prompt: JsString) -> Context {
    Context {
        system_prompt: Some(system_prompt.to_owned().into()),
        messages: vec![pi_ai::types::Message::User(UserMessage {
            role: UserRole::Tag,
            content: UserContent::Text(prompt),
            input_source: None,
            provider_native: None,
            timestamp: pi_js_compat::date::js_now_millis(),
        })],
        tools: None,
    }
}

/// Streams `context` to completion. An error or aborted stop fails with the message's error,
/// or with `failure` when the message has none.
pub(super) async fn complete_hosted_request(
    model: Model,
    context: Context,
    request: ProviderRequestOptions,
    failure: &str,
) -> Result<AssistantMessage, JsString> {
    let options = SimpleStreamOptions {
        stream: StreamOptions {
            request,
            ..Default::default()
        },
        ..Default::default()
    };
    let message = stream_simple(model, context, options)
        .map_err(|error| error.message)?
        .result()
        .await
        .map_err(|failure| failure.message().to_owned())?;
    if matches!(
        message.stop_reason,
        pi_ai::types::StopReason::Error | pi_ai::types::StopReason::Aborted
    ) {
        return Err(message.error_message.unwrap_or_else(|| failure.into()));
    }
    Ok(message)
}
