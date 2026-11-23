//! Frozen `core/idle-compaction.ts` prompt-cache deadline calculation.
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
    let cache_ttl_ms = if message.model.starts_with("claude-") {
        CLAUDE_PROMPT_CACHE_TTL_MS
    } else if message.api.as_str() == "openai-codex-responses" {
        CODEX_PROMPT_CACHE_TTL_MS
    } else {
        DEFAULT_PROMPT_CACHE_TTL_MS
    };
    if calculate_context_tokens(&message.usage) < MIN_IDLE_CONTEXT_TOKENS {
        return None;
    }
    Some(message.timestamp + cache_ttl_ms * IDLE_COMPACTION_TTL_FRACTION)
}
