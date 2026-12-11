//! Truncation-limit fixture shared by agent-core and coding-agent truncation tests.

use pi_agent_core::harness::utils::TruncationOptions;

/// Line and byte limits from integer counts.
pub fn options(max_lines: usize, max_bytes: usize) -> TruncationOptions {
    TruncationOptions {
        max_lines: max_lines as f64,
        max_bytes: max_bytes as f64,
    }
}
