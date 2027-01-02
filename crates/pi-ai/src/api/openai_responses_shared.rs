//! Message/tool conversion and the Responses SSE state machine. Request bodies
//! are built as JSON values to preserve the exact wire shape.

use crate::api::openai_sdk::{
    SdkClient, SdkError, SdkResponse, format_callback_error, format_request_error, format_sdk_error,
    ingress_metadata_text, validate_metadata_fields,
};
use pi_js_compat::js_json::{JsObject, JsString, stringify_object_lossless};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, OnceLock};

use pi_js_compat::abort::AbortSignal;
use pi_js_compat::js_json::JsValue;
use serde_json::Value;

use crate::api::transform_messages::transform_messages_with;
use crate::models::calculate_cost;
use crate::request::{BoxFuture, CallbackError, ProviderRequestOptions};
use crate::types::{
    AssistantContent, AssistantMessage, AssistantMessageEvent, CompatFields, Context, ErrorReason, ImageContent,
    Message, Model, ModelThinkingLevel, ProviderNativeFormat, ProviderResponse, StopReason, TextContent,
    TextSignatureV1, TextSignatureVersion, ThinkingContent, Tool, ToolCall, Usage, UsageCost,
};
use crate::utils::event_stream::AssistantMessageEventSender;
use crate::utils::hash::{sanitize_and_truncate_tool_call_id, short_hash};
use crate::utils::headers::headers_to_record;
use crate::utils::json_parse::{
    parse_streaming_tool_arguments, parse_tool_call_argument_parts, update_streaming_tool_arguments,
};
use crate::utils::provider_retry::{ProviderRequestError, ProviderRetryOptions, retry_provider_request};
use crate::utils::retry_after::{get_retry_after_ms_from_text, provider_request_retry_after_ms};
use crate::utils::sanitize_unicode::sanitize_surrogates;

mod citations;
mod messages;
mod stream;

use citations::{
    CitationTextState, create_citation_text_state, normalize_citation_text, normalize_citation_text_delta,
};
pub use messages::{convert_responses_messages, convert_responses_tools};
pub(super) use stream::append_reasoning_params;
pub(crate) use stream::validate_responses_metadata;
pub use stream::{cancelled, process_responses_stream, push_responses_done};

const RAW_ANNOTATION_START: char = '\u{e200}';
const RAW_ANNOTATION_END: char = '\u{e201}';
const RAW_ANNOTATION_SEPARATOR: char = '\u{e202}';
const RAW_CITATION_PREFIX: &str = "\u{e200}cite\u{e202}";
const NO_SPACE_BEFORE: [char; 9] = ['.', ',', ';', ':', '!', '?', ')', ']', '}'];
const NO_SPACE_AFTER: [char; 3] = ['(', '[', '{'];

pub type ResolveServiceTier = Arc<dyn Fn(Option<&str>, Option<&str>) -> Option<String> + Send + Sync>;
pub type ApplyServiceTierPricing = Arc<dyn Fn(&mut Usage, Option<&str>) + Send + Sync>;

/// `OpenAIResponsesStreamOptions`.
#[derive(Clone, Default)]
pub struct OpenAIResponsesStreamOptions {
    pub service_tier: Option<String>,
    pub resolve_service_tier: Option<ResolveServiceTier>,
    pub apply_service_tier_pricing: Option<ApplyServiceTierPricing>,
}

/// `ConvertResponsesMessagesOptions`.
#[derive(Clone, Default)]
pub struct ConvertResponsesMessagesOptions {
    pub include_system_prompt: Option<bool>,
}

/// `ConvertResponsesToolsOptions`.
#[derive(Clone, Default)]
pub struct ConvertResponsesToolsOptions {
    /// Outer `None` = absent, `Some(None)` = explicit `null`.
    pub strict: Option<Option<bool>>,
}

pub(crate) enum ResponsesFailure {
    Sdk(SdkError),
    Request(Box<ProviderRequestError<CallbackError>>),
    Message(JsString),
}

impl ResponsesFailure {
    fn format(self, prefix: &str) -> JsString {
        match self {
            Self::Sdk(error) => format_sdk_error(&error, Some(prefix)),
            Self::Request(error) => format_request_error(&error, Some(prefix)),
            Self::Message(message) => message,
        }
    }

    fn retry_after_ms(&self) -> Option<f64> {
        match self {
            Self::Sdk(error) => error.retry_after_ms(),
            Self::Message(message) => get_retry_after_ms_from_text(Some(message)),
            Self::Request(error) => provider_request_retry_after_ms(error.as_ref()),
        }
    }

    pub(crate) fn emit<P: AsRef<str>>(
        self,
        error_prefix: impl FnOnce() -> P,
        signal: Option<&AbortSignal>,
        mut output: AssistantMessage,
        sender: &AssistantMessageEventSender,
    ) {
        for block in &mut output.content {
            match block {
                AssistantContent::Text(block) => block.index = None,
                AssistantContent::Thinking(block) => block.index = None,
                AssistantContent::HostedTool(block) => {
                    block.index = None;
                    block.partial_json = None;
                }
                AssistantContent::ToolCall(block) => {
                    block.index = None;
                    block.partial_json = None;
                }
            }
        }
        let reason = if signal.is_some_and(AbortSignal::aborted) {
            output.stop_reason = StopReason::Aborted;
            ErrorReason::Aborted
        } else {
            output.stop_reason = StopReason::Error;
            ErrorReason::Error
        };
        let retry_after_ms = self.retry_after_ms();
        let error_message = self.format(error_prefix().as_ref());
        output.retry_after_ms = retry_after_ms.or_else(|| get_retry_after_ms_from_text(Some(&error_message)));
        output.error_message = Some(error_message);
        sender.push(AssistantMessageEvent::Error {
            reason,
            error: output.clone(),
        });
        sender.end(Some(output));
    }
}

impl From<ResponsesStreamFailure<SdkError>> for ResponsesFailure {
    fn from(failure: ResponsesStreamFailure<SdkError>) -> Self {
        match failure {
            ResponsesStreamFailure::Source(error) => Self::Sdk(error),
            ResponsesStreamFailure::Message(message) => Self::Message(message),
        }
    }
}

pub(crate) async fn open_responses_stream<P: AsRef<str>>(
    client: &SdkClient,
    mut params: JsValue,
    model: &Model,
    request: &ProviderRequestOptions,
    error_prefix: impl Fn() -> P,
) -> Result<(JsValue, SdkResponse), ResponsesFailure> {
    let callback_failure =
        |error| ResponsesFailure::Message(format_callback_error(&error, Some(error_prefix().as_ref())));
    if let Some(on_payload) = &request.on_payload {
        let replacement = on_payload(params.clone(), model.clone())
            .await
            .map_err(callback_failure)?;
        params = replacement.unwrap_or(params);
    }

    let signal = request.signal.clone();
    let mut retry_count = 0;
    let open_attempt = || {
        let client = client.for_retry(retry_count);
        retry_count += 1;
        let params = params.clone();
        let signal = signal.clone();
        async move { client.create_response_stream(params, signal).await }
    };
    let response = retry_provider_request(open_attempt, ProviderRetryOptions::from_request(request))
        .await
        .map_err(|error| ResponsesFailure::Request(Box::new(error)))?;

    if let Some(on_response) = &request.on_response {
        let metadata = ProviderResponse {
            status: f64::from(response.status),
            headers: headers_to_record(response.headers.clone()),
        };
        on_response(metadata, model.clone()).await.map_err(callback_failure)?;
    }
    Ok((params, response))
}

/// Failure while consuming stream events: either the event source failed or
/// the state machine rejected an event.
#[derive(Debug)]
pub enum ResponsesStreamFailure<E> {
    Source(E),
    Message(JsString),
}

/// Async event source for [`process_responses_stream`].
pub trait ResponsesEventSource {
    type Error;

    fn next_event(&mut self) -> BoxFuture<'_, Result<Option<JsValue>, Self::Error>>;
}

/// In-memory event source used by tests and replay harnesses.
pub struct VecResponsesEventSource {
    events: std::vec::IntoIter<JsValue>,
}

impl VecResponsesEventSource {
    pub fn new<T: Into<JsValue>>(events: Vec<T>) -> Self {
        Self {
            events: events.into_iter().map(Into::into).collect::<Vec<_>>().into_iter(),
        }
    }
}

impl ResponsesEventSource for VecResponsesEventSource {
    type Error = std::convert::Infallible;

    fn next_event(&mut self) -> BoxFuture<'_, Result<Option<JsValue>, Self::Error>> {
        Box::pin(async move { Ok(self.events.next()) })
    }
}

// =============================================================================
// Utilities
// =============================================================================

fn js_string(value: Option<&JsValue>) -> String {
    match value {
        Some(JsValue::String(text)) => text.to_utf8().expect("scalar provider metadata is not UTF-8"),
        Some(JsValue::Null) => "null".to_owned(),
        Some(other) => pi_js_compat::js_json::stringify_lossless(other),
        None => "undefined".to_owned(),
    }
}

fn human_error_text(value: Option<&JsValue>) -> JsString {
    match value {
        Some(JsValue::String(text)) => text.clone(),
        _ => js_string(value).into(),
    }
}

fn is_truthy(value: &JsValue) -> bool {
    match value {
        JsValue::Null => false,
        JsValue::Bool(value) => *value,
        JsValue::Number(number) => *number != 0.0 && !number.is_nan(),
        JsValue::String(text) => !text.is_empty(),
        JsValue::Array(_) | JsValue::Object(_) => true,
    }
}

fn encode_text_signature_v1(id: &str, phase: Option<&str>) -> String {
    let payload = TextSignatureV1 {
        v: TextSignatureVersion,
        id: id.to_owned(),
        phase: phase.map(|phase| match phase {
            "commentary" => crate::types::TextPhase::Commentary,
            _ => crate::types::TextPhase::FinalAnswer,
        }),
    };
    serde_json::to_string(&payload).unwrap_or_default()
}

struct ParsedTextSignature {
    id: String,
    phase: Option<String>,
}

fn parse_reasoning_signature(signature: Option<&str>) -> Option<JsValue> {
    let parsed = pi_js_compat::js_json::parse_lossless(signature?).ok()?;
    parsed
        .get("type")
        .and_then(JsValue::as_string)
        .is_some_and(|kind| kind == "reasoning")
        .then_some(parsed)
}

fn parse_text_signature(signature: Option<&str>) -> Option<ParsedTextSignature> {
    let signature = signature?;
    if signature.starts_with('{')
        && let Ok(Value::Object(parsed)) = serde_json::from_str::<Value>(signature)
        && parsed.get("v").and_then(Value::as_u64) == Some(1)
        && let Some(id) = parsed.get("id").and_then(Value::as_str)
    {
        let phase = match parsed.get("phase").and_then(Value::as_str) {
            Some(phase @ ("commentary" | "final_answer")) => Some(phase.to_owned()),
            _ => None,
        };
        return Some(ParsedTextSignature {
            id: id.to_owned(),
            phase,
        });
    }
    Some(ParsedTextSignature {
        id: signature.to_owned(),
        phase: None,
    })
}

fn convert_tool_result_output(model: &Model, content: &[crate::types::TextOrImageContent]) -> JsValue {
    let text_result = content
        .iter()
        .filter_map(|block| match block {
            crate::types::TextOrImageContent::Text(text) => Some(sanitize_surrogates(&text.text)),
            crate::types::TextOrImageContent::Image(_) => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    let images = content
        .iter()
        .filter_map(|block| match block {
            crate::types::TextOrImageContent::Image(image) => Some(image),
            crate::types::TextOrImageContent::Text(_) => None,
        })
        .collect::<Vec<_>>();
    let has_text = !pi_js_compat::string::js_trim(&text_result).is_empty();

    if images.is_empty() || !model.input.contains(&crate::types::Modality::Image) {
        return tool_result_text_output(text_result, has_text, images.is_empty());
    }

    let mut output = Vec::new();
    if has_text {
        output.push(JsValue::object(vec![
            ("type", JsValue::String("input_text".into())),
            ("text", JsValue::String(sanitize_surrogates(&text_result).into())),
        ]));
    }
    output.extend(images.into_iter().map(messages::responses_input_image));
    JsValue::Array(output)
}

fn tool_result_text_output(text_result: String, has_text: bool, no_images: bool) -> JsValue {
    let text = if has_text {
        text_result
    } else if no_images {
        "(no output)".into()
    } else {
        "(see attached image)".into()
    };
    JsValue::String(sanitize_surrogates(&text).into())
}

/// Scales every cost component by a service-tier multiplier and recomputes the total.
pub(crate) fn scale_usage_cost(usage: &mut Usage, multiplier: f64) {
    if multiplier == 1.0 {
        return;
    }
    usage.cost.input *= multiplier;
    usage.cost.output *= multiplier;
    usage.cost.cache_read *= multiplier;
    usage.cost.cache_write *= multiplier;
    usage.cost.total = usage.cost.input + usage.cost.output + usage.cost.cache_read + usage.cost.cache_write;
}

#[cfg(test)]
mod tests {
    use super::citations::finish_citation_text;
    use super::messages::normalize_id_part;
    use super::*;

    #[test]
    fn normalizes_hosted_search_citations() {
        let text = "Alpha\u{e200}cite\u{e202}turn1a1\u{e201} beta.\u{e200}cite\u{e202}turn2b2\u{e201}Gamma".to_owned();
        assert_eq!(normalize_citation_text(&text.into()), "Alpha beta. Gamma");
    }

    #[test]
    fn keeps_non_citation_annotations() {
        let text = "A\u{e200}other\u{e201}B".to_owned();
        assert_eq!(normalize_citation_text(&text.into()), "A\u{e200}other\u{e201}B");
    }

    #[test]
    fn normalizes_citations_split_across_deltas() {
        let mut state = create_citation_text_state(None);
        let mut output = JsString::default();
        for delta in ["Alpha", "\u{e200}cite", "\u{e202}turn1a1", "\u{e201}", " beta"] {
            let normalized = normalize_citation_text_delta(&state, &delta.into());
            state = normalized.state;
            output.push_str(&normalized.text);
        }
        output.push_str(&finish_citation_text(&state).text);
        assert_eq!(output, "Alpha beta");
    }

    #[test]
    fn id_normalization_matches_openai_shape() {
        assert_eq!(normalize_id_part("a/b+c=="), "a_b_c");
        assert_eq!(
            normalize_id_part(&"x".repeat(70)),
            "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx_tmmpzgchk7t0"
        );
    }
}
