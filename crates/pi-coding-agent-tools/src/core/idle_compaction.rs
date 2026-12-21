//! Prompt-cache deadline calculation for idle compaction.
use crate::core::compaction::calculate_context_tokens;
use pi_ai::AssistantMessage;

const MINUTE_MS: f64 = 60_000.0;
const HOUR_MS: f64 = 60.0 * MINUTE_MS;
const IDLE_COMPACTION_TTL_FRACTION: f64 = 0.9;
const MIN_IDLE_CONTEXT_TOKENS: f64 = 100_000.0;
const CLAUDE_PROMPT_CACHE_TTL_MS: f64 = HOUR_MS;
const CODEX_PROMPT_CACHE_TTL_MS: f64 = 12.0 * HOUR_MS;
const DEFAULT_PROMPT_CACHE_TTL_MS: f64 = 5.0 * MINUTE_MS;

pub fn compute_idle_compaction_due_at(message: &AssistantMessage) -> Option<f64> {
    if calculate_context_tokens(&message.usage) < MIN_IDLE_CONTEXT_TOKENS {
        return None;
    }
    Some(message.timestamp + cache_lifetime_ms(message) * IDLE_COMPACTION_TTL_FRACTION)
}

pub fn warm_idle_compaction_due_at(message: &AssistantMessage, now_ms: f64) -> Option<f64> {
    if !cache_is_warm(message, now_ms) {
        return None;
    }
    compute_idle_compaction_due_at(message)
}

pub fn cache_is_warm(message: &AssistantMessage, now_ms: f64) -> bool {
    now_ms < cache_expires_at(message)
}

/// Claude Bridge keeps its conversation in a separate process, so a summary cannot continue the cached one.
pub fn can_summarize_from_cache(model: &pi_ai::types::Model) -> bool {
    model.provider != "claude-bridge"
}

pub fn cache_expires_at(message: &AssistantMessage) -> f64 {
    message.timestamp + cache_lifetime_ms(message)
}

fn cache_lifetime_ms(message: &AssistantMessage) -> f64 {
    // A 1h cache write proves 1h retention for aliased Claude routes such as `proxy/opus`.
    let one_hour_write = message.usage.cache_write_1h.is_some_and(|tokens| tokens > 0.0);
    if one_hour_write || message.model.starts_with("claude-") {
        CLAUDE_PROMPT_CACHE_TTL_MS
    } else if message.api.as_str() == "openai-codex-responses" {
        CODEX_PROMPT_CACHE_TTL_MS
    } else {
        DEFAULT_PROMPT_CACHE_TTL_MS
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn proxy_opus_message(cache_write_1h: Option<f64>) -> AssistantMessage {
        serde_json::from_value(serde_json::json!({
            "role": "assistant",
            "content": [],
            "api": "anthropic-messages",
            "provider": "proxy",
            "model": "opus",
            "usage": {
                "input": 4.0, "output": 167.0, "cacheRead": 16_291.0, "cacheWrite": 162_075.0,
                "cacheWrite1h": cache_write_1h, "totalTokens": 178_537.0,
                "cost": {"input": 0.0, "output": 0.0, "cacheRead": 0.0, "cacheWrite": 0.0, "total": 0.0}
            },
            "stopReason": "stop",
            "timestamp": 1_000.0
        }))
        .expect("assistant message")
    }

    #[test]
    fn aliased_claude_route_with_one_hour_cache_write_waits_for_the_hour_ttl() {
        let due_at = compute_idle_compaction_due_at(&proxy_opus_message(Some(162_075.0)));
        assert_eq!(due_at, Some(1_000.0 + 0.9 * HOUR_MS));
        let due_at = compute_idle_compaction_due_at(&proxy_opus_message(None));
        assert_eq!(due_at, Some(1_000.0 + 0.9 * DEFAULT_PROMPT_CACHE_TTL_MS));
    }
}
