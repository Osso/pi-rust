//! Token-usage fixture shared by agent-core and coding-agent compaction tests.

use pi_ai::types::{Usage, UsageCost};

/// Usage with the given token counts, a matching total, and zero cost.
pub fn usage(input: f64, output: f64, cache_read: f64, cache_write: f64) -> Usage {
    Usage {
        input,
        output,
        cache_read,
        cache_write,
        cache_write_1h: None,
        reasoning: None,
        total_tokens: input + output + cache_read + cache_write,
        cost: UsageCost::default(),
    }
}
