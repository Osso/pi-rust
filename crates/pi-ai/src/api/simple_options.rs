//! Port of `packages/ai/src/api/simple-options.ts`.

use crate::request::{SimpleStreamOptions, StreamOptions};
use crate::types::{Context, Model, ModelThinkingLevel, ThinkingBudgets, ThinkingLevel};
use crate::utils::estimate::estimate_context_tokens;

const CONTEXT_SAFETY_TOKENS: f64 = 4096.0;
const CONTEXT_SAFETY_RATIO: f64 = 0.15;
const MIN_OUTPUT_WITH_RATIO_MARGIN: f64 = 32_768.0;
const MIN_MAX_TOKENS: f64 = 1.0;
const DEFAULT_MINIMAL_THINKING_BUDGET: f64 = 1024.0;

/// Tokens always left for the answer when a thinking budget shares the response ceiling.
pub const MIN_ANSWER_TOKENS: f64 = 1024.0;

pub fn clamp_max_tokens_to_context(model: &Model, context: &Context, max_tokens: f64) -> f64 {
    if model.context_window <= 0.0 {
        return max_tokens.max(MIN_MAX_TOKENS);
    }
    let input = estimate_context_tokens(context).tokens;
    let margin = CONTEXT_SAFETY_TOKENS.max((input * CONTEXT_SAFETY_RATIO).ceil());
    let mut room = model.context_window - input - margin;
    if room < MIN_OUTPUT_WITH_RATIO_MARGIN {
        room = MIN_OUTPUT_WITH_RATIO_MARGIN.min(model.context_window - input - CONTEXT_SAFETY_TOKENS);
    }
    max_tokens.min(room.max(MIN_MAX_TOKENS))
}

pub fn build_base_options(
    model: &Model,
    context: &Context,
    options: Option<&SimpleStreamOptions>,
    api_key: Option<&pi_js_compat::js_json::JsString>,
) -> StreamOptions {
    let stream = options.map(|options| &options.stream).cloned().unwrap_or_default();
    StreamOptions {
        cwd: stream.cwd.clone(),
        request: crate::request::ProviderRequestOptions {
            signal: stream.request.signal.clone(),
            api_key: api_key
                .filter(|key| !key.is_empty())
                .cloned()
                .or_else(|| stream.request.api_key.clone()),
            fetch: stream.request.fetch.clone(),
            env: stream.request.env.clone(),
            on_payload: stream.request.on_payload.clone(),
            on_response: stream.request.on_response.clone(),
            headers: stream.request.headers.clone(),
            timeout_ms: stream.request.timeout_ms,
            max_retries: stream.request.max_retries,
            max_retry_delay_ms: stream.request.max_retry_delay_ms,
        },
        temperature: stream.temperature,
        max_tokens: Some(clamp_max_tokens_to_context(
            model,
            context,
            stream.max_tokens.unwrap_or(model.max_tokens),
        )),
        transport: stream.transport,
        cache_retention: stream.cache_retention,
        session_id: stream.session_id.clone(),
        on_retry: stream.on_retry.clone(),
        on_diagnostic: stream.on_diagnostic.clone(),
        websocket_connect_timeout_ms: stream.websocket_connect_timeout_ms,
        metadata: stream.metadata.clone(),
        extra: Default::default(),
    }
}

pub fn clamp_reasoning(effort: Option<ThinkingLevel>) -> Option<ThinkingLevel> {
    effort.map(|effort| match effort {
        ThinkingLevel::Xhigh | ThinkingLevel::Max | ThinkingLevel::Ultra => ThinkingLevel::High,
        other => other,
    })
}

pub fn model_thinking_level(level: ThinkingLevel) -> ModelThinkingLevel {
    match level {
        ThinkingLevel::Minimal => ModelThinkingLevel::Minimal,
        ThinkingLevel::Low => ModelThinkingLevel::Low,
        ThinkingLevel::Medium => ModelThinkingLevel::Medium,
        ThinkingLevel::High => ModelThinkingLevel::High,
        ThinkingLevel::Xhigh => ModelThinkingLevel::Xhigh,
        ThinkingLevel::Max => ModelThinkingLevel::Max,
        ThinkingLevel::Ultra => ModelThinkingLevel::Ultra,
    }
}

pub fn model_thinking_level_name(level: ModelThinkingLevel) -> &'static str {
    match level {
        ModelThinkingLevel::Off => "off",
        ModelThinkingLevel::Minimal => "minimal",
        ModelThinkingLevel::Low => "low",
        ModelThinkingLevel::Medium => "medium",
        ModelThinkingLevel::High => "high",
        ModelThinkingLevel::Xhigh => "xhigh",
        ModelThinkingLevel::Max => "max",
        ModelThinkingLevel::Ultra => "ultra",
    }
}

pub fn adjust_max_tokens_for_thinking(
    base_max_tokens: Option<f64>,
    model_max_tokens: f64,
    reasoning_level: ThinkingLevel,
    custom_budgets: Option<&ThinkingBudgets>,
) -> (f64, f64) {
    let default_budgets = ThinkingBudgets {
        minimal: Some(DEFAULT_MINIMAL_THINKING_BUDGET),
        low: Some(2048.0),
        medium: Some(8192.0),
        high: Some(16384.0),
    };
    let budgets = merge_budgets(&default_budgets, custom_budgets);
    let level = clamp_reasoning(Some(reasoning_level)).unwrap_or(ThinkingLevel::Minimal);
    let budget = match level {
        ThinkingLevel::Minimal => budgets.minimal,
        ThinkingLevel::Low => budgets.low,
        ThinkingLevel::Medium => budgets.medium,
        ThinkingLevel::High => budgets.high,
        ThinkingLevel::Xhigh | ThinkingLevel::Max | ThinkingLevel::Ultra => budgets.high,
    }
    .unwrap_or(DEFAULT_MINIMAL_THINKING_BUDGET);

    let max_tokens = match base_max_tokens {
        None => model_max_tokens,
        Some(base) => (base + budget).min(model_max_tokens),
    };
    let thinking_budget = if max_tokens <= budget {
        (max_tokens - MIN_ANSWER_TOKENS).max(0.0)
    } else {
        budget
    };
    (max_tokens, thinking_budget)
}

fn merge_budgets(defaults: &ThinkingBudgets, custom: Option<&ThinkingBudgets>) -> ThinkingBudgets {
    let Some(custom) = custom else {
        return defaults.clone();
    };
    ThinkingBudgets {
        minimal: custom.minimal.or(defaults.minimal),
        low: custom.low.or(defaults.low),
        medium: custom.medium.or(defaults.medium),
        high: custom.high.or(defaults.high),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{JsonObject, Modality, ModelCost};
    use serde_json::json;

    fn model() -> Model {
        Model {
            properties: Default::default(),
            id: "test".to_owned(),
            name: "test".into(),
            api: "openai-completions".to_owned(),
            provider: "openai".to_owned(),
            base_url: ("https://example.com".to_owned()).into(),
            reasoning: true,
            thinking_level_map: None,
            input: vec![Modality::Text],
            cost: ModelCost::default(),
            context_window: 10_000.0,
            auto_compaction_threshold: None,
            max_tokens: 4096.0,
            headers: None,
            compat: None,
        }
    }

    #[test]
    fn context_clamp_reserves_safety_tokens() {
        let context = Context {
            system_prompt: None,
            messages: Vec::new(),
            tools: None,
        };
        assert_eq!(clamp_max_tokens_to_context(&model(), &context, 4096.0), 4096.0);
        assert_eq!(clamp_max_tokens_to_context(&model(), &context, 100_000.0), 5904.0);
    }

    #[test]
    fn reasoning_clamps_extended_levels_to_high() {
        assert_eq!(clamp_reasoning(Some(ThinkingLevel::Max)), Some(ThinkingLevel::High));
        assert_eq!(clamp_reasoning(Some(ThinkingLevel::Ultra)), Some(ThinkingLevel::High));
        assert_eq!(clamp_reasoning(Some(ThinkingLevel::Low)), Some(ThinkingLevel::Low));
    }

    #[test]
    fn thinking_budget_leaves_answer_room() {
        let (max_tokens, budget) = adjust_max_tokens_for_thinking(None, 2000.0, ThinkingLevel::High, None);
        assert_eq!(max_tokens, 2000.0);
        assert_eq!(budget, 976.0);
    }

    #[test]
    fn base_options_drop_old_sampling_params() {
        let model = model();
        let options = SimpleStreamOptions {
            stream: StreamOptions {
                extra: JsonObject::from_iter([("samplingParams".to_owned(), json!({"seed":2}))]),
                ..Default::default()
            },
            ..Default::default()
        };
        let base = build_base_options(
            &model,
            &Context {
                system_prompt: None,
                messages: Vec::new(),
                tools: None,
            },
            Some(&options),
            Some(&pi_js_compat::js_json::JsString::from("key")),
        );
        assert_eq!(
            base.request.api_key.as_ref(),
            Some(&pi_js_compat::js_json::JsString::from("key"))
        );
        assert!(!base.extra.contains_key("samplingParams"));
    }
}
